use ha_operators::fsm::{format_agent_error, AgentErrorCode};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Type alias directly onto `ha_config::JsonOpArgs` (zero duplicate protocol/wrapper).
pub(crate) type DispatchArgs<'a> = ha_config::JsonOpArgs<'a, BTreeMap<String, Value>>;

/// Ergonomic extension methods on `DispatchArgs<'a>` (`ha_config::JsonOpArgs`).
pub(crate) trait DispatchArgsExt<'a> {
    fn opt_str_any(&self, keys: &[&str]) -> Option<&'a str>;
    #[allow(dead_code)]
    fn opt_usize(&self, key: &str) -> Option<usize>;
    fn opt_str_vec(&self, key: &str) -> Vec<String>;
    fn req_str_with(&self, key: &str, msg: &str) -> Result<&'a str, String>;
    fn req_str_any_with(&self, keys: &[&str], msg: &str) -> Result<&'a str, String>;
}

impl<'a> DispatchArgsExt<'a> for DispatchArgs<'a> {
    fn opt_str_any(&self, keys: &[&str]) -> Option<&'a str> {
        self.alias_trimmed(keys)
    }

    fn opt_usize(&self, key: &str) -> Option<usize> {
        self.opt_u64(key).and_then(|v| usize::try_from(v).ok())
    }

    fn opt_str_vec(&self, key: &str) -> Vec<String> {
        self.str_vec(key)
    }

    fn req_str_with(&self, key: &str, msg: &str) -> Result<&'a str, String> {
        self.opt_trimmed(key)
            .ok_or_else(|| err_text(AgentErrorCode::InvalidInput, msg))
    }

    fn req_str_any_with(&self, keys: &[&str], msg: &str) -> Result<&'a str, String> {
        self.alias_trimmed(keys)
            .ok_or_else(|| err_text(AgentErrorCode::InvalidInput, msg))
    }
}

pub(crate) fn ok_payload(val: impl Serialize) -> Result<String, String> {
    Ok(serde_json::to_string(&val).unwrap_or_else(|_| "{}".into()))
}

pub(crate) fn ok_text(msg: impl Into<String>) -> Result<String, String> {
    Ok(msg.into())
}

pub(crate) fn err_text(code: AgentErrorCode, msg: &str) -> String {
    format_agent_error(code, msg)
}

pub(crate) fn err_outcome<T>(code: AgentErrorCode, msg: &str) -> Result<T, String> {
    Err(format_agent_error(code, msg))
}
