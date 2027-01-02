//! Filesystem, image, text-search, and managed-command tool execution primitives
//! extracted from `tools.rs`.

use crate::tools::{
    build_enriched_path, check_command_safety, check_path_safety, encode_base64,
    first_non_empty_str, resolve_ws_path, ToolDispatchResult, ToolExecContext,
};
use crate::util::{atomic_write_bytes, guess_mime, now_rfc3339};
use mini_config::ManagedExecJob;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::process::Command;
use tokio::time::{timeout, Duration};

/// Enforce hard-blocked credential paths unconditionally, and enforce `scope_path_allowed`
/// against `[workspace_root, ...allowed_paths]` whenever the agent has explicit non-empty
/// `agentAllowedPaths` configured in `runtime-settings.json`.
fn check_path_access(target: &Path, ctx: &ToolExecContext) -> Result<(), &'static str> {
    check_path_safety(target)?;
    let settings_path = ctx.data_root.join("runtime-settings.json");
    let Ok(raw) = fs::read_to_string(&settings_path) else {
        return Ok(());
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Ok(());
    };
    let allowed: Vec<String> = val
        .get("agentAllowedPaths")
        .and_then(Value::as_object)
        .and_then(|m| m.get(&ctx.agent_key))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if allowed.is_empty() {
        return Ok(());
    }
    let mut prefixes = Vec::with_capacity(1 + allowed.len());
    prefixes.push(ctx.workspace_root.to_string_lossy().to_string());
    prefixes.extend(allowed);
    let prefix_refs: Vec<&str> = prefixes.iter().map(String::as_str).collect();
    let target_str = target.to_string_lossy();
    if mini_operators::scope_path_allowed(&target_str, &prefix_refs) {
        Ok(())
    } else {
        Err("AGENT_ALLOWED_PATHS_DENIED")
    }
}

pub(crate) fn exec_read_file(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let Some(rel) = args.get("path").and_then(Value::as_str) else {
        return ToolDispatchResult::err(json!({ "error": "missing `path`" }));
    };
    let target = resolve_ws_path(&ctx.workspace_root, rel);
    if let Err(code) = check_path_access(&target, ctx) {
        return ToolDispatchResult::err(json!({ "error": code, "path": target.display().to_string() }));
    }
    match fs::read_to_string(&target) {
        Ok(content) => {
            let start = args.get("startLine").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let end = args.get("endLine").and_then(Value::as_u64).map(|n| n as usize);
            let sliced = if start > 1 || end.is_some() {
                content
                    .lines()
                    .enumerate()
                    .filter(|(i, _)| {
                        let ln = i + 1;
                        ln >= start && end.is_none_or(|e| ln <= e)
                    })
                    .map(|(_, l)| l)
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                content
            };
            ToolDispatchResult::ok(json!({ "path": target.display().to_string(), "content": sliced }))
        }
        Err(e) => ToolDispatchResult::err(json!({ "error": e.to_string() })),
    }
}

pub(crate) fn exec_read_image(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let Some(rel) = args.get("path").and_then(Value::as_str) else {
        return ToolDispatchResult::err(json!({ "error": "missing `path`" }));
    };
    let target = resolve_ws_path(&ctx.workspace_root, rel);
    if let Err(code) = check_path_access(&target, ctx) {
        return ToolDispatchResult::err(json!({ "error": code }));
    }
    match fs::read(&target) {
        Ok(bytes) => {
            if bytes.len() > 10 * 1024 * 1024 {
                return ToolDispatchResult::err(json!({ "error": "IMAGE_TOO_LARGE", "bytes": bytes.len() }));
            }
            ToolDispatchResult::ok(json!({
                "path": target.display().to_string(),
                "bytes": bytes.len(),
                "mimeType": guess_mime(&target),
                "dataBase64": encode_base64(&bytes),
            }))
        }
        Err(e) => ToolDispatchResult::err(json!({ "error": e.to_string() })),
    }
}

pub(crate) fn exec_write_file(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let (Some(rel), Some(content)) = (
        args.get("path").and_then(Value::as_str),
        args.get("content").and_then(Value::as_str),
    ) else {
        return ToolDispatchResult::err(json!({ "error": "missing `path` or `content`" }));
    };
    let target = resolve_ws_path(&ctx.workspace_root, rel);
    if let Err(code) = check_path_access(&target, ctx) {
        return ToolDispatchResult::err(json!({ "error": code }));
    }
    match atomic_write_bytes(&target, content.as_bytes()) {
        Ok(()) => ToolDispatchResult::ok(json!({ "path": target.display().to_string(), "bytes": content.len() })),
        Err(e) => ToolDispatchResult::err(json!({ "error": e })),
    }
}

