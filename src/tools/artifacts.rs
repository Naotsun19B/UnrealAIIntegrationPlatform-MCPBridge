//! The artifact policy of forwarded results.
//!
//! By default a result only references its artifacts. Each of the three `inline_*_artifacts`
//! settings turns on fetching that kind from the editor and embedding it in the result.

use std::time::Duration;

use serde_json::Value;

use crate::config::load::Config;
pub(crate) use crate::http::artifact_fetch::INLINED_ARTIFACTS_KEY;
use crate::http::artifact_fetch::{inline_artifacts, InlinePolicy};
use crate::http::client::HttpClient;
use crate::tools::credentials::next_credentials;

/// The inline policy the configuration asks for.
pub(crate) fn policy_of(current_config: &Config) -> InlinePolicy {
    InlinePolicy {
        is_image_allowed: current_config.should_inline_image_artifacts,
        is_json_allowed: current_config.should_inline_json_artifacts,
        is_text_allowed: current_config.should_inline_text_artifacts,
    }
}

/// Whether the policy inlines anything at all.
pub(crate) fn is_inlining(inline_policy: InlinePolicy) -> bool {
    inline_policy.is_image_allowed || inline_policy.is_json_allowed || inline_policy.is_text_allowed
}

/// Apply the policy to an editor reply: the reply as is when nothing is inlined, else the
/// reply whose `result` carries the fetched artifacts in `InlinedArtifacts` and the reasons for the
/// others in `InlineFailures`. A reply with a
/// JSON-RPC `error` or without a `result` is returned untouched and no artifact is fetched.
/// An artifact that is not inlined keeps its reference and is listed with its reason.
pub(crate) async fn apply_policy(
    reply: Value,
    http_client: &HttpClient,
    current_config: &Config,
) -> Value {
    let inline_policy = policy_of(current_config);
    if !is_inlining(inline_policy) || reply.get("error").is_some() {
        return reply;
    }
    let Some(forwarded_result) = reply.get("result") else {
        return reply;
    };
    let timeout = Duration::from_secs(current_config.artifact_timeout_seconds);
    let inlined_result = inline_artifacts(
        forwarded_result,
        http_client,
        inline_policy,
        timeout,
        || next_credentials(current_config),
    )
    .await;
    let mut inlined_reply = reply;
    if let Value::Object(fields) = &mut inlined_reply {
        fields.insert("result".to_owned(), inlined_result);
    }
    inlined_reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load::load_config;
    use crate::http::test_server::{serve_routes, Reply, RequestHead, RouteHandler};
    use crate::tools::envelope::editor_reply_to_result;
    use serde_json::json;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    /// Key under which the inlined artifacts are added.
    const INLINED_KEY: &str = "InlinedArtifacts";

    #[test]
    fn by_default_nothing_is_inlined() {
        let current_config = load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
            .unwrap()
            .config;
        assert!(!is_inlining(policy_of(&current_config)));
    }

    #[test]
    fn each_setting_turns_on_its_kind() {
        let mut current_config =
            load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
                .unwrap()
                .config;
        current_config.should_inline_json_artifacts = true;
        let inline_policy = policy_of(&current_config);
        assert!(
            inline_policy.is_json_allowed
                && !inline_policy.is_image_allowed
                && !inline_policy.is_text_allowed
        );
        assert!(is_inlining(inline_policy));
    }

    /// A well-formed artifact id.
    const ARTIFACT_ID: &str = "0123456789abcdef0123456789abcdef";

    /// Start a server that answers every request with a small PNG and counts the requests.
    fn serve_png() -> (u16, Arc<Mutex<Vec<RequestHead>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded_requests = Arc::clone(&requests);
        let route_handler: RouteHandler = Arc::new(move |request_head: &RequestHead| {
            recorded_requests.lock().unwrap().push(request_head.clone());
            Reply {
                status: 200,
                content_type: "image/png".to_owned(),
                body: b"png-bytes".to_vec(),
                has_content_length: true,
            }
        });
        (serve_routes(route_handler), requests)
    }

    /// A configuration that inlines images.
    fn image_config() -> Config {
        let mut current_config =
            load_config(Path::new("no-such-config-file.json"), &|_: &str| None)
                .unwrap()
                .config;
        current_config.should_inline_image_artifacts = true;
        current_config
    }

    #[tokio::test]
    async fn an_error_reply_is_returned_untouched_and_nothing_is_fetched() {
        let (port, requests) = serve_png();
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "error": {"code": -32000, "message": format!("see /uaip/artifacts/{ARTIFACT_ID}")}
        });

        let applied =
            apply_policy(reply.clone(), &HttpClient::new(port, ""), &image_config()).await;

        assert_eq!(applied, reply);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_inlined_artifacts_land_in_the_result_not_beside_the_reply() {
        let (port, _requests) = serve_png();
        let payload_text =
            format!("{{\"Success\":true,\"Artifacts\":[{{\"ArtifactId\":\"{ARTIFACT_ID}\"}}]}}");
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"content": [{"type": "text", "text": payload_text}]}
        });

        let applied = apply_policy(reply, &HttpClient::new(port, ""), &image_config()).await;

        assert!(applied.get(INLINED_KEY).is_none());
        assert_eq!(applied["result"][INLINED_KEY][0]["ArtifactId"], ARTIFACT_ID);
        let tool_result = editor_reply_to_result(&applied);
        let text_body: Value =
            serde_json::from_str(tool_result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(text_body.get("jsonrpc").is_none());
        assert_eq!(text_body[INLINED_KEY][0]["ContentType"], "image/png");
        assert!(text_body["content"].is_array());
    }

    #[tokio::test]
    async fn a_reply_without_a_result_is_returned_untouched() {
        let (port, requests) = serve_png();
        let reply = json!({"jsonrpc": "2.0", "id": 1});

        let applied =
            apply_policy(reply.clone(), &HttpClient::new(port, ""), &image_config()).await;

        assert_eq!(applied, reply);
        assert!(requests.lock().unwrap().is_empty());
    }
}
