//! JSON-RPC method routing.
//!
//! Tool calls are handed to a [`ToolHandler`], so the tool implementations plug in without
//! this module knowing them. Each call runs as its own task: it can be aborted by a
//! cancellation notification (which gets no response), and a panic inside it is turned
//! into an `InternalError` result instead of taking the bridge down.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use super::cancel::CancelTable;
use super::framing::{
    error_response, success_response, Frame, RequestId, INVALID_PARAMS, METHOD_NOT_FOUND,
};
use super::negotiate::negotiate;
use super::progress::ProgressToken;
use super::schema::ToolCatalog;
use super::Outbox;
use crate::tools::envelope;
use crate::tools::execute;

/// Name reported in `serverInfo`.
pub(crate) const SERVER_NAME: &str = "uaip-thin-proxy";

/// Sent in the `initialize` result so a client learns, before anything else, where the usage
/// guides are.
const SERVER_INSTRUCTIONS: &str = "These tools drive the Unreal Editor through the UAIP plugin. \
    Before using them, call uaip_read_guide with Name 'index' (call it without Name to list every \
    guide): it explains how to find and run commands and which guide to read for the task at hand.";

/// The `initialize` method.
const METHOD_INITIALIZE: &str = "initialize";

/// The `ping` method.
const METHOD_PING: &str = "ping";

/// The `tools/list` method.
const METHOD_TOOLS_LIST: &str = "tools/list";

/// The `tools/call` method.
const METHOD_TOOLS_CALL: &str = "tools/call";

/// The notification with which a client withdraws a request.
const NOTIFICATION_CANCELLED: &str = "notifications/cancelled";

/// The field of a cancellation notification that names the request to abort.
const REQUEST_ID_KEY: &str = "requestId";

/// The field of `initialize` params that holds the protocol version the client asks for.
const PROTOCOL_VERSION_KEY: &str = "protocolVersion";

/// The field of `tools/call` params that names the tool.
const TOOL_NAME_KEY: &str = "name";

/// The field of `tools/call` params that holds the tool arguments.
const ARGUMENTS_KEY: &str = "arguments";

/// The field of `tools/call` params that holds the request metadata.
const META_KEY: &str = "_meta";

/// The field of the request metadata that holds the progress token.
const PROGRESS_TOKEN_KEY: &str = "progressToken";

/// A future returned by a tool handler.
pub(crate) type ToolFuture = Pin<Box<dyn Future<Output = Value> + Send + 'static>>;

/// Everything a tool handler gets for one call.
pub(crate) struct ToolCall {
    /// Tool name (already checked against the catalog).
    pub(crate) name: String,
    /// The `arguments` object, `{}` when absent.
    pub(crate) arguments: Value,
    /// A validated progress token; only ever set for `uaip_execute`.
    pub(crate) progress_token: Option<ProgressToken>,
    /// Where to send notifications for this call.
    pub(crate) outbox: Outbox,
}

/// Executes tool calls. The returned value is the MCP `tools/call` result.
pub(crate) trait ToolHandler: Send + Sync + 'static {
    /// Run one call.
    fn call(&self, tool_call: ToolCall) -> ToolFuture;
}

/// A tool-call result carrying the bridge's `InternalError` envelope as its one text part.
fn internal_error_result(message: &str) -> Value {
    envelope::bridge_failure(envelope::INTERNAL_ERROR_CODE, message)
}

/// Routes frames to their handlers and writes responses to the outbox.
pub(crate) struct Dispatcher {
    /// The tools the bridge advertises.
    tool_catalog: ToolCatalog,

    /// Runs the tool calls.
    handler: Arc<dyn ToolHandler>,

    /// The requests in flight, so a cancellation can abort one.
    cancel: Arc<CancelTable>,

    /// Where responses and notifications go.
    outbox: Outbox,

    /// Whether `initialize` has been answered. Until then only `initialize` and `ping` are
    /// served, like the Python MCP SDK.
    initialized: AtomicBool,
}

