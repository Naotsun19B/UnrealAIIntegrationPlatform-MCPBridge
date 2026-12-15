//! The flow `install` and `repair` share: decide where the bridge goes, check that nothing uses
//! the folder, ask for confirmation, place the executable, complete the config, clear what a 1.x
//! release left, and print how to register the bridge.
//!
//! Nothing outside the destination folder is changed, and nothing is deleted that the list of
//! known 1.x files does not name. A failure after the executable was replaced either restores the
//! old one (the placement and the self-check) or stops and reports what is done and what is left.

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::cli::arguments::{parse_common_arguments, resolve_project, CommonArguments};
use crate::cli::config_file::{
    has_ignored_bridge_code_setting, inspect_config_file, merge_config_file,
    move_damaged_config_aside, remove_ignored_bridge_code_setting, ConfigFileError,
    ConfigMergeReport, ConfigMergeStatus, EditorPathStatus, CONFIG_FILE_NAME,
};
use crate::cli::deploy_plan::{plan_deployment, DeployPlan, DeployRequest, DeploymentRelationship};
use crate::cli::exit_code::CliExitCode;
use crate::cli::in_use::{
    check_destination_in_use, is_file_held_open, ImagePathReader, InUseReport,
};
use crate::cli::known_files::{
    plan_legacy_cleanup, run_legacy_cleanup, BRIDGE_EXECUTABLE_FILE_NAME,
    VIRTUAL_ENVIRONMENT_DIRECTORY_NAME,
};
use crate::cli::motw::{describe_block_risks, read_zone_mark};
use crate::cli::placement::{
    place_executable, remove_earlier_backups, restore_executable, run_self_check, Restoration,
    SelfCheck,
};
use crate::cli::version::COMPATIBILITY_FILE_NAME;
use crate::config::compat::{bridge_version, embedded_manifest_text};
use crate::config::load::config_keys;
use crate::platform::{self, CurrentProcesses, ProcessQuery};

/// The folder, below the user's home folder, where the 1.x bridge kept its guides.
const LEGACY_GUIDES_RELATIVE_PATH: &str = ".claude/uaip/guides";

/// The tool that serves the guides now.
const GUIDE_TOOL_NAME: &str = "uaip_read_guide";

/// The files this release writes to a deployment under a name a 1.x release also used.
const WRITTEN_FILES: &[&str] = &[COMPATIBILITY_FILE_NAME];

/// The files of this release's package whose names a 1.x release also used. They are in the
/// destination when the package was extracted there.
const PACKAGE_FILES: &[&str] = &[COMPATIBILITY_FILE_NAME, "config.json.example", "LICENSE"];

/// The name the bridge is registered under in the example.
const REGISTRATION_SERVER_NAME: &str = "uaip";

/// The environment variable that tells the bridge which project it serves.
const PROJECT_ENVIRONMENT_VARIABLE: &str = "UAIP_UPROJECT_PATH";

/// The path components, in order, that mark a plugin installed inside an engine.
const ENGINE_PLUGINS_COMPONENTS: [&str; 2] = ["engine", "plugins"];

/// The environment variable that names the editor executable and wins over the config file.
const EDITOR_PATH_ENVIRONMENT_VARIABLE: &str = "UAIP_UE_EDITOR_PATH";

/// How the installed editor of a project is found: the `.uproject` path in, the editor out.
pub(crate) type InstalledEditorFinder<'a> = &'a dyn Fn(&Path) -> Option<PathBuf>;

/// Which of the two commands is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeployMode {
    /// Put the bridge in place, or bring an existing deployment up to date.
    Install,

    /// Fix an existing deployment; it must exist already.
    Repair,
}

/// What the flow reads from the machine, gathered in one place so that tests can replace it.
pub(crate) struct DeployEnvironment<'a> {
    /// The process queries.
    pub(crate) processes: &'a dyn ProcessQuery,

    /// How the image path of a process is read.
    pub(crate) read_image_path: ImagePathReader<'a>,

    /// The self-check that is run on the placed executable.
    pub(crate) self_check: SelfCheck<'a>,

    /// How the editor the project's engine association names is found.
    pub(crate) find_installed_editor: InstalledEditorFinder<'a>,

    /// The running executable. Its folder holds the files that are copied.
    pub(crate) executable_path: PathBuf,

    /// The folder the command was started in; the project is searched upward from here.
    pub(crate) current_directory: PathBuf,

    /// The user's home folder, where the 1.x guides were kept.
    pub(crate) home_directory: Option<PathBuf>,

    /// The process id of this command, which is never counted as a user of the folder.
    pub(crate) own_process_id: u32,

    /// Whether the input is a terminal that can answer the confirmation.
    pub(crate) is_interactive: bool,
}

/// The streams the flow talks to the operator through.
pub(crate) struct Console<'a> {
    /// Where the confirmation answer is read from.
    pub(crate) input: &'a mut dyn BufRead,

    /// Where the plan and the results are written.
    pub(crate) output: &'a mut dyn Write,

    /// Where refusals and failures are written.
    pub(crate) error: &'a mut dyn Write,
}

