//! What a running script can reach outside the engine.

use serde_json::Value;

use crate::services::automation::action::ActError;

pub trait ScriptHost {
    /// Runs an automation operation by its API name, with the API's arguments.
    fn call(&self, op: &str, args: Value) -> Result<String, ActError>;
    fn log(&self, line: &str);
    fn store_get(&self, key: &str) -> Option<Value>;
    fn store_set(&self, key: &str, value: Value) -> Result<(), String>;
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
