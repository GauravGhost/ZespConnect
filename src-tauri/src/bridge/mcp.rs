//! `zesp-connect --mcp`: an MCP server on stdio that relays every tool call to the running app.
//! Tool schemas stay short (the whole list well under 2K tokens); the details an agent needs only
//! when it gets stuck live in the guide resource.

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, ServiceExt};
use serde_json::{json, Value};

use crate::bridge::Relay;
use crate::services::automation::api::{Call, Reply};

const GUIDE_URI: &str = "zesp://guide";

const INSTRUCTIONS: &str = "Controls the user's Android phone through Zesp Connect. \
Call snapshot once, then act with refs like @e5. Each action returns only what changed, so don't \
snapshot again after acting. Use screenshot only when the tree is empty or looks matter. On an \
error, read its closest match. Selector syntax and error kinds: read the zesp://guide resource.";

const GUIDE: &str = r#"Zesp Connect automation guide

Workflow
- snapshot once, then act with refs (@e5). Every action returns the change it caused: "+" added, "-" removed, "~" changed, or a full snapshot when the screen changed completely.
- screenshot only when the tree is empty (games, canvases) or appearance matters.
- Refs point into the last screen you saw. If the element is gone or replaced (a recycled list row), the action fails with stale_ref and the closest match instead of tapping the wrong thing.
- launch and open_url return the new screen, so no snapshot is needed after them.

Targets (tap, long_press, scroll target, type into)
- "@e5": a ref from the last snapshot or diff
- [x, y]: screen pixels; snapshot with bounds:true shows [left,top,right,bottom]
- a selector object

Selectors (keys combine; all must match)
- text: the whole text or description, ignoring case
- textContains, textMatches (a regex; (?i) ignores case)
- id: the resource id, full or the part after ":id/"
- desc: the content description
- role: button, field, switch, checkbox, radio, chip, dropdown, slider, list, text, image, web
- within: {selector}, only inside a match of it
- near: {selector}, ordered by distance from it
- index: which match to use, from 0
Examples: {"text":"Like"}  {"role":"button","near":{"text":"Pass"}}  {"textMatches":"(?i)^(ok|allow)$"}

Errors
not_found and stale_ref (both with the closest match), locked (ask the user to unlock the phone), guarded (the user blocked a risky tap), device_gone, timeout, invalid, failed.

Safety
Taps on labels such as pay, buy, transfer or delete account ask the user on the computer first.
"#;

pub fn main() -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    match runtime.block_on(run()) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

async fn run() -> Result<(), String> {
    let service = Bridge::default()
        .serve(rmcp::transport::io::stdio())
        .await
        .map_err(|error| error.to_string())?;
    service.waiting().await.map_err(|error| error.to_string())?;
    Ok(())
}

