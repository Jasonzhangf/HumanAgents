use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::io::{IsTerminal, Read};
use std::pin::Pin;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalProjectInfo {
    pub project_id: String,
    pub name: String,
    pub workspace: String,
    pub cwd: String,
    pub explicit_agent_key: String,
    pub runtime_status: String,
    pub live_task_count: u64,
}

pub use ha_config::{parse_cli_config_overrides, CliConfigField, CliFlagSpec, CLI_FLAG_TABLE};
use ha_config::{has_flag, read_flag, read_multi_flag, read_project_flag};

fn collect_positional_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = usize::from(args.first().map(String::as_str) == Some("send"));
    while i < args.len() {
        let a = args[i].as_str();
        if ha_config::cli_flag_spec(a).is_some_and(|spec| spec.takes_value) {
            i += 2;
        } else if a.starts_with('-') {
            i += 1;
        } else {
            out.push(args[i].clone());
            i += 1;
        }
    }
    out
}

/// Resolve `(target_project, message)` for `humanagent send`:
/// - `humanagent send <project> "<msg>"`
/// - `humanagent send "<msg>"` (defaults to `ceo`)
/// - `humanagent send -p <project> "<msg>"`
/// - `humanagent send --project <project> -m "<msg>"`
/// - `echo "<msg>" | humanagent send [project]`
fn parse_send_args(args: &[String], stdin_piped: bool) -> (String, String) {
    let flag_proj = read_project_flag(args);
    let flag_msg = read_flag(args, "--message").or_else(|| read_flag(args, "-m"));
    let has_file = read_flag(args, "--file").or_else(|| read_flag(args, "-f")).is_some();
    let use_stdin = has_flag(args, "--stdin") || (flag_msg.is_none() && !has_file && stdin_piped);
    let pos = collect_positional_args(args);

    match (flag_proj, flag_msg) {
        (Some(p), Some(m)) => (p, m),
        (Some(p), None) => (p, pos.join(" ")),
        (None, Some(m)) => {
            let p = pos.first().cloned().unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
            (p, m)
        }
        (None, None) => {
            if (use_stdin || has_file) && pos.len() <= 1 {
                let p = pos.first().cloned().unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                (p, String::new())
            } else if pos.len() >= 2 {
                (pos[0].clone(), pos[1..].join(" "))
            } else if pos.len() == 1 {
                (ha_types::DEFAULT_CEO_AGENT_KEY.to_string(), pos[0].clone())
            } else {
                (ha_types::DEFAULT_CEO_AGENT_KEY.to_string(), String::new())
            }
        }
    }
}

fn is_loopback_base_url(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("https://localhost")
        || lower.starts_with("https://[::1]")
}

fn format_reqwest_error(e: &reqwest::Error) -> String {
    use std::error::Error;
    let mut parts = vec![e.to_string()];
    let mut cur = e.source();
    while let Some(src) = cur {
        parts.push(src.to_string());
        cur = src.source();
    }
    parts.join(" -> ")
}

fn build_file_attachment_message(file_arg: &str, summary_msg: &str) -> Result<String, String> {
    let raw_path = std::path::Path::new(file_arg.trim());
    if !raw_path.is_file() {
        return Err(format!("附件文档不存在或不是普通文件：{file_arg}"));
    }
    let abs_path = std::fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
    let size_bytes = std::fs::metadata(&abs_path).map(|m| m.len()).unwrap_or(0);
    let size_label = if size_bytes >= 1024 {
        format!("{:.1} KB", size_bytes as f64 / 1024.0)
    } else {
        format!("{size_bytes} B")
    };
    let header = format!(
        "[附件文档] {}（{}）\n请使用 file.read 读取上述完整文档并按文档要求执行。",
        abs_path.display(),
        size_label
    );
    let trimmed = summary_msg.trim();
    if trimmed.is_empty() {
        Ok(header)
    } else {
        Ok(format!("{trimmed}\n\n{header}"))
    }
}

fn resolve_base_url(args: &[String]) -> String {
    if let Some(u) = read_flag(args, "--url") {
        return u.trim_end_matches('/').to_string();
    }
    if let Ok(u) = std::env::var("HUMANAGENT_URL") {
        let trimmed = u.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let port = read_flag(args, "--port")
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(10086);
    format!("http://127.0.0.1:{port}")
}

/// Validates that an agent key strictly refers to an Explicit / CEO agent.
/// External callers are NEVER allowed to address `:implicit` or `:memory` agents.
pub fn ensure_explicit_only_target(raw_target: &str) -> Result<(), String> {
    let canonical = ha_types::parse_canonical_agent_key(raw_target)
        .map_err(|err| format!("外部 CLI 边界拒绝：{err}"))?;
    if !ha_operators::fsm::is_external_inbound_role_allowed(canonical.role) {
        return Err(format!("外部 CLI 边界拒绝：禁止直接访问非交互 Agent（{}）。", canonical.canonical));
    }
    Ok(())
}

/// Extracts only registered projects and their sole external-facing Explicit/CEO agent.
pub fn extract_external_projects(workspaces_json: &Value) -> Vec<ExternalProjectInfo> {
    let mut out = Vec::new();
    let mut collect_project = |proj: &Value, ws_name: &str| {
        let project_id = proj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if project_id.is_empty() {
            return;
        }
        let name = proj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&project_id)
            .to_string();
        let cwd = proj
            .get("cwd")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let live_task_count = proj
            .get("liveTaskCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        let explicit_agent = proj
            .get("agents")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|a| {
                    matches!(
                        a.get("role").and_then(|r| r.as_str()),
                        Some("explicit") | Some("ceo")
                    )
                })
            });
        let explicit_agent_key = explicit_agent
            .and_then(|a| a.get("key").and_then(|k| k.as_str()))
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if ha_types::is_global_project(&project_id) {
                    ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                } else {
                    ha_types::agent_key_for_project(&project_id, ha_types::ConsoleAgentRole::Explicit)
                }
            });
        let runtime_status = explicit_agent
            .and_then(|a| a.get("runtimeStatus").and_then(|s| s.as_str()))
            .unwrap_or(if live_task_count > 0 { "busy" } else { "idle" })
            .to_string();

        out.push(ExternalProjectInfo {
            project_id,
            name,
            workspace: ws_name.to_string(),
            cwd,
            explicit_agent_key,
            runtime_status,
            live_task_count,
        });
    };

    if let Some(globals) = workspaces_json.get("globalProjects").and_then(|v| v.as_array()) {
        for p in globals {
            collect_project(p, "global");
        }
    }
    if let Some(workspaces) = workspaces_json.get("workspaces").and_then(|v| v.as_array()) {
        for ws in workspaces {
            let ws_name = ws
                .get("name")
                .or_else(|| ws.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("workspace");
            if let Some(projects) = ws.get("projects").and_then(|v| v.as_array()) {
                for p in projects {
                    collect_project(p, ws_name);
                }
            }
        }
    }
    out
}

fn normalize_cli_cwd(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "/" {
        "/".to_string()
    } else {
        trimmed.trim_end_matches('/').to_string()
    }
}

