//! Moving from a 1.x deployment to the executable, tested through the built executable: a UAIP
//! installed in the engine, a virtual environment that is in use, one that is held open, and a
//! `repair` run from the deployed executable itself.
//!
//! The processes that stand for a running 1.x bridge are copies of `cmd.exe` placed where the
//! in-use check looks (see `HeldProcess`); no real bridge or Python is started.

#![cfg(windows)]

mod cli_common;

use std::fs::{self, File};

use cli_common::{HeldProcess, Sandbox, Scenario, BRIDGE_EXECUTABLE_NAME};

/// The setting of an old config that the executable no longer honours.
const IGNORED_SETTING: &str = "allow_reload_bridge_code";

/// Whether a folder holds a file whose name starts with the prefix.
fn has_file_starting_with(folder: &std::path::Path, prefix: &str) -> bool {
    fs::read_dir(folder)
        .expect("the folder can be read")
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
}

#[test]
fn a_1x_deployment_of_an_engine_installed_plugin_is_migrated_and_the_config_kept() {
    let sandbox = Sandbox::new("engine");
    let engine_plugins = sandbox.path("UE_Fake/Engine/Plugins/Marketplace");
    let uproject_text = format!(
        "{{\"FileVersion\": 3, \"AdditionalPluginDirectories\": [{:?}]}}",
        engine_plugins.to_string_lossy()
    );
    let project_file = sandbox.write("Game/Game.uproject", &uproject_text);
    sandbox.write_plugin("UE_Fake/Engine/Plugins/Marketplace/UnrealAIIntegrationPlatform");
    let deployment = "UE_Fake/Engine/Plugins/Marketplace/UAIPMCPBridge";
    for legacy_file in ["thin_proxy.py", "config.py", "install/install.ps1"] {
        sandbox.write(&format!("{deployment}/{legacy_file}"), "# 1.x file");
    }
    sandbox.write(&format!("{deployment}/.venv/pyvenv.cfg"), "home = nowhere");
    sandbox.write(&format!("{deployment}/my-notes.txt"), "kept");
    let config_path = sandbox.write(
        &format!("{deployment}/config.json"),
        &format!(
            "{{\"uproject_path\": \"C:/First/First.uproject\", \"log_level\": \"debug\", \
             \"{IGNORED_SETTING}\": true}}"
        ),
    );
    sandbox.write("home/.claude/uaip/guides/index.md", "# old guide");
    let executable = sandbox.stage_executable("package");

    let cli_run = sandbox.run(
        &executable,
        &[
            "install",
            "--yes",
            "--project",
            &project_file.to_string_lossy(),
        ],
        sandbox.root(),
    );

    let destination = sandbox.path(deployment);
    assert_eq!(cli_run.code, 0, "{}", cli_run.output);
    assert!(destination.join(BRIDGE_EXECUTABLE_NAME).is_file());
    assert!(!destination.join("thin_proxy.py").exists());
    assert!(!destination.join("config.py").exists());
    assert!(!destination.join(".venv").exists());
    assert!(destination.join("my-notes.txt").is_file());
    let config: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&config_path).expect("the config is readable"))
            .expect("the config is still JSON");
    assert_eq!(config["uproject_path"], "C:/First/First.uproject");
    assert_eq!(config["log_level"], "debug");
    assert!(config.get(IGNORED_SETTING).is_none());
    assert!(cli_run.output.contains("shared by every project"));
    assert!(cli_run.output.contains("UAIP_UPROJECT_PATH"));
    assert!(cli_run.output.contains("1.x bridge"));
    assert!(sandbox.path("home/.claude/uaip/guides/index.md").is_file());
}

#[test]
fn a_running_virtual_environment_python_stops_the_install_before_any_change() {
    let scenario = Scenario::new("venvrun");
    scenario.write_legacy_file("thin_proxy.py", "# 1.x entry script");
    let python_image = scenario
        .default_destination
        .join(".venv/Scripts/python.exe");
    let holder = HeldProcess::start(&python_image, "python");

    let cli_run = scenario.run_command("install", &["--yes"]);

    assert_eq!(cli_run.code, 4, "{}", cli_run.output);
    assert!(cli_run
        .output
        .contains(&format!("PID {}", holder.process_id())));
    assert!(!scenario
        .default_destination
        .join(BRIDGE_EXECUTABLE_NAME)
        .exists());
    assert!(scenario.default_destination.join("thin_proxy.py").is_file());
    assert!(python_image.is_file());
}

