//! The tool definitions the bridge advertises, loaded from the shared contract file.

use serde_json::{json, Map, Value};

/// The contract file, embedded at build time.
const TOOL_SCHEMAS_JSON: &str = include_str!("../../contracts/tool_schemas.json");

/// Who answers a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandledBy {
    /// The bridge answers on its own.
    Bridge,

    /// The call is forwarded to the editor.
    Editor,
}

/// One advertised tool.
#[derive(Debug, Clone)]
pub(crate) struct ToolDefinition {
    /// Tool name.
    pub(crate) name: String,

    /// Who answers calls to it.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "read only by the tests that check which tools the bridge answers itself"
        )
    )]
    pub(crate) handled_by: HandledBy,

    /// Human-readable description.
    pub(crate) description: String,

    /// JSON schema of the arguments.
    pub(crate) input_schema: Value,
}

impl ToolDefinition {
    /// The entry in a `tools/list` result.
    pub(crate) fn to_listing(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
        })
    }
}

/// The advertised tools, in contract order.
pub(crate) struct ToolCatalog {
    /// The tool definitions.
    tools: Vec<ToolDefinition>,
}

impl ToolCatalog {
    /// Parse the embedded contract. The file is checked at build time by the tests, so a
    /// malformed file is a programming error.
    pub(crate) fn embedded() -> Self {
        Self::parse(TOOL_SCHEMAS_JSON).expect("embedded tool_schemas.json is valid")
    }

    /// Parse a contract document.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let document: Value =
            serde_json::from_str(text).map_err(|json_error| json_error.to_string())?;
        let entries = document
            .get("tools")
            .and_then(Value::as_array)
            .ok_or("missing tools array")?;
        let mut tools = Vec::with_capacity(entries.len());
        for entry in entries {
            let object: &Map<String, Value> = entry.as_object().ok_or("tool is not an object")?;
            let text_field = |key: &str| -> Result<String, String> {
                object
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("tool field {key} missing"))
            };
            let handled_by = match text_field("handledBy")?.as_str() {
                "bridge" => HandledBy::Bridge,
                "editor" => HandledBy::Editor,
                other => return Err(format!("unknown handledBy {other}")),
            };
            tools.push(ToolDefinition {
                name: text_field("name")?,
                handled_by,
                description: text_field("description")?,
                input_schema: object
                    .get("inputSchema")
                    .cloned()
                    .ok_or("tool field inputSchema missing")?,
            });
        }
        Ok(Self { tools })
    }

    /// All tools.
    #[cfg(test)]
    pub(crate) fn tools(&self) -> &[ToolDefinition] {
        &self.tools
    }

    /// Look a tool up by name.
    pub(crate) fn find(&self, name: &str) -> Option<&ToolDefinition> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    /// The `tools/list` result.
    pub(crate) fn list_result(&self) -> Value {
        json!({"tools": self.tools.iter().map(ToolDefinition::to_listing).collect::<Vec<_>>()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_contract_has_the_eight_tools() {
        let tool_catalog = ToolCatalog::embedded();
        let names: Vec<&str> = tool_catalog
            .tools()
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "uaip_get_editor_status",
                "uaip_execute",
                "uaip_list_commands",
                "uaip_describe_command",
                "uaip_query_capabilities",
                "uaip_reload_config",
                "uaip_run_scenario",
                "uaip_read_guide",
            ]
        );
        let bridge: Vec<&str> = tool_catalog
            .tools()
            .iter()
            .filter(|tool| tool.handled_by == HandledBy::Bridge)
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(
            bridge,
            [
                "uaip_get_editor_status",
                "uaip_reload_config",
                "uaip_read_guide"
            ]
        );
    }

    #[test]
    fn listing_hides_the_routing_key() {
        let tool_catalog = ToolCatalog::embedded();
        let listing = tool_catalog.list_result();
        let first = &listing["tools"][0];
        assert!(first.get("handledBy").is_none());
        assert!(first.get("inputSchema").is_some());
    }

    #[test]
    fn list_commands_advertises_integer_paging_arguments() {
        let tool_catalog = ToolCatalog::embedded();
        let tool = tool_catalog.find("uaip_list_commands").unwrap();
        let listing = tool.to_listing();
        let properties = &listing["inputSchema"]["properties"];

        assert_eq!(tool.handled_by, HandledBy::Editor);
        for name in ["Offset", "MaxResults", "Limit"] {
            assert_eq!(properties[name]["type"], "integer", "{name}");
        }
    }

    #[test]
    fn find_is_exact() {
        let tool_catalog = ToolCatalog::embedded();
        assert!(tool_catalog.find("uaip_execute").is_some());
        assert!(tool_catalog.find("uaip_exec").is_none());
    }
}
