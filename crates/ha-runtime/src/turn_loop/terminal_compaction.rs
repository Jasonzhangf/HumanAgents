// @evolution:slow-bedrock
//! Single-writer semantic compaction executor, async turn-stop job spawner,
//! and Fail-Closed pre-reopen compaction barrier (BUG-proj-787818a8-0241).

use crate::{KernelRuntime, PendingAtomicCheckpointSave};
use ha_operators::checkpoint_op::{
    enrich_semantically_compacted_checkpoint_with_tunables, evaluate_compaction_lifecycle_policy,
    prepare_checkpoint, resolve_previous_checkpoint_id_before,
    slice_agent_save_retained_tail_with_tunables, CompactionFoldBoundaryPolicy,
    CompactionLifecycleTrigger, CompactionTailRetention,
};
use ha_operators::context_op::build_atomic_checkpoint_save_instruction;
use ha_operators::wasm_chips::budget::RotationReason;
use ha_operators::retry_op::RetryError;
use ha_operators::subjects::s5_turn_context_plan::{
    build_fold_commit_receipt_pure, prepare_rotated_checkpoint_draft_input_with_hints_pure,
    turn_context_policy_from_tunables, AtomicCheckpointDraftHints,
};
use ha_types::{
    CheckpointCompactionStatus, CheckpointData, CheckpointKind,
    FileChangeRecord, MessageRole, ModelEvent, ModelMessage, ModelRequest, TaskSnapshot,
};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::{watch, Notify};

const SEMANTIC_COMPACTION_TIMEOUT_SECS: u64 = 180;
const PRE_REOPEN_AWAIT_TIMEOUT_SECS: u64 = 190;
const SEMANTIC_COMPACTION_RETRY_BACKOFF_SECS: u64 = 2;

#[cfg(test)]
mod semantic_output_tests {
    use super::*;

    #[test]
    fn terminal_compaction_rejects_plaintext_and_broken_json_before_draft_fallback() {
        for invalid in ["plain answer", r#"{"title":"truncated""#, "{}"] {
            let err = semantic_summary(invalid).unwrap_err();
            assert_eq!(err.code, "compaction.invalid_summary");
            assert!(err.retryable);
        }
        let fresh = r#"{"conclusion":"current","verifiedFacts":["fresh"],"artifacts":["current.md"]}"#;
        assert_eq!(semantic_summary(fresh).unwrap(), fresh);
    }
}

fn semantic_summary(raw: &str) -> Result<&str, RetryError> {
    ha_operators::checkpoint_op::parse_structured_checkpoint_summary(raw)
        .map(|_| raw)
        .ok_or_else(|| RetryError {
            code: "compaction.invalid_summary".into(),
            message: "语义压缩输出不是合法 JSON 摘要".into(),
            retryable: true,
        })
}

/// Reusable KV-Cache prefix mirroring the task's normal inference request:
/// identical `System` prompt, `tools`, conversation history, `cache_key`, `session_id`,
/// and `conversation_id`, so compaction/backfill calls append only a `User` tail instruction
/// and preserve upstream KV-Cache hit rates.
pub(crate) struct PreservedKvPrefix {
    pub messages: Vec<ModelMessage>,
    pub tools: Vec<ha_types::ToolDefinition>,
    pub cache_key: Option<String>,
    pub session_id: Option<String>,
    pub conversation_id: Option<String>,
    pub reused_live_messages: bool,
}

fn active_checkpoint_of(snap: &TaskSnapshot) -> Option<&CheckpointData> {
    snap.active_checkpoint_id
        .as_deref()
        .and_then(|cid| snap.checkpoints.iter().rev().find(|c| c.checkpoint_id == cid))
        .or_else(|| snap.checkpoint.as_ref())
}

fn clip_chars(s: &str, max_chars: usize) -> String {
    pipeline_runtime::operators::parse_gate::truncate_chars(s, max_chars.saturating_sub(1), "…").0
}

