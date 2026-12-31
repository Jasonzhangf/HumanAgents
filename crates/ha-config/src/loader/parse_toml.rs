use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// @table:protocols id=ha_config.canonical_provider_id object=ProviderId direction=inbound protocol=provider-id-alias
const CANONICAL_PROVIDER_ID_ALIAS_TABLE: &[(&str, &str)] = &[
    ("anthropic", "rcc-anthropic"),
    ("rcc", "rcc-responses"),
];

/// Normalizes legacy built-in provider aliases (`anthropic` -> `rcc-anthropic`, `rcc` -> `rcc-responses`).
pub fn canonical_provider_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(CANONICAL_PROVIDER_ID_ALIAS_TABLE, |row| row.0 == trimmed)
        .expect("CANONICAL_PROVIDER_ID_ALIAS_TABLE must have unique aliases")
        .map(|row| row.1)
        .unwrap_or(trimmed)
}

/// Lightweight TOML key-value & [section] parser compatible with ~/.humanagent/config.toml.
pub fn parse_simple_toml(raw: &str) -> BTreeMap<String, Value> {
    let mut root = BTreeMap::<String, Value>::new();
    let mut current_section: Option<String> = None;

    for raw_line in raw.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_string();
            root.entry(name.clone())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            current_section = Some(name);
            continue;
        }
        let Some(eq) = line.find('=') else {
            continue;
        };
        if eq == 0 {
            continue;
        }
        let key = line[..eq].trim().to_string();
        let val_raw = line[eq + 1..].trim();
        let val = if (val_raw.starts_with('"') && val_raw.ends_with('"') && val_raw.len() >= 2)
            || (val_raw.starts_with('\'') && val_raw.ends_with('\'') && val_raw.len() >= 2)
        {
            let inner = &val_raw[1..val_raw.len() - 1];
            if val_raw.starts_with('"') {
                serde_json::from_str::<String>(val_raw).unwrap_or_else(|_| inner.to_string())
            } else {
                inner.to_string()
            }
            .into()
        } else if val_raw.starts_with('[') && val_raw.ends_with(']') {
            serde_json::from_str::<Value>(val_raw)
                .unwrap_or_else(|_| Value::String(val_raw.to_string()))
        } else if let Ok(b) = val_raw.parse::<bool>() {
            Value::Bool(b)
        } else if let Ok(n) = val_raw.parse::<i64>() {
            Value::Number(n.into())
        } else if let Ok(f) = val_raw.parse::<f64>() {
            serde_json::Number::from_f64(f)
                .map(Value::Number)
                .unwrap_or_else(|| Value::String(val_raw.to_string()))
        } else {
            Value::String(val_raw.to_string())
        };

        if let Some(sec_name) = &current_section {
            if let Some(Value::Object(map)) = root.get_mut(sec_name) {
                map.insert(key, val);
            }
        } else {
            root.insert(key, val);
        }
    }
    root
}

pub(super) fn expand_home_path(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

pub(super) fn get_str<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn get_usize(map: &serde_json::Map<String, Value>, key: &str) -> Option<usize> {
    map.get(key)
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok())
}

pub(super) fn get_bool(map: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key).and_then(|v| v.as_bool())
}
fn format_toml_value(val: &Value) -> String {
    match val {
        Value::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(format_toml_value).collect();
            format!("[{}]", items.join(", "))
        }
        _ => format!(
            "\"{}\"",
            val.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        ),
    }
}

/// Serializes a parsed `[section]` TOML map cleanly back into deterministic TOML text.
pub fn serialize_simple_toml(root: &BTreeMap<String, Value>) -> String {
    let mut out = String::new();
    for (k, v) in root {
        if !v.is_object() {
            out.push_str(&format!("{k} = {}\n", format_toml_value(v)));
        }
    }
    for (sec, v) in root {
        let Value::Object(map) = v else { continue };
        if map.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("[{sec}]\n"));
        for (k, fv) in map {
            out.push_str(&format!("{k} = {}\n", format_toml_value(fv)));
        }
    }
    out
}
