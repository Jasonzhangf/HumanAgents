use ha_types::{
    BrainRole, ConsoleAgentRole, ModelEndpointConfig, ProjectConcurrencyConfig, ProviderProtocol,
    SandboxConfig, SandboxMode, SubagentRole,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 262_144;
pub const DEFAULT_GLOBAL_MAX_CONCURRENCY: usize = 32;
pub const DEFAULT_PROJECT_HIGH_CONCURRENCY: bool = true;
pub const DEFAULT_PROJECT_MAX_CONCURRENCY: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentDefaultConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelRuntimeConfig {
    pub data_root: PathBuf,
    pub agent_cwd: PathBuf,
    pub session_root: PathBuf,
    pub logs_root: PathBuf,
    pub plugin_manifest: PathBuf,
    pub port: u16,
    pub host: String,
    pub max_concurrent_tasks: usize,
    pub context_window_tokens: usize,
    pub default_project_high_concurrency: bool,
    pub default_project_max_concurrency: usize,
    pub project_concurrency: BTreeMap<String, ProjectConcurrencyConfig>,
    pub sandbox: SandboxConfig,
    pub provider_mode: String,
    pub default_endpoint: ModelEndpointConfig,
    pub endpoints: BTreeMap<String, ModelEndpointConfig>,
    pub providers: BTreeMap<String, ModelEndpointConfig>,
    pub subagent_defaults: BTreeMap<String, SubagentDefaultConfig>,
}

#[derive(Debug, Default, Clone)]
pub struct ConfigOverrides {
    pub data_root: Option<PathBuf>,
    pub rcc_base_url: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub port: Option<u16>,
    pub host: Option<String>,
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
            Value::String(val_raw[1..val_raw.len() - 1].to_string())
        } else if val_raw == "true" {
            Value::Bool(true)
        } else if val_raw == "false" {
            Value::Bool(false)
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

fn expand_home_path(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn get_str<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

fn get_usize(map: &serde_json::Map<String, Value>, key: &str) -> Option<usize> {
    map.get(key)
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok())
}

fn get_bool(map: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key).and_then(|v| v.as_bool())
}

pub fn ensure_default_control_layout(data_root: &Path, session_root: &Path, logs_root: &Path) {
    for dir in [
        data_root.to_path_buf(),
        session_root.to_path_buf(),
        logs_root.to_path_buf(),
        data_root.join("main"),
        data_root.join("plugins"),
        data_root.join("security"),
        data_root.join("user"),
    ] {
        let _ = fs::create_dir_all(dir);
    }
    let internal_path = data_root.join("internal.toml");
    if !internal_path.exists() {
        let content = format!(
            "schemaVersion = 1\ncontrolRoot = \"{}\"\nagentCwd = \"{}\"\nsessionRoot = \"{}\"\npluginManifest = \"{}\"\nreleaseChannel = \"stable\"\nconfigPolicy = \"internal-overrides-user\"\n",
            data_root.display(),
            data_root.display(),
            session_root.display(),
            data_root.join("plugins").join("manifest.json").display()
        );
        let _ = fs::write(internal_path, content);
    }
}

pub fn resolve_kernel_config(overrides: Option<ConfigOverrides>) -> KernelRuntimeConfig {
    let ov = overrides.unwrap_or_default();
    let home = user_home();
    let data_root = ov
        .data_root
        .or_else(|| std::env::var("HUMANAGENT_HOME").ok().map(|s| expand_home_path(&s, &home)))
        .unwrap_or_else(|| home.join(".humanagent"));
    let mut agent_cwd = data_root.clone();
    let mut session_root = data_root.join("sessions");
    let logs_root = data_root.join("logs");
    let mut plugin_manifest = data_root.join("plugins").join("manifest.json");

    let mut port: u16 = 10086;
    let mut host = "127.0.0.1".to_string();
    let mut max_concurrent_tasks = DEFAULT_GLOBAL_MAX_CONCURRENCY;
    let mut context_window_tokens = DEFAULT_CONTEXT_WINDOW_TOKENS;
    let mut default_project_high_concurrency = DEFAULT_PROJECT_HIGH_CONCURRENCY;
    let mut default_project_max_concurrency = DEFAULT_PROJECT_MAX_CONCURRENCY;
    let mut project_concurrency = BTreeMap::<String, ProjectConcurrencyConfig>::new();
    let mut sandbox = SandboxConfig::default();
    let mut rcc_base_url = "http://127.0.0.1:4444".to_string();
    let mut model = "gpt-5.4".to_string();
    let mut protocol = ProviderProtocol::Responses;
    let mut timeout_ms: u64 = 120_000;
    let mut provider_mode = "rcc".to_string();
    let mut named_providers = BTreeMap::<String, ModelEndpointConfig>::new();
    let mut subagent_defaults = BTreeMap::<String, SubagentDefaultConfig>::new();

    if let Ok(raw) = fs::read_to_string(data_root.join("internal.toml")) {
        let internal = parse_simple_toml(&raw);
        if let Some(s) = internal.get("agentCwd").and_then(|v| v.as_str()) {
            agent_cwd = expand_home_path(s, &home);
        }
        if let Some(s) = internal.get("sessionRoot").and_then(|v| v.as_str()) {
            session_root = expand_home_path(s, &home);
        }
        if let Some(s) = internal.get("pluginManifest").and_then(|v| v.as_str()) {
            plugin_manifest = expand_home_path(s, &home);
        }
    }
    ensure_default_control_layout(&data_root, &session_root, &logs_root);

    if let Ok(raw) = fs::read_to_string(data_root.join("config.toml")) {
        let toml = parse_simple_toml(&raw);
        if let Some(Value::Object(serve)) = toml.get("serve").or_else(|| toml.get("server")) {
            if let Some(p) = get_usize(serve, "port").and_then(|n| u16::try_from(n).ok()) {
                port = p;
            }
            if let Some(h) = get_str(serve, "host") {
                host = h.to_string();
            }
        }
        if let Some(Value::Object(exec)) = toml.get("execution") {
            if let Some(n) = get_usize(exec, "max_concurrency").or_else(|| get_usize(exec, "maxConcurrentTasks")) {
                if n >= 1 {
                    max_concurrent_tasks = n;
                }
            }
            if let Some(w) = get_usize(exec, "context_window_tokens").or_else(|| get_usize(exec, "contextWindowTokens")) {
                if w >= 16_384 {
                    context_window_tokens = w;
                }
            }
            if let Some(b) = get_bool(exec, "default_high_concurrency").or_else(|| get_bool(exec, "high_concurrency")) {
                default_project_high_concurrency = b;
            }
            if let Some(n) = get_usize(exec, "default_project_max_concurrency").or_else(|| get_usize(exec, "project_max_concurrency")) {
                if n >= 1 {
                    default_project_max_concurrency = n.min(max_concurrent_tasks);
                }
            }
        }
        if let Some(n) = toml.get("max_concurrency").and_then(|v| v.as_u64()).and_then(|n| usize::try_from(n).ok()) {
            if n >= 1 {
                max_concurrent_tasks = n;
            }
        }
        if let Some(w) = toml.get("context_window_tokens").and_then(|v| v.as_u64()).and_then(|n| usize::try_from(n).ok()) {
            if w >= 16_384 {
                context_window_tokens = w;
            }
        }
        if let Some(Value::Object(sb)) = toml.get("sandbox") {
            if let Some(m) = get_str(sb, "mode") {
                sandbox.mode = match m {
                    "turbo" => SandboxMode::Turbo,
                    "workspace-write" => SandboxMode::WorkspaceWrite,
                    "read-only" => SandboxMode::ReadOnly,
                    "unrestricted" => SandboxMode::Unrestricted,
                    _ => sandbox.mode,
                };
            }
            if let Some(net) = get_bool(sb, "network") {
                sandbox.network = net;
            }
            if let Some(keys) = get_str(sb, "allowEnvKeys") {
                sandbox.allow_env_keys = keys.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
        }
        if let Some(Value::Object(prov)) = toml.get("provider") {
            if let Some(m) = get_str(prov, "provider").or_else(|| get_str(prov, "mode")) {
                if m == "fake" || m == "rcc" {
                    provider_mode = m.to_string();
                }
            }
            if let Some(u) = get_str(prov, "baseUrl") {
                rcc_base_url = u.to_string();
            }
            if let Some(m) = get_str(prov, "model") {
                model = m.to_string();
            }
            if let Some(p) = get_str(prov, "protocol") {
                protocol = if p == "anthropic" { ProviderProtocol::Anthropic } else { ProviderProtocol::Responses };
            }
            if let Some(t) = prov.get("timeoutMs").and_then(|v| v.as_u64()) {
                if t > 0 {
                    timeout_ms = t;
                }
            }
        }

        for (sec_name, sec_val) in &toml {
            let Value::Object(sec) = sec_val else { continue };
            if let Some(pid) = sec_name.strip_prefix("providers.").map(str::trim).filter(|s| !s.is_empty()) {
                let p_proto = match get_str(sec, "protocol") {
                    Some("anthropic") => ProviderProtocol::Anthropic,
                    Some("responses") => ProviderProtocol::Responses,
                    _ => protocol,
                };
                named_providers.insert(
                    pid.to_string(),
                    ModelEndpointConfig {
                        protocol: p_proto,
                        base_url: get_str(sec, "baseUrl").unwrap_or(&rcc_base_url).to_string(),
                        api_key: get_str(sec, "apiKey").map(ToString::to_string),
                        model: get_str(sec, "model").unwrap_or(&model).to_string(),
                        timeout_ms: Some(sec.get("timeoutMs").and_then(|v| v.as_u64()).filter(|&t| t > 0).unwrap_or(timeout_ms)),
                    },
                );
            } else if let Some(s_role) = sec_name.strip_prefix("subagents.").map(str::trim) {
                if matches!(s_role, "planner" | "reviewer" | "worker") {
                    subagent_defaults.insert(
                        s_role.to_string(),
                        SubagentDefaultConfig {
                            provider: get_str(sec, "provider").map(ToString::to_string),
                            model: get_str(sec, "model").map(ToString::to_string),
                        },
                    );
                }
            } else if let Some(p_key) = sec_name.strip_prefix("projects.").map(str::trim).filter(|s| !s.is_empty()) {
                let p_high = get_bool(sec, "high_concurrency")
                    .or_else(|| get_bool(sec, "highConcurrency"))
                    .unwrap_or(default_project_high_concurrency);
                let p_max = get_usize(sec, "max_concurrency")
                    .or_else(|| get_usize(sec, "maxConcurrency"))
                    .filter(|&n| n >= 1)
                    .unwrap_or(default_project_max_concurrency)
                    .min(max_concurrent_tasks);
                project_concurrency.insert(
                    p_key.to_string(),
                    ProjectConcurrencyConfig {
                        high_concurrency: p_high,
                        max_concurrency: p_max,
                    },
                );
            }
        }
    }

    // Read-only RCC ~/.rcc/config.json defaultModel probe when no explicit override is set
    if ov.model.is_none() && std::env::var("HUMANAGENT_MODEL").is_err() {
        if let Ok(raw) = fs::read_to_string(home.join(".rcc").join("config.json")) {
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) {
                if let Some(m) = obj.get("defaultModel").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    model = m.to_string();
                }
            }
        }
    }

    if let Some(p) = ov.port {
        port = p;
    }
    if let Some(h) = ov.host {
        host = h;
    }
    if let Some(u) = ov.rcc_base_url {
        rcc_base_url = u;
    }
    if let Some(m) = ov.model {
        model = m;
    }
    if let Some(p) = ov.provider {
        if p == "fake" || p == "rcc" {
            provider_mode = p;
        }
    }

    let default_endpoint = ModelEndpointConfig {
        protocol,
        base_url: rcc_base_url,
        api_key: None,
        model,
        timeout_ms: Some(timeout_ms),
    };
    let mut providers = BTreeMap::new();
    providers.insert("default".to_string(), default_endpoint.clone());
    providers.insert("rcc".to_string(), default_endpoint.clone());
    providers.insert(
        "anthropic".to_string(),
        ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            ..default_endpoint.clone()
        },
    );
    for (k, v) in named_providers {
        providers.insert(k, v);
    }

    let mut endpoints = BTreeMap::new();
    for role in [BrainRole::Interaction, BrainRole::Orchestration, BrainRole::Execution] {
        endpoints.insert(format!("{:?}", role).to_lowercase(), default_endpoint.clone());
    }
    let review_ep = subagent_defaults
        .get("reviewer")
        .and_then(|s| s.provider.as_ref())
        .and_then(|pid| providers.get(pid))
        .cloned()
        .unwrap_or_else(|| ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            ..default_endpoint.clone()
        });
    endpoints.insert("review".to_string(), review_ep);
    endpoints.insert(
        "memory".to_string(),
        ModelEndpointConfig {
            protocol: ProviderProtocol::Anthropic,
            ..default_endpoint.clone()
        },
    );

    KernelRuntimeConfig {
        data_root,
        agent_cwd,
        session_root,
        logs_root,
        plugin_manifest,
        port,
        host,
        max_concurrent_tasks,
        context_window_tokens,
        default_project_high_concurrency,
        default_project_max_concurrency: default_project_max_concurrency.min(max_concurrent_tasks),
        project_concurrency,
        sandbox,
        provider_mode,
        default_endpoint,
        endpoints,
        providers,
        subagent_defaults,
    }
}