fn format_turn_stop_compaction_material(
    snap: &TaskSnapshot,
    entries: &[ha_types::JournalEntry],
    live_messages: Option<&[ModelMessage]>,
    ctx_tunables: &ha_types::ContextTunables,
) -> String {
    let mut parts = Vec::new();
    if let Some(active) = active_checkpoint_of(snap) {
        let prev_summary = clip_chars(active.summary.trim(), 800);
        parts.push(format!(
            "## 上一份 Checkpoint（需重写去重并删除已过时/被取代的 artifacts）\n- id: {}\n- outcome: {}\n- compactionStatus: {:?}\n- summary: {}",
            active.checkpoint_id, active.outcome, active.compaction_status, prev_summary
        ));
        if let Some(comp) = active.compressed.as_ref() {
            if !comp.key_facts.is_empty() {
                let facts = comp
                    .key_facts
                    .iter()
                    .map(|f| format!("  - {}", clip_chars(f, 240)))
                    .collect::<Vec<_>>()
                    .join("\n");
                parts.push(format!("- previous keyFacts:\n{facts}"));
            }
            if !comp.artifacts.is_empty() {
                let arts = comp
                    .artifacts
                    .iter()
                    .map(|a| format!("  - {}", clip_chars(a, 240)))
                    .collect::<Vec<_>>()
                    .join("\n");
                parts.push(format!("- previous artifacts:\n{arts}"));
            }
        }
    }

    if let Some(msgs) = live_messages {
        let mut lines = Vec::new();
        for m in msgs.iter().rev().take(40).rev() {
            if matches!(m.role, MessageRole::System) {
                continue;
            }
            let role_tag = match m.role {
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
                MessageRole::Tool => "tool",
                MessageRole::System => "system",
            };
            let body = clip_chars(m.content.trim(), 600);
            if !body.is_empty() {
                lines.push(format!("[{role_tag}] {body}"));
            }
        }
        if !lines.is_empty() {
            parts.push(format!("## 当前轮次对话片段\n{}", lines.join("\n")));
        }
    } else {
        let tail_start = entries
            .len()
            .saturating_sub(ctx_tunables.compaction_journal_entries_scan_max);
        let mut lines = Vec::new();
        for e in &entries[tail_start..] {
            match ha_operators::runtime_wire_op::parse_compaction_transcript_journal_kind(
                e.kind.as_str(),
            ) {
                Some(ha_operators::runtime_wire_op::CompactionTranscriptJournalKind::TaskInput) => {
                    if let Some(text) = e.data.get("text").and_then(|v| v.as_str()) {
                        lines.push(format!("[seq={} input] {}", e.seq, clip_chars(text, 400)));
                    }
                }
                Some(ha_operators::runtime_wire_op::CompactionTranscriptJournalKind::ModelText) => {
                    if let Some(text) = e.data.get("text").and_then(|v| v.as_str()) {
                        lines.push(format!("[seq={} text] {}", e.seq, clip_chars(text, 400)));
                    }
                }
                Some(ha_operators::runtime_wire_op::CompactionTranscriptJournalKind::ToolCall) => {
                    let name = e.data.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    lines.push(format!("[seq={} call] {name}", e.seq));
                }
                Some(
                    ha_operators::runtime_wire_op::CompactionTranscriptJournalKind::ToolResult,
                ) => {
                    let ok = e.data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    let out = e.data.get("output").and_then(|v| v.as_str()).unwrap_or("");
                    lines.push(format!(
                        "[seq={} result ok={ok}] {}",
                        e.seq,
                        clip_chars(out, 240)
                    ));
                }
                None => {}
            }
        }
        if !lines.is_empty() {
            parts.push(format!("## 近期 WAL 流水\n{}", lines.join("\n")));
        }
    }

    clip_chars(&parts.join("\n\n"), ctx_tunables.compaction_transcript_max_chars)
}

struct CompactionJobGuard {
    rt: Arc<KernelRuntime>,
    task_id: String,
    notify: Arc<Notify>,
}

impl Drop for CompactionJobGuard {
    fn drop(&mut self) {
        {
            let mut st = self.rt.write_scheduler();
            st.pending_compaction_notifies.remove(&self.task_id);
        }
        self.notify.notify_waiters();
    }
}

