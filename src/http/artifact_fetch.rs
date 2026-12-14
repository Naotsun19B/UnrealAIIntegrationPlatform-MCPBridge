//! Fetching artifacts from the editor and inlining them into a tool response.
//!
//! Each request here carries its own [`Credentials`], because every authenticated request
//! consumes its own instance proof; callers that inline artifacts hand in a function that
//! produces fresh credentials for each request.

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use serde_json::{json, Value};

use crate::http::client::{
    percent_encode_query_value, BodyRead, Credentials, HttpClient, HttpError, JSON_CONTENT_TYPE,
    SUCCESS_STATUS_RANGE,
};
use crate::log::{info, warning};

/// Name this module logs under.
const LOGGER: &str = "artifact_inliner";

/// Largest artifact that is inlined into a response.
const MAX_INLINE_BYTES: usize = 10 * 1024 * 1024;

/// Number of hex digits in an artifact id (a GUID in its digits-only form).
const ARTIFACT_ID_LENGTH: usize = 32;

/// Image types the inline policy governs. SVG is deliberately absent: it can carry
/// embedded scripts.
const IMAGE_TYPES: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
];

/// JSON types the inline policy governs.
const JSON_TYPES: [&str; 1] = [JSON_CONTENT_TYPE];

/// Text types the inline policy governs.
const TEXT_TYPES: [&str; 2] = ["text/plain", "text/csv"];

/// Substring that marks a media type as SVG, which is never inlined.
const SVG_MARKER: &str = "svg";

/// Path prefix of the artifact route.
const ARTIFACT_URL_PREFIX: &str = "/uaip/artifacts/";

/// Key of the array of artifacts a response lists.
const ARTIFACTS_KEY: &str = "Artifacts";

/// Key under which an artifact element names its id.
const ARTIFACT_ID_KEY: &str = "ArtifactId";

/// Key of the payload field that holds a command's result.
const RESULT_KEY: &str = "Result";

/// Key of the scenario result field that holds the result of each step.
const STEP_RESULTS_KEY: &str = "StepResults";

/// Key of the content parts of an MCP result.
const CONTENT_KEY: &str = "content";

/// Key of the text of a content part.
const TEXT_KEY: &str = "text";

/// Query parameter that names the session an artifact is claimed under.
const SESSION_ID_QUERY_PARAM: &str = "SessionId";

/// Key of the array of inlined artifacts added to a response.
pub(crate) const INLINED_ARTIFACTS_KEY: &str = "InlinedArtifacts";

/// Key of the array that says why an artifact was not inlined.
pub(crate) const INLINE_FAILURES_KEY: &str = "InlineFailures";

/// Key of an inlined artifact's media type.
const INLINED_CONTENT_TYPE_KEY: &str = "ContentType";

/// Key of an inlined artifact's base64 data.
const INLINED_DATA_KEY: &str = "DataBase64";

/// Key of the reason an artifact was not inlined.
const FAILURE_REASON_KEY: &str = "Reason";

/// Key of the detail text that goes with the reason.
const FAILURE_DETAIL_KEY: &str = "Detail";

/// The base64 alphabet of RFC 4648.
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Padding character of padded base64.
const BASE64_PADDING: char = '=';

/// Number of input bytes one group of base64 symbols encodes.
const BASE64_INPUT_GROUP_BYTES: usize = 3;

/// Number of symbols that encode one input group.
const BASE64_OUTPUT_GROUP_SYMBOLS: usize = 4;

/// Number of bits in a byte.
const BITS_PER_BYTE: u32 = 8;

/// Number of bits one base64 symbol carries.
const BASE64_SYMBOL_BITS: u32 = 6;

/// Mask that keeps the bits of one base64 symbol.
const BASE64_SYMBOL_MASK: usize = 0b11_1111;

/// Which kinds of artifact may be inlined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InlinePolicy {
    /// Allow `image/png`, `image/jpeg`, `image/gif`, `image/webp` and `image/bmp`.
    pub(crate) is_image_allowed: bool,

    /// Allow `application/json`.
    pub(crate) is_json_allowed: bool,

    /// Allow `text/plain` and `text/csv`.
    pub(crate) is_text_allowed: bool,
}

/// Why an artifact listed in a response was not inlined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineSkipReason {
    /// The artifact is larger than the inline limit.
    TooLarge,

    /// The inline policy excludes the artifact's media type.
    ExcludedByPolicy,

    /// The artifact could not be fetched from the editor.
    FetchFailed,
}

