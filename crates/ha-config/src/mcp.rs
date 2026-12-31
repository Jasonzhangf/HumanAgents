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
    atomic_write_str, home_dir, McpExternalCandidate,
    McpScanSourceSummary, McpServerCatalogEntry, McpServerConfig, McpServerScope,
    McpTransportKind, ResolvedMcpServerConfig,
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

// @table:protocols id=ha_config.external_mcp_source_rel_path object=McpExternalSource direction=inbound protocol=external-mcp-source-path
const EXTERNAL_MCP_SOURCE_REL_PATH_TABLE: &[(&str, &[&str])] = &[
    ("antigravity", &[".gemini", "antigravity", "mcp_config.json"]),
    ("claude", &[".claude.json"]),
    ("codex", &[".codex", "config.toml"]),
];

fn external_source_path(source_kind: &str) -> Option<PathBuf> {
    let home = home_dir()?;
    let segments = appsdk_table_engine::find_rule(EXTERNAL_MCP_SOURCE_REL_PATH_TABLE, |row| {
        row.0 == source_kind
    })
    .expect("EXTERNAL_MCP_SOURCE_REL_PATH_TABLE must have unique source keys")?
    .1;
    Some(segments.iter().fold(home, |acc, seg| acc.join(seg)))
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

fn parse_positive_ceil_secs(val: &str) -> Option<u64> {
    val.parse::<f64>()
        .ok()
        .filter(|f| f.is_finite() && *f >= 1.0)
        .map(|f| f.ceil() as u64)
}

// @table:protocols id=ha_config.codex_mcp_toml_key object=McpServerConfig direction=inbound protocol=codex-mcp-toml-field
const CODEX_MCP_TOML_KEY_TABLE: &[(&str, fn(&mut McpServerConfig, &str))] = &[
    ("command", |cfg, val| cfg.command = Some(strip_toml_quotes(val))),
    ("args", |cfg, val| cfg.args = parse_toml_string_array(val)),
    ("cwd", |cfg, val| cfg.cwd = Some(strip_toml_quotes(val))),
    ("url", |cfg, val| cfg.url = Some(strip_toml_quotes(val))),
    ("env_vars", |cfg, val| cfg.env_vars = parse_toml_string_array(val)),
    ("enabled", |cfg, val| {
        if let Ok(b) = val.parse::<bool>() {
            cfg.enabled = b;
        }
    }),
    ("description", |cfg, val| cfg.description = Some(strip_toml_quotes(val))),
    ("startup_timeout_sec", |cfg, val| {
        if let Some(secs) = parse_positive_ceil_secs(val) {
            cfg.startup_timeout_secs = Some(secs);
        }
    }),
    ("startup_timeout_secs", |cfg, val| {
        if let Some(secs) = parse_positive_ceil_secs(val) {
            cfg.startup_timeout_secs = Some(secs);
        }
    }),
    ("tool_timeout_sec", |cfg, val| {
        if let Some(secs) = parse_positive_ceil_secs(val) {
            cfg.tool_timeout_secs = Some(secs);
        }
    }),
    ("tool_timeout_secs", |cfg, val| {
        if let Some(secs) = parse_positive_ceil_secs(val) {
            cfg.tool_timeout_secs = Some(secs);
        }
    }),
];

fn apply_codex_mcp_toml_key(cfg: &mut McpServerConfig, key: &str, val: &str) {
    if let Some((_, apply_fn)) =
        appsdk_table_engine::find_rule(CODEX_MCP_TOML_KEY_TABLE, |row| row.0 == key)
            .expect("CODEX_MCP_TOML_KEY_TABLE must have unique field keys")
    {
        apply_fn(cfg, val);
    }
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
                apply_codex_mcp_toml_key(cfg, key, val);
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
                    }
                }
                continue;
            }
        };
        target.insert(
            name.clone(),
            ResolvedMcpServerConfig {
                name,
                scope,
                source_path: source_str.clone(),
                transport,
                config: cfg,
                effective_enabled,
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

/// Read-only scan of default drop-in MCP folders (`<data_root>/mcp.d/*.json`,
/// `~/.agents/mcp/*.json`, `<workspace>/.mcp.json`) and host CLI configs (Antigravity, Codex,
/// Claude, Cursor). NEVER modifies external files or auto-loads them into tasks.
fn scan_mcp_json_dropin_dir(dir: &Path) -> Vec<(String, PathBuf, McpServerConfig)> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json")))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(obj) = val.get("mcpServers").and_then(Value::as_object) {
            for (name, entry_val) in obj {
                if sanitize_server_name(name).is_err() {
                    continue;
                }
                if let Ok(cfg) = serde_json::from_value::<McpServerConfig>(entry_val.clone()) {
                    out.push((name.trim().to_string(), path.clone(), cfg));
                }
            }
        } else if val.is_object() {
            let inferred_name = val
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| path.file_stem().and_then(|s| s.to_str()).map(ToString::to_string));
            if let Some(raw_name) = inferred_name {
                if sanitize_server_name(&raw_name).is_ok() {
                    if let Ok(cfg) = serde_json::from_value::<McpServerConfig>(val) {
                        if resolve_mcp_transport(&cfg).is_some() {
                            out.push((raw_name, path.clone(), cfg));
                        }
                    }
                }
            }
        }
    }
    out
}

