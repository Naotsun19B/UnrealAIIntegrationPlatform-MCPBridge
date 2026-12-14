//! Startup pinning of the settings that gate what a reload may change.
//!
//! A reload re-reads `config.json`. If a reload could change the settings that decide what a
//! reload may do, an agent that can write the file could widen its own permissions. These
//! 11 settings are therefore captured once at startup and put back after every reload; a
//! change to the file takes effect only after the bridge restarts. Raw values are pinned,
//! not resolved ones: the token paths derived from the project are derived again after a
//! reload from the pinned (empty) setting and the new project path.

use crate::config::load::Config;

/// The name of the environment variable that skips the version compatibility check.
pub(crate) const SKIP_VERSION_CHECK_ENVVAR: &str = "UAIP_BRIDGE_SKIP_VERSION_CHECK";

/// The name of the ignored setting for re-reading the bridge's own code, as it is listed in
/// `StartupSettings::ignored_settings`.
pub(crate) const IGNORED_BRIDGE_CODE_SETTING: &str = "allow_reload_bridge_code";

/// The (lower-cased) values of `SKIP_VERSION_CHECK_ENVVAR` that turn the skip on.
const SKIP_ENABLED_VALUES: [&str; 2] = ["1", "true"];

/// The (lower-cased) values of `SKIP_VERSION_CHECK_ENVVAR` that leave the skip off.
const SKIP_DISABLED_VALUES: [&str; 2] = ["0", "false"];

/// The name of the environment variable that the bridge accepts and ignores.
const ALLOW_RELOAD_BRIDGE_CODE_ENVVAR: &str = "UAIP_ALLOW_RELOAD_BRIDGE_CODE";

/// The `config.json` keys of the pinned settings, which is also how a change is reported.
mod pinned_keys {
    /// Key of `Config::is_reload_launch_command_allowed`.
    pub(super) const ALLOW_RELOAD_LAUNCH_COMMAND: &str = "allow_reload_launch_command";

    /// Key of `Config::is_reload_uaip_ini_override_allowed`.
    pub(super) const ALLOW_RELOAD_UAIP_INI_OVERRIDE: &str = "allow_reload_uaip_ini_override";

    /// Key of `Config::is_reload_engine_command_arguments_allowed`.
    pub(super) const ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS: &str =
        "allow_reload_engine_command_arguments";

    /// Key of `Config::is_reload_project_switch_allowed`.
    pub(super) const ALLOW_RELOAD_PROJECT_SWITCH: &str = "allow_reload_project_switch";

    /// Key of `Config::is_reload_bridge_code_allowed`.
    pub(super) const ALLOW_RELOAD_BRIDGE_CODE: &str = super::IGNORED_BRIDGE_CODE_SETTING;

    /// Key of `Config::is_unverified_attach_allowed`.
    pub(super) const ALLOW_UNVERIFIED_ATTACH: &str = "allow_unverified_attach";

    /// Key of `Config::is_unverified_port_owner_allowed`.
    pub(super) const ALLOW_UNVERIFIED_PORT_OWNER: &str = "allow_unverified_port_owner";

    /// Key of `Config::should_log_to_file`.
    pub(super) const LOG_TO_FILE: &str = "log_to_file";

    /// Key of `Config::role_name`.
    pub(super) const ROLE_NAME: &str = "role_name";

    /// Key of `Config::role_token_file`.
    pub(super) const ROLE_TOKEN_FILE: &str = "role_token_file";

    /// Key of `Config::auth_token_file`.
    pub(super) const AUTH_TOKEN_FILE: &str = "auth_token_file";
}

/// Number of pinned settings.
#[cfg(test)]
const PINNED_KEY_COUNT: usize = 11;

/// The pinned settings, in the order a change is reported.
#[cfg(test)]
const PINNED_KEY_NAMES: [&str; PINNED_KEY_COUNT] = [
    pinned_keys::ALLOW_RELOAD_LAUNCH_COMMAND,
    pinned_keys::ALLOW_RELOAD_UAIP_INI_OVERRIDE,
    pinned_keys::ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS,
    pinned_keys::ALLOW_RELOAD_PROJECT_SWITCH,
    pinned_keys::ALLOW_RELOAD_BRIDGE_CODE,
    pinned_keys::ALLOW_UNVERIFIED_ATTACH,
    pinned_keys::ALLOW_UNVERIFIED_PORT_OWNER,
    pinned_keys::LOG_TO_FILE,
    pinned_keys::ROLE_NAME,
    pinned_keys::ROLE_TOKEN_FILE,
    pinned_keys::AUTH_TOKEN_FILE,
];

