//! The local automation API's wire format, shared by the app that serves it and the MCP and CLI
//! modes that call it.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::services::automation::action::ActError;

/// Must match `identifier` in tauri.conf.json, so this lands in the app's data folder.
const APP_IDENTIFIER: &str = "com.zesp.connect";
const INFO_FILE: &str = "automation-api.json";
pub const CALL_PATH: &str = "/v1/call";

/// Where the running app says how to reach its API. It exists only while the API is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiInfo {
    pub port: u16,
    pub token: String,
}

pub fn info_path() -> Option<PathBuf> {
    Some(dirs::data_dir()?.join(APP_IDENTIFIER).join(INFO_FILE))
}

/// One operation: `{"op": "tap", "device": "R58M...", "args": {"target": "@e5"}}`. Without a
/// device, the one selected in the app (or the only one connected) is used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Reply {
    Text {
        text: String,
    },
    /// Base64 image data.
    Image {
        data: String,
        mime: String,
    },
    /// `error` is the typed kind (`not_found`, `stale_ref`, `locked`, ...).
    Error {
        error: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        closest: Option<String>,
    },
}

impl From<ActError> for Reply {
    fn from(error: ActError) -> Self {
        let value = serde_json::to_value(&error).unwrap_or_default();
        let field = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_string);
        Reply::Error {
            error: field("error").unwrap_or_else(|| "failed".into()),
            reason: error.to_string(),
            closest: field("closest"),
        }
    }
}

impl Reply {
    pub fn invalid(reason: impl Into<String>) -> Self {
        ActError::invalid(reason).into()
    }

    /// How a CLI or agent reads it: the text, or `error kind: reason` with the closest match.
    pub fn describe(&self) -> String {
        match self {
            Reply::Text { text } => text.clone(),
            Reply::Image { mime, .. } => format!("({mime} image)"),
            Reply::Error {
                error,
                reason,
                closest,
            } => match closest {
                Some(closest) => format!("{error}: {reason}\nclosest: {closest}"),
                None => format!("{error}: {reason}"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_reads_with_or_without_device_and_args() {
        let call: Call = serde_json::from_str(r#"{"op":"snapshot"}"#).unwrap();
        assert_eq!(call.device, None);
        assert!(call.args.is_null());
        let call: Call =
            serde_json::from_str(r#"{"op":"tap","device":"abc","args":{"target":"@e2"}}"#).unwrap();
        assert_eq!(call.device.as_deref(), Some("abc"));
        assert_eq!(call.args["target"], "@e2");
    }

    #[test]
    fn typed_errors_keep_their_kind_and_closest_match() {
        let reply = Reply::from(ActError::NotFound {
            reason: "Nothing matches".into(),
            closest: Some("@e3 button \"Likes\"".into()),
        });
        assert_eq!(
            serde_json::to_string(&reply).unwrap(),
            r#"{"kind":"error","error":"not_found","reason":"Nothing matches","closest":"@e3 button \"Likes\""}"#
        );
        assert_eq!(
            reply.describe(),
            "not_found: Nothing matches\nclosest: @e3 button \"Likes\""
        );
    }
}
