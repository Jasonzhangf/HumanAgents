use std::sync::Arc;
use super::*;
use crate::CreateTrustLevel;
use ha_operators::memory_lifecycle_op::{
    lookup_memory_persona_role_policy, strip_marked_markdown_block,
    upsert_marked_markdown_bullet,
};
use ha_operators::subjects::s8_memory_approval_plan::{
    build_completed_memory_review_advice_pure, build_daily_project_memory_audit_plan_pure,
    build_memory_proposal_entry_pure, build_user_correction_memory_analysis_plan_pure,
    UserCorrectionMemoryAnalysisInput,
    canonical_memory_audit_agent_key, clip_markdown_chars_pure, compose_explicit_persona_and_user_prompt_pure,
    evaluate_memory_audit_project_change_gate, evaluate_memory_audit_trigger_mode,
    format_memory_index_catalog_pure, plan_complete_memory_independent_review_pure,
    plan_memory_independent_review_pure, plan_revise_pending_memory_pure,
    s8_memory_curation_activation_plan, s8_pending_memory_projection_plan,
    MemoryAuditDispatchDecision, MemoryAuditProjectChangeDecision,
    MemoryCurationActivationContext, MemoryCurationActivationPlan,
    MemoryCurationActivationRequest, PendingMemoryProjectionContext, PendingMemoryProjectionMode,
    PendingMemoryProjectionOutput, PendingMemoryProjectionRequest,
    DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectAuditWatermark {
    pub head_sha: Option<String>,
    #[serde(default, alias = "dirtyFingerprint")]
    pub dirty_status: String,
    pub audited_at: String,
}
use pipeline_runtime::operators::parse_gate;

static MEMORY_MARKDOWN_WRITE_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();

/// Serializes read-modify-write updates of memory markdown documents inside the daemon.
/// The append-only journals (pending/stream) are independently lock-safe; these
/// human-edited docs are whole-file replacements and otherwise suffer last-write-wins loss.
fn with_memory_markdown_write_lock<T>(f: impl FnOnce() -> T) -> T {
    let lock = MEMORY_MARKDOWN_WRITE_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let out = f();
    drop(guard);
    out
}

fn audit_watermarks_table(
    data_root: &std::path::Path,
) -> ha_store::TypedStateTable<BTreeMap<String, ProjectAuditWatermark>> {
    ha_store::TypedStateTable::new(data_root.join("memory").join("audit-watermarks.json"))
}

fn load_audit_watermarks(
    data_root: &std::path::Path,
) -> BTreeMap<String, ProjectAuditWatermark> {
    match audit_watermarks_table(data_root).read_or_default() {
        Ok(map) => map,
        Err(err) => {
            eprintln!("[memory][watermark] read failed: {err}");
            BTreeMap::new()
        }
    }
}

fn inspect_project_git_changes_for_memory_audit(
    cwd: Option<&str>,
    prev: Option<&ProjectAuditWatermark>,
) -> (bool, Option<String>, Option<ProjectAuditWatermark>) {
    let Some(cwd_str) = parse_gate::first_non_empty(&[cwd.as_deref()]) else {
        return (false, None, None);
    };
    let cwd_path = std::path::Path::new(cwd_str);
    let is_git = std::process::Command::new("git")
        .args(["-C", cwd_str, "rev-parse", "--is-inside-work-tree"])
        .output()
        .ok()
        .is_some_and(|o| o.status.success());
    if !is_git || !cwd_path.is_dir() {
        return (false, None, None);
    }

    let head_sha = std::process::Command::new("git")
        .args([
            "-C",
            cwd_str,
            "-c",
            "core.fsmonitor=false",
            "rev-parse",
            "HEAD",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let porcelain = std::process::Command::new("git")
        .args([
            "-C",
            cwd_str,
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "status",
            "--porcelain=v1",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();

    let current = ProjectAuditWatermark {
        head_sha: head_sha.clone(),
        dirty_status: porcelain.clone(),
        audited_at: chrono::Utc::now().to_rfc3339(),
    };

    let git_has_changes = match prev {
        None => head_sha.is_some() || !porcelain.is_empty(),
        Some(p) => p.head_sha != head_sha || p.dirty_status != porcelain,
    };

    let mut diff_sections = Vec::new();
    if let (Some(old_head), Some(new_head)) = (prev.and_then(|p| p.head_sha.as_deref()), head_sha.as_deref()) {
        if old_head != new_head {
            if let Ok(out) = std::process::Command::new("git")
                .args([
                    "-C",
                    cwd_str,
                    "-c",
                    "core.fsmonitor=false",
                    "diff",
                    "--stat",
                    &format!("{old_head}..{new_head}"),
                ])
                .output()
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !s.is_empty() {
                        diff_sections.push(format!("Commits {old_head}..{new_head}:\n{s}"));
                    }
                }
            }
        }
    } else if prev.is_none() {
        if let Ok(out) = std::process::Command::new("git")
            .args([
                "-C",
                cwd_str,
                "-c",
                "core.fsmonitor=false",
                "log",
                "-n",
                "5",
                "--oneline",
            ])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    diff_sections.push(format!("Recent commits:\n{s}"));
                }
            }
        }
    }
    if !porcelain.is_empty() {
        let clipped: String = porcelain.chars().take(800).collect();
        diff_sections.push(format!("Working tree status:\n{clipped}"));
    }
    let summary = if diff_sections.is_empty() {
        None
    } else {
        Some(diff_sections.join("\n\n").chars().take(1500).collect())
    };
    (git_has_changes, summary, Some(current))
}

fn sanitize_audit_project_display_name(raw_name: &str, proj_id: &str) -> String {
    let trimmed = raw_name.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("[每日记忆审计")
        || trimmed.starts_with("每日记忆审计完成")
        || trimmed.chars().count() > 40
    {
        proj_id.to_string()
    } else {
        trimmed.to_string()
    }
}

impl KernelRuntime {

