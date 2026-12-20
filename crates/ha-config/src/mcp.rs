//! Multi-source MCP configuration loader, static catalog projection, atomic writer,
//! and read-only external candidate scanner (`Antigravity` / `Codex` / `Claude`).
//!
//! Strict KV-cache separation:
//! - `load_static_mcp_catalog` returns ONLY sorted static identity records (`name`, `transport`,
//!   `scope`, optional `description`) with zero network or subprocess I/O.
//! - External configs (`~/.gemini/antigravity/mcp_config.json`, `~/.codex/config.toml`,
//!   `~/.claude.json`) are strictly read-only and ONLY participate when explicitly listed in
//!   `mcp_sources`.

use ha_types::{
    atomic_write_str, compute_mcp_config_fingerprint, home_dir, McpExternalCandidate,
    McpServerCatalogEntry, McpServerConfig, McpServerScope, McpTransportKind,
    ResolvedMcpServerConfig,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub fn default_mcp_sources() -> Vec<String> {
    vec!["humanagent".to_string(), "project".to_string()]
}

pub fn humanagent_mcp_config_path(data_root: &Path) -> PathBuf {
    data_root.join("mcp.json")
}

pub fn workspace_mcp_config_path(workspace_cwd: &Path) -> PathBuf {
    workspace_cwd.join(".mcp.json")
}

fn external_source_path(source_kind: &str) -> Option<PathBuf> {
    let home = home_dir()?;
    match source_kind {
        "antigravity" => Some(home.join(".gemini").join("antigravity").join("mcp_config.json")),
        "claude" => Some(home.join(".claude.json")),
        "codex" => Some(home.join(".codex").join("config.toml")),
        _ => None,
    }
}

fn normalize_source_list(sources: &[String]) -> BTreeSet<String> {
    sources
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn resolve_mcp_transport(cfg: &McpServerConfig) -> Option<McpTransportKind> {
    let has_cmd = cfg
        .command
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_url = cfg
        .url
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    match (cfg.transport, has_cmd, has_url) {
        (Some(McpTransportKind::Stdio), true, false) => Some(McpTransportKind::Stdio),
        (Some(McpTransportKind::StreamableHttp), false, true) => {
            Some(McpTransportKind::StreamableHttp)
        }
        (None, true, false) => Some(McpTransportKind::Stdio),
        (None, false, true) => Some(McpTransportKind::StreamableHttp),
        _ => None,
    }
}

fn sanitize_server_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("MCP server name must not be empty".to_string());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(format!(
            "Invalid MCP server name `{trimmed}` (allowed: ASCII letters, digits, '-', '_', '.')"
        ));
    }
    Ok(trimmed.to_string())
}

fn parse_mcp_servers_json(path: &Path) -> BTreeMap<String, McpServerConfig> {
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(root) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    let Some(obj) = root.get("mcpServers").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (name, val) in obj {
        if sanitize_server_name(name).is_err() {
            continue;
        }
        if let Ok(cfg) = serde_json::from_value::<McpServerConfig>(val.clone()) {
            out.insert(name.trim().to_string(), cfg);
        }
    }
    out
}

