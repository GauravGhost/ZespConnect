use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::automation::script::manifest::Param;
use crate::services::automation::script::permission::Permission;

/// Whether the local automation API is on, and how an MCP client starts the bridge to it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationApiStatus {
    pub enabled: bool,
    pub port: Option<u16>,
    /// The command to register with an MCP client, such as Claude Code.
    pub mcp_command: String,
}

/// A script as the scripts page lists it. A package that failed to load has only `name`,
/// `title` (its folder name) and `error` filled in.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSummary {
    pub name: String,
    pub title: String,
    pub description: String,
    pub version: String,
    pub permissions: Vec<Permission>,
    pub params: Vec<Param>,
    pub builtin: bool,
    pub approved: bool,
    pub resumable: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Stopping,
    Finished,
    Stopped,
    Failed,
}

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(self, RunStatus::Running | RunStatus::Stopping)
    }
}

/// One run of a script on a phone. Times are Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInfo {
    pub id: String,
    pub script: String,
    pub title: String,
    pub serial: String,
    pub status: RunStatus,
    pub started_at: u64,
    pub ended_at: Option<u64>,
    /// Input operations the script has made.
    pub actions: u64,
    pub error: Option<String>,
}

/// A line of a run's log. `id` is the run's id.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunLogLine {
    pub id: String,
    pub at: u64,
    pub text: String,
}

/// What starting a run asks for. Also the resume record kept for a resumable run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRun {
    pub script: String,
    pub serial: String,
    pub params: Value,
}
