//! What a running script can reach outside the engine.

use std::cell::{Cell, RefCell};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tauri::AppHandle;

use crate::runtime::automation::api::perform;
use crate::runtime::automation::script::files::{RotatingFile, Store};
use crate::runtime::automation::script::stop::StopToken;
use crate::services::automation::action::ActError;
use crate::services::automation::api::Reply;
use crate::services::automation::script::permission::{permission_for, Permission};
use crate::services::automation::script::rate::RateLimiter;

const AUDIT_RESULT_CHARS: usize = 500;
const STOPPED_REASON: &str = "stopped";

pub trait ScriptHost {
    /// Runs an automation operation by its API name, with the API's arguments.
    fn call(&self, op: &str, args: Value) -> Result<String, ActError>;
    fn log(&self, line: &str);
    fn store_get(&self, key: &str) -> Option<Value>;
    fn store_set(&self, key: &str, value: Value) -> Result<(), String>;
}

/// Everything an [`AppScriptHost`] needs for one run. The callbacks run on the script thread.
pub struct HostParts {
    pub app: AppHandle,
    pub serial: String,
    pub permissions: Vec<Permission>,
    pub actions_per_minute: u32,
    pub stop: StopToken,
    pub store: Store,
    pub audit: RotatingFile,
    pub on_log: Box<dyn Fn(String)>,
    pub on_action: Box<dyn Fn()>,
}

/// Runs a script's calls as automation operations on one phone, within the permissions the
/// script declared, and audits each call.
pub struct AppScriptHost {
    app: AppHandle,
    serial: String,
    permissions: Vec<Permission>,
    limiter: RefCell<RateLimiter>,
    stop: StopToken,
    store: RefCell<Store>,
    audit: RefCell<RotatingFile>,
    audit_failure_logged: Cell<bool>,
    last_error: RefCell<Option<ActError>>,
    on_log: Box<dyn Fn(String)>,
    on_action: Box<dyn Fn()>,
}

impl AppScriptHost {
    pub fn new(parts: HostParts) -> Self {
        Self {
            app: parts.app,
            serial: parts.serial,
            permissions: parts.permissions,
            limiter: RefCell::new(RateLimiter::new(parts.actions_per_minute)),
            stop: parts.stop,
            store: RefCell::new(parts.store),
            audit: RefCell::new(parts.audit),
            audit_failure_logged: Cell::new(false),
            last_error: RefCell::new(None),
            on_log: parts.on_log,
            on_action: parts.on_action,
        }
    }

    /// The error the most recent call returned, or `None` if it succeeded.
    pub fn last_error(&self) -> Option<ActError> {
        self.last_error.borrow().clone()
    }

    fn execute(&self, op: &str, args: Value) -> Result<String, ActError> {
        let permission = permission_for(op)
            .ok_or_else(|| ActError::invalid(format!("Scripts can't use {op}")))?;
        if !self.permissions.contains(&permission) {
            return Err(ActError::invalid(format!(
                "This script did not declare the {} permission",
                permission.name()
            )));
        }
        if permission == Permission::Input {
            self.wait_for_action_slot()?;
            (self.on_action)();
        }
        match self.perform_until_stopped(op, args)? {
            Reply::Text { text } => Ok(text),
            Reply::Image { .. } => Err(ActError::invalid(format!(
                "{op} returns an image, which scripts can't read"
            ))),
            Reply::Error {
                error,
                reason,
                closest,
            } => Err(ActError::from_reply(&error, reason, closest)),
        }
    }

    fn wait_for_action_slot(&self) -> Result<(), ActError> {
        let delay = self.limiter.borrow_mut().delay(Instant::now());
        if self.stop.sleep(delay) {
            Ok(())
        } else {
            Err(ActError::failed(STOPPED_REASON))
        }
    }

    fn perform_until_stopped(&self, op: &str, args: Value) -> Result<Reply, ActError> {
        tauri::async_runtime::handle().block_on(async {
            tokio::select! {
                reply = perform(&self.app, &self.serial, op, args) => reply,
                () = self.stop.stopped() => Err(ActError::failed(STOPPED_REASON)),
            }
        })
    }

    fn audit_call(&self, op: &str, args: Value, outcome: &Result<String, ActError>) {
        let (ok, result) = match outcome {
            Ok(text) => (true, text.clone()),
            Err(error) => (false, error.to_string()),
        };
        let line = json!({
            "t": unix_millis(),
            "op": op,
            "args": args,
            "ok": ok,
            "result": truncate_chars(&result, AUDIT_RESULT_CHARS),
        });
        if let Err(error) = self.audit.borrow_mut().append_line(&line.to_string()) {
            self.report_audit_failure(&error.to_string());
        }
    }

    fn report_audit_failure(&self, reason: &str) {
        if !self.audit_failure_logged.replace(true) {
            (self.on_log)(format!("Could not write the audit log: {reason}"));
        }
    }
}

impl ScriptHost for AppScriptHost {
    fn call(&self, op: &str, args: Value) -> Result<String, ActError> {
        let outcome = self.execute(op, args.clone());
        self.audit_call(op, args, &outcome);
        *self.last_error.borrow_mut() = outcome.as_ref().err().cloned();
        outcome
    }

    fn log(&self, line: &str) {
        (self.on_log)(line.to_string());
    }

    fn store_get(&self, key: &str) -> Option<Value> {
        self.store.borrow().get(key)
    }

    fn store_set(&self, key: &str, value: Value) -> Result<(), String> {
        self.store
            .borrow_mut()
            .set(key, value)
            .map_err(|error| error.to_string())
    }
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::truncate_chars;

    #[test]
    fn truncation_keeps_whole_characters() {
        assert_eq!(truncate_chars("aéb", 2), "aé");
        assert_eq!(truncate_chars("ab", 5), "ab");
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;
    use std::collections::{HashMap, VecDeque};

    use serde_json::Value;

    use super::ScriptHost;
    use crate::services::automation::action::ActError;

    /// Records every call and log, replies from a queue (defaulting to "ok"), and keeps the
    /// store in memory.
    #[derive(Default)]
    pub(crate) struct FakeHost {
        pub(crate) calls: RefCell<Vec<(String, Value)>>,
        pub(crate) replies: RefCell<VecDeque<Result<String, ActError>>>,
        pub(crate) logs: RefCell<Vec<String>>,
        pub(crate) store: RefCell<HashMap<String, Value>>,
    }

    impl FakeHost {
        pub(crate) fn replying(reply: Result<String, ActError>) -> Self {
            let host = FakeHost::default();
            host.replies.borrow_mut().push_back(reply);
            host
        }
    }

    impl ScriptHost for FakeHost {
        fn call(&self, op: &str, args: Value) -> Result<String, ActError> {
            self.calls.borrow_mut().push((op.to_string(), args));
            self.replies
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Ok("ok".into()))
        }

        fn log(&self, line: &str) {
            self.logs.borrow_mut().push(line.to_string());
        }

        fn store_get(&self, key: &str) -> Option<Value> {
            self.store.borrow().get(key).cloned()
        }

        fn store_set(&self, key: &str, value: Value) -> Result<(), String> {
            self.store.borrow_mut().insert(key.to_string(), value);
            Ok(())
        }
    }
}