fn strip_toml_quotes(raw: &str) -> String {
    let t = raw.trim();
    if (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
    {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn parse_toml_string_array(raw: &str) -> Vec<String> {
    let t = raw.trim();
    let Some(inner) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Vec::new();
    };
    if let Ok(arr) = serde_json::from_str::<Vec<String>>(t) {
        return arr;
    }
    inner
        .split(',')
        .map(strip_toml_quotes)
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_codex_mcp_toml_text(content: &str) -> BTreeMap<String, McpServerConfig> {
    let mut out: BTreeMap<String, McpServerConfig> = BTreeMap::new();
    enum Section {
        Ignore,
        Server(String),
        ServerEnv(String),
    }
    let mut cur = Section::Ignore;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let hdr = header.trim();
            if let Some(rest) = hdr.strip_prefix("mcp_servers.") {
                let parts: Vec<&str> = rest.split('.').collect();
                if parts.len() == 1 {
                    let sname = strip_toml_quotes(parts[0]);
                    if sanitize_server_name(&sname).is_ok() {
                        out.entry(sname.clone()).or_default();
                        cur = Section::Server(sname);
                    } else {
                        cur = Section::Ignore;
                    }
                } else if parts.len() == 2 && parts[1] == "env" {
                    let sname = strip_toml_quotes(parts[0]);
                    if sanitize_server_name(&sname).is_ok() {
                        out.entry(sname.clone()).or_default();
                        cur = Section::ServerEnv(sname);
                    } else {
                        cur = Section::Ignore;
                    }
                } else {
                    // Skip nested [mcp_servers.<name>.tools.*] or unknown subsections
                    cur = Section::Ignore;
                }
            } else {
                cur = Section::Ignore;
            }
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();
        match &cur {
            Section::Ignore => {}
            Section::Server(sname) => {
                let cfg = out.entry(sname.clone()).or_default();
                match key {
                    "command" => cfg.command = Some(strip_toml_quotes(val)),
                    "args" => cfg.args = parse_toml_string_array(val),
                    "cwd" => cfg.cwd = Some(strip_toml_quotes(val)),
                    "url" => cfg.url = Some(strip_toml_quotes(val)),
                    "env_vars" => cfg.env_vars = parse_toml_string_array(val),
                    "enabled" => {
                        if let Ok(b) = val.parse::<bool>() {
                            cfg.enabled = b;
                        }
                    }
                    "description" => cfg.description = Some(strip_toml_quotes(val)),
                    "startup_timeout_sec" | "startup_timeout_secs" => {
                        if let Ok(f) = val.parse::<f64>() {
                            if f.is_finite() && f >= 1.0 {
                                cfg.startup_timeout_secs = Some(f.ceil() as u64);
                            }
                        }
                    }
                    "tool_timeout_sec" | "tool_timeout_secs" => {
                        if let Ok(f) = val.parse::<f64>() {
                            if f.is_finite() && f >= 1.0 {
                                cfg.tool_timeout_secs = Some(f.ceil() as u64);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Section::ServerEnv(sname) => {
                let cfg = out.entry(sname.clone()).or_default();
                let env_k = strip_toml_quotes(key);
                let env_v = strip_toml_quotes(val);
                if !env_k.is_empty() {
                    cfg.env.insert(env_k, env_v);
                }
            }
        }
    }
    out
}

fn parse_codex_mcp_toml_file(path: &Path) -> BTreeMap<String, McpServerConfig> {
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    parse_codex_mcp_toml_text(&raw)
}

fn insert_resolved_layer(
    target: &mut BTreeMap<String, ResolvedMcpServerConfig>,
    entries: BTreeMap<String, McpServerConfig>,
    scope: McpServerScope,
    source_path: &Path,
) {
    let source_str = source_path.display().to_string();
    for (name, cfg) in entries {
        let effective_enabled = cfg.effective_enabled();
        let transport = match resolve_mcp_transport(&cfg) {
            Some(t) => t,
            None => {
                // Allow a higher-precedence stub with enabled=false/disabled=true to disable a lower layer.
                if !effective_enabled {
                    if let Some(existing) = target.get_mut(&name) {
                        existing.effective_enabled = false;
                        existing.scope = scope;
                        existing.source_path = source_str.clone();
                        existing.config_fingerprint = compute_mcp_config_fingerprint(
                            &name,
                            existing.transport,
                            &existing.config,
                        );
                    }
                }
                continue;
            }
        };
        let config_fingerprint = compute_mcp_config_fingerprint(&name, transport, &cfg);
        target.insert(
            name.clone(),
            ResolvedMcpServerConfig {
                name,
                scope,
                source_path: source_str.clone(),
                transport,
                config: cfg,
                effective_enabled,
                config_fingerprint,
            },
        );
    }
}

/// Resolves effective MCP servers across configured sources.
/// Precedence (highest wins): `project` (`.mcp.json`) > `humanagent` (`<data_root>/mcp.json`)
/// > explicit read-only external sources (`antigravity`, `claude`, `codex`).
pub fn load_effective_mcp_servers(
    data_root: &Path,
    workspace_cwd: Option<&Path>,
    external_sources: &[String],
) -> BTreeMap<String, ResolvedMcpServerConfig> {
    let enabled_sources = normalize_source_list(external_sources);
    let mut resolved = BTreeMap::new();

    // Lowest precedence: explicitly opted-in external read-only sources.
    for ext in ["codex", "claude", "antigravity"] {
        if !enabled_sources.contains(ext) {
            continue;
        }
        let Some(path) = external_source_path(ext) else {
            continue;
        };
        let parsed = if ext == "codex" {
            parse_codex_mcp_toml_file(&path)
        } else {
            parse_mcp_servers_json(&path)
        };
        insert_resolved_layer(&mut resolved, parsed, McpServerScope::External, &path);
    }

    // Middle precedence: HumanAgent global `<data_root>/mcp.json`.
    if enabled_sources.contains("humanagent") {
        let ha_path = humanagent_mcp_config_path(data_root);
        let parsed = parse_mcp_servers_json(&ha_path);
        insert_resolved_layer(&mut resolved, parsed, McpServerScope::HumanAgent, &ha_path);
    }

    // Highest precedence: Workspace `<cwd>/.mcp.json`.
    if enabled_sources.contains("project") {
        if let Some(cwd) = workspace_cwd {
            let ws_path = workspace_mcp_config_path(cwd);
            let parsed = parse_mcp_servers_json(&ws_path);
            insert_resolved_layer(&mut resolved, parsed, McpServerScope::Workspace, &ws_path);
        }
    }

    resolved
}

/// Returns ONLY enabled static catalog entries sorted deterministically by `name`.
/// Safe for inclusion in the KV-cached static system prompt (zero runtime state).
pub fn load_static_mcp_catalog(
    data_root: &Path,
    workspace_cwd: Option<&Path>,
    external_sources: &[String],
) -> Vec<McpServerCatalogEntry> {
    load_effective_mcp_servers(data_root, workspace_cwd, external_sources)
        .into_values()
        .filter(|srv| srv.effective_enabled)
        .map(|srv| McpServerCatalogEntry {
            name: srv.name,
            transport: srv.transport,
            scope: srv.scope,
            description: srv.config.resolved_description(),
        })
        .collect()
}

/// Returns all file paths whose mtime/size changes must invalidate cached static prompt scans.
pub fn collect_mcp_config_stamp_paths(
    data_root: &Path,
    workspace_cwd: Option<&Path>,
    external_sources: &[String],
) -> Vec<PathBuf> {
    let enabled_sources = normalize_source_list(external_sources);
    let mut paths = Vec::new();
    if enabled_sources.contains("humanagent") {
        paths.push(humanagent_mcp_config_path(data_root));
    }
    if enabled_sources.contains("project") {
        if let Some(cwd) = workspace_cwd {
            paths.push(workspace_mcp_config_path(cwd));
        }
    }
    for ext in ["antigravity", "claude", "codex"] {
        if enabled_sources.contains(ext) {
            if let Some(p) = external_source_path(ext) {
                paths.push(p);
            }
        }
    }
    paths
}

fn read_humanagent_mcp_map(data_root: &Path) -> Result<Map<String, Value>, String> {
    let path = humanagent_mcp_config_path(data_root);
    if !path.exists() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
    Ok(val
        .get("mcpServers")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default())
}

fn write_humanagent_mcp_map(data_root: &Path, map: &Map<String, Value>) -> Result<(), String> {
    let sorted: BTreeMap<String, Value> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let root = json!({ "mcpServers": sorted });
    let serialized = serde_json::to_string_pretty(&root)
        .map_err(|e| format!("failed to serialize mcp.json: {e}"))?;
    let path = humanagent_mcp_config_path(data_root);
    atomic_write_str(&path, &format!("{serialized}\n"))
        .map_err(|e| format!("failed to write {}: {e}", path.display()))
}

pub fn upsert_humanagent_mcp_server(
    data_root: &Path,
    name: &str,
    cfg: &McpServerConfig,
) -> Result<(), String> {
    let clean_name = sanitize_server_name(name)?;
    let mut map = read_humanagent_mcp_map(data_root)?;
    let val = serde_json::to_value(cfg)
        .map_err(|e| format!("failed to serialize MCP server config `{clean_name}`: {e}"))?;
    map.insert(clean_name, val);
    write_humanagent_mcp_map(data_root, &map)
}

pub fn remove_humanagent_mcp_server(data_root: &Path, name: &str) -> Result<bool, String> {
    let clean_name = sanitize_server_name(name)?;
    let mut map = read_humanagent_mcp_map(data_root)?;
    let removed = map.remove(&clean_name).is_some();
    if removed {
        write_humanagent_mcp_map(data_root, &map)?;
    }
    Ok(removed)
}

/// Read-only discovery scan across host Antigravity, Codex, and Claude MCP config files.
/// Never copies secrets or modifies external config files.
pub fn scan_external_mcp_candidates(
    data_root: &Path,
    workspace_cwd: Option<&Path>,
) -> Vec<McpExternalCandidate> {
    let configured: BTreeSet<String> =
        load_effective_mcp_servers(data_root, workspace_cwd, &default_mcp_sources())
            .into_keys()
            .collect();
    let mut out = Vec::new();
    for source_kind in ["antigravity", "codex", "claude"] {
        let Some(path) = external_source_path(source_kind) else {
            continue;
        };
        if !path.is_file() {
            continue;
        }
        let parsed = if source_kind == "codex" {
            parse_codex_mcp_toml_file(&path)
        } else {
            parse_mcp_servers_json(&path)
        };
        let path_str = path.display().to_string();
        for (name, cfg) in parsed {
            out.push(McpExternalCandidate {
                already_configured: configured.contains(&name),
                transport: resolve_mcp_transport(&cfg),
                command: cfg.command,
                url: cfg.url,
                name,
                source_kind: source_kind.to_string(),
                source_path: path_str.clone(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let base = PathBuf::from("/Volumes/extension/tmp/humanagent");
        let dir = if base.parent().is_some_and(|p| p.exists()) {
            base.join(format!("ha-cfg-mcp-{tag}-{}", uuid_like_suffix()))
        } else {
            std::env::temp_dir().join(format!("ha-cfg-mcp-{tag}-{}", uuid_like_suffix()))
        };
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn uuid_like_suffix() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    }

    #[test]
    fn mcp_precedence_and_disabled_override_and_atomic_persistence() {
        let root = temp_dir("precedence");
        let ws = root.join("workspace");
        fs::create_dir_all(&ws).unwrap();

        let alpha = McpServerConfig {
            command: Some("echo".into()),
            args: vec!["global-alpha".into()],
            description: Some("Global Alpha".into()),
            ..Default::default()
        };
        let beta = McpServerConfig {
            url: Some("https://example.com/mcp".into()),
            description: Some("Global Beta".into()),
            ..Default::default()
        };
        upsert_humanagent_mcp_server(&root, "alpha", &alpha).unwrap();
        upsert_humanagent_mcp_server(&root, "beta", &beta).unwrap();

        // Workspace disables alpha and adds gamma.
        let ws_cfg = json!({
            "mcpServers": {
                "alpha": { "disabled": true },
                "gamma": { "command": "npx", "args": ["-y", "demo"], "description": "Workspace Gamma" }
            }
        });
        fs::write(ws.join(".mcp.json"), serde_json::to_string_pretty(&ws_cfg).unwrap()).unwrap();

        let sources = default_mcp_sources();
        let all = load_effective_mcp_servers(&root, Some(&ws), &sources);
        assert_eq!(all.len(), 3);
        assert!(!all["alpha"].effective_enabled);
        assert_eq!(all["alpha"].scope, McpServerScope::Workspace);
        assert!(all["beta"].effective_enabled);
        assert_eq!(all["beta"].transport, McpTransportKind::StreamableHttp);
        assert!(all["gamma"].effective_enabled);
        assert_eq!(all["gamma"].scope, McpServerScope::Workspace);

        // Static catalog excludes disabled servers and sorts deterministically by name.
        let catalog = load_static_mcp_catalog(&root, Some(&ws), &sources);
        let names: Vec<&str> = catalog.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["beta", "gamma"]);

        // Removal works atomically.
        assert!(remove_humanagent_mcp_server(&root, "beta").unwrap());
        assert!(!remove_humanagent_mcp_server(&root, "beta").unwrap());
        let after = load_effective_mcp_servers(&root, Some(&ws), &sources);
        assert!(!after.contains_key("beta"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_codex_mcp_toml_sections_and_skips_nested_tools() {
        let toml = r#"
[mcp_servers.alpha]
command = "/usr/local/bin/alpha"
args = ["--stdio", "fast"]
env_vars = ["HOME", "PATH"]
startup_timeout_sec = 12.5
enabled = true

[mcp_servers.alpha.env]
TOKEN_KEY = "redacted-val"

[mcp_servers.alpha.tools.my_tool]
approval_mode = "approve"

[mcp_servers.remote]
url = "http://127.0.0.1:9999/mcp"
enabled = false
"#;
        let parsed = parse_codex_mcp_toml_text(toml);
        assert_eq!(parsed.len(), 2);
        let alpha = &parsed["alpha"];
        assert_eq!(alpha.command.as_deref(), Some("/usr/local/bin/alpha"));
        assert_eq!(alpha.args, vec!["--stdio", "fast"]);
        assert_eq!(alpha.env_vars, vec!["HOME", "PATH"]);
        assert_eq!(alpha.startup_timeout_secs, Some(13));
        assert_eq!(alpha.env.get("TOKEN_KEY").map(String::as_str), Some("redacted-val"));
        assert!(alpha.effective_enabled());
        assert_eq!(parsed["remote"].url.as_deref(), Some("http://127.0.0.1:9999/mcp"));
        assert!(!parsed["remote"].effective_enabled());
    }
}
