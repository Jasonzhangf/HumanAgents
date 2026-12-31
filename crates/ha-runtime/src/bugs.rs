use std::sync::Arc;
use crate::KernelRuntime;
use ha_types::{
    BugArchiveRef, BugKind, BugRecord, BugStatus, KernelError, ProjectScopeId,
    TicketCommitmentRef, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

use ha_operators::subjects::s2_bug_automation::{
    group_batch_review_targets, 
    resolve_bug_ids_for_task_ancestry, resolve_effective_dispatch_pool_tier, s2_audit_task_plan,
    s2_bug_auto_dispatch_plan, AuditPlanKind, AuditTaskPlanContext, AuditTaskPlanRequest,
    AutoDispatchProjectSpec, AutoDispatchProjectState, BugAutoDispatchContext,
    BugAutoDispatchPlanRequest,
};
use pipeline_runtime::ontology::CompositeChip;
use pipeline_runtime::operators::parse_gate;

/// Canonical Bug ledger path under a data root (owner: bugs module).
pub(crate) fn bugs_ledger_path(root: &std::path::Path) -> PathBuf {
    root.join("bugs.jsonl")
}

/// Owner-only ledger read for maintenance tools (compaction/export).
pub(crate) fn read_bugs_ledger_lines(root: &std::path::Path) -> Result<Vec<String>, String> {
    let path = bugs_ledger_path(root);
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("open {}: {e}", path.display())),
    };
    let mut lines = Vec::new();
    for line in std::io::BufRead::lines(std::io::BufReader::new(file)) {
        let line = line.map_err(|e| format!("read {}: {e}", path.display()))?;
        if !line.trim().is_empty() {
            lines.push(line);
        }
    }
    Ok(lines)
}

/// Owner-only atomic ledger replace (`*.compact.tmp` + fsync + rename).
pub(crate) fn replace_bugs_ledger_atomic(root: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let path = bugs_ledger_path(root);
    ha_types::atomic_fs::atomic_write_bytes(&path, bytes)
        .map_err(|e| format!("atomic write {}: {e}", path.display()))
}

impl KernelRuntime {
    fn bugs_journal_path(&self) -> PathBuf {
        self.config.data_root.join("bugs.jsonl")
    }

    pub(crate) fn load_bug_ledger(&self) -> Option<std::sync::Arc<Vec<BugRecord>>> {
        let path = self.bugs_journal_path();
        self.bugs_cache.read_or_fold(
            &path,
            std::collections::HashMap::new,
            ha_operators::bug_op::apply_bug_journal_entry,
            |by_id| ha_operators::bug_op::finalize_bug_ledger_ref(by_id, None, None, true),
        )
    }

    fn read_bugs_map<R>(&self, f: impl FnOnce(&[BugRecord]) -> R) -> Option<R> {
        self.load_bug_ledger().map(|all| f(all.as_slice()))
    }