    pub fn propose_memory_for_approval(
        &self,
        scope: MemoryTargetScope,
        project_id: Option<&str>,
        task_id: Option<&str>,
        title: &str,
        content: &str,
    ) -> Result<MemoryEntry, String> {
        let (effective_scope, effective_proj) =
            self.resolve_memory_scope_and_project(scope, project_id, task_id, title, content)?;
        let target_path = self.memory_target_file(&effective_scope, Some(&effective_proj));
        let creator_id = task_id
            .and_then(|tid| self.get_task(tid))
            .and_then(|t| t.snapshot.creator_id);
        let entry = build_memory_proposal_entry_pure(
            (
                format!("mem-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                effective_scope,
                effective_proj,
            ),
            (task_id, creator_id.as_deref()),
            (title, content),
            target_path.display().to_string(),
            chrono::Utc::now().to_rfc3339(),
        );
        let pending_path = self.config.data_root.join("memory").join("pending.jsonl");
        let value = serde_json::to_value(&entry)
            .map_err(|e| format!("记忆提案序列化失败 {}: {e}", entry.id))?;
        let Value::Object(map) = value else {
            return Err(format!("记忆提案序列化结果不是对象 {}", entry.id));
        };
        let m: BTreeMap<String, Value> = map.into_iter().collect();
        self.store
            .append(&pending_path, "memory.pending", m)
            .map_err(|e| format!("记忆提案持久化失败 {}: {e}", entry.id))?;
        Ok(entry)
    }

    pub fn run_daily_midnight_consolidation(&self) -> Option<MemoryEntry> {
        self.cleanup_expired_playground_tmp();
        self.expire_and_compact_pending_memories(chrono::Utc::now());
        drop(self.record_periodic_host_resource_summary("midnight_consolidation"));
        None
    }

    /// Expires stale `>7d` pending memory proposals and compacts `memory/pending.jsonl`
    /// so settled/removed rows do not accumulate unboundedly across days.
    pub fn expire_and_compact_pending_memories(
        &self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> (usize, usize) {
        use ha_operators::memory_lifecycle_op::fold_pending_memory_journal;

        let mut expired_count = 0usize;
        for m in self.list_active_memories(None) {
            if m.approved || m.status != ha_types::MemoryApprovalStatus::Pending {
                continue;
            }
            let is_stale = chrono::DateTime::parse_from_rfc3339(&m.created_at)
                .ok()
                .is_some_and(|dt| now.signed_duration_since(dt.with_timezone(&chrono::Utc)).num_days() >= 7);
            if is_stale && self.settle_memory_via_chip_with_actor(&m.id, false, false, true).is_ok()
            {
                expired_count += 1;
            }
        }

        let pending_path = self.config.data_root.join("memory").join("pending.jsonl");
        if !pending_path.exists() {
            return (expired_count, 0);
        }
        let entries = self.store.replay(&pending_path);
        let orig_len = entries.len();
        if orig_len == 0 {
            return (expired_count, 0);
        }
        let proj = fold_pending_memory_journal(entries.clone());
        let unreflected_removed: std::collections::HashSet<&str> = proj
            .tracked_removed_ids_ordered
            .iter()
            .filter(|id| !proj.reflected_ids_set.contains(*id))
            .map(String::as_str)
            .collect();
        let mut latest_pending_seq: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        let mut latest_reviewed_seq: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        let mut first_approved_seq: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        let mut first_tracked_removed_seq: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();

        for e in &entries {
            match ha_operators::runtime_wire_op::parse_pending_memory_journal_kind(e.kind.as_str())
            {
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Pending) => {
                    if let Some(id) = e.data.get("id").and_then(Value::as_str) {
                        latest_pending_seq.insert(id.to_string(), e.seq);
                    }
                }
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Reviewed) => {
                    if let Some(id) = e.data.get("id").and_then(Value::as_str) {
                        latest_reviewed_seq.insert(id.to_string(), e.seq);
                    }
                }
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Approved) => {
                    if let Some(id) = e.data.get("id").and_then(Value::as_str) {
                        first_approved_seq.entry(id.to_string()).or_insert(e.seq);
                    }
                }
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Removed) => {
                    if let Some(id) = e.data.get("id").and_then(Value::as_str) {
                        if e.data.get("trackReflection").and_then(Value::as_bool) == Some(true) {
                            first_tracked_removed_seq
                                .entry(id.to_string())
                                .or_insert(e.seq);
                        }
                    }
                }
                None => {}
            }
        }

        let mut kept: Vec<ha_types::JournalEntry> = Vec::with_capacity(orig_len);
        for mut e in entries {
            let keep = match ha_operators::runtime_wire_op::parse_pending_memory_journal_kind(
                e.kind.as_str(),
            ) {
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Pending) => {
                    e.data.get("id").and_then(Value::as_str).is_some_and(|id| {
                        latest_pending_seq.get(id) == Some(&e.seq)
                            && (!proj.removed_ids_set.contains(id)
                                || unreflected_removed.contains(id))
                    })
                }
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Reviewed) => {
                    e.data.get("id").and_then(Value::as_str).is_some_and(|id| {
                        !proj.removed_ids_set.contains(id)
                            && latest_reviewed_seq.get(id) == Some(&e.seq)
                    })
                }
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Approved) => {
                    e.data.get("id").and_then(Value::as_str).is_some_and(|id| {
                        !proj.removed_ids_set.contains(id)
                            && first_approved_seq.get(id) == Some(&e.seq)
                    })
                }
                Some(ha_operators::runtime_wire_op::PendingMemoryJournalKind::Removed) => {
                    e.data.get("id").and_then(Value::as_str).is_some_and(|id| {
                        unreflected_removed.contains(id)
                            && first_tracked_removed_seq.get(id) == Some(&e.seq)
                    })
                }
                None => false,
            };
            if keep {
                e.seq = (kept.len() + 1) as u64;
                kept.push(e);
            }
        }

        let pruned = orig_len.saturating_sub(kept.len());
        if pruned > 0 {
            let mut out = String::new();
            for entry in &kept {
                if let Ok(line) = serde_json::to_string(entry) {
                    out.push_str(&line);
                    out.push('\n');
                }
            }
            if let Err(err) = ha_store::write_file_atomic(&pending_path, &out) {
                eprintln!(
                    "[ha-runtime][memory] compact pending.jsonl {} failed: {err}",
                    pending_path.display()
                );
                return (expired_count, 0);
            }
        }
        (expired_count, pruned)
    }

    /// Reliable daily memory catch-up: safe to call on startup and after local date rollover.
    /// Every step is idempotent (backup/audit markers + pending-ledger watermark).
    pub fn run_daily_memory_catchup(self: &std::sync::Arc<Self>) {
        self.ensure_today_daily_backup();
        drop(self.run_daily_midnight_consolidation());
        drop(self.run_daily_memory_audit());
    }

    pub(crate) fn spawn_midnight_memory_consolidator(self: &std::sync::Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            // Give boot recovery and foreground traffic a short settling window before the
            // startup catch-up sweep; cross-day rollover is then observed every 5 minutes.
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let mut last_maintenance_day = String::new();
            loop {
                let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                let day_changed = last_maintenance_day != today;
                let rt_bg = std::sync::Arc::clone(&rt);
                let sweep = tokio::task::spawn_blocking(move || {
                    if day_changed {
                        rt_bg.run_daily_memory_catchup();
                    }
                    // Rejected proposals must not depend on the 45s in-process debounce alone:
                    // retry every tick until a task is actually dispatched and watermarked.
                    drop(rt_bg.trigger_rejection_habit_reflection());
                })
                .await;
                match sweep {
                    Ok(()) => {
                        if day_changed {
                            last_maintenance_day = today;
                        }
                    }
                    Err(err) => {
                        eprintln!("[memory][consolidator] maintenance sweep failed: {err}");
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(300)).await;
            }
        });
    }

    pub fn schedule_post_close_background_hooks(
        self: &std::sync::Arc<Self>,
        closed: ha_types::TaskSnapshot,
        outcome: String,
    ) {
        let should_schedule_mem = !closed.is_memory_background()
            && matches!(
                evaluate_memory_audit_trigger_mode(self.memory_audit_trigger_mode(), false),
                Ok(MemoryAuditDispatchDecision::SchedulePerTaskBackground)
            );
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if should_schedule_mem {
                let rt_mem = std::sync::Arc::clone(self);
                let closed_clone = closed;
                let outcome_clone = outcome;
                handle.spawn_blocking(move || {
                    if !rt_mem.config.data_root.exists() {
                        return;
                    }
                    drop(rt_mem.activate_memory_agent_for_closed_task(&closed_clone, &outcome_clone));
                });
            }
        } else if should_schedule_mem {
            drop(self.activate_memory_agent_for_closed_task(&closed, &outcome));
        }
    }

    fn list_project_memory_docs_for_global_review(&self) -> Vec<PathBuf> {
        let dir = self.config.data_root.join("memory").join("projects");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("md")
            })
            .collect();
        files.sort();
        files
    }

    pub fn run_daily_memory_audit(self: &std::sync::Arc<Self>) -> Vec<String> {
        drop(self.migrate_legacy_project_memory_artifacts());
        if !matches!(
            evaluate_memory_audit_trigger_mode(self.memory_audit_trigger_mode(), true),
            Ok(MemoryAuditDispatchDecision::ScheduleDailyProjectWide)
        ) {
            return Vec::new();
        }
        let day_key = chrono::Local::now().format("%Y-%m-%d").to_string();
        let mut projects: Vec<(String, String, Option<String>)> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        for ws in self.list_workspaces().workspaces {
            for proj in ws.projects {
                if seen_ids.insert(proj.id.clone()) {
                    let cwd = if proj.cwd.trim().is_empty() {
                        self.find_project_cwd(&proj.id)
                    } else {
                        Some(proj.cwd)
                    };
                    projects.push((proj.id, proj.name, cwd));
                }
            }
        }
        if seen_ids.insert(DEFAULT_GLOBAL_PROJECT_ID.to_string()) {
            projects.push((
                DEFAULT_GLOBAL_PROJECT_ID.to_string(),
                "Global".to_string(),
                self.find_project_cwd(DEFAULT_GLOBAL_PROJECT_ID),
            ));
        }

        let watermarks = load_audit_watermarks(&self.config.data_root);
        let global_project_memory_files = self.list_project_memory_docs_for_global_review();
        let mut created_ids = Vec::new();
        for (proj_id, raw_proj_name, cwd) in projects {
            let proj_name = sanitize_audit_project_display_name(&raw_proj_name, &proj_id);
            let marker = format!("[每日记忆审计:{day_key}]");
            let (already_audited_today, stale_queued_ids, recent_closed_summaries, unscanned_source_ids) = {
                let st = self.read_scheduler();
                let already_audited_today = st.tasks.values().any(|t| {
                    !t.archived
                        && t.project_id.as_deref() == Some(proj_id.as_str())
                        && t.title.starts_with(&marker)
                });
                if already_audited_today {
                    (true, Vec::new(), Vec::new(), Vec::new())
                } else {
                    let stale_ids: Vec<String> = st
                        .tasks
                        .values()
                        .filter(|t| {
                            !t.archived
                                && t.task_category == ha_types::TaskCategory::MemoryAudit
                                && t.project_id.as_deref() == Some(proj_id.as_str())
                                && t.stage != Some(ha_types::TaskStage::Closed)
                                && t.title.starts_with("[每日记忆审计:")
                                && !t.title.starts_with(&marker)
                                && matches!(
                                    t.status,
                                    ha_types::TaskStatus::Created | ha_types::TaskStatus::Queued
                                )
                        })
                        .map(|t| t.task_id.clone())
                        .collect();
                    let mut closed_tasks: Vec<&ha_types::TaskSnapshot> = st
                        .tasks
                        .values()
                        .filter(|t| {
                            !t.archived
                                && !t.skips_memory_curation()
                                && t.project_id.as_deref() == Some(proj_id.as_str())
                                && t.stage == Some(ha_types::TaskStage::Closed)
                                && t.parent_task_id.is_none()
                                && t.memory_scanned_at.is_none()
                        })
                        .map(|v| v.as_ref())
                        .collect();
                    closed_tasks.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                    let source_ids: Vec<String> = closed_tasks
                        .iter()
                        .map(|t| t.task_id.clone())
                        .collect();
                    let summaries: Vec<String> = closed_tasks
                        .into_iter()
                        .map(|t| {
                            let title: String = t.title.chars().take(160).collect();
                            format!("- {}: {} ({:?})", t.task_id, title, t.status)
                        })
                        .collect();
                    (false, stale_ids, summaries, source_ids)
                }
            };
            if already_audited_today {
                continue;
            }
            for stale_id in stale_queued_ids {
                let mut close_data = BTreeMap::new();
                close_data.insert("outcome".into(), Value::String("superseded".into()));
                close_data.insert(
                    "closedBy".into(),
                    Value::String("framework-memory-auditor".into()),
                );
                close_data.insert(
                    "summary".into(),
                    Value::String("已被新一轮每日记忆审计取代".into()),
                );
                if let Err(err) = self.store.append(
                    &self.store.journal_path(&stale_id),
                    "task.closed",
                    close_data,
                ) {
                    eprintln!("[memory][daily] failed to supersede stale audit {stale_id}: {err}");
                    continue;
                }
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(&stale_id) {
                    self.write_scheduler()
                        .tasks
                        .insert(stale_id, Arc::new(rebuilt));
                }
            }
            let stream_path = self.stream_memory_path(&proj_id);
            let since_ts = watermarks
                .get(&proj_id)
                .map(|w| w.audited_at.as_str())
                .filter(|s| !s.trim().is_empty());
            // Daily audit must consume the complete since-watermark delta, not a fixed tail.
            // The stream is append-only and project-scoped, so replaying it keeps the audit
            // boundary deterministic across high-concurrency task bursts.
            let stream_entries = self.store.replay(&stream_path);
            let stream_delta_lines: Vec<String> = stream_entries
                .into_iter()
                .filter(|e| since_ts.is_none_or(|ts| e.ts.as_str() > ts))
                .map(|e| {
                    let title = e
                        .data
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("无标题");
                    let summary = e
                        .data
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let clipped: String = summary.chars().take(120).collect();
                    format!("- [{}] {}: {}", e.ts, title, clipped.replace('\n', " "))
                })
                .collect();
            let (git_has_changes, git_diff_summary, _) =
                inspect_project_git_changes_for_memory_audit(cwd.as_deref(), watermarks.get(&proj_id));
            let since_chat_ts = watermarks
                .get(&proj_id)
                .map(|w| w.audited_at.as_str())
                .filter(|s| !s.trim().is_empty());
            let recent_user_signals = self.recent_user_conversation_signals_since(
                Some(&proj_id),
                12,
                since_chat_ts,
            );
            let global_review_due = ha_types::is_global_project(&proj_id)
                && !global_project_memory_files.is_empty();
            if !matches!(
                evaluate_memory_audit_project_change_gate(
                    git_has_changes,
                    !unscanned_source_ids.is_empty()
                        || !stream_delta_lines.is_empty()
                        || !recent_user_signals.is_empty()
                        || global_review_due,
                ),
                Ok(MemoryAuditProjectChangeDecision::RunAudit)
            ) {
                continue;
            }
            let mut plan = build_daily_project_memory_audit_plan_pure(
                &proj_id,
                &proj_name,
                &day_key,
                &recent_closed_summaries,
                cwd.as_deref(),
                git_diff_summary.as_deref(),
                &recent_user_signals,
            );
            if !stream_delta_lines.is_empty() {
                let preview = stream_delta_lines.join("\n");
                plan.directive.push_str(&format!(
                    "\n\n增量流式记忆（`{}`，本次新增 {} 条，按审计水位全量列出）：\n{preview}",
                    stream_path.display(),
                    stream_delta_lines.len()
                ));
            }
            plan.directive.push_str(
                "\n\n存量卫生维护：检查 `memory/projects/` 与 `memory/global-memory.md` 中是否存在重复、冲突或过期条目，并在结论中标注待清理/合并项。",
            );
            if global_review_due {
                let project_memory_listing = global_project_memory_files
                    .iter()
                    .map(|path| format!("- `{}`", path.display()))
                    .collect::<Vec<_>>()
                    .join("\n");
                let global_memory_doc = self
                    .config
                    .data_root
                    .join("memory")
                    .join("global-memory.md");
                let user_preferences_doc = self
                    .config
                    .data_root
                    .join("memory")
                    .join("user-preferences.md");
                plan.directive.push_str(&format!(
                    "\n\n[CEO 每日全局记忆提炼（必做）]\n请每天逐个审阅以下项目记忆文件：\n{project_memory_listing}\n\n对照全局记忆文档 `{}` 与用户偏好文档 `{}`，先用 `read_file` 读取项目记忆全文，再提取其中**真正跨项目可复用**的重要规则、用户长期偏好、架构不变量或全局协作约束：\n- 将提炼出的全局规则通过 `memory.propose_approval(scope=\"global_memory\", title=\"...\", content=\"...\")` 提交（必要时说明替代哪条旧全局规则）；\n- 用户长期偏好通过 `memory.propose_approval(scope=\"user_preference\", ...)` 提交；\n- 只属于单一项目的细节必须保留在项目记忆中，严禁提升为全局记忆；\n- 即使今天没有 git diff，也必须完成本次项目记忆巡检，并在 `turn.end` 中说明审阅了哪些项目记忆、提炼/跳过了什么、提交了哪些全局提案。",
                    global_memory_doc.display(),
                    user_preferences_doc.display(),
                ));
            }
            if let Ok(created) = self.create_task(
                crate::TaskCreateInput {
                    title: plan.task_title,
                    directive: plan.directive,
                    project_id: Some(plan.project_id),
                    parent_task_id: None,
                    dispatch_purpose: Some(plan.dispatch_purpose),
                    initial_owner: Some(plan.memory_agent_key.clone()),
                    agent_key: Some(plan.memory_agent_key),
                    task_category: Some(ha_types::TaskCategory::MemoryAudit),
                    memory_audit_source_task_ids: unscanned_source_ids,
                    workspace_cwd: plan.workspace_cwd,
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            ) {
                created_ids.push(created.snapshot.task_id);
            }
        }
        if !created_ids.is_empty() {
            self.drain_queue();
        }
        created_ids
    }

    /// Stamps `task.memory_scanned` on all source tasks covered by a completed `MemoryAudit`
    /// task and updates the project's git-diff audit watermark on disk.
    pub fn record_completed_memory_audit_watermarks(
        &self,
        audit_snap: &ha_types::TaskSnapshot,
    ) {
        let scanned_at = chrono::Utc::now().to_rfc3339();
        for src_id in &audit_snap.memory_audit_source_task_ids {
            if !self.read_scheduler().tasks.contains_key(src_id) {
                continue;
            }
            let mut m = BTreeMap::new();
            m.insert("scannedAt".into(), Value::String(scanned_at.clone()));
            m.insert(
                "auditTaskId".into(),
                Value::String(audit_snap.task_id.clone()),
            );
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(src_id), "task.memory_scanned", m)
            {
                eprintln!("[memory] append task.memory_scanned failed src={src_id}: {err}");
                continue;
            }
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(src_id) {
                self.write_scheduler().tasks.insert(src_id.clone(), Arc::new(rebuilt));
            }
        }

        if let Some(proj_id) = audit_snap
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let cwd = audit_snap
                .workspace_cwd
                .clone()
                .or_else(|| self.find_project_cwd(proj_id));
            let (_, _, next_wm) = inspect_project_git_changes_for_memory_audit(cwd.as_deref(), None);
            let wm = next_wm.unwrap_or_else(|| ProjectAuditWatermark {
                head_sha: None,
                dirty_status: String::new(),
                audited_at: scanned_at.clone(),
            });
            if let Err(err) = audit_watermarks_table(&self.config.data_root).update(|map| {
                map.insert(proj_id.to_string(), wm);
                Ok(())
            }) {
                eprintln!("[memory][watermark] update failed: {err}");
            }
        }
    }

    pub fn activate_memory_agent_for_closed_task(
        self: &std::sync::Arc<Self>,
        closed: &ha_types::TaskSnapshot,
        outcome: &str,
    ) -> Option<String> {
        let proj_id = closed
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let memory_agent_key = canonical_memory_audit_agent_key();
        let resolved_cwd = closed
            .workspace_cwd
            .clone()
            .or_else(|| self.find_project_cwd(proj_id));
        let user_signals = self.recent_user_conversation_signals_since(
            Some(proj_id),
            8,
            Some(closed.created_at.as_str()),
        );

        let plan = {
            let st = self.read_scheduler();
            let memory_queue_count = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(ha_types::TaskStage::Closed)
                        && t.agent_key.as_deref() == Some(memory_agent_key.as_str())
                        && matches!(
                            Self::effective_task_status_in_state(&st, t),
                            ha_types::TaskStatus::Running
                                | ha_types::TaskStatus::Queued
                                | ha_types::TaskStatus::Created
                        )
                })
                .count();
            let memory_queue_saturated = memory_queue_count >= 32;
            let ctx = MemoryCurationActivationContext {
                policy: &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
                closed,
                outcome,
                existing_tasks: &st.tasks,
                resolved_cwd: resolved_cwd.as_deref(),
                user_signals: &user_signals,
            };
            let res = s8_memory_curation_activation_plan().run(
                &ctx,
                MemoryCurationActivationRequest {
                    memory_agent_busy: memory_queue_saturated,
                },
            );
            res
        }
        .ok()?;

        match plan {
            MemoryCurationActivationPlan::Skip => None,
            MemoryCurationActivationPlan::EnqueueOnly { inbox } => {
                self.enqueue_memory_audit_inbox(inbox);
                None
            }
            MemoryCurationActivationPlan::EnqueueAndCreateTask {
                inbox,
                task_title,
                directive,
                project_id,
                memory_agent_key,
                dispatch_purpose,
                workspace_cwd,
            } => {
                self.enqueue_memory_audit_inbox(inbox);
                let created = self
                    .create_task(
                        crate::TaskCreateInput {
                            title: task_title,
                            directive,
                            project_id: Some(project_id),
                            parent_task_id: None,
                            dispatch_purpose: Some(dispatch_purpose),
                            initial_owner: Some(memory_agent_key.clone()),
                            agent_key: Some(memory_agent_key),
                            task_category: Some(ha_types::TaskCategory::MemoryAudit),
                            memory_audit_source_task_ids: vec![closed.task_id.clone()],
                            workspace_cwd,
                            ..Default::default()
                        },
                        true,
                        CreateTrustLevel::Internal,
                    )
                    .ok()?;
                Some(created.snapshot.task_id)
            }
        }
    }

    /// Event-driven on-demand wakeup for `global:memory` when a user-facing response sets
    /// `needsUserCorrection=true` (1) upon user anger, dissatisfaction, correction, or praise.
    /// Runs regardless of `MemoryAuditTriggerMode` (`Daily` or `PerTask`) and deduplicates
    /// against an already-active `user_correction:` analysis task for the same `source_task`.
    pub fn trigger_user_correction_memory_analysis(
        self: &std::sync::Arc<Self>,
        source_task: &ha_types::TaskSnapshot,
        holder: &str,
        trigger_tool: &str,
        agent_reply_excerpt: Option<&str>,
    ) -> Option<String> {
        if source_task.is_memory_background() {
            return None;
        }
        let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
        if !matches!(
            caller_role,
            ha_types::ConsoleAgentRole::Explicit
                | ha_types::ConsoleAgentRole::Ceo
                | ha_types::ConsoleAgentRole::TechMaster
        ) {
            return None;
        }
        let memory_agent_key = canonical_memory_audit_agent_key();
        let proj_id = source_task
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        self.revoke_project_learned_permissions_one_strike(
            proj_id,
            &format!("user_correction:{trigger_tool}"),
            Some(&source_task.task_id),
        );
        let now = chrono::Utc::now();
        let (memory_queue_count, active_same_project, recent_completed_same_source) = {
            let st = self.read_scheduler();
            let mut memory_queue_count = 0usize;
            let mut active_same_project: Option<(String, String)> = None;
            let mut recent_completed_same_source: Option<(String, String, String)> = None;
            for t in st.tasks.values() {
                if t.archived {
                    continue;
                }
                let eff_status = Self::effective_task_status_in_state(&st, t);
                let is_active = t.stage != Some(ha_types::TaskStage::Closed)
                    && matches!(
                        eff_status,
                        ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Created
                    );
                let is_user_correction = t.task_category == ha_types::TaskCategory::MemoryAudit
                    && t.dispatch_purpose.as_ref().is_some_and(|dp| {
                        dp.target_id
                            .as_deref()
                            .is_some_and(|id| id.starts_with("user_correction:"))
                    });
                if is_active {
                    if t.agent_key.as_deref() == Some(memory_agent_key.as_str()) {
                        memory_queue_count += 1;
                    }
                    let task_proj = t
                        .project_id
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                    if is_user_correction && task_proj == proj_id {
                        let replace = active_same_project
                            .as_ref()
                            .is_none_or(|(_, prev_upd)| t.updated_at > *prev_upd);
                        if replace {
                            active_same_project =
                                Some((t.task_id.clone(), t.updated_at.clone()));
                        }
                    }
                    continue;
                }
                let is_completed = t.stage == Some(ha_types::TaskStage::Closed)
                    || eff_status == ha_types::TaskStatus::Succeeded;
                if is_completed && is_user_correction {
                    let same_source = t.dispatch_purpose.as_ref().is_some_and(|dp| {
                        dp.source_task_id.as_deref() == Some(source_task.task_id.as_str())
                    });
                    if same_source {
                        let within_cooldown = chrono::DateTime::parse_from_rfc3339(&t.updated_at)
                            .ok()
                            .is_some_and(|dt| {
                                now.signed_duration_since(dt.with_timezone(&chrono::Utc))
                                    .num_seconds()
                                    < ha_operators::fsm::MEMORY_CORRECTION_COOLDOWN_SECS
                            });
                        if within_cooldown {
                            let replace = recent_completed_same_source
                                .as_ref()
                                .is_none_or(|(_, prev_upd, _)| t.updated_at > *prev_upd);
                            if replace {
                                recent_completed_same_source = Some((
                                    t.task_id.clone(),
                                    t.updated_at.clone(),
                                    t.created_at.clone(),
                                ));
                            }
                        }
                    }
                }
            }
            (
                memory_queue_count,
                active_same_project.map(|(id, _)| id),
                recent_completed_same_source.map(|(id, _, created_at)| (id, created_at)),
            )
        };
        let has_recent_completed_same_source = recent_completed_same_source
            .as_ref()
            .is_some_and(|(_, created_at)| {
                self.recent_user_conversation_signals_since(
                    Some(proj_id),
                    1,
                    Some(created_at.as_str()),
                )
                .is_empty()
            });
        let disposition = ha_operators::fsm::evaluate_memory_correction_coalesce(
            active_same_project.is_some(),
            has_recent_completed_same_source,
            memory_queue_count >= ha_operators::fsm::MAX_MEMORY_CORRECTION_QUEUE,
        );
        match disposition {
            ha_operators::fsm::MemoryCorrectionCoalesceDisposition::CoalesceIntoExisting => {
                let existing_tid = active_same_project.expect("active_same_project present");
                let dedupe_id = format!(
                    "mem-coalesce:{proj_id}:{}:{trigger_tool}",
                    source_task.task_id
                );
                let reply_note = agent_reply_excerpt
                    .map(|s| s.chars().take(240).collect::<String>())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!("\n回复摘录：{s}"))
                    .unwrap_or_default();
                let coalesce_text = format!(
                    "[合并追加 · 同项目用户情绪/纠偏信号]\n新增来源任务：{}\n触发节点：{holder} via `{trigger_tool}`{reply_note}\n请与当前复盘任务合并分析，避免重复建单或重复提出相同建议。",
                    source_task.task_id
                );
                if let Err(err) = self.store.with_task_journal(&existing_tid, |journal| {
                    let Some(latest) = journal.rebuild_task_snapshot(&existing_tid) else {
                        return Ok(());
                    };
                    if latest
                        .consumed_delivery_ids
                        .iter()
                        .any(|id| id == &dedupe_id)
                    {
                        return Ok(());
                    }
                    let mut inp = std::collections::BTreeMap::new();
                    inp.insert("text".into(), serde_json::Value::String(coalesce_text));
                    inp.insert("source".into(), serde_json::Value::String("memory_coalesce".into()));
                    inp.insert("isHumanOrigin".into(), serde_json::Value::Bool(false));
                    inp.insert("deliveryEventId".into(), serde_json::Value::String(dedupe_id));
                    journal.append(&journal.journal_path(&existing_tid), "task.input", inp)?;
                    Ok::<_, ha_types::KernelError>(())
                }) {
                    eprintln!("[memory] coalesce journal append failed for task={existing_tid}: {err}");
                }
                return Some(existing_tid);
            }
            ha_operators::fsm::MemoryCorrectionCoalesceDisposition::SkipRecentDuplicate => {
                return recent_completed_same_source.map(|(tid, _)| tid);
            }
            ha_operators::fsm::MemoryCorrectionCoalesceDisposition::DropQueueFull => {
                return None;
            }
            ha_operators::fsm::MemoryCorrectionCoalesceDisposition::SpawnNew => {}
        }
        let raw_project_name = self
            .list_workspaces()
            .workspaces
            .into_iter()
            .flat_map(|ws| ws.projects)
            .find(|p| p.id == proj_id)
            .map(|p| p.name)
            .unwrap_or_else(|| proj_id.to_string());
        let project_name = sanitize_audit_project_display_name(&raw_project_name, proj_id);
        let workspace_cwd = source_task
            .workspace_cwd
            .clone()
            .or_else(|| self.find_project_cwd(proj_id));
        let mut user_signals = self.recent_user_conversation_signals_since(
            Some(proj_id),
            8,
            Some(source_task.created_at.as_str()),
        );
        if user_signals.is_empty() {
            user_signals = self.recent_user_conversation_signals_since(Some(proj_id), 6, None);
        }
        let directive_excerpt: String = source_task.directive.chars().take(600).collect();
        let reply_excerpt = agent_reply_excerpt.map(|s| s.chars().take(400).collect::<String>());
        let trigger_nonce = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let plan = build_user_correction_memory_analysis_plan_pure(
            UserCorrectionMemoryAnalysisInput {
                source_task_id: &source_task.task_id,
                project_id: proj_id,
                project_name: &project_name,
                triggering_agent: holder,
                trigger_tool,
                task_directive_excerpt: &directive_excerpt,
                recent_user_signals: &user_signals,
                agent_reply_excerpt: reply_excerpt.as_deref(),
                workspace_cwd: workspace_cwd.as_deref(),
                trigger_nonce,
            },
        );
        let created = self
            .create_task(
                crate::TaskCreateInput {
                    title: plan.task_title,
                    directive: plan.directive,
                    project_id: Some(plan.project_id),
                    parent_task_id: None,
                    dispatch_purpose: Some(plan.dispatch_purpose),
                    initial_owner: Some(plan.memory_agent_key.clone()),
                    agent_key: Some(plan.memory_agent_key),
                    task_category: Some(ha_types::TaskCategory::MemoryAudit),
                    memory_audit_source_task_ids: vec![source_task.task_id.clone()],
                    workspace_cwd: plan.workspace_cwd,
                    ..Default::default()
                },
                true,
                CreateTrustLevel::Internal,
            )
            .ok()?;
        self.drain_queue();
        Some(created.snapshot.task_id)
    }

    fn enqueue_memory_audit_inbox(
        &self,
        inbox: ha_operators::subjects::s8_memory_approval_plan::MemoryAuditInboxPlan,
    ) {
        let target = inbox.target_agent_key.clone();
        let dedupe_key = inbox.dedupe_key.clone();
        if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: inbox.target_agent_key,
            project_id: Some(inbox.project_id),
            category: ha_types::InboxCategory::Memory,
            priority: ha_types::InboxPriority::P2,
            title: inbox.title,
            summary: inbox.summary,
            source: "framework-memory-auditor".into(),
            dedupe_key: Some(inbox.dedupe_key),
            ref_task_id: Some(inbox.ref_task_id),
            ref_ticket_id: inbox.ref_ticket_id,
        }) {
            eprintln!(
                "[ha-runtime][memory] failed to enqueue memory audit inbox for {target} ({dedupe_key}): {err}"
            );
        }
    }

    pub fn global_memory_index_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("memory.md")
    }

    pub fn core_memory_md_path(&self) -> PathBuf {
        self.global_memory_index_path()
    }

    /// Resolves `memory.md` (canonical), falling back to `MEMORY.md` on case-sensitive filesystems
    /// when `MEMORY.md` already exists and `memory.md` does not.
    fn resolve_core_memory_md_path(&self) -> PathBuf {
        let lower = self.core_memory_md_path();
        if lower.exists() {
            return lower;
        }
        let upper = self.config.data_root.join("memory").join("MEMORY.md");
        if upper.exists() {
            return upper;
        }
        lower
    }

    pub fn soul_md_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("SOUL.md")
    }

    pub fn user_md_path(&self) -> PathBuf {
        self.config.data_root.join("memory").join("USER.md")
    }

    pub const DEFAULT_CORE_MEMORY_MD_TEMPLATE: &'static str = "\
# 全局核心常驻记忆 (memory.md)