/// The values of the pinned settings as they were at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinnedSettings {
    /// See `Config::is_reload_launch_command_allowed`.
    pub(crate) is_reload_launch_command_allowed: bool,

    /// See `Config::is_reload_uaip_ini_override_allowed`.
    pub(crate) is_reload_uaip_ini_override_allowed: bool,

    /// See `Config::is_reload_engine_command_arguments_allowed`.
    pub(crate) is_reload_engine_command_arguments_allowed: bool,

    /// See `Config::is_reload_project_switch_allowed`.
    pub(crate) is_reload_project_switch_allowed: bool,

    /// See `Config::is_reload_bridge_code_allowed`.
    pub(crate) is_reload_bridge_code_allowed: bool,

    /// See `Config::is_unverified_attach_allowed`.
    pub(crate) is_unverified_attach_allowed: bool,

    /// See `Config::is_unverified_port_owner_allowed`.
    pub(crate) is_unverified_port_owner_allowed: bool,

    /// See `Config::log_to_file`.
    pub(crate) should_log_to_file: bool,

    /// See `Config::role_name`.
    pub(crate) role_name: String,

    /// See `Config::role_token_file` (the raw setting, not the derived path).
    pub(crate) role_token_file: String,

    /// See `Config::auth_token_file` (the raw setting, not the derived path).
    pub(crate) auth_token_file: String,
}

impl PinnedSettings {
    /// Capture the pinned values of a configuration that loaded.
    pub(crate) fn capture(source_config: &Config) -> Self {
        Self {
            is_reload_launch_command_allowed: source_config.is_reload_launch_command_allowed,
            is_reload_uaip_ini_override_allowed: source_config.is_reload_uaip_ini_override_allowed,
            is_reload_engine_command_arguments_allowed: source_config
                .is_reload_engine_command_arguments_allowed,
            is_reload_project_switch_allowed: source_config.is_reload_project_switch_allowed,
            is_reload_bridge_code_allowed: source_config.is_reload_bridge_code_allowed,
            is_unverified_attach_allowed: source_config.is_unverified_attach_allowed,
            is_unverified_port_owner_allowed: source_config.is_unverified_port_owner_allowed,
            should_log_to_file: source_config.should_log_to_file,
            role_name: source_config.role_name.clone(),
            role_token_file: source_config.role_token_file.clone(),
            auth_token_file: source_config.auth_token_file.clone(),
        }
    }

    /// The pins used when the configuration could not be read at startup: every opt-in is
    /// off and the role and token files are unset, so that fixing the file and reloading
    /// cannot grant anything the bridge was not started with.
    fn safe_defaults() -> Self {
        Self {
            is_reload_launch_command_allowed: false,
            is_reload_uaip_ini_override_allowed: false,
            is_reload_engine_command_arguments_allowed: false,
            is_reload_project_switch_allowed: false,
            is_reload_bridge_code_allowed: false,
            is_unverified_attach_allowed: false,
            is_unverified_port_owner_allowed: false,
            should_log_to_file: false,
            role_name: String::new(),
            role_token_file: String::new(),
            auth_token_file: String::new(),
        }
    }