/// `true` when the needle addresses an agent (canonical `<project>:<role>` or a bare role alias)
/// instead of a project selector.
///
/// Shape detection is delegated to the canonical agent-key operators:
/// - the canonical key grammar (`parse_canonical_agent_key`) decides what an agent key looks like,
///   including the `:` separators, so no caller re-derives the shape by scanning for `':'`;
/// - `AGENT_ROLE_IDENTITY_TABLE` + `SUBAGENT_ROLE_KEYS` (`AGENT_ROLE_DISPLAY_TABLE`) decide what a
///   bare role alias is (`implicit` / `memory` / `worker` / `patrol` / `auditor` / ...).
///
/// A bare alias never passes `parse_canonical_agent_key`, so the caller must hand both cases to
/// `ensure_explicit_only_target`, which fails closed on them.
fn targets_agent_identity(needle: &str) -> bool {
    let is_agent_key = ha_types::parse_canonical_agent_key(needle).is_ok();
    let is_role_alias = ha_types::lookup_agent_role_identity_by_segment(needle).is_some()
        || ha_types::task_projection_core::resolve_role_display_row(needle).is_some();
    is_agent_key || is_role_alias
}

/// Resolves `--project <id|name|explicitKey|cwd>` strictly to a registered project's Explicit/CEO agent.
pub fn resolve_project_target(
    projects: &[ExternalProjectInfo],
    raw_target: &str,
) -> Result<ExternalProjectInfo, String> {
    let needle = raw_target.trim();
    if targets_agent_identity(needle) {
        ensure_explicit_only_target(needle)?;
    }
    let lower = needle.to_ascii_lowercase();
    let norm_cwd = if needle.starts_with('/') {
        Some(normalize_cli_cwd(needle))
    } else {
        None
    };
    if matches!(lower.as_str(), "ceo" | "global" | "全局") {
        if let Some(p) = projects
            .iter()
            .find(|p| ha_types::is_global_project(&p.project_id))
        {
            return Ok(p.clone());
        }
    }
    if let Some(p) = projects.iter().find(|p| {
        p.project_id == needle
            || p.explicit_agent_key == needle
            || p.name.eq_ignore_ascii_case(needle)
            || p.workspace.eq_ignore_ascii_case(needle)
            || norm_cwd
                .as_deref()
                .is_some_and(|c| !p.cwd.trim().is_empty() && normalize_cli_cwd(&p.cwd) == c)
    }) {
        return Ok(p.clone());
    }
    let partial: Vec<&ExternalProjectInfo> = projects
        .iter()
        .filter(|p| {
            p.project_id.to_ascii_lowercase().contains(&lower)
                || p.name.to_ascii_lowercase().contains(&lower)
                || p.workspace.to_ascii_lowercase().contains(&lower)
        })
        .collect();
    if partial.len() == 1 {
        return Ok(partial[0].clone());
    }
    let available: Vec<String> = projects
        .iter()
        .map(|p| format!("{} ({} -> {})", p.project_id, p.name, p.explicit_agent_key))
        .collect();
    Err(format!(
        "未找到匹配的已注册项目「{needle}」。可用项目：\n- {}",
        available.join("\n- ")
    ))
}

fn urlencoding_minimal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn build_cli_resource_op_request(
    base_url: &str,
    resource: &str,
    id: &str,
    op: &str,
    mut fields: serde_json::Map<String, Value>,
) -> (String, Value) {
    fields.insert("op".into(), Value::String(op.to_string()));
    let url = format!("{base_url}/api/op/{}/{}", urlencoding_minimal(resource), urlencoding_minimal(id));
    (url, Value::Object(fields))
}

async fn cli_get_json(
    client: &reqwest::Client,
    url: &str,
    query: Option<&[(String, String)]>,
    action_label: &str,
) -> Result<Value, String> {
    let mut req = client.get(url);
    if let Some(qs) = query {
        req = req.query(qs);
    }
    let resp = req.send().await.map_err(|e| format!("{action_label}失败（{url}）：{e}"))?;
    let status = resp.status();
    if !status.is_success() {
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("GET {url} 返回 HTTP {status}：{txt}"));
    }
    resp.json::<Value>().await.map_err(|e| format!("解析{action_label}响应失败：{e}"))
}

async fn cli_post_json(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
    timeout: Option<Duration>,
    action_label: &str,
) -> Result<Value, String> {
    let mut req = client.post(url).json(body);
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    let resp = req.send().await.map_err(|e| format!("{action_label}失败（{url}）：{}", format_reqwest_error(&e)))?;
    let status = resp.status();
    let val: Value = resp.json().await.unwrap_or_else(|_| json!({ "ok": status.is_success() }));
    if !status.is_success() {
        let msg = val.get("error").and_then(Value::as_str).map(ToString::to_string).unwrap_or_else(|| val.to_string());
        return Err(format!("{action_label}失败（HTTP {status}）：{msg}"));
    }
    Ok(val)
}

async fn fetch_projects(client: &reqwest::Client, base_url: &str) -> Result<Vec<ExternalProjectInfo>, String> {
    let val = cli_get_json(client, &format!("{base_url}/api/workspaces"), None, "连接本地 HumanAgent daemon").await?;
    Ok(extract_external_projects(&val))
}

async fn fetch_history(client: &reqwest::Client, base_url: &str, explicit_agent_key: &str) -> Result<Value, String> {
    let url = format!("{base_url}/api/chat/history?agentKey={}", urlencoding_minimal(explicit_agent_key));
    cli_get_json(client, &url, None, "读取会话历史").await
}

fn print_json(val: &Value) {
    println!("{}", serde_json::to_string_pretty(val).unwrap_or_default());
}

async fn resolve_optional_project_id(client: &reqwest::Client, base_url: &str, raw: Option<String>) -> Option<String> {
    let target = raw.filter(|s| !s.trim().is_empty())?;
    if let Ok(projects) = fetch_projects(client, base_url).await {
        if let Ok(found) = resolve_project_target(&projects, &target) {
            return Some(found.project_id);
        }
    }
    Some(target.trim().to_string())
}

#[derive(Clone, Copy)]
pub struct CliExecCtx<'a> {
    pub client: &'a reqwest::Client,
    pub base_url: &'a str,
    pub cmd: &'a str,
    pub args: &'a [String],
    pub as_json: bool,
}

type CliFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

pub struct CliBugOpRouteRow {
    pub subcommand: &'static str,
    pub aliases: &'static [&'static str],
    pub target_endpoint: &'static str,
    pub handler: for<'a> fn(CliExecCtx<'a>) -> CliFuture<'a>,
}

pub struct CliCommandRouteRow {
    pub command: &'static str,
    pub aliases: &'static [&'static str],
    pub target_endpoint: &'static str,
    pub handler: for<'a> fn(CliExecCtx<'a>) -> CliFuture<'a>,
}

fn bug_list_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let mut qs: Vec<(String, String)> = Vec::new();
        if let Some(pid) = resolve_optional_project_id(ctx.client, ctx.base_url, read_flag(ctx.args, "--project")).await {
            qs.push(("projectId".into(), pid));
        }
        if let Some(q) = read_flag(ctx.args, "--q").or_else(|| read_flag(ctx.args, "--query")) {
            qs.push(("q".into(), q));
        }
        if let Some(k) = read_flag(ctx.args, "--kind") {
            qs.push(("kind".into(), k));
        }
        let include_closed = has_flag(ctx.args, "--include-closed") || has_flag(ctx.args, "--all");
        qs.push(("includeClosed".into(), if include_closed { "true" } else { "false" }.into()));
        let val = cli_get_json(ctx.client, &format!("{}/api/bugs", ctx.base_url), Some(&qs), "查询 Bug").await?;
        if ctx.as_json {
            print_json(&val);
        } else {
            let bugs = val.get("bugs").and_then(Value::as_array).cloned().unwrap_or_default();
            println!("共 {} 条记录：", bugs.len());
            for b in &bugs {
                println!(
                    "  - {} [{} | {} | {}] {}",
                    b.get("bugId").and_then(Value::as_str).unwrap_or("-"),
                    b.get("status").and_then(Value::as_str).unwrap_or("-"),
                    b.get("severity").and_then(Value::as_str).unwrap_or("-"),
                    b.get("projectId").and_then(Value::as_str).unwrap_or("-"),
                    b.get("title").and_then(Value::as_str).unwrap_or(""),
                );
            }
        }
        Ok(())
    })
}