fn collect_scannable_raw_candidates(
    data_root: &Path,
    workspace_cwd: Option<&Path>,
) -> (Vec<(String, String, PathBuf, McpServerConfig)>, Vec<McpScanSourceSummary>) {
    let mut items: Vec<(String, String, PathBuf, McpServerConfig)> = Vec::new();
    let mut sources: Vec<McpScanSourceSummary> = Vec::new();

    // 1. Default HumanAgent drop-in folder `<data_root>/mcp.d/*.json`.
    let ha_dir = data_root.join("mcp.d");
    let ha_dir_entries = scan_mcp_json_dropin_dir(&ha_dir);
    sources.push(McpScanSourceSummary {
        kind: "humanagent_dir".to_string(),
        label: "HumanAgent MCP 目录".to_string(),
        path: ha_dir.display().to_string(),
        exists: ha_dir.is_dir(),
        count: ha_dir_entries.len(),
    });
    for (name, p, cfg) in ha_dir_entries {
        items.push(("humanagent_dir".to_string(), name, p, cfg));
    }

    // 2. Global drop-in folder `~/.agents/mcp/*.json`.
    if let Some(home) = home_dir() {
        let agents_dir = home.join(".agents").join("mcp");
        let agents_entries = scan_mcp_json_dropin_dir(&agents_dir);
        sources.push(McpScanSourceSummary {
            kind: "agents_dir".to_string(),
            label: "全局 MCP 目录 (~/.agents/mcp)".to_string(),
            path: agents_dir.display().to_string(),
            exists: agents_dir.is_dir(),
            count: agents_entries.len(),
        });
        for (name, p, cfg) in agents_entries {
            items.push(("agents_dir".to_string(), name, p, cfg));
        }
    }

    // 3. Active workspace `<workspace>/.mcp.json`.
    if let Some(cwd) = workspace_cwd {
        let ws_file = workspace_mcp_config_path(cwd);
        let parsed = if ws_file.is_file() {
            parse_mcp_servers_json(&ws_file)
        } else {
            BTreeMap::new()
        };
        sources.push(McpScanSourceSummary {
            kind: "project".to_string(),
            label: "当前项目 (.mcp.json)".to_string(),
            path: ws_file.display().to_string(),
            exists: ws_file.is_file(),
            count: parsed.len(),
        });
        for (name, cfg) in parsed {
            items.push(("project".to_string(), name, ws_file.clone(), cfg));
        }
    }

    // 4. Host CLI configs (strictly read-only).
    if let Some(home) = home_dir() {
        let ext_specs: Vec<(&str, &str, Vec<PathBuf>, bool)> = vec![
            (
                "antigravity",
                "Antigravity",
                vec![home.join(".gemini").join("antigravity").join("mcp_config.json")],
                false,
            ),
            ("codex", "Codex CLI", vec![home.join(".codex").join("config.toml")], true),
            (
                "claude",
                "Claude",
                vec![
                    home.join(".claude.json"),
                    home.join("Library")
                        .join("Application Support")
                        .join("Claude")
                        .join("claude_desktop_config.json"),
                ],
                false,
            ),
            ("cursor", "Cursor", vec![home.join(".cursor").join("mcp.json")], false),
        ];
        for (kind, label, paths, is_toml) in ext_specs {
            let mut exists = false;
            let mut count = 0usize;
            let display_path = paths
                .first()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            for p in paths {
                if !p.is_file() {
                    continue;
                }
                exists = true;
                let parsed = if is_toml {
                    parse_codex_mcp_toml_file(&p)
                } else {
                    parse_mcp_servers_json(&p)
                };
                count += parsed.len();
                for (name, cfg) in parsed {
                    items.push((kind.to_string(), name, p.clone(), cfg));
                }
            }
            sources.push(McpScanSourceSummary {
                kind: kind.to_string(),
                label: label.to_string(),
                path: display_path,
                exists,
                count,
            });
        }
    }

    (items, sources)
}