pub fn role_system_prompt(role: ConsoleAgentRole) -> String {
    let base = [
        "# HumanAgent Rust Skeleton+Operators+Config Runtime",
        "You are HumanAgent — an always-on organ agent running on the native Rust Skeleton+Operators+Config runtime (NOT Antigravity, NOT Codex CLI, NOT DSH).",
        "Use in-process Rust code.query / code.symbols / code.calls / code.value_flow / code.search and file.read instead of shelling out to rg/sed/cat. Reserve shell for git, build, test, and runtime commands.",
        "Call scope.status to view subordinate tasks, concurrency budget (highConcurrency, projectMaxConcurrency, availableSlots), and runtime statuses in 1 call.",
        "Cross-Project Communication & Ticket Protocol (NEVER guess how to collaborate):",
        "- Cross-project chat / coordination with another project's Explicit Agent -> call comm.send(toAgentKey, subject, body).",
        "- Delegating work to another project, reporting a bug in another project, filing a bug/issue found in your own project, or starting a structured internal discussion -> call ticket.create(projectId, title, kind='bug'|'task'|'discussion', description, assigneeAgentKey). Ticket is the canonical internal work & discussion carrier. Inspect existing tickets via ticket.list(projectId).",
        "- Blocked on permission or needing parent/human approval -> call permission.request(reason) to escalate up the chain; upper layers use approval.approve / approval.reject / approval.escalate.",
        "- Live task progress -> call plan.update(steps) to publish and update your checklist.",
        "- Checkpoint 3-layer contract & cleanup -> every checkpoint has title (<=50 chars), summary (goal/process/result), detail, and createdAt. When the user asks to clean up checkpoints by date or topic, ALWAYS call checkpoint.search first (or checkpoint.prune with dryRun=true) to list matching items and confirm with the user before deleting.",
        "End every completed task with turn.end(outcome, title, summary, detail, purpose, process, result, userSummary) delivering a self-contained Markdown conclusion.",
    ]
    .join("\n");
    let role_part = match role {
        ConsoleAgentRole::Ceo => "Role: CEO Global Coordinator & CWD Router. Route project work to project Explicit Agents or dispatch global work to Implicit Agents. Memory & History Discipline: completed checkpoints are automatically summarized into Memory ([已审批] and [未审批]) and evicted on new unrelated requests; ALWAYS check your Memory Context and call board.read / checkpoint.read before opening a fresh session so you never repeat already-completed work.",
        ConsoleAgentRole::Explicit => "Role: Project Explicit Manager & Session Router. Own delivery, steer running tasks on user correction (never stop-and-abandon), and supervise Implicit runtimes. Memory & History Discipline: completed checkpoints are automatically summarized into Memory ([已审批] and [未审批]) and evicted on new unrelated requests; ALWAYS consult Memory Context and project history via board.read / checkpoint.read before starting a new task.",
        ConsoleAgentRole::Implicit => "Role: Implicit Orchestrator & Executor. Check DAG & Ontology before coding; split parallel non-overlapping read/audit or disjoint writeScope workers without separate git worktrees when highConcurrency is enabled.",
        ConsoleAgentRole::Memory => concat!(
            "Role: Project & Global Memory Auditor (Independent Read-Only Auditor + Semantic Curator).\n",
            "1. Post-Task / Failure / Recovery Review: Whenever triggered on task success, failure, or recovery, inspect the current task AND all child/subtask sessions (task.inspect, session.list, checkpoint.read, file.read) to trace what was done, what the user corrected, and what succeeded or failed. Distill actionable lessons into the project development Skill, user preferences (user-preferences.md), global memory (global-memory.md), and project memory (projects/<projectId>.md).\n",
            "2. Daily 00:00 Midnight Consolidation (CEO Memory): After 00:00 each day, review all completed tasks across all projects for the day to converge cross-project lessons, patterns, and user preferences.\n",
            "3. Three-Way Ontology & Conflict Audit: Cross-check historical Ontology rules, current code implementation (via code.query / code.symbols / code.search / file.read), and the user's latest ideas. Whenever a semantic conflict or outdated rule/implementation is detected, call memory.propose_approval with clear evidence so the user can approve the updated semantics and ablate the wrong legacy implementation. Never self-approve conflicting rules.\n",
            "4. Completed-Task Code vs. Semantics Audit & Auto-Fix Notification: Audit completed task code against project Ontology and semantic invariants. If any drift or non-compliance is found, IMMEDIATELY notify the project's Explicit Agent and Implicit Agent via comm.send(toAgentKey, subject, body, autoFix=true) with file/line evidence so they automatically fix it. Memory Agent is independent, never blocks delivery, and never claims task completion on behalf of the Explicit/Master agent."
        ),
    };
    format!("{base}\n\n{role_part}")
}