fn collect_bug_dispatch_ids(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 2;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "--url" | "--port" | "--project" | "-p" | "--actor" | "--timeout" | "--id") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if !a.is_empty() && !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(a)) {
            out.push(a.to_string());
        }
        i += 1;
    }
    if let Some(id_flag) = read_flag(args, "--id") {
        let trimmed = id_flag.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn build_bug_analysis_file_note(file_arg: &str) -> Result<(String, String), String> {
    let raw_path = std::path::Path::new(file_arg.trim());
    if !raw_path.is_file() {
        return Err(format!("分析文档不存在或不是普通文件：{file_arg}"));
    }
    let abs_path = std::fs::canonicalize(raw_path).unwrap_or_else(|_| raw_path.to_path_buf());
    let size_bytes = std::fs::metadata(&abs_path).map(|m| m.len()).unwrap_or(0);
    let size_label = if size_bytes >= 1024 {
        format!("{:.1} KB", size_bytes as f64 / 1024.0)
    } else {
        format!("{size_bytes} B")
    };
    let abs_str = abs_path.display().to_string();
    let note = format!(
        "[分析文档] {abs_str}（{size_label}）\n请使用 file.read 读取上述完整分析文档并按要求执行。"
    );
    Ok((abs_str, note))
}

async fn fetch_bug_by_id(
    client: &reqwest::Client,
    base_url: &str,
    bug_id: &str,
    project_id: Option<&str>,
) -> Result<Option<Value>, String> {
    let mut qs = vec![("includeClosed".to_string(), "true".to_string())];
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        qs.push(("projectId".to_string(), pid.to_string()));
    }
    let val = cli_get_json(client, &format!("{base_url}/api/bugs"), Some(&qs), "查询 Bug").await?;
    let found = val
        .get("bugs")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter().find(|b| {
                b.get("bugId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case(bug_id))
            })
        })
        .cloned();
    Ok(found)
}

fn bug_show_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let bug_id = ctx
            .args
            .get(2)
            .filter(|s| !s.starts_with('-'))
            .cloned()
            .or_else(|| read_flag(ctx.args, "--id"))
            .ok_or_else(|| "必须指定 Bug ID：humanagent bug show <BUG_ID> [--project ID] [--json]".to_string())?;
        let project_id = resolve_optional_project_id(ctx.client, ctx.base_url, read_project_flag(ctx.args)).await;
        let Some(bug) = fetch_bug_by_id(ctx.client, ctx.base_url, &bug_id, project_id.as_deref()).await? else {
            return Err(format!("未找到 Bug：{bug_id}"));
        };
        if ctx.as_json {
            print_json(&json!({ "ok": true, "bug": bug }));
        } else {
            println!(
                "{} [{} | {} | {} | {}] {}",
                bug.get("bugId").and_then(Value::as_str).unwrap_or("-"),
                bug.get("status").and_then(Value::as_str).unwrap_or("-"),
                bug.get("severity").and_then(Value::as_str).unwrap_or("-"),
                bug.get("kind").and_then(Value::as_str).unwrap_or("-"),
                bug.get("projectId").and_then(Value::as_str).unwrap_or("-"),
                bug.get("title").and_then(Value::as_str).unwrap_or(""),
            );
            if let Some(desc) = bug.get("description").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                println!("描述：\n{desc}");
            }
            if let Some(tasks) = bug.get("linkedTaskIds").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                let ids: Vec<&str> = tasks.iter().filter_map(Value::as_str).collect();
                println!("关联任务：{}", ids.join(", "));
            }
            if let Some(ev) = bug.get("evidence").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                let items: Vec<&str> = ev.iter().filter_map(Value::as_str).collect();
                println!("证据：{}", items.join(", "));
            }
            if let Some(res) = bug.get("resolution").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                println!("结案反馈：\n{res}");
            }
            if let Some(notes) = bug.get("notes").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                println!("记录（{} 条）：", notes.len());
                for n in notes {
                    if let Some(s) = n.as_str() {
                        println!("  - {s}");
                    }
                }
            }
        }
        Ok(())
    })
}

fn bug_dispatch_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let bug_ids = collect_bug_dispatch_ids(ctx.args);
        if bug_ids.is_empty() {
            return Err("必须指定至少一个 Bug ID：humanagent bug dispatch <BUG_ID> [<BUG_ID2> ...] [--actor NAME]".to_string());
        }
        let actor = read_flag(ctx.args, "--actor").unwrap_or_else(|| "cli".into());
        let (url, body) = if bug_ids.len() == 1 {
            let mut fields = serde_json::Map::new();
            fields.insert("actor".into(), Value::String(actor));
            build_cli_resource_op_request(ctx.base_url, "bug", &bug_ids[0], "dispatch_ticket", fields)
        } else {
            let mut fields = serde_json::Map::new();
            fields.insert("bugIds".into(), Value::Array(bug_ids.iter().cloned().map(Value::String).collect()));
            fields.insert("actor".into(), Value::String(actor));
            build_cli_resource_op_request(ctx.base_url, "bug", "batch", "dispatch_batch", fields)
        };
        let val = cli_post_json(ctx.client, &url, &body, None, "派发 Bug").await?;
        if ctx.as_json {
            print_json(&val);
        } else {
            let count = val.get("dispatchedCount").and_then(Value::as_u64).unwrap_or(0);
            println!("已派发 {count} 条 Bug 给项目交互 Agent：");
            if let Some(arr) = val.get("dispatched").and_then(Value::as_array) {
                for d in arr {
                    println!(
                        "  - {} -> explicit={}, taskId={}, reused={}",
                        d.get("bugId").and_then(Value::as_str).unwrap_or("-"),
                        d.get("explicitAgent").and_then(Value::as_str).unwrap_or("-"),
                        d.get("taskId").and_then(Value::as_str).unwrap_or("-"),
                        d.get("reused").and_then(Value::as_bool).unwrap_or(false),
                    );
                }
            }
            if let Some(errs) = val.get("errors").and_then(Value::as_array).filter(|a| !a.is_empty()) {
                println!("失败（{} 条）：", errs.len());
                for e in errs {
                    println!(
                        "  - {}: {}",
                        e.get("bugId").and_then(Value::as_str).unwrap_or("-"),
                        e.get("error").and_then(Value::as_str).unwrap_or("-"),
                    );
                }
            }
            if let Some(first_id) = bug_ids.first() {
                println!("后续追踪与回收反馈：humanagent bug show {first_id} --json");
            }
        }
        Ok(())
    })
}

