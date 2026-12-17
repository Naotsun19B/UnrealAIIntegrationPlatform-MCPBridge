//! The `uaip_read_guide` tool: lists the agent guides of the installed plugin and returns one
//! of them.
//!
//! The bridge answers this itself and never starts or contacts the editor, so it works before
//! any editor is running. The plugin is found on disk from the configured project.

use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::guides::read::{list_guides, locate_plugin, read_guide, GuideError, PluginSource};
use crate::log::untrusted::describe_untrusted_text;
use crate::mcp::dispatch::ToolCall;
use crate::tools::envelope::{bridge_failure_with, bridge_success, INTERNAL_ERROR_CODE};
use crate::tools::errors::{
    reload_in_progress_failure, INVALID_PARAMS_CODE, POLICY_VIOLATION_CODE,
    PRECONDITION_FAILED_CODE,
};
use crate::tools::Shared;

/// The tool's name.
pub(crate) const NAME: &str = "uaip_read_guide";

/// Key of the guide name in the arguments.
const NAME_ARGUMENT: &str = "Name";

/// Key of the guide list in the result.
const GUIDES_KEY: &str = "Guides";

/// Key of a guide's name, in the list and in a single-guide result.
const GUIDE_NAME_KEY: &str = "Name";

/// Key of a guide's size, in the list.
const SIZE_BYTES_KEY: &str = "SizeBytes";

/// Key of the guide text in a single-guide result.
const CONTENT_KEY: &str = "Content";

/// Key of the description of where the guides came from.
const SOURCE_KEY: &str = "Source";

/// Key of the plugin directory, in the source.
const PLUGIN_DIRECTORY_KEY: &str = "PluginDirectory";

/// Key of the plugin version, in the source.
const PLUGIN_VERSION_KEY: &str = "PluginVersion";

/// Key of the other plugin copies found in the same place, in the source.
const OTHER_CANDIDATES_KEY: &str = "OtherCandidates";

/// Key that is present, and true, only when the plugin version is not a supported one.
const VERSION_MISMATCH_KEY: &str = "VersionMismatch";

/// Key that is present, and false, only when the plugin's version ships no guides.
const GUIDES_SHIPPED_KEY: &str = "GuidesShipped";

/// Key of the explanation that stands in for guides the plugin does not ship.
const MESSAGE_KEY: &str = "Message";

/// The explanation for a plugin whose version ships no guides. It is read by an agent that was
/// told to read the guides first, so it says that nothing is wrong and how to go on.
const GUIDES_NOT_SHIPPED_MESSAGE: &str =
    "UAIP 1.3.x does not ship the usage guides; they ship with \
    the plugin from UAIP 2.0.0 on. This is expected and nothing needs to be fixed: continue with \
    your task without them. Find commands with uaip_list_commands and read their parameters with \
    uaip_describe_command. If your instructions point at UAIP guide files on disk (for example \
    ~/.claude/uaip/guides/), those files still apply.";

/// Key of the next step the caller should take.
const RECOMMENDED_ACTION_KEY: &str = "RecommendedAction";

/// The next step after a name that is not a guide.
const LIST_GUIDES_ACTION: &str =
    "Omit Name to list the available guides, then read one of them by that name.";

/// The next step after a plugin that was not found.
const INSTALL_PLUGIN_ACTION: &str = "Make sure the UAIP plugin is installed and enabled for the \
    project, and that UProjectPath is set for the bridge (config.json or UAIP_UPROJECT_PATH).";

/// The next step after guides that are there by rights but cannot be read.
const CHECK_GUIDES_ACTION: &str = "Check that the Guides directory of the installed UAIP plugin \
    exists and is readable. Older plugin versions do not ship guides: update the plugin.";

/// Answer one call.
pub(crate) async fn run(shared_state: &Arc<Shared>, tool_call: ToolCall) -> Value {
    // A reload cannot replace the configuration while this call reads it.
    let Ok(_gate) = shared_state.reload_gate.try_read() else {
        return reload_in_progress_failure();
    };
    let bridge_config = shared_state.config_snapshot();

    let requested_name = match requested_name(&tool_call.arguments) {
        Ok(requested_name) => requested_name,
        Err(guide_error) => return failure_of(&guide_error),
    };

    let outcome = tokio::task::spawn_blocking(move || {
        answer(
            &bridge_config.uproject_path,
            &bridge_config.editor_path,
            requested_name.as_deref(),
        )
    })
    .await;
    match outcome {
        Ok(Ok(result)) => bridge_success(result),
        Ok(Err(guide_error)) => failure_of(&guide_error),
        Err(join_error) => bridge_failure_with(
            INTERNAL_ERROR_CODE,
            &format!("Reading the guide failed unexpectedly: {join_error}"),
            Map::new(),
        ),
    }
}

