//! Progress notifications for long-running `uaip_execute` calls.
//!
//! The bridge can only report what it observes from outside: how long the call has been
//! outstanding and whether the editor still looks reachable.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::Outbox;

/// Seconds between notifications.
pub(crate) const NOTIFICATION_INTERVAL: Duration = Duration::from_secs(5);

/// The longest string a progress token may be, in characters.
const MAX_TOKEN_STRING_LENGTH: usize = 256;

/// The largest integer a progress token may be (2^53, the JSON-safe limit).
const MAX_SAFE_INTEGER: i64 = 1 << 53;

/// The smallest integer a progress token may be.
const MIN_SAFE_INTEGER: i64 = -(1 << 53);

/// The lifecycle state name of a running editor.
const STATE_RUNNING: &str = "RUNNING";

/// The lifecycle state name of an editor that is starting.
const STATE_STARTING: &str = "STARTING";

/// The lifecycle state name of an editor that is restarting.
const STATE_RESTARTING: &str = "RESTARTING";

/// The label of an editor that could not be reached.
const LABEL_UNRESPONSIVE: &str = "UNRESPONSIVE";

/// The progress notification method.
const PROGRESS_METHOD: &str = "notifications/progress";

/// A validated `_meta.progressToken`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProgressToken {
    /// A string token of at most 256 characters.
    Text(String),

    /// An integer token within the JSON-safe range.
    Integer(i64),
}

impl ProgressToken {
    /// Accept only what a progress token may carry. Booleans, floats, oversized strings and
    /// integers outside +-2^53 collapse to no token; nothing is coerced.
    pub(crate) fn validate(token: Option<&Value>) -> Option<Self> {
        match token? {
            Value::String(text) if text.chars().count() <= MAX_TOKEN_STRING_LENGTH => {
                Some(Self::Text(text.clone()))
            }
            Value::Number(number) => number
                .as_i64()
                .filter(|value| (MIN_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(value))
                .map(Self::Integer),
            _ => None,
        }
    }

    /// The token as it is echoed back.
    pub(crate) fn to_value(&self) -> Value {
        match self {
            Self::Text(text) => Value::String(text.clone()),
            Self::Integer(number) => json!(number),
        }
    }
}

/// Fold a lifecycle state name into the three labels a progress message may carry.
pub(crate) fn editor_state_label(state_name: &str) -> &'static str {
    match state_name {
        STATE_RUNNING => STATE_RUNNING,
        STATE_STARTING | STATE_RESTARTING => STATE_STARTING,
        _ => LABEL_UNRESPONSIVE,
    }
}

/// Build one `notifications/progress` message. `total` is always null.
pub(crate) fn notification(
    progress_token: &ProgressToken,
    elapsed_seconds: u64,
    message: &str,
) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": PROGRESS_METHOD,
        "params": {
            "progressToken": progress_token.to_value(),
            "progress": elapsed_seconds,
            "total": null,
            "message": message,
        },
    })
}

/// Send a notification every `interval` until the future is dropped. `label` returns the
/// message for the moment of sending.
pub(crate) async fn run_notifier<F>(
    progress_token: ProgressToken,
    message_outbox: Outbox,
    interval: Duration,
    mut label: F,
) where
    F: FnMut() -> String,
{
    let started_at = Instant::now();
    loop {
        tokio::time::sleep(interval).await;
        let elapsed = started_at.elapsed().as_secs();
        if message_outbox
            .send(notification(&progress_token, elapsed, &label()))
            .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_tokens_are_kept() {
        assert_eq!(
            ProgressToken::validate(Some(&json!("abc"))),
            Some(ProgressToken::Text("abc".to_owned()))
        );
        assert_eq!(
            ProgressToken::validate(Some(&json!(7))),
            Some(ProgressToken::Integer(7))
        );
        assert_eq!(
            ProgressToken::validate(Some(&json!(1_i64 << 53))),
            Some(ProgressToken::Integer(1 << 53))
        );
        assert_eq!(
            ProgressToken::validate(Some(&json!("x".repeat(256)))).map(|token| token.to_value()),
            Some(json!("x".repeat(256)))
        );
    }

    #[test]
    fn invalid_tokens_collapse_to_none() {
        for bad in [
            json!(true),
            json!(false),
            json!(1.5),
            json!(1.0),
            json!(null),
            json!([1]),
            json!({"a": 1}),
            json!((1_i64 << 53) + 1),
            json!(-(1_i64 << 53) - 1),
            json!(u64::MAX),
            json!("x".repeat(257)),
        ] {
            assert_eq!(ProgressToken::validate(Some(&bad)), None, "{bad}");
        }
        assert_eq!(ProgressToken::validate(None), None);
    }

    #[test]
    fn labels_fold_to_three_values() {
        assert_eq!(editor_state_label("RUNNING"), "RUNNING");
        assert_eq!(editor_state_label("STARTING"), "STARTING");
        assert_eq!(editor_state_label("RESTARTING"), "STARTING");
        assert_eq!(editor_state_label("CRASHED"), "UNRESPONSIVE");
    }

    #[test]
    fn notification_shape() {
        let message = notification(&ProgressToken::Integer(3), 10, "RUNNING");
        assert_eq!(message["method"], "notifications/progress");
        assert_eq!(message["params"]["progressToken"], 3);
        assert_eq!(message["params"]["progress"], 10);
        assert_eq!(message["params"]["total"], Value::Null);
        assert!(message.get("id").is_none());
    }

    #[tokio::test]
    async fn notifier_sends_repeatedly_until_dropped() {
        let (outbox, mut outbox_receiver) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(run_notifier(
            ProgressToken::Text("t".to_owned()),
            outbox,
            Duration::from_millis(10),
            || "RUNNING".to_owned(),
        ));
        for _ in 0..2 {
            let message = outbox_receiver.recv().await.unwrap();
            assert_eq!(message["params"]["message"], "RUNNING");
            assert_eq!(message["params"]["progressToken"], "t");
        }
        task.abort();
    }
}