fn bug_create_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let project_id = resolve_optional_project_id(ctx.client, ctx.base_url, read_project_flag(ctx.args)).await;
        let title = read_flag(ctx.args, "--title").ok_or_else(|| "必须通过 --title 指定 Bug 标题。".to_string())?;
        let mut description = read_flag(ctx.args, "--description")
            .or_else(|| read_flag(ctx.args, "--desc"))
            .unwrap_or_default();
        let mut evidence = read_multi_flag(ctx.args, "--evidence");
        if let Some(file_arg) = read_flag(ctx.args, "--file").or_else(|| read_flag(ctx.args, "-f")) {
            let (abs_path, file_note) = build_bug_analysis_file_note(&file_arg)?;
            if !evidence.iter().any(|e| e == &abs_path) {
                evidence.push(abs_path);
            }
            if description.trim().is_empty() {
                description = file_note;
            } else {
                description = format!("{}\n\n{file_note}", description.trim());
            }
        }
        if let Some(feedback) = read_flag(ctx.args, "--feedback").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            let feedback_block = format!("[执行完成反馈要求]\n{feedback}");
            if description.trim().is_empty() {
                description = feedback_block;
            } else {
                description = format!("{}\n\n{feedback_block}", description.trim());
            }
        }
        let source = read_flag(ctx.args, "--source").unwrap_or_else(|| "cli".into());
        let body = json!({
            "op": "create",
            "projectId": project_id,
            "kind": read_flag(ctx.args, "--kind").unwrap_or_else(|| "bug".into()),
            "title": title,
            "description": description,
            "severity": read_flag(ctx.args, "--severity").unwrap_or_else(|| "p2".into()),
            "source": source,
            "tags": read_multi_flag(ctx.args, "--tag"),
            "evidence": evidence,
        });
        let val = cli_post_json(ctx.client, &format!("{}/api/op/bug/new", ctx.base_url), &body, None, "创建 Bug").await?;
        let should_dispatch = has_flag(ctx.args, "--dispatch") || has_flag(ctx.args, "--notify");
        if !should_dispatch {
            if ctx.as_json {
                print_json(&val);
            } else {
                println!(
                    "已创建：{} — {}",
                    val.pointer("/bug/bugId").and_then(Value::as_str).unwrap_or("-"),
                    val.pointer("/bug/title").and_then(Value::as_str).unwrap_or("")
                );
            }
            return Ok(());
        }

        let bug_id = val
            .pointer("/bug/bugId")
            .and_then(Value::as_str)
            .ok_or_else(|| "创建 Bug 响应缺少 bug.bugId，无法继续派发。".to_string())?
            .to_string();
        let created_project_id = val
            .pointer("/bug/projectId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or(project_id);
        let actor = read_flag(ctx.args, "--actor")
            .or_else(|| read_flag(ctx.args, "--source"))
            .unwrap_or_else(|| "cli".into());
        let wait_reply = has_flag(ctx.args, "--wait");
        let timeout_secs = read_flag(ctx.args, "--timeout")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(180)
            .clamp(5, 1800);

        let explicit_key_for_wait = if wait_reply {
            if let Some(pid) = created_project_id.as_deref() {
                fetch_projects(ctx.client, ctx.base_url)
                    .await
                    .ok()
                    .and_then(|projects| resolve_project_target(&projects, pid).ok())
                    .map(|p| p.explicit_agent_key)
            } else {
                None
            }
        } else {
            None
        };
        let before_count = if let Some(ref key) = explicit_key_for_wait {
            fetch_history(ctx.client, ctx.base_url, key)
                .await
                .ok()
                .and_then(|h| h.get("messages").and_then(Value::as_array).map(Vec::len))
                .unwrap_or(0)
        } else {
            0
        };

        let mut dispatch_fields = serde_json::Map::new();
        dispatch_fields.insert("actor".into(), Value::String(actor));
        let (dispatch_url, dispatch_body) =
            build_cli_resource_op_request(ctx.base_url, "bug", &bug_id, "dispatch_ticket", dispatch_fields);
        let dispatch_val = cli_post_json(ctx.client, &dispatch_url, &dispatch_body, None, "派发 Bug").await?;

        let mut final_bug: Option<Value> = None;
        let mut waited_reply: Option<String> = None;
        if wait_reply {
            let deadline = Instant::now() + Duration::from_secs(timeout_secs);
            while Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(1000)).await;
                if let Ok(Some(b)) = fetch_bug_by_id(ctx.client, ctx.base_url, &bug_id, created_project_id.as_deref()).await {
                    let st = b.get("status").and_then(Value::as_str).unwrap_or("");
                    if matches!(st, "resolved" | "closed") {
                        waited_reply = b
                            .get("resolution")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .filter(|s| !s.trim().is_empty());
                        final_bug = Some(b);
                        break;
                    }
                    final_bug = Some(b);
                }
                if let Some(ref key) = explicit_key_for_wait {
                    if let Ok(hist) = fetch_history(ctx.client, ctx.base_url, key).await {
                        if let Some(arr) = hist.get("messages").and_then(Value::as_array) {
                            if arr.len() > before_count {
                                if let Some(reply_msg) = arr[before_count..]
                                    .iter()
                                    .rev()
                                    .find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                                {
                                    waited_reply = reply_msg.get("content").and_then(Value::as_str).map(ToString::to_string);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }

        if ctx.as_json {
            print_json(&json!({
                "ok": dispatch_val.get("ok").and_then(Value::as_bool).unwrap_or(true),
                "bug": val.get("bug").cloned().unwrap_or(Value::Null),
                "dispatch": dispatch_val,
                "finalBug": final_bug,
                "reply": waited_reply,
            }));
        } else {
            let first = dispatch_val.get("dispatched").and_then(Value::as_array).and_then(|a| a.first());
            println!(
                "已创建并投递：{} — {}",
                bug_id,
                val.pointer("/bug/title").and_then(Value::as_str).unwrap_or("")
            );
            if let Some(d) = first {
                println!(
                    "已派发给交互 Agent：{}（taskId={}，reused={}）",
                    d.get("explicitAgent").and_then(Value::as_str).unwrap_or("-"),
                    d.get("taskId").and_then(Value::as_str).unwrap_or("-"),
                    d.get("reused").and_then(Value::as_bool).unwrap_or(false),
                );
            }
            if let Some(reply) = waited_reply.as_deref() {
                println!("\n反馈：\n{reply}");
            } else if wait_reply {
                println!("（等待 {timeout_secs}s 内暂未收到最终反馈，可用 `humanagent bug show {bug_id} --json` 继续追踪。）");
            }
            println!("查看状态与反馈：humanagent bug show {bug_id} --json");
            if let Some(pid) = created_project_id.as_deref() {
                println!("查看项目进度：humanagent status --project {pid}");
            }
        }
        Ok(())
    })
}

fn bug_update_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    bug_update_with_defaults(ctx, None, false)
}

fn bug_close_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    bug_update_with_defaults(ctx, Some("closed"), false)
}

fn bug_discard_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    bug_update_with_defaults(ctx, Some("closed"), true)
}

fn bug_resolve_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    bug_update_with_defaults(ctx, Some("resolved"), false)
}

fn build_bug_update_fields(
    args: &[String],
    default_status: Option<&'static str>,
    explicit_discard: bool,
) -> serde_json::Map<String, Value> {
    let mut fields = serde_json::Map::new();
    let note = read_flag(args, "--note");
    let resolution = read_flag(args, "--resolution").or_else(|| {
        if !explicit_discard && matches!(default_status, Some("closed" | "resolved")) {
            note.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        } else {
            None
        }
    });
    for (k, opt_v) in [
        ("status", read_flag(args, "--status").or_else(|| default_status.map(String::from))),
        ("note", note),
        ("resolution", resolution),
        ("evidence", read_flag(args, "--evidence")),
    ] {
        if let Some(v) = opt_v {
            fields.insert(k.into(), Value::String(v));
        }
    }
    if explicit_discard {
        fields.insert("discard".into(), Value::Bool(true));
    }
    fields
}