    pub(crate) fn closed_like_bug_ids_lower(&self) -> std::collections::HashSet<String> {
        self.read_bugs_map(|all| {
            all.iter()
                .filter(|b| b.status.is_closed_like())
                .map(|b| b.bug_id.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default()
    }

    /// Returns sorted `bug_id`s that were delivered (`VerifiedDelivered`) by direct non-reviewer
    /// children of `parent_task_id` yet remain non-closed in `bugs.jsonl`.
    pub(crate) fn find_open_bugs_with_verified_child_delivery(
        &self,
        parent_task_id: &str,
        project_id: Option<&str>,
    ) -> Vec<String> {
        let mut delivered_bugs: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        {
            let st = self.read_scheduler();
            for t in st.tasks.values() {
                if t.archived || t.parent_task_id.as_deref() != Some(parent_task_id) {
                    continue;
                }
                if matches!(
                    t.subagent_role,
                    Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
                ) {
                    continue;
                }
                if t.delivery_outcome == Some(ha_types::DeliveryOutcome::VerifiedDelivered) {
                    for bid in &t.bug_ids {
                        let clean = bid.trim();
                        if !clean.is_empty() {
                            delivered_bugs.insert(clean.to_ascii_lowercase());
                        }
                    }
                }
            }
        }
        if delivered_bugs.is_empty() {
            return Vec::new();
        }
        let mut open_ids: Vec<String> = self
            .list_bugs_raw(project_id, None, true)
            .into_iter()
            .filter(|b| {
                !b.status.is_closed_like()
                    && delivered_bugs.contains(&b.bug_id.to_ascii_lowercase())
            })
            .map(|b| b.bug_id)
            .collect();
        open_ids.sort();
        open_ids.dedup();
        open_ids
    }

    pub(crate) fn list_bugs_raw(
        &self,
        project_id: Option<&str>,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        self.read_bugs_map(|all| {
            all.iter()
                .filter(|b| project_id.map(|p| b.project_id == p).unwrap_or(true))
                .filter(|b| kind.as_ref().map(|k| &b.kind == k).unwrap_or(true))
                .filter(|b| include_closed || !b.status.is_closed_like())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
    }

    pub(crate) fn list_in_progress_bugs(&self) -> Vec<BugRecord> {
        self.read_bugs_map(|all| {
            all.iter()
                .filter(|b| b.status == BugStatus::InProgress)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
    }

    pub(crate) fn next_bug_id(&self, project: &ProjectScopeId, kind: &BugKind) -> String {
        self.read_bugs_map(|all| ha_operators::bug_op::next_bug_id(all, project.as_str(), kind))
            .unwrap_or_else(|| ha_operators::bug_op::next_bug_id(&[], project.as_str(), kind))
    }

    /// Reads persisted Bug/Feature records from the Bug Journal (`bugs.jsonl`) truthfully,
    /// without mutating persisted `InProgress` status during read-only queries.
    /// Reconciling orphaned `InProgress` records back to `Open`/`Reopened` is handled
    /// explicitly by startup recovery / patrol reconciliation (`reconcile_global_ticket_and_bug_states`).
    pub fn list_bugs(
        &self,
        project_id: Option<&str>,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        self.list_bugs_raw(project_id, kind, include_closed)
    }

    pub(crate) fn get_bug_by_ref(&self, bug: &BugArchiveRef) -> Option<BugRecord> {
        let target_proj = bug.project().as_str();
        let target_id = bug.bug_id();
        self.read_bugs_map(|all| {
            all.iter()
                .find(|b| b.project_id == target_proj && b.bug_id.eq_ignore_ascii_case(target_id))
                .cloned()
        })
        .flatten()
    }

    pub fn get_bug(&self, bug_id: &str) -> Option<BugRecord> {
        let needle = bug_id.trim();
        if needle.is_empty() {
            return None;
        }
        self.read_bugs_map(|all| {
            all.iter()
                .find(|b| b.bug_id.eq_ignore_ascii_case(needle))
                .cloned()
        })
        .flatten()
    }

    /// Structured archive responsibility survives an idle Explicit turn and a paused
    /// Created task. Only formal task closure or archival releases that responsibility.
    pub(crate) fn has_open_task_for_bug(&self, bug: &BugArchiveRef) -> bool {
        self.read_scheduler().tasks.values().any(|task| {
            !task.archived && task.stage != Some(ha_types::TaskStage::Closed)
                && task.task_category.is_standard()
                && task.bug_ids.iter().any(|id| id.eq_ignore_ascii_case(bug.bug_id()))
        })
    }

    pub fn project_bug_view(
        &self,
        req: BugViewQuery<'_>,
    ) -> Result<ha_types::AdmittedBugViewProjection, KernelError> {
        let BugViewQuery {
            project_id,
            kind_filter,
            include_closed,
            status_group,
            query,
            limit,
            offset,
        } = req;
        {
            use pipeline_runtime::ontology::CompositeChip;
            let ctx = ha_types::BugViewProjectionContext {
                bugs: self.list_bugs(None, None, true),
                project_gates: Vec::new(),
            };
            let res = ha_operators::subjects::s11_projection::s11_bug_view_projection()
                .run(
                    &ctx,
                    ha_types::BugViewProjectionRequest {
                        project_id,
                        kind_filter,
                        include_closed,
                        status_group,
                        query,
                        limit: limit.map(|n| n.min(u32::MAX as usize) as u32),
                        offset: offset.min(u32::MAX as usize) as u32,
                    },
                )
                .map_err(ha_types::KernelError::Invalid);
            res
        }
    }

    pub(crate) fn create_bug(&self, input: BugCreateChipInput<'_>) -> Result<BugRecord, KernelError> {
        crate::bugs::create_bug_via_chip(self, input)
    }

    pub(crate) fn insert_non_empty(
        data: &mut BTreeMap<String, Value>,
        key: &str,
        val: Option<&str>,
    ) {
        if let Some(clean) = parse_gate::first_non_empty(&[val.as_deref()]) {
            data.insert(key.into(), Value::String(clean.to_string()));
        }
    }

    pub(crate) fn allocate_and_append_bug_created(
        &self,
        admitted: ha_types::AdmittedBugCreate,
        source: Option<&str>,
        tags: Vec<String>,
        evidence: Vec<String>,
    ) -> Result<BugRecord, KernelError> {
        let alloc_lock = self.bugs_journal_path().with_extension("alloc.lock");
        let rec = self
            .store
            .with_path_lock(&alloc_lock, || -> Result<BugRecord, KernelError> {
                let (project, kind, title, description, severity, created_by) =
                    admitted.into_parts();
                let bug_id = self.next_bug_id(&project, &kind);
                let bug_ref = BugArchiveRef::new(&bug_id, project.clone())
                    .map_err(KernelError::Invalid)?;
                let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let rec = BugRecord {
                    bug_id: bug_ref.as_str().to_string(),
                    project_id: project.as_str().to_string(),
                    kind,
                    title,
                    description,
                    status: BugStatus::Open,
                    severity: Some(severity),
                    source: source
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("agent")
                        .to_string(),
                    reopen_count: 0,
                    reopened_at: None,
                    discarded: false,
                    tags: tags
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                    evidence: evidence
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                    linked_ticket_ids: Vec::new(),
                    resolution: None,
                    created_by,
                    created_at: now.clone(),
                    updated_at: now,
                };
                self.store.append_serialized(
                    &self.bugs_journal_path(),
                    "bug.created",
                    &rec,
                )?;
                Ok(rec)
            })?;
        self.broadcast_update("bug.created", json!({ "bug": rec }));
        Ok(rec)
    }

    pub(crate) fn with_bug_dispatch_lock<T>(
        &self,
        f: impl FnOnce() -> Result<T, KernelError>,
    ) -> Result<T, KernelError> {
        let lock = self.bugs_journal_path().with_extension("dispatch.lock");
        self.store.with_path_lock(&lock, f)
    }

    pub(crate) fn append_bug_event_and_broadcast(
        &self,
        bug: &BugArchiveRef,
        event_type: &str,
        mut data: BTreeMap<String, Value>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        data.insert("bugId".into(), json!(bug));
        data.insert("updatedBy".into(), Value::String(updated_by.to_string()));
        self.store.append(&self.bugs_journal_path(), event_type, data)?;
        let updated = self.get_bug_by_ref(bug).ok_or_else(|| {
            KernelError::Invalid(format!(
                "bug record missing after appending {event_type} for {bug}"
            ))
        })?;
        self.broadcast_update(event_type, json!({ "bug": updated }));
        Ok(updated)
    }

    /// Kept `pub` for `ha-server` `op_bug_reopen` (guarded by G6 in `build.rs`) and blackbox tests;
    /// validates `BugOp::Reopen` via `ha_operators::fsm::is_bug_op_enabled` before writing.
    pub fn reopen_bug(
        &self,
        bug_id: &str,
        reason: &str,
        evidence: Option<&str>,
        source: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let Some(existing) = self.get_bug(bug_id) else {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("bug not found: {bug_id}"),
            )));
        };
        let project = ProjectScopeId::parse(&existing.project_id).map_err(KernelError::Invalid)?;
        let bug_ref = BugArchiveRef::new(&existing.bug_id, project).map_err(KernelError::Invalid)?;
        if !ha_operators::fsm::is_bug_op_enabled(existing.status, ha_operators::fsm::BugOp::Reopen) {
            return self.update_bug_by_ref(
                &bug_ref,
                BugChipPatch {
                    note: Some(reason),
                    evidence,
                    updated_by,
                    ..Default::default()
                },
            );
        }
        let mut data = BTreeMap::new();
        data.insert("reason".into(), Value::String(reason.trim().to_string()));
        Self::insert_non_empty(&mut data, "evidence", evidence);
        Self::insert_non_empty(&mut data, "source", source);
        self.append_bug_event_and_broadcast(&bug_ref, "bug.reopened", data, updated_by)
    }

    pub(crate) fn update_bug_by_ref(
        &self,
        bug: &BugArchiveRef,
        patch: BugChipPatch<'_>,
    ) -> Result<BugRecord, KernelError> {
        crate::bugs::update_bug_via_chip_ref(self, bug, patch)
    }

    pub(crate) fn update_bug_with_actor(
        &self,
        bug_id: &str,
        status: Option<BugStatus>,
        (note, evidence, resolution): (Option<&str>, Option<&str>, Option<&str>),
        (linked_ticket_id, actor_task_id): (Option<&str>, Option<&str>),
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::bugs::update_bug_via_chip(UpdateBugChipInput {
            rt: self,
            bug_id,
            status,
            note,
            evidence,
            resolution,
            linked_ticket_id,
            discard: false,
            actor_task_id,
            updated_by,
        })
    }

    /// Executes the authoritative `BUG_IDLE_ROLLBACK_TABLE` verdict against the raw persisted
    /// Bug state. Used by patrol (`system:reconcile`) and Ticket rejection rollback so callers
    /// supply ONLY active-work facts and never make local rollback decisions.
    pub(crate) fn rollback_idle_bug_if_admitted(
        &self,
        bug: &BugArchiveRef,
        has_active_work: bool,
        trigger: ha_operators::fsm::bug_fsm_op::BugRollbackTrigger,
        note: &str,
        linked_ticket: Option<&TicketCommitmentRef>,
        actor: &str,
    ) -> Result<Option<BugRecord>, KernelError> {
        let Some(existing) = self.get_bug_by_ref(bug) else {
            return Ok(None);
        };
        let action = ha_operators::fsm::bug_fsm_op::evaluate_bug_idle_rollback(
            ha_operators::fsm::bug_fsm_op::BugIdleRollbackFacts {
                current_status: existing.status,
                was_reopened: existing.reopen_count > 0,
                has_active_work,
                trigger,
            },
        )
        .map_err(KernelError::Invalid)?;
        let next_status = match action {
            ha_operators::fsm::bug_fsm_op::BugIdleRollbackAction::NoChange => return Ok(None),
            ha_operators::fsm::bug_fsm_op::BugIdleRollbackAction::RollbackToOpen => BugStatus::Open,
            ha_operators::fsm::bug_fsm_op::BugIdleRollbackAction::RollbackToReopened => {
                BugStatus::Reopened
            }
        };
        let mut data = BTreeMap::new();
        data.insert("status".into(), json!(next_status));
        Self::insert_non_empty(&mut data, "note", Some(note));
        Self::insert_non_empty(
            &mut data,
            "linkedTicketId",
            linked_ticket.map(TicketCommitmentRef::as_str),
        );
        let updated =
            self.append_bug_event_and_broadcast(bug, "bug.updated", data, actor)?;
        Ok(Some(updated))
    }

    pub(crate) fn update_bug_spec_by_ref(
        &self,
        bug: &BugArchiveRef,
        title: Option<&str>,
        description: Option<&str>,
        note: Option<&str>,
        evidence: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::bugs::update_bug_via_chip_ref(
            self,
            bug,
            BugChipPatch {
                title,
                description,
                note,
                evidence,
                updated_by,
                ..Default::default()
            },
        )
    }

    /// Build a compact structured truth block from typed `BugArchiveRef`s to inject into a
    /// dispatched Ticket/Task so agents pass `bugIds` instead of duplicating verbose prose.
    pub(crate) fn format_bugs_context_for_refs(&self, bugs: &[BugArchiveRef]) -> String {
        if bugs.is_empty() {
            return String::new();
        }
        let Some(all) = self.load_bug_ledger() else {
            return String::new();
        };
        let matched: Vec<BugRecord> = bugs
            .iter()
            .filter_map(|bug_ref| {
                all.iter()
                    .find(|b| {
                        b.project_id == bug_ref.project().as_str()
                            && b.bug_id.eq_ignore_ascii_case(bug_ref.bug_id())
                    })
                    .cloned()
            })
            .collect();
        ha_operators::bug_op::format_bugs_context(&matched)
    }

    /// Build a compact structured truth block from `bug_ids` to inject into a dispatched Ticket
    /// so agents pass `bugIds` instead of duplicating verbose problem prose.
    pub fn format_bugs_context_for_ticket(&self, bug_ids: &[String]) -> String {
        if bug_ids.is_empty() {
            return String::new();
        }
        let Some(all) = self.load_bug_ledger() else {
            return String::new();
        };
        let matched: Vec<BugRecord> = bug_ids
            .iter()
            .filter_map(|bid| all.iter().find(|b| b.bug_id.eq_ignore_ascii_case(bid.trim())).cloned())
            .collect();
        ha_operators::bug_op::format_bugs_context(&matched)
    }

    /// Dispatch Bugs from the Bug Center to their owning project's Explicit Agent.
    /// Single dispatch creates one intake Task; batch dispatch creates ONE batch intake Task
    /// per project carrying all selected bugIds. External Tickets are only reused, never synthesized.
    fn normalize_unique_bug_ids(bug_ids: &[String]) -> Result<Vec<String>, KernelError> {
        let mut unique_ids: Vec<String> = Vec::new();
        for raw in bug_ids {
            let clean = raw.trim().to_string();
            if !clean.is_empty() && !unique_ids.iter().any(|x| x.eq_ignore_ascii_case(&clean)) {
                unique_ids.push(clean);
            }
        }
        if unique_ids.is_empty() {
            return Err(KernelError::Invalid("bugIds must not be empty".into()));
        }
        Ok(unique_ids)
    }

    /// Kept `pub` as the single HTTP dispatch facade (`op_bug_dispatch_ticket` / `op_bug_dispatch_batch`):
    /// checks `is_restarting_freeze()`, normalizes IDs, collects per-bug errors, and delegates 100%
    /// through `dispatch_bug_via_chip_with_mode` / `dispatch_bugs_batch_to_explicit`.
    pub fn dispatch_bugs_to_explicit_with_force(
        self: &std::sync::Arc<Self>,
        bug_ids: &[String],
        actor: &str,
        force: bool,
    ) -> Result<Value, KernelError> {
        self.dispatch_bugs_inner(bug_ids, actor, false, force)
    }

    fn dispatch_bugs_inner(
        self: &std::sync::Arc<Self>,
        bug_ids: &[String],
        actor: &str,
        to_implicit: bool,
        force: bool,
    ) -> Result<Value, KernelError> {
        if self.is_restarting_freeze() {
            return Err(KernelError::Invalid(
                "守护进程正在重启更新，暂不能派发 Bug；请稍后重试".to_string(),
            ));
        }
        let unique_ids = Self::normalize_unique_bug_ids(bug_ids)?;
        if !to_implicit && unique_ids.len() > 1 {
            return crate::bugs::dispatch_bugs_batch_to_explicit(
                self, &unique_ids, actor, force,
            );
        }
        let mut dispatched = Vec::new();
        let mut errors = Vec::new();
        for bid in unique_ids {
            match crate::bugs::dispatch_bug_via_chip_with_mode(
                self, &bid, actor, to_implicit, force,
            ) {
                Ok(receipt) => dispatched.push(receipt),
                Err(error) => errors.push(json!({"bugId": bid, "error": error.to_string()})),
            }
        }
        Ok(json!({
            "ok": errors.is_empty(), "dispatchedCount": dispatched.len(),
            "errorCount": errors.len(), "dispatched": dispatched, "errors": errors,
        }))
    }

    pub(crate) fn new_audit_task_id() -> String {
        format!("audit-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
    }

    pub(crate) fn spawn_deep_audit_task(
        self: &std::sync::Arc<Self>,
        spec: DeepAuditTaskSpec,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let DeepAuditTaskSpec {
            task_id,
            title,
            directive,
            project_id,
            ticket_id,
            workspace_cwd,
            agent_key,
            dispatch_purpose,
        } = spec;
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                task_id,
                title,
                directive,
                project_id,
                parent_task_id: None,
                ticket_id,
                creator_id: Some("user".to_string()),
                initial_owner: Some(agent_key.clone()),
                agent_key: Some(agent_key),
                workspace_cwd,
                subagent_role: Some(ha_types::SubagentRole::Auditor),
                task_kind: Some(ha_types::TaskKind::Search),
                task_category: Some(ha_types::TaskCategory::DeepAudit),
                dispatch_purpose,
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }

    fn execute_admitted_audit_plan(
        self: &std::sync::Arc<Self>,
        mut plan: ha_operators::subjects::s2_bug_automation::AdmittedAuditTaskPlan,
    ) -> Result<crate::ProjectedTask, KernelError> {
        if plan.allocate_audit_task_id && plan.task_input.task_id.is_none() {
            plan.task_input.task_id = Some(Self::new_audit_task_id());
        }
        self.create_task(plan.task_input, true, crate::CreateTrustLevel::Internal)
    }

    pub fn create_bug_review_task(
        self: &std::sync::Arc<Self>,
        bug_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let bug = self
            .get_bug(bug_id)
            .ok_or_else(|| ha_types::KernelError::Invalid(format!("未找到 Bug 记录：{bug_id}")))?;
        let cwd = self.find_project_cwd(&bug.project_id);
        let plan = {
            let ctx = AuditTaskPlanContext {
                bug: Some(&bug),
                task: None,
                ticket: None,
                project_id: Some(&bug.project_id),
                workspace_cwd: cwd.as_deref(),
                focus_or_note: focus,
                linked_bugs: &[],
                linked_bug_records: &[],
                active_ticket_id: None,
            };
            let res = s2_audit_task_plan()
                .run(&ctx, AuditTaskPlanRequest { kind: AuditPlanKind::BugReview })
                .map_err(KernelError::Invalid)?;
            res
        };
        self.execute_admitted_audit_plan(plan)
    }

    pub fn create_project_code_review_task(
        self: &std::sync::Arc<Self>,
        project_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let pid = project_id.trim();
        let cwd = (!pid.is_empty()).then(|| self.find_project_cwd(pid)).flatten();
        let plan = {
            let ctx = AuditTaskPlanContext {
                bug: None,
                task: None,
                ticket: None,
                project_id: Some(pid),
                workspace_cwd: cwd.as_deref(),
                focus_or_note: focus,
                linked_bugs: &[],
                linked_bug_records: &[],
                active_ticket_id: None,
            };
            let res = s2_audit_task_plan()
                .run(&ctx, AuditTaskPlanRequest { kind: AuditPlanKind::ProjectCodeReview })
                .map_err(KernelError::Invalid)?;
            res
        };
        self.execute_admitted_audit_plan(plan)
    }

    /// Resolves all canonical Bug / Feature IDs associated with `task_id` via pure ancestry traversal.
    pub fn resolve_bug_ids_for_task(&self, task_id: &str) -> Vec<String> {
        let mut ancestry: Vec<ha_types::TaskSnapshot> = Vec::new();
        {
            let st = self.read_scheduler();
            let mut cur_id = Some(task_id.trim().to_string());
            for _ in 0..8 {
                let Some(tid) = cur_id.take().filter(|s| !s.is_empty()) else {
                    break;
                };
                if ancestry.iter().any(|s| s.task_id == tid) {
                    break;
                }
                let Some(snap) = st
                    .tasks
                    .get(&tid)
                    .cloned()
                    .or_else(|| self.store.rebuild_task_snapshot(&tid).map(Arc::new))
                else {
                    break;
                };
                cur_id = snap.parent_task_id.clone();
                ancestry.push(snap.as_ref().clone());
            }
        }
        let ticket_idx = self.load_ticket_ledger_index();
        let bug_ledger = self.load_bug_ledger().unwrap_or_default();
        resolve_bug_ids_for_task_ancestry(&ancestry, &ticket_idx.all, &bug_ledger)
    }

    pub fn create_task_audit(
        self: &std::sync::Arc<Self>,
        task_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let linked_bugs = self.resolve_bug_ids_for_task(task_id);
        if let Some(primary_bug_id) = linked_bugs.first() {
            let mut merged_focus = format!("来源已完成任务：{task_id}");
            if linked_bugs.len() > 1 {
                merged_focus.push_str(&format!("；同任务还关联：{}", linked_bugs[1..].join(", ")));
            }
            if let Some(extra) = parse_gate::first_non_empty(&[focus.as_deref()]) {
                merged_focus.push_str(&format!("\n{extra}"));
            }
            if let Ok(task) = self.create_bug_review_task(primary_bug_id, Some(&merged_focus)) {
                return Ok(task);
            }
        }

        let target = self
            .get_task(task_id)
            .ok_or_else(|| KernelError::Invalid(format!("未找到目标任务 {task_id}")))?;
        let plan = {
            let ctx = AuditTaskPlanContext {
                bug: None,
                task: Some(&target.snapshot),
                ticket: None,
                project_id: target.snapshot.project_id.as_deref(),
                workspace_cwd: target.snapshot.workspace_cwd.as_deref(),
                focus_or_note: focus,
                linked_bugs: &linked_bugs,
                linked_bug_records: &[],
                active_ticket_id: None,
            };
            let res = s2_audit_task_plan()
                .run(&ctx, AuditTaskPlanRequest { kind: AuditPlanKind::StandaloneTaskAudit })
                .map_err(KernelError::Invalid)?;
            res
        };
        self.execute_admitted_audit_plan(plan)
    }

    pub fn batch_review_completed_tasks(
        self: &std::sync::Arc<Self>,
        task_ids: &[String],
        focus: Option<&str>,
    ) -> Result<Value, KernelError> {
        let (bug_groups, unlinked_ids) =
            group_batch_review_targets(task_ids, |tid| self.resolve_bug_ids_for_task(tid))
                .map_err(KernelError::Invalid)?;
        let mut bug_anchored: Vec<Value> = Vec::new();
        let mut unlinked_tasks: Vec<Value> = Vec::new();
        let mut errors: Vec<Value> = Vec::new();

        for (bid, source_tids) in bug_groups {
            let bug_meta = self.get_bug(&bid);
            let mut merged_focus = format!("来源已完成任务：{}", source_tids.join(", "));
            if let Some(extra) = parse_gate::first_non_empty(&[focus.as_deref()]) {
                merged_focus.push_str(&format!("\n{extra}"));
            }
            match self.create_bug_review_task(&bid, Some(&merged_focus)) {
                Ok(review_task) => bug_anchored.push(json!({
                    "bugId": bid,
                    "kind": bug_meta.as_ref().map(|b| b.kind.clone()),
                    "title": bug_meta.as_ref().map(|b| b.title.clone()).unwrap_or_else(|| bid.clone()),
                    "taskIds": source_tids,
                    "reviewTaskId": review_task.snapshot.task_id,
                })),
                Err(e) => errors.push(json!({ "target": bid, "error": e.to_string() })),
            }
        }

        for tid in unlinked_ids {
            let title = self
                .get_task(&tid)
                .map(|t| t.snapshot.title)
                .unwrap_or_else(|| tid.clone());
            match self.create_task_audit(&tid, focus) {
                Ok(review_task) => unlinked_tasks.push(json!({
                    "taskId": tid,
                    "title": title,
                    "reviewTaskId": review_task.snapshot.task_id,
                })),
                Err(e) => errors.push(json!({ "target": tid, "error": e.to_string() })),
            }
        }

        Ok(json!({
            "ok": true,
            "dispatchedCount": bug_anchored.len() + unlinked_tasks.len(),
            "failedCount": errors.len(),
            "bugAnchored": bug_anchored,
            "unlinkedTasks": unlinked_tasks,
            "errors": errors,
        }))
    }

    pub fn create_ticket_audit(
        self: &std::sync::Arc<Self>,
        ticket_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let ticket = self
            .get_structured_ticket(ticket_id)
            .ok_or_else(|| KernelError::Invalid(format!("未找到目标 Ticket {ticket_id}")))?;
        let existing_tid = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| !t.archived && t.ticket_id.as_deref() == Some(ticket_id))
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.task_id.clone())
        };
        if let Some(tid) = existing_tid {
            return self.create_task_audit(&tid, focus);
        }
        let workspace_cwd = (!ticket.project_id.trim().is_empty())
            .then(|| self.find_project_cwd(&ticket.project_id))
            .flatten();
        let plan = {
            let ctx = AuditTaskPlanContext {
                bug: None,
                task: None,
                ticket: Some(&ticket),
                project_id: Some(&ticket.project_id),
                workspace_cwd: workspace_cwd.as_deref(),
                focus_or_note: focus,
                linked_bugs: &[],
                linked_bug_records: &[],
                active_ticket_id: None,
            };
            let res = s2_audit_task_plan()
                .run(&ctx, AuditTaskPlanRequest { kind: AuditPlanKind::TicketAudit })
                .map_err(KernelError::Invalid)?;
            res
        };
        self.execute_admitted_audit_plan(plan)
    }

    pub fn create_audit_rework_task(
        self: &std::sync::Arc<Self>,
        audit_task_id: &str,
        note: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let Some(audit_task) = self.get_task(audit_task_id) else {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("未找到审计任务 {audit_task_id}"),
            )));
        };
        let snap = &audit_task.snapshot;
        let proj_str = snap.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let linked_bugs = self.resolve_bug_ids_for_task(audit_task_id);
        let linked_bug_records: Vec<BugRecord> = linked_bugs
            .iter()
            .filter_map(|bid| self.get_bug(bid))
            .collect();
        let active_ticket_id = snap
            .ticket_id
            .as_deref()
            .and_then(|tid| self.get_structured_ticket(tid))
            .filter(|t| !t.status.is_terminal())
            .map(|t| t.ticket_id)
            .or_else(|| {
                linked_bugs
                    .iter()
                    .find_map(|bid| self.find_active_ticket_for_bug(proj_str, bid))
                    .map(|t| t.ticket_id)
            });
        let plan = {
            let ctx = AuditTaskPlanContext {
                bug: None,
                task: Some(snap),
                ticket: None,
                project_id: snap.project_id.as_deref(),
                workspace_cwd: snap.workspace_cwd.as_deref(),
                focus_or_note: note,
                linked_bugs: &linked_bugs,
                linked_bug_records: &linked_bug_records,
                active_ticket_id: active_ticket_id.as_deref(),
            };
            let res = s2_audit_task_plan()
                .run(&ctx, AuditTaskPlanRequest { kind: AuditPlanKind::AuditRework })
                .map_err(KernelError::Invalid)?;
            res
        };
        for bid in &plan.bug_ids_to_reopen {
            self.reopen_bug(
                bid,
                &format!("深度审计任务 {audit_task_id} 打回整改"),
                None,
                Some("auditor"),
                "user",
            )?;
        }
        self.execute_admitted_audit_plan(plan)
    }

    fn auto_dispatch_state_path(&self) -> PathBuf {
        self.config.data_root.join("auto-dispatch-state.json")
    }

    fn load_auto_dispatch_state(&self) -> BTreeMap<String, AutoDispatchProjectState> {
        ha_store::read_json_document(&self.auto_dispatch_state_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn mutate_auto_dispatch_state(
        &self,
        f: impl FnOnce(&mut BTreeMap<String, AutoDispatchProjectState>) -> bool,
    ) {
        if let Err(err) = ha_store::mutate_json_document(
            &self.auto_dispatch_state_path(),
            |map: &mut BTreeMap<String, AutoDispatchProjectState>| (f(map), ()),
        ) {
            eprintln!(
                "[ha-runtime][bugs] failed to persist auto-dispatch state {}: {err}",
                self.auto_dispatch_state_path().display()
            );
        }
    }

    fn record_auto_dispatch_state(
        &self,
        proj_id: &str,
        now_ms: i64,
        count: usize,
        ticket_ids: Vec<String>,
    ) {
        self.mutate_auto_dispatch_state(|map| {
            map.insert(
                proj_id.to_string(),
                AutoDispatchProjectState {
                    last_dispatched_at_ms: now_ms,
                    last_dispatched_count: count,
                    ticket_ids,
                },
            );
            true
        });
    }

    pub(crate) fn clear_auto_dispatch_cooldown(&self, proj_id: &str) {
        self.mutate_auto_dispatch_state(|map| map.remove(proj_id).is_some());
    }

    fn effective_dispatch_pool_health_tier(
        &self,
    ) -> ha_operators::provider_health_op::ProviderPoolHealthTier {
        resolve_effective_dispatch_pool_tier(
            self.provider_pool_health_tier(),
            self.role_health_tier("explicit"),
        )
    }

    fn collect_auto_dispatch_project_specs(
        &self,
        only_enabled: bool,
        audit_cooldown_secs: u64,
    ) -> Vec<AutoDispatchProjectSpec> {
        use std::time::Duration;
        let (projects, live_audit_projects): (Vec<crate::ProjectNode>, std::collections::HashSet<String>) = {
            let projs = {
                let ws_st = self.read_workspaces();
                ws_st
                    .workspaces
                    .global_projects
                    .iter()
                    .chain(ws_st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                    .filter(|p| !only_enabled || p.auto_audit_enabled || p.auto_dispatch_bugs_enabled)
                    .cloned()
                    .collect()
            };
            let live_audits = if only_enabled {
                let sched = self.read_scheduler();
                sched
                    .tasks
                    .values()
                    .filter(|t| {
                        !t.archived
                            && t.stage != Some(ha_types::TaskStage::Closed)
                            && !t.status.is_terminal()
                            && t.is_deep_audit()
                    })
                    .filter_map(|t| t.project_id.clone())
                    .collect()
            } else {
                std::collections::HashSet::new()
            };
            (projs, live_audits)
        };
        let cooldown_projects: std::collections::HashSet<String> = if only_enabled {
            let map = self.last_auto_audit.lock().unwrap_or_else(|e| e.into_inner());
            map.iter()
                .filter(|(_, t)| t.elapsed() < Duration::from_secs(audit_cooldown_secs))
                .map(|(k, _)| k.clone())
                .collect()
        } else {
            std::collections::HashSet::new()
        };

        projects
            .into_iter()
            .map(|p| {
                let canonical_pid = ha_types::canonical_project_id(&p.id);
                let resolved_cwd = (!p.cwd.trim().is_empty())
                    .then(|| p.cwd.trim().to_string())
                    .or_else(|| self.find_project_cwd(canonical_pid));
                AutoDispatchProjectSpec {
                    is_paused: only_enabled && self.is_project_paused(&p.id),
                    has_live_audit: live_audit_projects.contains(&p.id),
                    audit_within_cooldown: cooldown_projects.contains(&p.id),
                    id: p.id,
                    name: p.name,
                    cwd: p.cwd,
                    resolved_cwd,
                    auto_audit_enabled: p.auto_audit_enabled,
                    auto_audit_bug_threshold: p.auto_audit_bug_threshold,
                    auto_dispatch_bugs_enabled: p.auto_dispatch_bugs_enabled,
                    auto_dispatch_idle_threshold: p.auto_dispatch_idle_threshold,
                    auto_dispatch_cooldown_secs: p.auto_dispatch_cooldown_secs,
                }
            })
            .collect()
    }

    fn run_auto_dispatch_plan(
        &self,
        projects: &[AutoDispatchProjectSpec],
        now_ms: i64,
        dispatch_cooldown_env: Option<u64>,
        evaluate_automations: bool,
    ) -> ha_operators::subjects::s2_bug_automation::AdmittedBugAutoDispatchPlan {
        let pool_tier = self.effective_dispatch_pool_health_tier();
        let active_bugs = self.list_bugs(None, None, false);
        let ticket_idx = self.load_ticket_ledger_index();
        let in_flight_ticket_ids = self.compute_in_flight_ticket_ids(&ticket_idx.all);
        let persisted_states = self.load_auto_dispatch_state();
        let ctx = BugAutoDispatchContext {
            projects,
            active_bugs: &active_bugs,
            tickets: &ticket_idx.all,
            in_flight_ticket_ids: &in_flight_ticket_ids,
            persisted_states: &persisted_states,
        };
        let res = s2_bug_auto_dispatch_plan()
            .run(
                &ctx,
                BugAutoDispatchPlanRequest {
                    now_ms,
                    pool_tier,
                    dispatch_cooldown_env,
                    evaluate_automations,
                },
            )
            .expect("S2BugAutoDispatchPlan evaluation is infallible");
        res
    }

    pub fn get_auto_dispatch_status_map(&self) -> Value {
        let dispatch_cooldown_env = ha_config::env_tuning_table::env_tuning_u64(
            "HA_AUTO_DISPATCH_COOLDOWN_SECS",
        );
        let projects = self.collect_auto_dispatch_project_specs(false, 0);
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.run_auto_dispatch_plan(&projects, now_ms, dispatch_cooldown_env, false)
            .0
            .status_map
    }

    pub fn evaluate_project_automations(self: &std::sync::Arc<Self>) -> Value {
        if self.is_restarting_freeze() {
            return json!({ "ok": true, "evaluated": 0, "skipped": "restarting_freeze", "auditsTriggered": [], "bugsDispatched": [] });
        }
        use std::time::Instant;

        let audit_cooldown_secs = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_AUTO_AUDIT_COOLDOWN_SECS",
        );
        let dispatch_cooldown_env = ha_config::env_tuning_table::env_tuning_u64(
            "HA_AUTO_DISPATCH_COOLDOWN_SECS",
        );

        let projects = self.collect_auto_dispatch_project_specs(true, audit_cooldown_secs);
        if projects.is_empty() {
            return json!({ "ok": true, "evaluated": 0, "auditsTriggered": [], "bugsDispatched": [] });
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let plan = self.run_auto_dispatch_plan(&projects, now_ms, dispatch_cooldown_env, true);

        let mut audits_triggered: Vec<Value> = Vec::new();
        let mut bugs_dispatched: Vec<Value> = Vec::new();
        let mut dispatch_errors: Vec<Value> = Vec::new();

        for audit in plan.0.auto_audit_plans {
            if let Ok(first) = self.spawn_deep_audit_task(DeepAuditTaskSpec {
                task_id: Some(Self::new_audit_task_id()),
                title: audit.title,
                directive: audit.directive,
                project_id: Some(audit.canonical_project_id),
                ticket_id: None,
                workspace_cwd: audit.workspace_cwd,
                agent_key: audit.auditor_agent_key,
                dispatch_purpose: None,
            }) {
                self.last_auto_audit
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(audit.project_id.clone(), Instant::now());
                audits_triggered.push(json!({
                    "projectId": audit.project_id,
                    "taskId": first.snapshot.task_id,
                    "activeBugs": audit.active_bug_count,
                    "threshold": audit.threshold,
                }));
            }
        }

        for disp in plan.0.auto_dispatch_plans {
            match dispatch_bugs_batch_to_explicit(self, &disp.candidate_bug_ids, "auto-dispatch", false) {
                Ok(res) => {
                    if res["errorCount"].as_u64().unwrap_or(0) > 0 {
                        dispatch_errors.push(json!({"projectId": disp.project_id, "errors": res["errors"]}));
                    }
                    let accepted_count = res["dispatchedCount"].as_u64().unwrap_or(0) as usize;
                    if accepted_count == 0 {
                        continue;
                    }
                    let ticket_ids: Vec<String> = res
                        .get("dispatched")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    item.get("ticketId")
                                        .and_then(|s| s.as_str())
                                        .map(ToString::to_string)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.record_auto_dispatch_state(&disp.project_id, now_ms, accepted_count, ticket_ids);
                    bugs_dispatched.push(json!({
                        "projectId": disp.project_id,
                        "bugIds": disp.candidate_bug_ids,
                        "inProgressBugs": disp.in_progress_bugs,
                        "targetInProgress": disp.target_in_progress,
                        "cooldownSecs": disp.cooldown_secs,
                        "result": res,
                    }));
                }
                Err(error) => {
                    dispatch_errors.push(json!({"projectId": disp.project_id, "error": error.to_string()}));
                }
            }
        }

        json!({
            "ok": dispatch_errors.is_empty(),
            "auditsTriggered": audits_triggered,
            "bugsDispatched": bugs_dispatched,
            "dispatchErrors": dispatch_errors,
        })
    }
}



mod s2_archive_bridge {
    use super::{BugChipPatch, BugCreateChipInput};
    use super::*;
    use crate::CreateTrustLevel;
    use ha_operators::fsm::bug_fsm_op::{
        classify_bug_task_delivery_evidence, is_bug_child_delivery_backed_by_parent_review,
        is_bug_op_enabled, is_non_resolving_bug_delivery_outcome,
        is_task_eligible_for_bug_delivery_evidence, BugChildParentReviewFacts,
        BugDispatchReuseAction, BugOp, BugTaskDeliveryEvidenceFacts, BugTaskDeliveryEvidenceKind,
    };
    use ha_operators::fsm::{format_agent_error, AgentErrorCode};
    use ha_operators::review_op::AcceptanceConsumer;
    use ha_operators::subjects::s5_terminal_review_plan::snapshot_has_file_changes_pure;
    use ha_operators::subjects::s2_archive::{
        s2_bug_create, s2_bug_dispatch, s2_bug_transition, BugCreateRequest, BugDispatchRequest,
        BugTransitionRequest, DEFAULT_S2_BUG_CREATE_POLICY_TABLE, DEFAULT_S2_BUG_POLICY_TABLE,
    };
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{default_explicit_agent_for_project, TaskExecutionRef, TaskKind, TaskStage, TaskStatus};
    use std::collections::HashSet;
    use std::sync::Arc;


/// Adjudicates a Bug/Feature create via `s2_bug_create` and persists `bug.created` under `alloc.lock`.
pub fn create_bug_via_chip(
    rt: &KernelRuntime,
    input: BugCreateChipInput<'_>,
) -> Result<BugRecord, KernelError> {
    let BugCreateChipInput {
        project_id,
        kind,
        title,
        description,
        severity,
        source,
        tags,
        evidence,
        created_by,
    } = input;
    let candidate_pid = project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
    let project_exists =
        ha_types::is_global_project(candidate_pid) || rt.project_exists(candidate_pid);
    let admitted = s2_bug_create()
        .run(
            &DEFAULT_S2_BUG_CREATE_POLICY_TABLE,
            BugCreateRequest {
                project_id: project_id.map(str::to_string),
                project_exists,
                kind,
                title: title.to_string(),
                description: description.to_string(),
                severity: severity.map(str::to_string),
                created_by: created_by.to_string(),
            },
        )
        .map_err(KernelError::Invalid)?;

    rt.allocate_and_append_bug_created(admitted, source, tags, evidence)
}

/// Adjudicates a Bug/Feature transition/close via `S2_BUG_TRANSITION` (excluding `actor_task_id`
/// from self-blocking) and persists `bug.updated`.
/// Inputs for updating a Bug/Feature via the S2 transition chip.
pub struct UpdateBugChipInput<'a> {
    pub rt: &'a KernelRuntime,
    pub bug_id: &'a str,
    pub status: Option<BugStatus>,
    pub note: Option<&'a str>,
    pub evidence: Option<&'a str>,
    pub resolution: Option<&'a str>,
    pub linked_ticket_id: Option<&'a str>,
    pub discard: bool,
    pub actor_task_id: Option<&'a str>,
    pub updated_by: &'a str,
}

pub fn update_bug_via_chip(input: UpdateBugChipInput<'_>) -> Result<BugRecord, KernelError> {
    let UpdateBugChipInput {
        rt,
        bug_id,
        status,
        note,
        evidence,
        resolution,
        linked_ticket_id,
        discard,
        actor_task_id,
        updated_by,
    } = input;
    // Status writes are adjudicated against the journal's persisted state (`bugs.jsonl`).
    let Some(existing) = rt
        .list_bugs_raw(None, None, true)
        .into_iter()
        .find(|bug| bug.bug_id.eq_ignore_ascii_case(bug_id.trim()))
    else {
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("bug not found: {bug_id}"),
        )));
    };
    let project = ProjectScopeId::parse(&existing.project_id).map_err(KernelError::Invalid)?;
    let bug_ref = BugArchiveRef::new(&existing.bug_id, project).map_err(KernelError::Invalid)?;
    update_bug_with_existing_and_ref(
        rt,
        existing,
        &bug_ref,
        BugChipPatch {
            status,
            note,
            evidence,
            resolution,
            linked_ticket_id,
            discard,
            actor_task_id,
            updated_by,
            ..Default::default()
        },
    )
}