#[derive(Default)]
struct Bridge {
    relay: Relay,
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new(
            "zesp-connect",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let mut args = request.arguments.unwrap_or_default();
        let device = match args.remove("device") {
            Some(Value::String(serial)) => Some(serial),
            _ => None,
        };
        let call = Call {
            op: request.name.to_string(),
            device,
            args: Value::Object(args),
        };
        let result = match self.relay.call(&call).await {
            Ok(Reply::Text { text }) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Ok(Reply::Image { data, mime }) => {
                CallToolResult::success(vec![ContentBlock::image(data, mime)])
            }
            Ok(error @ Reply::Error { .. }) => {
                CallToolResult::error(vec![ContentBlock::text(error.describe())])
            }
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        };
        Ok(result.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(vec![Resource::new(
            GUIDE_URI,
            "Automation guide",
        )
        .with_description(
            "Targets, selector syntax, error kinds and safety rules",
        )]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        if request.uri != GUIDE_URI {
            return Err(McpError::resource_not_found(
                format!("No resource {}", request.uri),
                None,
            ));
        }
        Ok(ReadResourceResult::new(vec![ResourceContents::text(GUIDE, GUIDE_URI)]).into())
    }
}

/// Every operation an agent can call, with short descriptions. The CLI lists these too.
pub fn tools() -> Vec<Tool> {
    let target = json!({"description": "Ref like \"@e5\", [x,y] pixels, or a selector object"});
    let selector =
        json!({"type": "object", "description": "e.g. {\"text\":\"Like\"}; see zesp://guide"});
    let point =
        json!({"type": "array", "items": {"type": "integer"}, "description": "[x,y] pixels"});
    let package = json!({"type": "string", "description": "e.g. com.android.settings"});
    let int = |description: &str| json!({"type": "integer", "description": description});
    vec![
        tool("devices", "List connected phones. Other tools take an optional device serial; without it they use the selected phone.", json!({}), &[]),
        tool("snapshot", "Compact tree of the current screen. Elements get refs like @e5 to act on.", json!({"bounds": {"type": "boolean", "description": "Add [l,t,r,b] pixel bounds"}}), &[]),
        tool("screenshot", "JPEG of the screen. Only when the tree is empty or looks matter.", json!({"max_side": int("Longest side in pixels, default 1024")}), &[]),
        tool("device_state", "Screen on/locked, app in front, screen size, battery.", json!({}), &[]),
        tool("tap", "Tap an element. Returns what changed on screen.", json!({"target": target}), &["target"]),
        tool("long_press", "Press and hold an element.", json!({"target": target, "ms": int("Hold time, default 600")}), &["target"]),
        tool("swipe", "Swipe between two points.", json!({"from": point, "to": point, "ms": int("Duration, default 300")}), &["from", "to"]),
        tool("scroll", "Scroll a list or the screen. With until, keeps scrolling until it matches or the end.", json!({
            "direction": {"enum": ["up", "down", "left", "right"], "description": "down reveals what is below"},
            "target": target, "until": selector, "max": int("Most scrolls with until, default 10"),
        }), &["direction"]),
        tool("type", "Type text into the focused field, or tap into first.", json!({"text": {"type": "string"}, "into": target}), &["text"]),
        tool("key", "Press a key: back, home, recents, enter, delete, tab, escape, up, down, left, right, volume_up, volume_down, power, wakeup.", json!({"name": {"type": "string"}}), &["name"]),
        tool("tap_burst", "Rapid taps on one point without waiting in between, for games.", json!({"point": point, "count": int("1-1000"), "interval_ms": int("Time between taps")}), &["point", "count", "interval_ms"]),
        tool("find", "Elements matching a selector, without acting.", json!({"selector": selector}), &["selector"]),
        tool("wait_for", "Wait until something matches a selector. Re-reads only when the screen changes.", json!({"selector": selector, "timeout_ms": int("Default 10000")}), &["selector"]),
        tool("wait_settled", "Wait until the screen stops changing.", json!({}), &[]),
        tool("apps", "Launchable apps: package and label.", json!({}), &[]),
        tool("launch", "Open an app. Returns its first screen.", json!({"package": package}), &["package"]),
        tool("stop_app", "Force-stop an app.", json!({"package": package}), &["package"]),
        tool("open_url", "Open a link in its app or the browser. Returns the new screen.", json!({"url": {"type": "string"}}), &["url"]),
    ]
}

fn tool(
    name: &'static str,
    description: &'static str,
    properties: Value,
    required: &[&str],
) -> Tool {
    let mut properties = match properties {
        Value::Object(properties) => properties,
        _ => JsonObject::new(),
    };
    if name != "devices" {
        properties.insert("device".into(), json!({"type": "string"}));
    }
    let mut schema = JsonObject::new();
    schema.insert("type".into(), "object".into());
    schema.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    Tool::new(name, description, schema)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// About 4 characters per token: the plan's budget is under 2K tokens for every tool.
    #[test]
    fn the_tool_list_stays_small() {
        let json = serde_json::to_string(&tools()).unwrap();
        assert!(json.len() < 8000, "tool list is {} bytes", json.len());
    }

    #[test]
    fn every_tool_but_devices_takes_a_device() {
        for tool in tools() {
            let has_device = tool.input_schema["properties"].get("device").is_some();
            assert_eq!(has_device, tool.name != "devices", "{}", tool.name);
        }
    }
}
