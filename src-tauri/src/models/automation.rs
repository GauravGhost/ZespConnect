use serde::Serialize;

/// Whether the local automation API is on, and how an MCP client starts the bridge to it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationApiStatus {
    pub enabled: bool,
    pub port: Option<u16>,
    /// The command to register with an MCP client, such as Claude Code.
    pub mcp_command: String,
}