固定路径：`~/.humanagent/memory/memory.md`（常驻加载，仅保留最高优先级跨会话不变量；通过 `user.habits_save(target=\"memory\", ...)` 更新）。

## 记忆分层目录
- 常驻直接加载：`memory.md`（全局核心不变量）、`USER.md`（用户习惯与审批红线），缺失时自动创建。
- 按需目录索引（用 `read_file` 按行号展开）：`global-memory.md`、`user-preferences.md`、`projects/<projectId>.md`。

## 跨项目核心原则
（待补充：仅写跨会话最高优先级规则，长尾经验走 `memory.propose_approval` 入库）
";

    pub const DEFAULT_USER_HABITS_MD_TEMPLATE: &'static str = "\
# 用户常驻习惯与审批红线 (USER.md)

固定路径：`~/.humanagent/memory/USER.md`（常驻加载，仅保留最高优先级用户习惯与红线；长尾偏好见 `user-preferences.md`；通过 `user.habits_save(target=\"user\"|\"memory\", ...)` 更新）。

## 审批与记忆治理原则
- 项目 `ask.user` 与人工审批直连用户（QQ Bot），5 分钟未回复提醒一次，不转交 CEO 代批。
- 记忆治理默认由 CEO 代审，审过即自动入库；用户事后在已入库记忆中检查、剔除或修改。
- 自动审核结论无法识别或审核任务未成功时，默认转 CEO 手动审计并保持待审批，绝不自动入库或自动拒绝。

