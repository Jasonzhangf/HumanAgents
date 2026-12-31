// @evolution:slow-bedrock
//! Single-writer semantic compaction executor, async turn-stop job spawner,
//! and Fail-Closed pre-reopen compaction barrier (BUG-proj-787818a8-0241).

use crate::{KernelRuntime, PendingAtomicCheckpointSave};
use ha_operators::checkpoint_op::{
    enrich_semantically_compacted_checkpoint, evaluate_compaction_lifecycle_policy,
    prepare_checkpoint, resolve_previous_checkpoint_id_before, slice_agent_save_retained_tail,
    CompactionFoldBoundaryPolicy, CompactionLifecycleTrigger, CompactionTailRetention,
    AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS, AGENT_SAVE_MAX_RETAINED_TAIL_TOKENS,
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

const SEMANTIC_COMPACTION_TIMEOUT_SECS: u64 = 45;
const PRE_REOPEN_AWAIT_TIMEOUT_SECS: u64 = 50;
const MAX_TRANSCRIPT_CHARS: usize = 24_000;
const MAX_JOURNAL_ENTRIES_SCAN: usize = 160;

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
        let tail_start = entries.len().saturating_sub(MAX_JOURNAL_ENTRIES_SCAN);
        let mut lines = Vec::new();
        for e in &entries[tail_start..] {
            match e.kind.as_str() {
                "task.input" => {
                    if let Some(text) = e.data.get("text").and_then(|v| v.as_str()) {
                        lines.push(format!("[seq={} input] {}", e.seq, clip_chars(text, 400)));
                    }
                }
                "model.text" => {
                    if let Some(text) = e.data.get("text").and_then(|v| v.as_str()) {
                        lines.push(format!("[seq={} text] {}", e.seq, clip_chars(text, 400)));
                    }
                }
                "tool.call" => {
                    let name = e.data.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    lines.push(format!("[seq={} call] {name}", e.seq));
                }
                "tool.result" => {
                    let ok = e.data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    let out = e.data.get("output").and_then(|v| v.as_str()).unwrap_or("");
                    lines.push(format!(
                        "[seq={} result ok={ok}] {}",
                        e.seq,
                        clip_chars(out, 240)
                    ));
                }
                _ => {}
            }
        }
        if !lines.is_empty() {
            parts.push(format!("## 近期 WAL 流水\n{}", lines.join("\n")));
        }
    }

    clip_chars(&parts.join("\n\n"), MAX_TRANSCRIPT_CHARS)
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
            let (endpoint, _pid, _key_id) =
                crate::provider_router::resolve_live_task_endpoint_via_chip(self, &base)
                    .await
                    .map_err(|e| RetryError {
                        code: "compaction.provider".into(),
                        message: e,
                        retryable: true,
                    })?;
            let instruction = build_atomic_checkpoint_save_instruction(
                &folded_directive,
                &base.directive,
                &base.checkpoints,
                atomic_save.and_then(|s| s.reason.as_deref()),
                atomic_save.and_then(|s| s.title_hint.as_deref()),
                atomic_save.and_then(|s| s.next_goal_hint.as_deref()),
            );
            let material = format_turn_stop_compaction_material(&base, &entries, live_messages);
            let req = ModelRequest {
                endpoint: endpoint.clone(),
                messages: vec![
                    ModelMessage {
                        role: MessageRole::System,
                        content: "你是 HumanAgent 语义压缩器。请只输出合法 JSON 对象，严禁调用工具。".into(),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    },
                    ModelMessage {
                        role: MessageRole::User,
                        content: format!("{material}\n\n{instruction}"),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    },
                ],
                tools: Vec::new(),
                stream: true,
                cache_key: None,
                session_id: None,
                conversation_id: None,
            };
            let mut codec = ha_operators::ModelCodecSession::with_turn_state(None);
            let mut out_text = String::new();
            let mut saw_tool_call = false;
            let mut stream_err: Option<String> = None;
            let call_fut = codec.invoke(&self.client, &req, |evt| match evt {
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
            out_text
        };

        let ctx_tunables = self.bedrock_tunables().context;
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
        enrich_semantically_compacted_checkpoint(
            &mut draft,
            &base,
            &entries,
            CheckpointKind::AgentSave,
            fp,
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
                let retained = slice_agent_save_retained_tail(
                    msgs,
                    inferred_frozen.min(msgs.len()),
                    msgs.len(),
                    AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS,
                    AGENT_SAVE_MAX_RETAINED_TAIL_TOKENS,
                    latest_goal,
                    &root_for_fold,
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
                } else if let Some(prev_recovery) =
                    active_ckpt.as_ref().and_then(|c| c.recovery_state.clone())
                {
                    draft.set_recovery_state(prev_recovery);
                }
            } else if let Some(prev_recovery) =
                active_ckpt.as_ref().and_then(|c| c.recovery_state.clone())
            {
                draft.set_recovery_state(prev_recovery);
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
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let _guard = CompactionJobGuard {
                rt: Arc::clone(&rt),
                task_id: task_id.clone(),
                notify,
            };
            if let Err(err) = rt
                .run_semantic_compaction_for_task(
                    &task_id,
                    trigger,
                    None,
                    pre_clear_live.as_deref(),
                    None,
                    &[],
                    None,
                )
                .await
            {
                eprintln!(
                    "[turn_stop_compaction] async semantic compaction failed for {task_id} ({reason}): {} — active checkpoint remains Pending for pre-reopen barrier",
                    err.message
                );
            }
        });
    }

    /// Fail-Closed pre-reopen barrier: ensures no reopened turn can replay stale uncompacted
    /// history while the active checkpoint has `compaction_status == Pending` or an unexecuted
    /// `carried_atomic_save` remains.
    pub(crate) async fn ensure_pre_reopen_compaction_barrier(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        pending_atomic: Option<PendingAtomicCheckpointSave>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<TaskSnapshot, RetryError> {
        let is_pending = pending_atomic.is_some()
            || active_checkpoint_of(snap)
                .is_some_and(|c| c.compaction_status == CheckpointCompactionStatus::Pending);
        if !is_pending {
            return Ok(snap.clone());
        }

        let inflight_notify = self
            .read_scheduler()
            .pending_compaction_notifies
            .get(task_id)
            .cloned();
        if let Some(notify) = inflight_notify {
            let wait_dur = std::time::Duration::from_secs(PRE_REOPEN_AWAIT_TIMEOUT_SECS);
            tokio::select! {
                biased;
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        return Err(RetryError {
                            code: "compaction.aborted".into(),
                            message: "等待语义压缩期间任务已中止".into(),
                            retryable: true,
                        });
                    }
                }
                _ = tokio::time::timeout(wait_dur, notify.notified()) => {}
            }
        }

        let latest_snap = self
            .store
            .rebuild_task_snapshot(task_id)
            .unwrap_or_else(|| snap.clone());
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
            pending_atomic.as_ref(),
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
        Ok(refreshed)
    }
}