    /// Put the pinned values into `config`. Returns the names of the settings whose value
    /// the reload had changed, in `PINNED_KEY_NAMES` order, so that the caller can say that
    /// a restart is needed. Names only, never values.
    pub(crate) fn apply(&self, target_config: &mut Config) -> Vec<&'static str> {
        let mut changed = Vec::new();
        // The reported name is the `config.json` key of the setting, not the field's name.
        macro_rules! pin {
            ($field:ident, $key:expr) => {
                if target_config.$field != self.$field {
                    changed.push($key);
                    target_config.$field = self.$field.clone();
                }
            };
        }
        pin!(
            is_reload_launch_command_allowed,
            pinned_keys::ALLOW_RELOAD_LAUNCH_COMMAND
        );
        pin!(
            is_reload_uaip_ini_override_allowed,
            pinned_keys::ALLOW_RELOAD_UAIP_INI_OVERRIDE
        );
        pin!(
            is_reload_engine_command_arguments_allowed,
            pinned_keys::ALLOW_RELOAD_ENGINE_COMMAND_ARGUMENTS
        );
        pin!(
            is_reload_project_switch_allowed,
            pinned_keys::ALLOW_RELOAD_PROJECT_SWITCH
        );
        pin!(
            is_reload_bridge_code_allowed,
            pinned_keys::ALLOW_RELOAD_BRIDGE_CODE
        );
        pin!(
            is_unverified_attach_allowed,
            pinned_keys::ALLOW_UNVERIFIED_ATTACH
        );
        pin!(
            is_unverified_port_owner_allowed,
            pinned_keys::ALLOW_UNVERIFIED_PORT_OWNER
        );
        pin!(should_log_to_file, pinned_keys::LOG_TO_FILE);
        pin!(role_name, pinned_keys::ROLE_NAME);
        pin!(role_token_file, pinned_keys::ROLE_TOKEN_FILE);
        pin!(auth_token_file, pinned_keys::AUTH_TOKEN_FILE);
        changed
    }
}

/// Settings that are fixed at startup: the pinned keys and the version-check skip.
///
/// The skip is read from the environment only, once, and is not one of the pinned keys: it
/// is not in `config.json`, so a reload has nothing to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StartupSettings {
    /// The pinned keys.
    pub(crate) pinned: PinnedSettings,

    /// Whether the version compatibility check is skipped.
    pub(crate) should_skip_version_check: bool,

    /// The names of settings that were given but have no effect: the setting for re-reading
    /// the bridge's own code, and a skip value that is not a strict boolean. Names only,
    /// never values.
    pub(crate) ignored_settings: Vec<&'static str>,
}

impl StartupSettings {
    /// Capture the startup settings from a loaded configuration or, when it could not be
    /// loaded, the safe defaults.
    pub(crate) fn capture(
        config: Option<&Config>,
        read_environment_variable: &dyn Fn(&str) -> Option<String>,
    ) -> StartupSettings {
        let mut ignored_settings = Vec::new();
        let is_bridge_code_given = read_environment_variable(ALLOW_RELOAD_BRIDGE_CODE_ENVVAR)
            .is_some()
            || config.is_some_and(|loaded| {
                loaded
                    .config_loaded_keys
                    .iter()
                    .any(|key| key == pinned_keys::ALLOW_RELOAD_BRIDGE_CODE)
            });
        if is_bridge_code_given {
            ignored_settings.push(pinned_keys::ALLOW_RELOAD_BRIDGE_CODE);
        }

        // Only `true` and `1` turn the skip on. Any other value leaves the check running, so
        // a misspelling can never switch a safety check off; it is reported instead.
        let skip_value = read_environment_variable(SKIP_VERSION_CHECK_ENVVAR)
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty());
        let should_skip_version_check = skip_value
            .as_deref()
            .is_some_and(|value| SKIP_ENABLED_VALUES.contains(&value));
        let is_skip_value_unreadable = skip_value.as_deref().is_some_and(|value| {
            !SKIP_ENABLED_VALUES.contains(&value) && !SKIP_DISABLED_VALUES.contains(&value)
        });
        if is_skip_value_unreadable {
            ignored_settings.push(SKIP_VERSION_CHECK_ENVVAR);
        }