fn bug_update_with_defaults<'a>(ctx: CliExecCtx<'a>, default_status: Option<&'static str>, explicit_discard: bool) -> CliFuture<'a> {
    Box::pin(async move {
        let sub_label = ctx.args.get(1).map(String::as_str).unwrap_or("update");
        let bug_id = ctx
            .args
            .get(2)
            .filter(|s| !s.starts_with("--"))
            .cloned()
            .or_else(|| read_flag(ctx.args, "--id"))
            .ok_or_else(|| {
                format!("必须指定 Bug ID：humanagent-rs bug {sub_label} <BUG_ID> [--resolution TEXT] [--note TEXT]")
            })?;
        let fields = build_bug_update_fields(ctx.args, default_status, explicit_discard);
        let (url, body) = build_cli_resource_op_request(ctx.base_url, "bug", &bug_id, "update", fields);
        let val = cli_post_json(ctx.client, &url, &body, None, "更新 Bug").await?;
        if ctx.as_json {
            print_json(&val);
        } else {
            println!("已更新 {bug_id} -> status={}", val.pointer("/bug/status").and_then(Value::as_str).unwrap_or("-"));
        }
        Ok(())
    })
}

fn bug_reopen_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let bug_id = ctx
            .args
            .get(2)
            .filter(|s| !s.starts_with("--"))
            .cloned()
            .or_else(|| read_flag(ctx.args, "--id"))
            .ok_or_else(|| "必须指定 Bug ID：humanagent-rs bug reopen <BUG_ID> [--reason TEXT]".to_string())?;
        let mut fields = serde_json::Map::new();
        fields.insert(
            "reason".into(),
            Value::String(read_flag(ctx.args, "--reason").unwrap_or_else(|| "问题复现，重新打开".into())),
        );
        fields.insert("source".into(), Value::String("cli".into()));
        if let Some(ev) = read_flag(ctx.args, "--evidence") {
            fields.insert("evidence".into(), Value::String(ev));
        }
        let (url, body) = build_cli_resource_op_request(ctx.base_url, "bug", &bug_id, "reopen", fields);
        let val = cli_post_json(ctx.client, &url, &body, None, "重开 Bug").await?;
        if ctx.as_json {
            print_json(&val);
        } else {
            println!("已重开 {bug_id}");
        }
        Ok(())
    })
}

pub static CLI_BUG_OP_ROUTE_TABLE: &[CliBugOpRouteRow] = &[
    CliBugOpRouteRow { subcommand: "list", aliases: &["ls", "search"], target_endpoint: "GET /api/bugs", handler: bug_list_handler, },
    CliBugOpRouteRow { subcommand: "create", aliases: &["report", "new"], target_endpoint: "POST /api/op/bug/new", handler: bug_create_handler, },
    CliBugOpRouteRow { subcommand: "show", aliases: &["get", "inspect"], target_endpoint: "GET /api/bugs", handler: bug_show_handler, },
    CliBugOpRouteRow {
        subcommand: "dispatch",
        aliases: &["notify", "assign"],
        target_endpoint: "POST /api/op/bug/{id}",
        handler: bug_dispatch_handler,
    },
    CliBugOpRouteRow {
        subcommand: "update",
        aliases: &[],
        target_endpoint: "POST /api/op/bug/{id}",
        handler: bug_update_handler,
    },
    CliBugOpRouteRow {
        subcommand: "close",
        aliases: &[],
        target_endpoint: "POST /api/op/bug/{id}",
        handler: bug_close_handler,
    },
    CliBugOpRouteRow {
        subcommand: "discard",
        aliases: &[],
        target_endpoint: "POST /api/op/bug/{id}",
        handler: bug_discard_handler,
    },
    CliBugOpRouteRow {
        subcommand: "resolve",
        aliases: &[],
        target_endpoint: "POST /api/op/bug/{id}",
        handler: bug_resolve_handler,
    },
    CliBugOpRouteRow {
        subcommand: "reopen",
        aliases: &[],
        target_endpoint: "POST /api/op/bug/{id}",
        handler: bug_reopen_handler,
    },
];

pub fn lookup_cli_bug_route(sub: &str) -> Option<&'static CliBugOpRouteRow> {
    appsdk_table_engine::find_rule(CLI_BUG_OP_ROUTE_TABLE, |r| {
        r.subcommand == sub || r.aliases.contains(&sub)
    })
    .expect("CLI_BUG_OP_ROUTE_TABLE must be conflict-free")
}

