//! Turns API calls into automation operations. The HTTP server, and through it the MCP and CLI
//! modes, all come through here, so every front end speaks the same operation names.

use std::time::Duration;

use base64::Engine;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::error::{AppError, Result};
use crate::runtime::automation::ops;
use crate::runtime::tracker;
use crate::services::automation::action::{ActError, Action};
use crate::services::automation::api::{Call, Reply};
use crate::services::automation::selector::Selector;
use crate::services::automation::watchers::Watcher;
use crate::state::AppState;
use crate::util::validation::validate_serial;

const DEFAULT_WAIT_MS: u64 = 10_000;
const MAX_WAIT_MS: u64 = 120_000;

/// Operations that become an `Action`; their args are the action's fields.
const ACTIONS: &[&str] = &[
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
];

pub async fn dispatch(app: &AppHandle, call: Call) -> Reply {
    // Started by the MCP or CLI mode, the app gets its first call before the tracker has listed
    // the phones. One adb read fills the list, and only while it is empty.
    if app.state::<AppState>().devices().is_empty() {
        tracker::refresh(app).await;
    }
    if call.op == "devices" {
        return Reply::Text { text: devices(app) };
    }
    let serial = match device(app, call.device.as_deref()) {
        Ok(serial) => serial,
        Err(error) => return ActError::from(error).into(),
    };
    perform(app, &serial, &call.op, call.args)
        .await
        .unwrap_or_else(Reply::from)
}

/// Runs one operation on a phone. Scripts call this directly, bypassing device selection.
pub(crate) async fn perform(
    app: &AppHandle,
    serial: &str,
    op: &str,
    args: Value,
) -> std::result::Result<Reply, ActError> {
    if ACTIONS.contains(&op) {
        let mut fields = match args {
            Value::Null => serde_json::Map::new(),
            Value::Object(fields) => fields,
            _ => return Err(ActError::invalid("args must be an object")),
        };
        fields.insert("action".into(), op.into());
        let action: Action = parse(Value::Object(fields))?;
        return Ok(text(ops::act(app, serial, action).await?.render()));
    }

    let reply = match op {
        "snapshot" => {
            let a: SnapshotArgs = parse(args)?;
            text(ops::snapshot(app, serial, a.bounds).await?)
        }
        "screenshot" => {
            let a: ScreenshotArgs = parse(args)?;
            let jpeg = ops::screenshot(app, serial, a.max_side).await?;
            Reply::Image {
                data: base64::engine::general_purpose::STANDARD.encode(jpeg),
                mime: "image/jpeg".into(),
            }
        }
        "device_state" => text(ops::device_state(app, serial).await?),
        "find" => {
            let a: SelectorArgs = parse(args)?;
            let lines = ops::find(app, serial, &a.selector).await?;
            text(if lines.is_empty() {
                "no match".into()
            } else {
                lines.join("\n")
            })
        }
        "wait_for" => {
            let a: WaitArgs = parse(args)?;
            let ms = a.timeout_ms.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS);
            text(ops::wait_for(app, serial, &a.selector, Duration::from_millis(ms)).await?)
        }
        "wait_settled" => text(if ops::wait_settled(app, serial).await? {
            "settled".into()
        } else {
            "unsettled: the screen kept changing".into()
        }),
        "watch" => {
            let watcher: Watcher = parse(args)?;
            let name = watcher.name.clone();
            ops::watch(app, serial, watcher).await?;
            text(format!("watching for {name}"))
        }
        "unwatch" => {
            let a: NameArgs = parse(args)?;
            text(if ops::unwatch(app, serial, &a.name).await {
                format!("stopped watching for {}", a.name)
            } else {
                format!("no watcher named {}", a.name)
            })
        }
        "apps" => text(ops::list_apps(app, serial).await?),
        "launch" => {
            let a: PackageArgs = parse(args)?;
            text(ops::launch(app, serial, &a.package).await?)
        }
        "stop_app" => {
            let a: PackageArgs = parse(args)?;
            text(ops::stop_app(app, serial, &a.package).await?)
        }
        "open_url" => {
            let a: UrlArgs = parse(args)?;
            text(ops::open_url(app, serial, &a.url).await?)
        }
        other => return Err(ActError::invalid(format!("Unknown operation {other:?}"))),
    };
    Ok(reply)
}

fn text(text: String) -> Reply {
    Reply::Text { text }
}

fn parse<T: DeserializeOwned>(args: Value) -> std::result::Result<T, ActError> {
    let args = if args.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        args
    };
    serde_json::from_value(args).map_err(|error| ActError::invalid(error.to_string()))
}

/// The phone a call acts on: the one named, else the one selected in the app if connected, else
/// the only connected one.
fn device(app: &AppHandle, requested: Option<&str>) -> Result<String> {
    let state = app.state::<AppState>();
    let connected: Vec<String> = state
        .devices()
        .into_iter()
        .filter(|device| device.connected)
        .map(|device| device.serial)
        .collect();
    if let Some(serial) = requested {
        validate_serial(serial)?;
        return if connected.iter().any(|s| s == serial) {
            Ok(serial.to_string())
        } else {
            Err(AppError::DeviceOffline)
        };
    }
    if let Some(selected) = state.selected_serial() {
        if connected.contains(&selected) {
            return Ok(selected);
        }
    }
    match connected.as_slice() {
        [] => Err(AppError::NoDevice),
        [only] => Ok(only.clone()),
        several => Err(AppError::Invalid(format!(
            "Several phones are connected; pass device as one of: {}",
            several.join(", ")
        ))),
    }
}

fn devices(app: &AppHandle) -> String {
    let state = app.state::<AppState>();
    let selected = state.selected_serial();
    let lines: Vec<String> = state
        .devices()
        .into_iter()
        .filter(|device| device.connected)
        .map(|device| {
            let version = device
                .android_version
                .map(|v| format!(" Android {v}"))
                .unwrap_or_default();
            let mark = if selected.as_deref() == Some(device.serial.as_str()) {
                " (selected)"
            } else {
                ""
            };
            format!("{} {}{version}{mark}", device.serial, device.display_name)
        })
        .collect();
    if lines.is_empty() {
        "no phone connected".into()
    } else {
        lines.join("\n")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotArgs {
    #[serde(default)]
    bounds: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenshotArgs {
    #[serde(default)]
    max_side: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectorArgs {
    selector: Selector,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitArgs {
    selector: Selector,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageArgs {
    package: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UrlArgs {
    url: String,
}