/// Typed `BugArchiveRef` entrypoint for `S2_BUG_TRANSITION` used by internal S2/S3 ledger callers.
pub(crate) fn update_bug_via_chip_ref(
    rt: &KernelRuntime,
    bug: &BugArchiveRef,
    patch: BugChipPatch<'_>,
) -> Result<BugRecord, KernelError> {
    let Some(existing) = rt.get_bug_by_ref(bug) else {
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("bug not found: {bug}"),
        )));
    };
    update_bug_with_existing_and_ref(rt, existing, bug, patch)
}

fn update_bug_with_existing_and_ref(
    rt: &KernelRuntime,
    existing: BugRecord,
    bug_ref: &BugArchiveRef,
    patch: BugChipPatch<'_>,
) -> Result<BugRecord, KernelError> {
    let BugChipPatch {
        status,
        title,
        description,
        note,
        evidence,
        resolution,
        linked_ticket_id,
        discard,
        actor_task_id,
        updated_by,
    } = patch;
    let closes_record = status.as_ref().is_some_and(|st| st.is_closed_like());
    let actor_tid = parse_gate::first_non_empty(&[actor_task_id.as_deref()]);
    let proj_tasks = if closes_record && !discard {
        rt.list_tasks(Some(bug_ref.project().as_str()))
    } else {
        Vec::new()
    };
    // Exclude the calling `actor_task_id` itself so a task closing its own Bug with
    // verified delivery does not self-block; OTHER distinct in-flight tasks still block.
    let live_task_ids: HashSet<String> = proj_tasks
        .iter()
        .filter(|t| {
            actor_tid != Some(t.snapshot.task_id.as_str())
                && !t.snapshot.archived
                && t.snapshot.stage != Some(TaskStage::Closed)
                && t.snapshot.status.is_in_flight()
                && t.snapshot.status != TaskStatus::ReadyForReview
        })
        .map(|t| t.snapshot.task_id.clone())
        .collect();
    let active_tkt_ids: Vec<String> = if closes_record && !discard {
        rt.list_structured_tickets_by_scope(Some(bug_ref.project()))
            .into_iter()
            .filter(|t| {
                !t.status.is_terminal()
                    && t.bug_ids
                        .iter()
                        .any(|b| b.eq_ignore_ascii_case(bug_ref.bug_id()))
                    && t.linked_task_id
                        .as_deref()
                        .is_some_and(|ltid| live_task_ids.contains(ltid))
            })
            .map(|t| t.ticket_id)
            .collect()
    } else {
        Vec::new()
    };
    let live_ticketless: Vec<String> = proj_tasks
        .iter()
        .filter(|t| {
            actor_tid != Some(t.snapshot.task_id.as_str())
                && !t.snapshot.archived
                && t.snapshot.stage != Some(TaskStage::Closed)
                && !KernelRuntime::is_shared_main_session_task(&t.snapshot)
                && t.snapshot.status.is_in_flight()
                && t.snapshot.status != TaskStatus::ReadyForReview
                && t.snapshot
                    .bug_ids
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(bug_ref.bug_id()))
        })
        .map(|t| t.snapshot.task_id.clone())
        .collect();
    let (has_verified_delivery_after_reopen, has_unverified_code_delivery) = if closes_record
        && !discard
    {
        let mut verified = false;
        let mut unverified_code = false;
        for s in proj_tasks.iter().map(|t| &t.snapshot) {
            let task_matches_bug_and_active_archive = !s.archived
                && s.bug_ids
                    .iter()
                    .any(|b| b.eq_ignore_ascii_case(bug_ref.bug_id()));
            let direct_eligible = is_task_eligible_for_bug_delivery_evidence(
                s,
                bug_ref.bug_id(),
                existing.reopened_at.as_deref(),
            );
            let is_review_or_audit_role = matches!(
                s.subagent_role,
                Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
            );
            let closed_after_reopen = existing.reopened_at.as_deref().is_none_or(|reopened| {
                s.closed_at
                    .as_deref()
                    .unwrap_or(s.updated_at.as_str())
                    > reopened
            });
            let parent_has_review = task_matches_bug_and_active_archive
                && !is_review_or_audit_role
                && closed_after_reopen
                && s.delivery_outcome
                    .is_some_and(|outcome| outcome.resolves_business_archive())
                && rt.parent_has_verified_review_for_bug_child(
                    s,
                    bug_ref.bug_id(),
                    existing.reopened_at.as_deref(),
                );
            let parent_review_eligible = is_bug_child_delivery_backed_by_parent_review(
                BugChildParentReviewFacts {
                    is_active_bug_child: task_matches_bug_and_active_archive
                        && s.parent_task_id
                            .as_deref()
                            .is_some_and(|p| !p.trim().is_empty()),
                    is_review_or_audit_role,
                    closed_after_reopen,
                    parent_has_valid_independent_review: parent_has_review,
                },
            );
            let eligible_for_reopen_evidence =
                task_matches_bug_and_active_archive && (direct_eligible || parent_review_eligible);
            let outcome_resolves_archive = eligible_for_reopen_evidence
                && s.delivery_outcome
                    .is_some_and(|outcome| outcome.resolves_business_archive());
            let acceptance_allowed = outcome_resolves_archive
                && (parent_review_eligible
                    || s.delivery_outcome.is_some_and(|outcome| {
                        rt.evaluate_task_delivery_acceptance(
                            &s.task_id,
                            AcceptanceConsumer::TaskCloseSucceeded,
                            Some(outcome),
                        )
                        .is_allowed()
                    }));
            let has_file_changes_or_non_resolving_outcome = task_matches_bug_and_active_archive
                && (snapshot_has_file_changes_pure(s)
                    || is_non_resolving_bug_delivery_outcome(s.delivery_outcome));
            match classify_bug_task_delivery_evidence(BugTaskDeliveryEvidenceFacts {
                task_matches_bug_and_active_archive,
                eligible_for_reopen_evidence,
                outcome_resolves_archive,
                acceptance_allowed,
                has_file_changes_or_non_resolving_outcome,
            }) {
                BugTaskDeliveryEvidenceKind::VerifiedDelivery => verified = true,
                BugTaskDeliveryEvidenceKind::UnverifiedNonResolving => unverified_code = true,
                BugTaskDeliveryEvidenceKind::Ignore => {}
            }
        }
        (verified, unverified_code)
    } else {
        (false, false)
    };

    let (admitted, plan) = s2_bug_transition()
        .run(
            &DEFAULT_S2_BUG_POLICY_TABLE,
            BugTransitionRequest {
                existing: &existing,
                target_status: status,
                discard,
                resolution,
                active_ticket_ids: &active_tkt_ids,
                live_task_ids: &live_ticketless,
                has_verified_delivery_after_reopen,
                has_unverified_code_delivery,
                from_zombie_ticket_reject: false,
            },
        )
        .map_err(KernelError::Invalid)?;

    let (bug_ref, _from, to, resolution) = admitted.into_parts();
    let mut data = BTreeMap::new();
    if plan.emit_status {
        data.insert("status".into(), json!(to));
    }
    KernelRuntime::insert_non_empty(&mut data, "title", title);
    KernelRuntime::insert_non_empty(&mut data, "description", description);
    KernelRuntime::insert_non_empty(&mut data, "note", note);
    KernelRuntime::insert_non_empty(&mut data, "evidence", evidence);
    if let Some(res) = &resolution {
        data.insert("resolution".into(), json!(res));
    }
    KernelRuntime::insert_non_empty(&mut data, "linkedTicketId", linked_ticket_id);
    if plan.closes_record {
        data.insert("discarded".into(), json!(plan.discard));
    }
    rt.append_bug_event_and_broadcast(&bug_ref, "bug.updated", data, updated_by)
}