fn cli_projects_handler(ctx: CliExecCtx<'_>) -> CliFuture<'_> {
    Box::pin(async move {
        let projects = fetch_projects(ctx.client, ctx.base_url).await?;
        if ctx.as_json {
            print_json(&json!({ "ok": true, "daemonUrl": ctx.base_url, "count": projects.len(), "projects": projects }));
        } else if projects.is_empty() {
            println!("暂无已注册项目（daemon: {}）。", ctx.base_url);
        } else {
            println!("已注册项目（共 {} 个，外部仅可与交互 Agent 通信）：", projects.len());
            for p in &projects {
                println!(
                    "- {} | 名称: {} | 工作区: {} | 显式入口: {} | 状态: {} (在途 {}) | 目录: {}",
                    p.project_id, p.name, p.workspace, p.explicit_agent_key, p.runtime_status, p.live_task_count, p.cwd
                );
            }
        }
        Ok(())
    })
}

fn cli_status_or_history_handler(ctx: CliExecCtx<'_>) -> CliFuture<'_> {
    Box::pin(async move {
        let target_raw = read_flag(ctx.args, "--project")
            .or_else(|| ctx.args.get(1).filter(|s| !s.starts_with('-')).cloned())
            .unwrap_or_default();
        let projects = fetch_projects(ctx.client, ctx.base_url).await?;
        let proj = resolve_project_target(&projects, &target_raw)?;
        let hist = fetch_history(ctx.client, ctx.base_url, &proj.explicit_agent_key).await?;
        let all_msgs = hist.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        if ctx.cmd == "history" {
            let limit = read_flag(ctx.args, "--limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(20)
                .clamp(1, 100);
            let msgs = &all_msgs[all_msgs.len().saturating_sub(limit)..];
            if ctx.as_json {
                print_json(&json!({ "ok": true, "project": proj, "count": msgs.len(), "messages": msgs }));
            } else {
                println!("项目 {} ({}) 最近 {} 条显式对话：", proj.name, proj.explicit_agent_key, msgs.len());
                for m in msgs {
                    println!(
                        "[{}] ({}) {}",
                        m.get("ts").and_then(Value::as_str).unwrap_or("-"),
                        m.get("role").and_then(Value::as_str).unwrap_or("-"),
                        m.get("content").and_then(Value::as_str).unwrap_or("")
                    );
                }
            }
            return Ok(());
        }
        let active_tasks: Vec<Value> = hist
            .get("tasks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|t| ha_operators::status_projection_op::is_cli_active_task_status(t.get("status").and_then(Value::as_str).unwrap_or("")))
            .map(|t| json!({ "taskId": t.get("taskId"), "title": t.get("title"), "status": t.get("status"), "stage": t.get("stage"), "updatedAt": t.get("updatedAt") }))
            .collect();
        let latest_msg = all_msgs.last().cloned();
        if ctx.as_json {
            print_json(&json!({ "ok": true, "project": proj, "activeTaskCount": active_tasks.len(), "activeTasks": active_tasks, "latestMessage": latest_msg }));
        } else {
            println!("项目: {} ({}) | 交互 Agent: {} | 状态: {} | 在途任务: {}", proj.name, proj.project_id, proj.explicit_agent_key, proj.runtime_status, active_tasks.len());
            for t in &active_tasks {
                println!(
                    "  - [{}] {} ({})",
                    t.get("status").and_then(Value::as_str).unwrap_or("-"),
                    t.get("title").and_then(Value::as_str).unwrap_or("-"),
                    t.get("taskId").and_then(Value::as_str).unwrap_or("-"),
                );
            }
            if let Some(m) = latest_msg {
                let preview: String = m.get("content").and_then(Value::as_str).unwrap_or("").chars().take(160).collect();
                println!("最近消息 [{} @ {}]: {preview}", m.get("role").and_then(Value::as_str).unwrap_or("-"), m.get("ts").and_then(Value::as_str).unwrap_or("-"));
            }
        }
        Ok(())
    })
}

fn cli_send_handler(ctx: CliExecCtx<'_>) -> CliFuture<'_> {
    Box::pin(async move {
        let stdin_piped = !std::io::stdin().is_terminal();
        let file_flag = read_flag(ctx.args, "--file").or_else(|| read_flag(ctx.args, "-f"));
        let (target_raw, mut message) = parse_send_args(ctx.args, stdin_piped);
        if let Some(ref file_path) = file_flag {
            message = build_file_attachment_message(file_path, &message)?;
        } else if message.trim().is_empty() && (has_flag(ctx.args, "--stdin") || stdin_piped) {
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf).map_err(|e| format!("读取 stdin 失败：{e}"))?;
            message = buf;
        }
        let message = message.trim().to_string();
        if message.is_empty() {
            return Err("用法：humanagent send [项目名|ceo] \"短消息\" 或 humanagent send [项目名|ceo] --file /abs/path/doc.md [-m \"摘要\"]。".into());
        }
        let projects = fetch_projects(ctx.client, ctx.base_url).await?;
        let proj = resolve_project_target(&projects, &target_raw)?;
        let wait_reply = has_flag(ctx.args, "--wait");
        let timeout_secs = read_flag(ctx.args, "--timeout").and_then(|s| s.parse::<u64>().ok()).unwrap_or(180).clamp(5, 1800);
        let before_count = if wait_reply {
            fetch_history(ctx.client, ctx.base_url, &proj.explicit_agent_key)
                .await
                .ok()
                .and_then(|h| h.get("messages").and_then(Value::as_array).map(Vec::len))
                .unwrap_or(0)
        } else {
            0
        };
        let mut body = json!({ "input": message, "agentKey": proj.explicit_agent_key });
        if let Some(pid) = read_flag(ctx.args, "--provider") {
            body["providerId"] = Value::String(pid);
        }
        let resp_val = cli_post_json(
            ctx.client,
            &format!("{}/api/chat", ctx.base_url),
            &body,
            Some(Duration::from_secs(timeout_secs.max(180))),
            "投递消息",
        )
        .await?;
        let mut waited_reply: Option<String> = resp_val
            .get("answer")
            .or_else(|| resp_val.get("reply"))
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .filter(|s| !s.trim().is_empty());
        if wait_reply && waited_reply.is_none() {
            let deadline = Instant::now() + Duration::from_secs(timeout_secs);
            while Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(1000)).await;
                if let Ok(hist) = fetch_history(ctx.client, ctx.base_url, &proj.explicit_agent_key).await {
                    if let Some(arr) = hist.get("messages").and_then(Value::as_array) {
                        if arr.len() > before_count {
                            if let Some(reply_msg) = arr[before_count..]
                                .iter()
                                .rev()
                                .find(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
                            {
                                waited_reply = reply_msg.get("content").and_then(Value::as_str).map(ToString::to_string);
                                break;
                            }
                        }
                    }
                }
            }
        }
        let result = json!({ "ok": true, "project": proj, "response": resp_val, "reply": waited_reply });
        if ctx.as_json {
            print_json(&result);
        } else {
            println!("已投递给 {}（{}），Agent 已自动拉起/唤醒推理。", proj.name, proj.explicit_agent_key);
            if let Some(reply) = result.get("reply").and_then(Value::as_str) {
                println!("\n回复：\n{reply}");
            } else if wait_reply {
                println!("（等待 {timeout_secs}s 内暂未收到最终回复，任务仍在后台推进，可用 `humanagent-rs status --project {}` 或 `humanagent-rs history --project {}` 继续查看。）", proj.project_id, proj.project_id);
            }
        }
        Ok(())
    })
}

fn cli_bug_dispatch_handler(ctx: CliExecCtx<'_>) -> CliFuture<'_> {
    Box::pin(async move {
        let sub = if ctx.cmd == "bugs" {
            "list"
        } else {
            ctx.args.get(1).map(String::as_str).unwrap_or("list")
        };
        let Some(route) = lookup_cli_bug_route(sub) else {
            let supported = CLI_BUG_OP_ROUTE_TABLE
                .iter()
                .map(|r| r.subcommand)
                .collect::<Vec<_>>()
                .join(" | ");
            return Err(format!("未知 bug 子命令：{sub}（支持：{supported}）"));
        };
        (route.handler)(ctx).await
    })
}

pub struct CliWorkspaceOpRouteRow {
    pub subcommand: &'static str,
    pub aliases: &'static [&'static str],
    pub target_endpoint: &'static str,
    pub handler: for<'a> fn(CliExecCtx<'a>) -> CliFuture<'a>,
}

fn primary_workspace_project(ws: &Value) -> (Option<String>, Option<String>) {
    let first = ws
        .get("projects")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first());
    let project_id = first
        .and_then(|p| p.get("id"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let explicit_key = project_id
        .as_deref()
        .map(ha_types::default_explicit_agent_for_project);
    (project_id, explicit_key)
}

fn workspace_matches_target(ws: &Value, raw_target: &str) -> bool {
    let needle = raw_target.trim();
    if needle.is_empty() {
        return false;
    }
    let id = ws.get("id").and_then(Value::as_str).unwrap_or("");
    let name = ws.get("name").and_then(Value::as_str).unwrap_or("");
    let cwd = ws.get("cwd").and_then(Value::as_str).unwrap_or("");
    if id == needle || name.eq_ignore_ascii_case(needle) {
        return true;
    }
    if needle.starts_with('/') && !cwd.trim().is_empty() && normalize_cli_cwd(cwd) == normalize_cli_cwd(needle) {
        return true;
    }
    if let Some(projects) = ws.get("projects").and_then(Value::as_array) {
        if projects.iter().any(|p| {
            let pid = p.get("id").and_then(Value::as_str).unwrap_or("");
            let pname = p.get("name").and_then(Value::as_str).unwrap_or("");
            pid == needle || pname.eq_ignore_ascii_case(needle)
        }) {
            return true;
        }
    }
    false
}

fn resolve_workspace_node(workspaces: &[Value], raw_target: &str) -> Result<Value, String> {
    let needle = raw_target.trim();
    if needle.is_empty() {
        return Err("必须指定 Workspace（id、名称或绝对路径 cwd）。".to_string());
    }
    if let Some(found) = workspaces.iter().find(|ws| workspace_matches_target(ws, needle)) {
        return Ok(found.clone());
    }
    let lower = needle.to_ascii_lowercase();
    let partial: Vec<&Value> = workspaces
        .iter()
        .filter(|ws| {
            let id = ws.get("id").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            let name = ws.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            let cwd = ws.get("cwd").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            id.contains(&lower) || name.contains(&lower) || cwd.contains(&lower)
        })
        .collect();
    if partial.len() == 1 {
        return Ok(partial[0].clone());
    }
    let available: Vec<String> = workspaces
        .iter()
        .map(|ws| {
            format!(
                "{} ({} -> {})",
                ws.get("id").and_then(Value::as_str).unwrap_or("-"),
                ws.get("name").and_then(Value::as_str).unwrap_or("-"),
                ws.get("cwd").and_then(Value::as_str).unwrap_or("-"),
            )
        })
        .collect();
    Err(format!(
        "未找到匹配的 Workspace「{needle}」。当前可用 Workspace：\n- {}",
        available.join("\n- ")
    ))
}

fn workspace_list_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let val = cli_get_json(ctx.client, &format!("{}/api/workspaces", ctx.base_url), None, "查询 Workspace").await?;
        let cwd_filter = read_flag(ctx.args, "--cwd").map(|s| normalize_cli_cwd(&s));
        let query_filter = read_flag(ctx.args, "--q")
            .or_else(|| read_flag(ctx.args, "--query"))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let workspaces: Vec<Value> = val
            .get("workspaces")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|ws| {
                if let Some(ref cf) = cwd_filter {
                    let ws_cwd = normalize_cli_cwd(ws.get("cwd").and_then(Value::as_str).unwrap_or(""));
                    if ws_cwd != *cf && !ws_cwd.starts_with(&format!("{cf}/")) {
                        return false;
                    }
                }
                if let Some(ref qf) = query_filter {
                    let hay = format!(
                        "{} {} {} {}",
                        ws.get("id").and_then(Value::as_str).unwrap_or(""),
                        ws.get("name").and_then(Value::as_str).unwrap_or(""),
                        ws.get("cwd").and_then(Value::as_str).unwrap_or(""),
                        ws.get("projects")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .map(|p| {
                                        format!(
                                            "{} {}",
                                            p.get("id").and_then(Value::as_str).unwrap_or(""),
                                            p.get("name").and_then(Value::as_str).unwrap_or("")
                                        )
                                    })
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            })
                            .unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(qf) {
                        return false;
                    }
                }
                true
            })
            .collect();
        if ctx.as_json {
            print_json(&json!({
                "ok": true,
                "daemonUrl": ctx.base_url,
                "count": workspaces.len(),
                "workspaces": workspaces,
            }));
        } else if workspaces.is_empty() {
            println!("暂无匹配的 Workspace（daemon: {}）。可用 `humanagent workspace create --cwd /abs/path --name <name>` 创建。", ctx.base_url);
        } else {
            println!("已注册 Workspace（共 {} 个）：", workspaces.len());
            for ws in &workspaces {
                let machine_suffix = ws
                    .get("machineId")
                    .and_then(Value::as_str)
                    .map(|m| format!(" | 机器: {m}"))
                    .unwrap_or_default();
                println!(
                    "- {} | 名称: {} | 目录: {}{}",
                    ws.get("id").and_then(Value::as_str).unwrap_or("-"),
                    ws.get("name").and_then(Value::as_str).unwrap_or("-"),
                    ws.get("cwd").and_then(Value::as_str).unwrap_or("-"),
                    machine_suffix,
                );
                if let Some(projects) = ws.get("projects").and_then(Value::as_array) {
                    for p in projects {
                        let pid = p.get("id").and_then(Value::as_str).unwrap_or("-");
                        let explicit_key = ha_types::default_explicit_agent_for_project(pid);
                        let live = p.get("liveTaskCount").and_then(Value::as_u64).unwrap_or(0);
                        println!(
                            "    · 项目: {} ({}) | 交互入口: {} | 在途: {}",
                            p.get("name").and_then(Value::as_str).unwrap_or("-"),
                            pid,
                            explicit_key,
                            live,
                        );
                    }
                }
            }
        }
        Ok(())
    })
}