impl InlineSkipReason {
    /// The value the `Reason` key carries.
    fn as_str(self) -> &'static str {
        match self {
            InlineSkipReason::TooLarge => "TooLarge",
            InlineSkipReason::ExcludedByPolicy => "ExcludedByPolicy",
            InlineSkipReason::FetchFailed => "FetchFailed",
        }
    }
}

/// One entry of the failure list: the artifact, the reason, and a detail text.
fn skip_entry(artifact_id: &str, skip_reason: InlineSkipReason, detail: &str) -> Value {
    json!({
        ARTIFACT_ID_KEY: artifact_id,
        FAILURE_REASON_KEY: skip_reason.as_str(),
        FAILURE_DETAIL_KEY: detail,
    })
}

/// The reason and detail an HTTP failure of a fetch stands for.
fn skip_reason_of(http_error: &HttpError) -> (InlineSkipReason, String) {
    match http_error {
        HttpError::BodyTooLarge { limit } => (
            InlineSkipReason::TooLarge,
            format!("The artifact is larger than {limit} bytes."),
        ),
        other => (InlineSkipReason::FetchFailed, other.to_string()),
    }
}

/// Fetch the artifacts a response lists and inline them as base64.
///
/// `mcp_response` is the MCP result of a command: its first content part holds the UAIP
/// payload as JSON text. Only the payload's `Artifacts[]` and, for a scenario, the
/// `Artifacts[]` of each `Result.StepResults[]` element are inlined; ids that appear anywhere
/// else (a URL in a message, say) are not.
///
/// Returns a copy of `mcp_response` with an `InlinedArtifacts` array, each element
/// `{ArtifactId, ContentType, DataBase64}`, and an `InlineFailures` array, each element
/// `{ArtifactId, Reason, Detail}`, for every listed artifact that was not inlined: larger than
/// 10 MiB, excluded by the policy, or not fetchable. An array is only added when it has
/// elements. Returns the response unchanged when it lists no artifact.
///
/// `next_credentials` is called before each request and must return credentials authorized
/// by a fresh instance proof (or [`Credentials::Anonymous`] when no role is configured).
pub(crate) async fn inline_artifacts<F, Fut>(
    mcp_response: &Value,
    http_client: &HttpClient,
    inline_policy: InlinePolicy,
    timeout: Duration,
    mut next_credentials: F,
) -> Value
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Credentials>,
{
    // Inlined artifacts are added as a key of the response, so only an object can carry them.
    let Value::Object(response_fields) = mcp_response else {
        return mcp_response.clone();
    };

    let mut artifact_ids = extract_artifact_ids(mcp_response);
    let mut seen_ids = HashSet::new();
    artifact_ids.retain(|artifact_id| seen_ids.insert(artifact_id.clone()));
    if artifact_ids.is_empty() {
        return mcp_response.clone();
    }

    let mut inlined = Vec::new();
    let mut failures = Vec::new();
    for artifact_id in &artifact_ids {
        let head_result =
            head_artifact(http_client, artifact_id, next_credentials().await, timeout).await;
        let (size, content_type) = match head_result {
            Ok(head) => head,
            Err(http_error) => {
                log_fetch_failure(artifact_id, &http_error);
                let (reason, detail) = skip_reason_of(&http_error);
                failures.push(skip_entry(artifact_id, reason, &detail));
                continue;
            }
        };
        if size > MAX_INLINE_BYTES as u64 {
            info(
                LOGGER,
                &format!(
                    "Skipping artifact {artifact_id}: size {size} exceeds limit {MAX_INLINE_BYTES}."
                ),
            );
            failures.push(skip_entry(
                artifact_id,
                InlineSkipReason::TooLarge,
                &format!("The artifact is {size} bytes; the limit is {MAX_INLINE_BYTES}."),
            ));
            continue;
        }

        if !should_inline(&content_type, inline_policy) {
            info(
                LOGGER,
                &format!(
                    "Skipping artifact {artifact_id}: content-type '{content_type}' excluded by \
                     inline policy (allow_image={}, allow_json={}, allow_text={}).",
                    inline_policy.is_image_allowed,
                    inline_policy.is_json_allowed,
                    inline_policy.is_text_allowed
                ),
            );
            failures.push(skip_entry(
                artifact_id,
                InlineSkipReason::ExcludedByPolicy,
                &format!(
                    "The media type '{}' is not inlined under the configured policy.",
                    media_type_of(&content_type)
                ),
            ));
            continue;
        }

        // The body is fetched only once the artifact is known to be inlined, so a rejected
        // artifact never costs a second download.
        let fetched = get_artifact(
            http_client,
            artifact_id,
            next_credentials().await,
            timeout,
            MAX_INLINE_BYTES,
        )
        .await;
        match fetched {
            Ok((data, content_type)) => inlined.push(json!({
                ARTIFACT_ID_KEY: artifact_id,
                INLINED_CONTENT_TYPE_KEY: media_type_of(&content_type),
                INLINED_DATA_KEY: base64_encode(&data),
            })),
            Err(http_error) => {
                log_fetch_failure(artifact_id, &http_error);
                let (reason, detail) = skip_reason_of(&http_error);
                failures.push(skip_entry(artifact_id, reason, &detail));
            }
        }
    }

    let mut inlined_response = response_fields.clone();
    if !inlined.is_empty() {
        inlined_response.insert(INLINED_ARTIFACTS_KEY.to_owned(), Value::Array(inlined));
    }
    if !failures.is_empty() {
        inlined_response.insert(INLINE_FAILURES_KEY.to_owned(), Value::Array(failures));
    }
    Value::Object(inlined_response)
}

