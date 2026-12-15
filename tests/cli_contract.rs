//! The contract of the `install`, `repair` and `version` commands, tested through the built
//! executable: each exit code 0 to 5 and each of the five deployment judgments has a test of its
//! own. The names carry the number (`exit_code_<n>_...`, `deploy_judgment_<n>_...`) so that a
//! script can count them; the last test does so.
//!
//! The five judgments, in the order the design lists them:
//! 1. two or more UAIP plugins in one search layer stop the plan,
//! 2. a destination that is itself a link stops the plan,
//! 3. a destination that overlaps the plugin, the plugins folder or the project stops the plan,
//! 4. a destination nested with the folder of the extracted files stops the plan,
//! 5. an existing destination that does not look like a bridge is never emptied.
//!
//! The unreadable-process case of exit code 4 cannot be built from outside the process (it needs
//! a process the test may not inspect), so the in-crate tests of the in-use check cover it.

#![cfg(windows)]

mod cli_common;

use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::process::Command;

use cli_common::{CliRun, HeldProcess, Scenario, BRIDGE_EXECUTABLE_NAME};

/// The sharing mode that lets others read a file but not delete it.
const SHARE_READ_ONLY: u32 = 1;

/// The exit codes of the contract, in order.
const EXIT_CODE_NUMBERS: [u32; 6] = [0, 1, 2, 3, 4, 5];

/// The deployment judgments of the contract, in order.
const JUDGMENT_NUMBERS: [u32; 5] = [1, 2, 3, 4, 5];

/// Create a junction at `link_path` that points to `target_path`.
fn make_junction(link_path: &std::path::Path, target_path: &std::path::Path) {
    let command_outcome = Command::new("cmd")
        .arg("/c")
        .arg("mklink")
        .arg("/J")
        .arg(link_path)
        .arg(target_path)
        .output()
        .expect("cmd can be started");
    assert!(
        command_outcome.status.success(),
        "a junction can be created"
    );
}

/// Assert that a run was refused with the precondition exit code and say why in the failure.
fn assert_refused(cli_run: &CliRun) {
    assert_eq!(
        cli_run.code, 2,
        "expected a refusal, got: {}",
        cli_run.output
    );
}

#[test]
fn exit_code_0_install_places_the_executable_and_the_config() {
    let scenario = Scenario::new("exit0");

    let cli_run = scenario.run_command("install", &["--yes"]);

    assert_eq!(cli_run.code, 0, "{}", cli_run.output);
    assert!(scenario
        .default_destination
        .join(BRIDGE_EXECUTABLE_NAME)
        .is_file());
    assert!(scenario.default_destination.join("config.json").is_file());
    assert!(cli_run.output.contains("UAIP_UPROJECT_PATH"));
}

#[test]
fn exit_code_0_dry_run_shows_the_plan_and_changes_nothing() {
    let scenario = Scenario::new("exit0dry");

    let cli_run = scenario.run_command("install", &["--dry-run"]);

    assert_eq!(cli_run.code, 0, "{}", cli_run.output);
    assert!(cli_run.output.contains("Dry run"));
    assert!(!scenario.default_destination.exists());
}

#[test]
fn exit_code_1_an_unexpected_failure_to_create_the_destination() {
    let scenario = Scenario::new("exit1");
    let blocking_file = scenario.sandbox.write("blocker", "a file, not a folder");
    let destination = blocking_file.join("inner");

    let cli_run = scenario.run_command(
        "install",
        &["--yes", "--dest", &destination.to_string_lossy()],
    );

    assert_eq!(cli_run.code, 1, "{}", cli_run.output);
}

#[test]
fn exit_code_2_no_project_can_be_decided() {
    let scenario = Scenario::new("exit2project");
    let destination = scenario.sandbox.path("elsewhere");

    let cli_run = scenario.sandbox.run(
        &scenario.executable,
        &["install", "--yes", "--dest", &destination.to_string_lossy()],
        scenario.sandbox.root(),
    );

    assert_refused(&cli_run);
    assert!(!destination.exists());
}

#[test]
fn exit_code_2_repair_needs_an_existing_destination() {
    let scenario = Scenario::new("exit2repair");

    let cli_run = scenario.run_command("repair", &["--yes"]);

    assert_refused(&cli_run);
    assert!(cli_run.output.contains("install"));
    assert!(!scenario.default_destination.exists());
}

