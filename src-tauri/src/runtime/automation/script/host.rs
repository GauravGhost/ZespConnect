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