impl Dispatcher {
    /// A dispatcher over `tool_catalog` that sends everything it produces to `outbox`.
    pub(crate) fn new(
        tool_catalog: ToolCatalog,
        handler: Arc<dyn ToolHandler>,
        message_outbox: Outbox,
    ) -> Self {
        Self {
            tool_catalog,
            handler,
            cancel: Arc::new(CancelTable::new()),
            outbox: message_outbox,
            initialized: AtomicBool::new(false),
        }
    }

    /// The in-flight request table.
    pub(crate) fn cancel_table(&self) -> &Arc<CancelTable> {
        &self.cancel
    }

    /// Handle one classified frame. Must run inside a tokio runtime (tool calls are spawned).
    pub(crate) fn handle(&self, incoming_frame: Frame) {
        match incoming_frame {
            Frame::Blank | Frame::ClientResponse => {}
            Frame::Reject { id, code, message } => {
                self.send(error_response(id.as_ref(), code, message));
            }
            Frame::Notification { method, params } => self.handle_notification(&method, &params),
            Frame::Request { id, method, params } => self.handle_request(id, &method, &params),
        }
    }

    /// Act on a notification. Only a cancellation does anything.
    fn handle_notification(&self, method: &str, params: &Value) {
        if method == NOTIFICATION_CANCELLED {
            if let Some(request_id) = params.get(REQUEST_ID_KEY) {
                self.cancel.cancel(request_id);
            }
        }
        // notifications/initialized and unknown notifications need no action.
    }

