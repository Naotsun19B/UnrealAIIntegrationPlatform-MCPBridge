//! The tools the bridge serves: the five that are forwarded to the editor and the bridge's own
//! status and reload tools.
//!
//! [`BridgeHandler`] implements the MCP layer's `ToolHandler`. It holds the state the tools
//! share ([`Shared`]) and routes each call by name. While the startup configuration is
//! unusable the bridge fails closed: every tool except the status and reload tools refuses
//! with `ConfigValidationError`, and no editor is launched.

pub(crate) mod artifacts;
pub(crate) mod credentials;
pub(crate) mod describe_command;
pub(crate) mod envelope;
pub(crate) mod errors;
pub(crate) mod executable;
pub(crate) mod execute;
pub(crate) mod get_editor_status;
pub(crate) mod list_commands;
pub(crate) mod query_capabilities;
pub(crate) mod read_guide;
pub(crate) mod reload_config;
pub(crate) mod run_scenario;

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;

use crate::config::load::{Config, ConfigValidationError};
use crate::config::pinned::StartupSettings;
use crate::http::instance_proof::generate_challenge;
use crate::lifecycle::actor::LifecycleHandle;
use crate::lifecycle::version_cache::VersionCache;
use crate::mcp::dispatch::{ToolCall, ToolFuture, ToolHandler};

use executable::ExeFingerprint;

/// The error code of a call refused while the configuration is unusable.
const CONFIG_VALIDATION_ERROR_CODE: &str = "ConfigValidationError";

/// The state every tool shares.
pub(crate) struct Shared {
    /// The lifecycle actor.
    pub(crate) lifecycle: LifecycleHandle,
    /// The configuration in effect. A reload replaces it.
    pub(crate) config: Mutex<Config>,
    /// The error of the startup (or latest) configuration load, while it is unusable.
    pub(crate) config_error: Mutex<Option<ConfigValidationError>>,
    /// What is fixed at startup.
    pub(crate) startup: StartupSettings,
    /// The cached outcome of the version check.
    pub(crate) version_cache: Mutex<VersionCache>,
    /// The session id sent to the editor in place of the caller's. Minted once per process.
    pub(crate) session_id: String,
    /// The executable as it was at startup.
    pub(crate) exe: ExeFingerprint,
    /// Where `config.json` is read from.
    pub(crate) config_path: PathBuf,
    /// Requests hold it shared; a reload holds it exclusively, so no request runs on a
    /// half-replaced configuration. It is only ever tried, never waited for: a request may hold
    /// it for as long as an editor takes to start.
    pub(crate) reload_gate: tokio::sync::RwLock<()>,
    /// Counter for the JSON-RPC ids of forwarded requests.
    pub(crate) next_call_id: AtomicU64,
}

impl Shared {
    /// State for a bridge that starts with `initial_config` (or the defaults, with `config_error`
    /// set,
    /// when the file could not be read).
    pub(crate) fn new(
        lifecycle: LifecycleHandle,
        initial_config: Config,
        config_error: Option<ConfigValidationError>,
        startup: StartupSettings,
        config_path: PathBuf,
    ) -> Self {
        let session_id = format!("MCP-{}", &generate_challenge()[..32]);
        Self {
            lifecycle,
            config: Mutex::new(initial_config),
            config_error: Mutex::new(config_error),
            startup,
            version_cache: Mutex::new(VersionCache::new()),
            session_id,
            exe: ExeFingerprint::capture(),
            config_path,
            reload_gate: tokio::sync::RwLock::new(()),
            next_call_id: AtomicU64::new(1),
        }
    }

    /// A copy of the configuration in effect. In guest mode its `http_port` is the port the
    /// lifecycle actor chose from the endpoint descriptor, which requests must target.
    pub(crate) fn config_snapshot(&self) -> Config {
        let mut snapshot = self.configured_snapshot();
        let guest_port = self
            .lifecycle
            .guest_port()
            .filter(|_| snapshot.is_attach_only);
        if let Some(guest_port) = guest_port {
            snapshot.http_port = guest_port;
        }
        snapshot
    }