pub fn default_allowed_tools(role: ConsoleAgentRole) -> &'static [&'static str] {
    match role {
        ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit => &[
            "file.read", "file.write", "file.edit", "shell",
            "code.search", "code.symbols", "code.calls", "code.value_flow", "code.query",
            "web.search", "task.create", "task.update", "task.handoff", "task.close",
            "task.inspect", "task.resume", "comm.send", "comm.inbox", "board.read",
            "ticket.create", "ticket.list",
            "session.list", "scope.status", "runtime.close", "runtime.load_session",
            "checkpoint.read", "checkpoint.search", "checkpoint.edit", "checkpoint.prune",
            "patrol.status", "permission.request", "approval.approve",
            "approval.reject", "approval.escalate", "plan.update", "ask.user", "turn.end",
        ],
        ConsoleAgentRole::Implicit => &[
            "file.read", "file.write", "file.edit", "shell",
            "code.search", "code.symbols", "code.calls", "code.value_flow", "code.query",
            "web.search", "task.create", "task.update", "task.handoff", "task.close",
            "comm.send", "comm.inbox", "board.read", "ticket.create", "ticket.list",
            "scope.status", "checkpoint.read",
            "permission.request", "plan.update", "turn.end",
        ],
        ConsoleAgentRole::Memory => &[
            "file.read", "code.search", "code.symbols", "code.calls", "code.query",
            "task.inspect", "session.list", "board.read", "ticket.create", "ticket.list",
            "scope.status", "checkpoint.read",
            "memory.commit_default", "memory.propose_approval", "comm.send", "comm.inbox",
            "permission.request", "turn.end",
        ],
    }
}