impl KernelRuntime {
    pub(crate) fn build_preserved_kv_prefix_for_task(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        live_messages: Option<&[ModelMessage]>,
    ) -> PreservedKvPrefix {
        let holder = snap
            .agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
            .to_string();
        let role = ha_types::ConsoleAgentRole::from_agent_key(&holder);
        let tools = self.turn_tool_policy(role, Some(snap)).tools;

        let policy_subagent_role = snap.policy_subagent_role();
        let profile = ha_config::prompt_profile(role, policy_subagent_role);
        let force_global_static_scope =
            ha_operators::memory_lifecycle_op::lookup_memory_persona_role_policy(role)
                .force_global_static_prefix_and_cache_slot;
        let project_scope = if force_global_static_scope {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            snap.project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        };
        let root_task_id = self.resolve_swarm_root_task_id(task_id);
        let conversation_id = Some(ha_operators::cache_slot_op::build_conversation_id(
            &root_task_id,
        ));
        let session_id = Some(ha_operators::cache_slot_op::build_task_session_id(task_id));
        let slot_now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let slot_receipt = self
            .cache_slot_pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire_or_renew(task_id, project_scope, profile.id, slot_now_ms);
        let cache_key = Some(slot_receipt.cache_key);
        // Compaction/backfill on a closed or terminal task must keep the preserved prompt_cache_key
        // for KV-prefix reuse but must not keep leasing an active concurrency slot after the task
        // has released it; otherwise every closed task leaves a leaked pool slot and starves reuse.
        if ha_operators::cache_slot_op::should_release_slot_on_state(snap.stage, snap.status) {
            self.release_cache_slot(task_id);
        }

        let stored_live = if live_messages.is_some() {
            None
        } else {
            self.inspect_live_turn_messages(task_id)
        };
        let candidate_live = live_messages.or(stored_live.as_deref());

        let (mut messages, reused_live_messages) = match candidate_live {
            Some(msgs) if !msgs.is_empty() && msgs[0].role == MessageRole::System => {
                (msgs.to_vec(), true)
            }
            _ => match self.assemble_turn_context(task_id, snap, &holder, role) {
                Ok((msgs, _layout, _prompt)) if !msgs.is_empty() => (msgs, false),
                _ => (
                    vec![ModelMessage {
                        role: MessageRole::System,
                        content: ha_config::prompt_profile(role, policy_subagent_role)
                            .prompt
                            .trim()
                            .to_string(),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    }],
                    false,
                ),
            },
        };

        // Never leave a dangling assistant tool_call before appending a User tail instruction.
        while messages
            .last()
            .is_some_and(|m| m.role == MessageRole::Assistant && !m.tool_calls.is_empty())
        {
            messages.pop();
        }

        PreservedKvPrefix {
            messages,
            tools,
            cache_key,
            session_id,
            conversation_id,
            reused_live_messages,
        }
    }

