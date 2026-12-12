//! Which permission a script needs for each automation API operation.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Input,
    Observe,
    Apps,
}

impl Permission {
    pub fn name(self) -> &'static str {
        match self {
            Permission::Input => "input",
            Permission::Observe => "observe",
            Permission::Apps => "apps",
        }
    }
}

/// The permission an operation requires, or `None` when scripts may not call it at all.
pub fn permission_for(op: &str) -> Option<Permission> {
    match op {
        "tap" | "long_press" | "swipe" | "scroll" | "type" | "key" | "back" | "home"
        | "recents" | "tap_burst" | "watch" | "unwatch" => Some(Permission::Input),
        "snapshot" | "find" | "wait_for" | "wait_settled" | "device_state" => {
            Some(Permission::Observe)
        }
        "apps" | "launch" | "stop_app" | "open_url" => Some(Permission::Apps),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_every_api_op_to_one_permission() {
        let expected = [
            (
                Permission::Input,
                &[
                    "tap",
                    "long_press",
                    "swipe",
                    "scroll",
                    "type",
                    "key",
                    "back",
                    "home",
                    "recents",
                    "tap_burst",
                    "watch",
                    "unwatch",
                ][..],
            ),
            (
                Permission::Observe,
                &[
                    "snapshot",
                    "find",
                    "wait_for",
                    "wait_settled",
                    "device_state",
                ][..],
            ),
            (
                Permission::Apps,
                &["apps", "launch", "stop_app", "open_url"][..],
            ),
        ];
        for (permission, ops) in expected {
            for op in ops {
                assert_eq!(permission_for(op), Some(permission), "{op}");
            }
        }
    }

    #[test]
    fn screenshot_and_devices_have_no_permission() {
        assert_eq!(permission_for("screenshot"), None);
        assert_eq!(permission_for("devices"), None);
        assert_eq!(permission_for("nonsense"), None);
    }

    #[test]
    fn permissions_serialize_lowercase() {
        assert_eq!(
            serde_json::to_string(&Permission::Apps).unwrap(),
            "\"apps\""
        );
    }
}
