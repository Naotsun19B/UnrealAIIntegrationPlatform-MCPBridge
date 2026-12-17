//! Command line of the bridge. With no arguments, or `serve`, it runs the MCP server.

mod arguments;
mod config_file;
mod deploy_plan;
mod exit_code;
mod in_use;
mod install;
mod known_files;
mod motw;
mod placement;
mod repair;
mod version;

use std::path::Path;
use std::sync::Arc;

use crate::cli::exit_code::CliExitCode;
use crate::config::load::{
    default_config_path, load_config, load_config_from_process_environment, process_environment,
    Config, ConfigLoadStatus, ConfigValidationError,
};
use crate::config::pinned::{
    StartupSettings, IGNORED_BRIDGE_CODE_SETTING, SKIP_VERSION_CHECK_ENVVAR,
};
use crate::lifecycle::actor::LifecycleActor;
use crate::log;
use crate::mcp;
use crate::tools::{BridgeHandler, Shared};

/// The logger name of the command line.
const LOGGER: &str = "main";

/// The subcommand that runs the MCP server.
const SERVE_COMMAND: &str = "serve";

/// The subcommand that places the bridge.
const INSTALL_COMMAND: &str = "install";

/// The subcommand that fixes an existing deployment.
const REPAIR_COMMAND: &str = "repair";

/// The subcommand that prints the version.
const VERSION_COMMAND: &str = "version";

/// A configuration path that cannot exist, so that loading it yields the defaults.
const MISSING_CONFIG_PATH: &str = "no-such-config-file.json";

/// Run the CLI; returns the process exit code.
pub(crate) fn run(arguments: &[String]) -> i32 {
    let command_arguments = arguments.get(1..).unwrap_or_default();
    match command_of(arguments) {
        Ok(Command::Serve) => serve(),
        Ok(Command::Install) => install::run_install(command_arguments),
        Ok(Command::Repair) => repair::run_repair(command_arguments),
        Ok(Command::Version) => run_version_command(command_arguments),
        Err(other) => {
            eprintln!("Unknown command: {other}");
            CliExitCode::MissingPrecondition.code()
        }
    }
}

/// A subcommand of the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    /// Run the MCP server on standard input and output.
    Serve,

    /// Place the bridge and complete its configuration.
    Install,

    /// Fix an existing deployment.
    Repair,

    /// Print the version and compatibility information.
    Version,
}

/// The subcommand the arguments name. The unknown name is returned as the error.
fn command_of(arguments: &[String]) -> Result<Command, &str> {
    match arguments.first().map(String::as_str) {
        None | Some(SERVE_COMMAND) => Ok(Command::Serve),
        Some(INSTALL_COMMAND) => Ok(Command::Install),
        Some(REPAIR_COMMAND) => Ok(Command::Repair),
        Some(VERSION_COMMAND) => Ok(Command::Version),
        Some(other) => Err(other),
    }
}

/// Run `version` for the running executable; returns the process exit code.
fn run_version_command(command_arguments: &[String]) -> i32 {
    match std::env::current_exe() {
        Ok(executable_path) => version::run_version(command_arguments, &executable_path).code(),
        Err(io_error) => {
            eprintln!("The path of this executable cannot be read: {io_error}");
            CliExitCode::Unexpected.code()
        }
    }
}

/// The configuration to start with. When it cannot be loaded the defaults stand in and the
/// error is kept, so the bridge serves fail-closed (it refuses to launch or forward anything
/// until a reload succeeds) instead of exiting. A configuration that loads but lacks a required
/// path is kept as it is, with the same kind of error: an editor launched without a project
/// would never answer, and the call would only end in the startup timeout.
fn load_startup_config() -> (Config, Option<ConfigValidationError>, StartupSettings) {
    let config_path = default_config_path();
    match load_config_from_process_environment(&config_path) {
        Ok(loaded) => {
            for warning in &loaded.warnings {
                log::warning(LOGGER, warning);
            }
            // The configured level applies from the start, not only after a reload.
            log::set_level(log::Level::from_setting(&loaded.config.log_level));
            log::redact::register_secret(loaded.config.role_token.expose());
            // `should_log_to_file` is read here and nowhere else; a reload that changes it only
            // takes effect when the bridge starts again. A file that cannot be opened costs
            // one warning and leaves the bridge on standard error alone.
            if loaded.config.should_log_to_file {
                log::file::open_bridge_log_file(
                    &loaded.config.uproject_path,
                    env!("CARGO_PKG_VERSION"),
                    Some(loaded.config.http_port),
                    Some(loaded.config.is_attach_only),
                );
            }
            let startup = StartupSettings::capture(Some(&loaded.config), &process_environment);
            log_startup_setting_warnings(&startup);
            let required_paths_error = loaded.config.validate_required_paths().err();
            if let Some(validation_error) = &required_paths_error {
                report_startup_config_error(validation_error);
            }
            (loaded.config, required_paths_error, startup)
        }
        Err(load_error) => {
            report_startup_config_error(&load_error);
            let startup = StartupSettings::capture(None, &process_environment);
            log_startup_setting_warnings(&startup);
            (stand_in_values(&config_path), Some(load_error), startup)
        }
    }
}

/// Report a configuration the bridge cannot use, in the log and on standard error.
fn report_startup_config_error(validation_error: &ConfigValidationError) {
    log::error(LOGGER, &validation_error.message);
    eprintln!("{}", validation_error.message);
}

