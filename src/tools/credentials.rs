//! Building the credentials for one authenticated request to the editor.
//!
//! A bearer token is attached only when a role is configured and only after the editor behind
//! the port proved it holds this project's secret. The proof is consumed by the one request it
//! authorizes, so every authenticated request verifies the instance first. When the proof
//! fails, no token is sent and the request goes out anonymously (the editor then refuses it).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::load::Config;
use crate::http::client::{AuthorizedBearer, Credentials};
use crate::http::instance_proof::{verify_instance, EXPECTED_MODE};
use crate::log;
use crate::log::redact::register_secret;
use crate::log::untrusted::describe_untrusted_text;

/// Name the log lines of this module carry.
const LOGGER: &str = "thin_proxy";

/// The role token to present: the configured token, else the one in the role token file.
///
/// Empty when no role is configured, or when the file is missing or unreadable (that is
/// logged). A token read from a file is registered as a secret so that logs never show it.
pub(crate) fn resolve_role_bearer_token(current_config: &Config) -> String {
    if !current_config.role_token.is_empty() {
        return current_config.role_token.expose().to_owned();
    }
    if current_config.role_name.is_empty() {
        return String::new();
    }
    let Some(path) = current_config.resolved_role_token_file() else {
        return String::new();
    };
    match std::fs::read(&path) {
        Ok(bytes) => {
            let token = String::from_utf8_lossy(&bytes).trim().to_owned();
            if token.is_empty() {
                log::warning(LOGGER, "The role token file is empty.");
            } else {
                register_secret(&token);
            }
            token
        }
        Err(read_error) => {
            log::warning(
                LOGGER,
                &format!(
                    "Could not read the role token file for role '{}': {}",
                    describe_untrusted_text(&current_config.role_name),
                    read_error.kind()
                ),
            );
            String::new()
        }
    }
}

/// The directory of the project the configuration names.
pub(crate) fn project_directory(current_config: &Config) -> PathBuf {
    Path::new(&current_config.uproject_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

/// Whether a role is configured, so that requests carry a bearer token.
pub(crate) fn is_role_used(current_config: &Config) -> bool {
    !current_config.role_name.is_empty() || !current_config.role_token.is_empty()
}

/// Credentials for one request. Verifies the instance first; on a failed verification the
/// reason is logged and the request is anonymous.
pub(crate) async fn next_credentials(current_config: &Config) -> Credentials {
    if !is_role_used(current_config) {
        return Credentials::Anonymous;
    }
    let timeout = Duration::from_secs(current_config.handshake_timeout_seconds);
    let proof = match verify_instance(
        current_config.http_port,
        &project_directory(current_config),
        EXPECTED_MODE,
        timeout,
    )
    .await
    {
        Ok(proof) => proof,
        Err(verification_error) => {
            log::warning(
                LOGGER,
                &format!(
                    "The editor could not be verified, so no role token is sent: {}",
                    describe_untrusted_text(&verification_error.reason)
                ),
            );
            return Credentials::Anonymous;
        }
    };
    let token = resolve_role_bearer_token(current_config);
    if token.is_empty() {
        return Credentials::Anonymous;
    }
    match AuthorizedBearer::new(proof, &token) {
        Ok(bearer) => Credentials::Bearer(bearer),
        Err(_) => {
            log::warning(LOGGER, "The role token cannot be sent as a header value.");
            Credentials::Anonymous
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load::{load_config, Secret};

    fn base_config() -> Config {
        load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
            .unwrap()
            .config
    }

    #[test]
    fn a_configured_token_wins() {
        let mut current_config = base_config();
        current_config.role_token = Secret::new("direct".to_owned());
        current_config.role_name = "agent".to_owned();
        assert_eq!(resolve_role_bearer_token(&current_config), "direct");
    }

    #[test]
    fn no_role_means_no_token() {
        assert_eq!(resolve_role_bearer_token(&base_config()), "");
    }

    #[test]
    fn a_token_is_read_from_the_file_and_trimmed() {
        let directory = std::env::temp_dir().join("uaip_bridge_role_token_test");
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join("agent.token");
        std::fs::write(&file, "  file-token \r\n").unwrap();
        let mut current_config = base_config();
        current_config.role_name = "agent".to_owned();
        current_config.role_token_file = file.to_string_lossy().into_owned();
        assert_eq!(resolve_role_bearer_token(&current_config), "file-token");
        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_missing_file_gives_an_empty_token() {
        let mut current_config = base_config();
        current_config.role_name = "agent".to_owned();
        current_config.role_token_file = "no-such-dir/agent.token".to_owned();
        assert_eq!(resolve_role_bearer_token(&current_config), "");
    }
}