impl Console<'_> {
    /// Write a line of normal output.
    fn say(&mut self, text: &str) {
        // A closed output has nowhere to report its own failure, and the command's result is
        // carried by the exit code.
        let _ = writeln!(self.output, "{text}");
    }

    /// Write a line to the error stream.
    fn complain(&mut self, text: &str) {
        // As in `say`: the exit code carries the result.
        let _ = writeln!(self.error, "{text}");
    }

    /// Ask a yes or no question. Anything but a clear yes, including the end of the input, is no.
    fn is_confirmed_by_user(&mut self, question: &str) -> bool {
        // As in `say`.
        let _ = write!(self.output, "{question} [y/N] ");
        let _ = self.output.flush();
        let mut answer = String::new();
        match self.input.read_line(&mut answer) {
            Ok(read_length) if read_length > 0 => {
                matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
            }
            _ => false,
        }
    }
}

/// Run `install` or `repair` against the real machine; returns the process exit code.
pub(crate) fn run_deploy_command(deploy_mode: DeployMode, arguments: &[String]) -> i32 {
    let common_arguments = match parse_common_arguments(arguments) {
        Ok(common_arguments) => common_arguments,
        Err(argument_error) => {
            eprintln!("{argument_error}");
            return CliExitCode::MissingPrecondition.code();
        }
    };
    let executable_path = match std::env::current_exe() {
        Ok(executable_path) => executable_path,
        Err(io_error) => {
            eprintln!("The path of this executable cannot be read: {io_error}");
            return CliExitCode::Unexpected.code();
        }
    };
    let current_directory = match std::env::current_dir() {
        Ok(current_directory) => current_directory,
        Err(io_error) => {
            eprintln!("The current folder cannot be read: {io_error}");
            return CliExitCode::Unexpected.code();
        }
    };

    let processes = CurrentProcesses;
    let deploy_environment = DeployEnvironment {
        processes: &processes,
        read_image_path: &platform::read_process_image_path,
        self_check: &run_self_check,
        find_installed_editor: &platform::installed_editor_for_uproject,
        executable_path,
        current_directory,
        home_directory: std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from),
        own_process_id: std::process::id(),
        is_interactive: io::stdin().is_terminal(),
    };
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut output = io::stdout();
    let mut error = io::stderr();
    let mut operator_console = Console {
        input: &mut input,
        output: &mut output,
        error: &mut error,
    };
    run_deploy(
        deploy_mode,
        &common_arguments,
        &deploy_environment,
        &mut operator_console,
    )
    .code()
}

/// Run `install` with the arguments after the command name; returns the process exit code.
pub(crate) fn run_install(arguments: &[String]) -> i32 {
    run_deploy_command(DeployMode::Install, arguments)
}

/// Run the whole flow.
pub(crate) fn run_deploy(
    deploy_mode: DeployMode,
    common_arguments: &CommonArguments,
    deploy_environment: &DeployEnvironment<'_>,
    operator_console: &mut Console<'_>,
) -> CliExitCode {
    match run_deploy_steps(
        deploy_mode,
        common_arguments,
        deploy_environment,
        operator_console,
    ) {
        Ok(()) => CliExitCode::Success,
        Err(exit_code) => exit_code,
    }
}

/// The steps in order. An `Err` carries the exit code; the message was already written.
fn run_deploy_steps(
    deploy_mode: DeployMode,
    common_arguments: &CommonArguments,
    deploy_environment: &DeployEnvironment<'_>,
    operator_console: &mut Console<'_>,
) -> Result<(), CliExitCode> {
    let project_path = resolve_project(
        common_arguments.project_path.as_deref(),
        &deploy_environment.current_directory,
    )
    .map_err(|project_error| {
        fail(
            operator_console,
            CliExitCode::MissingPrecondition,
            &project_error,
        )
    })?;

    let deployment = plan_deployment(&DeployRequest {
        uaip_directory: None,
        uproject_path: Some(project_path.clone()),
        editor_path: None,
        destination: common_arguments.destination.clone(),
        executable_path: deploy_environment.executable_path.clone(),
    })
    .map_err(|deploy_refusal| {
        fail(
            operator_console,
            CliExitCode::MissingPrecondition,
            &deploy_refusal,
        )
    })?;
    let destination = deployment.destination.clone();
    let destination_executable = destination.join(BRIDGE_EXECUTABLE_FILE_NAME);

    if deploy_mode == DeployMode::Repair && !deployment.does_destination_exist {
        operator_console.complain(&format!(
            "Nothing is deployed at {}. Run install to deploy the bridge there.",
            destination.display()
        ));
        return Err(CliExitCode::MissingPrecondition);
    }

    // Step 1: nothing may use the folder.
    if deployment.does_destination_exist {
        let in_use_report = check_in_use(deploy_environment, &destination);
        require_not_in_use(operator_console, &in_use_report, "before any change")?;
    }

    // The editor is looked for once, so that the plan and the written config agree.
    let detected_editor_path = (deploy_environment.find_installed_editor)(&project_path)
        .map(|editor_path| editor_path.to_string_lossy().into_owned());

    show_plan(
        deploy_mode,
        &deployment,
        detected_editor_path.as_deref(),
        operator_console,
    );
    if common_arguments.is_dry_run {
        operator_console.say("Dry run: nothing was changed.");
        return Ok(());
    }
    if !common_arguments.has_confirmation {
        if !deploy_environment.is_interactive {
            operator_console.complain(
                "The input is not a terminal and --yes was not given, so nothing was changed. \
                 Review the plan above and run again with --yes.",
            );
            return Err(CliExitCode::NotConfirmed);
        }
        if !operator_console.is_confirmed_by_user("Apply this plan?") {
            operator_console.say("Cancelled: nothing was changed.");
            return Err(CliExitCode::NotConfirmed);
        }
    }

    // Step 2 and 3: place the executable and check that it starts.
    prepare_destination(operator_console, &destination)?;
    if deployment.relationship == DeploymentRelationship::SeparateSource {
        place_and_check_executable(
            deploy_environment,
            &destination,
            &destination_executable,
            operator_console,
        )?;
    } else {
        operator_console.say("The executable already runs from the destination: left as it is.");
    }

    // Only now: a failed self-check leaves the 1.x files as they were, and a 1.x release has a
    // file of this name.
    write_compatibility_manifest(&destination, operator_console);

    // Step 4: the config.
    complete_config(
        &destination.join(CONFIG_FILE_NAME),
        detected_editor_path.as_deref(),
        operator_console,
    )?;

    // Step 5: what 1.x left.
    clear_legacy_files(deploy_environment, &deployment, operator_console)?;
    remove_ignored_setting(&destination.join(CONFIG_FILE_NAME), operator_console);

    // Steps 6 and 7 and the registration example.
    print_guide_notice(deploy_environment, operator_console);
    print_block_risks(&destination_executable, operator_console);
    print_registration_example(
        &deployment,
        &destination_executable,
        &project_path,
        operator_console,
    );
    Ok(())
}

