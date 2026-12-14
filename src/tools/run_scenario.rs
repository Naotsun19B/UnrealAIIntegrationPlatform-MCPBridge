//! `uaip_run_scenario`: forwarded to the editor, with the scenario timeout as the wait.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::mcp::dispatch::ToolCall;
use crate::tools::execute::forward;
use crate::tools::Shared;

/// Tool name.
pub(crate) const NAME: &str = "uaip_run_scenario";

/// Run `uaip_run_scenario`. A scenario is a long call, so it waits for
/// `scenario_timeout_seconds` instead of the command timeout.
pub(crate) async fn run(shared_state: &Arc<Shared>, tool_call: ToolCall) -> Value {
    let timeout = Duration::from_secs(shared_state.config_snapshot().scenario_timeout_seconds);
    forward(shared_state, tool_call, timeout).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::schema::ToolCatalog;

    /// Tokens the `Params` description must contain: the notation the editor understands.
    const EXPECTED_TOKENS: [&str; 3] = ["${StepName.Result.", "${Variables.", "JSON pointer"];

    /// The notation the description replaced; it must not come back.
    const STALE_NOTATION: &str = "${StepName.field}";

    fn collect_descriptions(node: &Value, found: &mut Vec<String>) {
        match node {
            Value::Object(object) => {
                for (key, value) in object {
                    match (key.as_str(), value) {
                        ("description", Value::String(text)) => found.push(text.clone()),
                        _ => collect_descriptions(value, found),
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect_descriptions(item, found);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn the_step_params_description_names_the_template_notation() {
        let catalog = ToolCatalog::embedded();
        let tool = catalog.find(NAME).expect("the scenario tool is advertised");
        let params_description = tool.input_schema["properties"]["Steps"]["items"]["properties"]
            ["Params"]["description"]
            .as_str()
            .expect("Params has a description");
        for token in EXPECTED_TOKENS {
            assert!(
                params_description.contains(token),
                "the Params description lacks {token}"
            );
        }
    }

    #[test]
    fn no_description_of_the_scenario_tool_uses_the_stale_notation() {
        let catalog = ToolCatalog::embedded();
        let tool = catalog.find(NAME).expect("the scenario tool is advertised");
        let mut descriptions = vec![tool.description.clone()];
        collect_descriptions(&tool.input_schema, &mut descriptions);
        for description in descriptions {
            assert!(
                !description.contains(STALE_NOTATION),
                "stale notation in: {description}"
            );
        }
    }
}