#[test]
fn a_process_naming_the_entry_script_on_its_command_line_stops_the_install() {
    let scenario = Scenario::new("entryscript");
    let entry_script = scenario.write_legacy_file("thin_proxy.py", "# 1.x entry script");
    let launcher_image = scenario.sandbox.path("runtime/py.exe");
    let holder = HeldProcess::start(&launcher_image, &entry_script.to_string_lossy());

    let cli_run = scenario.run_command("install", &["--yes"]);

    assert_eq!(cli_run.code, 4, "{}", cli_run.output);
    assert!(cli_run
        .output
        .contains(&format!("PID {}", holder.process_id())));
    assert!(entry_script.is_file());
}

#[test]
fn an_unrelated_interpreter_does_not_stop_the_install() {
    let scenario = Scenario::new("unrelated");
    scenario.write_legacy_file("thin_proxy.py", "# 1.x entry script");
    let other_script = scenario.sandbox.path("elsewhere/thin_proxy.py");
    let launcher_image = scenario.sandbox.path("runtime/py.exe");
    let _holder = HeldProcess::start(&launcher_image, &other_script.to_string_lossy());

    let cli_run = scenario.run_command("install", &["--yes"]);

    assert_eq!(cli_run.code, 0, "{}", cli_run.output);
}

#[test]
fn a_virtual_environment_python_held_open_stops_the_cleanup_but_keeps_the_new_executable() {
    let scenario = Scenario::new("venvheld");
    scenario.write_legacy_file("thin_proxy.py", "# 1.x entry script");
    let python_path = scenario.write_legacy_file(".venv/Scripts/python.exe", "not a program");
    let _held_file: File = File::open(&python_path).expect("the file can be held open");

    let cli_run = scenario.run_command("install", &["--yes"]);

    assert_eq!(cli_run.code, 4, "{}", cli_run.output);
    assert!(scenario
        .default_destination
        .join(BRIDGE_EXECUTABLE_NAME)
        .is_file());
    assert!(scenario.default_destination.join("thin_proxy.py").is_file());
    assert!(python_path.is_file());
}

#[test]
fn repair_run_from_the_deployed_executable_ignores_its_own_process() {
    let scenario = Scenario::new("repair");
    let install = scenario.run_command("install", &["--yes"]);
    assert_eq!(install.code, 0, "{}", install.output);
    let deployed_executable = scenario.default_destination.join(BRIDGE_EXECUTABLE_NAME);
    fs::write(scenario.default_destination.join("config.json"), "not json")
        .expect("the config can be damaged");
    scenario.write_legacy_file("thin_proxy.py", "# left over from 1.x");
    let project_text = scenario.project_file.to_string_lossy().into_owned();

    let cli_run = scenario.sandbox.run(
        &deployed_executable,
        &["repair", "--yes", "--project", &project_text],
        scenario.sandbox.root(),
    );

    assert_eq!(cli_run.code, 0, "{}", cli_run.output);
    assert!(cli_run.output.contains("left as it is"));
    assert!(has_file_starting_with(
        &scenario.default_destination,
        "config.json.broken."
    ));
    assert!(!scenario.default_destination.join("thin_proxy.py").exists());
    assert!(deployed_executable.is_file());
}

#[test]
fn a_second_install_keeps_the_previous_executable_aside() {
    let scenario = Scenario::new("twice");
    assert_eq!(scenario.run_command("install", &["--yes"]).code, 0);

    let second = scenario.run_command("install", &["--yes"]);

    assert_eq!(second.code, 0, "{}", second.output);
    assert!(scenario
        .default_destination
        .join(BRIDGE_EXECUTABLE_NAME)
        .is_file());
    assert!(has_file_starting_with(
        &scenario.default_destination,
        "uaip-mcp-bridge."
    ));
}
