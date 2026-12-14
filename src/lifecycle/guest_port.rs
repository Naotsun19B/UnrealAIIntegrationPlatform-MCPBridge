//! Reading the endpoint descriptor a guest-mode bridge uses to find the editor's port.
//!
//! The descriptor is a hint written by the editor about where it listens. It is never trusted
//! for authorisation: an unusable descriptor is ignored without a message, and the caller
//! moves to a port only after a TCP connection to it succeeded.

use std::path::Path;

use serde_json::Value;

use super::identity::{ConfiguredProjectPath, PathComparison};

/// The largest descriptor that is read; a bigger file is ignored.
const ENDPOINT_DESCRIPTOR_MAX_BYTES: u64 = 1024;

/// The only transport mode whose descriptor a guest-mode bridge follows.
const ENDPOINT_DESCRIPTOR_MCP_ONLY_MODE: &str = "MCPOnly";

/// The descriptor key that names the transport mode.
const ENDPOINT_DESCRIPTOR_MODE_KEY: &str = "Mode";

/// The descriptor key that names the project the editor has open.
const ENDPOINT_DESCRIPTOR_PROJECT_FILE_PATH_KEY: &str = "ProjectFilePath";

/// The descriptor key that holds the port.
const ENDPOINT_DESCRIPTOR_PORT_KEY: &str = "Port";

/// Read the descriptor's port when it names this project's MCP-only transport.
///
/// Returns `None` for every unusable case (missing file, oversized file, malformed JSON, a
/// different project, another mode, a port outside 1 to 65535), so the caller treats them all
/// alike and keeps the configured port.
pub(crate) fn read_endpoint_descriptor_port(
    descriptor_path: &Path,
    configured_project: &ConfiguredProjectPath,
) -> Option<u16> {
    // Every failure below means "the descriptor is unusable", which the caller treats alike.
    let descriptor_size = std::fs::metadata(descriptor_path).ok()?.len();
    if descriptor_size > ENDPOINT_DESCRIPTOR_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(descriptor_path).ok()?;
    let descriptor: Value = serde_json::from_slice(&bytes).ok()?;
    let fields = descriptor.as_object()?;

    let mode = fields
        .get(ENDPOINT_DESCRIPTOR_MODE_KEY)
        .and_then(Value::as_str);
    if mode != Some(ENDPOINT_DESCRIPTOR_MCP_ONLY_MODE) {
        return None;
    }

    let descriptor_project = fields
        .get(ENDPOINT_DESCRIPTOR_PROJECT_FILE_PATH_KEY)
        .and_then(Value::as_str)
        .filter(|project| !project.is_empty())?;
    // The path is compared lexically, like a path a peer reports, without resolving it.
    if configured_project.compare(descriptor_project) != PathComparison::Match {
        return None;
    }

    // `as_u64` is `None` for a boolean and for a float, so `true` is never read as port 1.
    let raw_port = fields
        .get(ENDPOINT_DESCRIPTOR_PORT_KEY)
        .and_then(Value::as_u64)?;
    u16::try_from(raw_port).ok().filter(|port| *port != 0)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// File name of the descriptor the tests write.
    const DESCRIPTOR_FILE_NAME: &str = "EditorEndpoint.json";

    /// The project path the tests configure.
    const PROJECT: &str = "C:/Work/Game/Game.uproject";

    /// A descriptor file in its own temporary folder, removed when dropped.
    struct TempDescriptor {
        /// The folder that holds the descriptor.
        directory: PathBuf,
    }

    impl TempDescriptor {
        /// Write `content` as the descriptor of a test named `name`.
        fn new(name: &str, content: &str) -> Self {
            let directory =
                std::env::temp_dir().join(format!("guest_port_{name}_{}", std::process::id()));
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(DESCRIPTOR_FILE_NAME), content).unwrap();
            Self { directory }
        }

        /// The path of the descriptor file.
        fn path(&self) -> PathBuf {
            self.directory.join(DESCRIPTOR_FILE_NAME)
        }
    }

    impl Drop for TempDescriptor {
        fn drop(&mut self) {
            // Best-effort cleanup of a temporary folder; a leftover folder is harmless.
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    /// Read the port from a descriptor holding `content`.
    fn read(name: &str, content: &str) -> Option<u16> {
        let temp_descriptor = TempDescriptor::new(name, content);
        let configured_project = ConfiguredProjectPath::from_config_value(PROJECT);
        read_endpoint_descriptor_port(&temp_descriptor.path(), &configured_project)
    }

    /// A descriptor of this project whose `Port` is the given JSON text.
    fn descriptor_with_port(port: &str) -> String {
        format!(r#"{{"Mode": "MCPOnly", "ProjectFilePath": "{PROJECT}", "Port": {port}}}"#)
    }

    #[test]
    fn a_descriptor_of_this_project_gives_its_port() {
        assert_eq!(read("valid", &descriptor_with_port("9100")), Some(9100));
    }

    #[test]
    fn a_missing_descriptor_gives_nothing() {
        let configured_project = ConfiguredProjectPath::from_config_value(PROJECT);
        let missing_path = std::env::temp_dir().join("guest_port_no_such_file.json");

        assert_eq!(
            read_endpoint_descriptor_port(&missing_path, &configured_project),
            None
        );
    }

    #[test]
    fn an_oversized_descriptor_is_ignored() {
        let text = format!("{}{}", descriptor_with_port("9100"), " ".repeat(2000));

        assert_eq!(read("oversized", &text), None);
    }

    #[test]
    fn a_malformed_or_non_object_descriptor_is_ignored() {
        assert_eq!(read("malformed", "{\"Mode\": "), None);
        assert_eq!(read("array", "[9100]"), None);
    }

    #[test]
    fn another_mode_or_another_project_is_ignored() {
        let other_mode = descriptor_with_port("9100").replace("MCPOnly", "Full");
        let other_project = descriptor_with_port("9100").replace("Game/Game", "Other/Other");
        let no_project = descriptor_with_port("9100").replace(PROJECT, "");

        assert_eq!(read("other_mode", &other_mode), None);
        assert_eq!(read("other_project", &other_project), None);
        assert_eq!(read("no_project", &no_project), None);
    }

    #[test]
    fn a_port_that_is_not_an_integer_in_range_is_ignored() {
        for port in ["true", "0", "65536", "-1", "9100.5", "\"9100\"", "null"] {
            assert_eq!(
                read("bad_port", &descriptor_with_port(port)),
                None,
                "{port}"
            );
        }
        assert_eq!(
            read("highest_port", &descriptor_with_port("65535")),
            Some(65535)
        );
    }
}
