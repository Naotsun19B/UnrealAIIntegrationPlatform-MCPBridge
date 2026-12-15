//! The shape of tool results: the bridge's own envelope and the conversion of an editor reply.
//!
//! Every result is one text part holding JSON plus the MCP `isError` flag. A success carries
//! its body under `Result`, and every failure the bridge reports carries `Success: false`,
//! an `ErrorCode` and an `ErrorMessage`.

use serde_json::{json, Map, Value};

use crate::tools::errors::jsonrpc_error_failure;

/// The error code of a failure that no more specific code describes.
pub(crate) const INTERNAL_ERROR_CODE: &str = "InternalError";

/// Key of the success flag in a UAIP envelope.
pub(crate) const SUCCESS_KEY: &str = "Success";

/// Key of the error code in a failed UAIP envelope.
pub(crate) const ERROR_CODE_KEY: &str = "ErrorCode";

/// Key of the error message in a failed UAIP envelope.
pub(crate) const ERROR_MESSAGE_KEY: &str = "ErrorMessage";

/// Key of the artifact list in a UAIP envelope.
pub(crate) const ARTIFACTS_KEY: &str = "Artifacts";

/// Key of the body of a result in a UAIP envelope.
pub(crate) const RESULT_KEY: &str = "Result";

/// Key of the content parts of an MCP result.
pub(crate) const CONTENT_KEY: &str = "content";

/// Key of the error flag of an MCP result.
pub(crate) const IS_ERROR_KEY: &str = "isError";

/// The longest `ErrorMessage` a failure carries, in characters.
const MAX_ERROR_MESSAGE_CHARACTERS: usize = 4096;

/// One MCP result with a single text part.
pub(crate) fn text_result(text: &str, is_error: bool) -> Value {
    let mut result = Map::new();
    result.insert(
        CONTENT_KEY.to_owned(),
        json!([{"type": "text", "text": text}]),
    );
    result.insert(IS_ERROR_KEY.to_owned(), Value::Bool(is_error));
    Value::Object(result)
}

/// A successful answer of one of the bridge's own tools, with its body under `Result`.
pub(crate) fn bridge_success(result: Value) -> Value {
    let mut envelope = Map::new();
    envelope.insert(SUCCESS_KEY.to_owned(), Value::Bool(true));
    envelope.insert(RESULT_KEY.to_owned(), result);
    envelope.insert(ARTIFACTS_KEY.to_owned(), json!([]));
    text_result(&Value::Object(envelope).to_string(), false)
}

/// A failure the bridge composes itself, with an `ErrorCode`.
pub(crate) fn bridge_failure(error_code: &str, error_message: &str) -> Value {
    bridge_failure_with(error_code, error_message, Map::new())
}

/// A failure with a `Result` body that tells the caller more than the message does.
pub(crate) fn bridge_failure_with_result(
    error_code: &str,
    error_message: &str,
    result: Map<String, Value>,
) -> Value {
    let mut extra = Map::new();
    extra.insert(RESULT_KEY.to_owned(), Value::Object(result));
    bridge_failure_with(error_code, error_message, extra)
}

/// Like [`bridge_failure`], with extra top-level fields merged in (for example a `Result`).
pub(crate) fn bridge_failure_with(
    error_code: &str,
    error_message: &str,
    extra: Map<String, Value>,
) -> Value {
    let mut envelope = Map::new();
    envelope.insert(SUCCESS_KEY.to_owned(), Value::Bool(false));
    envelope.insert(ERROR_CODE_KEY.to_owned(), json!(error_code));
    envelope.insert(
        ERROR_MESSAGE_KEY.to_owned(),
        json!(sanitize_error_message(error_message)),
    );
    // Always an object, so a caller can read a key under it without checking the body first.
    envelope.insert(RESULT_KEY.to_owned(), json!({}));
    envelope.insert(ARTIFACTS_KEY.to_owned(), json!([]));
    for (key, value) in extra {
        envelope.insert(key, value);
    }
    text_result(&Value::Object(envelope).to_string(), true)
}

/// An error message without control characters and at most 4096 characters long.
///
/// A run of line breaks or tabs becomes one space, so the sentences it separated stay apart.
fn sanitize_error_message(error_message: &str) -> String {
    let mut sanitized_message = String::with_capacity(error_message.len());
    for character in error_message.chars() {
        if !character.is_control() {
            sanitized_message.push(character);
        } else if character.is_whitespace() && !sanitized_message.ends_with(' ') {
            sanitized_message.push(' ');
        }
    }
    sanitized_message
        .trim_end()
        .chars()
        .take(MAX_ERROR_MESSAGE_CHARACTERS)
        .collect()
}

/// The UAIP payload inside an editor reply: `result.content[0].text` parsed as JSON.
pub(crate) fn read_uaip_payload(response: &Value) -> Option<Value> {
    let text = response
        .get("result")?
        .get(CONTENT_KEY)?
        .as_array()?
        .first()?
        .get("text")?
        .as_str()?;
    serde_json::from_str(text).ok()
}

/// Whether `value` is the JSON `false` (a missing or non-boolean value is not).
fn is_false(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(false)))
}