/// Write a refusal and return its exit code.
fn fail(
    operator_console: &mut Console<'_>,
    exit_code: CliExitCode,
    reason: &dyn std::fmt::Display,
) -> CliExitCode {
    operator_console.complain(&reason.to_string());
    exit_code
}

/// Look for users of the folder.
fn check_in_use(deploy_environment: &DeployEnvironment<'_>, destination: &Path) -> InUseReport {
    check_destination_in_use(
        deploy_environment.processes,
        deploy_environment.read_image_path,
        destination,
        deploy_environment.own_process_id,
    )
}

/// Stop with the in-use exit code when anything uses the folder or could not be ruled out.
fn require_not_in_use(
    operator_console: &mut Console<'_>,
    in_use_report: &InUseReport,
    when: &str,
) -> Result<(), CliExitCode> {
    if in_use_report.is_clear() {
        return Ok(());
    }

    operator_console.complain(&format!(
        "The destination may be in use ({when}); nothing further was changed. Close the AI tools \
         that use this bridge, or stop these processes, and run again:"
    ));
    for process_note in in_use_report.notes() {
        operator_console.complain(&format!("  {process_note}"));
    }
    if !in_use_report.unreadable.is_empty() {
        operator_console.complain(
            "A process that cannot be confirmed may belong to another account; running this \
             command as an administrator lets it be checked.",
        );
    }
    Err(CliExitCode::InUse)
}

/// Print what is about to happen.
fn show_plan(
    deploy_mode: DeployMode,
    deployment: &DeployPlan,
    detected_editor_path: Option<&str>,
    operator_console: &mut Console<'_>,
) {
    let verb = match deploy_mode {
        DeployMode::Install => "install",
        DeployMode::Repair => "repair",
    };
    operator_console.say(&format!("Plan ({verb}):"));
    operator_console.say(&format!(
        "  destination: {}",
        deployment.destination.display()
    ));
    match deployment.relationship {
        DeploymentRelationship::SeparateSource => operator_console.say(&format!(
            "  executable: place {BRIDGE_EXECUTABLE_FILE_NAME} {} (a current one is moved aside \
             and restored if the new one does not start)",
            bridge_version()
        )),
        DeploymentRelationship::RunsFromDestination => {
            operator_console.say("  executable: runs from the destination already; not replaced")
        }
    }

    operator_console.say(&format!(
        "  {COMPATIBILITY_FILE_NAME}: write the one of this version"
    ));

    let config_path = deployment.destination.join(CONFIG_FILE_NAME);
    match inspect_config_file(&config_path, detected_editor_path) {
        Ok(merge_report) => {
            operator_console.say(&describe_config_plan(&merge_report));
            operator_console.say(&describe_editor_path(
                &merge_report.editor_path_status,
                true,
            ));
            warn_about_config(&merge_report, operator_console);
        }
        Err(config_error) if config_error.is_damaged_content() => {
            operator_console.say(&format!(
                "  {CONFIG_FILE_NAME}: {config_error}; it is moved aside and a new one is written"
            ));
            let new_file_status = match detected_editor_path {
                Some(editor_path) => EditorPathStatus::Filled(editor_path.to_owned()),
                None => EditorPathStatus::NotDetected,
            };
            operator_console.say(&describe_editor_path(&new_file_status, true));
        }
        Err(config_error) => operator_console.say(&format!(
            "  {CONFIG_FILE_NAME}: {config_error}; it cannot be completed"
        )),
    }

    if has_ignored_bridge_code_setting(&config_path) {
        operator_console.say(&format!(
            "  {CONFIG_FILE_NAME}: remove a setting the bridge no longer honours"
        ));
    }

    show_cleanup_plan(deployment, operator_console);

    if deployment
        .uaip_plugin_directory
        .as_deref()
        .is_some_and(is_engine_plugin)
    {
        operator_console.say(
            "  note: the UAIP plugin is installed in the engine, so this folder is shared by \
             every project that uses that engine.",
        );
    }
}