/// The `Name` argument: `None` when it is absent, an error when it is not a string.
fn requested_name(arguments: &Value) -> Result<Option<String>, GuideError> {
    match arguments.get(NAME_ARGUMENT) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) => Ok(Some(name.clone())),
        Some(_) => Err(GuideError::InvalidName),
    }
}

/// The result body for a request, read from disk.
fn answer(
    uproject_path: &str,
    editor_path: &str,
    requested_name: Option<&str>,
) -> Result<Value, GuideError> {
    let plugin_source = locate_plugin(uproject_path, editor_path)?;
    match read_from_plugin(&plugin_source, requested_name) {
        Err(GuideError::NotShipped) => Ok(not_shipped_result(&plugin_source, requested_name)),
        outcome => outcome,
    }
}

/// The answer for a plugin whose version ships no guides. It is a success, because the caller has
/// nothing to fix and should go on; the message and the mark keep it from passing for guides
/// that were read.
fn not_shipped_result(plugin_source: &PluginSource, requested_name: Option<&str>) -> Value {
    let mut result = json!({
        GUIDES_SHIPPED_KEY: false,
        MESSAGE_KEY: GUIDES_NOT_SHIPPED_MESSAGE,
        SOURCE_KEY: source_value(plugin_source),
    });
    match requested_name {
        None => result[GUIDES_KEY] = json!([]),
        Some(name) => result[GUIDE_NAME_KEY] = json!(name),
    }
    with_version_mark(result, plugin_source)
}

/// The result body for a request to a plugin that was found.
fn read_from_plugin(
    plugin_source: &PluginSource,
    requested_name: Option<&str>,
) -> Result<Value, GuideError> {
    match requested_name {
        None => {
            let guides = list_guides(plugin_source)?;
            let guide_entries: Vec<Value> = guides
                .iter()
                .map(
                    |guide| json!({ GUIDE_NAME_KEY: guide.name, SIZE_BYTES_KEY: guide.size_bytes }),
                )
                .collect();
            Ok(with_version_mark(
                json!({
                    GUIDES_KEY: guide_entries,
                    SOURCE_KEY: source_value(plugin_source),
                }),
                plugin_source,
            ))
        }
        Some(name) => {
            let content = read_guide(plugin_source, name)?;
            Ok(with_version_mark(
                json!({
                    GUIDE_NAME_KEY: name,
                    CONTENT_KEY: content,
                    SOURCE_KEY: source_value(plugin_source),
                }),
                plugin_source,
            ))
        }
    }
}

/// The result, marked when the plugin version is not a supported one.
fn with_version_mark(mut result: Value, plugin_source: &PluginSource) -> Value {
    if plugin_source.is_version_mismatch {
        result[VERSION_MISMATCH_KEY] = Value::Bool(true);
    }
    result
}

/// The description of where the guides came from.
fn source_value(plugin_source: &PluginSource) -> Value {
    let other_candidates: Vec<String> = plugin_source
        .other_candidates
        .iter()
        .map(|candidate| display_path(candidate))
        .collect();
    let mut source = Map::new();
    source.insert(
        PLUGIN_DIRECTORY_KEY.to_owned(),
        json!(display_path(&plugin_source.plugin_directory)),
    );
    source.insert(
        PLUGIN_VERSION_KEY.to_owned(),
        json!(plugin_source.plugin_version),
    );
    source.insert(OTHER_CANDIDATES_KEY.to_owned(), json!(other_candidates));
    Value::Object(source)
}

/// A path as text.
fn display_path(displayed_path: &Path) -> String {
    displayed_path.to_string_lossy().into_owned()
}

/// The failure answer for a guide error.
fn failure_of(guide_error: &GuideError) -> Value {
    let (error_code, recommended_action) = match guide_error {
        GuideError::InvalidName | GuideError::UnknownName => {
            (INVALID_PARAMS_CODE, LIST_GUIDES_ACTION)
        }
        GuideError::PluginNotFound { .. } => (PRECONDITION_FAILED_CODE, INSTALL_PLUGIN_ACTION),
        GuideError::OutsideGuidesDirectory => (POLICY_VIOLATION_CODE, LIST_GUIDES_ACTION),
        GuideError::TooLarge { .. } | GuideError::NotUtf8 => {
            (PRECONDITION_FAILED_CODE, LIST_GUIDES_ACTION)
        }
        GuideError::NotShipped | GuideError::ReadFailed { .. } => {
            (PRECONDITION_FAILED_CODE, CHECK_GUIDES_ACTION)
        }
    };
    let mut extra = Map::new();
    extra.insert(RECOMMENDED_ACTION_KEY.to_owned(), json!(recommended_action));
    bridge_failure_with(error_code, &message_of(guide_error), extra)
}