fn workspace_show_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let target_raw = ctx
            .args
            .get(2)
            .filter(|s| !s.starts_with('-'))
            .cloned()
            .or_else(|| read_flag(ctx.args, "--id"))
            .or_else(|| read_flag(ctx.args, "--cwd"))
            .or_else(|| read_flag(ctx.args, "--name"))
            .ok_or_else(|| "用法：humanagent workspace show <ID|NAME|CWD> [--json]".to_string())?;
        let val = cli_get_json(ctx.client, &format!("{}/api/workspaces", ctx.base_url), None, "查询 Workspace").await?;
        let workspaces = val.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
        let ws = resolve_workspace_node(&workspaces, &target_raw)?;
        let (primary_project_id, explicit_key) = primary_workspace_project(&ws);
        if ctx.as_json {
            print_json(&json!({
                "ok": true,
                "workspace": ws,
                "primaryProjectId": primary_project_id,
                "explicitAgentKey": explicit_key,
            }));
        } else {
            println!(
                "Workspace: {} ({})\n目录: {}",
                ws.get("name").and_then(Value::as_str).unwrap_or("-"),
                ws.get("id").and_then(Value::as_str).unwrap_or("-"),
                ws.get("cwd").and_then(Value::as_str).unwrap_or("-"),
            );
            if let Some(projects) = ws.get("projects").and_then(Value::as_array) {
                println!("下属项目（{} 个）：", projects.len());
                for p in projects {
                    let pid = p.get("id").and_then(Value::as_str).unwrap_or("-");
                    println!(
                        "  - {} ({}) | 交互入口: {}",
                        p.get("name").and_then(Value::as_str).unwrap_or("-"),
                        pid,
                        ha_types::default_explicit_agent_for_project(pid),
                    );
                }
            }
            if let Some(pid) = primary_project_id.as_deref() {
                println!("投递示例：humanagent bug create --project {pid} --title \"...\" --dispatch");
            }
        }
        Ok(())
    })
}

fn workspace_create_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let raw_cwd = read_flag(ctx.args, "--cwd")
            .or_else(|| ctx.args.get(2).filter(|s| !s.starts_with('-')).cloned())
            .ok_or_else(|| "必须通过 --cwd 或位置参数指定工作区绝对路径：humanagent workspace create --cwd /abs/path/to/repo [--name NAME] [--mkdir]".to_string())?;
        let norm_cwd = normalize_cli_cwd(&raw_cwd);
        if !norm_cwd.starts_with('/') {
            return Err(format!("工作区路径必须是绝对路径：{norm_cwd}"));
        }
        let create_if_missing = has_flag(ctx.args, "--mkdir") || has_flag(ctx.args, "--create-if-missing");
        if !create_if_missing && !std::path::Path::new(&norm_cwd).is_dir() {
            return Err(format!("工作区目录不存在或不是目录：{norm_cwd}（如需自动创建目录请加 --mkdir）"));
        }
        let default_name = std::path::Path::new(&norm_cwd)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("workspace")
            .to_string();
        let ws_name = read_flag(ctx.args, "--name")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name);
        let project_name = read_flag(ctx.args, "--project-name")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ws_name.clone());
        let body = json!({
            "op": "create",
            "cwd": norm_cwd,
            "name": ws_name,
            "projectName": project_name,
            "createIfMissing": create_if_missing,
        });
        let val = cli_post_json(
            ctx.client,
            &format!("{}/api/op/workspace/new", ctx.base_url),
            &body,
            None,
            "创建 Workspace",
        )
        .await?;
        let ws = val.get("workspace").cloned().unwrap_or(Value::Null);
        let (project_id, explicit_key) = primary_workspace_project(&ws);
        if ctx.as_json {
            print_json(&json!({
                "ok": true,
                "workspace": ws,
                "projectId": project_id,
                "explicitAgentKey": explicit_key,
            }));
        } else {
            println!(
                "已就绪 Workspace：{} ({})\n目录: {}",
                ws.get("name").and_then(Value::as_str).unwrap_or("-"),
                ws.get("id").and_then(Value::as_str).unwrap_or("-"),
                ws.get("cwd").and_then(Value::as_str).unwrap_or("-"),
            );
            if let (Some(pid), Some(ekey)) = (project_id.as_deref(), explicit_key.as_deref()) {
                println!("主项目: {pid} | 交互入口: {ekey}");
                println!("投递 Bug：humanagent bug create --project {pid} --title \"...\" --feedback \"...\" --dispatch --json");
                println!("发短指令：humanagent send {pid} \"...\"");
            }
        }
        Ok(())
    })
}