/// Write each startup-setting warning to the log once.
fn log_startup_setting_warnings(startup: &StartupSettings) {
    for warning in startup_setting_warnings(startup) {
        log::warning(LOGGER, &warning);
    }
}

/// The warnings for startup settings that were ignored or that lower a safety check. Names
/// only, never values.
fn startup_setting_warnings(startup: &StartupSettings) -> Vec<String> {
    let mut warnings = Vec::new();
    if startup
        .ignored_settings
        .contains(&IGNORED_BRIDGE_CODE_SETTING)
    {
        warnings.push(format!(
            "{IGNORED_BRIDGE_CODE_SETTING} (or UAIP_ALLOW_RELOAD_BRIDGE_CODE) is accepted but \
             ignored: reloading the configuration never re-reads the bridge's own code."
        ));
    }
    if startup.should_skip_version_check {
        warnings.push(format!(
            "Version compatibility check skipped ({SKIP_VERSION_CHECK_ENVVAR} is set)."
        ));
    }
    if startup
        .ignored_settings
        .contains(&SKIP_VERSION_CHECK_ENVVAR)
    {
        warnings.push(format!(
            "{SKIP_VERSION_CHECK_ENVVAR} has a value that is not understood and is ignored: \
             the version compatibility check still runs. Use true or 1 to skip it."
        ));
    }
    warnings
}

/// The defaults: loading a file that does not exist, with an empty environment, cannot fail.
fn default_values() -> Config {
    match load_config(Path::new(MISSING_CONFIG_PATH), &|_: &str| None) {
        Ok(loaded) => loaded.config,
        Err(load_error) => panic!("default configuration is invalid: {}", load_error.message),
    }
}

/// The defaults that stand in for a configuration that could not be loaded from `config_path`,
/// which is still the file to report and to fix.
fn stand_in_values(config_path: &Path) -> Config {
    Config {
        config_source_path: config_path.to_path_buf(),
        config_load_status: ConfigLoadStatus::Invalid,
        ..default_values()
    }
}

/// Run the MCP server with the configuration found at startup.
fn serve() -> i32 {
    log::install_panic_hook();
    let config_path = default_config_path();
    mcp::serve(move || {
        let (startup_config, config_error, startup) = load_startup_config();
        let (actor, lifecycle) = LifecycleActor::new(startup_config.clone());
        actor.spawn_local();
        let shared_state = Arc::new(Shared::new(
            lifecycle.clone(),
            startup_config,
            config_error,
            startup,
            config_path,
        ));
        (Arc::new(BridgeHandler::new(shared_state)), lifecycle)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_argument_and_serve_both_serve() {
        assert_eq!(command_of(&[]), Ok(Command::Serve));
        assert_eq!(command_of(&["serve".to_owned()]), Ok(Command::Serve));
    }

    #[test]
    fn an_unknown_command_is_named_back() {
        assert_eq!(command_of(&["bogus".to_owned()]), Err("bogus"));
    }

    #[test]
    fn the_deployment_commands_are_recognised() {
        assert_eq!(command_of(&["install".to_owned()]), Ok(Command::Install));
        assert_eq!(command_of(&["repair".to_owned()]), Ok(Command::Repair));
        assert_eq!(command_of(&["version".to_owned()]), Ok(Command::Version));
    }

    #[test]
    fn warns_once_for_each_setting_that_is_ignored_or_skips_a_check() {
        let lookup = |name: &str| (name == SKIP_VERSION_CHECK_ENVVAR).then(|| "TRUE".to_owned());
        let skipped = startup_setting_warnings(&StartupSettings::capture(None, &lookup));
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].contains("skipped"));

        let lookup = |name: &str| (name == SKIP_VERSION_CHECK_ENVVAR).then(|| "yes".to_owned());
        let unreadable = startup_setting_warnings(&StartupSettings::capture(None, &lookup));
        assert_eq!(unreadable.len(), 1);
        assert!(unreadable[0].contains("not understood"));

        let lookup = |name: &str| (name == "UAIP_ALLOW_RELOAD_BRIDGE_CODE").then(|| "1".to_owned());
        let ignored = startup_setting_warnings(&StartupSettings::capture(None, &lookup));
        assert_eq!(ignored.len(), 1);
        assert!(ignored[0].contains(IGNORED_BRIDGE_CODE_SETTING));
    }

    #[test]
    fn no_warning_when_no_startup_setting_is_given() {
        let startup = StartupSettings::capture(None, &|_: &str| None);
        assert!(startup_setting_warnings(&startup).is_empty());
    }

    #[test]
    fn a_damaged_config_fails_to_load_and_the_defaults_stand_in() {
        let config_path = std::env::temp_dir().join(format!(
            "uaip_cli_damaged_config_{}.json",
            std::process::id()
        ));
        std::fs::write(&config_path, "{ this is not json").unwrap();
        let outcome = load_config(&config_path, &|_: &str| None);
        std::fs::remove_file(&config_path).unwrap();
        assert!(outcome.is_err(), "a damaged file is an error, not defaults");

        // Serving fail-closed relies on the defaults being constructible without a file.
        let defaults = default_values();
        assert!(defaults.http_port > 0);
    }

    #[test]
    fn the_stand_in_values_name_the_file_that_could_not_be_loaded() {
        let config_path = Path::new("bridge").join("config.json");
        let stand_in = stand_in_values(&config_path);
        assert_eq!(stand_in.config_source_path, config_path);
        assert_eq!(stand_in.config_load_status.name(), "Invalid");
    }
}