/// Name every file and folder of a 1.x release that will be removed.
fn show_cleanup_plan(deployment: &DeployPlan, operator_console: &mut Console<'_>) {
    let cleanup_plan =
        plan_legacy_cleanup(&deployment.destination, files_of_this_release(deployment));
    if cleanup_plan.is_empty() {
        operator_console.say("  1.x files: none found");
    } else {
        operator_console.say(&format!(
            "  1.x files: remove {} known file(s){}:",
            cleanup_plan.files_to_delete.len(),
            if cleanup_plan.virtual_environment.is_some() {
                format!(" and the {VIRTUAL_ENVIRONMENT_DIRECTORY_NAME} folder")
            } else {
                String::new()
            }
        ));
        let removed_paths = cleanup_plan
            .files_to_delete
            .iter()
            .chain(cleanup_plan.virtual_environment.iter());
        for removed_path in removed_paths {
            let shown_path = removed_path
                .strip_prefix(&deployment.destination)
                .unwrap_or(removed_path);
            operator_console.say(&format!("    {}", shown_path.display()));
        }
    }
    for skipped_link in &cleanup_plan.skipped_links {
        operator_console.say(&format!(
            "  left alone (a link): {}",
            skipped_link.display()
        ));
    }
}

/// The files in the destination that belong to this release although a 1.x release shipped files
/// of the same names.
fn files_of_this_release(deployment: &DeployPlan) -> &'static [&'static str] {
    match deployment.relationship {
        DeploymentRelationship::SeparateSource => WRITTEN_FILES,
        DeploymentRelationship::RunsFromDestination => PACKAGE_FILES,
    }
}

/// One line about what the config file will get.
fn describe_config_plan(merge_report: &ConfigMergeReport) -> String {
    match merge_report.status {
        ConfigMergeStatus::Created => format!("  {CONFIG_FILE_NAME}: create with the defaults"),
        ConfigMergeStatus::Updated => format!(
            "  {CONFIG_FILE_NAME}: add the missing keys ({})",
            merge_report.added_keys.join(", ")
        ),
        ConfigMergeStatus::Unchanged => format!("  {CONFIG_FILE_NAME}: complete, left as it is"),
    }
}

/// One line about `editor_path`: what is, or (in the plan) will be, done with it. When no
/// editor was detected the line tells the operator how to set one.
fn describe_editor_path(editor_path_status: &EditorPathStatus, is_plan: bool) -> String {
    let key = config_keys::EDITOR_PATH;
    match editor_path_status {
        EditorPathStatus::Kept => {
            format!("  {key}: already set in {CONFIG_FILE_NAME}; left as it is")
        }
        EditorPathStatus::Filled(editor_path) => {
            let verb = if is_plan { "set to" } else { "was set to" };
            format!("  {key}: {verb} {editor_path} (found through the project's EngineAssociation)")
        }
        EditorPathStatus::NotDetected => format!(
            "  {key}: not set, and no installed engine was found for the project's \
             EngineAssociation. Set {key} in {CONFIG_FILE_NAME}, or the \
             {EDITOR_PATH_ENVIRONMENT_VARIABLE} environment variable, to the full path of \
             UnrealEditor.exe."
        ),
    }
}

/// Name the keys that relax a safety limit or hold the wrong type. Values are never printed.
fn warn_about_config(merge_report: &ConfigMergeReport, operator_console: &mut Console<'_>) {
    if !merge_report.safety_relaxing_keys.is_empty() {
        operator_console.say(&format!(
            "  warning: these settings relax a safety limit; check that you want them: {}",
            merge_report.safety_relaxing_keys.join(", ")
        ));
    }
    if !merge_report.wrongly_typed_keys.is_empty() {
        operator_console.say(&format!(
            "  warning: these settings must be true or false and are not changed: {}",
            merge_report.wrongly_typed_keys.join(", ")
        ));
    }
}

/// Whether a plugin folder lies inside an engine (`Engine/Plugins/...`).
fn is_engine_plugin(plugin_directory: &Path) -> bool {
    let components: Vec<String> = plugin_directory
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    components
        .windows(ENGINE_PLUGINS_COMPONENTS.len())
        .any(|window| window == ENGINE_PLUGINS_COMPONENTS)
}

/// Create the destination folder.
fn prepare_destination(
    operator_console: &mut Console<'_>,
    destination: &Path,
) -> Result<(), CliExitCode> {
    match fs::create_dir_all(destination) {
        Ok(()) => Ok(()),
        Err(io_error) if io_error.kind() == io::ErrorKind::PermissionDenied => {
            operator_console.complain(&format!(
                "{} cannot be written ({io_error}). Run this command as an administrator, or \
                 choose another folder with --dest.",
                destination.display()
            ));
            Err(CliExitCode::MissingPrecondition)
        }
        Err(io_error) => {
            operator_console.complain(&format!(
                "{} cannot be created: {io_error}",
                destination.display()
            ));
            Err(CliExitCode::Unexpected)
        }
    }
}