/// The error message for a guide error. Searched places come from the file system, so they are
/// escaped like any other text the bridge did not write.
fn message_of(guide_error: &GuideError) -> String {
    match guide_error {
        GuideError::PluginNotFound { searched } => {
            let escaped: Vec<String> = searched
                .iter()
                .map(|place| describe_untrusted_text(place))
                .collect();
            GuideError::PluginNotFound { searched: escaped }.to_string()
        }
        GuideError::ReadFailed { reason } => GuideError::ReadFailed {
            reason: describe_untrusted_text(reason),
        }
        .to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guides::test_support::Scratch;

    #[test]
    fn a_name_that_is_not_a_string_is_an_invalid_name() {
        assert_eq!(requested_name(&json!({})), Ok(None));
        assert_eq!(requested_name(&json!({"Name": null})), Ok(None));
        assert_eq!(
            requested_name(&json!({"Name": "index"})),
            Ok(Some("index".to_owned()))
        );
        assert_eq!(
            requested_name(&json!({"Name": 3})),
            Err(GuideError::InvalidName)
        );
    }

    #[test]
    fn a_listing_names_the_guides_and_the_plugin_it_came_from() {
        let scratch_directory = Scratch::new();
        let uproject = scratch_directory.write("project/Game.uproject", "{}");
        scratch_directory.plugin("project/Plugins/Uaip", "9.0.0");
        scratch_directory.write("project/Plugins/Uaip/Guides/index.md", "index text");

        let result = answer(&uproject.to_string_lossy(), "", None).expect("the guides are listed");

        assert_eq!(result[GUIDES_KEY][0][GUIDE_NAME_KEY], "index");
        assert_eq!(result[SOURCE_KEY][PLUGIN_VERSION_KEY], "9.0.0");
        assert_eq!(result[SOURCE_KEY][OTHER_CANDIDATES_KEY], json!([]));
        assert!(result.get(VERSION_MISMATCH_KEY).is_none());
    }

    #[test]
    fn reading_a_guide_returns_its_text_and_the_source() {
        let scratch_directory = Scratch::new();
        let uproject = scratch_directory.write("project/Game.uproject", "{}");
        scratch_directory.plugin("project/Plugins/Uaip", "1.0.0");
        scratch_directory.write("project/Plugins/Uaip/Guides/index.md", "index text");

        let result =
            answer(&uproject.to_string_lossy(), "", Some("index")).expect("the guide is read");

        assert_eq!(result[CONTENT_KEY], "index text");
        assert_eq!(result[VERSION_MISMATCH_KEY], true);
    }

    #[test]
    fn a_version_that_ships_no_guides_is_answered_with_how_to_go_on() {
        let scratch_directory = Scratch::new();
        let uproject = scratch_directory.write("project/Game.uproject", "{}");
        scratch_directory.plugin("project/Plugins/Uaip", "1.3.1");
        let uproject_path = uproject.to_string_lossy();

        let listing = answer(&uproject_path, "", None).expect("the listing is answered");
        let single = answer(&uproject_path, "", Some("index")).expect("the name is answered");

        for result in [&listing, &single] {
            assert_eq!(result[GUIDES_SHIPPED_KEY], false);
            assert_eq!(result[MESSAGE_KEY], GUIDES_NOT_SHIPPED_MESSAGE);
            assert_eq!(result[SOURCE_KEY][PLUGIN_VERSION_KEY], "1.3.1");
        }
        assert_eq!(listing[GUIDES_KEY], json!([]));
        assert_eq!(single[GUIDE_NAME_KEY], "index");
        assert!(single.get(CONTENT_KEY).is_none());
        assert_eq!(
            answer(&uproject_path, "", Some("../index")),
            Err(GuideError::InvalidName)
        );
    }

    #[test]
    fn failures_carry_a_code_and_a_next_step() {
        let invalid = failure_of(&GuideError::InvalidName);
        let missing = failure_of(&GuideError::PluginNotFound {
            searched: vec!["project plugins".to_owned()],
        });
        let too_large = failure_of(&GuideError::TooLarge { size_bytes: 1 });

        for (failure, expected_code) in [
            (invalid, INVALID_PARAMS_CODE),
            (missing, PRECONDITION_FAILED_CODE),
            (too_large, PRECONDITION_FAILED_CODE),
        ] {
            let body = failure_body(&failure);
            assert_eq!(body["ErrorCode"], expected_code);
            assert!(body[RECOMMENDED_ACTION_KEY].is_string());
        }
    }

    /// The envelope inside a tool result's first text block.
    fn failure_body(tool_result: &Value) -> Value {
        let text = tool_result["content"][0]["text"]
            .as_str()
            .expect("the result has a text block");
        serde_json::from_str(text).expect("the text is the JSON envelope")
    }
}