#[test]
fn exit_code_2_an_unknown_command_is_an_argument_error() {
    let scenario = Scenario::new("exit2command");

    let cli_run = scenario.run_command("bogus", &[]);

    assert_refused(&cli_run);
}

#[test]
fn exit_code_2_a_destination_that_refuses_new_files_is_left_as_it_was() {
    let scenario = Scenario::new("exit2write");
    scenario.write_legacy_file("thin_proxy.py", "# 1.x entry script");
    let old_manifest = scenario.write_legacy_file("compatibility.json", "from 1.x");
    let account = format!(
        "{}\\{}",
        std::env::var("USERDOMAIN").expect("USERDOMAIN is set on Windows"),
        std::env::var("USERNAME").expect("USERNAME is set on Windows")
    );
    let change_access = |arguments: &[&str]| {
        let outcome = Command::new("icacls")
            .arg(&scenario.default_destination)
            .args(arguments)
            .output()
            .expect("icacls can be started");
        assert!(outcome.status.success(), "the access list can be changed");
    };
    change_access(&["/deny", &format!("{account}:(AD,WD)")]);

    let cli_run = scenario.run_command("install", &["--yes"]);

    change_access(&["/remove:d", &account]);
    assert_refused(&cli_run);
    assert!(cli_run.output.contains("administrator"));
    assert!(cli_run.output.contains("--dest"));
    assert!(scenario.default_destination.join("thin_proxy.py").is_file());
    assert_eq!(
        fs::read_to_string(&old_manifest).expect("the old manifest is readable"),
        "from 1.x"
    );
}

#[test]
fn exit_code_3_without_a_terminal_and_without_yes_nothing_is_changed() {
    let scenario = Scenario::new("exit3");

    let cli_run = scenario.run_command("install", &[]);

    assert_eq!(cli_run.code, 3, "{}", cli_run.output);
    assert!(cli_run.output.contains("--yes"));
    assert!(!scenario.default_destination.exists());
}

#[test]
fn exit_code_4_a_running_bridge_executable_stops_the_install_before_any_change() {
    let scenario = Scenario::new("exit4");
    scenario.write_legacy_file("thin_proxy.py", "# 1.x entry script");
    let held_executable = scenario.default_destination.join(BRIDGE_EXECUTABLE_NAME);
    let holder = HeldProcess::start(&held_executable, "bridge");
    let original_size = fs::metadata(&held_executable)
        .expect("the holder image exists")
        .len();

    let cli_run = scenario.run_command("install", &["--yes"]);

    assert_eq!(cli_run.code, 4, "{}", cli_run.output);
    assert!(cli_run
        .output
        .contains(&format!("PID {}", holder.process_id())));
    assert!(cli_run.output.contains("Close the AI tools"));
    assert_eq!(
        fs::metadata(&held_executable)
            .expect("the image is still there")
            .len(),
        original_size
    );
    assert!(scenario.default_destination.join("thin_proxy.py").is_file());
    assert!(!scenario.default_destination.join("config.json").exists());
}

#[test]
fn exit_code_5_a_cleanup_that_stops_midway_reports_what_is_left() {
    let scenario = Scenario::new("exit5");
    scenario.write_legacy_file("config.py", "# removed before the stop");
    let held_path = scenario.write_legacy_file("thin_proxy.py", "# cannot be deleted");
    scenario.write_legacy_file("untrusted_text.py", "# listed after the stop");
    scenario.write_legacy_file("my-notes.txt", "not a file of any release");
    // Keep the file open without delete sharing, so that removing it fails.
    let _held_file: File = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_ONLY)
        .open(&held_path)
        .expect("the file can be held open");

    let cli_run = scenario.run_command("install", &["--yes"]);

    assert_eq!(cli_run.code, 5, "{}", cli_run.output);
    assert!(cli_run.output.contains("not removed"));
    // The new executable was placed and checked before the clean-up began, and it runs.
    assert!(cli_run.output.contains("Placed "));
    assert!(!cli_run.output.contains("failed its self-check"));
    let placed_executable = scenario.default_destination.join(BRIDGE_EXECUTABLE_NAME);
    assert!(placed_executable.is_file());
    let placed_run =
        scenario
            .sandbox
            .run(&placed_executable, &["version"], scenario.sandbox.root());
    assert_eq!(placed_run.code, 0, "{}", placed_run.output);
    assert!(!scenario.default_destination.join("config.py").exists());
    assert!(scenario.default_destination.join("thin_proxy.py").is_file());
    assert!(scenario
        .default_destination
        .join("untrusted_text.py")
        .is_file());
    assert!(scenario.default_destination.join("my-notes.txt").is_file());
}

