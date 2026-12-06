use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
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
        let role = ha_types::ConsoleAgentRole::from_agent_key(trimmed);
        if !matches!(
            role,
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
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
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
            let target_raw = read_flag(args, "--project").unwrap_or_default();
            let mut message = read_flag(args, "--message")
                .or_else(|| read_flag(args, "-m"))
                .unwrap_or_default();
            if message.trim().is_empty() && has_flag(args, "--stdin") {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("读取 stdin 失败：{e}"))?;
                message = buf;
            }
            let message = message.trim().to_string();
            if message.is_empty() {
                return Err("必须通过 --message <文本>（或 -m / --stdin）提供发送内容。".into());
            }
            let projects = fetch_projects(&client, &base_url).await?;
            let proj = resolve_project_target(&projects, &target_raw)?;
            let wait_reply = has_flag(args, "--wait");
            let timeout_secs = read_flag(args, "--timeout")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(120)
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
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("投递消息失败（{url}）：{e}"))?;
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
    }
}
