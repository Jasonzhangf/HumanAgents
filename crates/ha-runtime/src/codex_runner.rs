use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::subagent_codex_op::{
    build_codex_exec_args, parse_codex_jsonl_line, CodexProviderSpec, CodexStreamEvent,
};
use ha_types::{SubagentRole, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

fn resolve_codex_binary() -> String {
    if let Ok(ov) = std::env::var("HA_CODEX_BIN") {
        let trimmed = ov.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    for candidate in [
        "/Users/fanzhang/.local/bin/codex",
        "/opt/homebrew/bin/codex",
        "/usr/local/bin/codex",
    ] {
        if Path::new(candidate).exists() {
            return candidate.to_string();
        }
    }
    "codex".to_string()
}

impl KernelRuntime {
    /// Executes a HumanAgent task/subagent using the Codex subscription CLI backend
    /// (`codex exec --json`), streaming progress into Organ Journal, honoring `abort_rx`,
    /// committing a Checkpoint on completion, and escalating provider failures to parent.
    pub(crate) async fn run_codex_subagent_task(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        ws_root: &Path,
        spec: &CodexProviderSpec,
        abort_rx: &mut watch::Receiver<bool>,
    ) {
        let provider_label = snap.provider_id.as_deref().unwrap_or("codex");
        let readonly = matches!(
            snap.subagent_role,
            Some(SubagentRole::Planner | SubagentRole::Reviewer)
        );
        let args = build_codex_exec_args(spec, ws_root, readonly);
        let bin = resolve_codex_binary();

        let prompt = format!(
            "Task Title: {}\nTask ID: {}\nRole: {}\nWorkspace: {}\n\nDirective:\n{}\n\nReturn a concise, factual summary of completed work, evidence, and any blockers.",
            snap.title,
            task_id,
            snap.subagent_role
                .map(|r| format!("{r:?}"))
                .unwrap_or_else(|| "Worker".into()),
            ws_root.display(),
            snap.directive
        );

        let spawn_res = Command::new(&bin)
            .args(&args)
            .current_dir(ws_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();

        let mut child = match spawn_res {
            Ok(c) => c,
            Err(err) => {
                self.record_codex_provider_failure(
                    task_id,
                    snap,
                    holder,
                    provider_label,
                    &format!("无法启动 Codex CLI（{bin}）：{err}"),
                );
                return;
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(prompt.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stderr_handle = tokio::spawn(async move {
            let mut collected = String::new();
            if let Some(err_stream) = stderr {
                let mut reader = BufReader::new(err_stream).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if collected.len() < 4000 {
                        collected.push_str(&line);
                        collected.push('\n');
                    }
                }
            }
            collected
        });

        let mut final_summary = String::new();
        let mut last_error: Option<String> = None;
        let mut codex_thread_id: Option<String> = None;
        let mut total_input_tokens: u64 = 0;
        let mut total_output_tokens: u64 = 0;
        let mut aborted = false;

        if let Some(out_stream) = stdout {
            let mut lines = BufReader::new(out_stream).lines();
            loop {
                tokio::select! {
                    changed = abort_rx.changed() => {
                        if changed.is_ok() && *abort_rx.borrow() {
                            aborted = true;
                            let _ = child.kill().await;
                            break;
                        }
                    }
                    next = lines.next_line() => {
                        match next {
                            Ok(Some(line)) => {
                                if let Some(ev) = parse_codex_jsonl_line(&line) {
                                    match ev {
                                        CodexStreamEvent::ThreadStarted { thread_id } => {
                                            codex_thread_id = Some(thread_id.clone());
                                            let mut m = BTreeMap::new();
                                            m.insert("providerId".into(), Value::String(provider_label.into()));
                                            m.insert("codexThreadId".into(), Value::String(thread_id));
                                            let _ = self.store.append(&self.store.journal_path(task_id), "codex.thread_started", m);
                                        }
                                        CodexStreamEvent::TurnStarted => {
                                            let mut m = BTreeMap::new();
                                            m.insert("providerId".into(), Value::String(provider_label.into()));
                                            let _ = self.store.append(&self.store.journal_path(task_id), "turn.started", m);
                                        }
                                        CodexStreamEvent::ToolActivity { kind, summary } => {
                                            let mut m = BTreeMap::new();
                                            m.insert("tool".into(), Value::String(kind));
                                            m.insert("summary".into(), Value::String(summary.clone()));
                                            let _ = self.store.append(&self.store.journal_path(task_id), "tool.call", m);
                                            self.broadcast_update("task.progress", json!({ "taskId": task_id, "summary": summary }));
                                        }
                                        CodexStreamEvent::AssistantMessage { text } => {
                                            final_summary = text;
                                        }
                                        CodexStreamEvent::TurnCompleted { input_tokens, output_tokens, cached_input_tokens } => {
                                            total_input_tokens = total_input_tokens.saturating_add(input_tokens);
                                            total_output_tokens = total_output_tokens.saturating_add(output_tokens);
                                            let mut m = BTreeMap::new();
                                            m.insert("inputTokens".into(), Value::from(input_tokens));
                                            m.insert("outputTokens".into(), Value::from(output_tokens));
                                            m.insert("cachedInputTokens".into(), Value::from(cached_input_tokens));
                                            let _ = self.store.append(&self.store.journal_path(task_id), "codex.turn_completed", m);
                                        }
                                        CodexStreamEvent::Error { message, .. } => {
                                            last_error = Some(message);
                                        }
                                    }
                                }
                            }
                            Ok(None) => break,
                            Err(_) => break,
                        }
                    }
                }
            }
        }

        let exit_status = child.wait().await;
        let stderr_text = stderr_handle.await.unwrap_or_default();

        if aborted {
            let mut m = BTreeMap::new();
            m.insert("reason".into(), Value::String("aborted_by_steer_or_stop".into()));
            m.insert("providerId".into(), Value::String(provider_label.into()));
            let _ = self.store.append(&self.store.journal_path(task_id), "task.stopped", m);
            if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
                self.state.write().unwrap_or_else(|e| e.into_inner()).tasks.insert(task_id.to_string(), r);
            }
            self.broadcast_update("task.stopped", json!({ "taskId": task_id }));
            return;
        }

        let exit_ok = exit_status.as_ref().map(|s| s.success()).unwrap_or(false);
        if !exit_ok || last_error.is_some() {
            let err_msg = last_error.unwrap_or_else(|| {
                let code = exit_status
                    .ok()
                    .and_then(|s| s.code())
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "signal".into());
                let tail = stderr_text.trim();
                if tail.is_empty() {
                    format!("Codex CLI 退出码 {code}")
                } else {
                    format!("Codex CLI 退出码 {code}：{tail}")
                }
            });
            self.record_codex_provider_failure(task_id, snap, holder, provider_label, &err_msg);
            return;
        }

        let summary = if final_summary.trim().is_empty() {
            format!("Codex 订阅后端（{provider_label}）已完成任务「{}」。", snap.title)
        } else {
            final_summary.trim().to_string()
        };

        let has_agent_parent = snap.parent_task_id.is_some()
            || snap
                .creator_id
                .as_deref()
                .map(|c| !c.trim().is_empty() && c != "user" && c != holder)
                .unwrap_or(false);

        let _ = commit_checkpoint(
            &self.store,
            task_id,
            CommitCheckpointInput {
                outcome: if has_agent_parent {
                    "ready_for_review".into()
                } else {
                    "succeeded".into()
                },
                summary: summary.clone(),
                turn_count: snap.turn_count.saturating_add(1),
                compressed: None,
                recovery_state: Some(json!({
                    "providerId": provider_label,
                    "codexThreadId": codex_thread_id,
                    "usage": {
                        "inputTokens": total_input_tokens,
                        "outputTokens": total_output_tokens,
                    }
                })),
            },
        );

        let mut end_data = BTreeMap::new();
        end_data.insert("summary".into(), Value::String(summary.clone()));
        end_data.insert("providerId".into(), Value::String(provider_label.into()));
        if let Some(tid) = codex_thread_id {
            end_data.insert("codexThreadId".into(), Value::String(tid));
        }
        if has_agent_parent {
            end_data.insert("stage".into(), Value::String("ready_for_review".into()));
            let _ = self.store.append(&self.store.journal_path(task_id), "task.updated", end_data);
        } else {
            end_data.insert("outcome".into(), Value::String("succeeded".into()));
            let _ = self.store.append(&self.store.journal_path(task_id), "task.completed", end_data);
        }
        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap_or_else(|e| e.into_inner()).tasks.insert(task_id.to_string(), r);
        }
        self.broadcast_update(
            "task.completed",
            json!({ "taskId": task_id, "providerId": provider_label, "summary": summary }),
        );
    }

    fn record_codex_provider_failure(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider_label: &str,
        err_summary: &str,
    ) {
        let mut pm = BTreeMap::new();
        pm.insert("providerId".into(), Value::String(provider_label.into()));
        pm.insert("message".into(), Value::String(err_summary.into()));
        let _ = self.store.append(&self.store.journal_path(task_id), "task.provider_error", pm);

        let _ = commit_checkpoint(
            &self.store,
            task_id,
            CommitCheckpointInput {
                outcome: "failed".into(),
                summary: err_summary.to_string(),
                turn_count: snap.turn_count.saturating_add(1),
                compressed: None,
                recovery_state: Some(json!({
                    "providerId": provider_label,
                    "error": err_summary,
                })),
            },
        );

        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.state.write().unwrap_or_else(|e| e.into_inner()).tasks.insert(task_id.to_string(), r);
        }

        let parent_target = snap
            .creator_id
            .clone()
            .filter(|c| !c.trim().is_empty() && c != "user" && c != holder)
            .unwrap_or_else(|| holder.to_string());
        let notice = format!(
            "[Provider 失败自动上报 · 子任务 {task_id}]\n{err_summary}\n\nCodex 订阅后端（{provider_label}）执行失败。请检查 Codex 登录态/配额是否可用；若不可用，请关闭该失败子任务并改派其他可用 provider（task.create 指定 providerId）继续推进。"
        );
        let _ = self.send_agent_comm("provider-monitor", &parent_target, "Provider 失败自动上报", &notice);
        self.append_chat("system", &notice, Some(&parent_target), Some(task_id), &[]);
        self.broadcast_update(
            "task.provider_error",
            json!({ "taskId": task_id, "providerId": provider_label, "error": err_summary }),
        );
    }
}