#[test]
fn deploy_judgment_1_two_plugins_in_one_layer_stop_the_plan_unless_dest_is_given() {
    let scenario = Scenario::new("judge1");
    scenario
        .sandbox
        .write_plugin("Game/Plugins/Another/UAIPCopy");

    let refused = scenario.run_command("install", &["--dry-run"]);
    let destination = scenario.sandbox.path("chosen");
    let named = scenario.run_command(
        "install",
        &["--dry-run", "--dest", &destination.to_string_lossy()],
    );

    assert_refused(&refused);
    assert!(refused.output.contains("more than one UAIP plugin"));
    assert_eq!(named.code, 0, "{}", named.output);
}

#[test]
fn deploy_judgment_2_a_destination_that_is_a_link_is_refused() {
    let scenario = Scenario::new("judge2");
    let real_folder = scenario.sandbox.path("real");
    fs::create_dir_all(&real_folder).expect("the target folder can be created");
    let link_path = scenario.sandbox.path("linked");
    make_junction(&link_path, &real_folder);

    let cli_run = scenario.run_command(
        "install",
        &["--dry-run", "--dest", &link_path.to_string_lossy()],
    );

    // Remove the junction itself before the sandbox is deleted.
    fs::remove_dir(&link_path).expect("the junction can be removed");
    assert_refused(&cli_run);
    assert!(cli_run.output.contains("link"));
}

#[test]
fn deploy_judgment_3_a_destination_that_overlaps_a_protected_folder_is_refused() {
    let scenario = Scenario::new("judge3");
    let plugins_folder = scenario.sandbox.path("Game/Plugins");
    let project_folder = scenario.sandbox.path("Game");
    let plugin_directory = scenario
        .sandbox
        .path("Game/Plugins/UnrealAIIntegrationPlatform");
    let inside_plugin = plugin_directory.join("Bridge");

    for protected in [
        plugins_folder,
        project_folder,
        plugin_directory.clone(),
        inside_plugin,
    ] {
        let cli_run = scenario.run_command(
            "install",
            &["--dry-run", "--dest", &protected.to_string_lossy()],
        );

        assert_refused(&cli_run);
    }
}

#[test]
fn deploy_judgment_4_a_destination_nested_with_the_extracted_files_is_refused() {
    let scenario = Scenario::new("judge4");
    let inside_source = scenario.sandbox.path("package/out");
    let around_source = scenario.sandbox.root().to_path_buf();

    for destination in [inside_source, around_source] {
        let cli_run = scenario.run_command(
            "install",
            &["--dry-run", "--dest", &destination.to_string_lossy()],
        );

        assert_refused(&cli_run);
    }
}

#[test]
fn deploy_judgment_5_an_existing_destination_that_is_not_a_bridge_is_never_emptied() {
    let scenario = Scenario::new("judge5");
    let notes = scenario
        .sandbox
        .write("Game/Plugins/UAIPMCPBridge/holiday-photos.txt", "mine");
    let plain_file = scenario.sandbox.write("a-file", "not a folder");

    let not_a_bridge = scenario.run_command("install", &["--yes"]);
    let not_a_folder = scenario.run_command(
        "install",
        &["--yes", "--dest", &plain_file.to_string_lossy()],
    );
    scenario.write_legacy_file("thin_proxy.py", "# a file of a 1.x release");
    let bridge_like = scenario.run_command("install", &["--dry-run"]);

    assert_refused(&not_a_bridge);
    assert_refused(&not_a_folder);
    assert!(notes.is_file());
    assert_eq!(bridge_like.code, 0, "{}", bridge_like.output);
}

#[test]
fn every_exit_code_and_every_judgment_has_a_test_of_its_own() {
    let source = include_str!("cli_contract.rs");

    for number in EXIT_CODE_NUMBERS {
        let prefix = format!("fn exit_code_{number}_");
        assert!(source.contains(&prefix), "no test for exit code {number}");
    }
    for number in JUDGMENT_NUMBERS {
        let prefix = format!("fn deploy_judgment_{number}_");
        assert!(source.contains(&prefix), "no test for judgment {number}");
    }
}