    /// A copy of the configuration exactly as it was loaded, without the guest-mode port.
    /// A reload compares the new file against this, so the port the descriptor chose is not
    /// mistaken for a change of the setting.
    pub(crate) fn configured_snapshot(&self) -> Config {
        lock(&self.config).clone()
    }

    /// The configuration error, while there is one.
    pub(crate) fn current_config_error(&self) -> Option<ConfigValidationError> {
        lock(&self.config_error).clone()
    }
}

/// Lock a mutex; a poisoned one still holds usable data (the tools never leave it half-written).
pub(crate) fn lock<T>(guarded_mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    guarded_mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The text a refused call carries while the configuration is unusable. It names the key at
/// fault and never a value.
pub(crate) fn fail_closed_message(validation_error: &ConfigValidationError) -> String {
    if validation_error.is_file_damaged() {
        format!(
            "The bridge's configuration could not be read, so no editor is launched and no command \
                is forwarded: {} Close the AI tool and run `repair`, or fix the file and call \
                uaip_reload_config.",
            validation_error.message
        )
    } else {
        format!(
            "The bridge's configuration is not valid, so no editor is launched and no command is \
                forwarded: {} Fix it in config.json and call uaip_reload_config.",
            validation_error.message
        )
    }
}

/// Routes tool calls.
pub(crate) struct BridgeHandler {
    shared_state: Arc<Shared>,
}

impl BridgeHandler {
    /// A handler over the shared state.
    pub(crate) fn new(shared_state: Arc<Shared>) -> Self {
        Self { shared_state }
    }
}

impl ToolHandler for BridgeHandler {
    fn call(&self, tool_call: ToolCall) -> ToolFuture {
        let shared_state = Arc::clone(&self.shared_state);
        Box::pin(async move { route(&shared_state, tool_call).await })
    }
}

/// Run the tool the call names, or refuse it while the configuration is unusable.
async fn route(shared_state: &Arc<Shared>, tool_call: ToolCall) -> Value {
    match tool_call.name.as_str() {
        get_editor_status::NAME => return get_editor_status::run(shared_state).await,
        reload_config::NAME => return reload_config::run(shared_state, &tool_call.arguments).await,
        _ => {}
    }
    if let Some(validation_error) = shared_state.current_config_error() {
        return envelope::bridge_failure(
            CONFIG_VALIDATION_ERROR_CODE,
            &fail_closed_message(&validation_error),
        );
    }
    match tool_call.name.as_str() {
        execute::NAME => execute::run(shared_state, tool_call).await,
        list_commands::NAME => list_commands::run(shared_state, tool_call).await,
        describe_command::NAME => describe_command::run(shared_state, tool_call).await,
        query_capabilities::NAME => query_capabilities::run(shared_state, tool_call).await,
        run_scenario::NAME => run_scenario::run(shared_state, tool_call).await,
        read_guide::NAME => read_guide::run(shared_state, tool_call).await,
        other => envelope::bridge_failure(
            envelope::INTERNAL_ERROR_CODE,
            &format!("The tool {other} is not available in this bridge yet."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load::ConfigErrorKind;

    /// A validation error of `kind` for the `http_port` key.
    fn validation_error(error_kind: ConfigErrorKind) -> ConfigValidationError {
        ConfigValidationError {
            kind: error_kind,
            key: Some("http_port".to_owned()),
            message: "http_port must be a number.".to_owned(),
        }
    }

    #[test]
    fn a_damaged_file_points_to_repair() {
        let text = fail_closed_message(&validation_error(ConfigErrorKind::NotJson));
        assert!(text.contains("repair"));
        assert!(text.contains("uaip_reload_config"));
    }

    #[test]
    fn a_bad_value_names_the_key_without_repair() {
        let text = fail_closed_message(&validation_error(ConfigErrorKind::InvalidValue));
        assert!(text.contains("http_port"));
        assert!(!text.contains("repair"));
    }
}