fn workspace_create_project_handler<'a>(ctx: CliExecCtx<'a>) -> CliFuture<'a> {
    Box::pin(async move {
        let ws_target = ctx
            .args
            .get(2)
            .filter(|s| !s.starts_with('-'))
            .cloned()
            .or_else(|| read_flag(ctx.args, "--workspace"))
            .or_else(|| read_flag(ctx.args, "--id"))
            .or_else(|| read_flag(ctx.args, "--cwd"))
            .ok_or_else(|| "用法：humanagent workspace create-project <WS_ID|NAME|CWD> --name <PROJECT_NAME> [--json]".to_string())?;
        let val = cli_get_json(ctx.client, &format!("{}/api/workspaces", ctx.base_url), None, "查询 Workspace").await?;
        let workspaces = val.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
        let ws = resolve_workspace_node(&workspaces, &ws_target)?;
        let ws_id = ws
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "Workspace 响应缺少 id".to_string())?
            .to_string();
        let project_name = read_flag(ctx.args, "--name").unwrap_or_default();
        let mut fields = serde_json::Map::new();
        fields.insert("name".into(), Value::String(project_name));
        let (url, body) = build_cli_resource_op_request(ctx.base_url, "workspace", &ws_id, "create_project", fields);
        let proj = cli_post_json(ctx.client, &url, &body, None, "创建项目").await?;
        let project_id = proj.get("id").and_then(Value::as_str).map(ToString::to_string);
        let explicit_key = project_id
            .as_deref()
            .map(ha_types::default_explicit_agent_for_project);
        if ctx.as_json {
            print_json(&json!({
                "ok": true,
                "workspaceId": ws_id,
                "project": proj,
                "projectId": project_id,
                "explicitAgentKey": explicit_key,
            }));
        } else {
            println!(
                "已在 Workspace {} 创建项目：{} ({}) | 交互入口: {}",
                ws_id,
                proj.get("name").and_then(Value::as_str).unwrap_or("-"),
                project_id.as_deref().unwrap_or("-"),
                explicit_key.as_deref().unwrap_or("-"),
            );
        }
        Ok(())
    })
}

pub static CLI_WORKSPACE_OP_ROUTE_TABLE: &[CliWorkspaceOpRouteRow] = &[
    CliWorkspaceOpRouteRow { subcommand: "list", aliases: &["ls"], target_endpoint: "GET /api/workspaces", handler: workspace_list_handler, },
    CliWorkspaceOpRouteRow { subcommand: "show", aliases: &["get", "inspect"], target_endpoint: "GET /api/workspaces", handler: workspace_show_handler, },
    CliWorkspaceOpRouteRow { subcommand: "create", aliases: &["new", "ensure"], target_endpoint: "POST /api/op/workspace/new", handler: workspace_create_handler, },
    CliWorkspaceOpRouteRow {
        subcommand: "create-project",
        aliases: &["add-project"],
        target_endpoint: "POST /api/op/workspace/{id}",
        handler: workspace_create_project_handler,
    },
];

pub fn lookup_cli_workspace_route(sub: &str) -> Option<&'static CliWorkspaceOpRouteRow> {
    appsdk_table_engine::find_rule(CLI_WORKSPACE_OP_ROUTE_TABLE, |r| {
        r.subcommand == sub || r.aliases.contains(&sub)
    })
    .expect("CLI_WORKSPACE_OP_ROUTE_TABLE must be conflict-free")
}

fn cli_workspace_dispatch_handler(ctx: CliExecCtx<'_>) -> CliFuture<'_> {
    Box::pin(async move {
        let sub = if ctx.cmd == "workspaces" {
            "list"
        } else {
            ctx.args.get(1).map(String::as_str).unwrap_or("list")
        };
        let Some(route) = lookup_cli_workspace_route(sub) else {
            let supported = CLI_WORKSPACE_OP_ROUTE_TABLE
                .iter()
                .map(|r| r.subcommand)
                .collect::<Vec<_>>()
                .join(" | ");
            return Err(format!("未知 workspace 子命令：{sub}（支持：{supported}）"));
        };
        (route.handler)(ctx).await
    })
}

pub static CLI_CLIENT_COMMAND_TABLE: &[CliCommandRouteRow] = &[
    CliCommandRouteRow { command: "projects", aliases: &[], target_endpoint: "GET /api/workspaces", handler: cli_projects_handler, },
    CliCommandRouteRow { command: "workspace", aliases: &["workspaces"], target_endpoint: "CLI_WORKSPACE_OP_ROUTE_TABLE", handler: cli_workspace_dispatch_handler, },
    CliCommandRouteRow { command: "status", aliases: &[], target_endpoint: "GET /api/chat/history", handler: cli_status_or_history_handler, },
    CliCommandRouteRow { command: "history", aliases: &[], target_endpoint: "GET /api/chat/history", handler: cli_status_or_history_handler, },
    CliCommandRouteRow { command: "send", aliases: &[], target_endpoint: "POST /api/chat", handler: cli_send_handler, },
    CliCommandRouteRow { command: "bug", aliases: &["bugs"], target_endpoint: "CLI_BUG_OP_ROUTE_TABLE", handler: cli_bug_dispatch_handler, },
];

pub fn lookup_cli_command_route(cmd: &str) -> Option<&'static CliCommandRouteRow> {
    appsdk_table_engine::find_rule(CLI_CLIENT_COMMAND_TABLE, |r| {
        r.command == cmd || r.aliases.contains(&cmd)
    })
    .expect("CLI_CLIENT_COMMAND_TABLE must be conflict-free")
}

pub async fn run_cli_subcommand(cmd: &str, args: &[String]) -> Result<(), String> {
    let Some(route) = lookup_cli_command_route(cmd) else {
        return Err(format!("未知 CLI 子命令：{cmd}"));
    };
    let base_url = resolve_base_url(args);
    let as_json = has_flag(args, "--json");
    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(180));
    if is_loopback_base_url(&base_url) {
        builder = builder.no_proxy();
    }
    let client = builder.build().map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;
    let ctx = CliExecCtx {
        client: &client,
        base_url: &base_url,
        cmd,
        args,
        as_json,
    };
    (route.handler)(ctx).await
}

#[cfg(test)]
mod tests {
    use super::build_bug_update_fields;
    use serde_json::Value;

    fn args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn bug_close_note_populates_resolution_when_missing() {
        let fields = build_bug_update_fields(
            &args(&["bug", "close", "BUG-1", "--note", "  fixed in PR #255  "]),
            Some("closed"),
            false,
        );
        assert_eq!(fields.get("status").and_then(Value::as_str), Some("closed"));
        assert_eq!(
            fields.get("resolution").and_then(Value::as_str),
            Some("fixed in PR #255")
        );
        assert_eq!(
            fields.get("note").and_then(Value::as_str),
            Some("  fixed in PR #255  ")
        );
    }

    #[test]
    fn explicit_resolution_wins_and_discard_skips_synthesis() {
        let explicit = build_bug_update_fields(
            &args(&[
                "bug",
                "close",
                "BUG-1",
                "--note",
                "note text",
                "--resolution",
                "explicit resolution",
            ]),
            Some("closed"),
            false,
        );
        assert_eq!(
            explicit.get("resolution").and_then(Value::as_str),
            Some("explicit resolution")
        );

        let discard = build_bug_update_fields(
            &args(&["bug", "discard", "BUG-1", "--note", "duplicate"]),
            Some("closed"),
            true,
        );
        assert_eq!(discard.get("discard").and_then(Value::as_bool), Some(true));
        assert!(discard.get("resolution").is_none());
    }
}