pub(crate) fn exec_edit_file(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let (Some(rel), Some(old_str), Some(new_str)) = (
        first_non_empty_str(args, &["path"]),
        first_non_empty_str(args, &["target", "old"]),
        first_non_empty_str(args, &["replacement", "new"]).or_else(|| {
            args.get("replacement")
                .or_else(|| args.get("new"))
                .and_then(Value::as_str)
        }),
    ) else {
        return ToolDispatchResult::err(json!({ "error": "missing `path`, `target`, or `replacement`" }));
    };
    let target = resolve_ws_path(&ctx.workspace_root, rel);
    if let Err(code) = check_path_access(&target, ctx) {
        return ToolDispatchResult::err(json!({ "error": code }));
    }
    let raw = match fs::read_to_string(&target) {
        Ok(s) => s,
        Err(e) => return ToolDispatchResult::err(json!({ "error": e.to_string() })),
    };
    if !raw.contains(old_str) {
        return ToolDispatchResult::err(json!({ "error": "EDIT_TARGET_NOT_FOUND" }));
    }
    let updated = raw.replacen(old_str, new_str, 1);
    match atomic_write_bytes(&target, updated.as_bytes()) {
        Ok(()) => ToolDispatchResult::ok(json!({ "path": target.display().to_string(), "edited": true })),
        Err(e) => ToolDispatchResult::err(json!({ "error": e })),
    }
}

pub(crate) fn exec_fs_op(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let target = resolve_ws_path(&ctx.workspace_root, rel);
    if let Err(code) = check_path_access(&target, ctx) {
        return ToolDispatchResult::err(json!({ "error": code }));
    }
    let op = args.get("op").and_then(Value::as_str).unwrap_or("list");
    let fs_op = appsdk_table_engine::find_rule(crate::g15_tables::FS_OP_TABLE, |r| r.op == op)
        .ok()
        .flatten()
        .map(|r| r.kind);
    match fs_op {
        Some(crate::g15_tables::FsOpKind::List) => match fs::read_dir(&target) {
            Ok(rd) => {
                let mut entries: Vec<Value> = rd
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name().to_str()?.to_string();
                        let is_dir = e.path().is_dir();
                        Some(json!({ "name": name, "isDir": is_dir }))
                    })
                    .collect();
                entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                ToolDispatchResult::ok(json!({ "path": target.display().to_string(), "entries": entries }))
            }
            Err(e) => ToolDispatchResult::err(json!({ "error": e.to_string() })),
        },
        Some(crate::g15_tables::FsOpKind::Stat) => match fs::metadata(&target) {
            Ok(m) => ToolDispatchResult::ok(json!({ "isDir": m.is_dir(), "bytes": m.len() })),
            Err(e) => ToolDispatchResult::err(json!({ "error": e.to_string() })),
        },
        Some(crate::g15_tables::FsOpKind::Mkdir) => match fs::create_dir_all(&target) {
            Ok(()) => ToolDispatchResult::ok(json!({ "path": target.display().to_string(), "created": true })),
            Err(e) => ToolDispatchResult::err(json!({ "error": e.to_string() })),
        },
        Some(crate::g15_tables::FsOpKind::Search) => {
            let needle = args.get("query").and_then(Value::as_str).unwrap_or("");
            if needle.is_empty() {
                return ToolDispatchResult::err(json!({ "error": "missing `query`" }));
            }
            let hits = simple_text_search(&target, needle, 50);
            ToolDispatchResult::ok(json!({ "query": needle, "matches": hits }))
        }
        None => ToolDispatchResult::err(json!({ "error": format!("unsupported fs.op `{op}`") })),
    }
}

pub(crate) fn simple_text_search(root: &Path, needle: &str, max_hits: usize) -> Vec<Value> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if hits.len() >= max_hits {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if hits.len() >= max_hits {
                break;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let is_ignored = appsdk_table_engine::find_rule(
                crate::g15_tables::SEARCH_IGNORED_DIRS,
                |d| *d == name.as_str(),
            )
            .ok()
            .flatten()
            .is_some();
            if is_ignored {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            for (idx, line) in text.lines().enumerate() {
                if line.contains(needle) {
                    hits.push(json!({
                        "path": path.display().to_string(),
                        "line": idx + 1,
                        "text": line.chars().take(200).collect::<String>(),
                    }));
                    if hits.len() >= max_hits {
                        break;
                    }
                }
            }
        }
    }
    hits
}