/// The media type of a `Content-Type` value: parameters dropped, trimmed.
fn media_type_of(content_type: &str) -> &str {
    content_type.split(';').next().unwrap_or("").trim()
}

/// Whether an artifact of `content_type` may be inlined under `inline_policy`.
fn should_inline(content_type: &str, inline_policy: InlinePolicy) -> bool {
    let media_type = media_type_of(content_type).to_lowercase();
    // SVG and its variants are never inlined, whatever the policy says.
    if media_type.contains(SVG_MARKER) {
        return false;
    }

    if IMAGE_TYPES.contains(&media_type.as_str()) {
        return inline_policy.is_image_allowed;
    }

    if JSON_TYPES.contains(&media_type.as_str()) {
        return inline_policy.is_json_allowed;
    }

    if TEXT_TYPES.contains(&media_type.as_str()) {
        return inline_policy.is_text_allowed;
    }
    false
}

/// Whether `text` has the shape of an artifact id.
fn is_artifact_id(text: &str) -> bool {
    text.len() == ARTIFACT_ID_LENGTH && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Path and query of the artifact route, carrying the session id when one is set.
fn artifact_path(artifact_id: &str, session_id: &str) -> Result<String, HttpError> {
    if !is_artifact_id(artifact_id) {
        return Err(HttpError::InvalidRequest {
            message: "the artifact id is not 32 hexadecimal digits".to_owned(),
        });
    }

    let mut path = format!("{ARTIFACT_URL_PREFIX}{artifact_id}");
    if !session_id.is_empty() {
        path.push_str(&format!(
            "?{SESSION_ID_QUERY_PARAM}={}",
            percent_encode_query_value(session_id)
        ));
    }
    Ok(path)
}

/// Turn a status outside the 2xx range into an [`HttpError::Status`].
fn check_status(status: u16, body: Vec<u8>) -> Result<(), HttpError> {
    if SUCCESS_STATUS_RANGE.contains(&status) {
        Ok(())
    } else {
        Err(HttpError::Status { status, body })
    }
}

/// Fetch an artifact: its bytes and `Content-Type`.
///
/// Sends the bridge's session id as the `SessionId` query parameter when the client has one,
/// naming the session the artifact is claimed under.
async fn get_artifact(
    http_client: &HttpClient,
    artifact_id: &str,
    bridge_credentials: Credentials,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(Vec<u8>, String), HttpError> {
    let path = artifact_path(artifact_id, http_client.session_id())?;
    let http_response = http_client
        .get(
            &path,
            bridge_credentials,
            timeout,
            BodyRead::Full { max_bytes },
        )
        .await?;
    let content_type = http_response.content_type();
    check_status(http_response.status, Vec::new())?;
    Ok((http_response.body, content_type))
}

/// The `Content-Length` and `Content-Type` of an artifact without downloading the body.
///
/// Uses a streaming GET that reads only the headers, because the editor's HTTP server
/// answers HEAD with HTTP/0.9. A missing length reads as 0 and a missing type as
/// `application/octet-stream`.
async fn head_artifact(
    http_client: &HttpClient,
    artifact_id: &str,
    bridge_credentials: Credentials,
    timeout: Duration,
) -> Result<(u64, String), HttpError> {
    let path = artifact_path(artifact_id, http_client.session_id())?;
    let http_response = http_client
        .get(&path, bridge_credentials, timeout, BodyRead::HeadersOnly)
        .await?;
    check_status(http_response.status, Vec::new())?;
    Ok((http_response.content_length(), http_response.content_type()))
}

/// The artifact ids the payload of `mcp_response` lists, in document order and possibly
/// repeated: those of its own `Artifacts[]` and of each `Result.StepResults[].Artifacts[]`.
fn extract_artifact_ids(mcp_response: &Value) -> Vec<String> {
    let mut artifact_ids = Vec::new();
    let payload = mcp_response
        .get(CONTENT_KEY)
        .and_then(Value::as_array)
        .and_then(|parts| parts.first())
        .and_then(|part| part.get(TEXT_KEY))
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let Some(payload) = payload else {
        return artifact_ids;
    };
    collect_listed_ids(&payload, &mut artifact_ids);
    if let Some(step_results) = payload
        .get(RESULT_KEY)
        .and_then(|result| result.get(STEP_RESULTS_KEY))
        .and_then(Value::as_array)
    {
        for step_result in step_results {
            collect_listed_ids(step_result, &mut artifact_ids);
        }
    }
    artifact_ids
}

/// Append the `ArtifactId` of every element of `envelope.Artifacts[]` to `artifact_ids`.
fn collect_listed_ids(envelope: &Value, artifact_ids: &mut Vec<String>) {
    let Some(artifacts) = envelope.get(ARTIFACTS_KEY).and_then(Value::as_array) else {
        return;
    };
    for artifact in artifacts {
        if let Some(artifact_id) = artifact.get(ARTIFACT_ID_KEY).and_then(Value::as_str) {
            artifact_ids.push(artifact_id.to_owned());
        }
    }
}

/// Standard base64 with padding.
fn base64_encode(data: &[u8]) -> String {
    let mut encoded = String::with_capacity(
        data.len().div_ceil(BASE64_INPUT_GROUP_BYTES) * BASE64_OUTPUT_GROUP_SYMBOLS,
    );
    for group in data.chunks(BASE64_INPUT_GROUP_BYTES) {
        let first = group[0];
        let second = group.get(1).copied();
        let third = group.get(2).copied();
        let triple = (u32::from(first) << (BITS_PER_BYTE * 2))
            | (u32::from(second.unwrap_or(0)) << BITS_PER_BYTE)
            | u32::from(third.unwrap_or(0));
        let symbol_at = |shift: u32| {
            char::from(BASE64_ALPHABET[(triple >> shift) as usize & BASE64_SYMBOL_MASK])
        };

        encoded.push(symbol_at(BASE64_SYMBOL_BITS * 3));
        encoded.push(symbol_at(BASE64_SYMBOL_BITS * 2));
        encoded.push(if second.is_some() {
            symbol_at(BASE64_SYMBOL_BITS)
        } else {
            BASE64_PADDING
        });
        encoded.push(if third.is_some() {
            symbol_at(0)
        } else {
            BASE64_PADDING
        });
    }
    encoded
}

/// Log why an artifact could not be fetched.
fn log_fetch_failure(artifact_id: &str, http_error: &HttpError) {
    // A body over the cap is a size verdict, not a failure; it reads like the size check
    // that runs on the response headers.
    if let HttpError::BodyTooLarge { limit } = http_error {
        info(
            LOGGER,
            &format!("Skipping artifact {artifact_id}: size exceeds limit {limit}."),
        );
        return;
    }

    let failure_kind = match http_error {
        HttpError::Connect { .. } | HttpError::TimedOut { .. } => "Network error fetching",
        HttpError::Disconnected { .. } => "Connection error fetching",
        _ => "Failed to fetch",
    };
    warning(
        LOGGER,
        &format!("{failure_kind} artifact {artifact_id}: {http_error}"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::client::AuthorizedBearer;
    use crate::http::instance_proof::VerifiedInstance;
    use crate::http::test_server::{serve_routes, Reply, RequestHead, RouteHandler};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// A well-formed artifact id with both letter cases.
    const ID_A: &str = "0123456789abcdef0123456789ABCDEF";

    /// A well-formed artifact id of one repeated digit.
    const ID_B: &str = "ffffffffffffffffffffffffffffffff";

    /// A policy that allows every kind of artifact.
    const POLICY_ALL: InlinePolicy = InlinePolicy {
        is_image_allowed: true,
        is_json_allowed: true,
        is_text_allowed: true,
    };

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn svg_is_never_inlined() {
        assert!(!should_inline("image/svg+xml", POLICY_ALL));
        assert!(!should_inline("image/svg+xml-compressed", POLICY_ALL));
        assert!(should_inline("IMAGE/PNG; charset=binary", POLICY_ALL));
        assert!(!should_inline("application/octet-stream", POLICY_ALL));
    }

    #[test]
    fn policy_flags_gate_their_own_types_only() {
        let images_only = InlinePolicy {
            is_image_allowed: true,
            is_json_allowed: false,
            is_text_allowed: false,
        };
        assert!(should_inline("image/png", images_only));
        assert!(!should_inline("application/json", images_only));
        assert!(!should_inline("text/csv", images_only));
    }

    /// An MCP result whose first content part holds `payload` as JSON text.
    fn result_with_payload(payload: &Value) -> Value {
        json!({"content": [{"type": "text", "text": payload.to_string()}]})
    }

    #[test]
    fn ids_come_only_from_the_artifacts_array_of_the_payload() {
        let mcp_response = result_with_payload(&json!({
            "Success": true,
            "ErrorMessage": format!("see /uaip/artifacts/{ID_A} here"),
            "Result": {"Note": format!("{{\"ArtifactId\":\"{ID_A}\"}}")},
            "Artifacts": [{"ArtifactId": ID_B}],
        }));
        assert_eq!(extract_artifact_ids(&mcp_response), vec![ID_B.to_owned()]);
    }

    #[test]
    fn ids_of_scenario_steps_are_found_in_step_order() {
        let mcp_response = result_with_payload(&json!({
            "Success": true,
            "Result": {"StepResults": [
                {"StepName": "first", "Artifacts": [{"ArtifactId": ID_A}]},
                {"StepName": "second", "Artifacts": [{"ArtifactId": ID_B}]},
            ]},
            "Artifacts": [],
        }));
        assert_eq!(
            extract_artifact_ids(&mcp_response),
            vec![ID_A.to_owned(), ID_B.to_owned()]
        );
    }

    #[test]
    fn a_payload_that_is_not_json_names_no_id() {
        let mcp_response =
            json!({"content": [{"type": "text", "text": format!("/uaip/artifacts/{ID_A}")}]});
        assert!(extract_artifact_ids(&mcp_response).is_empty());
    }

    /// Longest time one request of a test may take.
    const TEST_TIMEOUT: Duration = Duration::from_secs(20);

    /// The requests a test server received, in arrival order.
    type RequestLog = Arc<Mutex<Vec<RequestHead>>>;

    /// An answer with a body, announcing its length.
    fn reply_of(content_type: &str, body: Vec<u8>) -> Reply {
        Reply {
            status: 200,
            content_type: content_type.to_owned(),
            body,
            has_content_length: true,
        }
    }

    /// Start a server that answers `/uaip/artifacts/<id>` with the reply registered for the
    /// id and anything else with 404, and records every request.
    fn serve_artifacts(artifacts: Vec<(&str, Reply)>) -> (u16, RequestLog) {
        let artifacts: Vec<(String, Reply)> = artifacts
            .into_iter()
            .map(|(artifact_id, reply)| (artifact_id.to_owned(), reply))
            .collect();
        let requests: RequestLog = Arc::new(Mutex::new(Vec::new()));
        let recorded_requests = Arc::clone(&requests);
        let route_handler: RouteHandler = Arc::new(move |request_head: &RequestHead| {
            recorded_requests.lock().unwrap().push(request_head.clone());
            artifacts
                .iter()
                .find(|(artifact_id, _)| request_head.target.contains(artifact_id.as_str()))
                .map(|(_, reply)| reply.clone())
                .unwrap_or_else(|| Reply {
                    status: 404,
                    content_type: "text/plain".to_owned(),
                    body: Vec::new(),
                    has_content_length: true,
                })
        });
        (serve_routes(route_handler), requests)
    }

    /// Run [`inline_artifacts`] against the server on `port`, anonymously.
    async fn inline_from(port: u16, mcp_response: &Value, inline_policy: InlinePolicy) -> Value {
        inline_artifacts(
            mcp_response,
            &HttpClient::new(port, ""),
            inline_policy,
            TEST_TIMEOUT,
            || async { Credentials::Anonymous },
        )
        .await
    }

    /// A response whose payload lists `artifact_ids` in `Artifacts[]`.
    fn response_naming(artifact_ids: &[&str]) -> Value {
        let artifacts: Vec<Value> = artifact_ids
            .iter()
            .map(|artifact_id| json!({"ArtifactId": artifact_id}))
            .collect();
        result_with_payload(&json!({"Success": true, "Artifacts": artifacts}))
    }

    #[tokio::test]
    async fn an_artifact_of_exactly_the_limit_is_inlined_and_one_more_byte_is_not() {
        let (port, requests) = serve_artifacts(vec![
            (ID_A, reply_of("image/png", vec![7; MAX_INLINE_BYTES])),
            (ID_B, reply_of("image/png", vec![7; MAX_INLINE_BYTES + 1])),
        ]);

        let inlined = inline_from(port, &response_naming(&[ID_A, ID_B]), POLICY_ALL).await;

        let inlined_artifacts = inlined[INLINED_ARTIFACTS_KEY].as_array().unwrap();
        assert_eq!(inlined_artifacts.len(), 1);
        assert_eq!(inlined_artifacts[0][ARTIFACT_ID_KEY], ID_A);
        let data = inlined_artifacts[0][INLINED_DATA_KEY].as_str().unwrap();
        assert_eq!(data.len(), MAX_INLINE_BYTES.div_ceil(3) * 4);

        let failures = inlined[INLINE_FAILURES_KEY].as_array().unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0][ARTIFACT_ID_KEY], ID_B);
        assert_eq!(failures[0][FAILURE_REASON_KEY], "TooLarge");

        // The oversize artifact was judged from its headers and never downloaded.
        let oversize_requests = requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request_head| request_head.target.contains(ID_B))
            .count();
        assert_eq!(oversize_requests, 1);
    }

    #[tokio::test]
    async fn a_repeated_id_is_fetched_once() {
        let (port, requests) =
            serve_artifacts(vec![(ID_A, reply_of("image/png", b"pixels".to_vec()))]);
        let mcp_response = result_with_payload(&json!({
            "Success": true,
            "Artifacts": [{"ArtifactId": ID_A}],
            "Result": {"StepResults": [{"StepName": "s", "Artifacts": [{"ArtifactId": ID_A}]}]},
        }));

        let inlined = inline_from(port, &mcp_response, POLICY_ALL).await;

        assert_eq!(inlined[INLINED_ARTIFACTS_KEY].as_array().unwrap().len(), 1);
        // One request for the headers and one for the body.
        assert_eq!(requests.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn one_failed_artifact_does_not_stop_the_rest() {
        // ID_A is unknown to the server (404); ID_B is served.
        let (port, _requests) =
            serve_artifacts(vec![(ID_B, reply_of("text/plain", b"hello".to_vec()))]);

        let inlined = inline_from(port, &response_naming(&[ID_A, ID_B]), POLICY_ALL).await;

        let inlined_artifacts = inlined[INLINED_ARTIFACTS_KEY].as_array().unwrap();
        assert_eq!(inlined_artifacts.len(), 1);
        assert_eq!(inlined_artifacts[0][ARTIFACT_ID_KEY], ID_B);
        assert_eq!(inlined_artifacts[0][INLINED_DATA_KEY], "aGVsbG8=");
        let failures = inlined[INLINE_FAILURES_KEY].as_array().unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0][ARTIFACT_ID_KEY], ID_A);
        assert_eq!(failures[0][FAILURE_REASON_KEY], "FetchFailed");
    }

    #[tokio::test]
    async fn a_kind_the_policy_excludes_is_never_downloaded() {
        let (port, requests) =
            serve_artifacts(vec![(ID_A, reply_of("image/png", b"pixels".to_vec()))]);
        let text_only = InlinePolicy {
            is_image_allowed: false,
            is_json_allowed: false,
            is_text_allowed: true,
        };
        let mcp_response = response_naming(&[ID_A]);

        let inlined = inline_from(port, &mcp_response, text_only).await;

        assert!(inlined.get(INLINED_ARTIFACTS_KEY).is_none());
        assert_eq!(
            inlined[INLINE_FAILURES_KEY][0][FAILURE_REASON_KEY],
            "ExcludedByPolicy"
        );
        // Only the request for the headers was made.
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_response_that_names_nothing_comes_back_unchanged() {
        let (port, requests) = serve_artifacts(Vec::new());
        let mcp_response = json!({"result": {"text": "nothing here"}});

        assert_eq!(
            inline_from(port, &mcp_response, POLICY_ALL).await,
            mcp_response
        );
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_response_whose_artifacts_all_failed_lists_each_with_its_reason() {
        let (port, _requests) = serve_artifacts(Vec::new());
        let mcp_response = response_naming(&[ID_A]);

        let inlined = inline_from(port, &mcp_response, POLICY_ALL).await;

        assert!(inlined.get(INLINED_ARTIFACTS_KEY).is_none());
        assert_eq!(inlined[INLINE_FAILURES_KEY][0][ARTIFACT_ID_KEY], ID_A);
        assert_eq!(inlined["content"], mcp_response["content"]);
    }

    #[tokio::test]
    async fn the_content_type_loses_its_parameters() {
        let (port, _requests) = serve_artifacts(vec![(
            ID_A,
            reply_of("text/csv; charset=utf-8", b"a,b".to_vec()),
        )]);

        let inlined = inline_from(port, &response_naming(&[ID_A]), POLICY_ALL).await;

        assert_eq!(
            inlined[INLINED_ARTIFACTS_KEY][0][INLINED_CONTENT_TYPE_KEY],
            "text/csv"
        );
    }

    #[tokio::test]
    async fn every_request_carries_credentials_of_its_own() {
        let (port, requests) =
            serve_artifacts(vec![(ID_A, reply_of("image/png", b"pixels".to_vec()))]);
        let issued_credentials = AtomicUsize::new(0);

        let inlined = inline_artifacts(
            &response_naming(&[ID_A]),
            &HttpClient::new(port, ""),
            POLICY_ALL,
            TEST_TIMEOUT,
            || {
                let credential_number = issued_credentials.fetch_add(1, Ordering::SeqCst);
                async move {
                    let authorized_bearer = AuthorizedBearer::new(
                        VerifiedInstance::for_tests(),
                        &format!("token-{credential_number}"),
                    )
                    .expect("a plain token is a valid header value");
                    Credentials::Bearer(authorized_bearer)
                }
            },
        )
        .await;

        assert_eq!(inlined[INLINED_ARTIFACTS_KEY].as_array().unwrap().len(), 1);
        let authorizations: Vec<Option<String>> = requests
            .lock()
            .unwrap()
            .iter()
            .map(|request_head| request_head.authorization.clone())
            .collect();
        assert_eq!(
            authorizations,
            vec![
                Some("Bearer token-0".to_owned()),
                Some("Bearer token-1".to_owned())
            ]
        );
    }

    #[tokio::test]
    async fn a_top_level_that_is_not_an_object_is_returned_as_it_is() {
        let (port, requests) =
            serve_artifacts(vec![(ID_A, reply_of("image/png", b"pixels".to_vec()))]);

        for not_an_object in [json!(ID_A), json!([ID_A]), Value::Null] {
            assert_eq!(
                inline_from(port, &not_an_object, POLICY_ALL).await,
                not_an_object
            );
        }
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_body_without_a_length_is_stopped_at_the_limit() {
        let mut unannounced = reply_of("image/png", vec![7; MAX_INLINE_BYTES + 1]);
        unannounced.has_content_length = false;
        let (port, _requests) = serve_artifacts(vec![(ID_A, unannounced)]);
        let mcp_response = response_naming(&[ID_A]);

        let inlined = inline_from(port, &mcp_response, POLICY_ALL).await;

        assert!(inlined.get(INLINED_ARTIFACTS_KEY).is_none());
        assert_eq!(
            inlined[INLINE_FAILURES_KEY][0][FAILURE_REASON_KEY],
            "TooLarge"
        );
    }

    #[test]
    fn artifact_path_carries_the_session_id_and_rejects_bad_ids() {
        assert_eq!(
            artifact_path(ID_A, "").expect("a well-formed id without a session"),
            format!("/uaip/artifacts/{ID_A}")
        );
        assert_eq!(
            artifact_path(ID_A, "s 1").expect("a well-formed id with a session"),
            format!("/uaip/artifacts/{ID_A}?SessionId=s%201")
        );
        assert!(artifact_path("../etc", "").is_err());
    }
}
