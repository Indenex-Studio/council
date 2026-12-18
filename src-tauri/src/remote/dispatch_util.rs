//! Helpers for the generated dispatch: arguments by their camelCase name (as the window sends them),
//! results as JSON.
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

pub fn arg<T: DeserializeOwned>(a: &Value, key: &str) -> Result<T, String> {
    serde_json::from_value(a.get(key).cloned().unwrap_or(Value::Null)).map_err(|e| format!("argument {key}: {e}"))
}

pub fn ok<T: Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

pub fn res<T: Serialize>(r: Result<T, String>) -> Result<Value, String> {
    r.and_then(ok)
}