pub(crate) async fn exec_managed_command(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let Some(cmd_str) = args.get("command").and_then(Value::as_str) else {
        return ToolDispatchResult::err(json!({ "error": "missing `command`" }));
    };
    if let Err(code) = check_command_safety(cmd_str) {
        return ToolDispatchResult::err(json!({ "error": code, "blocked": true }));
    }
    let timeout_ms = args
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(60_000)
        .clamp(1_000, 300_000);
    let cwd = args
        .get("cwd")
        .and_then(Value::as_str)
        .map(|s| resolve_ws_path(&ctx.workspace_root, s))
        .unwrap_or_else(|| ctx.workspace_root.clone());
    let job_id = format!("exec-{}", uuid::Uuid::new_v4().simple());
    let started_at = now_rfc3339();
    let mut job = ManagedExecJob {
        job_id: job_id.clone(),
        task_id: ctx.task_id.clone(),
        command: cmd_str.to_string(),
        cwd: Some(cwd.display().to_string()),
        status: "running".to_string(),
        pid: None,
        exit_code: None,
        started_at,
        finished_at: None,
        extra: BTreeMap::new(),
    };
    persist_job(&ctx.data_root, &ctx.exec_jobs, &job);

    let enriched_path = build_enriched_path(
        std::env::var("HOME").ok().as_deref(),
        std::env::var("PATH").ok().as_deref(),
    );
    let child = match Command::new("sh")
        .arg("-c")
        .arg(cmd_str)
        .current_dir(&cwd)
        .env("PATH", enriched_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            mini_operators::apply_exec_job_status(&mut job.status, mini_operators::ExecJobOutcome::Failed);
            job.finished_at = Some(now_rfc3339());
            persist_job(&ctx.data_root, &ctx.exec_jobs, &job);
            return ToolDispatchResult::err(json!({ "jobId": job_id, "error": e.to_string() }));
        }
    };
    job.pid = child.id();
    persist_job(&ctx.data_root, &ctx.exec_jobs, &job);

    match timeout(Duration::from_millis(timeout_ms), child.wait_with_output()).await {
        Ok(Ok(out)) => {
            mini_operators::apply_exec_job_status(
                &mut job.status,
                if out.status.success() {
                    mini_operators::ExecJobOutcome::Completed
                } else {
                    mini_operators::ExecJobOutcome::Failed
                },
            );
            job.exit_code = out.status.code();
            job.finished_at = Some(now_rfc3339());
            persist_job(&ctx.data_root, &ctx.exec_jobs, &job);
            let payload = json!({
                "jobId": job_id,
                "exitCode": out.status.code(),
                "stdout": String::from_utf8_lossy(&out.stdout),
                "stderr": String::from_utf8_lossy(&out.stderr),
            });
            if out.status.success() {
                ToolDispatchResult::ok(payload)
            } else {
                ToolDispatchResult::err(payload)
            }
        }
        Ok(Err(e)) => {
            mini_operators::apply_exec_job_status(&mut job.status, mini_operators::ExecJobOutcome::Failed);
            job.finished_at = Some(now_rfc3339());
            persist_job(&ctx.data_root, &ctx.exec_jobs, &job);
            ToolDispatchResult::err(json!({ "jobId": job_id, "error": e.to_string() }))
        }
        Err(_) => {
            mini_operators::apply_exec_job_status(&mut job.status, mini_operators::ExecJobOutcome::TimedOut);
            job.finished_at = Some(now_rfc3339());
            persist_job(&ctx.data_root, &ctx.exec_jobs, &job);
            ToolDispatchResult::err(json!({ "jobId": job_id, "error": "EXEC_TIMEOUT", "timeoutMs": timeout_ms }))
        }
    }
}

fn persist_job(data_root: &Path, map: &Arc<Mutex<BTreeMap<String, ManagedExecJob>>>, job: &ManagedExecJob) {
    let snapshot: Vec<ManagedExecJob> = match map.lock() {
        Ok(mut g) => {
            g.insert(job.job_id.clone(), job.clone());
            g.values().cloned().collect()
        }
        Err(_) => return,
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
        if let Err(err) = atomic_write_bytes(&data_root.join("managed-exec-jobs.json"), &bytes) {
            crate::util::log_warn("persist managed-exec-jobs.json", err);
        }
    }
}

pub(crate) const BUILTIN_PLUGIN_REDIRECTS: &[(&str, &str)] = &[
    ("swarm", "swarm.spawn, swarm.send, or swarm.op"),
    ("task", "task.op"),
    ("checkpoint", "checkpoint.op"),
    ("ledger", "ledger.op"),
    ("board", "board.op"),
    ("ticket", "ticket.op"),
];

