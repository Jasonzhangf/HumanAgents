//! Single-writer 3-tier checkpoint audit and batch backfill service.
//!
//! Ensures every checkpoint on a task's active spine carries all 3 independent semantic tiers:
//! - Tier 1 (`title`): minimal anchor (<= 50 chars) for multi-stage folded indices
//! - Tier 2 (`summary`): concise folded summary (150-500 chars) for append-only warm prefix
//! - Tier 3 (`detail`): lossless full original text & evidence read on demand

use crate::KernelRuntime;
use ha_operators::checkpoint_op::{
    audit_checkpoint_three_tier, collect_incomplete_three_tier_checkpoints,
    parse_structured_checkpoint_summary, StructuredCheckpointBackfillItem,
};
use ha_operators::context_op::build_batch_three_tier_backfill_instruction;
use ha_operators::retry_op::RetryError;
use ha_types::{CheckpointData, MessageRole, ModelEvent, ModelMessage, ModelRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const BACKFILL_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BackfillTaskReport {
    pub task_id: String,
    pub total_checkpoints: usize,
    pub incomplete_before: usize,
    pub backfilled_count: usize,
    pub incomplete_after: usize,
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn clean_opt(opt: &Option<String>) -> Option<&str> {
    opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn build_fake_three_tier_backfill(ckpt: &CheckpointData) -> StructuredCheckpointBackfillItem {
    let raw_title = ckpt.title.trim();
    let title = if !raw_title.is_empty()
        && raw_title.chars().count() <= 50
        && !matches!(
            raw_title.to_ascii_lowercase().as_str(),
            "checkpoint" | "continued" | "yield" | "yield." | "progress" | "stopped" | "done"
        )
    {
        raw_title.to_string()
    } else {
        let base = if !ckpt.summary.trim().is_empty() {
            ckpt.summary.trim()
        } else {
            ckpt.detail.trim()
        };
        let snippet: String = base.replace('\n', " ").chars().take(48).collect();
        if snippet.is_empty() {
            format!("阶段记录 {}", ckpt.checkpoint_id)
        } else {
            snippet
        }
    };

    let detail_src = if !ckpt.detail.trim().is_empty() {
        ckpt.detail.trim()
    } else if !ckpt.summary.trim().is_empty() {
        ckpt.summary.trim()
    } else {
        title.as_str()
    };

    let raw_summary = ckpt.summary.trim();
    let summary_base = if !raw_summary.is_empty()
        && raw_summary != title
        && !raw_summary.contains("### 已读文件与代码检索索引")
        && (40..=800).contains(&raw_summary.chars().count())
    {
        raw_summary.to_string()
    } else {
        let mut s: String = detail_src.replace('\n', " ").chars().take(240).collect();
        if s.chars().count() < 40 {
            s.push_str(&format!(
                "（已补齐折叠概要，checkpoint={}，完整证据保留于第 3 段 detail。）",
                ckpt.checkpoint_id
            ));
        }
        s
    };

    let detail = if detail_src.chars().count() > title.chars().count() {
        detail_src.to_string()
    } else {
        format!("{detail_src}\n\n[3段式补齐详情] {}", summary_base)
    };

    StructuredCheckpointBackfillItem {
        checkpoint_id: ckpt.checkpoint_id.clone(),
        title: Some(title),
        summary: Some(summary_base),
        detail: Some(detail),
    }
}

pub(crate) fn synthesize_fake_backfills_for_incomplete(
    checkpoints: &[CheckpointData],
) -> Vec<StructuredCheckpointBackfillItem> {
    collect_incomplete_three_tier_checkpoints(checkpoints)
        .into_iter()
        .map(build_fake_three_tier_backfill)
        .collect()
}

impl KernelRuntime {
    /// Commits model-generated 3-tier backfill edits (`checkpoint.edited`) to WAL in one batch.
    /// Strictly idempotent: skips unknown IDs, preserves existing non-empty Tier 3 `detail` when
    /// `item.detail` is omitted, and never rewrites a checkpoint that is already 3-tier complete.
    pub(crate) fn apply_three_tier_checkpoint_backfills(
        &self,
        task_id: &str,
        existing: &[CheckpointData],
        backfills: &[StructuredCheckpointBackfillItem],
    ) -> Result<usize, RetryError> {
        if backfills.is_empty() {
            return Ok(0);
        }
        let by_id: HashMap<&str, &CheckpointData> = existing
            .iter()
            .map(|c| (c.checkpoint_id.as_str(), c))
            .collect();
        let jpath = self.store.journal_path(task_id);
        let mut applied = 0usize;

        for item in backfills {
            let cid = item.checkpoint_id.trim();
            let Some(current) = by_id.get(cid).copied() else {
                continue;
            };
            let audit = audit_checkpoint_three_tier(current);
            if audit.is_complete {
                continue;
            }
            let mut event_data = BTreeMap::new();
            let mut changed = false;

            if !audit.has_minimal_title {
                if let Some(t) = clean_opt(&item.title) {
                    let clamped: String = t.replace('\n', " ").trim().chars().take(50).collect();
                    if !clamped.is_empty() && clamped != current.title.trim() {
                        event_data.insert("title".into(), Value::String(clamped));
                        changed = true;
                    }
                }
            }
            if !audit.has_folded_summary {
                if let Some(s) = clean_opt(&item.summary) {
                    if s != current.summary.trim() {
                        event_data.insert("summary".into(), Value::String(s.to_string()));
                        changed = true;
                    }
                }
            }
            if !audit.has_full_detail {
                if let Some(d) = clean_opt(&item.detail) {
                    if d != current.detail.trim() {
                        event_data.insert("detail".into(), Value::String(d.to_string()));
                        changed = true;
                    }
                }
            }

            if changed {
                event_data.insert("checkpointId".into(), Value::String(cid.to_string()));
                event_data.insert(
                    "backfillSource".into(),
                    Value::String("three_tier_audit".to_string()),
                );
                self.store
                    .append(&jpath, "checkpoint.edited", event_data)
                    .map_err(|err| RetryError {
                        code: "checkpoint.backfill_wal".into(),
                        message: format!("写入三段式补齐事件失败 ({task_id}/{cid}): {err}"),
                        retryable: false,
                    })?;
                applied += 1;
            }
        }

        if applied > 0 {
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_scheduler()
                    .tasks
                    .insert(task_id.to_string(), Arc::new(rebuilt));
            }
            self.broadcast_update(
                "task.updated",
                json!({
                    "taskId": task_id,
                    "threeTierBackfilled": applied,
                }),
            );
        }
        Ok(applied)
    }

    /// Scans one existing task for incomplete 3-tier checkpoints, sends ALL checkpoints in full
    /// to the task's resolved model, and batch-commits generated 3-tier fields via WAL.
    pub async fn backfill_task_three_tier_checkpoints(
        self: &Arc<Self>,
        task_id: &str,
        dry_run: bool,
    ) -> Result<BackfillTaskReport, RetryError> {
        let snap = self.store.rebuild_task_snapshot(task_id).ok_or_else(|| RetryError {
            code: "checkpoint.backfill_missing_task".into(),
            message: format!("找不到任务：{task_id}"),
            retryable: false,
        })?;
        let total = snap.checkpoints.len();
        let incomplete_before =
            collect_incomplete_three_tier_checkpoints(&snap.checkpoints).len();
        if incomplete_before == 0 || dry_run {
            return Ok(BackfillTaskReport {
                task_id: task_id.to_string(),
                total_checkpoints: total,
                incomplete_before,
                backfilled_count: 0,
                incomplete_after: incomplete_before,
                dry_run,
                error: None,
            });
        }

        let raw_output = if self.config.provider_mode == "fake" {
            let synthetic = synthesize_fake_backfills_for_incomplete(&snap.checkpoints);
            json!({ "checkpointBackfills": synthetic }).to_string()
        } else {
            let (endpoint, _pid, _key_id) =
                crate::provider_router::resolve_live_task_endpoint_via_chip(self, &snap)
                    .await
                    .map_err(|e| RetryError {
                        code: "checkpoint.backfill_provider".into(),
                        message: e,
                        retryable: true,
                    })?;
            let prompt = build_batch_three_tier_backfill_instruction(
                &snap.title,
                &snap.directive,
                &snap.checkpoints,
            );
            let req = ModelRequest {
                endpoint,
                messages: vec![
                    ModelMessage {
                        role: MessageRole::System,
                        content: "你是 HumanAgent Checkpoint 三段式补齐器。请严格只输出合法 JSON 对象，严禁调用工具。".into(),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    },
                    ModelMessage {
                        role: MessageRole::User,
                        content: prompt,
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
            let mut stream_err: Option<String> = None;
            let call_fut = codec.invoke(&self.client, &req, |evt| match evt {
                ModelEvent::TextDelta { delta } => out_text.push_str(&delta),
                ModelEvent::Error { message, .. } => {
                    if stream_err.is_none() {
                        stream_err = Some(message);
                    }
                }
                _ => {}
            });
            let timeout = std::time::Duration::from_secs(BACKFILL_TIMEOUT_SECS);
            if tokio::time::timeout(timeout, call_fut).await.is_err() {
                return Err(RetryError {
                    code: "checkpoint.backfill_timeout".into(),
                    message: "三段式批量补齐请求超时".into(),
                    retryable: true,
                });
            }
            if let Some(err) = stream_err {
                return Err(RetryError {
                    code: "checkpoint.backfill_model_error".into(),
                    message: err,
                    retryable: true,
                });
            }
            out_text
        };

        let parsed = parse_structured_checkpoint_summary(&raw_output).ok_or_else(|| RetryError {
            code: "checkpoint.backfill_parse".into(),
            message: "模型未返回合法的三段式补齐 JSON".into(),
            retryable: true,
        })?;
        let backfilled_count = self.apply_three_tier_checkpoint_backfills(
            task_id,
            &snap.checkpoints,
            &parsed.checkpoint_backfills,
        )?;
        let incomplete_after = self
            .store
            .rebuild_task_snapshot(task_id)
            .map(|rebuilt| collect_incomplete_three_tier_checkpoints(&rebuilt.checkpoints).len())
            .unwrap_or(incomplete_before.saturating_sub(backfilled_count));

        Ok(BackfillTaskReport {
            task_id: task_id.to_string(),
            total_checkpoints: total,
            incomplete_before,
            backfilled_count,
            incomplete_after,
            dry_run: false,
            error: None,
        })
    }

    /// Runs the real semantic compaction executor for a task (including full-checkpoint 3-tier
    /// audit prompt and batch `checkpoint.edited` backfill).
    pub async fn run_semantic_compaction_three_tier(
        self: &Arc<Self>,
        task_id: &str,
    ) -> Result<CheckpointData, RetryError> {
        self.run_semantic_compaction_for_task(
            task_id,
            ha_operators::checkpoint_op::CompactionLifecycleTrigger::AgentSave,
            None,
            None,
            None,
            &[],
            None,
        )
        .await
    }

    /// Scans all known tasks in the scheduler/runtime store and batch-backfills every task
    /// that has incomplete 3-tier checkpoints.
    pub async fn backfill_all_tasks_three_tier_checkpoints(
        self: &Arc<Self>,
        dry_run: bool,
    ) -> Vec<BackfillTaskReport> {
        let mut task_ids: Vec<String> = self
            .read_scheduler()
            .tasks
            .keys()
            .cloned()
            .collect();
        task_ids.sort();
        let mut reports = Vec::new();
        for tid in task_ids {
            match self.backfill_task_three_tier_checkpoints(&tid, dry_run).await {
                Ok(report) => {
                    if report.incomplete_before > 0 {
                        reports.push(report);
                    }
                }
                Err(err) => reports.push(BackfillTaskReport {
                    task_id: tid,
                    total_checkpoints: 0,
                    incomplete_before: 0,
                    backfilled_count: 0,
                    incomplete_after: 0,
                    dry_run,
                    error: Some(err.message),
                }),
            }
        }
        reports
    }
}