    /// Answer a request, or start the tool call it asks for.
    fn handle_request(&self, request_id: RequestId, method: &str, params: &Value) {
        if method != METHOD_INITIALIZE
            && method != METHOD_PING
            && !self.initialized.load(Ordering::SeqCst)
        {
            // The Python SDK answers a request that arrives before initialization with this
            // exact error (its session raises and the receive loop reports it).
            let mut response = error_response(
                Some(&request_id),
                INVALID_PARAMS,
                "Invalid request parameters",
            );
            response["error"]["data"] = json!("");
            self.send(response);
            return;
        }
        match method {
            METHOD_INITIALIZE => {
                self.initialized.store(true, Ordering::SeqCst);
                let requested = params.get(PROTOCOL_VERSION_KEY).and_then(Value::as_str);
                self.send(success_response(
                    &request_id,
                    json!({
                        "protocolVersion": negotiate(requested),
                        "capabilities": {"tools": {"listChanged": false}},
                        "serverInfo": {
                            "name": SERVER_NAME,
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "instructions": SERVER_INSTRUCTIONS,
                    }),
                ));
            }
            METHOD_PING => self.send(success_response(&request_id, json!({}))),
            METHOD_TOOLS_LIST => self.send(success_response(
                &request_id,
                self.tool_catalog.list_result(),
            )),
            METHOD_TOOLS_CALL => self.handle_tool_call(request_id, params),
            _ => self.send(error_response(
                Some(&request_id),
                METHOD_NOT_FOUND,
                &format!("Method not found: {method}"),
            )),
        }
    }

    /// Validate a `tools/call` request and run it as its own task.
    fn handle_tool_call(&self, request_id: RequestId, params: &Value) {
        let Some(name) = params.get(TOOL_NAME_KEY).and_then(Value::as_str) else {
            self.send(error_response(
                Some(&request_id),
                INVALID_PARAMS,
                "Invalid params: name must be a string",
            ));
            return;
        };
        if self.tool_catalog.find(name).is_none() {
            self.send(error_response(
                Some(&request_id),
                INVALID_PARAMS,
                &format!("Unknown tool: {name}"),
            ));
            return;
        }
        let arguments = match params.get(ARGUMENTS_KEY) {
            None | Some(Value::Null) => json!({}),
            Some(arguments @ Value::Object(_)) => arguments.clone(),
            Some(_) => {
                self.send(error_response(
                    Some(&request_id),
                    INVALID_PARAMS,
                    "Invalid params: arguments must be an object",
                ));
                return;
            }
        };
        let progress_token = if name == execute::NAME {
            ProgressToken::validate(
                params
                    .get(META_KEY)
                    .and_then(|meta| meta.get(PROGRESS_TOKEN_KEY)),
            )
        } else {
            None
        };

        let tool_call = ToolCall {
            name: name.to_owned(),
            arguments,
            progress_token,
            outbox: self.outbox.clone(),
        };
        let handler = Arc::clone(&self.handler);
        let task = tokio::spawn(async move { handler.call(tool_call).await });
        self.cancel.register(&request_id, task.abort_handle());

        let response_outbox = self.outbox.clone();
        let cancel_table = Arc::clone(&self.cancel);
        tokio::spawn(async move {
            let join_outcome = task.await;
            cancel_table.complete(&request_id);
            let result = match join_outcome {
                Ok(result) => result,
                // Cancelled: the client withdrew the request, so no response is sent.
                Err(join_error) if join_error.is_cancelled() => return,
                Err(join_error) if join_error.is_panic() => {
                    internal_error_result("The tool handler panicked")
                }
                Err(_) => internal_error_result("The tool handler failed"),
            };
            // A closed outbox means the bridge is shutting down; there is nobody to tell.
            let _ = response_outbox.send(success_response(&request_id, result));
        });
    }

    /// Queue a message for the client.
    fn send(&self, message: Value) {
        // A closed outbox means the bridge is shutting down; there is nobody to tell.
        let _ = self.outbox.send(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::framing::classify;
    use std::time::Duration;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    /// A handler that panics, hangs or answers with the token it got, as its arguments ask.
    struct Handler;

    impl ToolHandler for Handler {
        fn call(&self, tool_call: ToolCall) -> ToolFuture {
            Box::pin(async move {
                match tool_call.arguments.get("mode").and_then(Value::as_str) {
                    Some("panic") => panic!("boom"),
                    Some("hang") => {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                        json!({})
                    }
                    _ => json!({
                        "content": [],
                        "isError": false,
                        "token": tool_call.progress_token.map(|token| token.to_value()),
                    }),
                }
            })
        }
    }

    /// A dispatcher that has not answered `initialize` yet, and the receiver of its outbox.
    fn setup_uninitialized() -> (Dispatcher, UnboundedReceiver<Value>) {
        let (outbox, outbox_receiver) = unbounded_channel();
        (
            Dispatcher::new(ToolCatalog::embedded(), Arc::new(Handler), outbox),
            outbox_receiver,
        )
    }

    /// A dispatcher that has already answered `initialize`.
    fn setup() -> (Dispatcher, UnboundedReceiver<Value>) {
        let (bridge_dispatcher, mut outbox_receiver) = setup_uninitialized();
        bridge_dispatcher.handle(classify(
            br#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#,
        ));
        assert!(outbox_receiver.try_recv().is_ok());
        (bridge_dispatcher, outbox_receiver)
    }

    #[tokio::test]
    async fn requests_before_initialize_are_refused_except_ping() {
        let (bridge_dispatcher, mut outgoing) = setup_uninitialized();
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"uaip_execute"}}"#,
        );
        let response = outgoing.recv().await.unwrap();
        assert_eq!(response["error"]["code"], INVALID_PARAMS);
        assert_eq!(response["error"]["message"], "Invalid request parameters");
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        );
        assert_eq!(outgoing.recv().await.unwrap()["result"], json!({}));
    }

    /// Hand one line of client input to the dispatcher.
    fn feed(bridge_dispatcher: &Dispatcher, line: &str) {
        bridge_dispatcher.handle(classify(line.as_bytes()));
    }

    #[tokio::test]
    async fn initialize_negotiates_the_version() {
        let (bridge_dispatcher, mut outgoing) = setup();
        feed(
            &bridge_dispatcher,
            concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","#,
                r#""params":{"protocolVersion":"2025-06-18"}}"#,
            ),
        );
        let response = outgoing.recv().await.unwrap();
        assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(response["result"]["serverInfo"]["name"], SERVER_NAME);
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"nope"}}"#,
        );
        assert_eq!(
            outgoing.recv().await.unwrap()["result"]["protocolVersion"],
            "2025-11-25"
        );
    }

    #[tokio::test]
    async fn initialize_instructions_point_to_the_guide_tool() {
        let (bridge_dispatcher, mut outgoing) = setup();
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        );
        let response = outgoing.recv().await.unwrap();
        let instructions = response["result"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("uaip_read_guide"));
        assert!(instructions.contains("index"));
    }

    #[tokio::test]
    async fn ping_list_and_unknown_method() {
        let (bridge_dispatcher, mut outgoing) = setup();
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        );
        assert_eq!(outgoing.recv().await.unwrap()["result"], json!({}));
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        );
        assert_eq!(
            outgoing.recv().await.unwrap()["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            8
        );
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#,
        );
        assert_eq!(
            outgoing.recv().await.unwrap()["error"]["code"],
            METHOD_NOT_FOUND
        );
        feed(&bridge_dispatcher, r#"{"jsonrpc":"2.0","method":"nope"}"#);
        assert!(outgoing.try_recv().is_err());
    }

    #[tokio::test]
    async fn unknown_tool_is_invalid_params() {
        let (bridge_dispatcher, mut outgoing) = setup();
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"nope"}}"#,
        );
        let response = outgoing.recv().await.unwrap();
        assert_eq!(response["id"], 9);
        assert_eq!(response["error"]["code"], INVALID_PARAMS);
    }

    #[tokio::test]
    async fn tool_call_returns_the_handler_result_and_only_execute_gets_a_token() {
        let (bridge_dispatcher, mut outgoing) = setup();
        feed(
            &bridge_dispatcher,
            concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"uaip_execute","#,
                r#""arguments":{},"_meta":{"progressToken":"p"}}}"#,
            ),
        );
        assert_eq!(outgoing.recv().await.unwrap()["result"]["token"], "p");
        feed(
            &bridge_dispatcher,
            concat!(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","#,
                r#""params":{"name":"uaip_list_commands","#,
                r#""_meta":{"progressToken":"p"}}}"#,
            ),
        );
        assert_eq!(
            outgoing.recv().await.unwrap()["result"]["token"],
            Value::Null
        );
    }

    #[tokio::test]
    async fn a_panic_becomes_an_internal_error_envelope() {
        let (bridge_dispatcher, mut outgoing) = setup();
        feed(
            &bridge_dispatcher,
            concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"uaip_execute","#,
                r#""arguments":{"mode":"panic"}}}"#,
            ),
        );
        let response = outgoing.recv().await.unwrap();
        assert_eq!(response["result"]["isError"], true);
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        let envelope: Value = serde_json::from_str(text).unwrap();
        assert_eq!(envelope["ErrorCode"], "InternalError");
    }

    #[tokio::test]
    async fn a_cancelled_call_gets_no_response() {
        let (bridge_dispatcher, mut outgoing) = setup();
        feed(
            &bridge_dispatcher,
            concat!(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"uaip_execute","#,
                r#""arguments":{"mode":"hang"}}}"#,
            ),
        );
        assert_eq!(bridge_dispatcher.cancel_table().len(), 1);
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5}}"#,
        );
        // A later request proves nothing was queued for id 5.
        feed(
            &bridge_dispatcher,
            r#"{"jsonrpc":"2.0","id":6,"method":"ping"}"#,
        );
        assert_eq!(outgoing.recv().await.unwrap()["id"], 6);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(outgoing.try_recv().is_err());
        assert!(bridge_dispatcher.cancel_table().is_empty());
    }
}
