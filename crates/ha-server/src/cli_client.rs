use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{IsTerminal, Read};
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

fn read_flag(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn read_project_flag(args: &[String]) -> Option<String> {
    read_flag(args, "--project").or_else(|| read_flag(args, "-p"))
}

/// Extract positional arguments after the subcommand, skipping known flags and their values.
fn collect_positional_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = if args.first().map(|s| s.as_str()) == Some("send") {
        1
    } else {
        0
    };
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(
            a,
            "--url"
                | "--port"
                | "--project"
                | "-p"
                | "--message"
                | "-m"
                | "--file"
                | "-f"
                | "--timeout"
                | "--provider"
                | "--limit"
        ) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        out.push(args[i].clone());
        i += 1;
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
            let p = pos.first().cloned().unwrap_or_else(|| "ceo".to_string());
            (p, m)
        }
        (None, None) => {
            if (use_stdin || has_file) && pos.len() <= 1 {
                let p = pos.first().cloned().unwrap_or_else(|| "ceo".to_string());
                (p, String::new())
            } else if pos.len() >= 2 {
                (pos[0].clone(), pos[1..].join(" "))
            } else if pos.len() == 1 {
                ("ceo".to_string(), pos[0].clone())
            } else {
                ("ceo".to_string(), String::new())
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
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err("必须通过 --project 指定目标项目（projectId、项目名或显式 Agent Key）。".into());
    }
    if trimmed.contains(':') {
        // 外部通道只允许显式 Agent：形状判定必须走 fail-closed 唯一真源，
        // 绝不复用历史兼容 fail-open 的 from_agent_key（BUG-0025 / BUG-0074）。
        let Ok(canonical) = ha_types::parse_canonical_agent_key(trimmed) else {
            return Err(format!("外部 CLI 边界拒绝：目标 Agent Key 形状不合法（{trimmed}）。"));
        };
        if !matches!(
            canonical.role,
            ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
        ) {
            return Err(format!(
                "外部 CLI 边界拒绝：外部通道只能与项目的显式 Agent（:explicit 或 {}）沟通，禁止直接访问非显式 Agent（{trimmed}）。",
                ha_types::DEFAULT_CEO_AGENT_KEY
            ));
        }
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

/// Resolves `--project <id|name|explicitKey>` strictly to a registered project's Explicit/CEO agent.
pub fn resolve_project_target(
    projects: &[ExternalProjectInfo],
    raw_target: &str,
) -> Result<ExternalProjectInfo, String> {
    ensure_explicit_only_target(raw_target)?;
    let needle = raw_target.trim();
    let lower = needle.to_ascii_lowercase();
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

async fn fetch_projects(client: &reqwest::Client, base_url: &str) -> Result<Vec<ExternalProjectInfo>, String> {
    let url = format!("{base_url}/api/workspaces");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("无法连接本地 HumanAgent daemon（{url}）：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GET {url} 返回 HTTP {}", resp.status()));
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 {url} 响应失败：{e}"))?;
    Ok(extract_external_projects(&val))
}

async fn fetch_history(
    client: &reqwest::Client,
    base_url: &str,
    explicit_agent_key: &str,
) -> Result<Value, String> {
    let url = format!(
        "{base_url}/api/chat/history?agentKey={}",
        urlencoding_minimal(explicit_agent_key)
    );
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("读取会话历史失败（{url}）：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GET {url} 返回 HTTP {}", resp.status()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("解析会话历史失败：{e}"))
}

fn urlencoding_minimal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub async fn run_cli_subcommand(cmd: &str, args: &[String]) -> Result<(), String> {
    let base_url = resolve_base_url(args);
    let as_json = has_flag(args, "--json");
    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(180));
    if is_loopback_base_url(&base_url) {
        builder = builder.no_proxy();
    }
    let client = builder
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;

    match cmd {
        "projects" => {
            let projects = fetch_projects(&client, &base_url).await?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "daemonUrl": base_url,
                        "count": projects.len(),
                        "projects": projects,
                    }))
                    .unwrap_or_default()
                );
            } else if projects.is_empty() {
                println!("暂无已注册项目（daemon: {base_url}）。");
            } else {
                println!("已注册项目（共 {} 个，外部仅可与显式 Agent 通信）：", projects.len());
                for p in &projects {
                    println!(
                        "- {} | 名称: {} | 工作区: {} | 显式入口: {} | 状态: {} (在途 {}) | 目录: {}",
                        p.project_id,
                        p.name,
                        p.workspace,
                        p.explicit_agent_key,
                        p.runtime_status,
                        p.live_task_count,
                        p.cwd
                    );
                }
            }
            Ok(())
        }
        "status" => {
            let target_raw = read_flag(args, "--project")
                .or_else(|| args.get(1).filter(|s| !s.starts_with('-')).cloned())
                .unwrap_or_default();
            let projects = fetch_projects(&client, &base_url).await?;
            let proj = resolve_project_target(&projects, &target_raw)?;
            let hist = fetch_history(&client, &base_url, &proj.explicit_agent_key).await?;
            let tasks = hist
                .get("tasks")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let active_tasks: Vec<Value> = tasks
                .iter()
                .filter(|t| {
                    let st = t.get("status").and_then(|s| s.as_str()).unwrap_or("");
                    matches!(st, "running" | "queued" | "waiting" | "blocked" | "ready_for_review")
                })
                .map(|t| {
                    json!({
                        "taskId": t.get("taskId"),
                        "title": t.get("title"),
                        "status": t.get("status"),
                        "stage": t.get("stage"),
                        "updatedAt": t.get("updatedAt"),
                    })
                })
                .collect();
            let latest_msg = hist
                .get("messages")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.last())
                .cloned();
            let out = json!({
                "ok": true,
                "project": proj,
                "activeTaskCount": active_tasks.len(),
                "activeTasks": active_tasks,
                "latestMessage": latest_msg,
            });
            if as_json {
                println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            } else {
                println!(
                    "项目: {} ({}) | 显式 Agent: {} | 状态: {} | 在途任务: {}",
                    proj.name,
                    proj.project_id,
                    proj.explicit_agent_key,
                    proj.runtime_status,
                    active_tasks.len()
                );
                for t in &active_tasks {
                    println!(
                        "  - [{}] {} ({})",
                        t.get("status").and_then(|v| v.as_str()).unwrap_or("-"),
                        t.get("title").and_then(|v| v.as_str()).unwrap_or("-"),
                        t.get("taskId").and_then(|v| v.as_str()).unwrap_or("-"),
                    );
                }
                if let Some(m) = latest_msg {
                    let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("-");
                    let ts = m.get("ts").and_then(|v| v.as_str()).unwrap_or("-");
                    let content = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
                    let preview: String = content.chars().take(160).collect();
                    println!("最近消息 [{role} @ {ts}]: {preview}");
                }
            }
            Ok(())
        }
        "history" => {
            let target_raw = read_flag(args, "--project")
                .or_else(|| args.get(1).filter(|s| !s.starts_with('-')).cloned())
                .unwrap_or_default();
            let limit = read_flag(args, "--limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(20)
                .clamp(1, 100);
            let projects = fetch_projects(&client, &base_url).await?;
            let proj = resolve_project_target(&projects, &target_raw)?;
            let hist = fetch_history(&client, &base_url, &proj.explicit_agent_key).await?;
            let all_msgs = hist
                .get("messages")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let start = all_msgs.len().saturating_sub(limit);
            let msgs = &all_msgs[start..];
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "project": proj,
                        "count": msgs.len(),
                        "messages": msgs,
                    }))
                    .unwrap_or_default()
                );
            } else {
                println!(
                    "项目 {} ({}) 最近 {} 条显式对话：",
                    proj.name,
                    proj.explicit_agent_key,
                    msgs.len()
                );
                for m in msgs {
                    let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("-");
                    let ts = m.get("ts").and_then(|v| v.as_str()).unwrap_or("-");
                    let content = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
                    println!("[{ts}] ({role}) {content}");
                }
            }
            Ok(())
        }
        "send" => {
            let stdin_piped = !std::io::stdin().is_terminal();
            let file_flag = read_flag(args, "--file").or_else(|| read_flag(args, "-f"));
            let (target_raw, mut message) = parse_send_args(args, stdin_piped);
            if let Some(ref file_path) = file_flag {
                message = build_file_attachment_message(file_path, &message)?;
            } else if message.trim().is_empty() && (has_flag(args, "--stdin") || stdin_piped) {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("读取 stdin 失败：{e}"))?;
                message = buf;
            }
            let message = message.trim().to_string();
            if message.is_empty() {
                return Err(
                    "用法：humanagent send [项目名|ceo] \"短消息\" 或 humanagent send [项目名|ceo] --file /abs/path/doc.md [-m \"摘要\"]。"
                        .into(),
                );
            }
            let projects = fetch_projects(&client, &base_url).await?;
            let proj = resolve_project_target(&projects, &target_raw)?;
            let wait_reply = has_flag(args, "--wait");
            let timeout_secs = read_flag(args, "--timeout")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(180)
                .clamp(5, 1800);
            let provider_id = read_flag(args, "--provider");

            let before_count = if wait_reply {
                fetch_history(&client, &base_url, &proj.explicit_agent_key)
                    .await
                    .ok()
                    .and_then(|h| h.get("messages").and_then(|m| m.as_array()).map(|a| a.len()))
                    .unwrap_or(0)
            } else {
                0
            };

            let mut body = json!({
                "input": message,
                "agentKey": proj.explicit_agent_key,
            });
            if let Some(pid) = provider_id {
                body["providerId"] = Value::String(pid);
            }

            let url = format!("{base_url}/api/chat");
            let resp = client
                .post(&url)
                .timeout(Duration::from_secs(timeout_secs.max(180)))
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("投递消息失败（{url}）：{}", format_reqwest_error(&e)))?;
            let status = resp.status();
            let resp_val: Value = resp
                .json()
                .await
                .unwrap_or_else(|_| json!({ "ok": status.is_success() }));
            if !status.is_success() {
                return Err(format!(
                    "投递被拒绝（HTTP {}）：{}",
                    status,
                    resp_val
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&resp_val.to_string())
                ));
            }

            let mut waited_reply: Option<String> = resp_val
                .get("answer")
                .or_else(|| resp_val.get("reply"))
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
                .filter(|s| !s.trim().is_empty());

            if wait_reply && waited_reply.is_none() {
                let deadline = Instant::now() + Duration::from_secs(timeout_secs);
                while Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(1000)).await;
                    if let Ok(hist) = fetch_history(&client, &base_url, &proj.explicit_agent_key).await {
                        if let Some(arr) = hist.get("messages").and_then(|m| m.as_array()) {
                            if arr.len() > before_count {
                                if let Some(reply_msg) = arr[before_count..].iter().rev().find(|m| {
                                    m.get("role").and_then(|r| r.as_str()) == Some("assistant")
                                }) {
                                    waited_reply = reply_msg
                                        .get("content")
                                        .and_then(|c| c.as_str())
                                        .map(ToString::to_string);
                                    break;
                                }
                            }
                        }
                    }
                }
            }

            let result = json!({
                "ok": true,
                "project": proj,
                "response": resp_val,
                "reply": waited_reply,
            });
            if as_json {
                println!("{}", serde_json::to_string_pretty(&result).unwrap_or_default());
            } else {
                println!(
                    "已投递给 {}（{}），Agent 已自动拉起/唤醒推理。",
                    proj.name, proj.explicit_agent_key
                );
                if let Some(reply) = result.get("reply").and_then(|v| v.as_str()) {
                    println!("\n回复：\n{reply}");
                } else if wait_reply {
                    println!("（等待 {timeout_secs}s 内暂未收到最终回复，任务仍在后台推进，可用 `humanagent-rs status --project {}` 或 `humanagent-rs history --project {}` 继续查看。）", proj.project_id, proj.project_id);
                }
            }
            Ok(())
        }
        "bug" | "bugs" => {
            let sub = if cmd == "bugs" {
                "list"
            } else {
                args.get(1).map(String::as_str).unwrap_or("list")
            };
            let resolve_optional_project = |raw: Option<String>| async {
                let Some(target) = raw.filter(|s| !s.trim().is_empty()) else {
                    return Ok::<Option<String>, String>(None);
                };
                if let Ok(projects) = fetch_projects(&client, &base_url).await {
                    if let Ok(found) = resolve_project_target(&projects, &target) {
                        return Ok(Some(found.project_id));
                    }
                }
                Ok(Some(target.trim().to_string()))
            };
            match sub {
                "list" | "ls" | "search" => {
                    let project_id = resolve_optional_project(read_flag(args, "--project")).await?;
                    let query = read_flag(args, "--q").or_else(|| read_flag(args, "--query"));
                    let kind = read_flag(args, "--kind");
                    let include_closed = has_flag(args, "--include-closed") || has_flag(args, "--all");
                    let mut qs: Vec<(String, String)> = Vec::new();
                    if let Some(pid) = project_id {
                        qs.push(("projectId".into(), pid));
                    }
                    if let Some(q) = query {
                        qs.push(("q".into(), q));
                    }
                    if let Some(k) = kind {
                        qs.push(("kind".into(), k));
                    }
                    qs.push((
                        "includeClosed".into(),
                        if include_closed { "true" } else { "false" }.into(),
                    ));
                    let url = format!("{base_url}/api/bugs");
                    let resp = client
                        .get(&url)
                        .query(&qs)
                        .send()
                        .await
                        .map_err(|e| format!("查询 Bug 失败（{url}）：{e}"))?;
                    let status = resp.status();
                    let val: Value = resp
                        .json()
                        .await
                        .map_err(|e| format!("解析 Bug 响应失败：{e}"))?;
                    if !status.is_success() {
                        return Err(format!("查询 Bug 被拒绝（HTTP {status}）：{val}"));
                    }
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
                    } else {
                        let bugs = val.get("bugs").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        println!("共 {} 条记录：", bugs.len());
                        for b in &bugs {
                            let id = b.get("bugId").and_then(|v| v.as_str()).unwrap_or("-");
                            let st = b.get("status").and_then(|v| v.as_str()).unwrap_or("-");
                            let sev = b.get("severity").and_then(|v| v.as_str()).unwrap_or("-");
                            let pid = b.get("projectId").and_then(|v| v.as_str()).unwrap_or("-");
                            let title = b.get("title").and_then(|v| v.as_str()).unwrap_or("");
                            println!("  - {id} [{st} | {sev} | {pid}] {title}");
                        }
                    }
                    Ok(())
                }
                "create" | "report" | "new" => {
                    let project_id = resolve_optional_project(read_flag(args, "--project")).await?;
                    let title = read_flag(args, "--title")
                        .ok_or_else(|| "必须通过 --title 指定 Bug 标题。".to_string())?;
                    let description = read_flag(args, "--description")
                        .or_else(|| read_flag(args, "--desc"))
                        .unwrap_or_default();
                    let kind = read_flag(args, "--kind").unwrap_or_else(|| "bug".to_string());
                    let severity = read_flag(args, "--severity").unwrap_or_else(|| "p2".to_string());
                    let source = read_flag(args, "--source").unwrap_or_else(|| "cli".to_string());
                    let tags: Vec<String> = args
                        .windows(2)
                        .filter(|w| w[0] == "--tag")
                        .map(|w| w[1].clone())
                        .collect();
                    let evidence: Vec<String> = args
                        .windows(2)
                        .filter(|w| w[0] == "--evidence")
                        .map(|w| w[1].clone())
                        .collect();
                    let body = json!({
                        "projectId": project_id,
                        "kind": kind,
                        "title": title,
                        "description": description,
                        "severity": severity,
                        "source": source,
                        "tags": tags,
                        "evidence": evidence,
                    });
                    let url = format!("{base_url}/api/bugs");
                    let resp = client
                        .post(&url)
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| format!("创建 Bug 失败（{url}）：{e}"))?;
                    let status = resp.status();
                    let val: Value = resp
                        .json()
                        .await
                        .map_err(|e| format!("解析创建 Bug 响应失败：{e}"))?;
                    if !status.is_success() {
                        return Err(format!(
                            "创建 Bug 失败（HTTP {status}）：{}",
                            val.get("error").and_then(|v| v.as_str()).unwrap_or(&val.to_string())
                        ));
                    }
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
                    } else {
                        let id = val.pointer("/bug/bugId").and_then(|v| v.as_str()).unwrap_or("-");
                        let t = val.pointer("/bug/title").and_then(|v| v.as_str()).unwrap_or("");
                        println!("已创建：{id} — {t}");
                    }
                    Ok(())
                }
                "update" | "close" | "resolve" => {
                    let bug_id = args
                        .get(2)
                        .filter(|s| !s.starts_with("--"))
                        .cloned()
                        .or_else(|| read_flag(args, "--id"))
                        .ok_or_else(|| format!("必须指定 Bug ID：humanagent-rs bug {sub} <BUG_ID> [--note TEXT]"))?;
                    let default_status = match sub {
                        "close" => Some("closed".to_string()),
                        "resolve" => Some("resolved".to_string()),
                        _ => None,
                    };
                    let status_val = read_flag(args, "--status").or(default_status);
                    let note = read_flag(args, "--note");
                    let resolution = read_flag(args, "--resolution");
                    let evidence = read_flag(args, "--evidence");
                    let mut body = json!({});
                    if let Some(s) = status_val {
                        body["status"] = Value::String(s);
                    }
                    if let Some(n) = note {
                        body["note"] = Value::String(n);
                    }
                    if let Some(r) = resolution {
                        body["resolution"] = Value::String(r);
                    }
                    if let Some(ev) = evidence {
                        body["evidence"] = Value::String(ev);
                    }
                    let url = format!("{base_url}/api/bugs/{bug_id}/update");
                    let resp = client
                        .post(&url)
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| format!("更新 Bug 失败（{url}）：{e}"))?;
                    let status = resp.status();
                    let val: Value = resp
                        .json()
                        .await
                        .map_err(|e| format!("解析更新 Bug 响应失败：{e}"))?;
                    if !status.is_success() {
                        return Err(format!(
                            "更新 Bug 失败（HTTP {status}）：{}",
                            val.get("error").and_then(|v| v.as_str()).unwrap_or(&val.to_string())
                        ));
                    }
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
                    } else {
                        let st = val.pointer("/bug/status").and_then(|v| v.as_str()).unwrap_or("-");
                        println!("已更新 {bug_id} -> status={st}");
                    }
                    Ok(())
                }
                "reopen" => {
                    let bug_id = args
                        .get(2)
                        .filter(|s| !s.starts_with("--"))
                        .cloned()
                        .or_else(|| read_flag(args, "--id"))
                        .ok_or_else(|| "必须指定 Bug ID：humanagent-rs bug reopen <BUG_ID> [--reason TEXT]".to_string())?;
                    let reason = read_flag(args, "--reason").unwrap_or_else(|| "问题复现，重新打开".to_string());
                    let evidence = read_flag(args, "--evidence");
                    let mut body = json!({ "reason": reason, "source": "cli" });
                    if let Some(ev) = evidence {
                        body["evidence"] = Value::String(ev);
                    }
                    let url = format!("{base_url}/api/bugs/{bug_id}/reopen");
                    let resp = client
                        .post(&url)
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| format!("重开 Bug 失败（{url}）：{e}"))?;
                    let status = resp.status();
                    let val: Value = resp
                        .json()
                        .await
                        .map_err(|e| format!("解析重开 Bug 响应失败：{e}"))?;
                    if !status.is_success() {
                        return Err(format!(
                            "重开 Bug 失败（HTTP {status}）：{}",
                            val.get("error").and_then(|v| v.as_str()).unwrap_or(&val.to_string())
                        ));
                    }
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
                    } else {
                        println!("已重开 {bug_id}");
                    }
                    Ok(())
                }
                other => Err(format!(
                    "未知 bug 子命令：{other}（支持：list | create | update | close | resolve | reopen）"
                )),
            }
        }
        _ => Err(format!("未知 CLI 子命令：{cmd}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_implicit_and_memory_targets_and_resolves_explicit() {
        assert!(ensure_explicit_only_target("proj-demo:implicit").is_err());
        assert!(ensure_explicit_only_target("proj-demo:memory").is_err());
        assert!(ensure_explicit_only_target("gp-mvp:implicit").is_err());
        assert!(ensure_explicit_only_target("proj-demo:explicit").is_ok());
        assert!(ensure_explicit_only_target("gp-mvp:ceo").is_ok());

        let sample = json!({
            "globalProjects": [{
                "id": "gp-mvp",
                "name": "全局 MVP 总控",
                "cwd": "/Users/test/.humanagent",
                "liveTaskCount": 0,
                "agents": [
                    { "key": "gp-mvp:ceo", "role": "ceo", "runtimeStatus": "idle" },
                    { "key": "gp-mvp:implicit", "role": "implicit", "runtimeStatus": "busy" }
                ]
            }],
            "workspaces": [{
                "name": "routecodex",
                "projects": [{
                    "id": "proj-rc",
                    "name": "RouteCodex",
                    "cwd": "/code/routecodex",
                    "liveTaskCount": 1,
                    "agents": [
                        { "key": "proj-rc:explicit", "role": "explicit", "runtimeStatus": "busy" },
                        { "key": "proj-rc:implicit", "role": "implicit", "runtimeStatus": "busy" }
                    ]
                }]
            }]
        });
        let projects = extract_external_projects(&sample);
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0].explicit_agent_key, "gp-mvp:ceo");
        assert_eq!(projects[1].explicit_agent_key, "proj-rc:explicit");

        let found = resolve_project_target(&projects, "RouteCodex").unwrap();
        assert_eq!(found.explicit_agent_key, "proj-rc:explicit");
        assert!(resolve_project_target(&projects, "proj-rc:implicit").is_err());

        // "ceo" and "global" resolve cleanly to global CEO
        let ceo = resolve_project_target(&projects, "ceo").unwrap();
        assert_eq!(ceo.explicit_agent_key, "gp-mvp:ceo");

        // One-liner positional send forms (including leading "send" subcommand passed by main.rs)
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_send_args(&v(&["send", "routecodex", "检查主线"]), false),
            ("routecodex".into(), "检查主线".into())
        );
        assert_eq!(
            parse_send_args(&v(&["send", "汇报全局状态"]), false),
            ("ceo".into(), "汇报全局状态".into())
        );
        assert_eq!(
            parse_send_args(&v(&["-p", "routecodex", "hello"]), false),
            ("routecodex".into(), "hello".into())
        );
        assert_eq!(
            parse_send_args(&v(&["routecodex"]), true),
            ("routecodex".into(), "".into())
        );
        assert_eq!(
            parse_send_args(&v(&["--project", "routecodex", "-m", "hi", "--wait"]), false),
            ("routecodex".into(), "hi".into())
        );
        assert_eq!(
            parse_send_args(&v(&["send", "routecodex", "--file", "/tmp/doc.md"]), false),
            ("routecodex".into(), "".into())
        );
        assert_eq!(
            parse_send_args(&v(&["send", "routecodex", "-f", "/tmp/doc.md", "-m", "请执行"]), false),
            ("routecodex".into(), "请执行".into())
        );
        assert!(is_loopback_base_url("http://127.0.0.1:10086"));
        assert!(is_loopback_base_url("http://localhost:10086"));
        assert!(!is_loopback_base_url("https://relay.example.com"));
    }

    #[test]
    fn explicit_only_target_fails_closed_on_malformed_or_internal_keys() {
        // 形状不合法必须 fail-closed（BUG-0074）：不得沿用 fail-open 的后缀匹配。
        for bad in ["a:b:c", "proj:", ":", "::"] {
            assert!(
                ensure_explicit_only_target(bad).is_err(),
                "malformed target `{bad}` must be rejected"
            );
        }
        // 非显式角色的合法形状也必须拒绝。
        for internal in ["proj-demo:implicit", "proj-demo:memory", "p1:worker"] {
            assert!(
                ensure_explicit_only_target(internal).is_err(),
                "internal role target `{internal}` must be rejected"
            );
        }
        // 显式角色与裸别名（交给项目查找）保持放行。
        for ok in ["proj-demo:explicit", "gp-mvp:ceo", "routecodex"] {
            assert!(
                ensure_explicit_only_target(ok).is_ok(),
                "explicit/bare target `{ok}` must be allowed"
            );
        }
    }
}