## 通用工程与沟通习惯
（待补充）

## 项目常驻红线
（待补充：格式为 `- <项目名或 projectId>：<长期红线或授权边界>`）
";

    fn write_markdown_atomic(
        &self,
        path: &std::path::Path,
        label: &str,
        content: &str,
    ) -> Result<(), String> {
        ha_types::atomic_fs::atomic_write_str(path, content)
            .map_err(|e| format!("atomic write {label} {} failed: {e}", path.display()))
    }

    fn update_markdown_file(
        &self,
        path: &std::path::Path,
        label: &str,
        mode: &str,
        section: Option<&str>,
        content: &str,
    ) -> Result<PathBuf, String> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return Err("user.habits_save content 不能为空".to_string());
        }
        let next = match ha_operators::runtime_wire_op::parse_markdown_update_mode_wire(mode) {
            Some(ha_operators::runtime_wire_op::MarkdownUpdateModeWire::Replace) => {
                format!("{trimmed}\n")
            }
            Some(ha_operators::runtime_wire_op::MarkdownUpdateModeWire::Append) => {
                let existing = std::fs::read_to_string(path).unwrap_or_default();
                let clean_section = section
                    .map(str::trim)
                    .map(|s| s.trim_start_matches('#').trim())
                    .filter(|s| !s.is_empty());
                match clean_section {
                    Some(sec) => insert_markdown_into_section(&existing, sec, trimmed),
                    None => {
                        let base = existing.trim_end();
                        if base.is_empty() {
                            format!("{trimmed}\n")
                        } else {
                            format!("{base}\n{trimmed}\n")
                        }
                    }
                }
            }
            None => {
                let other = mode.trim();
                return Err(format!(
                    "user.habits_save 不支持的 mode={other:?}（仅支持 append 或 replace）"
                ));
            }
        };
        self.write_markdown_atomic(path, label, &next)?;
        Ok(path.to_path_buf())
    }

    /// Ensures `<data_root>/memory/memory.md` (or existing `MEMORY.md`) exists without overwriting edits.
    pub fn ensure_core_memory_md_exists(&self) -> Result<PathBuf, String> {
        let path = self.resolve_core_memory_md_path();
        if path.exists() {
            return Ok(path);
        }
        self.write_markdown_atomic(&path, "memory.md", Self::DEFAULT_CORE_MEMORY_MD_TEMPLATE)?;
        Ok(path)
    }

    /// Reads local `<data_root>/memory/memory.md` (auto-creating it from the default template if absent).
    pub fn read_core_memory_md(&self) -> (PathBuf, String) {
        let path = match self.ensure_core_memory_md_exists() {
            Ok(p) => p,
            Err(err) => {
                eprintln!("[ha-runtime][memory] failed to initialize memory.md: {err}");
                self.core_memory_md_path()
            }
        };
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        (path, content)
    }

    /// Updates local `<data_root>/memory/memory.md` atomically.
    pub fn update_core_memory_md(
        &self,
        mode: &str,
        section: Option<&str>,
        content: &str,
    ) -> Result<PathBuf, String> {
        self.update_core_memory_md_keyed(mode, section, None, None, content)
    }

    pub fn update_core_memory_md_keyed(
        &self,
        mode: &str,
        section: Option<&str>,
        rule_key: Option<&str>,
        user_quote: Option<&str>,
        content: &str,
    ) -> Result<PathBuf, String> {
        with_memory_markdown_write_lock(|| {
            let path = self.ensure_core_memory_md_exists()?;
            let existing = std::fs::read_to_string(&path).unwrap_or_default();
            let next = ha_operators::fsm::upsert_or_append_habits_markdown(
                &existing, mode, section, rule_key, user_quote, content,
            )?;
            self.write_markdown_atomic(&path, "memory.md", &next)?;
            Ok(path)
        })
    }

    /// Ensures `<data_root>/memory/USER.md` exists locally without overwriting user edits.
    pub fn ensure_user_habits_md_exists(&self) -> Result<PathBuf, String> {
        let path = self.user_md_path();
        if path.exists() {
            return Ok(path);
        }
        self.write_markdown_atomic(&path, "USER.md", Self::DEFAULT_USER_HABITS_MD_TEMPLATE)?;
        Ok(path)
    }

    /// Reads local `<data_root>/memory/USER.md` (creating it from the default template if absent).
    pub fn read_user_habits_md(&self) -> (PathBuf, String) {
        let path = match self.ensure_user_habits_md_exists() {
            Ok(p) => p,
            Err(err) => {
                eprintln!("[ha-runtime][memory] failed to initialize USER.md: {err}");
                self.user_md_path()
            }
        };
        let content = std::fs::read_to_string(&path).unwrap_or_default();
        (path, content)
    }

    /// Updates local `<data_root>/memory/USER.md`.
    /// `mode`: `"append"` (default) appends under optional `section` (`## <section>`);
    /// `"replace"` replaces the entire file atomically.
    pub fn update_user_habits_md(
        &self,
        mode: &str,
        section: Option<&str>,
        content: &str,
    ) -> Result<PathBuf, String> {
        self.update_user_habits_md_keyed(mode, section, None, None, content)
    }

    pub fn update_user_habits_md_keyed(
        &self,
        mode: &str,
        section: Option<&str>,
        rule_key: Option<&str>,
        user_quote: Option<&str>,
        content: &str,
    ) -> Result<PathBuf, String> {
        with_memory_markdown_write_lock(|| {
            let path = self.ensure_user_habits_md_exists()?;
            let existing = std::fs::read_to_string(&path).unwrap_or_default();
            let next = ha_operators::fsm::upsert_or_append_habits_markdown(
                &existing, mode, section, rule_key, user_quote, content,
            )?;
            self.write_markdown_atomic(&path, "USER.md", &next)?;
            Ok(path)
        })
    }

    /// Two-layer Skills-style scoped memory loader driven by `MEMORY_PERSONA_ROLE_POLICY_TABLE`:
    /// - Layer 1 (Always-Loaded Core): auto-creates and loads slim `<data_root>/memory/memory.md`
    ///   with its fixed path header and character cap.
    /// - Layer 2 (On-Demand Progressive Index): appends index-only catalogs (titles + 1-based line
    ///   numbers + path + `read_file` hint, ZERO body prose) for `global-memory.md`,
    ///   `user-preferences.md` (global/CEO scope), and `projects/<pid>.md` (concrete project scope).
    pub fn build_scoped_core_memory_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
    ) -> String {
        self.build_scoped_core_memory_prompt_with_nudge(role, project_id, true)
    }

    pub(crate) fn build_scoped_core_memory_prompt_with_nudge(
        &self,
        role: ha_types::ConsoleAgentRole,
        project_id: Option<&str>,
        allow_charter_nudge: bool,
    ) -> String {
        let policy = lookup_memory_persona_role_policy(role);
        let toc_max = DEFAULT_MEMORY_APPROVAL_POLICY_TABLE.core_memory_toc_max_items;
        let core_max_chars = DEFAULT_MEMORY_APPROVAL_POLICY_TABLE.core_memory_max_chars;
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != DEFAULT_GLOBAL_PROJECT_ID);
        let mut sections = Vec::new();

        // Layer 1: Always-loaded core memory.md (auto-created at fixed path if absent).
        let core_path = match self.ensure_core_memory_md_exists() {
            Ok(p) => p,
            Err(err) => {
                eprintln!("[ha-runtime][memory] failed to ensure memory.md exists: {err}");
                self.resolve_core_memory_md_path()
            }
        };
        if let Ok(raw_core) = std::fs::read_to_string(&core_path) {
            if let Some(clipped) = clip_markdown_chars_pure(&raw_core, core_max_chars) {
                let truncated = raw_core.trim().chars().count() > core_max_chars;
                let core_path_str = core_path.display().to_string();
                let mut block = format!(
                    "# 全局核心常驻记忆 (memory.md)\n路径：`{core_path_str}`（固定常驻文件，仅存最高优先级跨会话规则；CEO/Explicit 可用 `tool.call(name=\"user.habits_save\", arguments={{\"target\":\"memory\", ...}})` 更新）\n\n{clipped}"
                );
                if truncated {
                    block.push_str(&format!(
                        "\n\n[memory.md 已按预算截断；完整内容位于 `{core_path_str}`，请保持精简或按需 read_file]"
                    ));
                }
                sections.push(block);
            }
        }

        // Layer 2a: Global extended memory (index-only, zero body prose).
        let global_candidates = [
            self.memory_target_file(&MemoryTargetScope::GlobalMemory, None),
            self.config
                .data_root
                .join("memory")
                .join("global")
                .join("memory.md"),
        ];
        for path in global_candidates {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                let path_str = path.display().to_string();
                if let Some(rendered) = format_memory_index_catalog_pure(
                    &raw,
                    &path_str,
                    "全局扩展记忆 (global-memory.md)",
                    toc_max,
                ) {
                    sections.push(rendered);
                    break;
                }
            }
        }

        // Layer 2b: Global/CEO scope also exposes user-preferences.md index.
        // A CEO task bound to a concrete project still needs that project's index;
        // otherwise direct CEO work silently loses all project-scoped memory.
        if policy.force_global_core_memory || pid.is_none() {
            let pref_path = self.memory_target_file(&MemoryTargetScope::UserPreference, None);
            if let Ok(raw) = std::fs::read_to_string(&pref_path) {
                let pref_path_str = pref_path.display().to_string();
                if let Some(rendered) = format_memory_index_catalog_pure(
                    &raw,
                    &pref_path_str,
                    "用户偏好记忆 (user-preferences.md)",
                    toc_max,
                ) {
                    sections.push(rendered);
                }
            }
            if let Some(project_pid) = pid {
                if let Some(rendered) = self.project_memory_catalog_section(project_pid, toc_max) {
                    sections.push(rendered);
                }
            }
            if let Some(charter_block) = self.build_charter_governance_prompt_with_nudge(
                role,
                pid,
                chrono::Utc::now().timestamp_millis(),
                allow_charter_nudge,
            ) {
                sections.push(charter_block);
            }
            return sections.join("\n\n");
        }

        // Layer 2c: Project extended memory (index-only, zero body prose).
        let pid = pid.unwrap();
        if let Some(rendered) = self.project_memory_catalog_section(pid, toc_max) {
            sections.push(rendered);
        }
        if let Some(charter_block) = self.build_charter_governance_prompt_with_nudge(
            role,
            Some(pid),
            chrono::Utc::now().timestamp_millis(),
            allow_charter_nudge,
        ) {
            sections.push(charter_block);
        }
        sections.join("\n\n")
    }

    fn project_memory_catalog_section(&self, pid: &str, toc_max: usize) -> Option<String> {
        let proj_dir_doc = self
            .config
            .data_root
            .join("memory")
            .join("projects")
            .join(pid)
            .join("memory.md");
        let legacy_proj_doc = self.memory_target_file(&MemoryTargetScope::ProjectMemory, Some(pid));
        for path in [proj_dir_doc, legacy_proj_doc] {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                let path_str = path.display().to_string();
                if let Some(rendered) = format_memory_index_catalog_pure(
                    &raw,
                    &path_str,
                    &format!("项目记忆 ({pid})"),
                    toc_max,
                ) {
                    return Some(rendered);
                }
            }
        }
        None
    }

    /// Loads `USER.md` (auto-created at fixed path if absent) + `user-preferences.md` index
    /// globally for all roles; `SOUL.md` + `proactive-preferences.md` remain frontstage-only.
    pub fn build_explicit_persona_and_user_prompt(
        &self,
        role: ha_types::ConsoleAgentRole,
    ) -> Option<String> {
        if let Err(err) = self.ensure_user_habits_md_exists() {
            eprintln!("[ha-runtime][memory] failed to ensure USER.md exists: {err}");
        }
        let include_frontstage =
            lookup_memory_persona_role_policy(role).inject_soul_and_user_persona;
        let raw_soul = include_frontstage
            .then(|| std::fs::read_to_string(self.soul_md_path()).ok())
            .flatten();
        let user_path = self.user_md_path();
        let user_path_str = user_path.display().to_string();
        let raw_user = std::fs::read_to_string(&user_path).ok();
        let user_truncated = raw_user.as_deref().is_some_and(|s| {
            s.trim().chars().count() > DEFAULT_MEMORY_APPROVAL_POLICY_TABLE.user_max_chars
        });
        let proactive_path = self
            .config
            .data_root
            .join("memory")
            .join("proactive-preferences.md");
        let raw_proactive = include_frontstage
            .then(|| std::fs::read_to_string(proactive_path).ok())
            .flatten();
        let approved_prefs_path = self.memory_target_file(&MemoryTargetScope::UserPreference, None);
        let raw_approved_prefs = std::fs::read_to_string(&approved_prefs_path).ok();
        let approved_prefs_path_str = approved_prefs_path.display().to_string();
        let mut rendered = compose_explicit_persona_and_user_prompt_pure(
            &DEFAULT_MEMORY_APPROVAL_POLICY_TABLE,
            role,
            raw_soul.as_deref(),
            raw_user.as_deref(),
            &user_path_str,
            raw_proactive.as_deref(),
            raw_approved_prefs.as_deref(),
            &approved_prefs_path_str,
        )?;
        if user_truncated {
            rendered.push_str(&format!(
                "\n\n[USER.md 已按预算截断；完整内容位于 `{user_path_str}`，需要时可用 read_file 按需展开]"
            ));
        }
        Some(rendered)
    }
    pub fn list_pending_memories(&self) -> Vec<Value> {
        let active = self.list_active_memories(None);
        let out = {
            let ctx = PendingMemoryProjectionContext {
                active_memories: &active,
            };
            let res = s8_pending_memory_projection_plan().run(
                &ctx,
                PendingMemoryProjectionRequest {
                    mode: PendingMemoryProjectionMode::FlatList,
                },
            );
            res
        };
        match out {
            Ok(PendingMemoryProjectionOutput::Flat(v)) => v,
            _ => Vec::new(),
        }
    }

    pub fn list_pending_memories_grouped(&self, project_id: Option<&str>) -> Value {
        let active = self.list_active_memories(project_id);
        let out = {
            let ctx = PendingMemoryProjectionContext {
                active_memories: &active,
            };
            let res = s8_pending_memory_projection_plan().run(
                &ctx,
                PendingMemoryProjectionRequest {
                    mode: PendingMemoryProjectionMode::GroupedWithOperations,
                },
            );
            res
        };
        match out {
            Ok(PendingMemoryProjectionOutput::Grouped(v)) => v,
            _ => json!({ "items": [], "grouped": [] }),
        }
    }

    /// Lightweight count-only pending memory summary (`summaryOnly=true`) for sidebar badges (`<300 B`).
    pub fn list_pending_memories_summary(&self, project_id: Option<&str>) -> Value {
        let active = self.list_active_memories(project_id);
        let out = {
            let ctx = PendingMemoryProjectionContext {
                active_memories: &active,
            };
            let res = s8_pending_memory_projection_plan().run(
                &ctx,
                PendingMemoryProjectionRequest {
                    mode: PendingMemoryProjectionMode::SummaryBadgeCounts,
                },
            );
            res
        };
        match out {
            Ok(PendingMemoryProjectionOutput::Summary(v)) => v,
            _ => json!({
                "ok": true,
                "summaryOnly": true,
                "total": 0,
                "globalTotal": 0,
                "byProject": {},
            }),
        }
    }

    pub fn revise_pending_memory(
        self: &std::sync::Arc<Self>,
        id: &str,
        comment: &str,
    ) -> Result<Option<String>, crate::KernelError> {
        let active: Vec<Value> = self
            .list_active_memories(None)
            .into_iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect();
        let Some(plan) = plan_revise_pending_memory_pure(id, comment, &active)
            .map_err(crate::KernelError::Invalid)?
        else {
            return Ok(None);
        };
        if !self.resolve_pending_memory(&plan.memory_id, false) {
            eprintln!(
                "[memory][revise] resolve_pending_memory failed memory_id={}",
                plan.memory_id
            );
        }
        let cwd = self.find_project_cwd(&plan.project_id);
        let created = self.create_task(
            crate::TaskCreateInput {
                title: plan.task_title,
                directive: plan.directive,
                workspace_cwd: cwd,
                project_id: Some(plan.project_id),
                agent_key: Some(plan.memory_agent_key.clone()),
                initial_owner: Some(plan.memory_agent_key),
                creator_id: Some("user".to_string()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        Ok(Some(created.snapshot.task_id))
    }

    pub fn record_memory_review_advice(
        &self,
        id: &str,
        advice: ha_types::MemoryReviewAdvice,
    ) -> bool {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(id.to_string()));
        m.insert("reviewAdvice".into(), json!(advice));
        self.store.append(&path, "memory.reviewed", m).is_ok()
    }

    pub fn request_memory_independent_review(
        self: &std::sync::Arc<Self>,
        id: &str,
        auto_reject: bool,
    ) -> Result<Option<Value>, crate::KernelError> {
        let active = self.list_active_memories(None);
        let Some(plan) = plan_memory_independent_review_pure(id, auto_reject, &active) else {
            return Ok(None);
        };
        let cwd = self.find_project_cwd(&plan.project_id);
        let created = self.create_task(
            crate::TaskCreateInput {
                title: plan.task_title,
                directive: plan.directive,
                workspace_cwd: cwd,
                project_id: Some(plan.project_id.clone()),
                agent_key: Some(plan.reviewer_key.clone()),
                initial_owner: Some(plan.reviewer_key),
                dispatch_purpose: Some(plan.dispatch_purpose),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                task_category: Some(ha_types::TaskCategory::MemoryAudit),
                write_scope: Vec::new(),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        let reviewer_tid = created.snapshot.task_id;
        let advice = ha_types::MemoryReviewAdvice {
            status: "running".to_string(),
            verdict: "pending".to_string(),
            reason: plan.initial_reason,
            auto_rejected: false,
            reviewer_task_id: Some(reviewer_tid.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.record_memory_review_advice(&plan.memory_id, advice.clone());
        Ok(Some(json!({
            "ok": true,
            "id": plan.memory_id,
            "projectId": plan.project_id,
            "autoReject": auto_reject,
            "reviewerTaskId": reviewer_tid,
            "reviewAdvice": advice,
        })))
    }

    pub(crate) fn complete_memory_independent_review(
        &self,
        snap: &ha_types::TaskSnapshot,
        outcome: &str,
        summary_note: &str,
    ) -> bool {
        let Some(plan) = plan_complete_memory_independent_review_pure(snap, outcome, summary_note)
        else {
            return false;
        };
        let auto_approved = plan.should_auto_approve
            && self
                .settle_memory_via_chip_with_actor(&plan.memory_id, true, false, true)
                .is_ok();
        let mut auto_rejected = !auto_approved
            && plan.should_auto_reject
            && self
                .settle_memory_via_chip_with_actor(&plan.memory_id, false, false, true)
                .is_ok();
        let mut auto_revised = false;
        if !auto_approved && !auto_rejected && plan.verdict_code == "revise" {
            let already_revision = self
                .list_active_memories(None)
                .into_iter()
                .find(|m| m.id == plan.memory_id)
                .is_some_and(|m| {
                    m.title.trim_start().starts_with("[记忆修订]")
                        || m.task_id
                            .as_deref()
                            .and_then(|tid| self.get_task(tid))
                            .is_some_and(|t| {
                                t.snapshot.title.trim_start().starts_with("[记忆修订]")
                            })
                });
            if already_revision {
                auto_rejected = self
                    .settle_memory_via_chip_with_actor(&plan.memory_id, false, false, true)
                    .is_ok();
            } else if let Some(rt_arc) = self.upgrade_arc() {
                auto_revised = rt_arc
                    .revise_pending_memory(&plan.memory_id, &plan.reason)
                    .ok()
                    .flatten()
                    .is_some();
            }
        }
        if !auto_revised {
            let advice = build_completed_memory_review_advice_pure(
                &plan,
                auto_rejected,
                &snap.task_id,
                chrono::Utc::now().to_rfc3339(),
            );
            self.record_memory_review_advice(&plan.memory_id, advice);
        }
        if let Err(err) = self.store.append(
            &self.store.journal_path(&snap.task_id),
            "task.closed",
            plan.close_journal_data,
        ) {
            eprintln!(
                "[ha-runtime][memory] failed to append task.closed for memory review {} ({}): {err}",
                snap.task_id, plan.memory_id
            );
        }
        true
    }

    pub fn resolve_pending_memory(&self, id: &str, approved: bool) -> bool {
        self.settle_memory_via_chip(id, approved, true)
            .is_ok()
    }

    pub(crate) fn persist_admitted_memory_settlement(
        &self,
        admitted: &ha_types::AdmittedMemorySettlement,
    ) -> bool {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert(
            "id".into(),
            Value::String(admitted.memory().memory_id().to_string()),
        );
        if admitted.track_reflection() {
            m.insert("trackReflection".into(), Value::Bool(true));
        }
        let mut ok = match self.store.append(&path, admitted.ledger_event_kind(), m) {
            Ok(_) => true,
            Err(e) => {
                eprintln!(
                    "[ha-runtime] resolve_pending_memory append failed for {}: {e}",
                    admitted.memory().memory_id()
                );
                false
            }
        };
        match admitted.target() {
            ha_types::MemorySettlementTarget::SkipMissing => {}
            ha_types::MemorySettlementTarget::StandardMemoryDoc => {
                if let Some(entry) = admitted.entry() {
                    ok &= self.sync_standard_memory_doc_settlement(entry, admitted.approved());
                }
            }
        }
        ok
    }

    fn sync_standard_memory_doc_settlement(&self, entry: &MemoryEntry, approved: bool) -> bool {
        with_memory_markdown_write_lock(|| {
            let target = PathBuf::from(&entry.target_file);
            if approved {
                let existing = std::fs::read_to_string(&target).unwrap_or_default();
                if let Some(updated) = upsert_marked_markdown_bullet(
                    &existing,
                    &entry.id,
                    "",
                    &entry.title,
                    &entry.content,
                ) {
                    if let Err(e) = ha_store::write_file_atomic(&target, &updated) {
                        eprintln!(
                            "[ha-runtime] failed to write approved memory {}: {e}",
                            target.display()
                        );
                        return false;
                    }
                }
            } else if let Ok(existing) = std::fs::read_to_string(&target) {
                if let Some(cleaned) = strip_marked_markdown_block(&existing, &entry.id) {
                    if let Err(err) = ha_store::write_file_atomic(&target, &cleaned) {
                        eprintln!(
                            "[ha-runtime] failed to clean removed memory {}: {err}",
                            target.display()
                        );
                        return false;
                    }
                }
            }
            true
        })
    }

    pub fn schedule_rejection_habit_reflection(self: &std::sync::Arc<Self>, debounce_secs: u64) {
        use std::sync::atomic::Ordering;
        let gen = self.rejection_reflection_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(debounce_secs)).await;
            if rt.rejection_reflection_gen.load(Ordering::SeqCst) == gen {
                drop(rt.trigger_rejection_habit_reflection());
            }
        });
    }
}

impl KernelRuntime {
    /// Authoritative S8 runtime memory approval settlement entrypoint (`S8_MEMORY_SETTLEMENT`).
    pub fn settle_memory_via_chip(
        &self,
        memory_id: &str,
        approved: bool,
        is_human_actor: bool,
    ) -> Result<ha_types::AdmittedMemorySettlement, ha_types::KernelError> {
        self.settle_memory_via_chip_with_actor(memory_id, approved, is_human_actor, false)
    }

    /// Authoritative S8 settlement entrypoint supporting explicit CEO-delegated auto-approval/reject.
    pub fn settle_memory_via_chip_with_actor(
        &self,
        memory_id: &str,
        approved: bool,
        is_human_actor: bool,
        is_ceo_delegated: bool,
    ) -> Result<ha_types::AdmittedMemorySettlement, ha_types::KernelError> {
        use ha_operators::subjects::s8_knowledge_design::{
            s8_memory_settlement, MemorySettlementRequest,
            DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
        };
        use pipeline_runtime::ontology::CompositeChip;

        let clean_id = memory_id.trim();
        let entry = self
            .list_active_memories(None)
            .into_iter()
            .find(|m| m.id == clean_id);
        let admitted = s8_memory_settlement()
            .run(
                &DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE,
                MemorySettlementRequest {
                    memory_id: memory_id.to_string(),
                    approved,
                    is_human_actor,
                    is_ceo_delegated,
                    entry: entry.map(Box::new),
                },
            )
            .map_err(ha_types::KernelError::Invalid)?;
        if !self.persist_admitted_memory_settlement(&admitted) {
            return Err(ha_types::KernelError::Invalid(format!(
                "failed to persist memory settlement for `{}`",
                admitted.memory()
            )));
        }
        Ok(admitted)
    }
}

fn insert_markdown_into_section(existing: &str, section: &str, entry: &str) -> String {
    let target_heading = format!("## {section}");
    let lines: Vec<&str> = existing.lines().collect();
    let Some(start_idx) = lines.iter().position(|line| line.trim() == target_heading) else {
        let base = existing.trim_end();
        if base.is_empty() {
            return format!("{target_heading}\n\n{entry}\n");
        }
        return format!("{base}\n\n{target_heading}\n\n{entry}\n");
    };
    let end_idx = lines
        .iter()
        .enumerate()
        .skip(start_idx + 1)
        .find(|(_, line)| line.trim_start().starts_with("## "))
        .map(|(idx, _)| idx)
        .unwrap_or(lines.len());
    let mut insert_at = end_idx;
    while insert_at > start_idx + 1 && lines[insert_at - 1].trim().is_empty() {
        insert_at -= 1;
    }
    let mut out: Vec<&str> = Vec::with_capacity(lines.len() + 2);
    out.extend_from_slice(&lines[..insert_at]);
    out.push(entry);
    if insert_at < end_idx {
        out.extend_from_slice(&lines[insert_at..end_idx]);
    } else if end_idx < lines.len() {
        out.push("");
    }
    out.extend_from_slice(&lines[end_idx..]);
    let mut rendered = out.join("\n");
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}