        StartupSettings {
            pinned: config.map_or_else(PinnedSettings::safe_defaults, PinnedSettings::capture),
            should_skip_version_check,
            ignored_settings,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::config::load::{load_config, Config};

    /// A configuration loaded from no file, so every setting has its default.
    fn default_config() -> Config {
        load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
            .expect("a missing config file loads the defaults")
            .config
    }

    #[test]
    fn eleven_keys_are_pinned() {
        assert_eq!(PINNED_KEY_NAMES.len(), PINNED_KEY_COUNT);
    }

    #[test]
    fn apply_restores_every_changed_key_and_names_it() {
        let startup = default_config();
        let pinned = PinnedSettings::capture(&startup);

        let mut reloaded = startup.clone();
        reloaded.is_reload_launch_command_allowed = true;
        reloaded.is_unverified_attach_allowed = true;
        reloaded.should_log_to_file = true;
        reloaded.role_name = "admin".to_owned();
        reloaded.role_token_file = "elsewhere.token".to_owned();
        reloaded.auth_token_file = "elsewhere.txt".to_owned();
        reloaded.http_port = 9999;

        let changed = pinned.apply(&mut reloaded);
        assert_eq!(
            changed,
            vec![
                "allow_reload_launch_command",
                "allow_unverified_attach",
                "log_to_file",
                "role_name",
                "role_token_file",
                "auth_token_file"
            ]
        );
        assert_eq!(PinnedSettings::capture(&reloaded), pinned);
        // Settings that are not pinned follow the reload.
        assert_eq!(reloaded.http_port, 9999);
    }

    #[test]
    fn apply_to_an_unchanged_configuration_reports_nothing() {
        let sample_config = default_config();
        let pinned = PinnedSettings::capture(&sample_config);
        let mut same = sample_config.clone();
        assert!(pinned.apply(&mut same).is_empty());
        assert_eq!(same, sample_config);
    }

    #[test]
    fn safe_defaults_grant_nothing() {
        let mut sample_config = default_config();
        sample_config.is_reload_project_switch_allowed = true;
        sample_config.is_unverified_port_owner_allowed = true;
        sample_config.role_name = "admin".to_owned();
        let changed = PinnedSettings::safe_defaults().apply(&mut sample_config);
        assert_eq!(
            changed,
            vec![
                "allow_reload_project_switch",
                "allow_unverified_port_owner",
                "role_name"
            ]
        );
        assert!(!sample_config.is_reload_project_switch_allowed);
    }

    #[test]
    fn the_version_check_skip_is_read_once_from_the_environment() {
        let on = |name: &str| (name == SKIP_VERSION_CHECK_ENVVAR).then(|| " True ".to_owned());
        let off = |_: &str| None;
        assert!(StartupSettings::capture(None, &on).should_skip_version_check);
        assert!(StartupSettings::capture(None, &on)
            .ignored_settings
            .is_empty());
        assert!(!StartupSettings::capture(None, &off).should_skip_version_check);
        assert_eq!(
            StartupSettings::capture(None, &off).pinned,
            PinnedSettings::safe_defaults()
        );
    }

    #[test]
    fn a_skip_value_that_is_not_a_strict_boolean_does_not_skip_and_is_reported() {
        for text in ["yes", "on", "2", "truee"] {
            let lookup = |name: &str| (name == SKIP_VERSION_CHECK_ENVVAR).then(|| text.to_owned());
            let startup = StartupSettings::capture(None, &lookup);
            assert!(!startup.should_skip_version_check, "{text}");
            assert_eq!(startup.ignored_settings, vec![SKIP_VERSION_CHECK_ENVVAR]);
        }
        for text in ["0", "false", "FALSE", ""] {
            let lookup = |name: &str| (name == SKIP_VERSION_CHECK_ENVVAR).then(|| text.to_owned());
            let startup = StartupSettings::capture(None, &lookup);
            assert!(!startup.should_skip_version_check, "{text}");
            assert!(startup.ignored_settings.is_empty(), "{text}");
        }
    }

    #[test]
    fn the_bridge_code_setting_is_reported_as_ignored_when_it_is_given() {
        let none = |_: &str| None;
        assert!(StartupSettings::capture(None, &none)
            .ignored_settings
            .is_empty());

        let from_environment =
            |name: &str| (name == ALLOW_RELOAD_BRIDGE_CODE_ENVVAR).then(|| "false".to_owned());
        assert_eq!(
            StartupSettings::capture(None, &from_environment).ignored_settings,
            vec![pinned_keys::ALLOW_RELOAD_BRIDGE_CODE]
        );

        let mut sample_config = default_config();
        sample_config.config_loaded_keys = vec![pinned_keys::ALLOW_RELOAD_BRIDGE_CODE.to_owned()];
        assert_eq!(
            StartupSettings::capture(Some(&sample_config), &none).ignored_settings,
            vec![pinned_keys::ALLOW_RELOAD_BRIDGE_CODE]
        );
    }
}
