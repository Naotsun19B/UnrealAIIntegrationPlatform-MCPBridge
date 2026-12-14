//! `uaip_query_capabilities`: forwarded to the editor unchanged except for the session id.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::mcp::dispatch::ToolCall;
use crate::tools::execute::forward;
use crate::tools::Shared;

/// Tool name.
pub(crate) const NAME: &str = "uaip_query_capabilities";

/// Run `uaip_query_capabilities`: forwarded to the editor with the command timeout.
pub(crate) async fn run(shared_state: &Arc<Shared>, tool_call: ToolCall) -> Value {
    let timeout = Duration::from_secs(shared_state.config_snapshot().command_timeout_seconds);
    forward(shared_state, tool_call, timeout).await
}