/// Write the compatibility manifest of this version next to the executable. The executable has it
/// embedded, so a file that cannot be written only costs the `version` comparison.
fn write_compatibility_manifest(destination: &Path, operator_console: &mut Console<'_>) {
    let manifest_path = destination.join(COMPATIBILITY_FILE_NAME);
    if fs::symlink_metadata(&manifest_path).is_ok_and(|metadata| metadata.is_symlink()) {
        operator_console.say(&format!(
            "{COMPATIBILITY_FILE_NAME} is a link and is left alone; the manifest embedded in the \
             executable is used."
        ));
        return;
    }
    if let Err(io_error) = fs::write(&manifest_path, embedded_manifest_text()) {
        operator_console.say(&format!(
            "{COMPATIBILITY_FILE_NAME} could not be written ({io_error}); the manifest embedded \
             in the executable is used."
        ));
    }
}

/// Place the executable, run the self-check on it, and put the old one back if either fails.
fn place_and_check_executable(
    deploy_environment: &DeployEnvironment<'_>,
    destination: &Path,
    destination_executable: &Path,
    operator_console: &mut Console<'_>,
) -> Result<(), CliExitCode> {
    let moved_aside = match place_executable(
        &deploy_environment.executable_path,
        destination,
        destination_executable,
    ) {
        Ok(moved_aside) => moved_aside,
        Err(placement_error) => {
            operator_console.complain(&format!(
                "The executable could not be placed ({placement_error}); the destination is as \
                 it was."
            ));
            if placement_error.is_permission_denied() {
                operator_console.complain(
                    "Run this command as an administrator, or choose another folder with --dest.",
                );
                return Err(CliExitCode::MissingPrecondition);
            }
            return Err(CliExitCode::PartialFailure);
        }
    };

    if let Err(self_check_failure) = (deploy_environment.self_check)(destination_executable) {
        operator_console.complain(&format!(
            "The placed executable failed its self-check ({self_check_failure})."
        ));
        let restoration = restore_executable(destination_executable, moved_aside.as_deref());
        operator_console.complain(match restoration {
            Restoration::Restored => "The previous executable was put back.",
            Restoration::RemovedNew => "The new executable was removed; there was no previous one.",
            Restoration::Failed => {
                "The previous executable could not be put back; the file moved aside is kept."
            }
        });
        for line in describe_block_risks_for(destination_executable) {
            operator_console.complain(&line);
        }
        operator_console.complain("The 1.x files were not touched.");
        return Err(CliExitCode::PartialFailure);
    }

    operator_console.say(&format!(
        "Placed {} ({}).",
        destination_executable.display(),
        bridge_version()
    ));
    remove_earlier_backups(destination, moved_aside.as_deref());
    Ok(())
}

/// Create or complete the config file. A file whose content is damaged is moved aside first.
fn complete_config(
    config_path: &Path,
    detected_editor_path: Option<&str>,
    operator_console: &mut Console<'_>,
) -> Result<(), CliExitCode> {
    let merge_report = match merge_config_file(config_path, detected_editor_path) {
        Ok(merge_report) => merge_report,
        Err(config_error) if config_error.is_damaged_content() => {
            let broken_path = move_damaged_config_aside(config_path)
                .map_err(|move_error| config_failure(operator_console, &move_error))?;
            operator_console.say(&format!(
                "{CONFIG_FILE_NAME} was damaged ({config_error}); it was moved to {}.",
                broken_path.display()
            ));
            merge_config_file(config_path, detected_editor_path)
                .map_err(|merge_error| config_failure(operator_console, &merge_error))?
        }
        Err(config_error) => return Err(config_failure(operator_console, &config_error)),
    };

    operator_console.say(describe_config_result(&merge_report).as_str());
    operator_console.say(&describe_editor_path(
        &merge_report.editor_path_status,
        false,
    ));
    warn_about_config(&merge_report, operator_console);
    Ok(())
}

/// Report that the config could not be completed.
fn config_failure(
    operator_console: &mut Console<'_>,
    config_error: &ConfigFileError,
) -> CliExitCode {
    operator_console.complain(&format!(
        "{CONFIG_FILE_NAME} could not be completed: {config_error}. The executable is in place."
    ));
    CliExitCode::PartialFailure
}

/// One line about what was done to the config file.
fn describe_config_result(merge_report: &ConfigMergeReport) -> String {
    match merge_report.status {
        ConfigMergeStatus::Created => format!("Created {CONFIG_FILE_NAME} with the defaults."),
        ConfigMergeStatus::Updated => format!(
            "Added the missing keys to {CONFIG_FILE_NAME}: {}.",
            merge_report.added_keys.join(", ")
        ),
        ConfigMergeStatus::Unchanged => format!("{CONFIG_FILE_NAME} is complete."),
    }
}

