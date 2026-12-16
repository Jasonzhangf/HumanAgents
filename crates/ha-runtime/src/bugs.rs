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

impl KernelRuntime {
    fn bugs_journal_path(&self) -> PathBuf {
        self.config.data_root.join("bugs.jsonl")
    }

    fn read_bugs_map<R>(&self, f: impl FnOnce(&[BugRecord]) -> R) -> Option<R> {
        let path = self.bugs_journal_path();
        self.bugs_cache.read_or_load_map(
            &path,
            |p| {
                let entries = self.store.replay(p);
                ha_operators::bug_op::fold_bug_journal(entries, None, None, true)
            },
            |all| f(all.as_slice()),
        )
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
        self.read_state().tasks.values().any(|task| {
            !task.archived && task.stage != Some(ha_types::TaskStage::Closed)
                && task.task_category.is_standard()
                && task.bug_ids.iter().any(|id| id.eq_ignore_ascii_case(bug.bug_id()))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn project_bug_view(
        &self,
        project_id: Option<&str>,
        kind_filter: Option<BugKind>,
        include_closed: bool,
        status_group: Option<&str>,
        query: &str,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<ha_types::AdmittedBugViewProjection, KernelError> {
        crate::subjects::s11_projection::project_bug_view(
            self,
            project_id,
            kind_filter,
            include_closed,
            status_group,
            query,
            limit,
            offset,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_bug(
        &self,
        project_id: Option<&str>,
        kind: BugKind,
        title: &str,
        description: &str,
        severity: Option<&str>,
        source: Option<&str>,
        tags: Vec<String>,
        evidence: Vec<String>,
        created_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::subjects::s2_archive::create_bug_via_chip(
            self,
            project_id,
            kind,
            title,
            description,
            severity,
            source,
            tags,
            evidence,
            created_by,
        )
    }

    pub(crate) fn insert_non_empty(
        data: &mut BTreeMap<String, Value>,
        key: &str,
        val: Option<&str>,
    ) {
        if let Some(clean) = val.map(str::trim).filter(|s| !s.is_empty()) {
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
                let bug_id = self.next_bug_id(&admitted.project, &admitted.kind);
                let bug_ref = BugArchiveRef::new(&bug_id, admitted.project.clone())
                    .map_err(KernelError::Invalid)?;
                let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let rec = BugRecord {
                    bug_id: bug_ref.into(),
                    project_id: admitted.project.into(),
                    kind: admitted.kind,
                    title: admitted.title,
                    description: admitted.description,
                    status: BugStatus::Open,
                    severity: Some(admitted.severity),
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
                    created_by: admitted.created_by,
                    created_at: now.clone(),
                    updated_at: now,
                };
                let obj = serde_json::to_value(&rec)?;
                let data: BTreeMap<String, Value> = obj
                    .as_object()
                    .cloned()
                    .map(|m| m.into_iter().collect())
                    .unwrap_or_default();
                self.store
                    .append(&self.bugs_journal_path(), "bug.created", data)?;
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
                None,
                Some(reason),
                evidence,
                None,
                None,
                updated_by,
            );
        }
        let mut data = BTreeMap::new();
        data.insert("reason".into(), Value::String(reason.trim().to_string()));
        Self::insert_non_empty(&mut data, "evidence", evidence);
        Self::insert_non_empty(&mut data, "source", source);
        self.append_bug_event_and_broadcast(&bug_ref, "bug.reopened", data, updated_by)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_bug_by_ref(
        &self,
        bug: &BugArchiveRef,
        status: Option<BugStatus>,
        note: Option<&str>,
        evidence: Option<&str>,
        resolution: Option<&str>,
        linked_ticket: Option<&TicketCommitmentRef>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::subjects::s2_archive::update_bug_via_chip_ref(
            self,
            bug,
            status,
            note,
            evidence,
            resolution,
            linked_ticket,
            false,
            None,
            updated_by,
        )
    }

    pub fn update_bug(
        &self,
        bug_id: &str,
        status: Option<BugStatus>,
        note: Option<&str>,
        evidence: Option<&str>,
        resolution: Option<&str>,
        linked_ticket_id: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::subjects::s2_archive::update_bug_via_chip(
            self,
            bug_id,
            status,
            note,
            evidence,
            resolution,
            linked_ticket_id,
            false,
            None,
            updated_by,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_bug_with_actor(
        &self,
        bug_id: &str,
        status: Option<BugStatus>,
        note: Option<&str>,
        evidence: Option<&str>,
        resolution: Option<&str>,
        linked_ticket_id: Option<&str>,
        actor_task_id: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::subjects::s2_archive::update_bug_via_chip(
            self,
            bug_id,
            status,
            note,
            evidence,
            resolution,
            linked_ticket_id,
            false,
            actor_task_id,
            updated_by,
        )
    }

    pub fn update_bug_with_discard(
        &self,
        bug_id: &str,
        status: Option<BugStatus>,
        note: Option<&str>,
        evidence: Option<&str>,
        resolution: Option<&str>,
        linked_ticket_id: Option<&str>,
        discard: bool,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::subjects::s2_archive::update_bug_via_chip(
            self,
            bug_id,
            status,
            note,
            evidence,
            resolution,
            linked_ticket_id,
            discard,
            None,
            updated_by,
        )
    }

    pub fn discard_bug(
        &self,
        bug_id: &str,
        note: Option<&str>,
        evidence: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        crate::subjects::s2_archive::update_bug_via_chip(
            self,
            bug_id,
            Some(BugStatus::Closed),
            note,
            evidence,
            None,
            None,
            true,
            None,
            updated_by,
        )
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
        if self.get_bug_by_ref(bug).is_none() {
            return Err(KernelError::Invalid(format!("bug not found: {bug}")));
        }
        let mut data = BTreeMap::new();
        Self::insert_non_empty(&mut data, "title", title);
        Self::insert_non_empty(&mut data, "description", description);
        Self::insert_non_empty(&mut data, "note", note);
        Self::insert_non_empty(&mut data, "evidence", evidence);
        self.append_bug_event_and_broadcast(bug, "bug.updated", data, updated_by)
    }

    /// Build a compact structured truth block from typed `BugArchiveRef`s to inject into a
    /// dispatched Ticket/Task so agents pass `bugIds` instead of duplicating verbose prose.
    pub(crate) fn format_bugs_context_for_refs(&self, bugs: &[BugArchiveRef]) -> String {
        if bugs.is_empty() {
            return String::new();
        }
        let all = self.list_bugs_raw(None, None, true);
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
        let all = self.list_bugs(None, None, true);
        let matched: Vec<BugRecord> = bug_ids
            .iter()
            .filter_map(|bid| all.iter().find(|b| b.bug_id.eq_ignore_ascii_case(bid.trim())).cloned())
            .collect();
        ha_operators::bug_op::format_bugs_context(&matched)
    }

    /// Dispatch 1..N bugs from the Bug Center to their owning project's Explicit Agent.
    /// Persists a dedicated Task per archive; external Tickets are only reused, never synthesized.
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

    pub fn dispatch_bugs_to_explicit(
        self: &std::sync::Arc<Self>,
        bug_ids: &[String],
        actor: &str,
    ) -> Result<Value, KernelError> {
        self.dispatch_bugs_inner(bug_ids, actor, false)
    }

    pub fn dispatch_bugs_to_implicit(
        self: &std::sync::Arc<Self>,
        bug_ids: &[String],
        actor: &str,
    ) -> Result<Value, KernelError> {
        self.dispatch_bugs_inner(bug_ids, actor, true)
    }

    fn dispatch_bugs_inner(
        self: &std::sync::Arc<Self>,
        bug_ids: &[String],
        actor: &str,
        to_implicit: bool,
    ) -> Result<Value, KernelError> {
        let unique_ids = Self::normalize_unique_bug_ids(bug_ids)?;
        let mut dispatched = Vec::new();
        let mut errors = Vec::new();
        for bid in unique_ids {
            match crate::subjects::s2_archive::dispatch_bug_via_chip(self, &bid, actor, to_implicit)
            {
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
        task_id: Option<String>,
        title: String,
        directive: String,
        project_id: Option<String>,
        ticket_id: Option<String>,
        workspace_cwd: Option<String>,
        agent_key: String,
        dispatch_purpose: Option<ha_types::DispatchPurpose>,
    ) -> Result<crate::ProjectedTask, KernelError> {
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
            let st = self.read_state();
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
                    .or_else(|| self.store.rebuild_task_snapshot(&tid))
                else {
                    break;
                };
                cur_id = snap.parent_task_id.clone();
                ancestry.push(snap);
            }
        }
        let tickets = self.list_structured_tickets(None);
        let all_bugs = self.list_bugs_raw(None, None, true);
        resolve_bug_ids_for_task_ancestry(&ancestry, &tickets, &all_bugs)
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
            if let Some(extra) = focus.map(str::trim).filter(|s| !s.is_empty()) {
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
            if let Some(extra) = focus.map(str::trim).filter(|s| !s.is_empty()) {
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
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .ok_or_else(|| KernelError::Invalid(format!("未找到目标 Ticket {ticket_id}")))?;
        if let Some(existing) = self
            .list_tasks(None)
            .into_iter()
            .find(|t| t.snapshot.ticket_id.as_deref() == Some(ticket_id))
        {
            return self.create_task_audit(&existing.snapshot.task_id, focus);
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

    pub fn clear_auto_dispatch_cooldown(&self, proj_id: &str) {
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
            let st = self.read_state();
            let projs = st
                .workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .filter(|p| !only_enabled || p.auto_audit_enabled || p.auto_dispatch_bugs_enabled)
                .cloned()
                .collect();
            let live_audits = if only_enabled {
                st.tasks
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

    pub fn get_auto_dispatch_status_map(&self) -> Value {
        let pool_tier = self.effective_dispatch_pool_health_tier();
        let dispatch_cooldown_env = std::env::var("HA_AUTO_DISPATCH_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());
        let projects = self.collect_auto_dispatch_project_specs(false, 0);
        let active_bugs = self.list_bugs(None, None, false);
        let tickets = self.list_structured_tickets(None);
        let in_flight_ticket_ids = self.compute_in_flight_ticket_ids(&tickets);
        let persisted_states = self.load_auto_dispatch_state();
        let now_ms = chrono::Utc::now().timestamp_millis();

        let plan = {
            let ctx = BugAutoDispatchContext {
                projects: &projects,
                active_bugs: &active_bugs,
                tickets: &tickets,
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
                        evaluate_automations: false,
                    },
                )
                .expect("S2BugAutoDispatchPlan status projection is infallible");
            res
        };
        plan.0.status_map
    }

    pub fn evaluate_project_automations(self: &std::sync::Arc<Self>) -> Value {
        if self.is_restarting_freeze() {
            return json!({ "ok": true, "evaluated": 0, "skipped": "restarting_freeze", "auditsTriggered": [], "bugsDispatched": [] });
        }
        use std::time::Instant;

        let audit_cooldown_secs = std::env::var("HA_AUTO_AUDIT_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1800);
        let dispatch_cooldown_env = std::env::var("HA_AUTO_DISPATCH_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());

        let projects = self.collect_auto_dispatch_project_specs(true, audit_cooldown_secs);
        if projects.is_empty() {
            return json!({ "ok": true, "evaluated": 0, "auditsTriggered": [], "bugsDispatched": [] });
        }

        let pool_tier = self.effective_dispatch_pool_health_tier();
        let active_bugs = self.list_bugs(None, None, false);
        let tickets = self.list_structured_tickets(None);
        let in_flight_ticket_ids = self.compute_in_flight_ticket_ids(&tickets);
        let persisted_states = self.load_auto_dispatch_state();
        let now_ms = chrono::Utc::now().timestamp_millis();

        let plan = {
            let ctx = BugAutoDispatchContext {
                projects: &projects,
                active_bugs: &active_bugs,
                tickets: &tickets,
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
                        evaluate_automations: true,
                    },
                )
                .expect("S2BugAutoDispatchPlan automation evaluation is infallible");
            res
        };

        let mut audits_triggered: Vec<Value> = Vec::new();
        let mut bugs_dispatched: Vec<Value> = Vec::new();
        let mut dispatch_errors: Vec<Value> = Vec::new();

        for audit in plan.0.auto_audit_plans {
            if let Ok(first) = self.spawn_deep_audit_task(
                Some(Self::new_audit_task_id()),
                audit.title,
                audit.directive,
                Some(audit.canonical_project_id),
                None,
                audit.workspace_cwd,
                audit.auditor_agent_key,
                None,
            ) {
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
            match self.dispatch_bugs_to_implicit(&disp.candidate_bug_ids, "auto-dispatch") {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    // These recovery cases exercise real cross-project commitments. Local Bug Center
    // requests have separate ticketless coverage and must never supply the tickets here.
    fn delegate_external_bugs(rt: &std::sync::Arc<KernelRuntime>, ids: &[String]) {
        for id in ids {
            let bug = rt.get_bug(id).unwrap();
            rt.create_structured_ticket_with_wakeup_opt(
                &bug.project_id, bug.kind.as_str(), &bug.title, &bug.description,
                None, ha_types::DEFAULT_CEO_AGENT_KEY, None, &[id.clone()], None, true,
            ).unwrap();
        }
    }

    #[tokio::test]
    async fn replayed_bug_updated_open_keeps_persisted_status() {
        struct RemoveOnDrop(PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                if self.0.exists() {
                    if let Err(error) = std::fs::remove_dir_all(&self.0) {
                        eprintln!("failed to remove test data {:?}: {error}", self.0);
                    }
                }
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "ha-bug-replay-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _cleanup = RemoveOnDrop(dir.clone());
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg.clone(), true);
        let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
        let bug = rt
            .create_bug(
                Some(&ws.projects[0].id),
                BugKind::Bug,
                "persisted open status",
                "legacy journal status must be replayed as stored",
                None,
                None,
                vec![],
                vec![],
                "test",
            )
            .unwrap();
        let path = dir.join("bugs.jsonl");
        rt.store
            .append(
                &path,
                "bug.updated",
                [
                    ("bugId".to_string(), json!(bug.bug_id)),
                    ("status".to_string(), json!(BugStatus::Closed)),
                    ("discarded".to_string(), json!(true)),
                ]
                .into_iter()
                .collect(),
            )
            .unwrap();
        rt.store
            .append(
                &path,
                "bug.updated",
                [
                    ("bugId".to_string(), json!(bug.bug_id)),
                    ("status".to_string(), json!(BugStatus::Open)),
                ]
                .into_iter()
                .collect(),
            )
            .unwrap();
        rt.store
            .append(
                &path,
                "bug.reopened",
                [
                    ("bugId".to_string(), json!(bug.bug_id)),
                    ("reason".to_string(), json!("legacy evidence")),
                ]
                .into_iter()
                .collect(),
            )
            .unwrap();

        let restarted = KernelRuntime::new(cfg.clone(), true);
        let replayed = restarted.get_bug(&bug.bug_id).unwrap();
        assert_eq!(replayed.status, BugStatus::Reopened);
        assert_eq!(replayed.reopen_count, 1);
        assert!(replayed
            .evidence
            .iter()
            .any(|item| item == "legacy evidence"));

        restarted
            .store
            .append(
                &path,
                "bug.updated",
                [
                    ("bugId".to_string(), json!(bug.bug_id)),
                    ("status".to_string(), json!(BugStatus::Closed)),
                    ("discarded".to_string(), json!(true)),
                ]
                .into_iter()
                .collect(),
            )
            .unwrap();
        restarted
            .store
            .append(
                &path,
                "bug.reopened",
                [
                    ("bugId".to_string(), json!(bug.bug_id)),
                    ("reason".to_string(), json!("first persisted reopen")),
                ]
                .into_iter()
                .collect(),
            )
            .unwrap();
        let second_reopen = KernelRuntime::new(cfg.clone(), true)
            .get_bug(&bug.bug_id)
            .unwrap();
        assert_eq!(second_reopen.status, BugStatus::Reopened);
        assert_eq!(second_reopen.reopen_count, 2);

        restarted
            .store
            .append(
                &path,
                "bug.reopened",
                [
                    ("bugId".to_string(), json!(bug.bug_id)),
                    ("reason".to_string(), json!("duplicate persisted reopen")),
                ]
                .into_iter()
                .collect(),
            )
            .unwrap();
        let replayed_reopens = KernelRuntime::new(cfg, true).get_bug(&bug.bug_id).unwrap();
        assert_eq!(replayed_reopens.status, BugStatus::Reopened);
        assert_eq!(replayed_reopens.reopen_count, 2);
        assert!(replayed_reopens
            .evidence
            .iter()
            .any(|item| item == "duplicate persisted reopen"));
    }

    #[tokio::test]
    async fn bug_lifecycle_search_reopen_and_ticket_injection() {
        let dir = std::env::temp_dir().join(format!("ha-bugs-{}", uuid::Uuid::new_v4().simple()));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Create bug and feature separately
        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "SSE 断线后未自动重连",
                "前端长连接断开后 UI 停留在旧状态",
                Some("p1"),
                Some("reviewer"),
                vec!["sse".into(), "ui".into()],
                vec!["docs/ui/api/client.js:42".into()],
                "reviewer",
            )
            .unwrap();
        assert!(bug.bug_id.starts_with("BUG-"));
        assert_eq!(bug.kind, BugKind::Bug);
        assert_eq!(bug.status, BugStatus::Open);

        let feat = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "支持独立记忆审计按钮",
                "在记忆审批卡片上增加独立审计按钮",
                None,
                Some("user"),
                vec!["memory".into()],
                vec![],
                "user",
            )
            .unwrap();
        assert!(feat.bug_id.starts_with("FEAT-"));
        assert_eq!(feat.kind, BugKind::Feature);

        // Resolution requires accepted delivery. An explicit discard can still be reopened.
        let denied = rt.update_bug(
            &bug.bug_id,
            Some(BugStatus::Resolved),
            None,
            None,
            Some("已加指数退避重连"),
            None,
            "explicit",
        );
        assert!(denied.is_err());
        let text_cannot_invalidate = rt.update_bug(
            &bug.bug_id,
            Some(BugStatus::Closed),
            None,
            None,
            Some("obsolete: duplicate"),
            None,
            "explicit",
        );
        assert!(
            text_cannot_invalidate.is_err(),
            "free-form resolution text must not bypass verified delivery"
        );
        assert!(
            rt.update_bug(
                &bug.bug_id,
                Some(BugStatus::Closed),
                None,
                None,
                None,
                None,
                "framework-reconcile",
            )
            .is_err(),
            "reconcile must not bypass verified delivery"
        );
        let discarded = rt.discard_bug(&bug.bug_id, Some("confirmed duplicate"), None, "user").unwrap();
        assert_eq!(discarded.status, BugStatus::Closed);
        assert!(discarded.discarded);

        let view = rt
            .project_bug_view(Some(&proj_id), Some(BugKind::Bug), true, None, "SSE 重连", None, 0)
            .unwrap();
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].bug.bug_id, bug.bug_id);

        let reopened = rt
            .reopen_bug(
                &bug.bug_id,
                "弱网切换后仍偶发停滞",
                Some("patrol log #9"),
                Some("patrol"),
                "patrol",
            )
            .unwrap();
        assert_eq!(reopened.status, BugStatus::Reopened);
        assert_eq!(reopened.reopen_count, 1);
        assert!(reopened.reopened_at.is_some());
        assert!(!reopened.discarded);

        // 3) Create Ticket referencing bug_id -> links ticket, transitions bug to in_progress, injects bug context
        let tkt = rt
            .create_structured_ticket_with_bugs(
                &proj_id,
                "bug",
                "修复 SSE 重连回归",
                "按关联 Bug 修复并补回归测试",
                None,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
                &[bug.bug_id.clone()],
            )
            .unwrap();
        assert_eq!(tkt.bug_ids, vec![bug.bug_id.clone()]);
        let after_tkt = rt.get_bug(&bug.bug_id).unwrap();
        assert_eq!(after_tkt.status, BugStatus::InProgress);
        assert!(after_tkt.linked_ticket_ids.contains(&tkt.ticket_id));

        // Cross-project ticket wakes the project's Explicit Main Session without misbinding `linked_task_id`
        assert!(
            tkt.linked_task_id.is_none(),
            "shared Explicit Main Session must NOT be bound as Ticket.linked_task_id"
        );
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let task = rt
            .list_tasks(Some(&proj_id))
            .into_iter()
            .find(|t| t.snapshot.agent_key.as_deref() == Some(explicit_key.as_str()))
            .expect("explicit triage session should be woken");
        assert!(task.snapshot.directive.contains(&bug.bug_id));
        assert!(task.snapshot.directive.contains("重开 1 次"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn project_auto_audit_and_auto_dispatch_respect_toggles_and_thresholds() {
        let dir = std::env::temp_dir().join(format!(
            "ha-auto-pol-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("AutoProj", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Defaults MUST be OFF (false): evaluation does nothing even with 0 bugs and 0 running tasks
        assert!(!ws.projects[0].auto_audit_enabled);
        assert!(!ws.projects[0].auto_dispatch_bugs_enabled);
        let r0 = rt.evaluate_project_automations();
        assert_eq!(r0["auditsTriggered"].as_array().unwrap().len(), 0);
        assert_eq!(r0["bugsDispatched"].as_array().unwrap().len(), 0);

        // 2) Create 1 open bug (<= threshold 2) and enable auto-audit only
        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "示例缺陷",
                "复现路径清晰",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let updated = rt
            .update_project_with_automation(
                &proj_id,
                None,
                None,
                Some(true),
                Some(2),
                Some(false),
                Some(10),
                Some(300),
            )
            .unwrap();
        assert!(updated.auto_audit_enabled);
        assert_eq!(updated.auto_audit_bug_threshold, 2);
        assert!(!updated.auto_dispatch_bugs_enabled);
        assert_eq!(updated.auto_dispatch_idle_threshold, 10);
        assert_eq!(updated.auto_dispatch_cooldown_secs, 300);

        let r1 = rt.evaluate_project_automations();
        assert_eq!(r1["auditsTriggered"].as_array().unwrap().len(), 1);
        assert_eq!(r1["bugsDispatched"].as_array().unwrap().len(), 0);

        // Second tick while audit task is still live must NOT double-trigger
        let r1b = rt.evaluate_project_automations();
        assert_eq!(r1b["auditsTriggered"].as_array().unwrap().len(), 0);

        // 3) Enable auto-dispatch with target in-progress bugs = 2, cooldown = 300s
        //    Even though an audit task is already live, `in_progress_bugs == 0 < 2`,
        //    so the open bug MUST be dispatched.
        rt.update_project_with_automation(
            &proj_id,
            None,
            None,
            Some(false),
            None,
            Some(true),
            Some(2),
            Some(300),
        )
        .unwrap();
        let r2 = rt.evaluate_project_automations();
        assert_eq!(r2["bugsDispatched"].as_array().unwrap().len(), 1);
        assert_eq!(r2["bugsDispatched"][0]["bugIds"][0], bug.bug_id);
        assert_eq!(r2["bugsDispatched"][0]["inProgressBugs"], 0);
        assert_eq!(r2["bugsDispatched"][0]["targetInProgress"], 2);
        let after = rt.get_bug(&bug.bug_id).unwrap();
        assert_eq!(after.status, BugStatus::InProgress);

        // 3b) Delayed replenishment (cooldown): adding a second Open bug while `in_progress == 1 < 2`
        //     MUST NOT immediately fire another dispatch during the cooldown window.
        let bug2 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "示例缺陷2",
                "等待冷却期后再补齐",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let r2_cooldown = rt.evaluate_project_automations();
        assert_eq!(
            r2_cooldown["bugsDispatched"].as_array().unwrap().len(),
            0,
            "must not re-trigger auto-dispatch during cooldown gap"
        );
        assert_eq!(rt.get_bug(&bug2.bug_id).unwrap().status, BugStatus::Open);

        // 4) Provider health observability MUST NOT auto-freeze background automation or inference:
        //    Even when providers record failures within the 10-minute rolling window, automation
        //    is never paused with `pausedByProviderHealth`.
        let enabled_pids: Vec<String> = {
            let mut st = rt.write_state();
            if st.provider_pool.values().filter(|e| e.enabled).count() == 0 {
                st.provider_pool.insert(
                    "hermetic-test-provider".into(),
                    ha_config::ProviderPoolEntry {
                        id: "hermetic-test-provider".into(),
                        kind: "fake".into(),
                        label: Some("Hermetic Test Provider".into()),
                        protocol: Some("responses".into()),
                        base_url: None,
                        api_key: None,
                        model: Some("test-model".into()),
                        models: vec!["test-model".into()],
                        headers: std::collections::BTreeMap::new(),
                        timeout_ms: Some(5000),
                        first_response_timeout_ms: 30_000,
                        effort: None,
                        prompt_mode: None,
                        custom_system_prompt: None,
                        profile: None,
                        enabled: true,
                    },
                );
            }
            st.provider_pool
                .values()
                .filter(|e| e.enabled)
                .map(|e| e.id.clone())
                .collect()
        };
        assert!(!enabled_pids.is_empty());
        for pid in &enabled_pids {
            for _ in 0..3 {
                rt.record_provider_outcome(pid, false, 5000, None, Some("network down"));
            }
        }
        assert_eq!(
            rt.provider_pool_health_tier(),
            ha_operators::provider_health_op::ProviderPoolHealthTier::Outage
        );
        rt.update_project_with_automation(
            &proj_id,
            None,
            None,
            Some(true),
            Some(5),
            Some(true),
            Some(3),
            None,
        )
        .unwrap();
        let r_outage = rt.evaluate_project_automations();
        assert!(
            r_outage.get("pausedByProviderHealth").is_none(),
            "provider health must NEVER auto-freeze automation or inference"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn batch_dispatch_does_not_misbind_shared_explicit_session_or_mass_close_on_reconcile() {
        let dir = std::env::temp_dir().join(format!(
            "ha-batch-misbind-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("BatchProj", &dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // Pre-create a shared Explicit Main Session for this project
        let explicit_key = format!("{proj_id}:explicit");
        let existing_explicit = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Existing Explicit Main Session".into(),
                    directive: "general chat".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let shared_tid = existing_explicit.snapshot.task_id.clone();

        // Create 3 Open bugs and batch-dispatch them via auto-dispatch
        let mut bug_ids = Vec::new();
        for i in 1..=3 {
            let b = rt
                .create_bug(
                    Some(&proj_id),
                    BugKind::Bug,
                    &format!("Bug #{i}"),
                    &format!("desc {i}"),
                    Some("p1"),
                    Some("test"),
                    vec![],
                    vec![],
                    "tester",
                )
                .unwrap();
            bug_ids.push(b.bug_id);
        }
        delegate_external_bugs(&rt, &bug_ids);
        let disp = rt
            .dispatch_bugs_to_explicit(&bug_ids, "auto-dispatch")
            .expect("batch dispatch");
        assert_eq!(disp["dispatchedCount"], 3);
        let tkt1_id = disp["dispatched"][0]["ticketId"].as_str().unwrap().to_string();

        // 1) While Explicit Main Session IS actively running in memory (`st.active`),
        //    all 3 dispatched bugs MUST show `InProgress` and reconciler closes 0 tickets.
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.insert(shared_tid.clone());
            if let Some(snap) = st.tasks.get_mut(&shared_tid) {
                snap.status = ha_types::TaskStatus::Running;
            }
        }
        let rec_busy = rt.reconcile_global_ticket_and_bug_states();
        assert_eq!(rec_busy["reconciledTickets"], 0);
        for bid in &bug_ids {
            assert_eq!(rt.get_bug(bid).unwrap().status, BugStatus::InProgress);
        }

        // 2) Explicit spawns a dedicated Implicit task (running in memory) for Bug #1 only,
        //    then Explicit finishes (`Succeeded`, removed from `st.active`/`st.queue`) without
        //    spawning tasks for Bug #2/#3:
        //    - Bug #1 stays `InProgress` (its dedicated Implicit task IS running in memory!)
        //    - Bug #2/#3 immediately reconcile back to `Open` (NO ghost InProgress when Explicit is idle!)
        let implicit_key = format!("{proj_id}:implicit");
        let ded_task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: format!("Fix {}", bug_ids[0]),
                    directive: "dedicated fix".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some(tkt1_id.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let ded_tid = ded_task.snapshot.task_id.clone();
        let _ = rt.update_structured_ticket(
            &tkt1_id,
            &explicit_key,
            Some(ha_types::TicketStatus::InProgress),
            Some(&ded_tid),
            None,
        );
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(&shared_tid);
            st.queue.retain(|id| id != &shared_tid);
            if let Some(snap) = st.tasks.get_mut(&shared_tid) {
                snap.status = ha_types::TaskStatus::Succeeded;
            }
            st.active.insert(ded_tid.clone());
            if let Some(snap) = st.tasks.get_mut(&ded_tid) {
                snap.status = ha_types::TaskStatus::Running;
            }
        }
        let rec_after = rt.reconcile_global_ticket_and_bug_states();
        // Persistent Ticket Invariant: unclosed Tickets for Bug #2/#3 MUST stay Open (NOT rejected!),
        // while Bug #2/#3 display status accurately reflects `Open` (0 live execution in memory).
        assert_eq!(
            rec_after["reconciledTickets"], 0,
            "persistent open tickets must NOT be auto-rejected when Explicit is idle: {rec_after}"
        );
        let tkt_count_before = rt.list_structured_tickets(Some(&proj_id)).len();
        assert_eq!(tkt_count_before, 3);
        assert_eq!(rt.get_bug(&bug_ids[0]).unwrap().status, BugStatus::InProgress);
        assert_eq!(rt.get_bug(&bug_ids[1]).unwrap().status, BugStatus::Open);
        assert_eq!(rt.get_bug(&bug_ids[2]).unwrap().status, BugStatus::Open);

        // 3) Daemon crash/restart memory-truth & persistent ticket reuse check:
        //    `list_bugs` / `get_bug` preserves persisted `InProgress` truthfully without silent
        //    read-time overwrite; only explicit reconciliation after the crashed task terminates
        //    transitions `bug_ids[0]` back to `Open` in `bugs.jsonl`.
        //    Re-dispatching the exact same bugs MUST REUSE the 3 existing persistent Tickets
        //    and create ZERO new Tickets!
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.clear();
            st.queue.clear();
            if let Some(snap) = st.tasks.get_mut(&ded_tid) {
                snap.status = ha_types::TaskStatus::Failed;
                snap.stage = Some(ha_types::TaskStage::Closed);
            }
        }
        assert_eq!(
            rt.get_bug(&bug_ids[0]).unwrap().status,
            BugStatus::InProgress,
            "list_bugs/get_bug must preserve persisted InProgress truthfully before reconcile"
        );
        let _ = rt.reconcile_global_ticket_and_bug_states();
        assert_eq!(rt.get_bug(&bug_ids[0]).unwrap().status, BugStatus::Open);
        let disp2 = rt
            .dispatch_bugs_to_explicit(&bug_ids, "auto-dispatch")
            .expect("re-dispatch after restart");
        assert_eq!(disp2["dispatchedCount"], 3);
        assert_eq!(disp2["dispatched"][0]["ticketId"], tkt1_id);
        assert_eq!(disp2["dispatched"][0]["reused"], true);
        assert_eq!(
            rt.list_structured_tickets(Some(&proj_id)).len(),
            tkt_count_before,
            "re-dispatch after restart must reuse existing persistent tickets and mint 0 duplicates"
        );

        // 4) Persisted auto-dispatch cooldown survives fresh KernelRuntime restart on same `data_root`
        //    Reconcile idle InProgress bugs back to Open first, dispatch 1 of 3 with target=1,
        //    then restart and raise target=3 so 1 InProgress + 2 Open enters `cooldown`.
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.clear();
            st.queue.clear();
        }
        let _ = rt.reconcile_global_ticket_and_bug_states();
        rt.update_project_with_automation(
            &proj_id,
            None,
            None,
            Some(false),
            None,
            Some(true),
            Some(1),
            Some(300),
        )
        .unwrap();
        let ev1 = rt.evaluate_project_automations();
        assert_eq!(ev1["bugsDispatched"].as_array().unwrap().len(), 1);
        assert_eq!(
            rt.list_structured_tickets(Some(&proj_id)).len(),
            tkt_count_before,
            "evaluate_project_automations must reuse existing persistent tickets"
        );

        // Simulate full daemon restart: brand new KernelRuntime on the same `dir`!
        let rt_restarted = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        rt_restarted
            .update_project_with_automation(
                &proj_id,
                None,
                None,
                None,
                None,
                Some(true),
                Some(3),
                Some(300),
            )
            .unwrap();
        let st_after_restart = rt_restarted.get_auto_dispatch_status_map();
        assert_eq!(st_after_restart[&proj_id]["phase"], "cooldown");
        assert!(
            st_after_restart[&proj_id]["cooldownRemainingSecs"].as_u64().unwrap_or(0) > 200,
            "persisted cooldown must survive daemon restart: {st_after_restart}"
        );
        let ev_after_restart = rt_restarted.evaluate_project_automations();
        assert_eq!(
            ev_after_restart["bugsDispatched"].as_array().unwrap().len(),
            0,
            "restarted daemon within persisted cooldown must NOT re-dispatch"
        );
        assert_eq!(
            rt_restarted.list_structured_tickets(Some(&proj_id)).len(),
            tkt_count_before,
            "restarted daemon must NOT mint duplicate tickets"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restart_recovers_dispatched_in_progress_tickets_and_bugs_in_place_without_waking_explicit() {
        let dir = std::env::temp_dir().join(format!(
            "ha-restart-inplace-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        let (proj_id, phase_b_bugs, phase_a_bugs, original_task_ids) = {
            let rt = KernelRuntime::new(make_cfg(), true);
            let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
            let proj_id = ws.projects[0].id.clone();

            let mut phase_b_bugs = Vec::new();
            for i in 1..=3 {
                let b = rt
                    .create_bug(
                        Some(&proj_id),
                        BugKind::Bug,
                        &format!("Phase-B Bug #{i}"),
                        &format!("desc B{i}"),
                        Some("p1"),
                        Some("test"),
                        vec![],
                        vec![],
                        "tester",
                    )
                    .unwrap();
                phase_b_bugs.push(b.bug_id);
            }
            delegate_external_bugs(&rt, &phase_b_bugs);
            let disp_b = rt
                .dispatch_bugs_to_implicit(&phase_b_bugs, "auto-dispatch")
                .expect("dispatch_bugs_to_implicit");
            assert_eq!(disp_b["dispatchedCount"], 3);
            let mut orig_tids = std::collections::HashMap::new();
            for item in disp_b["dispatched"].as_array().unwrap() {
                let bid = item["bugId"].as_str().unwrap().to_string();
                let tid = item["taskId"].as_str().unwrap().to_string();
                // Persist `task.started` so the journal snapshot reflects active execution before crash
                let mut m = std::collections::BTreeMap::new();
                m.insert("status".into(), Value::String("running".into()));
                let _ = rt
                    .store
                    .append(&rt.store.journal_path(&tid), "task.started", m);
                orig_tids.insert(bid, tid);
            }

            let mut phase_a_bugs = Vec::new();
            for i in 1..=2 {
                let b = rt
                    .create_bug(
                        Some(&proj_id),
                        BugKind::Bug,
                        &format!("Phase-A Bug #{i}"),
                        &format!("desc A{i}"),
                        Some("p1"),
                        Some("test"),
                        vec![],
                        vec![],
                        "tester",
                    )
                    .unwrap();
                phase_a_bugs.push(b.bug_id);
            }
            delegate_external_bugs(&rt, &phase_a_bugs);
            // Close the pre-crash batch triage Explicit task so before restart there is NO live
            // Explicit task; restart recovery must keep Phase-A tickets Open without waking Explicit.
            for t in rt.list_tasks(Some(&proj_id)) {
                if KernelRuntime::is_shared_main_session_task(&t.snapshot) && !t.snapshot.status.is_terminal() {
                    let _ = rt.close_task_by_actor(
                        &t.snapshot.task_id,
                        "user",
                        Some("pre-crash triage completed"),
                    );
                }
            }

            (proj_id, phase_b_bugs, phase_a_bugs, orig_tids)
        };

        // Full daemon restart (skip_recovery = false) on the same persisted `dir`
        let rt_restarted = KernelRuntime::new(make_cfg(), false);
        assert!(
            !rt_restarted.get_startup_inference_gate().paused,
            "single restart must not trigger storm gate"
        );
        // Under running-only boot continuation, un-dispatched Phase-A Open tickets must NOT wake
        // Explicit when no Explicit task was running before restart, while Phase-B Running tasks
        // recover in-place without duplicating tickets.
        assert!(
            !rt_restarted.is_project_explicit_session_live(&proj_id),
            "boot recovery must NOT wake Explicit for un-dispatched Phase-A Open tickets when no Explicit task was running before restart"
        );

        let tickets = rt_restarted.list_structured_tickets(Some(&proj_id));
        assert_eq!(tickets.len(), 5, "restart must preserve exact 5 tickets with 0 duplicates");

        // All 3 Phase-B tickets must keep their EXACT original linked_task_id and stay InProgress
        for bid in &phase_b_bugs {
            let tkt = tickets
                .iter()
                .find(|t| t.bug_ids.iter().any(|x| x == bid))
                .expect("phase-b ticket");
            assert_eq!(
                tkt.status,
                ha_types::TicketStatus::InProgress,
                "phase-b ticket {} must stay InProgress after restart",
                tkt.ticket_id
            );
            assert_eq!(
                tkt.linked_task_id.as_deref(),
                original_task_ids.get(bid).map(String::as_str),
                "phase-b ticket {} must recover its EXACT original task in-place",
                tkt.ticket_id
            );
            let bug = rt_restarted.get_bug(bid).expect("phase-b bug");
            assert_eq!(
                bug.status,
                BugStatus::InProgress,
                "phase-b bug {bid} must remain InProgress after restart"
            );
        }

        // Phase-A tickets had NO persisted dedicated task before restart: passive framework MUST NOT
        // mechanically call `create_task` on boot; they remain persistent Open tickets untouched.
        for bid in &phase_a_bugs {
            let tkt = tickets
                .iter()
                .find(|t| t.bug_ids.iter().any(|x| x == bid))
                .expect("phase-a ticket");
            assert_eq!(
                tkt.status,
                ha_types::TicketStatus::Open,
                "unbound phase-a ticket {} must stay Open without mechanical create_task on boot",
                tkt.ticket_id
            );
            assert!(
                tkt.linked_task_id
                    .as_deref()
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true),
                "passive framework must NOT mechanically spawn a new task for unbound ticket {}",
                tkt.ticket_id
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn storm_gated_restart_preserves_in_progress_tickets_and_bugs_until_gate_resolved() {
        let dir = std::env::temp_dir().join(format!(
            "ha-storm-gate-preserve-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        let (proj_id, bug_ids, original_task_ids) = {
            let rt = KernelRuntime::new(make_cfg(), true);
            let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
            let proj_id = ws.projects[0].id.clone();

            let mut bug_ids = Vec::new();
            for i in 1..=3 {
                let b = rt
                    .create_bug(
                        Some(&proj_id),
                        BugKind::Bug,
                        &format!("Storm Bug #{i}"),
                        &format!("desc S{i}"),
                        Some("p1"),
                        Some("test"),
                        vec![],
                        vec![],
                        "tester",
                    )
                    .unwrap();
                bug_ids.push(b.bug_id);
            }
            delegate_external_bugs(&rt, &bug_ids);
            let disp = rt
                .dispatch_bugs_to_implicit(&bug_ids, "auto-dispatch")
                .expect("dispatch_bugs_to_implicit");
            assert_eq!(disp["dispatchedCount"], 3);
            let mut orig_tids = std::collections::HashMap::new();
            for item in disp["dispatched"].as_array().unwrap() {
                let bid = item["bugId"].as_str().unwrap().to_string();
                let tid = item["taskId"].as_str().unwrap().to_string();
                let mut m = std::collections::BTreeMap::new();
                m.insert("status".into(), Value::String("running".into()));
                let _ = rt
                    .store
                    .append(&rt.store.journal_path(&tid), "task.started", m);
                orig_tids.insert(bid, tid);
            }
            // Seed 10 recent startups so the next boot triggers the global restart-storm gate
            let now = chrono::Utc::now().timestamp();
            let recent: Vec<i64> = (1..=10).map(|i| now - i * 10).collect();
            ha_store::write_json_document(&dir.join("startup-history.json"), &recent).unwrap();
            (proj_id, bug_ids, orig_tids)
        };

        let rt_storm = KernelRuntime::new(make_cfg(), false);
        let gate = rt_storm.get_startup_inference_gate();
        assert!(gate.paused, "storm gate must pause inference");
        assert_eq!(gate.pending_task_ids.len(), 3);

        // Reconcile while storm-gated MUST NOT unlink tickets or demote bugs!
        let rec = rt_storm.reconcile_global_ticket_and_bug_states();
        assert_eq!(rec["reconciledTickets"], 0, "storm-gated tickets must not be unlinked: {rec}");
        assert_eq!(rec["reconciledBugs"], 0, "storm-gated bugs must not be demoted: {rec}");

        let tickets = rt_storm.list_structured_tickets(Some(&proj_id));
        for bid in &bug_ids {
            let tkt = tickets
                .iter()
                .find(|t| t.bug_ids.iter().any(|x| x == bid))
                .expect("storm ticket");
            assert_eq!(tkt.status, ha_types::TicketStatus::InProgress);
            assert_eq!(
                tkt.linked_task_id.as_deref(),
                original_task_ids.get(bid).map(String::as_str),
                "storm gate must preserve linked_task_id on {}",
                tkt.ticket_id
            );
            assert_eq!(
                rt_storm.get_bug(bid).unwrap().status,
                BugStatus::InProgress,
                "storm-gated bug {bid} must remain InProgress in list_bugs"
            );
        }

        // Resolving gate with allow_inference = true resumes those exact tasks in-place
        let resolved = rt_storm.resolve_startup_inference_gate(true);
        assert!(!resolved.paused);
        assert!(resolved.pending_task_ids.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn batch_review_completed_tasks_anchors_by_bug_and_lists_unlinked_separately() {
        let dir = std::env::temp_dir().join(format!(
            "ha-batch-review-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "Board completed zones",
                "desc",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "tester",
            )
            .unwrap();
        let disp = rt
            .dispatch_bugs_to_implicit(&[bug.bug_id.clone()], "auto-dispatch")
            .unwrap();
        let linked_tid = disp["dispatched"][0]["taskId"]
            .as_str()
            .unwrap()
            .to_string();

        // Child task under linked_tid must also resolve to the same Bug/Feature anchor!
        let child_tid = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Child subtask under feature".into(),
                    directive: "subtask".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(linked_tid.clone()),
                    agent_key: Some(format!("{proj_id}:implicit")),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        // Unlinked standalone task (no Bug/Feature)
        let unlinked_tid = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Standalone ad-hoc task".into(),
                    directive: "quick check".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(format!("{proj_id}:implicit")),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        assert_eq!(rt.resolve_bug_ids_for_task(&linked_tid), vec![bug.bug_id.clone()]);
        assert_eq!(rt.resolve_bug_ids_for_task(&child_tid), vec![bug.bug_id.clone()]);
        assert!(rt.resolve_bug_ids_for_task(&unlinked_tid).is_empty());

        let res = rt
            .batch_review_completed_tasks(&[linked_tid.clone(), child_tid.clone(), unlinked_tid.clone()], None)
            .unwrap();
        assert_eq!(res["ok"], true);
        // linked_tid + child_tid deduplicate into 1 bug-anchored review; unlinked_tid is listed separately!
        assert_eq!(res["bugAnchored"].as_array().unwrap().len(), 1);
        assert_eq!(res["bugAnchored"][0]["bugId"], bug.bug_id);
        assert_eq!(res["bugAnchored"][0]["taskIds"].as_array().unwrap().len(), 2);
        assert_eq!(res["unlinkedTasks"].as_array().unwrap().len(), 1);
        assert_eq!(res["unlinkedTasks"][0]["taskId"], unlinked_tid);
        assert_eq!(res["dispatchedCount"], 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug_close_enforces_reopen_boundary_and_discard_is_not_resolved() {
        let dir = std::env::temp_dir().join(format!(
            "ha-bug-close-reopen-discard-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace("bug-close-unify", ws_dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "Reopen boundary bug",
                "desc",
                Some("P1"),
                None,
                vec![],
                vec![],
                "user",
            )
            .unwrap();

        let report_path = dir.join("bug-delivery-review.md");
        std::fs::write(
            &report_path,
            "# Review Report\n\n- Verified fix and blackbox tests cleanly passed.\n",
        )
        .unwrap();

        // Helper to seed a closed verified delivery task with an explicit `closed_at` timestamp.
        let seed_verified_task = |title: &str, closed_at: &str| {
            let task = rt
                .create_task(
                    ha_operators::task_ops::TaskCreateInput {
                        title: title.into(),
                        directive: "fix bug".into(),
                        project_id: Some(proj_id.clone()),
                        agent_key: Some(implicit_key.clone()),
                        task_kind: Some(ha_types::TaskKind::Debug),
                        bug_ids: vec![bug.bug_id.clone()],
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .unwrap();
            let tid = task.snapshot.task_id.clone();
            let mut st = rt.write_state();
            let s = st.tasks.get_mut(&tid).unwrap();
            s.status = ha_types::TaskStatus::Succeeded;
            s.stage = Some(ha_types::TaskStage::Closed);
            s.closed_at = Some(closed_at.to_string());
            s.delivery_version = 1;
            s.delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
            s.review_receipts.push(ha_types::ReviewReceipt {
                receipt_id: format!("rev-{tid}"),
                review_ticket_id: None,
                reviewer_task_id: format!("reviewer-{tid}"),
                reviewed_task_id: Some(tid.clone()),
                reviewed_delivery_version: Some(1),
                reviewer_agent_key: implicit_key.clone(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: "ok".into(),
                summary: "passed".into(),
                report_path: Some(report_path.display().to_string()),
                issued_at: closed_at.to_string(),
            });
            tid
        };

        // 1) `discard=true` with `status=Resolved` MUST BE REJECTED (`discard != resolved`).
        let bad_discard = rt
            .update_bug_with_discard(
                &bug.bug_id,
                Some(BugStatus::Resolved),
                Some("trying discard as resolved"),
                None,
                Some("fake resolution"),
                None,
                true,
                "user",
            )
            .unwrap_err();
        assert!(bad_discard.to_string().contains("explicit discard requires status=\"closed\""));

        // 2) `discard=true` with `status=Closed` succeeds, sets `discarded=true`, and stores NO `resolution`.
        let discarded = rt
            .update_bug_with_discard(
                &bug.bug_id,
                Some(BugStatus::Closed),
                Some("duplicate archive"),
                None,
                Some("must be ignored on discard"),
                None,
                true,
                "user",
            )
            .unwrap();
        assert_eq!(discarded.status, BugStatus::Closed);
        assert!(discarded.discarded);
        assert!(discarded.resolution.is_none(), "discard must never record a resolution");

        // 3) Reopen the Bug -> creates a reopen timestamp boundary.
        let reopened = rt
            .reopen_bug(&bug.bug_id, "reopened for real fix", None, Some("user"), "user")
            .unwrap();
        let reopened_at = reopened.reopened_at.clone().expect("reopened_at set");

        // 4) Pre-reopen verified delivery task (`closed_at < reopened_at`) MUST NOT allow resolving the reopened Bug!
        let _old_task = seed_verified_task("Old pre-reopen delivery", "2020-01-01T00:00:00Z");
        let err_stale = rt
            .update_bug(
                &bug.bug_id,
                Some(BugStatus::Resolved),
                Some("trying to reuse pre-reopen delivery"),
                None,
                Some("old fix"),
                None,
                "user",
            )
            .unwrap_err();
        assert!(
            err_stale.to_string().contains("verified_delivered"),
            "pre-reopen delivery must not satisfy post-reopen bug close: {err_stale}"
        );

        // 5) Post-reopen verified delivery task (`closed_at > reopened_at`) ALLOWS resolving the reopened Bug!
        let future_ts = format!("9999-12-31T23:59:59Z");
        assert!(future_ts.as_str() > reopened_at.as_str());
        let _new_task = seed_verified_task("New post-reopen delivery", &future_ts);
        let resolved = rt
            .update_bug(
                &bug.bug_id,
                Some(BugStatus::Resolved),
                Some("verified after reopen"),
                None,
                Some("post-reopen root fix"),
                None,
                "user",
            )
            .unwrap();
        assert_eq!(resolved.status, BugStatus::Resolved);
        assert!(!resolved.discarded);
        assert_eq!(resolved.resolution.as_deref(), Some("post-reopen root fix"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug_ablation_same_title_self_close_zero_cooldown_and_truthful_list() {
        let dir = std::env::temp_dir().join(format!(
            "ha-bug-ablation-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = dir.join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("bug-ablation", ws_dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // 1) Same-title Bug & Feature both create with distinct IDs
        let b1 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "Duplicate title allowed",
                "first bug",
                Some("P1"),
                None,
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let b2 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "Duplicate title allowed",
                "second bug",
                Some("P1"),
                None,
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let f1 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "Duplicate title allowed",
                "same-title feature",
                Some("P2"),
                None,
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        assert_ne!(b1.bug_id, b2.bug_id);
        assert_ne!(b1.bug_id, f1.bug_id);
        assert!(f1.bug_id.starts_with("FEAT-"));

        // 2) Truthful list_bugs preserves persisted InProgress status without silent read overwrite
        rt.update_bug(
            &b1.bug_id,
            Some(BugStatus::InProgress),
            Some("persisted in progress"),
            None,
            None,
            None,
            "user",
        )
        .unwrap();
        assert_eq!(rt.get_bug(&b1.bug_id).unwrap().status, BugStatus::InProgress);
        assert_eq!(
            rt.list_bugs(Some(&proj_id), None, false)
                .into_iter()
                .find(|b| b.bug_id == b1.bug_id)
                .unwrap()
                .status,
            BugStatus::InProgress
        );

        // 3) P1 Bug self-blocking close: calling task with verified_delivered + ReviewReceipt
        //    does NOT block itself via live_ticketless or active_tkt_ids, while missing review
        //    or another distinct live task STILL blocks.
        let tkt = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_id,
                "bug",
                "External fix",
                "fix b1",
                Some(&explicit_key),
                "other:explicit",
                None,
                &[b1.bug_id.clone()],
                None,
                true,
            )
            .unwrap();
        let actor_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Actor task".into(),
                    directive: "fix and close".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some(tkt.ticket_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Debug),
                    bug_ids: vec![b1.bug_id.clone()],
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.update_structured_ticket(
            &tkt.ticket_id,
            &explicit_key,
            Some(ha_types::TicketStatus::InProgress),
            Some(&actor_task.task_id),
            None,
        )
        .unwrap();
        {
            let mut st = rt.write_state();
            st.active.insert(actor_task.task_id.clone());
            if let Some(s) = st.tasks.get_mut(&actor_task.task_id) {
                s.status = ha_types::TaskStatus::Running;
            }
        }

        // 3a) Missing verified_delivered + ReviewReceipt STILL blocks (never self-blocking error)
        let call_close = |tid: &str| {
            let mut args = std::collections::BTreeMap::new();
            args.insert("bugId".into(), json!(b1.bug_id));
            args.insert("status".into(), json!("resolved"));
            args.insert("resolution".into(), json!("verified fix"));
            ha_types::ToolCall {
                call_id: format!("close-{tid}"),
                name: "bug.update".into(),
                arguments: args,
            }
        };
        let snap_now = rt.get_task(&actor_task.task_id).unwrap().snapshot;
        let res_no_review = rt
            .handle_kernel_tool(
                &actor_task.task_id,
                &snap_now,
                &implicit_key,
                &call_close(&actor_task.task_id),
                &[],
            )
            .await
            .unwrap();
        assert!(!res_no_review.ok);
        assert!(
            res_no_review.output.contains("verified_delivered"),
            "missing verified delivery must still block (not self-block): {}",
            res_no_review.output
        );

        // Attach valid ReviewReceipt + VerifiedDelivered to actor_task while still Running
        let report_path = dir.join("self-close-review.md");
        std::fs::write(
            &report_path,
            "# Independent Review Report\n\n- Verified fix and blackbox regression tests cleanly passed.\n",
        )
        .unwrap();
        {
            let mut st = rt.write_state();
            let s = st.tasks.get_mut(&actor_task.task_id).unwrap();
            s.delivery_version = 1;
            s.delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
            s.review_receipts.push(ha_types::ReviewReceipt {
                receipt_id: "rev-self-close".into(),
                review_ticket_id: None,
                reviewer_task_id: "reviewer-self-close".into(),
                reviewed_task_id: Some(actor_task.task_id.clone()),
                reviewed_delivery_version: Some(1),
                reviewer_agent_key: implicit_key.clone(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: "ok".into(),
                summary: "passed".into(),
                report_path: Some(report_path.display().to_string()),
                issued_at: "2026-12-15T00:00:00Z".into(),
            });
        }

        // 3b) Another distinct in-flight task on the same Bug STILL blocks
        let other_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Other active task".into(),
                    directive: "still working".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Debug),
                    bug_ids: vec![b1.bug_id.clone()],
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        {
            let mut st = rt.write_state();
            st.active.insert(other_task.task_id.clone());
            if let Some(s) = st.tasks.get_mut(&other_task.task_id) {
                s.status = ha_types::TaskStatus::Running;
            }
        }
        let snap_now = rt.get_task(&actor_task.task_id).unwrap().snapshot;
        let res_other_live = rt
            .handle_kernel_tool(
                &actor_task.task_id,
                &snap_now,
                &implicit_key,
                &call_close(&actor_task.task_id),
                &[],
            )
            .await
            .unwrap();
        assert!(!res_other_live.ok);
        assert!(
            res_other_live.output.contains(&other_task.task_id),
            "other active task must still block close: {}",
            res_other_live.output
        );

        // Close other_task; now ONLY actor_task itself is Running (and linked to tkt)
        {
            let mut st = rt.write_state();
            st.active.remove(&other_task.task_id);
            if let Some(s) = st.tasks.get_mut(&other_task.task_id) {
                s.status = ha_types::TaskStatus::Succeeded;
                s.stage = Some(ha_types::TaskStage::Closed);
            }
        }
        let res_self_close = rt
            .handle_kernel_tool(
                &actor_task.task_id,
                &snap_now,
                &implicit_key,
                &call_close(&actor_task.task_id),
                &[],
            )
            .await
            .unwrap();
        assert!(
            res_self_close.ok,
            "calling task with verified delivery must NOT self-block: {}",
            res_self_close.output
        );
        assert_eq!(rt.get_bug(&b1.bug_id).unwrap().status, BugStatus::Resolved);

        // 4) auto_dispatch_cooldown_secs = 0 is allowed without 30s floor
        let updated_proj = rt
            .update_project_with_automation(
                &proj_id,
                None,
                None,
                Some(false),
                None,
                Some(true),
                Some(5),
                Some(0),
            )
            .unwrap();
        assert_eq!(updated_proj.auto_dispatch_cooldown_secs, 0);
        let status_map = rt.get_auto_dispatch_status_map();
        assert_eq!(status_map[&proj_id]["cooldownSecs"], 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