fn append_bug_center_dispatch_chat(
    rt: &KernelRuntime,
    agent_key: &str,
    task_id: &str,
    directive: &str,
) {
    let incoming = format!("[来自 Bug 中心] {}", directive.trim());
    if !incoming.trim().is_empty() {
        rt.append_chat("user", &incoming, Some(agent_key), Some(task_id), &[]);
    }
}

fn bug_dispatch_creator_id(actor: &str) -> String {
    let trimmed = actor.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("user") {
        "bug-center".to_string()
    } else {
        trimmed.to_string()
    }
}

fn sync_reused_task_bug_ids(
    rt: &Arc<KernelRuntime>,
    task: &crate::ProjectedTask,
    expected_bug_ids: &[String],
) -> Result<(), KernelError> {
    let mut merged = task.snapshot.bug_ids.clone();
    let mut changed = false;
    for bid in expected_bug_ids {
        let trimmed = bid.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !merged.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            merged.push(trimmed.to_string());
            changed = true;
        }
    }
    if changed {
        let mut update = BTreeMap::new();
        update.insert("bugIds".into(), json!(merged));
        rt.persist_task_update(&task.snapshot.task_id, update)?;
    }
    Ok(())
}

/// Adjudicates one Bug/Feature dispatch via `S2_BUG_DISPATCH` under `dispatch.lock`
/// and creates/reuses the owning Task without synthesizing local Tickets.
pub fn dispatch_bug_via_chip(
    rt: &Arc<KernelRuntime>,
    bug_id: &str,
    actor: &str,
    to_implicit: bool,
) -> Result<Value, KernelError> {
    dispatch_bug_via_chip_with_mode(rt, bug_id, actor, to_implicit, false)
}

