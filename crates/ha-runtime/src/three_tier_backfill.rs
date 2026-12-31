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

const BACKFILL_TIMEOUT_SECS: u64 = 180;
const BACKFILL_CHUNK_SIZE: usize = 2;

/// Canonical scope predicate for batch 3-tier checkpoint backfill:
/// only online (non-archived, non-terminal, non-closed) interactive root agents
/// (`:explicit`, `global:ceo`, `:tech_master`, and not a subagent).
pub(crate) fn is_online_interactive_backfill_target(snap: &ha_types::TaskSnapshot) -> bool {
    !snap.archived
        && !snap.status.is_terminal()
        && snap.stage != Some(ha_types::TaskStage::Closed)
        && snap.subagent_role.is_none()
        && snap
            .agent_key
            .as_deref()
            .is_some_and(crate::session_task_tags::is_interactive_role)
}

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
    let audit = audit_checkpoint_three_tier(ckpt);
    let raw_title = ckpt.title.trim();
    let title = if audit.has_minimal_title && raw_title.chars().count() <= 50 {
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

    async fn invoke_backfill_prompt_with_endpoint(
        &self,
        task_id: &str,
        snap: &ha_types::TaskSnapshot,
        endpoint: ha_types::ModelEndpointConfig,
        prompt: &str,
    ) -> Result<String, RetryError> {
        let mut kv = self.build_preserved_kv_prefix_for_task(task_id, snap, None);
        kv.messages.push(ModelMessage {
            role: MessageRole::User,
            content: format!(
                "[三段式补齐指令] 你是 HumanAgent Checkpoint 三段式补齐器（复用当前会话上下文前缀以保持 KV-Cache 命中率）。请严格只输出合法 JSON 对象，严禁调用工具。\n\n{prompt}"
            ),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        });
        let req = ModelRequest {
            endpoint,
            messages: kv.messages,
            tools: kv.tools,
            stream: true,
            cache_key: kv.cache_key,
            session_id: kv.session_id,
            conversation_id: kv.conversation_id,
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
        Ok(out_text)
    }

    async fn invoke_backfill_chunk(
        &self,
        task_id: &str,
        snap: &ha_types::TaskSnapshot,
        prompt: &str,
    ) -> Result<String, RetryError> {
        let primary = crate::provider_router::resolve_live_task_endpoint_via_chip(self, snap).await;
        let (primary_key, primary_err) = match primary {
            Ok((endpoint, pid, _key_id)) => {
                let key = (pid, endpoint.base_url.clone(), endpoint.model.clone());
                match self
                    .invoke_backfill_prompt_with_endpoint(task_id, snap, endpoint, prompt)
                    .await
                {
                    Ok(out) => return Ok(out),
                    Err(err) if err.code == "checkpoint.backfill_timeout" => return Err(err),
                    Err(err) if err.code == "checkpoint.backfill_model_error" => {
                        (Some(key), err)
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(e) => (
                None,
                RetryError {
                    code: "checkpoint.backfill_provider".into(),
                    message: e,
                    retryable: true,
                },
            ),
        };

        // Primary provider failed to resolve or hit a non-timeout transport/model error:
        // try the runtime's default intake provider once if it points to a different endpoint.
        let fallback_admitted = crate::provider_router::admit_provider_select(
            self,
            ha_types::ProviderSelectMode::Intake,
            (None, snap.agent_key.as_deref()),
            (None, None),
            (true, true, false),
        );
        let Ok(admitted) = fallback_admitted else {
            return Err(primary_err);
        };
        let Ok((fb_endpoint, fb_pid, _fb_key_id)) =
            crate::provider_router::materialize_admitted_endpoint(self, &admitted).await
        else {
            return Err(primary_err);
        };
        let fb_key = (fb_pid, fb_endpoint.base_url.clone(), fb_endpoint.model.clone());
        if primary_key.as_ref() == Some(&fb_key) {
            return Err(primary_err);
        }
        self.invoke_backfill_prompt_with_endpoint(task_id, snap, fb_endpoint, prompt)
            .await
    }

    /// Scans one existing task for incomplete 3-tier checkpoints, processes incomplete items in
    /// bounded chunks, and batch-commits generated 3-tier fields via WAL.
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
        let incomplete_list: Vec<CheckpointData> =
            collect_incomplete_three_tier_checkpoints(&snap.checkpoints)
                .into_iter()
                .cloned()
                .collect();
        let incomplete_before = incomplete_list.len();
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

        let mut backfilled_count = 0usize;
        for chunk in incomplete_list.chunks(BACKFILL_CHUNK_SIZE) {
            let raw_output = if self.config.provider_mode == "fake" {
                let synthetic = synthesize_fake_backfills_for_incomplete(chunk);
                json!({ "checkpointBackfills": synthetic }).to_string()
            } else {
                let prompt = build_batch_three_tier_backfill_instruction(
                    &snap.title,
                    &snap.directive,
                    chunk,
                );
                self.invoke_backfill_chunk(task_id, &snap, &prompt).await?
            };

            let parsed =
                parse_structured_checkpoint_summary(&raw_output).ok_or_else(|| RetryError {
                    code: "checkpoint.backfill_parse".into(),
                    message: "模型未返回合法的三段式补齐 JSON".into(),
                    retryable: true,
                })?;
            backfilled_count += self.apply_three_tier_checkpoint_backfills(
                task_id,
                chunk,
                &parsed.checkpoint_backfills,
            )?;
        }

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

    /// Scans only online interactive root tasks (`:explicit` / `global:ceo` / `:tech_master`,
    /// non-archived, non-terminal, non-closed, non-subagent) and batch-backfills those with
    /// incomplete 3-tier checkpoints.
    pub async fn backfill_all_tasks_three_tier_checkpoints(
        self: &Arc<Self>,
        dry_run: bool,
    ) -> Vec<BackfillTaskReport> {
        let mut task_ids: Vec<String> = self
            .read_scheduler()
            .tasks
            .iter()
            .filter(|(_, snap)| is_online_interactive_backfill_target(snap))
            .map(|(tid, _)| tid.clone())
            .collect();
        task_ids.sort();
        let mut reports = Vec::new();
        for tid in task_ids {
            let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) else {
                continue;
            };
            if !is_online_interactive_backfill_target(&rebuilt) {
                continue;
            }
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