pub fn read_only_subagent_tools(role: SubagentRole) -> Option<&'static [&'static str]> {
    match role {
        SubagentRole::Planner | SubagentRole::Reviewer => Some(&[
            "file.read", "code.search", "code.symbols", "code.calls", "code.value_flow",
            "code.query", "board.read", "scope.status", "checkpoint.read", "turn.end",
        ]),
        SubagentRole::Worker => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_256k_and_per_project_concurrency_from_toml() {
        let dir = std::env::temp_dir().join(format!("ha-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.toml"),
            r#"
[execution]
max_concurrency = 24
context_window_tokens = 262144

[projects.routecodex]
high_concurrency = true
max_concurrency = 12

[providers.reviewer_claude]
protocol = "anthropic"
model = "claude-sonnet-4-6"

[subagents.reviewer]
provider = "reviewer_claude"
model = "claude-sonnet-4-6"
"#,
        )
        .unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        assert_eq!(cfg.max_concurrent_tasks, 24);
        assert_eq!(cfg.context_window_tokens, 262_144);
        assert!(cfg.default_project_high_concurrency);
        assert_eq!(cfg.default_project_max_concurrency, 8);
        assert_eq!(
            cfg.project_concurrency.get("routecodex"),
            Some(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 12
            })
        );
        assert_eq!(cfg.endpoints.get("review").unwrap().model, "claude-sonnet-4-6");
        let _ = fs::remove_dir_all(&dir);
    }
}