/// Convert a (possibly artifact-inlined) editor reply into the MCP result.
///
/// A JSON-RPC `error` becomes a failure envelope. Otherwise the reply's `result`
/// (`{}` when absent) is returned as one JSON text part, and `isError` is set when the UAIP
/// payload inside it reports `Success: false` (or, without a `Success` there, when the
/// result itself does).
pub(crate) fn editor_reply_to_result(reply: &Value) -> Value {
    if let Some(error) = reply.get("error") {
        return jsonrpc_error_failure(error);
    }
    let forwarded_result = reply.get("result").cloned().unwrap_or_else(|| json!({}));
    let is_error = match read_uaip_payload(reply) {
        Some(payload) if payload.get(SUCCESS_KEY).is_some() => is_false(payload.get(SUCCESS_KEY)),
        _ => is_false(forwarded_result.get(SUCCESS_KEY)),
    };
    text_result(&forwarded_result.to_string(), is_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(result: &Value) -> Value {
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[test]
    fn a_failure_carries_the_code_and_message() {
        let result = bridge_failure("NotAllowed", "no");
        assert_eq!(result["isError"], true);
        let body = text_of(&result);
        assert_eq!(body["Success"], false);
        assert_eq!(body["ErrorCode"], "NotAllowed");
        assert_eq!(body["ErrorMessage"], "no");
        assert_eq!(body["Result"], json!({}));
        assert_eq!(body["Artifacts"], json!([]));
    }

    #[test]
    fn extra_fields_are_merged() {
        let mut extra = Map::new();
        extra.insert("Result".to_owned(), json!({"ModalDialogBlocking": true}));
        let body = text_of(&bridge_failure_with("NotAllowed", "dialog", extra));
        assert_eq!(body["Result"]["ModalDialogBlocking"], true);
    }

    #[test]
    fn a_success_has_its_body_under_result_and_no_data() {
        let result = bridge_success(json!({"X": 1}));
        assert_eq!(result["isError"], false);
        let body = text_of(&result);
        assert_eq!(body["Result"]["X"], 1);
        assert!(body.get("Data").is_none());
        assert_eq!(body["Artifacts"], json!([]));
    }

    #[test]
    fn a_failure_message_loses_control_characters_and_is_cut() {
        let long_message = format!("a\u{1}b\n{}", "x".repeat(5000));
        let body = text_of(&bridge_failure("NotAllowed", &long_message));
        let message = body["ErrorMessage"].as_str().unwrap();
        assert!(message.starts_with("ab"));
        assert_eq!(message.chars().count(), 4096);
    }

    #[test]
    fn a_line_break_in_a_failure_message_becomes_one_space() {
        let body = text_of(&bridge_failure("NotAllowed", "One.\r\n\tTwo. \nThree.\n"));
        assert_eq!(body["ErrorMessage"], "One. Two. Three.");
    }

    #[test]
    fn a_failure_can_carry_a_result_body() {
        let mut result = Map::new();
        result.insert("DeclineReason".to_owned(), json!("X"));
        let body = text_of(&bridge_failure_with_result("PolicyViolation", "no", result));
        assert_eq!(body["Result"]["DeclineReason"], "X");
        assert_eq!(body["Success"], false);
    }

    #[test]
    fn non_ascii_text_is_not_escaped() {
        let result = bridge_success(json!({"T": "日本語"}));
        assert!(result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("日本語"));
    }

    #[test]
    fn a_jsonrpc_error_becomes_a_failure_envelope() {
        let reply = json!({"error": {"code": -32000, "message": "boom"}});
        let result = editor_reply_to_result(&reply);
        assert_eq!(result["isError"], true);
        let body = text_of(&result);
        assert_eq!(body["Success"], false);
        assert_eq!(body["ErrorCode"], "InternalError");
        assert_eq!(body["ErrorMessage"], "Error -32000: boom");
    }

    #[test]
    fn the_inner_success_flag_decides_is_error() {
        let inner = json!({"Success": false}).to_string();
        let reply = json!({"result": {"content": [{"type": "text", "text": inner}]}});
        assert_eq!(editor_reply_to_result(&reply)["isError"], true);
        let inner = json!({"Success": true}).to_string();
        let reply = json!({"result": {"content": [{"type": "text", "text": inner}]}});
        assert_eq!(editor_reply_to_result(&reply)["isError"], false);
    }

    #[test]
    fn without_a_payload_the_results_own_flag_decides() {
        let failed = json!({"result": {"Success": false}});
        assert_eq!(editor_reply_to_result(&failed)["isError"], true);
        assert_eq!(editor_reply_to_result(&json!({}))["isError"], false);
    }

    #[test]
    fn the_text_is_the_result_alone_not_the_whole_reply() {
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "result": {"content": [], "InlinedArtifacts": [{"ArtifactId": "x"}]}
        });
        let result = editor_reply_to_result(&reply);
        let body = text_of(&result);
        assert!(body.get("jsonrpc").is_none());
        assert!(body.get("id").is_none());
        assert_eq!(body["InlinedArtifacts"][0]["ArtifactId"], "x");
        assert!(body["content"].is_array());
    }

    #[test]
    fn a_reply_without_a_result_forwards_an_empty_object() {
        let result = editor_reply_to_result(&json!({"jsonrpc": "2.0", "id": 1}));
        assert_eq!(text_of(&result), json!({}));
    }
}