/// Remove what a 1.x release left, after checking once more that nothing uses it.
fn clear_legacy_files(
    deploy_environment: &DeployEnvironment<'_>,
    deployment: &DeployPlan,
    operator_console: &mut Console<'_>,
) -> Result<(), CliExitCode> {
    let destination = deployment.destination.as_path();
    let cleanup_plan = plan_legacy_cleanup(destination, files_of_this_release(deployment));
    if cleanup_plan.is_empty() {
        return Ok(());
    }

    let in_use_report = check_in_use(deploy_environment, destination);
    require_not_in_use(
        operator_console,
        &in_use_report,
        "before removing the 1.x files",
    )?;
    let virtual_environment_python = destination
        .join(VIRTUAL_ENVIRONMENT_DIRECTORY_NAME)
        .join("Scripts")
        .join("python.exe");
    if is_file_held_open(&virtual_environment_python) {
        operator_console.complain(&format!(
            "{} is open in another process; the 1.x files were not removed. Close the AI \
             tools that use this bridge, or stop that process, and run again.",
            virtual_environment_python.display()
        ));
        return Err(CliExitCode::InUse);
    }

    let cleanup_outcome = run_legacy_cleanup(&cleanup_plan);
    operator_console.say(&format!(
        "Removed {} item(s) of the 1.x installation.",
        cleanup_outcome.removed.len()
    ));
    if let Some((failed_path, io_error)) = &cleanup_outcome.failure {
        operator_console.complain(&format!(
            "Removing {} failed: {io_error}. The clean-up stopped there.",
            failed_path.display()
        ));
        for remaining_path in &cleanup_outcome.remaining {
            operator_console.complain(&format!("  not removed: {}", remaining_path.display()));
        }
        return Err(CliExitCode::PartialFailure);
    }
    Ok(())
}

/// Remove the setting the bridge no longer honours. It is done last, so that a run that stopped
/// earlier leaves a config a 1.x bridge reads as before.
fn remove_ignored_setting(config_path: &Path, operator_console: &mut Console<'_>) {
    match remove_ignored_bridge_code_setting(config_path) {
        Ok(true) => operator_console
            .say("Removed a setting from the config that the bridge no longer honours."),
        Ok(false) => {}
        Err(config_error) => operator_console.say(&format!(
            "The config could not be checked for a setting that is no longer honoured: \
             {config_error}"
        )),
    }
}

/// Tell the operator that the 1.x guide files are no longer used. They are not deleted.
fn print_guide_notice(
    deploy_environment: &DeployEnvironment<'_>,
    operator_console: &mut Console<'_>,
) {
    let Some(home_directory) = &deploy_environment.home_directory else {
        return;
    };
    let guides_directory = home_directory.join(LEGACY_GUIDES_RELATIVE_PATH);
    if guides_directory.is_dir() {
        operator_console.say(&format!(
            "Note: {} holds guides from the 1.x bridge. They are no longer used and were not \
             deleted. The bridge now serves the guides itself through {GUIDE_TOOL_NAME}. If your \
             instructions to the AI (CLAUDE.md and the like) point there, change them to use \
             {GUIDE_TOOL_NAME}.",
            guides_directory.display()
        ));
    }
}

/// The mark-of-the-web and Smart App Control lines for an executable.
fn describe_block_risks_for(executable_path: &Path) -> Vec<String> {
    describe_block_risks(
        executable_path,
        &read_zone_mark(executable_path),
        platform::smart_app_control_state(),
    )
}

/// Print the guidance for a block that may stop the executable from starting.
fn print_block_risks(executable_path: &Path, operator_console: &mut Console<'_>) {
    for line in describe_block_risks_for(executable_path) {
        operator_console.say(&line);
    }
}