pub fn dispatch_bug_via_chip_with_mode(
    rt: &Arc<KernelRuntime>,
    bug_id: &str,
    actor: &str,
    to_implicit: bool,
    force: bool,
) -> Result<Value, KernelError> {
    rt.with_bug_dispatch_lock(|| -> Result<Value, KernelError> {
        let bug = rt
            .get_bug(bug_id)
            .ok_or_else(|| KernelError::Invalid(format!("未找到 Bug：{bug_id}")))?;
        let ticket = rt.find_active_ticket_for_bug(&bug.project_id, &bug.bug_id);
        let desired_agent = if to_implicit {
            ha_types::default_implicit_agent_for_project(&bug.project_id)
        } else {
            ha_types::default_explicit_agent_for_project(&bug.project_id)
        };
        let existing = rt.list_tasks(Some(&bug.project_id)).into_iter().find(|t| {
            let s = &t.snapshot;
            !s.archived
                && s.stage != Some(TaskStage::Closed)
                && s.task_category.is_standard()
                && s.subagent_role.is_none()
                && s.agent_key.as_deref() == Some(desired_agent.as_str())
                && (s
                    .bug_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&bug.bug_id))
                    || ticket
                        .as_ref()
                        .is_some_and(|tk| tk.linked_task_id.as_deref() == Some(&s.task_id)))
        });

        let (admitted, plan) = s2_bug_dispatch()
            .run(
                &DEFAULT_S2_BUG_POLICY_TABLE,
                BugDispatchRequest {
                    existing: &bug,
                    to_implicit,
                    has_active_ticket: ticket.is_some(),
                    has_existing_open_task: existing.is_some() && !force,
                },
            )
            .map_err(KernelError::Invalid)?;

        let (bug_ref, target) = admitted.into_parts();
        let project_ref = bug_ref.project();
        let explicit = default_explicit_agent_for_project(project_ref.as_str());
        let ticket_ref = ticket
            .as_ref()
            .map(|t| TicketCommitmentRef::new(&t.ticket_id, project_ref.clone()))
            .transpose()
            .map_err(KernelError::Invalid)?;
        let bug_context = rt.format_bugs_context_for_refs(std::slice::from_ref(&bug_ref));
        let bug_ids = vec![bug_ref.to_string()];
        let kind = bug.kind.as_str();

        let (reused, task) = match plan.reuse_action {
            BugDispatchReuseAction::WakeExplicitForExistingTicket => {
                let ticket = ticket.as_ref().ok_or_else(|| {
                    KernelError::Invalid(
                        "BUG_DISPATCH_REUSE_TABLE active ticket fact disappeared".into(),
                    )
                })?;
                let tkt_ref = ticket_ref.as_ref().ok_or_else(|| {
                    KernelError::Invalid("active ticket commitment ref missing".into())
                })?;
                let target_sid = rt.resolve_external_ingress_session_id(&explicit);
                let task = rt.create_task(
                    TaskCreateInput {
                        title: ticket.title.clone(),
                        directive: format!(
                            "继续处理已有外部委托 {tkt_ref}。用 task.create 绑定 ticketId 和 bugIds 派发隐式执行任务，完成真实验收后按原委托交回。\n{bug_context}"
                        ),
                        project_id: Some(project_ref.to_string()),
                        ticket_id: Some(tkt_ref.to_string()),
                        creator_id: Some(ticket.from_agent_key.clone()),
                        agent_key: Some(explicit.clone()),
                        session_id: Some(target_sid),
                        task_kind: Some(plan.task_kind),
                        delivery_event_id: Some(format!("event:ticket_received:{tkt_ref}")),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
                append_bug_center_dispatch_chat(
                    rt,
                    &explicit,
                    &task.snapshot.task_id,
                    &task.snapshot.directive,
                );
                return Ok(json!({
                    "bugId": bug_ref,
                    "ticketId": tkt_ref,
                    "taskId": task.snapshot.task_id,
                    "projectId": project_ref,
                    "explicitAgent": explicit,
                    "reused": true
                }));
            }
            BugDispatchReuseAction::ReuseExistingTask => {
                let task = existing.ok_or_else(|| {
                    KernelError::Invalid(
                        "BUG_DISPATCH_REUSE_TABLE open task fact disappeared".into(),
                    )
                })?;
                let status = task.snapshot.status;
                let active_ok = matches!(
                    status,
                    TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
                );
                if !active_ok {
                    return Err(KernelError::Invalid(format!(
                        "Bug {} 已有任务 {} 处于 {}，复用不会重新触发执行；如需重新投递请使用「强制再派发」",
                        bug.bug_id,
                        task.snapshot.task_id,
                        format!("{status:?}")
                    )));
                }
                append_bug_center_dispatch_chat(
                    rt,
                    &explicit,
                    &task.snapshot.task_id,
                    &format!("已再次派发 {bug_ref}（复用已有任务）"),
                );
                (true, task)
            }
            BugDispatchReuseAction::CreateExplicitIntakeTask => {
                let directive = format!(
                    "来自 Bug 中心的处理请求（{actor}）：请作为项目交互 Agent 接单 {bug_ref}。用 task.create 将明确 taskKind=\"{kind}\" 与 bugIds=[\"{bug_ref}\"] 交给独立隐式 Agent；保持本接单任务的父子关系，验收后正式关闭任务并更新业务档案。"
                );
                let full_directive = format!("{directive}\n\n{bug_context}");
                let existing_task_ids: std::collections::HashSet<String> = rt
                    .list_tasks(Some(project_ref.as_str()))
                    .into_iter()
                    .map(|t| t.snapshot.task_id)
                    .collect();
                let target_sid = rt.resolve_external_ingress_session_id(&target);
                let task = rt.create_task(
                    TaskCreateInput {
                        title: format!("[{bug_ref}] {}", bug.title),
                        directive: full_directive.clone(),
                        project_id: Some(project_ref.to_string()),
                        ticket_id: None,
                        bug_ids: bug_ids.clone(),
                        canonical_dispatch_kind: Some(plan.canonical_kind.to_string()),
                        creator_id: Some(bug_dispatch_creator_id(actor)),
                        initial_owner: Some(target.clone()),
                        agent_key: Some(target),
                        session_id: Some(target_sid),
                        workspace_cwd: rt.find_project_cwd(project_ref.as_str()),
                        task_kind: Some(plan.task_kind),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
                sync_reused_task_bug_ids(rt, &task, &bug_ids)?;
                let reused_main = existing_task_ids.contains(&task.snapshot.task_id);
                append_bug_center_dispatch_chat(
                    rt,
                    task.snapshot.agent_key.as_deref().unwrap_or(explicit.as_str()),
                    &task.snapshot.task_id,
                    &full_directive,
                );
                (reused_main, task)
            }
            BugDispatchReuseAction::CreateImplicitExecutionTask => {
                let directive = format!(
                    "项目自动派单（{actor}）：处理 {bug_ref}。在独立工作树完成根因修复、真实入口验证和独立审查，交回 {explicit} 验收。通过 task.close 与 bug.update 正式收口。"
                );
                let ticket_instruction = ticket_ref
                    .as_ref()
                    .map(|tkt| {
                        format!(
                            "\n保留已有外部委托 {tkt}，执行任务绑定该 ticketId，验收后按委托合同关闭该 Ticket。"
                        )
                    })
                    .unwrap_or_default();
                let task = rt.create_task(
                    TaskCreateInput {
                        title: format!("[{bug_ref}] {}", bug.title),
                        directive: format!("{directive}{ticket_instruction}\n\n{bug_context}"),
                        project_id: Some(project_ref.to_string()),
                        ticket_id: ticket_ref.as_ref().map(ToString::to_string),
                        bug_ids,
                        canonical_dispatch_kind: Some(plan.canonical_kind.to_string()),
                        creator_id: Some(explicit.clone()),
                        initial_owner: Some(target.clone()),
                        agent_key: Some(target),
                        workspace_cwd: rt.find_project_cwd(project_ref.as_str()),
                        task_kind: Some(plan.task_kind),
                        ..Default::default()
                    },
                    false,
                    CreateTrustLevel::Internal,
                )?;
                (false, task)
            }
        };

        let task_ref = TaskExecutionRef::new(&task.snapshot.task_id, Some(project_ref.clone()))
            .map_err(KernelError::Invalid)?;
        if to_implicit && task.snapshot.ticket_id.is_some() {
            if let Some(ref tkt_ref) = ticket_ref {
                rt.update_structured_ticket_by_ref(
                    tkt_ref,
                    &explicit,
                    Some(ha_types::TicketStatus::InProgress),
                    Some(&task_ref),
                    None,
                )?;
            }
        }
        if is_bug_op_enabled(bug.status, BugOp::StartProgress) {
            update_bug_via_chip_ref(
                rt,
                &bug_ref,
                BugChipPatch {
                    status: Some(BugStatus::InProgress),
                    updated_by: actor,
                    ..Default::default()
                },
            )?;
        }
        if task.snapshot.status == TaskStatus::Created {
            rt.enqueue_created_task_verified(task_ref.as_str(), &explicit)?;
        } else if task.snapshot.status == TaskStatus::Queued {
            // Re-dispatch of an already queued bug task must still actively wake the
            // explicit Agent queue (never leave it parked after a daemon freeze/restart).
            let queued_in_queue = {
                let st = rt.read_scheduler();
                st.queue.iter().any(|id| id == &task.snapshot.task_id)
            };
            if !queued_in_queue {
                let mut st = rt.write_scheduler();
                if !st.active.contains(&task.snapshot.task_id)
                    && st.tasks.contains_key(&task.snapshot.task_id)
                {
                    st.queue.push_back(task.snapshot.task_id.clone());
                }
            }
            rt.drain_queue();
        }
        let after = rt
            .get_task(task_ref.as_str())
            .map(|p| p.snapshot)
            .unwrap_or_else(|| task.snapshot.clone());
        let delivery_state = match after.status {
            TaskStatus::Running => "running",
            TaskStatus::Queued => "queued",
            TaskStatus::Created => "created_waiting_resume",
            _ => "accepted",
        };
        Ok(json!({
            "bugId": bug_ref,
            "taskId": task_ref,
            "ticketId": ticket_ref,
            "projectId": project_ref,
            "explicitAgent": explicit,
            "agentKey": after.agent_key,
            "reused": reused,
            "forced": force,
            "deliveryState": delivery_state,
            "taskStatus": after.status,
        }))
    })
}

/// Batch dispatch: ALL ticketless Bugs belonging to one project become ONE Explicit
/// intake Task carrying every selected bugId. The project interaction Agent then
/// splits/delegates to Implicit leaders via task.create; it never receives N
/// separate Explicit intake Tasks for one batch click.
pub fn dispatch_bugs_batch_to_explicit(
    rt: &Arc<KernelRuntime>,
    bug_ids: &[String],
    actor: &str,
    force: bool,
) -> Result<Value, KernelError> {
    rt.with_bug_dispatch_lock(|| -> Result<Value, KernelError> {
        let mut issues: Vec<Value> = Vec::new();
        let mut by_project: BTreeMap<String, Vec<BugRecord>> = BTreeMap::new();
        for bid in bug_ids {
            match rt.get_bug(bid) {
                Some(bug) => by_project.entry(bug.project_id.clone()).or_default().push(bug),
                None => issues.push(json!({"bugId": bid, "error": format!("未找到 Bug：{bid}")})),
            }
        }

        let mut dispatched: Vec<Value> = Vec::new();
        let mut errors: Vec<Value> = Vec::new();
        let mut batches: Vec<Value> = Vec::new();

        for (project_id, project_bugs) in by_project {
            let explicit = default_explicit_agent_for_project(&project_id);
            let project_ref = ProjectScopeId::parse(&project_id).map_err(KernelError::Invalid)?;
            let mut valid: Vec<(BugRecord, BugArchiveRef, TaskKind, String)> = Vec::new();
            for bug in project_bugs {
                if rt.find_active_ticket_for_bug(&bug.project_id, &bug.bug_id).is_some() {
                    errors.push(json!({
                        "bugId": bug.bug_id,
                        "error": "该 Bug 已关联活动 Ticket；请单独派发以便任务绑定工单合同"
                    }));
                    continue;
                }
                let admitted_plan = s2_bug_dispatch().run(
                    &DEFAULT_S2_BUG_POLICY_TABLE,
                    BugDispatchRequest { existing: &bug, to_implicit: false, has_active_ticket: false, has_existing_open_task: false, },
                );
                match admitted_plan {
                    Ok((admitted, plan)) => {
                        let (bug_ref, _target) = admitted.into_parts();
                        valid.push((
                            bug,
                            bug_ref,
                            plan.task_kind,
                            plan.canonical_kind.to_string(),
                        ));
                    }
                    Err(reason) => errors.push(json!({"bugId": bug.bug_id, "error": reason})),
                }
            }
            if valid.is_empty() {
                continue;
            }

            let existing_tasks = rt.list_tasks(Some(&project_id));
            let mut reused_groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            let mut new_indices: Vec<usize> = Vec::new();
            if force {
                new_indices.extend(0..valid.len());
            } else {
                for (idx, (bug, _, _, _)) in valid.iter().enumerate() {
                    let existing = existing_tasks.iter().find(|t| {
                        let s = &t.snapshot;
                        !s.archived
                            && s.stage != Some(TaskStage::Closed)
                            && s.task_category.is_standard()
                            && s.subagent_role.is_none()
                            && s.agent_key.as_deref() == Some(explicit.as_str())
                            && s.bug_ids.iter().any(|id| id.eq_ignore_ascii_case(&bug.bug_id))
                    });
                    match existing {
                        Some(t) if matches!(
                            t.snapshot.status,
                            TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
                        ) => {
                            reused_groups
                                .entry(t.snapshot.task_id.clone())
                                .or_default()
                                .push(idx);
                        }
                        Some(t) => {
                            errors.push(json!({
                                "bugId": bug.bug_id,
                                "error": format!(
                                    "Bug {} 已有任务 {} 处于 {:?}，复用不会重新触发执行；如需重新投递请使用「强制再派发」",
                                    bug.bug_id, t.snapshot.task_id, t.snapshot.status
                                )
                            }));
                        }
                        None => new_indices.push(idx),
                    }
                }
            }

            // Reuse active Explicit tasks (each selected bug already belongs to it).
            for (task_id, indices) in reused_groups {
                for &idx in &indices {
                    let (bug, bug_ref, _, _) = &valid[idx];
                    if is_bug_op_enabled(bug.status, BugOp::StartProgress) {
                        update_bug_via_chip_ref(
                            rt,
                            bug_ref,
                            BugChipPatch {
                                status: Some(BugStatus::InProgress),
                                updated_by: actor,
                                ..Default::default()
                            },
                        )?;
                    }
                }
                let task = rt.get_task(task_id.as_str()).ok_or_else(|| {
                    KernelError::UnknownTask(task_id.clone())
                })?;
                match task.snapshot.status {
                    TaskStatus::Created => {
                        rt.enqueue_created_task_verified(task_id.as_str(), &explicit)?;
                    }
                    TaskStatus::Queued => {
                        let queued = {
                            let st = rt.read_scheduler();
                            st.queue.iter().any(|id| id == &task_id)
                        };
                        if !queued {
                            let mut st = rt.write_scheduler();
                            if !st.active.contains(&task_id) && st.tasks.contains_key(&task_id) {
                                st.queue.push_back(task_id.clone());
                            }
                        }
                        rt.drain_queue();
                    }
                    _ => {}
                }
                let after = rt
                    .get_task(task_id.as_str())
                    .map(|p| p.snapshot)
                    .unwrap_or_else(|| task.snapshot.clone());
                let delivery_state = match after.status {
                    TaskStatus::Running => "running",
                    TaskStatus::Queued => "queued",
                    TaskStatus::Created => "created_waiting_resume",
                    _ => "accepted",
                };
                let group_ids: Vec<String> = indices
                    .iter()
                    .map(|&idx| valid[idx].0.bug_id.clone())
                    .collect();
                append_bug_center_dispatch_chat(
                    rt,
                    &explicit,
                    &task_id,
                    &format!("已再次派发本批次 Bug：{}", group_ids.join("、")),
                );
                for &idx in &indices {
                    let bug = &valid[idx].0;
                    dispatched.push(json!({
                        "bugId": bug.bug_id,
                        "taskId": after.task_id,
                        "ticketId": Value::Null,
                        "projectId": project_ref.as_str(),
                        "explicitAgent": explicit,
                        "agentKey": after.agent_key,
                        "reused": true,
                        "forced": force,
                        "batch": true,
                        "batchSize": group_ids.len(),
                        "deliveryState": delivery_state,
                        "taskStatus": after.status,
                    }));
                }
                batches.push(json!({
                    "taskId": after.task_id,
                    "projectId": project_ref.as_str(),
                    "bugIds": group_ids,
                    "reused": true,
                    "forced": force,
                    "deliveryState": delivery_state,
                    "taskStatus": after.status,
                }));
            }

            // All remaining ticketless Bugs become ONE Explicit batch intake task.
            if !new_indices.is_empty() {
                let n = new_indices.len();
                let ids: Vec<String> = new_indices
                    .iter()
                    .map(|&idx| valid[idx].0.bug_id.clone())
                    .collect();
                let refs: Vec<BugArchiveRef> = new_indices
                    .iter()
                    .map(|&idx| valid[idx].1.clone())
                    .collect();
                let first = &valid[new_indices[0]];
                let bug_list = ids.join("、");
                let context = rt.format_bugs_context_for_refs(&refs);
                let directive = format!(
                    "来自 Bug 中心的批量处理请求（{actor}）：请作为项目交互 Agent 一次性接单本批次 {n} 个 Bug：{bug_list}。请使用 task.create 把每个 Bug 交给独立隐式 Agent（子任务保留各自 taskKind 与 bugIds；若适合也可合并子批次），等待各 Leader 交付并真实验收后，正式关闭本批次任务并更新所有 Bug 业务档案。"
                );
                let full_directive = format!("{directive}\n\n{context}");
                let existing_task_ids: std::collections::HashSet<String> = existing_tasks
                    .iter()
                    .map(|t| t.snapshot.task_id.clone())
                    .collect();
                let target_sid = rt.resolve_external_ingress_session_id(&explicit);
                let task = rt.create_task(
                    TaskCreateInput {
                        title: format!("[Bug 批量派发] {n} 个 Bug"),
                        directive: full_directive.clone(),
                        project_id: Some(project_ref.to_string()),
                        ticket_id: None,
                        bug_ids: ids.clone(),
                        canonical_dispatch_kind: Some(first.3.clone()),
                        creator_id: Some(bug_dispatch_creator_id(actor)),
                        initial_owner: Some(explicit.clone()),
                        agent_key: Some(explicit.clone()),
                        session_id: Some(target_sid),
                        workspace_cwd: rt.find_project_cwd(project_ref.as_str()),
                        task_kind: Some(first.2),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
                sync_reused_task_bug_ids(rt, &task, &ids)?;
                let task_id = task.snapshot.task_id.clone();
                let reused_main = existing_task_ids.contains(&task_id);
                append_bug_center_dispatch_chat(
                    rt,
                    task.snapshot.agent_key.as_deref().unwrap_or(explicit.as_str()),
                    &task_id,
                    &full_directive,
                );
                for &idx in &new_indices {
                    let (bug, bug_ref, _, _) = &valid[idx];
                    if is_bug_op_enabled(bug.status, BugOp::StartProgress) {
                        update_bug_via_chip_ref(
                            rt,
                            bug_ref,
                            BugChipPatch {
                                status: Some(BugStatus::InProgress),
                                updated_by: actor,
                                ..Default::default()
                            },
                        )?;
                    }
                }
                if task.snapshot.status == TaskStatus::Created {
                    rt.enqueue_created_task_verified(task_id.as_str(), &explicit)?;
                } else if task.snapshot.status == TaskStatus::Queued {
                    let queued = {
                        let st = rt.read_scheduler();
                        st.queue.iter().any(|id| id == &task_id)
                    };
                    if !queued {
                        let mut st = rt.write_scheduler();
                        if !st.active.contains(&task_id) && st.tasks.contains_key(&task_id) {
                            st.queue.push_back(task_id.clone());
                        }
                    }
                    rt.drain_queue();
                }
                let after = rt
                    .get_task(task_id.as_str())
                    .map(|p| p.snapshot)
                    .unwrap_or_else(|| task.snapshot.clone());
                let delivery_state = match after.status {
                    TaskStatus::Running => "running",
                    TaskStatus::Queued => "queued",
                    TaskStatus::Created => "created_waiting_resume",
                    _ => "accepted",
                };
                for &idx in &new_indices {
                    let bug = &valid[idx].0;
                    dispatched.push(json!({
                        "bugId": bug.bug_id,
                        "taskId": after.task_id,
                        "ticketId": Value::Null,
                        "projectId": project_ref.as_str(),
                        "explicitAgent": explicit,
                        "agentKey": after.agent_key,
                        "reused": reused_main,
                        "forced": force,
                        "batch": true,
                        "batchSize": n,
                        "deliveryState": delivery_state,
                        "taskStatus": after.status,
                    }));
                }
                batches.push(json!({
                    "taskId": after.task_id,
                    "projectId": project_ref.as_str(),
                    "bugIds": ids,
                    "reused": reused_main,
                    "forced": force,
                    "deliveryState": delivery_state,
                    "taskStatus": after.status,
                }));
            }
        }

        errors.extend(issues);
        Ok(json!({
            "ok": errors.is_empty(),
            "dispatchedCount": dispatched.len(),
            "errorCount": errors.len(),
            "dispatched": dispatched,
            "errors": errors,
            "taskCount": batches.len(),
            "batches": batches,
        }))
    })
}

}
#[derive(Debug, Clone, Default)]
pub struct BugViewQuery<'a> {
    pub project_id: Option<&'a str>,
    pub kind_filter: Option<ha_types::BugKind>,
    pub include_closed: bool,
    pub status_group: Option<&'a str>,
    pub query: &'a str,
    pub limit: Option<usize>,
    pub offset: usize,
}

#[derive(Debug, Clone)]
pub struct BugCreateChipInput<'a> {
    pub project_id: Option<&'a str>,
    pub kind: ha_types::BugKind,
    pub title: &'a str,
    pub description: &'a str,
    pub severity: Option<&'a str>,
    pub source: Option<&'a str>,
    pub tags: Vec<String>,
    pub evidence: Vec<String>,
    pub created_by: &'a str,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct BugChipPatch<'a> {
    pub status: Option<ha_types::BugStatus>,
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub note: Option<&'a str>,
    pub evidence: Option<&'a str>,
    pub resolution: Option<&'a str>,
    pub linked_ticket_id: Option<&'a str>,
    pub discard: bool,
    pub actor_task_id: Option<&'a str>,
    pub updated_by: &'a str,
}

#[derive(Debug, Clone)]
pub(crate) struct DeepAuditTaskSpec {
    pub task_id: Option<String>,
    pub title: String,
    pub directive: String,
    pub project_id: Option<String>,
    pub ticket_id: Option<String>,
    pub workspace_cwd: Option<String>,
    pub agent_key: String,
    pub dispatch_purpose: Option<ha_types::DispatchPurpose>,
}

pub use s2_archive_bridge::{create_bug_via_chip, dispatch_bug_via_chip, dispatch_bug_via_chip_with_mode, dispatch_bugs_batch_to_explicit, update_bug_via_chip, UpdateBugChipInput};
pub(crate) use s2_archive_bridge::update_bug_via_chip_ref;