pub fn scan_external_mcp_candidates_with_sources(
    data_root: &Path,
    workspace_cwd: Option<&Path>,
) -> (Vec<McpExternalCandidate>, Vec<McpScanSourceSummary>) {
    let configured: BTreeSet<String> =
        load_effective_mcp_servers(data_root, workspace_cwd, &default_mcp_sources())
            .into_keys()
            .collect();
    let (raw_items, sources) = collect_scannable_raw_candidates(data_root, workspace_cwd);
    let mut out = Vec::with_capacity(raw_items.len());
    for (source_kind, name, path, cfg) in raw_items {
        let description = cfg.resolved_description();
        out.push(McpExternalCandidate {
            already_configured: configured.contains(&name),
            transport: resolve_mcp_transport(&cfg),
            command: cfg.command,
            url: cfg.url,
            description,
            name,
            source_kind,
            source_path: path.display().to_string(),
        });
    }
    (out, sources)
}

/// Selectively imports one candidate `(source_kind, name)` into `<data_root>/mcp.json`
/// without exposing secret `env` / `headers` values to the HTTP caller.
pub fn import_external_mcp_candidate(
    data_root: &Path,
    workspace_cwd: Option<&Path>,
    source_kind: &str,
    name: &str,
) -> Result<ResolvedMcpServerConfig, String> {
    let target_kind = source_kind.trim().to_ascii_lowercase();
    let target_name = sanitize_server_name(name)?;
    let (raw_items, _) = collect_scannable_raw_candidates(data_root, workspace_cwd);
    let Some((_, _, _, mut cfg)) = raw_items
        .into_iter()
        .find(|(k, n, _, _)| k == &target_kind && n == &target_name)
    else {
        return Err(format!(
            "MCP candidate `{target_name}` not found in source `{target_kind}`"
        ));
    };
    cfg.disabled = None;
    cfg.enabled = true;
    let transport = resolve_mcp_transport(&cfg)
        .ok_or_else(|| format!("MCP candidate `{target_name}` has invalid transport configuration"))?;
    upsert_humanagent_mcp_server(data_root, &target_name, &cfg)?;
    Ok(ResolvedMcpServerConfig {
        name: target_name,
        scope: McpServerScope::HumanAgent,
        source_path: humanagent_mcp_config_path(data_root).display().to_string(),
        transport,
        config: cfg,
        effective_enabled: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let base = PathBuf::from(ha_types::test_tmp_root());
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

    #[test]
    fn scans_dropin_mcp_dir_and_imports_selectively_into_humanagent_mcp_json() {
        let root = temp_dir("dropin-import");
        let dropin_dir = root.join("mcp.d");
        fs::create_dir_all(&dropin_dir).unwrap();
        fs::write(
            dropin_dir.join("single.json"),
            serde_json::to_string_pretty(&json!({
                "name": "single-srv",
                "command": "echo",
                "args": ["ok"],
                "description": "Single drop-in server",
                "env": { "SECRET": "keep-local" }
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            dropin_dir.join("bundle.json"),
            serde_json::to_string_pretty(&json!({
                "mcpServers": {
                    "bundle-a": { "url": "https://example.com/a", "description": "Bundle A" },
                    "bundle-b": { "url": "https://example.com/b", "description": "Bundle B" }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let (candidates, sources) = scan_external_mcp_candidates_with_sources(&root, None);
        let ha_dir_src = sources.iter().find(|s| s.kind == "humanagent_dir").unwrap();
        assert!(ha_dir_src.exists);
        assert_eq!(ha_dir_src.count, 3);
        assert!(candidates.iter().any(|c| c.name == "single-srv" && !c.already_configured));
        assert!(candidates.iter().any(|c| c.name == "bundle-a" && !c.already_configured));

        // Selective import writes ONLY `single-srv`, leaving `bundle-a` / `bundle-b` untouched.
        let imported = import_external_mcp_candidate(&root, None, "humanagent_dir", "single-srv").unwrap();
        assert_eq!(imported.name, "single-srv");
        assert_eq!(imported.scope, McpServerScope::HumanAgent);
        let effective = load_effective_mcp_servers(&root, None, &default_mcp_sources());
        assert!(effective.contains_key("single-srv"));
        assert!(!effective.contains_key("bundle-a"));
        assert!(!effective.contains_key("bundle-b"));

        let _ = fs::remove_dir_all(&root);
    }
}