/// Print how to register the bridge with an MCP client.
fn print_registration_example(
    deployment: &DeployPlan,
    destination_executable: &Path,
    project_path: &Path,
    operator_console: &mut Console<'_>,
) {
    let registration = json!({
        "mcpServers": {
            REGISTRATION_SERVER_NAME: {
                "command": destination_executable.to_string_lossy(),
                "env": { PROJECT_ENVIRONMENT_VARIABLE: project_path.to_string_lossy() },
            }
        }
    });
    operator_console.say(&format!(
        "Done. Register the bridge with your MCP client, for example in .mcp.json ({}):",
        deployment.destination.display()
    ));
    operator_console.say(
        &serde_json::to_string_pretty(&registration)
            .expect("a JSON value built from strings serializes"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::placement::{SelfCheckFailure, NEW_EXECUTABLE_FILE_NAME};
    use crate::guides::test_support::Scratch;
    use crate::platform::{DescendantQuery, PlatformError, ProcessIdentity};

    /// A machine with no processes of interest.
    struct EmptyProcesses;

    impl ProcessQuery for EmptyProcesses {
        fn identity(&self, _process_id: u32) -> Result<Option<ProcessIdentity>, PlatformError> {
            Ok(None)
        }

        fn is_alive(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(false)
        }

        fn is_descendant(
            &self,
            _process_id: u32,
            _ancestor_process_id: u32,
        ) -> Result<bool, PlatformError> {
            Ok(false)
        }

        fn find_live_descendants(
            &self,
            _descendant_query: &DescendantQuery<'_>,
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(Vec::new())
        }

        fn find_live_processes(
            &self,
            _name_patterns: &[String],
        ) -> Result<Vec<ProcessIdentity>, PlatformError> {
            Ok(Vec::new())
        }

        fn read_command_line(
            &self,
            _process_identity: &ProcessIdentity,
        ) -> Result<Option<String>, PlatformError> {
            Ok(None)
        }

        fn terminate(&self, _process_identity: &ProcessIdentity) -> Result<bool, PlatformError> {
            Ok(false)
        }
    }

    /// A temp tree with a project, a fake source executable and a destination name.
    struct Fixture {
        /// The scratch folder that holds everything.
        scratch: Scratch,

        /// The project file.
        project_path: PathBuf,

        /// The source executable (arbitrary bytes, never run).
        source_executable: PathBuf,

        /// The destination folder, which does not exist yet.
        destination: PathBuf,

        /// The editor the pretend registry returns for the project, if any.
        detected_editor: Option<PathBuf>,
    }

    impl Fixture {
        fn new() -> Self {
            let scratch_directory = Scratch::new();
            let project_path = scratch_directory.write("Game/Game.uproject", "{}");
            let source_executable =
                scratch_directory.write("Source/uaip-mcp-bridge.exe", "new executable");
            let destination = scratch_directory.directory_path.join("Bridge");
            Self {
                scratch: scratch_directory,
                project_path,
                source_executable,
                destination,
                detected_editor: None,
            }
        }

        fn arguments(&self, extra: &[&str]) -> CommonArguments {
            let mut texts = vec![
                "--project".to_owned(),
                self.project_path.display().to_string(),
                "--dest".to_owned(),
                self.destination.display().to_string(),
            ];
            texts.extend(extra.iter().map(|extra_text| (*extra_text).to_owned()));
            parse_common_arguments(&texts).expect("the arguments are valid")
        }
    }

    /// The outcome of one run: the exit code and what was written.
    struct Ran {
        /// The exit code.
        exit_code: CliExitCode,

        /// Normal output.
        output: String,

        /// Error output.
        error: String,
    }

    fn run_flow(
        install_fixture: &Fixture,
        deploy_mode: DeployMode,
        common_arguments: &CommonArguments,
        is_interactive: bool,
        answer: &str,
        self_check: SelfCheck<'_>,
    ) -> Ran {
        let reader = |_: &ProcessIdentity| Ok(None);
        let find_installed_editor = |_: &Path| install_fixture.detected_editor.clone();
        let deploy_environment = DeployEnvironment {
            processes: &EmptyProcesses,
            read_image_path: &reader,
            self_check,
            find_installed_editor: &find_installed_editor,
            executable_path: install_fixture.source_executable.clone(),
            current_directory: install_fixture.scratch.directory_path.join("Game"),
            home_directory: None,
            own_process_id: 1,
            is_interactive,
        };
        let mut input = io::Cursor::new(answer.as_bytes().to_vec());
        let mut output = Vec::new();
        let mut error = Vec::new();
        let exit_code = {
            let mut operator_console = Console {
                input: &mut input,
                output: &mut output,
                error: &mut error,
            };
            run_deploy(
                deploy_mode,
                common_arguments,
                &deploy_environment,
                &mut operator_console,
            )
        };
        Ran {
            exit_code,
            output: String::from_utf8_lossy(&output).into_owned(),
            error: String::from_utf8_lossy(&error).into_owned(),
        }
    }

    fn passing_self_check(_executable_path: &Path) -> Result<(), SelfCheckFailure> {
        Ok(())
    }

    fn failing_self_check(_executable_path: &Path) -> Result<(), SelfCheckFailure> {
        Err(SelfCheckFailure::ExitedWithFailure(Some(1)))
    }

    #[test]
    fn a_dry_run_shows_the_plan_and_changes_nothing() {
        let install_fixture = Fixture::new();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&["--dry-run"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success);
        assert!(ran.output.contains("Plan (install)"));
        assert!(!install_fixture.destination.exists());
    }

    #[test]
    fn a_dry_run_names_the_detected_editor_and_writes_nothing() {
        let mut install_fixture = Fixture::new();
        install_fixture.detected_editor = Some(PathBuf::from("C:/UE/UnrealEditor.exe"));

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&["--dry-run"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success);
        assert!(ran
            .output
            .contains("editor_path: set to C:/UE/UnrealEditor.exe"));
        assert!(!install_fixture.destination.exists());
    }

    #[test]
    fn install_writes_the_detected_editor_into_the_config() {
        let mut install_fixture = Fixture::new();
        install_fixture.detected_editor = Some(PathBuf::from("C:/UE/UnrealEditor.exe"));

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success, "{}", ran.error);
        let config_text =
            fs::read_to_string(install_fixture.destination.join(CONFIG_FILE_NAME)).unwrap();
        assert!(config_text.contains("\"editor_path\": \"C:/UE/UnrealEditor.exe\""));
    }

    #[test]
    fn install_keeps_an_editor_path_the_operator_set() {
        let mut install_fixture = Fixture::new();
        install_fixture.detected_editor = Some(PathBuf::from("C:/UE/UnrealEditor.exe"));
        install_fixture.scratch.write(
            "Bridge/config.json",
            "{\"editor_path\": \"D:/Mine/Editor.exe\"}",
        );

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success, "{}", ran.error);
        let config_text =
            fs::read_to_string(install_fixture.destination.join(CONFIG_FILE_NAME)).unwrap();
        assert!(config_text.contains("D:/Mine/Editor.exe"));
        assert!(!config_text.contains("C:/UE/UnrealEditor.exe"));
        assert!(ran.output.contains("already set"));
    }

    #[test]
    fn install_without_a_detected_editor_succeeds_and_says_how_to_set_one() {
        let install_fixture = Fixture::new();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success, "{}", ran.error);
        assert!(ran.output.contains("UAIP_UE_EDITOR_PATH"));
        let config_text =
            fs::read_to_string(install_fixture.destination.join(CONFIG_FILE_NAME)).unwrap();
        assert!(!config_text.contains("editor_path"));
    }

    #[test]
    fn without_a_terminal_and_without_yes_nothing_is_changed() {
        let install_fixture = Fixture::new();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&[]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::NotConfirmed);
        assert!(!install_fixture.destination.exists());
    }

    #[test]
    fn answering_no_changes_nothing_and_answering_yes_installs() {
        let install_fixture = Fixture::new();

        let declined = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&[]),
            true,
            "n\n",
            &passing_self_check,
        );
        assert_eq!(declined.exit_code, CliExitCode::NotConfirmed);
        assert!(!install_fixture.destination.exists());

        let accepted = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&[]),
            true,
            "y\n",
            &passing_self_check,
        );
        assert_eq!(
            accepted.exit_code,
            CliExitCode::Success,
            "{}",
            accepted.error
        );
        assert!(install_fixture
            .destination
            .join(BRIDGE_EXECUTABLE_FILE_NAME)
            .is_file());
        assert!(install_fixture.destination.join(CONFIG_FILE_NAME).is_file());
    }

    #[test]
    fn install_places_the_executable_the_config_and_prints_the_registration() {
        let install_fixture = Fixture::new();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success, "{}", ran.error);
        assert_eq!(
            fs::read_to_string(
                install_fixture
                    .destination
                    .join(BRIDGE_EXECUTABLE_FILE_NAME)
            )
            .unwrap(),
            "new executable"
        );
        assert!(ran.output.contains("mcpServers"));
        assert!(ran.output.contains(PROJECT_ENVIRONMENT_VARIABLE));
    }

    #[test]
    fn a_failing_self_check_puts_the_previous_executable_back() {
        let install_fixture = Fixture::new();
        fs::create_dir_all(&install_fixture.destination).unwrap();
        let destination_executable = install_fixture
            .destination
            .join(BRIDGE_EXECUTABLE_FILE_NAME);
        fs::write(&destination_executable, "previous executable").unwrap();
        let old_manifest = install_fixture
            .scratch
            .write("Bridge/compatibility.json", "from 1.x");

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &failing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::PartialFailure);
        assert_eq!(
            fs::read_to_string(&destination_executable).unwrap(),
            "previous executable"
        );
        assert_eq!(fs::read_to_string(&old_manifest).unwrap(), "from 1.x");
        assert!(!install_fixture
            .destination
            .join(NEW_EXECUTABLE_FILE_NAME)
            .exists());
    }

    #[test]
    fn repair_needs_an_existing_destination() {
        let install_fixture = Fixture::new();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Repair,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::MissingPrecondition);
        assert!(ran.error.contains("install"));
        assert!(!install_fixture.destination.exists());
    }

    #[test]
    fn repair_completes_the_config_and_keeps_the_operators_values() {
        let install_fixture = Fixture::new();
        fs::create_dir_all(&install_fixture.destination).unwrap();
        fs::write(
            install_fixture
                .destination
                .join(BRIDGE_EXECUTABLE_FILE_NAME),
            "old",
        )
        .unwrap();
        fs::write(
            install_fixture.destination.join(CONFIG_FILE_NAME),
            "{\"log_level\": \"debug\"}",
        )
        .unwrap();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Repair,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success, "{}", ran.error);
        let config_text =
            fs::read_to_string(install_fixture.destination.join(CONFIG_FILE_NAME)).unwrap();
        assert!(config_text.contains("debug"));
    }

    #[test]
    fn a_damaged_config_is_moved_aside_and_recreated() {
        let install_fixture = Fixture::new();
        fs::create_dir_all(&install_fixture.destination).unwrap();
        fs::write(
            install_fixture
                .destination
                .join(BRIDGE_EXECUTABLE_FILE_NAME),
            "old",
        )
        .unwrap();
        fs::write(
            install_fixture.destination.join(CONFIG_FILE_NAME),
            "{ not json",
        )
        .unwrap();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Repair,
            &install_fixture.arguments(&["--yes"]),
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::Success, "{}", ran.error);
        let moved_aside = fs::read_dir(&install_fixture.destination)
            .unwrap()
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.json.broken.")
            });
        assert!(moved_aside);
    }

    #[test]
    fn an_engine_plugin_is_recognised_by_its_path() {
        assert!(is_engine_plugin(Path::new(
            "C:\\UE\\Engine\\Plugins\\Marketplace\\UAIP"
        )));
        assert!(!is_engine_plugin(Path::new("C:\\Game\\Plugins\\UAIP")));
    }

    #[test]
    fn a_project_that_cannot_be_found_is_an_argument_error() {
        let install_fixture = Fixture::new();
        let missing_project = parse_common_arguments(&[
            "--project".to_owned(),
            install_fixture
                .scratch
                .directory_path
                .join("None.uproject")
                .display()
                .to_string(),
            "--yes".to_owned(),
        ])
        .unwrap();

        let ran = run_flow(
            &install_fixture,
            DeployMode::Install,
            &missing_project,
            false,
            "",
            &passing_self_check,
        );

        assert_eq!(ran.exit_code, CliExitCode::MissingPrecondition);
    }
}