    async fn invoke_semantic_compaction_once(
        &self,
        req: &ModelRequest,
        abort_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<String, RetryError> {
        let mut codec = ha_operators::ModelCodecSession::with_turn_state(None);
        let mut out_text = String::new();
        let mut saw_tool_call = false;
        let mut stream_err: Option<String> = None;
        let call_fut = codec.invoke(&self.client, req, |evt| match evt {
            ModelEvent::TextDelta { delta } => out_text.push_str(&delta),
            ModelEvent::ToolCall { .. } => saw_tool_call = true,
            ModelEvent::Error { message, .. } => {
                if stream_err.is_none() {
                    stream_err = Some(message);
                }
            }
            _ => {}
        });
        let timeout = std::time::Duration::from_secs(SEMANTIC_COMPACTION_TIMEOUT_SECS);
        if let Some(rx) = abort_rx {
            tokio::select! {
                biased;
                _ = rx.changed() => {
                    if *rx.borrow() {
                        return Err(RetryError {
                            code: "compaction.aborted".into(),
                            message: "语义压缩被中止".into(),
                            retryable: true,
                        });
                    }
                }
                res = tokio::time::timeout(timeout, call_fut) => {
                    if res.is_err() {
                        return Err(RetryError {
                            code: "compaction.timeout".into(),
                            message: "语义压缩请求超时".into(),
                            retryable: true,
                        });
                    }
                }
            }
        } else if tokio::time::timeout(timeout, call_fut).await.is_err() {
            return Err(RetryError {
                code: "compaction.timeout".into(),
                message: "语义压缩请求超时".into(),
                retryable: true,
            });
        }
        if let Some(err) = stream_err {
            return Err(RetryError {
                code: "compaction.model_error".into(),
                message: err,
                retryable: true,
            });
        }
        if saw_tool_call && out_text.trim().is_empty() {
            return Err(RetryError {
                code: "compaction.unexpected_tool_call".into(),
                message: "语义压缩返回了工具调用而非 JSON 摘要".into(),
                retryable: true,
            });
        }
        if out_text.trim().is_empty() {
            return Err(RetryError {
                code: "compaction.empty_output".into(),
                message: "语义压缩返回空内容".into(),
                retryable: true,
            });
        }
        Ok(out_text)
    }

    async fn resolve_fallback_intake_endpoint(
        &self,
        agent_key: Option<&str>,
    ) -> Option<(ha_types::ModelEndpointConfig, String, String)> {
        let admitted = crate::provider_router::admit_provider_select(
            self,
            ha_types::ProviderSelectMode::Intake,
            (None, agent_key),
            (None, None),
            (true, true, false),
        )
        .ok()?;
        crate::provider_router::materialize_admitted_endpoint(self, &admitted)
            .await
            .ok()
    }

    pub(crate) async fn run_semantic_compaction_for_task(
        self: &Arc<Self>,
        task_id: &str,
        trigger: CompactionLifecycleTrigger,
        atomic_save: Option<&PendingAtomicCheckpointSave>,
        live_messages: Option<&[ModelMessage]>,
        live_frozen_len: Option<usize>,
        turn_file_changes: &[FileChangeRecord],
        abort_rx: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CheckpointData, RetryError> {
        let base = self.store.rebuild_task_snapshot(task_id).ok_or_else(|| RetryError {
            code: "compaction.snapshot".into(),
            message: format!("找不到任务快照：{task_id}"),
            retryable: false,
        })?;
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let active_ckpt = active_checkpoint_of(&base).cloned();
        let preserve_outcome = active_ckpt
            .as_ref()
            .map(|c| c.outcome.as_str())
            .filter(|o| !o.trim().is_empty())
            .unwrap_or("continued")
            .to_string();
        let before_tokens = self
            .snapshot_task_live_stats(task_id)
            .map(|s| s.last_request_input_tokens as usize)
            .unwrap_or(0);

        let proj = super::context::project_shared_main_session_directive(&base, &entries, false);
        let active_root = ha_operators::goal_patch_op::resolve_active_round_root_goal(
            &base.directive,
            &entries,
            proj.last_close_seq,
        );
        let root_for_fold = if !active_root.is_empty() {
            active_root.clone()
        } else {
            base.directive.clone()
        };
        let (patches_for_fold, active_seq_for_fold) = proj
            .goal_patches_override
            .as_ref()
            .map(|(p, seq)| (p.as_slice(), *seq))
            .unwrap_or((base.goal_patches.as_slice(), base.active_goal_patch_seq));
        let folded_directive = ha_operators::goal_patch_op::format_folded_directive(
            &root_for_fold,
            patches_for_fold,
            active_seq_for_fold,
        );

        let ctx_tunables = self.bedrock_tunables().context;
        let raw_summary = if self.config.provider_mode == "fake" {
            let dedup_facts: Vec<String> = atomic_save
                .filter(|s| !s.hint_facts.is_empty())
                .map(|s| s.hint_facts.clone())
                .unwrap_or_else(|| {
                    active_ckpt
                        .as_ref()
                        .and_then(|c| c.compressed.as_ref())
                        .map(|comp| comp.key_facts.iter().take(12).cloned().collect())
                        .unwrap_or_default()
                });
            let pruned_artifacts: Vec<String> = atomic_save
                .map(|s| s.hint_artifacts.clone())
                .unwrap_or_default();
            let title = atomic_save
                .and_then(|s| s.title_hint.clone())
                .unwrap_or_else(|| base.title.chars().take(50).collect());
            let conclusion = active_ckpt
                .as_ref()
                .map(|c| c.summary.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("任务「{}」已完成语义压缩收口", base.title));
            let fake_summary = if conclusion.chars().count() >= 40 {
                conclusion.clone()
            } else {
                format!("{conclusion}（已生成第 2 段折叠概要，完整原文见第 3 段 detail。）")
            };
            let fake_detail = format!("{conclusion}\n\n[完整原文]\n- facts: {}\n- artifacts: {}", dedup_facts.join(" | "), pruned_artifacts.join(" | "));
            let fake_backfills = crate::three_tier_backfill::synthesize_fake_backfills_for_incomplete(&base.checkpoints);
            json!({
                "title": title,
                "summary": fake_summary,
                "conclusion": conclusion,
                "detail": fake_detail,
                "verifiedFacts": dedup_facts,
                "artifacts": pruned_artifacts,
                "nextGoal": atomic_save.and_then(|s| s.next_goal_hint.clone()).unwrap_or_default(),
                "checkpointBackfills": fake_backfills,
            })
            .to_string()
        } else {
            let instruction = build_atomic_checkpoint_save_instruction(
                &folded_directive,
                &base.directive,
                &base.checkpoints,
                atomic_save.and_then(|s| s.reason.as_deref()),
                atomic_save.and_then(|s| s.title_hint.as_deref()),
                atomic_save.and_then(|s| s.next_goal_hint.as_deref()),
            );
            let mut kv = self.build_preserved_kv_prefix_for_task(task_id, &base, live_messages);
            let mut tail_content = String::from(
                "[语义压缩指令] 你是 HumanAgent 语义压缩器（复用当前会话上下文前缀以保持 KV-Cache 命中率）。请严格只输出合法 JSON 对象，严禁调用工具。\n\n",
            );
            if !kv.reused_live_messages {
                let material = format_turn_stop_compaction_material(
                    &base,
                    &entries,
                    live_messages,
                    &ctx_tunables,
                );
                tail_content.push_str(&material);
                tail_content.push_str("\n\n");
            }
            tail_content.push_str(&instruction);
            kv.messages.push(ModelMessage {
                role: MessageRole::User,
                content: tail_content,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });

            let mut last_err: Option<RetryError> = None;
            let mut out_text: Option<String> = None;
            let mut abort_rx = abort_rx;
            let max_attempts = ctx_tunables.semantic_compaction_max_attempts;
            for attempt in 0..max_attempts {
                let primary =
                    crate::provider_router::resolve_live_task_endpoint_via_chip(self, &base).await;
                let attempt_res = match primary {
                    Ok((endpoint, pid, _key_id)) => {
                        let primary_key = (pid, endpoint.base_url.clone(), endpoint.model.clone());
                        let req = ModelRequest {
                            endpoint,
                            messages: kv.messages.clone(),
                            tools: kv.tools.clone(),
                            stream: true,
                            cache_key: kv.cache_key.clone(),
                            session_id: kv.session_id.clone(),
                            conversation_id: kv.conversation_id.clone(),
                        };
                        match self
                            .invoke_semantic_compaction_once(&req, abort_rx.as_deref_mut())
                            .await
                        {
                            Ok(text) => Ok(text),
                            Err(err) if err.code == "compaction.model_error" => {
                                if let Some((fb_ep, fb_pid, _)) = self
                                    .resolve_fallback_intake_endpoint(base.agent_key.as_deref())
                                    .await
                                {
                                    let fb_key =
                                        (fb_pid, fb_ep.base_url.clone(), fb_ep.model.clone());
                                    if fb_key != primary_key {
                                        let fb_req = ModelRequest {
                                            endpoint: fb_ep,
                                            messages: kv.messages.clone(),
                                            tools: kv.tools.clone(),
                                            stream: true,
                                            cache_key: kv.cache_key.clone(),
                                            session_id: kv.session_id.clone(),
                                            conversation_id: kv.conversation_id.clone(),
                                        };
                                        self.invoke_semantic_compaction_once(
                                            &fb_req,
                                            abort_rx.as_deref_mut(),
                                        )
                                        .await
                                    } else {
                                        Err(err)
                                    }
                                } else {
                                    Err(err)
                                }
                            }
                            Err(err) => Err(err),
                        }
                    }
                    Err(e) => {
                        let primary_err = RetryError {
                            code: "compaction.provider".into(),
                            message: e,
                            retryable: true,
                        };
                        if let Some((fb_ep, _fb_pid, _)) = self
                            .resolve_fallback_intake_endpoint(base.agent_key.as_deref())
                            .await
                        {
                            let fb_req = ModelRequest {
                                endpoint: fb_ep,
                                messages: kv.messages.clone(),
                                tools: kv.tools.clone(),
                                stream: true,
                                cache_key: kv.cache_key.clone(),
                                session_id: kv.session_id.clone(),
                                conversation_id: kv.conversation_id.clone(),
                            };
                            self.invoke_semantic_compaction_once(&fb_req, abort_rx.as_deref_mut())
                                .await
                        } else {
                            Err(primary_err)
                        }
                    }
                };

                match attempt_res {
                    Ok(text) => {
                        out_text = Some(text);
                        break;
                    }
                    Err(err) => {
                        let can_retry = err.retryable
                            && err.code != "compaction.aborted"
                            && attempt + 1 < max_attempts;
                        last_err = Some(err);
                        if !can_retry {
                            break;
                        }
                        let backoff = std::time::Duration::from_secs(
                            SEMANTIC_COMPACTION_RETRY_BACKOFF_SECS,
                        );
                        if let Some(rx) = abort_rx.as_deref_mut() {
                            tokio::select! {
                                biased;
                                _ = rx.changed() => {
                                    if *rx.borrow() {
                                        return Err(RetryError {
                                            code: "compaction.aborted".into(),
                                            message: "语义压缩被中止".into(),
                                            retryable: true,
                                        });
                                    }
                                }
                                _ = tokio::time::sleep(backoff) => {}
                            }
                        } else {
                            tokio::time::sleep(backoff).await;
                        }
                    }
                }
            }

            match out_text {
                Some(text) => text,
                None => {
                    return Err(last_err.unwrap_or_else(|| RetryError {
                        code: "compaction.failed".into(),
                        message: "语义压缩失败".into(),
                        retryable: true,
                    }));
                }
            }
        };
        let raw_summary = semantic_summary(&raw_summary)?.to_string();

        let context_policy = turn_context_policy_from_tunables(&ctx_tunables);
        let summary_tokens = ha_operators::context_op::budget::estimate(&raw_summary);
        let budget_trigger = self.config.context_window_tokens.max(1);
        let hints = match atomic_save {
            Some(s) => AtomicCheckpointDraftHints {
                title_hint: s.title_hint.as_deref(),
                next_goal_hint: s.next_goal_hint.as_deref(),
                hint_facts: &s.hint_facts,
                hint_artifacts: &s.hint_artifacts,
            },
            None => AtomicCheckpointDraftHints::default(),
        };
        let parsed_summary =
            ha_operators::checkpoint_op::parse_structured_checkpoint_summary(&raw_summary);
        if let Some(ref parsed) = parsed_summary {
            if !parsed.checkpoint_backfills.is_empty() {
                self.apply_three_tier_checkpoint_backfills(
                    task_id,
                    &base.checkpoints,
                    &parsed.checkpoint_backfills,
                )?;
            }
        }
        let base = if parsed_summary
            .as_ref()
            .is_some_and(|p| !p.checkpoint_backfills.is_empty())
        {
            self.store.rebuild_task_snapshot(task_id).ok_or_else(|| RetryError {
                code: "compaction.snapshot".into(),
                message: format!("三段式补齐后无法重建任务快照：{task_id}"),
                retryable: false,
            })?
        } else {
            base
        };
        let mut ckpt_input = prepare_rotated_checkpoint_draft_input_with_hints_pure(
            &context_policy,
            summary_tokens,
            budget_trigger,
            base.turn_count,
            &base.title,
            RotationReason::ContextThresholdExceeded,
            turn_file_changes,
            &raw_summary,
            hints,
        )?;
        ckpt_input.outcome = preserve_outcome.clone();
        let mut draft = prepare_checkpoint(ckpt_input);
        let fp = base
            .workspace_cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::Path::new)
            .filter(|p| p.is_dir())
            .map(|p| self.capture_workspace_fingerprint(p));
        enrich_semantically_compacted_checkpoint_with_tunables(
            &mut draft,
            &base,
            &entries,
            CheckpointKind::AgentSave,
            fp,
            &ctx_tunables,
        );
        if let Some(save) = atomic_save {
            let enriched_tags = ha_operators::checkpoint_op::enrich_checkpoint_tags(
                &save.tags,
                save.goal_id.as_deref(),
                Some(&base),
            );
            draft.set_tags(enriched_tags);
        }
        if let Some(title) = draft
            .data()
            .compressed
            .as_ref()
            .and_then(|c| c.purpose.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            draft.set_title(title.chars().take(50).collect());
        }
        let lifecycle = evaluate_compaction_lifecycle_policy(trigger, &preserve_outcome);
        let mut persisted_recovery_for_cleanup: Option<serde_json::Value> = None;
        if lifecycle.tail_retention == CompactionTailRetention::KeepRecentLiveSteps {
            if let Some(msgs) = live_messages.filter(|m| !m.is_empty()) {
                let inferred_frozen = live_frozen_len.unwrap_or_else(|| {
                    msgs.iter()
                        .position(|m| m.role == MessageRole::Assistant)
                        .unwrap_or(0)
                });
                let latest_goal = msgs
                    .iter()
                    .rev()
                    .find(|m| {
                        m.role == MessageRole::User
                            && !ha_operators::checkpoint_op::is_strip_from_retained_tail_wrapper(
                                &m.content,
                            )
                    })
                    .map(|m| m.content.as_str());
                let retained = slice_agent_save_retained_tail_with_tunables(
                    ha_operators::checkpoint_op::RetainedTailSliceSpec {
                        messages: msgs,
                        frozen_len: inferred_frozen.min(msgs.len()),
                        completed_end: msgs.len(),
                        max_steps: ctx_tunables.agent_save_keep_recent_steps,
                        max_tail_tokens: ctx_tunables.agent_save_max_retained_tail_tokens,
                        latest_user_goal: latest_goal,
                        base_directive: &root_for_fold,
                    },
                    &ctx_tunables,
                );
                if !retained.messages.is_empty() {
                    let recovery = self
                        .store
                        .persist_checkpoint_tail(task_id, retained.retained_steps, &retained.messages)
                        .map_err(|err| RetryError {
                            code: "compaction.tail".into(),
                            message: format!("保存语义压缩保留轮次失败：{err}"),
                            retryable: false,
                        })?;
                    draft.set_recovery_state(recovery.clone());
                    persisted_recovery_for_cleanup = Some(recovery);
                }
            }
        }
        let saved = match draft.commit(&self.store, task_id, None) {
            Ok(saved) => saved,
            Err(e) => {
                if let Some(ref recovery) = persisted_recovery_for_cleanup {
                    if let Err(cleanup) = self.store.discard_checkpoint_tail(task_id, recovery) {
                        eprintln!(
                            "[turn_stop_compaction] failed to discard checkpoint tail for {task_id}: {cleanup}"
                        );
                    }
                }
                return Err(RetryError {
                    code: "compaction.commit".into(),
                    message: format!("提交语义压缩 Checkpoint 失败：{e}"),
                    retryable: false,
                });
            }
        };
        let fresh_snap = self.store.rebuild_task_snapshot(task_id).ok_or_else(|| RetryError {
            code: "compaction.snapshot".into(),
            message: format!("语义压缩提交后无法重建任务快照：{task_id}"),
            retryable: false,
        })?;
        self.cache_task_snapshot(task_id, fresh_snap.clone());
        if lifecycle.fold_boundary
            == CompactionFoldBoundaryPolicy::FoldStrictlyBeforeNewCheckpoint
        {
            // Never fold the brand-new compacted checkpoint itself into `<historical-checkpoints-reference>`.
            if let Some(prev_ckpt_id) =
                resolve_previous_checkpoint_id_before(&fresh_snap.checkpoints, &saved.checkpoint_id)
            {
                let holder = fresh_snap
                    .agent_key
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                let provisional_receipt = build_fold_commit_receipt_pure(
                    &fresh_snap,
                    fresh_snap.checkpoints.len(),
                    false,
                    before_tokens,
                    0,
                    Some(prev_ckpt_id),
                );
                let after_tokens = self.estimate_context_tokens_for_snapshot_with_fold_receipt(
                    &fresh_snap,
                    holder,
                    &provisional_receipt,
                );
                let receipt = build_fold_commit_receipt_pure(
                    &fresh_snap,
                    fresh_snap.checkpoints.len(),
                    false,
                    before_tokens,
                    after_tokens,
                    Some(prev_ckpt_id),
                );
                self.commit_context_fold_boundary(
                    task_id,
                    fresh_snap.agent_key.as_deref(),
                    receipt,
                    Some(after_tokens),
                )?;
            }
        } else {
            self.clear_live_turn_context(task_id);
            let holder = fresh_snap
                .agent_key
                .as_deref()
                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
            let after_tokens = self.estimate_context_tokens_for_snapshot(&fresh_snap, holder);
            self.update_task_live_context_after_compaction(task_id, after_tokens);
            self.clear_all_cli_backend_sessions(crate::plugins::CliSessionClearScope::Task(task_id));
            if !holder.trim().is_empty() {
                self.clear_all_cli_backend_sessions(crate::plugins::CliSessionClearScope::Agent(
                    holder.trim(),
                ));
            }
        }
        self.broadcast_update(
            "task.updated",
            json!({
                "taskId": task_id,
                "checkpointSaved": saved.checkpoint_id,
                "compactionStatus": "compacted",
            }),
        );
        Ok(saved)
    }

    pub(crate) fn spawn_turn_stop_compaction_job(
        self: &Arc<Self>,
        task_id: String,
        reason: String,
        trigger: CompactionLifecycleTrigger,
        pre_clear_live: Option<Vec<ModelMessage>>,
    ) {
        let notify = {
            let mut st = self.write_scheduler();
            if st.pending_compaction_notifies.contains_key(&task_id) {
                return;
            }
            let n = Arc::new(Notify::new());
            st.pending_compaction_notifies
                .insert(task_id.clone(), Arc::clone(&n));
            n
        };
        let Some(handle) = self.inference_runtime_handle() else {
            self.write_scheduler()
                .pending_compaction_notifies
                .remove(&task_id);
            notify.notify_waiters();
            return;
        };
        let rt = Arc::clone(self);
        handle.spawn(async move {
            let _guard = CompactionJobGuard {
                rt: Arc::clone(&rt),
                task_id: task_id.clone(),
                notify,
            };
            let pending_atomic = rt.peek_pending_atomic_checkpoint_save(&task_id);
            match rt
                .run_semantic_compaction_for_task(
                    &task_id,
                    trigger,
                    pending_atomic.as_deref(),
                    pre_clear_live.as_deref(),
                    None,
                    &[],
                    None,
                )
                .await
            {
                Ok(_) => {
                    if let Some(saved) = pending_atomic {
                        rt.ack_pending_atomic_checkpoint_save(&task_id, &saved);
                    }
                }
                Err(err) => {
                    eprintln!(
                        "[turn_stop_compaction] async semantic compaction failed for {task_id} ({reason}): {} — active checkpoint remains Pending for pre-reopen barrier",
                        err.message
                    );
                }
            }
        });
    }

    /// Fail-Closed pre-reopen barrier: ensures no reopened turn can replay stale uncompacted
    /// history while the active checkpoint has `compaction_status == Pending` or an unexecuted
    /// `pending_atomic` save remains.
    pub(crate) async fn ensure_pre_reopen_compaction_barrier(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<TaskSnapshot, RetryError> {
        // Subscribe under the scheduler lock: notify_waiters does not store a permit.
        let inflight = self
            .read_scheduler()
            .pending_compaction_notifies
            .get(task_id)
            .map(|n| Arc::clone(n).notified_owned());
        let is_pending = self.has_pending_atomic_checkpoint_save(task_id)
            || active_checkpoint_of(snap)
                .is_some_and(|c| c.compaction_status == CheckpointCompactionStatus::Pending);
        if inflight.is_none() && !is_pending {
            return Ok(snap.clone());
        }
        if let Some(done) = inflight {
            let wait_dur = std::time::Duration::from_secs(PRE_REOPEN_AWAIT_TIMEOUT_SECS);
            tokio::select! {
                biased;
                _ = abort_rx.wait_for(|aborted| *aborted) => {
                    return Err(RetryError {
                        code: "compaction.aborted".into(),
                        message: "等待语义压缩期间任务已中止".into(),
                        retryable: true,
                    });
                }
                result = tokio::time::timeout(wait_dur, done) => result.map_err(|_| RetryError {
                    code: "compaction.inflight".into(),
                    message: "上一轮语义压缩尚未完成".into(),
                    retryable: true,
                })?,
            }
        }

        let latest_snap = self
            .store
            .rebuild_task_snapshot(task_id)
            .unwrap_or_else(|| snap.clone());
        let pending_atomic = self.peek_pending_atomic_checkpoint_save(task_id);
        let still_pending = active_checkpoint_of(&latest_snap)
            .is_some_and(|c| c.compaction_status == CheckpointCompactionStatus::Pending);
        if pending_atomic.is_none() && !still_pending {
            self.clear_live_turn_context(task_id);
            return Ok(latest_snap);
        }

        let pre_clear_live = self.inspect_live_turn_messages(task_id);
        let trigger = if pending_atomic.is_some() {
            CompactionLifecycleTrigger::PendingAtomicSave
        } else {
            CompactionLifecycleTrigger::UiStop
        };
        self.run_semantic_compaction_for_task(
            task_id,
            trigger,
            pending_atomic.as_deref(),
            pre_clear_live.as_deref(),
            None,
            &[],
            Some(abort_rx),
        )
        .await?;
        let refreshed = self.store.rebuild_task_snapshot(task_id).ok_or_else(|| RetryError {
            code: "compaction.snapshot".into(),
            message: format!("预重开压缩后无法重建快照：{task_id}"),
            retryable: false,
        })?;
        if let Some(saved) = pending_atomic {
            self.ack_pending_atomic_checkpoint_save(task_id, &saved);
        }
        self.clear_live_turn_context(task_id);
        Ok(refreshed)
    }
}
