//! What a running script can reach outside the engine.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::future::Future;
use std::time::Instant;

use serde_json::{json, Value};
use tauri::AppHandle;

use crate::runtime::automation::api::perform;
use crate::runtime::automation::script::files::{RotatingFile, Store};
use crate::runtime::automation::script::stop::StopToken;
use crate::services::automation::action::ActError;
use crate::services::automation::api::Reply;
use crate::services::automation::script::permission::{permission_for, Permission};
use crate::services::automation::script::rate::RateLimiter;
use crate::util::time::unix_now_millis;

const AUDIT_RESULT_CHARS: usize = 500;
const TAP_BURST_OP: &str = "tap_burst";
const TYPE_OP: &str = "type";
const WATCH_OP: &str = "watch";
const UNWATCH_OP: &str = "unwatch";
const STOPPED_REASON: &str = "stopped";
/// Watchers are shared per phone with API clients; this prefix keeps a script's apart.
const SCRIPT_WATCHER_PREFIX: &str = "script:";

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
    watchers: RefCell<WatcherNames>,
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
            watchers: RefCell::new(WatcherNames::default()),
            last_error: RefCell::new(None),
            on_log: parts.on_log,
            on_action: parts.on_action,
        }
    }

    /// The error the most recent call returned, or `None` if it succeeded.
    pub fn last_error(&self) -> Option<ActError> {
        self.last_error.borrow().clone()
    }

    /// Session names of the watchers this script added and has not removed. The run's owner
    /// removes them when the run ends.
    pub fn registered_watchers(&self) -> Vec<String> {
        self.watchers.borrow().names()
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
            self.watchers.borrow().check(op, &args)?;
            self.wait_for_action_slot(action_slots(op, &args))?;
            (self.on_action)();
        }
        let reply = until_stopped(
            &self.stop,
            perform(&self.app, &self.serial, op, session_args(op, &args)),
        )?;
        match reply {
            Reply::Text { text } => {
                self.watchers.borrow_mut().record(op, &args);
                Ok(text)
            }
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

    fn wait_for_action_slot(&self, slots: u32) -> Result<(), ActError> {
        let delay = self.limiter.borrow_mut().delay_for(Instant::now(), slots);
        if self.stop.sleep(delay) {
            Ok(())
        } else {
            Err(ActError::failed(STOPPED_REASON))
        }
    }

    fn audit_call(&self, op: &str, args: &Value, outcome: &Result<String, ActError>) {
        let (ok, result) = match outcome {
            Ok(text) => (true, text.clone()),
            Err(error) => (false, error.to_string()),
        };
        let line = json!({
            "t": unix_now_millis(),
            "op": op,
            "args": audit_args(op, args),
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
        self.audit_call(op, &args, &outcome);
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

/// Runs `future` to completion on the app's runtime, or gives up with a failure as soon as the
/// run is stopped.
fn until_stopped<T, F>(stop: &StopToken, future: F) -> Result<T, ActError>
where
    F: Future<Output = Result<T, ActError>>,
{
    tauri::async_runtime::handle().block_on(async {
        tokio::select! {
            result = future => result,
            () = stop.stopped() => Err(ActError::failed(STOPPED_REASON)),
        }
    })
}

/// How many operations an input call counts as for the rate limit.
fn action_slots(op: &str, args: &Value) -> u32 {
    if op != TAP_BURST_OP {
        return 1;
    }
    let count = args.get("count").and_then(Value::as_u64).unwrap_or(1);
    u32::try_from(count).unwrap_or(u32::MAX).max(1)
}

/// The args as the audit log keeps them: typed text may be a password, so only its length is kept.
fn audit_args(op: &str, args: &Value) -> Value {
    let mut audited = args.clone();
    if op == TYPE_OP {
        if let Some(fields) = audited.as_object_mut() {
            if let Some(text) = fields.get("text").and_then(Value::as_str) {
                let chars = text.chars().count();
                fields.insert("text".into(), json!({"redacted": true, "chars": chars}));
            }
        }
    }
    audited
}

/// The watchers a script added. Watchers are shared per phone, so a script may only remove its
/// own.
#[derive(Default)]
struct WatcherNames(HashSet<String>);

impl WatcherNames {
    fn check(&self, op: &str, args: &Value) -> Result<(), ActError> {
        let Some(name) = watcher_name(op, UNWATCH_OP, args) else {
            return Ok(());
        };
        if self.0.contains(name) {
            return Ok(());
        }
        Err(ActError::invalid(format!(
            "This script did not add a watcher named {name}"
        )))
    }

    /// Notes the effect of a call that succeeded.
    fn record(&mut self, op: &str, args: &Value) {
        if let Some(name) = watcher_name(op, WATCH_OP, args) {
            self.0.insert(name.to_string());
        } else if let Some(name) = watcher_name(op, UNWATCH_OP, args) {
            self.0.remove(name);
        }
    }

    /// The names as the phone's session knows them.
    fn names(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|name| session_watcher_name(name))
            .collect()
    }
}

/// The name a script's watcher has in the phone's session, apart from API clients' watchers.
pub fn session_watcher_name(name: &str) -> String {
    format!("{SCRIPT_WATCHER_PREFIX}{name}")
}

/// The args sent to the operation: a watcher name becomes its session name.
fn session_args(op: &str, args: &Value) -> Value {
    let mut sent = args.clone();
    if op != WATCH_OP && op != UNWATCH_OP {
        return sent;
    }
    if let Some(fields) = sent.as_object_mut() {
        if let Some(name) = fields.get("name").and_then(Value::as_str) {
            let session_name = session_watcher_name(name);
            fields.insert("name".into(), Value::String(session_name));
        }
    }
    sent
}

fn watcher_name<'a>(op: &str, expected_op: &str, args: &'a Value) -> Option<&'a str> {
    if op != expected_op {
        return None;
    }
    args.get("name").and_then(Value::as_str)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;

    const STOP_AFTER: Duration = Duration::from_millis(50);
    const STOP_WITHIN: Duration = Duration::from_millis(200);

    #[test]
    fn truncation_keeps_whole_characters() {
        assert_eq!(truncate_chars("aéb", 2), "aé");
        assert_eq!(truncate_chars("ab", 5), "ab");
    }

    #[test]
    fn typed_text_is_redacted_from_the_audit() {
        assert_eq!(
            audit_args("type", &json!({"text": "hunter2", "target": "@e1"})),
            json!({"text": {"redacted": true, "chars": 7}, "target": "@e1"})
        );
        assert_eq!(
            audit_args("tap", &json!({"text": "Like"})),
            json!({"text": "Like"})
        );
    }

    #[test]
    fn a_burst_counts_one_slot_per_tap() {
        assert_eq!(action_slots("tap_burst", &json!({"count": 8})), 8);
        assert_eq!(action_slots("tap_burst", &json!({"count": 0})), 1);
        assert_eq!(action_slots("tap", &json!({"count": 8})), 1);
    }

    #[test]
    fn watcher_names_are_kept_apart_from_api_clients() {
        let watch = json!({"name": "popup", "when": {"text": "OK"}});
        assert_eq!(
            session_args("watch", &watch),
            json!({"name": "script:popup", "when": {"text": "OK"}})
        );
        assert_eq!(
            session_args("unwatch", &json!({"name": "popup"})),
            json!({"name": "script:popup"})
        );
        assert_eq!(
            session_args("tap", &json!({"name": "popup"})),
            json!({"name": "popup"})
        );
    }

    #[test]
    fn a_script_removes_only_watchers_it_added() {
        let mut watchers = WatcherNames::default();
        let unwatch = json!({"name": "popup"});
        let error = watchers.check("unwatch", &unwatch).unwrap_err();
        assert_eq!(
            error,
            ActError::invalid("This script did not add a watcher named popup")
        );

        watchers.record("watch", &json!({"name": "popup"}));
        assert_eq!(watchers.names(), vec!["script:popup".to_string()]);
        assert!(watchers.check("unwatch", &unwatch).is_ok());

        watchers.record("unwatch", &unwatch);
        assert!(watchers.names().is_empty());
        assert!(watchers.check("unwatch", &unwatch).is_err());
    }

    #[test]
    fn stop_ends_a_pending_operation() {
        let stop = StopToken::default();
        let runner = thread::spawn({
            let stop = stop.clone();
            move || {
                until_stopped(&stop, async {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    Ok(())
                })
            }
        });
        thread::sleep(STOP_AFTER);
        let stopped_at = Instant::now();
        stop.stop();
        let outcome = runner.join().expect("the thread finishes");

        assert_eq!(outcome, Err(ActError::failed("stopped")));
        assert!(stopped_at.elapsed() < STOP_WITHIN);
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;
    use std::collections::{HashMap, VecDeque};

    use serde_json::Value;

    use super::ScriptHost;
    use crate::services::automation::action::ActError;

    /// Records every call and log, replies from a queue (defaulting to "ok"), keeps the last
    /// error like [`super::AppScriptHost`], and keeps the store in memory.
    #[derive(Default)]
    pub(crate) struct FakeHost {
        pub(crate) calls: RefCell<Vec<(String, Value)>>,
        pub(crate) replies: RefCell<VecDeque<Result<String, ActError>>>,
        pub(crate) logs: RefCell<Vec<String>>,
        pub(crate) store: RefCell<HashMap<String, Value>>,
        pub(crate) last_error: RefCell<Option<ActError>>,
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
            let reply = self
                .replies
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Ok("ok".into()));
            *self.last_error.borrow_mut() = reply.as_ref().err().cloned();
            reply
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
