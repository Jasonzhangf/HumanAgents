//! Unified declarative operation argument extractor shared across HTTP UI (`&serde_json::Value`),
//! ACP JSON-RPC, and Kernel tool dispatch (`&BTreeMap<String, Value>`).
//! Eliminates parallel `JsonOpArgs` vs `ToolArgs` duplicate designs across crates.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use pipeline_runtime::operators::parse_gate;

pub trait JsonFieldMap {
    fn get_field(&self, key: &str) -> Option<&Value>;
    fn as_json_value(&self) -> Value;
    fn deserialize_body<T: DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_value(self.as_json_value()).map_err(|e| e.to_string())
    }
}

impl JsonFieldMap for Value {
    fn get_field(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }

    fn as_json_value(&self) -> Value {
        self.clone()
    }

    fn deserialize_body<T: DeserializeOwned>(&self) -> Result<T, String> {
        T::deserialize(self).map_err(|e| e.to_string())
    }
}

impl JsonFieldMap for Map<String, Value> {
    fn get_field(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }

    fn as_json_value(&self) -> Value {
        Value::Object(self.clone())
    }
}

impl JsonFieldMap for BTreeMap<String, Value> {
    fn get_field(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }

    fn as_json_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }
}

pub struct JsonOpArgs<'a, M: JsonFieldMap + ?Sized = Value>(pub &'a M);

impl<'a, M: JsonFieldMap + ?Sized> Copy for JsonOpArgs<'a, M> {}

impl<'a, M: JsonFieldMap + ?Sized> Clone for JsonOpArgs<'a, M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, M: JsonFieldMap + ?Sized> JsonOpArgs<'a, M> {
    pub fn raw(&self, key: &str) -> Option<&'a Value> {
        self.0.get_field(key)
    }

    pub fn has_any(&self, keys: &[&str]) -> bool {
        keys.iter().any(|k| self.0.get_field(k).is_some())
    }

    pub fn opt_str(&self, key: &str) -> Option<&'a str> {
        self.raw(key).and_then(Value::as_str)
    }

    pub fn str(&self, key: &str) -> Option<&'a str> {
        self.opt_str(key)
    }

    pub fn str_or(&self, key: &str, def: &'a str) -> &'a str {
        self.opt_str(key).unwrap_or(def)
    }

    pub fn opt_trimmed(&self, key: &str) -> Option<&'a str> {
        parse_gate::first_non_empty(&[self.opt_str(key)])
    }

    pub fn trimmed(&self, key: &str) -> Option<&'a str> {
        self.opt_trimmed(key)
    }

    pub fn trimmed_or(&self, key: &str, def: &'a str) -> &'a str {
        self.opt_trimmed(key).unwrap_or(def)
    }

    pub fn req_str(&self, key: &str) -> Result<&'a str, String> {
        self.opt_trimmed(key)
            .ok_or_else(|| format!("missing required `{key}` field"))
    }

    pub fn alias_str(&self, keys: &[&str]) -> Option<&'a str> {
        keys.iter()
            .find_map(|k| self.opt_str(k).filter(|s| !s.trim().is_empty()))
    }

    pub fn alias_trimmed(&self, keys: &[&str]) -> Option<&'a str> {
        keys.iter().find_map(|k| self.opt_trimmed(k))
    }

    pub fn opt_bool(&self, key: &str) -> Option<bool> {
        self.raw(key).and_then(Value::as_bool)
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.opt_bool(key)
    }

    pub fn bool_or(&self, key: &str, def: bool) -> bool {
        self.opt_bool(key).unwrap_or(def)
    }

    pub fn alias_bool_or(&self, keys: &[&str], def: bool) -> bool {
        keys.iter().find_map(|k| self.opt_bool(k)).unwrap_or(def)
    }

    pub fn opt_u64(&self, key: &str) -> Option<u64> {
        self.raw(key).and_then(Value::as_u64)
    }

    pub fn u64(&self, key: &str) -> Option<u64> {
        self.opt_u64(key)
    }

    pub fn u64_or(&self, key: &str, def: u64) -> u64 {
        self.opt_u64(key).unwrap_or(def)
    }

    pub fn alias_u64(&self, keys: &[&str]) -> Option<u64> {
        keys.iter().find_map(|k| self.opt_u64(k))
    }

    pub fn str_vec(&self, key: &str) -> Vec<String> {
        self.raw(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default()
    }

    pub fn trimmed_str_vec(&self, key: &str) -> Vec<String> {
        self.raw(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn option_labels(&self, key: &str) -> Vec<String> {
        self.raw(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        item.as_str()
                            .or_else(|| item.get("label").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn parse<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.raw(key)
            .and_then(|v| T::deserialize(v).ok())
    }

    pub fn parse_strict<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, String> {
        match self.raw(key) {
            Some(v) => T::deserialize(v)
                .map(Some)
                .map_err(|e| format!("{key} 格式错误：{e}")),
            None => Ok(None),
        }
    }

    pub fn parse_body<T: DeserializeOwned>(&self) -> Result<T, String> {
        self.0.deserialize_body()
    }

    pub fn to_value(&self) -> Value {
        self.0.as_json_value()
    }
}

const BOOL_FLAG_TABLE: &[(&str, bool)] = &[
    ("1", true),
    ("true", true),
    ("yes", true),
    ("on", true),
    ("0", false),
    ("false", false),
    ("no", false),
    ("off", false),
];

/// Parses a boolean CLI/env/query flag via the single shared `BOOL_FLAG_TABLE` without heap allocation.
pub fn parse_bool_flag(raw: &str) -> Option<bool> {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(BOOL_FLAG_TABLE, |(token, _)| {
        token.eq_ignore_ascii_case(trimmed)
    })
    .expect("BOOL_FLAG_TABLE must be conflict-free")
    .map(|&(_, value)| value)
}

/// Returns `true` iff `raw` matches a truthy token in `BOOL_FLAG_TABLE`.
pub fn is_truthy_flag(raw: &str) -> bool {
    parse_bool_flag(raw) == Some(true)
}

