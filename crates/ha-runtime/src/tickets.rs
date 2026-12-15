use crate::CreateTrustLevel;
use crate::KernelRuntime;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    default_explicit_agent_for_project, project_id_from_agent_key, ConsoleAgentRole,
    KernelError, TaskStage, TicketRecord, TicketStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

pub use ha_operators::fsm::{
    apply_ticket_journal_entry, fold_ticket_journal, TicketProjection,
};

impl KernelRuntime {
    pub(crate) fn mint_cross_machine_origin_ticket(
        &self,
        ticket_id: &str,
        origin_task_id: &str,
        target_node_id: &str,
        kind: &str,
        title: &str,
        description: &str,
    ) -> Result<TicketRecord, KernelError> {
        let ticket_id = ticket_id.trim();
        let origin_task_id = origin_task_id.trim();
        let target_node_id = target_node_id.trim();
        if ticket_id.is_empty() || origin_task_id.is_empty() || target_node_id.is_empty() {
            return Err(KernelError::Invalid(
                "cross-machine Ticket requires ticketId, originTaskId, and targetNodeId".into(),
            ));
        }
        let task = self.get_task(origin_task_id).ok_or_else(|| {
            KernelError::Invalid(format!("cross-machine origin task not found: {origin_task_id}"))
        })?;
        if task.snapshot.archived || task.snapshot.stage == Some(TaskStage::Closed) {
            return Err(KernelError::Invalid(
                "cross-machine origin task is closed or archived".into(),
            ));
        }
        let project_id = task
            .snapshot
            .project_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        let from_agent_key = task
            .snapshot
            .agent_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
        let admission = ha_operators::fsm::evaluate_dispatch_kind_admission(
            Some(kind), None, None, None, None,
        )
        .map_err(KernelError::Invalid)?;
        let bug_ids = self
            .validate_dispatch_bug_ids(project_id, &admission, &task.snapshot.bug_ids)
            .map_err(KernelError::Invalid)?;
        let assignee = format!("remote:{target_node_id}");
        let lock = self.tickets_journal_path().with_extension("alloc.lock");
        let rec = self.store.with_path_lock(&lock, || -> Result<TicketRecord, KernelError> {
            if let Some(existing) = self.get_structured_ticket(ticket_id) {
                if existing.project_id != project_id
                    || existing.kind != kind
                    || existing.title != title
                    || existing.description != description
                    || existing.from_task_id.as_deref() != Some(origin_task_id)
                    || existing.assignee_agent_key != assignee
                    || existing.bug_ids != bug_ids
                {
                    return Err(KernelError::Invalid(
                        "cross-machine Ticket replay changed its origin or delegation".into(),
                    ));
                }
                if existing.status.is_terminal() {
                    return Err(KernelError::Invalid(
                        "cross-machine Ticket is already terminal".into(),
                    ));
                }
                return Ok(existing);
            }
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let rec = TicketRecord {
                ticket_id: ticket_id.to_string(),
                parent_ticket_id: task.snapshot.ticket_id.clone(),
                project_id: project_id.to_string(),
                kind: kind.to_string(),
                title: title.to_string(),
                description: description.to_string(),
                status: TicketStatus::InProgress,
                assignee_agent_key: assignee,
                from_agent_key: from_agent_key.to_string(),
                from_project_id: Some(project_id.to_string()),
                from_task_id: Some(origin_task_id.to_string()),
                linked_task_id: None,
                remote_origin: None,
                bug_ids: bug_ids.clone(),
                review_receipts: Vec::new(),
                summary: None,
                resolution: None,
                remote_delivery_outcome: None,
                remote_report_idempotency_key: None,
                remote_report_summary: None,
                remote_delivery_proof: None,
                created_at: now.clone(),
                updated_at: now,
            };
            let data = serde_json::to_value(&rec)?
                .as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            self.store.append(&self.tickets_journal_path(), "ticket.created", data)?;
            Ok(rec)
        })?;
        self.link_bugs_to_ticket_and_advance(&bug_ids, &rec.ticket_id, from_agent_key)?;
        self.broadcast_update("ticket.created", json!({ "ticket": rec }));
        Ok(rec)
    }

    pub(crate) fn has_remote_ticket_report_id(&self, ticket_id: &str, id: &str) -> bool {
        self.get_structured_ticket(ticket_id)
            .is_some_and(|ticket| ticket.remote_report_idempotency_key.as_deref() == Some(id))
    }

    pub(crate) fn record_remote_ticket_report_evidence(
        &self,
        ticket_id: &str,
        idempotency_key: &str,
        summary: &str,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
        receipt: Option<&ha_types::ReviewReceipt>,
        delivery_proof: Option<&ha_types::RemoteDeliveryProof>,
    ) -> Result<(), KernelError> {
        let key = idempotency_key.trim();
        if key.is_empty() {
            return Err(KernelError::Invalid("remote Ticket report requires an idempotency key".into()));
        }
        let ticket = self.get_structured_ticket(ticket_id)
            .ok_or_else(|| KernelError::Invalid(format!("unknown remote Ticket: {ticket_id}")))?;
        if !ticket.assignee_agent_key.starts_with("remote:") {
            return Err(KernelError::Invalid("remote report cannot settle a non-remote Ticket".into()));
        }
        if let Some(existing) = ticket.remote_report_idempotency_key.as_deref() {
            if existing == key
                && ticket.remote_report_summary.as_deref() == Some(summary)
                && ticket.remote_delivery_outcome == delivery_outcome
                && ticket.remote_delivery_proof.as_ref() == delivery_proof
                && receipt.is_none_or(|incoming| ticket.review_receipts.iter().any(|saved| saved == incoming))
            {
                return Ok(());
            }
            return Err(KernelError::Invalid("remote Ticket report conflicts with persisted evidence".into()));
        }
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String(ticket_id.to_string()));
        data.insert("idempotencyKey".into(), Value::String(key.to_string()));
        data.insert("summary".into(), Value::String(summary.to_string()));
        if let Some(outcome) = delivery_outcome {
            data.insert("deliveryOutcome".into(), serde_json::to_value(outcome)?);
        }
        if let Some(receipt) = receipt {
            let remote_task_id = receipt.reviewed_task_id.as_deref().filter(|id| !id.trim().is_empty())
                .ok_or_else(|| KernelError::Invalid("remote ReviewReceipt is missing reviewed task identity".into()))?;
            data.insert("remoteTaskId".into(), Value::String(remote_task_id.to_string()));
            data.insert("receipt".into(), serde_json::to_value(receipt)?);
        }
        if let Some(proof) = delivery_proof {
            data.insert("deliveryProof".into(), serde_json::to_value(proof)?);
        }
        self.store.append(&self.tickets_journal_path(), "ticket.remote_report_received", data)?;
        Ok(())
    }

    fn tickets_journal_path(&self) -> PathBuf {
        self.config.data_root.join("tickets.jsonl")
    }

    #[cfg(test)]
    pub(crate) fn tickets_journal_path_for_test(&self) -> PathBuf {
        self.tickets_journal_path()
    }

}

#[derive(Debug, Clone, Default)]
pub(crate) struct TicketLedgerIndex {
    pub(crate) all: Vec<TicketRecord>,
    pub(crate) by_id: HashMap<String, usize>,
    pub(crate) by_project: HashMap<String, Vec<usize>>,
    pub(crate) live_outgoing_by_from_task: HashMap<String, Vec<usize>>,
}

impl TicketLedgerIndex {
    fn from_sorted_tickets(all: Vec<TicketRecord>) -> Self {
        let mut by_id = HashMap::with_capacity(all.len());
        let mut by_project: HashMap<String, Vec<usize>> = HashMap::new();
        let mut live_outgoing_by_from_task: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, t) in all.iter().enumerate() {
            by_id.insert(t.ticket_id.clone(), idx);
            by_project
                .entry(t.project_id.clone())
                .or_default()
                .push(idx);
            if ha_operators::status_projection_op::classify_ticket_status(t.status).is_live_outgoing
            {
                if let Some(from_tid) = t.from_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    live_outgoing_by_from_task
                        .entry(from_tid.to_string())
                        .or_default()
                        .push(idx);
                }
            }
        }
        Self {
            all,
            by_id,
            by_project,
            live_outgoing_by_from_task,
        }
    }

    pub(crate) fn get(&self, ticket_id: &str) -> Option<&TicketRecord> {
        let idx = *self.by_id.get(ticket_id.trim())?;
        self.all.get(idx)
    }

    pub(crate) fn filter_project(&self, project_id: Option<&str>) -> Vec<TicketRecord> {
        match project_id {
            None => self.all.clone(),
            Some(pid) => self
                .by_project
                .get(pid)
                .map(|indices| indices.iter().filter_map(|&i| self.all.get(i).cloned()).collect())
                .unwrap_or_default(),
        }
    }
}

impl KernelRuntime {
    pub(crate) fn load_ticket_ledger_index(&self) -> Arc<TicketLedgerIndex> {
        let path = self.tickets_journal_path();
        self.tickets_cache
            .read_or_load_map(
                &path,
                |p| {
                    let by_id: HashMap<String, TicketRecord> =
                        self.store.replay_fold(p, HashMap::new(), |by_id, e| {
                            apply_ticket_journal_entry(by_id, &e);
                        });
                    let mut all: Vec<TicketRecord> = by_id.into_values().collect();
                    all.sort_by(|a, b| {
                        b.updated_at
                            .cmp(&a.updated_at)
                            .then_with(|| a.ticket_id.cmp(&b.ticket_id))
                    });
                    Arc::new(TicketLedgerIndex::from_sorted_tickets(all))
                },
                Arc::clone,
            )
            .unwrap_or_default()
    }

    pub fn list_structured_tickets(&self, project_id: Option<&str>) -> Vec<TicketRecord> {
        self.load_ticket_ledger_index().filter_project(project_id)
    }

    pub(crate) fn get_structured_ticket(&self, ticket_id: &str) -> Option<TicketRecord> {
        let needle = ticket_id.trim();
        if needle.is_empty() {
            return None;
        }
        self.load_ticket_ledger_index().get(needle).cloned()
    }

    /// Generates the next monotonically increasing root ticket ID with origin prefix:
    /// - From CEO: `tkt-ceo-0001`, `tkt-ceo-0002`, ...
    /// - From a Project: `tkt-<projectId>-0001`, `tkt-<projectId>-0002`, ...
    /// - From External / Remote: `tkt-ext-0001`, `tkt-ext-0002`, ...
    pub fn next_root_ticket_id(&self, from_agent_key: &str) -> String {
        let origin_seg = if ha_types::is_ceo_agent(from_agent_key) {
            "ceo".to_string()
        } else if from_agent_key.starts_with("ext:")
            || from_agent_key.starts_with("remote:")
            || from_agent_key.eq_ignore_ascii_case("external")
        {
            "ext".to_string()
        } else {
            let proj = project_id_from_agent_key(from_agent_key);
            if proj.is_empty() {
                "ext".to_string()
            } else if ha_types::is_global_project(proj) {
                "ceo".to_string()
            } else {
                proj.to_string()
            }
        };
        let prefix = format!("tkt-{origin_seg}-");
        let existing = self.list_structured_tickets(None);
        let mut max_seq: usize = 0;
        for t in existing {
            if t.parent_ticket_id.is_none() {
                if let Some(rest) = t.ticket_id.strip_prefix(&prefix) {
                    if !rest.contains('.') {
                        if let Ok(n) = rest.parse::<usize>() {
                            if n > max_seq {
                                max_seq = n;
                            }
                        }
                    }
                }
            }
        }
        format!("{prefix}{:04}", max_seq + 1)
    }

    /// Generates the next hierarchical sub-ticket ID (`<parent>.1`, `<parent>.2`, ...)
    /// under an existing parent ticket ID so every sub-agent dispatch follows `ticket.subticket` coding.
    pub fn next_sub_ticket_id(&self, parent_ticket_id: &str) -> String {
        let prefix = format!("{parent_ticket_id}.");
        let existing = self.list_structured_tickets(None);
        let mut max_seq: usize = 0;
        for t in existing {
            if t.parent_ticket_id.as_deref() == Some(parent_ticket_id) {
                if let Some(rest) = t.ticket_id.strip_prefix(&prefix) {
                    if let Ok(n) = rest.parse::<usize>() {
                        if n > max_seq {
                            max_seq = n;
                        }
                    }
                }
            }
        }
        format!("{parent_ticket_id}.{}", max_seq + 1)
    }

    /// Mints an internal hierarchical ticket/sub-ticket bound to a `task.create` dispatch
    /// (`tkt-<8hex>` for root Explicit/CEO -> Implicit dispatch; `<parent>.N` for Implicit -> Sub-Agent).
    fn link_bugs_to_ticket_and_advance(&self, bug_ids: &[String], ticket_id: &str, actor: &str) -> Result<(), KernelError> {
        for bid in bug_ids {
            if let Some(existing_bug) = self.get_bug(bid) {
                let next_status = if ha_operators::fsm::is_bug_op_enabled(
                    existing_bug.status,
                    ha_operators::fsm::BugOp::StartProgress,
                ) {
                    Some(ha_types::BugStatus::InProgress)
                } else {
                    None
                };
                self.update_bug(
                    &existing_bug.bug_id,
                    next_status,
                    None,
                    None,
                    None,
                    Some(ticket_id),
                    actor,
                )?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mint_dispatch_ticket_with_bugs(
        &self,
        project_id: &str,
        parent_ticket_id: Option<&str>,
        title: &str,
        description: &str,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        assignee_agent_key: &str,
        linked_task_id: Option<&str>,
        bug_ids: &[String],
    ) -> Result<TicketRecord, KernelError> {
        self.mint_dispatch_ticket_with_kind_and_bugs(
            project_id,
            parent_ticket_id,
            None,
            title,
            description,
            from_agent_key,
            from_task_id,
            assignee_agent_key,
            linked_task_id,
            bug_ids,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mint_engineering_ticket_with_bugs(
        &self,
        project_id: &str,
        engineering_kind: &str,
        title: &str,
        description: &str,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        assignee_agent_key: &str,
        linked_task_id: Option<&str>,
        bug_ids: &[String],
    ) -> Result<TicketRecord, KernelError> {
        self.mint_dispatch_ticket_with_kind_and_bugs(
            project_id,
            None,
            Some(engineering_kind),
            title,
            description,
            from_agent_key,
            from_task_id,
            assignee_agent_key,
            linked_task_id,
            bug_ids,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mint_dispatch_ticket_with_kind_and_bugs(
        &self,
        project_id: &str,
        parent_ticket_id: Option<&str>,
        explicit_kind: Option<&str>,
        title: &str,
        description: &str,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        assignee_agent_key: &str,
        linked_task_id: Option<&str>,
        bug_ids: &[String],
    ) -> Result<TicketRecord, KernelError> {
        if project_id_from_agent_key(from_agent_key) == project_id {
            return Err(KernelError::Invalid("同项目执行须使用 Task，不能合成 Ticket".into()));
        }
        let normalized_bug_ids: Vec<String> = bug_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let alloc_lock = self.tickets_journal_path().with_extension("alloc.lock");
        let rec = self.store.with_path_lock(&alloc_lock, || -> Result<TicketRecord, KernelError> {
            let ticket_id = match parent_ticket_id.filter(|s| !s.trim().is_empty()) {
                Some(pt) => self.next_sub_ticket_id(pt),
                None => self.next_root_ticket_id(from_agent_key),
            };
            let caller_proj = project_id_from_agent_key(from_agent_key);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let kind_str = match explicit_kind.map(str::trim).filter(|s| !s.is_empty()) {
                Some(k) => k.to_string(),
                None if parent_ticket_id.is_some() => "subticket".into(),
                None => "task".into(),
            };
            let rec = TicketRecord {
                ticket_id: ticket_id.clone(),
                parent_ticket_id: parent_ticket_id.map(ToString::to_string),
                project_id: project_id.to_string(),
                kind: kind_str,
                title: title.to_string(),
                description: description.to_string(),
                status: TicketStatus::InProgress,
                assignee_agent_key: assignee_agent_key.to_string(),
                from_agent_key: from_agent_key.to_string(),
                from_project_id: if caller_proj.is_empty() {
                    None
                } else {
                    Some(caller_proj.to_string())
                },
                from_task_id: from_task_id.map(ToString::to_string),
                linked_task_id: linked_task_id.map(ToString::to_string),
                remote_origin: None,
                bug_ids: normalized_bug_ids.clone(),
                review_receipts: Vec::new(),
                summary: None,
                resolution: None,
                remote_delivery_outcome: None,
                remote_report_idempotency_key: None,
                remote_report_summary: None,
                remote_delivery_proof: None,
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
                .append(&self.tickets_journal_path(), "ticket.created", data)?;
            Ok(rec)
        })?;
        let ticket_id = rec.ticket_id.clone();
        self.link_bugs_to_ticket_and_advance(&normalized_bug_ids, &ticket_id, from_agent_key)?;
        self.broadcast_update("ticket.created", json!({ "ticket": rec }));
        Ok(rec)
    }

    pub fn create_structured_ticket(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        self.create_structured_ticket_with_wakeup_opt(
            target_proj, kind, title, description, requested_assignee, from_agent_key, from_task_id, &[], None, false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_structured_ticket_with_bugs(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        bug_ids: &[String],
    ) -> Result<TicketRecord, KernelError> {
        self.create_structured_ticket_with_wakeup_opt(
            target_proj, kind, title, description, requested_assignee, from_agent_key, from_task_id, bug_ids, None, false,
        )
    }

    /// Projects a `TicketRecord` into JSON enriched with FSM-computed `availableOperations`.
    pub fn project_ticket_with_ops(
        &self,
        rec: &TicketRecord,
        live_task_ids: &std::collections::HashSet<String>,
    ) -> Value {
        let has_live_linked_task = rec
            .linked_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some_and(|ltid| live_task_ids.contains(ltid));
        let acceptance_denial = match self.evaluate_ticket_delivery_acceptance(
            rec,
            ha_operators::review_op::AcceptanceConsumer::AvailableOperations,
            None,
        ) {
            ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow { .. } => None,
            ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                reason, ..
            } => Some(reason),
        };
        let ops = ha_operators::fsm::enabled_ticket_operations_with_reason(
            rec,
            has_live_linked_task,
            acceptance_denial.is_none(),
            acceptance_denial.as_deref(),
        );
        let mut val = json!(rec);
        if let Some(obj) = val.as_object_mut() {
            obj.insert("availableOperations".into(), json!(ops));
        }
        val
    }

    pub fn project_single_ticket(&self, rec: &TicketRecord) -> Value {
        let live_task_ids: std::collections::HashSet<String> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && Self::effective_task_status_in_state(&st, t).is_in_flight()
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        self.project_ticket_with_ops(rec, &live_task_ids)
    }

    /// Returns `true` iff `snap` is a shared long-lived Explicit or CEO conversational Main Session
    /// (which handles intake/triage across many tickets and MUST NEVER be bound as a 1:1 `linked_task_id`).
    pub(crate) fn is_shared_main_session_task(snap: &ha_types::TaskSnapshot) -> bool {
        let owner = ha_operators::fsm::effective_runtime_slot(snap);
        ha_operators::fsm::lookup_role_policy_for_key(
            owner,
            snap.subagent_role,
            snap.is_design_member(),
        )
        .is_control_plane_slot
            && snap.parent_task_id.is_none()
    }

    /// Single-entry invariant: a task can be bound as `Ticket.linked_task_id` ONLY when it is a
    /// dedicated execution task (NOT a shared Explicit/CEO Main Session) and does not belong to
    /// a different Ticket.
    pub(crate) fn is_dedicated_ticket_execution_task(
        snap: &ha_types::TaskSnapshot,
        ticket_id: &str,
    ) -> bool {
        if Self::is_shared_main_session_task(snap) {
            return false;
        }
        snap.ticket_id
            .as_deref()
            .map(|bt| bt.is_empty() || bt == ticket_id)
            .unwrap_or(true)
    }

    pub(crate) fn is_valid_ticket_link(&self, task_id: &str, ticket_id: &str) -> bool {
        let tid = task_id.trim();
        if tid.is_empty() {
            return false;
        }
        let st = self.read_state();
        match st.tasks.get(tid) {
            Some(snap) => Self::is_dedicated_ticket_execution_task(snap, ticket_id),
            // Allow preserving/reconciling a missing/purged task ID when explicitly passed
            None => true,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_project_explicit_session_live(&self, project_id: &str) -> bool {
        let explicit_key = default_explicit_agent_for_project(project_id);
        let st = self.read_state();
        st.tasks.values().any(|t| {
            t.agent_key.as_deref() == Some(explicit_key.as_str())
                && Self::is_task_running_or_queued_in_state(&st, t)
        })
    }

    /// Single Source of Truth for Ticket in-flight liveness (pure in-memory runtime truth,
    /// zero fake time-window grace hacks) shared by `list_bugs`, `reconcile_global_ticket_and_bug_states`,
    /// `get_auto_dispatch_status_map`, and `evaluate_project_automations`:
    /// - Phase B (dedicated execution task bound): live iff that dedicated task's effective
    ///   in-memory status is Running / Queued / Waiting / Blocked / ReadyForReview.
    /// - Phase A (awaiting Explicit triage, `linked_task_id == None` or historical shared session):
    ///   live ONLY iff the target project's Explicit Main Session is genuinely Running/Queued in
    ///   `st.active`/`st.queue` RIGHT NOW (or has an in-flight child ticket).
    pub(crate) fn compute_in_flight_ticket_ids(
        &self,
        tickets: &[TicketRecord],
    ) -> std::collections::HashSet<String> {
        use ha_types::TaskStatus;
        let (live_dedicated_tasks, shared_main_tasks, live_explicit_projects) = {
            let st = self.read_state();
            let mut live_ded = std::collections::HashSet::<String>::new();
            let mut shared_main = std::collections::HashSet::<String>::new();
            let mut live_exp_projs = std::collections::HashSet::<String>::new();
            if st.startup_inference_gate.paused {
                for pid in &st.startup_inference_gate.pending_task_ids {
                    live_ded.insert(pid.clone());
                }
            }
            for frozen_id in Self::collect_paused_task_ids_in_state(&st) {
                live_ded.insert(frozen_id);
            }
            for t in st.tasks.values() {
                if t.archived || t.stage == Some(TaskStage::Closed) {
                    continue;
                }
                let eff = Self::effective_task_status_in_state(&st, t);
                let is_shared = Self::is_shared_main_session_task(t);
                if is_shared {
                    shared_main.insert(t.task_id.clone());
                    if matches!(eff, TaskStatus::Running | TaskStatus::Queued) {
                        if let Some(ref pid) = t.project_id {
                            live_exp_projs.insert(pid.clone());
                        }
                    }
                } else if eff.is_in_flight() {
                    live_ded.insert(t.task_id.clone());
                }
            }
            (live_ded, shared_main, live_exp_projs)
        };

        let mut in_flight = std::collections::HashSet::<String>::new();
        // Pass 1: direct dedicated-task or active-triage tickets (strict memory truth)
        for t in tickets {
            if t.status.is_terminal() {
                continue;
            }
            match t.linked_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(ltid) if !shared_main_tasks.contains(ltid) => {
                    if live_dedicated_tasks.contains(ltid) {
                        in_flight.insert(t.ticket_id.clone());
                    }
                }
                _ => {
                    // Phase A: ONLY in-flight while target project's Explicit Main Session is
                    // genuinely Running or Queued in memory right now.
                    if live_explicit_projects.contains(&t.project_id) {
                        in_flight.insert(t.ticket_id.clone());
                    }
                }
            }
        }
        // Pass 2: parent tickets with any in-flight child ticket are also in-flight
        let child_parents: Vec<String> = tickets
            .iter()
            .filter(|c| in_flight.contains(&c.ticket_id))
            .filter_map(|c| c.parent_ticket_id.clone())
            .collect();
        for pid in child_parents {
            in_flight.insert(pid);
        }
        in_flight
    }

    /// Finds an existing persistent non-terminal Ticket (`Open` | `Triaged` | `InProgress`)
    /// in `project_id` that is already tracking `bug_id` (case-insensitive).
    /// Enforces the Single-Active-Ticket-Per-Bug invariant so restarts or repeated dispatches
    /// NEVER mint duplicate tickets for an unclosed bug.
    pub fn find_active_ticket_for_bug(
        &self,
        project_id: &str,
        bug_id: &str,
    ) -> Option<TicketRecord> {
        let needle = bug_id.trim();
        if needle.is_empty() {
            return None;
        }
        self.list_structured_tickets(Some(project_id))
            .into_iter()
            .find(|t| !t.status.is_terminal() && t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(needle)))
    }

    /// Creates a structured Ticket; when `suppress_explicit_wakeup` is `true` (used by batch
    /// bug dispatch), skips per-ticket Explicit wakeup so the caller sends ONE consolidated
    /// batch wakeup message to `<project>:explicit` instead of N separate stacked wakeups.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_structured_ticket_with_wakeup_opt(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        bug_ids: &[String],
        remote_origin: Option<ha_types::RemoteTicketOrigin>,
        suppress_explicit_wakeup: bool,
    ) -> Result<TicketRecord, KernelError> {
        self.create_structured_ticket_with_wakeup_status(
            target_proj,
            kind,
            title,
            description,
            requested_assignee,
            from_agent_key,
            from_task_id,
            bug_ids,
            remote_origin,
            suppress_explicit_wakeup,
        )
        .map(|(rec, _)| rec)
    }

    /// Creates or reuses a structured Ticket and returns `(record, newly_created)` where
    /// `newly_created` is `true` ONLY when a brand-new Ticket was persisted to `tickets.jsonl`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_structured_ticket_with_wakeup_status(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        bug_ids: &[String],
        remote_origin: Option<ha_types::RemoteTicketOrigin>,
        suppress_explicit_wakeup: bool,
    ) -> Result<(TicketRecord, bool), KernelError> {
        self.create_structured_ticket_with_wakeup_status_admitted(
            target_proj,
            kind,
            title,
            description,
            requested_assignee,
            from_agent_key,
            from_task_id,
            bug_ids,
            remote_origin,
            suppress_explicit_wakeup,
            None,
        )
    }

    /// Single authoritative Ticket creation / reuse entrypoint. Callers that already ran
    /// `admit_ticket_dispatch_and_bugs` (e.g., `op_ticket_create` / `task.create`) pass
    /// `pre_admitted = Some(...)` so kind and `bugIds` are validated once, never twice.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_structured_ticket_with_wakeup_status_admitted(
        self: &Arc<Self>,
        target_proj: &str,
        kind: &str,
        title: &str,
        description: &str,
        requested_assignee: Option<&str>,
        from_agent_key: &str,
        from_task_id: Option<&str>,
        bug_ids: &[String],
        remote_origin: Option<ha_types::RemoteTicketOrigin>,
        suppress_explicit_wakeup: bool,
        pre_admitted: Option<(&'static ha_operators::fsm::SwarmDispatchAdmissionRow, Vec<String>)>,
    ) -> Result<(TicketRecord, bool), KernelError> {
        if let Some(origin) = remote_origin.as_ref() {
            if let Some(existing) = self.list_structured_tickets(None).into_iter().find(|t| {
                t.remote_origin.as_ref().is_some_and(|o|
                    o.node_id == origin.node_id && o.origin_ticket_id == origin.origin_ticket_id)
            }) {
                if existing.project_id != target_proj || existing.kind != kind
                    || existing.title != title || existing.description != description
                    || existing.bug_ids != bug_ids
                {
                    return Err(KernelError::Invalid("remote Ticket replay changed original delegation".into()));
                }
                if !existing.status.is_terminal() {
                    self.link_bugs_to_ticket_and_advance(&existing.bug_ids, &existing.ticket_id, from_agent_key)?;
                    if !suppress_explicit_wakeup {
                        self.wake_structured_ticket_receiver(&existing)?;
                    }
                }
                return Ok((existing, false));
            }
        }
        let (_admission, normalized_bug_ids) = match pre_admitted {
            Some(admitted) => admitted,
            None => self
                .admit_ticket_dispatch_and_bugs(target_proj, kind, bug_ids)
                .map_err(KernelError::Invalid)?,
        };
        let bug_context_block = self.format_bugs_context_for_ticket(&normalized_bug_ids);
        let inherited_parent_ticket = from_task_id
            .and_then(|tid| self.get_task(tid))
            .and_then(|t| t.snapshot.ticket_id);
        if !self.project_exists(target_proj) {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("目标项目不存在：{target_proj}，无法创建 Ticket"),
            )));
        }
        let caller_proj = project_id_from_agent_key(from_agent_key);
        let is_cross_project = !target_proj.is_empty() && target_proj != caller_proj;
        if !is_cross_project {
            return Err(KernelError::Invalid("同项目执行须使用 task.create，不能创建内部 Ticket".into()));
        }
        let assignee = requested_assignee.map(str::trim).filter(|s| !s.is_empty())
            .map(str::to_string).unwrap_or_else(|| default_explicit_agent_for_project(target_proj));
        if assignee != default_explicit_agent_for_project(target_proj) {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                "跨项目 Ticket 只能交给目标项目的显式 Agent",
            )));
        }
        let derived_task_kind =
            ha_operators::fsm::lookup_ticket_kind_spec(kind).map(|s| s.default_task_kind);
        // Table-driven Ticket reuse & delegation identity adjudication (`TICKET_REUSE_DELEGATION_TABLE`).
        // Distinguishes: multi-bug archive, terminated commitment, same cross-project delegation,
        // independent local initiator, and distinct remote delegation.
        let (existing_commitment, existing_tkt_opt, delegation_identity) =
            if normalized_bug_ids.len() == 1 {
                let needle = normalized_bug_ids[0].trim();
                let bug_tickets: Vec<TicketRecord> = self
                    .list_structured_tickets(Some(target_proj))
                    .into_iter()
                    .filter(|t| t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(needle)))
                    .collect();
                let active_tickets: Vec<TicketRecord> = bug_tickets
                    .iter()
                    .filter(|t| !t.status.is_terminal())
                    .cloned()
                    .collect();
                if let Some(same) = active_tickets.iter().find(|t| {
                    ha_operators::fsm::ticket_fsm_op::classify_ticket_delegation_identity(
                        &t.from_agent_key,
                        t.remote_origin.as_ref(),
                        from_agent_key,
                        remote_origin.as_ref(),
                    ) == ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::SameCrossProjectDelegation
                }) {
                    (
                        ha_operators::fsm::ticket_fsm_op::ExistingTicketCommitmentState::Active,
                        Some(same.clone()),
                        ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::SameCrossProjectDelegation,
                    )
                } else if let Some(remote_conflict) = active_tickets.iter().find(|t| {
                    ha_operators::fsm::ticket_fsm_op::classify_ticket_delegation_identity(
                        &t.from_agent_key,
                        t.remote_origin.as_ref(),
                        from_agent_key,
                        remote_origin.as_ref(),
                    ) == ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::DistinctRemoteDelegation
                }) {
                    (
                        ha_operators::fsm::ticket_fsm_op::ExistingTicketCommitmentState::Active,
                        Some(remote_conflict.clone()),
                        ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::DistinctRemoteDelegation,
                    )
                } else if let Some(other_local) = active_tickets.into_iter().next() {
                    (
                        ha_operators::fsm::ticket_fsm_op::ExistingTicketCommitmentState::Active,
                        Some(other_local),
                        ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::IndependentInitiator,
                    )
                } else if !bug_tickets.is_empty() {
                    (
                        ha_operators::fsm::ticket_fsm_op::ExistingTicketCommitmentState::Terminated,
                        None,
                        ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::SameCrossProjectDelegation,
                    )
                } else {
                    (
                        ha_operators::fsm::ticket_fsm_op::ExistingTicketCommitmentState::None,
                        None,
                        ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::SameCrossProjectDelegation,
                    )
                }
            } else {
                (
                    ha_operators::fsm::ticket_fsm_op::ExistingTicketCommitmentState::None,
                    None,
                    ha_operators::fsm::ticket_fsm_op::TicketDelegationIdentity::SameCrossProjectDelegation,
                )
            };
        let upgrade_kind_to_engineering = existing_tkt_opt.as_ref().is_some_and(|t| {
            ha_operators::fsm::should_upgrade_ticket_kind_on_reuse(&t.kind, kind)
        });
        let reuse_action = ha_operators::fsm::ticket_fsm_op::evaluate_ticket_reuse_delegation(
            ha_operators::fsm::ticket_fsm_op::TicketReuseDelegationFacts {
                is_single_bug_archive: normalized_bug_ids.len() == 1,
                existing_commitment,
                delegation_identity,
                upgrade_kind_to_engineering,
            },
        )
        .map_err(KernelError::Invalid)?;
        match reuse_action {
            ha_operators::fsm::ticket_fsm_op::TicketReuseDelegationAction::RejectDistinctDelegation => {
                return Err(KernelError::Invalid(
                    "Bug already has an active Ticket for a different delegation".into(),
                ));
            }
            ha_operators::fsm::ticket_fsm_op::TicketReuseDelegationAction::MintNew => {}
            ha_operators::fsm::ticket_fsm_op::TicketReuseDelegationAction::ReuseKeepKind
            | ha_operators::fsm::ticket_fsm_op::TicketReuseDelegationAction::ReuseUpgradeKind => {
                let mut existing_tkt = existing_tkt_opt.ok_or_else(|| {
                    KernelError::Invalid("TICKET_REUSE_DELEGATION_TABLE reuse fact disappeared".into())
                })?;
                if reuse_action
                    == ha_operators::fsm::ticket_fsm_op::TicketReuseDelegationAction::ReuseUpgradeKind
                {
                    let mut up = BTreeMap::new();
                    up.insert("ticketId".into(), Value::String(existing_tkt.ticket_id.clone()));
                    up.insert("kind".into(), Value::String(kind.to_string()));
                    up.insert("updatedBy".into(), Value::String(from_agent_key.to_string()));
                    self.store.append(&self.tickets_journal_path(), "ticket.updated", up)?;
                    {
                        existing_tkt.kind = kind.to_string();
                        self.broadcast_update(
                            "ticket.updated",
                            json!({
                                "ticketId": existing_tkt.ticket_id,
                                "kind": existing_tkt.kind,
                                "upgradedFromLightweight": true,
                            }),
                        );
                    }
                }
                if let Some(existing_bug) = self.get_bug(&normalized_bug_ids[0]) {
                    if ha_operators::fsm::is_bug_op_enabled(existing_bug.status, ha_operators::fsm::BugOp::StartProgress) {
                        self.update_bug(
                            &existing_bug.bug_id,
                            Some(ha_types::BugStatus::InProgress),
                            None,
                            None,
                            None,
                            Some(&existing_tkt.ticket_id),
                            from_agent_key,
                        )?;
                    }
                }
                if is_cross_project && !suppress_explicit_wakeup {
                    let target_explicit = default_explicit_agent_for_project(target_proj);
                    let target_cwd = self.find_project_cwd(target_proj);
                    let existing_id = existing_tkt.ticket_id.clone();
                    let resume_directive = format!(
                        "[续办已有持久化 Ticket {existing_id} · 来自 {from_agent_key}]\n类型：{}\n标题：{}\n详情：{description}{bug_context_block}\n\n该 Bug 已存在未关闭的持久化 Ticket（{existing_id}），请直接沿用此工单继续推进（严禁新建重复单据）：\n1. 若尚未派发独立隐式执行任务，请立即调用 task.create(ticketId=\"{existing_id}\", ...) 派发执行；\n2. 完成后调用 ticket.resolve(ticketId=\"{existing_id}\", resolution=\"...\") 或 ticket.reject(ticketId=\"{existing_id}\", reason=\"...\") 收口。",
                        existing_tkt.kind,
                        existing_tkt.title
                    );
                    self.create_task(
                        TaskCreateInput {
                            title: format!("续办 Ticket [{existing_id}] {}", existing_tkt.title),
                            directive: resume_directive,
                            project_id: Some(target_proj.to_string()),
                            parent_task_id: None,
                            ticket_id: Some(existing_id),
                            creator_id: Some(from_agent_key.to_string()),
                            initial_owner: Some(target_explicit.clone()),
                            agent_key: Some(target_explicit),
                            workspace_cwd: target_cwd,
                            task_kind: derived_task_kind,
                            delivery_event_id: Some(format!("event:ticket_received:{}", existing_tkt.ticket_id)),
                            bug_ids: normalized_bug_ids.clone(),
                            ..Default::default()
                        },
                        true,
                        CreateTrustLevel::Internal,
                    )?;
                }
                return Ok((existing_tkt, false));
            }
        }
        let caller_dispatch = ha_operators::fsm::lookup_task_dispatch_policy(
            ha_operators::fsm::resolve_role_profile_id(
                ConsoleAgentRole::from_agent_key(from_agent_key),
                None,
                false,
                false,
            ),
        );

        // Table-driven parent inheritance guard: NEVER inherit a terminal (`Resolved`/`Rejected`)
        // or foreign-project `parentTicketId` from the caller's host task.
        let parent_meta = inherited_parent_ticket.as_deref().and_then(|pt| {
            self.list_structured_tickets(None)
                .into_iter()
                .find(|t| t.ticket_id == pt)
        });
        let effective_parent_ticket = match ha_operators::fsm::evaluate_ticket_parent_inheritance(
            ha_operators::fsm::TicketParentInheritFacts {
                has_inherited_parent: parent_meta.is_some(),
                parent_is_active: parent_meta
                    .as_ref()
                    .map(|p| !p.status.is_terminal())
                    .unwrap_or(false),
                parent_same_target_project: parent_meta
                    .as_ref()
                    .map(|p| p.project_id == target_proj)
                    .unwrap_or(false),
                is_cross_project,
                can_forward_cross_project_parent: caller_dispatch
                    .can_forward_cross_project_parent_ticket,
            },
        ) {
            ha_operators::fsm::TicketParentInheritAction::Inherit => inherited_parent_ticket,
            ha_operators::fsm::TicketParentInheritAction::ClearToRoot => None,
        };
        // Atomic Ticket Allocation & Write-Before-Dispatch Law:
        // Perform monotonic `ticket_id` allocation and `"ticket.created"` journal persistence
        // strictly inside `tickets.alloc.lock` BEFORE calling `create_task`,
        // so `ValidateTicketCoupling` immediately sees the persisted Ticket and concurrent calls
        // can NEVER allocate colliding `tkt-*-NNNN` sequence numbers.
        let alloc_lock = self.tickets_journal_path().with_extension("alloc.lock");
        let rec = self.store.with_path_lock(&alloc_lock, || -> Result<TicketRecord, KernelError> {
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let ticket_id = match effective_parent_ticket.as_deref() {
                Some(pt) if !pt.trim().is_empty() => self.next_sub_ticket_id(pt),
                _ => self.next_root_ticket_id(from_agent_key),
            };
            let rec = TicketRecord {
                ticket_id,
                parent_ticket_id: effective_parent_ticket.clone(),
                project_id: target_proj.to_string(),
                kind: kind.to_string(),
                title: title.to_string(),
                description: description.to_string(),
                status: TicketStatus::Open,
                assignee_agent_key: assignee.clone(),
                from_agent_key: from_agent_key.to_string(),
                from_project_id: if caller_proj.is_empty() {
                    None
                } else {
                    Some(caller_proj.to_string())
                },
                from_task_id: from_task_id.map(ToString::to_string),
                linked_task_id: None,
                remote_origin: remote_origin.clone(),
                bug_ids: normalized_bug_ids.clone(),
                review_receipts: Vec::new(),
                summary: None,
                resolution: None,
                remote_delivery_outcome: None,
                remote_report_idempotency_key: None,
                remote_report_summary: None,
                remote_delivery_proof: None,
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
                .append(&self.tickets_journal_path(), "ticket.created", data)?;
            Ok(rec)
        })?;
        let ticket_id = rec.ticket_id.clone();

        // Auto-link referenced Bug/Feature records to this Ticket and advance via BugFSM table
        // BEFORE waking/dispatching the execution task so the worker sees consistent linked Bug state.
        self.link_bugs_to_ticket_and_advance(&normalized_bug_ids, &ticket_id, from_agent_key)?;

        // Cross-project commitments are received by the target project's Explicit session.
        if is_cross_project {
            if !suppress_explicit_wakeup {
                self.wake_structured_ticket_receiver(&rec)?;
            }
        }

        self.broadcast_update("ticket.created", json!({ "ticket": rec }));
        Ok((rec, true))
    }

    fn wake_structured_ticket_receiver(self: &Arc<Self>, rec: &TicketRecord) -> Result<(), KernelError> {
                let target_proj = &rec.project_id;
                let ticket_id = &rec.ticket_id;
                let title = &rec.title;
                let kind = &rec.kind;
                let description = &rec.description;
                let from_agent_key = &rec.from_agent_key;
                let bug_context_block = self.format_bugs_context_for_ticket(&rec.bug_ids);
                let target_explicit = default_explicit_agent_for_project(target_proj);
                let triage_directive = format!(
                    "[跨项目 Ticket 挂单 {ticket_id} · 来自 {from_agent_key}]\n类型：{kind}\n标题：{title}\n详情：{description}{bug_context_block}\n\n请作为项目「{target_proj}」的显式 Agent 评估此 Ticket：\n1. 调用 ticket.update(ticketId=\"{ticket_id}\", status=\"in_progress\") 接单，并按需拆解派发给本项目内部隐式 Agent 执行；\n2. 完成后调用 ticket.resolve(ticketId=\"{ticket_id}\", resolution=\"...\") 或 ticket.reject(ticketId=\"{ticket_id}\", reason=\"...\") 回传结案结果给发起方。"
                );
                // Wake the project's shared Explicit Main Session for triage.
                // NEVER bind a shared Explicit/CEO Main Session into `rec.linked_task_id`;
                // `linked_task_id` is reserved exclusively for a dedicated 1:1 execution task.
                self.create_task(
                    TaskCreateInput {
                        title: format!("Ticket [{ticket_id}] {title}"),
                        directive: triage_directive,
                        project_id: Some(target_proj.to_string()),
                        // Do NOT bind cross-project `parent_task_id` to originator's task;
                        // cross-project tickets wake the originator strictly on ticket.resolve / ticket.reject.
                        parent_task_id: None,
                        ticket_id: Some(ticket_id.clone()),
                        creator_id: Some(from_agent_key.to_string()),
                        initial_owner: Some(target_explicit.clone()),
                        agent_key: Some(target_explicit),
                        workspace_cwd: self.find_project_cwd(target_proj),
                        task_kind: ha_operators::fsm::lookup_ticket_kind_spec(kind).map(|s| s.default_task_kind),
                        delivery_event_id: Some(format!("event:ticket_received:{ticket_id}")),
                        bug_ids: rec.bug_ids.clone(),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
        Ok(())
    }

    pub fn update_structured_ticket(
        &self,
        ticket_id: &str,
        actor: &str,
        status: Option<TicketStatus>,
        linked_task_id: Option<&str>,
        note: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        let existing = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .ok_or_else(|| {
                KernelError::Invalid(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                    &format!("unknown ticket: {ticket_id}"),
                ))
            })?;
        if let Some(st) = status {
            if st == TicketStatus::Resolved {
                return Err(KernelError::Invalid(
                    "ticket.update 不允许核销，请使用 ticket.resolve 校验交付结果和 ReviewReceipt"
                        .into(),
                ));
            }
            ha_operators::fsm::evaluate_ticket_transition(&existing, st, false)
                .map_err(KernelError::Invalid)?;
        }
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String(ticket_id.to_string()));
        data.insert("actor".into(), Value::String(actor.to_string()));
        if let Some(st) = status {
            if let Ok(v) = serde_json::to_value(st) {
                data.insert("status".into(), v);
            }
        }
        if let Some(lt) = linked_task_id {
            let trimmed = lt.trim();
            if trimmed.is_empty() {
                data.insert("linkedTaskId".into(), Value::String(String::new()));
            } else if self.is_valid_ticket_link(trimmed, ticket_id) {
                data.insert("linkedTaskId".into(), Value::String(trimmed.to_string()));
            }
        }
        if let Some(n) = note {
            data.insert("note".into(), Value::String(n.to_string()));
        }
        self.store
            .append(&self.tickets_journal_path(), "ticket.updated", data)?;
        let updated = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .unwrap_or(existing);
        self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        Ok(updated)
    }

    /// Appends a runtime-minted, unforgeable `ReviewReceipt` directly onto `ticket_id` and its
    /// ancestor Ticket chain (up to root) in `tickets.jsonl`, so every Ticket carries verifiable
    /// independent Reviewer traces (`reviewTicketId`, model, verdict, answer summary, standalone `.md` report).
    pub fn attach_ticket_review_receipt(
        &self,
        ticket_id: &str,
        receipt: &ha_types::ReviewReceipt,
    ) -> Result<(), KernelError> {
        let start = ticket_id.trim();
        if start.is_empty() {
            return Ok(());
        }
        let all = self.list_structured_tickets(None);
        let by_id: HashMap<&str, &TicketRecord> =
            all.iter().map(|t| (t.ticket_id.as_str(), t)).collect();
        let receipt_val = serde_json::to_value(receipt)?;
        let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut updated_ids: Vec<String> = Vec::new();
        let mut cur = Some(start.to_string());
        for _ in 0..16 {
            let Some(cid) = cur.take() else {
                break;
            };
            if !visited.insert(cid.clone()) {
                break;
            }
            let Some(rec) = by_id.get(cid.as_str()) else {
                break;
            };
            let already_attached = rec
                .review_receipts
                .iter()
                .any(|existing| existing.receipt_id == receipt.receipt_id);
            if !already_attached {
                let mut data = BTreeMap::new();
                data.insert("ticketId".into(), Value::String(cid.clone()));
                data.insert("receipt".into(), receipt_val.clone());
                self.store
                    .append(&self.tickets_journal_path(), "ticket.review_receipt", data)?;
                updated_ids.push(cid.clone());
            }
            cur = rec
                .parent_ticket_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
        }
        if !updated_ids.is_empty() {
            let fresh = self.list_structured_tickets(None);
            for uid in updated_ids {
                if let Some(t) = fresh.iter().find(|t| t.ticket_id == uid) {
                    self.broadcast_update("ticket.updated", json!({ "ticket": t }));
                }
            }
        }
        Ok(())
    }

    /// Single-exit sub-ticket closure used by subagent `task.close`: writes to `tickets.jsonl`,
    /// cascades linked Bug status, and broadcasts SSE `ticket.updated`, without spawning duplicate
    /// top-level originator callback tasks.
    pub fn close_sub_ticket(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        rejected: bool,
        resolution: &str,
    ) -> Result<TicketRecord, KernelError> {
        self.resolve_or_reject_ticket_inner(ticket_id, actor, rejected, resolution, None, false, None)
    }

    pub fn resolve_or_reject_ticket(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        rejected: bool,
        resolution: &str,
    ) -> Result<TicketRecord, KernelError> {
        self.resolve_or_reject_ticket_with_outcome(
            ticket_id,
            actor,
            rejected,
            resolution,
            None,
        )
    }

    pub fn resolve_or_reject_ticket_with_outcome(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        rejected: bool,
        resolution: &str,
        explicit_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> Result<TicketRecord, KernelError> {
        self.resolve_or_reject_ticket_inner(
            ticket_id,
            actor,
            rejected,
            resolution,
            explicit_outcome,
            actor != "system:reconcile",
            None,
        )
    }

    pub(crate) fn resolve_remote_ticket_report(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        resolution: &str,
        outcome: Option<ha_types::DeliveryOutcome>,
        idempotency_key: &str,
    ) -> Result<TicketRecord, KernelError> {
        self.resolve_or_reject_ticket_inner(
            ticket_id,
            actor,
            false,
            resolution,
            outcome,
            false,
            Some(idempotency_key),
        )
    }

    fn resolve_or_reject_ticket_inner(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        rejected: bool,
        resolution: &str,
        explicit_outcome: Option<ha_types::DeliveryOutcome>,
        emit_callback: bool,
        remote_report_idempotency_key: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        let trimmed_res = resolution.trim();
        if trimmed_res.is_empty() {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::MissingRequiredSummary,
                "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。",
            )));
        }
        let existing = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .ok_or_else(|| {
                KernelError::Invalid(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                    &format!("unknown ticket: {ticket_id}"),
                ))
            })?;
        if !rejected {
            let all_tasks = self.list_tasks(None);
            let linked_tid_ref = existing.linked_task_id.as_deref();
            let has_unclosed_live_tasks = all_tasks.iter().any(|t| {
                !t.snapshot.archived
                    && t.snapshot.stage != Some(ha_types::TaskStage::Closed)
                    && !Self::is_shared_main_session_task(&t.snapshot)
                    && t.snapshot.ticket_id.as_deref() == Some(ticket_id)
                    && linked_tid_ref != Some(t.snapshot.task_id.as_str())
                    && !(t.snapshot.subagent_role.is_none()
                        && t.snapshot.agent_key.as_deref() == Some(actor))
                    && t.snapshot.status.is_in_flight()
                    && t.snapshot.status != ha_types::TaskStatus::ReadyForReview
            });
            let all_tickets = self.list_structured_tickets(Some(&existing.project_id));
            let has_other_active_ticket = all_tickets.iter().any(|t| {
                t.ticket_id != ticket_id
                    && matches!(
                        t.status,
                        TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                    )
                    && ((!existing.bug_ids.is_empty()
                        && t.bug_ids
                            .iter()
                            .any(|b| existing.bug_ids.iter().any(|eb| eb.eq_ignore_ascii_case(b))))
                        || (existing.parent_ticket_id.is_some()
                            && t.parent_ticket_id == existing.parent_ticket_id))
            });
            let consumer = if actor == "system:reconcile" {
                ha_operators::review_op::AcceptanceConsumer::SystemReconcile
            } else {
                ha_operators::review_op::AcceptanceConsumer::TicketResolve
            };
            let acceptance =
                self.evaluate_ticket_delivery_acceptance(&existing, consumer, explicit_outcome);
            let acceptance_denial_reason = match acceptance {
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow { .. } => None,
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny {
                    reason,
                    ..
                } => Some(reason),
            };
            ha_operators::fsm::evaluate_ticket_resolve_guard(
                &existing,
                &ha_operators::fsm::TicketResolveGuardContext {
                    has_valid_ok_review: acceptance_denial_reason.is_none(),
                    acceptance_denial_reason,
                    is_last_active_ticket_for_tasks: !has_other_active_ticket,
                    has_unclosed_live_tasks,
                },
            )
            .map_err(KernelError::Invalid)?;
            let effective_outcome = self.ticket_delivery_outcome(&existing, explicit_outcome)
                .map_err(KernelError::Invalid)?;
            if !existing.bug_ids.is_empty() && actor != "system:reconcile" {
                let proj_bugs = self.list_bugs(Some(&existing.project_id), None, true);
                let has_unresolved_linked_bug = existing.bug_ids.iter().any(|bid| {
                    proj_bugs.iter().any(|b| {
                        b.bug_id.eq_ignore_ascii_case(bid)
                            && !matches!(
                                b.status,
                                ha_types::BugStatus::Resolved | ha_types::BugStatus::Closed
                            )
                    })
                });
                ha_operators::fsm::evaluate_bug_ticket_conservation(
                    ha_operators::fsm::BugTicketConservationFacts {
                        has_unresolved_linked_bug,
                        resolves_bug_with_delivery: effective_outcome.resolves_business_archive(),
                        has_other_active_ticket_for_bug: has_other_active_ticket,
                    },
                )
                .map_err(KernelError::Invalid)?;
            }
        }
        let kind = if rejected {
            "ticket.rejected"
        } else {
            "ticket.resolved"
        };
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String(ticket_id.to_string()));
        data.insert("actor".into(), Value::String(actor.to_string()));
        data.insert("summary".into(), Value::String(trimmed_res.to_string()));
        data.insert(
            if rejected { "reason" } else { "resolution" }.into(),
            Value::String(trimmed_res.to_string()),
        );
        if let Some(id) = remote_report_idempotency_key {
            let clean_id = id.trim();
            if clean_id.is_empty() {
                return Err(KernelError::Invalid(
                    "remote Ticket report requires a non-empty idempotency key".into(),
                ));
            }
            data.insert(
                "remoteReportIdempotencyKey".into(),
                Value::String(clean_id.to_string()),
            );
            data.insert(
                "remoteReportSummary".into(),
                Value::String(trimmed_res.to_string()),
            );
        }
        let persisted_outcome = if rejected {
            ha_types::DeliveryOutcome::Rejected
        } else {
            self.ticket_delivery_outcome(&existing, explicit_outcome).map_err(KernelError::Invalid)?
        };
        data.insert(
            "deliveryOutcome".into(),
            Value::String(persisted_outcome.as_str().to_string()),
        );
        let ticket_event = self
            .store
            .append(&self.tickets_journal_path(), kind, data)?;
        let updated = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
            .unwrap_or(existing);

        // When a Ticket carrying Bug/Feature IDs resolves/rejects, update linked Bugs ONLY when
        // no other Open/InProgress tickets still reference the same Bug (multi-ticket safety).
        if !updated.bug_ids.is_empty() {
            let live_task_ids: std::collections::HashSet<String> = self
                .list_tasks(None)
                .into_iter()
                .filter(|t| {
                    matches!(
                        t.snapshot.status,
                        ha_types::TaskStatus::Created
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Waiting
                            | ha_types::TaskStatus::Blocked
                    )
                })
                .map(|t| t.snapshot.task_id)
                .collect();
            let remaining_open_tickets = self.list_structured_tickets(None);
            for bid in &updated.bug_ids {
                // Only count another Open/InProgress ticket as active if its linked task is actually live;
                // zombie sibling tickets with no live task must NOT block resolving the Bug.
                let has_other_active = remaining_open_tickets.iter().any(|t| {
                    t.ticket_id != ticket_id
                        && matches!(
                            t.status,
                            TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                        )
                        && t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(bid))
                        && t.linked_task_id
                            .as_deref()
                            .map(|tid| live_task_ids.contains(tid))
                            .unwrap_or(false)
                });
                if !rejected {
                    // Strict Domain Separation (Bug/Feature -> Ticket -> Task):
                    // Resolving a process Ticket (intake, triage, coordination, verification, or sub-slice)
                    // MUST NEVER automatically mark a Bug/Feature as `Resolved` or overwrite `bug.resolution`.
                    // Only an explicit `bug.update(status="resolved"|"closed", ...)` after verified delivery
                    // may transition a Bug/Feature to terminal status.
                    let note = if trimmed_res.is_empty() {
                        format!("Ticket {ticket_id} 已收口（未自动关闭 Bug，待显式验收后调用 bug.update 结案）")
                    } else {
                        let preview: String = trimmed_res.chars().take(180).collect();
                        format!("Ticket {ticket_id} 已收口：{preview}")
                    };
                    let _ = self.update_bug(
                        bid,
                        None,
                        Some(&note),
                        None,
                        None,
                        Some(ticket_id),
                        actor,
                    );
                } else {
                    let has_active_work = has_other_active || self.has_open_task_for_bug(bid);
                    self.rollback_idle_bug_if_admitted(
                        bid,
                        has_active_work,
                        ha_operators::fsm::bug_fsm_op::BugRollbackTrigger::TicketRejected,
                        &format!("Ticket {ticket_id} 已退回：{trimmed_res}"),
                        Some(ticket_id),
                        actor,
                    )?;
                }
            }
        }

        // Auto-complete any Priority Inbox items referencing this now-terminal Ticket.
        self.complete_inbox_items_by_ref(None, Some(ticket_id));

        if !emit_callback {
            self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
            return Ok(updated);
        }

        // Protocol identity comes from the durable cluster record. Structured dispatches must
        // keep their structured proof and delivery errors; only untracked legacy tickets use the
        // historical completion envelope.
        if let Some(ref ro) = updated.remote_origin {
            if !ro.node_id.is_empty() && !ro.origin_ticket_id.is_empty() {
                let cluster_status = if rejected { "blocked" } else { "completed" };
                let block_reason = rejected.then(|| trimmed_res.to_string());
                let is_structured_dispatch = self
                    .cluster_status()
                    .remote_tickets
                    .contains_key(&ro.origin_ticket_id);
                if is_structured_dispatch {
                    self.send_cross_machine_ticket_report(
                        &ro.origin_ticket_id,
                        cluster_status,
                        trimmed_res,
                        block_reason,
                    )?;
                } else if tokio::runtime::Handle::try_current().is_ok() {
                    let rt_clone = Arc::clone(self);
                    let dev_owned = ro.node_id.clone();
                    let env_type = if rejected {
                        "ticket.rejected"
                    } else {
                        "ticket.resolved"
                    };
                    let payload = json!({
                        "originTicketId": ro.origin_ticket_id,
                        "remoteTicketId": ticket_id,
                        "summary": trimmed_res,
                        "rejected": rejected,
                    });
                    tokio::spawn(async move {
                        let _ = rt_clone
                            .send_remote_envelope(&dev_owned, env_type, payload, "durable_queue")
                            .await;
                    });
                }
            }
            self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
            return Ok(updated);
        }

        // Notify and wake the originating project/task with structured callback.
        // Strict Issuer-Only Display Law: do NOT write downstream ticket returns directly as
        // "assistant" into the user's chat; deliver to the issuer via comm + task.input so the
        // ticket holder (Explicit/CEO) synthesizes and presents the final summary to the user.
        let verb = if rejected { "已退回" } else { "已解决" };
        let cb_msg = format!(
            "[Ticket 结案回执 {ticket_id} · {verb}]\n项目「{}」处理人 {} 返回 summary：\n{}",
            updated.project_id, actor, trimmed_res
        );
        let _ = self.send_agent_comm(
            actor,
            &updated.from_agent_key,
            &format!("Ticket {ticket_id} {verb}"),
            &cb_msg,
        );
        // A ticket callback notifies the issuer. Only the task owner may close
        // the associated work through task.close and its delivery gate.
        let mut woke_origin = false;
        if let Some(ref origin_tid) = updated.from_task_id {
            let should_wake = self
                .get_task(origin_tid)
                .map(|t| !t.snapshot.archived && t.snapshot.stage != Some(TaskStage::Closed))
                .unwrap_or(false);
            if should_wake {
                let reopen_reason = format!("ticket.callback: {}", updated.ticket_id);
                let callback_ev_id = ha_operators::fsm::build_collab_delivery_event_id(
                    "ticket_wakeup",
                    actor,
                    &updated.ticket_id,
                    &ticket_event.seq.to_string(),
                );
                match self.wake_task_with_correlated_input(
                    origin_tid,
                    &cb_msg,
                    &reopen_reason,
                    None,
                    "ticket_wakeup",
                    Some(&callback_ev_id),
                ) {
                    Ok(true) => woke_origin = true,
                    Ok(false) => {}
                    Err(err) => {
                        eprintln!(
                            "[tickets] wake_task_with_input failed for {origin_tid} ({}): {err}",
                            updated.ticket_id
                        );
                    }
                }
            }
        }
        // Fallback wakeup: if originating task was already closed or absent, spawn a callback task
        // on the originating agent so ticket resolution NEVER drops into a black hole.
        if !woke_origin
            && !updated.from_agent_key.trim().is_empty()
            && updated.from_agent_key != "user"
            && updated.from_agent_key != actor
        {
            let origin_proj = updated
                .from_project_id
                .clone()
                .unwrap_or_else(|| {
                    let p = ha_types::project_id_from_agent_key(&updated.from_agent_key);
                    if p.is_empty() {
                        ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
                    } else {
                        p.to_string()
                    }
                });
            let origin_cwd = self.find_project_cwd(&origin_proj);
            let callback_target = if self.is_registered_agent(&updated.from_agent_key) {
                updated.from_agent_key.clone()
            } else {
                default_explicit_agent_for_project(&origin_proj)
            };
            let cb_directive = if callback_target != updated.from_agent_key {
                format!(
                    "{cb_msg}\n\n[孤儿回执兜底] 原发起方（{}）已不可达，框架已回流给显式 Agent（{}）。请核对结果，若仍需隐式 Agent 继续处理请重新派发，否则向用户汇报并调用 task.close 收口。",
                    updated.from_agent_key, callback_target
                )
            } else {
                format!(
                    "{cb_msg}\n\n请核对上述 Ticket 结案回执，向用户汇报最终结果并完成收口（调用 task.close 或 ask.user）。"
                )
            };
            let _ = self.create_task(
                TaskCreateInput {
                    title: format!("Ticket 结案回调 [{ticket_id}] {}", updated.title),
                    directive: cb_directive,
                    project_id: Some(origin_proj),
                    parent_task_id: None,
                    creator_id: Some(actor.to_string()),
                    initial_owner: Some(callback_target.clone()),
                    agent_key: Some(callback_target),
                    workspace_cwd: origin_cwd,
                    task_category: Some(ha_types::TaskCategory::WakeupRelay),
                    delivery_event_id: Some(ha_operators::fsm::build_collab_delivery_event_id(
                        "ticket_wakeup",
                        actor,
                        &updated.ticket_id,
                        &ticket_event.seq.to_string(),
                    )),
                    ..Default::default()
                },
                true,
            CreateTrustLevel::Internal,
            );
        }
        self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        Ok(updated)
    }

    /// Global state convergence across Task -> Ticket -> Bug/Feature.
    /// Enforces canonical Ontology invariants:
    /// 1. Non-terminal Ticket whose `linked_task_id` is Succeeded -> Resolved; Failed/Stopped -> Rejected.
    /// 2. `InProgress`/`Triaged` Ticket whose `linked_task_id` is purged/missing -> Resolved (if resolution present) else Rejected.
    /// 3. `InProgress`/`Triaged` Ticket with no `linked_task_id` and no live child tickets (all children terminal or stale >10m) -> converged.
    /// 4. `InProgress` Bug with no live work -> Resolved (if resolution or resolved linked tickets) else Open/Reopened.
    /// 5. `Open` Bug with non-empty resolution, no live work, and all linked tickets terminal (with >=1 Resolved) -> Resolved.
    pub fn reconcile_global_ticket_and_bug_states(self: &Arc<Self>) -> Value {
        use ha_types::TaskStatus;
        let all_tasks = self.list_tasks(None);
        // Track `(status, bound_ticket_id, is_shared_main_session)` per task so we NEVER auto-close
        // or auto-reject tickets when a shared Explicit/CEO conversational Main Session ends a turn.
        let task_meta_by_id: HashMap<String, (TaskStatus, Option<String>, bool)> = all_tasks
            .iter()
            .map(|t| {
                let is_shared_main_session = Self::is_shared_main_session_task(&t.snapshot);
                (
                    t.snapshot.task_id.clone(),
                    (
                        t.snapshot.status.clone(),
                        t.snapshot.ticket_id.clone(),
                        is_shared_main_session,
                    ),
                )
            })
            .collect();
        let is_live_task_status = |st: &TaskStatus| {
            matches!(
                st,
                TaskStatus::Created
                    | TaskStatus::Queued
                    | TaskStatus::Running
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
                    | TaskStatus::ReadyForReview
            )
        };
        let mut live_task_ids: std::collections::HashSet<String> = all_tasks
            .iter()
            .filter(|t| is_live_task_status(&t.snapshot.status))
            .map(|t| t.snapshot.task_id.clone())
            .collect();
        // Tasks paused under the global startup restart-storm gate are still in-flight recovery
        // tasks (awaiting user click to resume); NEVER unlink their Tickets or demote their Bugs.
        let gate_pending_ids: std::collections::HashSet<String> = {
            let st = self.read_state();
            let mut set = Self::collect_paused_task_ids_in_state(&st);
            if st.startup_inference_gate.paused {
                set.extend(st.startup_inference_gate.pending_task_ids.iter().cloned());
            }
            set
        };
        live_task_ids.extend(gate_pending_ids.iter().cloned());

        // Pass 1: Reconcile Tickets strictly via `TICKET_RECONCILE_TABLE` (zero handwritten nested branch drift)
        let initial_tickets = self.list_structured_tickets(None);
        let tickets_by_id: HashMap<String, TicketRecord> = initial_tickets
            .iter()
            .map(|t| (t.ticket_id.clone(), t.clone()))
            .collect();
        let mut reconciled_tickets: Vec<String> = Vec::new();

        for t in &initial_tickets {
            let is_active_ticket = matches!(
                t.status,
                TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
            );
            if !is_active_ticket {
                continue;
            }
            let is_reconcilable_active =
                ha_operators::status_projection_op::classify_ticket_status(t.status)
                    .is_reconcilable_active;
            let existing_res = t
                .resolution
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let valid_linked = t
                .linked_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let linked_task_fact = match valid_linked {
                None => ha_operators::fsm::TicketLinkedTaskFact::None,
                Some(ltid) if live_task_ids.contains(ltid) => {
                    ha_operators::fsm::TicketLinkedTaskFact::Live
                }
                Some(ltid) => match task_meta_by_id.get(ltid) {
                    Some((_, bound_tid, is_shared_main))
                        if *is_shared_main
                            || bound_tid
                                .as_deref()
                                .map(|bt| !bt.is_empty() && bt != t.ticket_id.as_str())
                                .unwrap_or(false) =>
                    {
                        ha_operators::fsm::TicketLinkedTaskFact::MisboundSharedOrForeign
                    }
                    Some((TaskStatus::Succeeded, _, _)) => {
                        ha_operators::fsm::TicketLinkedTaskFact::Succeeded
                    }
                    Some((TaskStatus::Failed | TaskStatus::Stopped, _, _)) => {
                        ha_operators::fsm::TicketLinkedTaskFact::FailedOrStopped
                    }
                    Some(_) => ha_operators::fsm::TicketLinkedTaskFact::OtherNonLive,
                    None => ha_operators::fsm::TicketLinkedTaskFact::PurgedOrMissing,
                },
            };

            let (has_children, has_live_child, all_children_terminal_or_dead, any_child_resolved) =
                if linked_task_fact == ha_operators::fsm::TicketLinkedTaskFact::None {
                    let children: Vec<&TicketRecord> = initial_tickets
                        .iter()
                        .filter(|c| c.parent_ticket_id.as_deref() == Some(t.ticket_id.as_str()))
                        .collect();
                    let live_child = children.iter().any(|c| {
                        !ha_operators::fsm::is_ticket_terminal(c.status)
                            && c.linked_task_id
                                .as_deref()
                                .map(|id| live_task_ids.contains(id))
                                .unwrap_or(false)
                    });
                    let all_term = !children.is_empty()
                        && children.iter().all(|c| {
                            ha_operators::fsm::is_ticket_terminal(c.status)
                                || c.linked_task_id
                                    .as_deref()
                                    .map(|id| !live_task_ids.contains(id))
                                    .unwrap_or(true)
                        });
                    let any_res = children
                        .iter()
                        .any(|c| matches!(c.status, TicketStatus::Resolved));
                    (!children.is_empty(), live_child, all_term, any_res)
                } else {
                    (false, false, false, false)
                };

            let parent_is_terminal = t
                .parent_ticket_id
                .as_deref()
                .and_then(|pid| tickets_by_id.get(pid))
                .map(|p| ha_operators::fsm::is_ticket_terminal(p.status))
                .unwrap_or(false);
            let all_bugs_closed_like = !t.bug_ids.is_empty()
                && t.bug_ids.iter().all(|bid| {
                    self.get_bug(bid).map_or(false, |b| b.status.is_closed_like())
                });

            let passes_delivery_acceptance = self
                .evaluate_ticket_delivery_acceptance(
                    &t,
                    ha_operators::review_op::AcceptanceConsumer::SystemReconcile,
                    None,
                )
                .is_allowed();
            let action = ha_operators::fsm::evaluate_ticket_reconcile(
                &ha_operators::fsm::TicketReconcileFacts {
                    is_active_ticket,
                    is_reconcilable_active,
                    has_existing_resolution: existing_res.is_some(),
                    linked_task: linked_task_fact,
                    passes_delivery_acceptance,
                    has_children,
                    has_live_child,
                    all_children_terminal_or_dead,
                    any_child_resolved,
                    parent_is_terminal,
                    all_bugs_closed_like,
                },
            );

            match action {
                ha_operators::fsm::TicketReconcileAction::NoOp => {}
                ha_operators::fsm::TicketReconcileAction::UnlinkResetToOpen { note } => {
                    if self
                        .update_structured_ticket(
                            &t.ticket_id,
                            "system:reconcile",
                            Some(TicketStatus::Open),
                            Some(""),
                            Some(note),
                        )
                        .is_ok()
                    {
                        reconciled_tickets.push(t.ticket_id.clone());
                        let target_explicit = default_explicit_agent_for_project(&t.project_id);
                        let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                            target_agent_key: target_explicit,
                            project_id: Some(t.project_id.clone()),
                            category: ha_types::InboxCategory::Task,
                            priority: ha_types::InboxPriority::P1,
                            title: format!("[异常/缺失任务工单待分诊恢复] {} · {}", t.ticket_id, t.title),
                            summary: format!(
                                "工单 {}（kind={}）原关联任务已缺失、中断或未通过独立审查验收（{}），已重置为待分诊（Open）且未自动推断结案。请作为负责人核查：若仍需推进请调用 task.create(ticketId=\"{}\", ...) 派发执行；若已作废请调用 ticket.reject 明确退回。",
                                t.ticket_id, t.kind, note, t.ticket_id
                            ),
                            source: "system:reconcile".into(),
                            dedupe_key: Some(format!("legacy-orphan-ticket:{}", t.ticket_id)),
                            ref_task_id: None,
                            ref_ticket_id: Some(t.ticket_id.clone()),
                        });
                    }
                }
                ha_operators::fsm::TicketReconcileAction::ResolveWithExistingOrDefault {
                    default_summary,
                } => {
                    let summary = existing_res.unwrap_or(default_summary);
                    if self
                        .resolve_or_reject_ticket(&t.ticket_id, "system:reconcile", false, summary)
                        .is_ok()
                    {
                        reconciled_tickets.push(t.ticket_id.clone());
                    }
                }
                ha_operators::fsm::TicketReconcileAction::ResolveWithSummary { summary } => {
                    if self
                        .resolve_or_reject_ticket(&t.ticket_id, "system:reconcile", false, summary)
                        .is_ok()
                    {
                        reconciled_tickets.push(t.ticket_id.clone());
                    }
                }
                ha_operators::fsm::TicketReconcileAction::RejectWithReason { reason } => {
                    if self
                        .resolve_or_reject_ticket(&t.ticket_id, "system:reconcile", true, reason)
                        .is_ok()
                    {
                        reconciled_tickets.push(t.ticket_id.clone());
                    }
                }
                ha_operators::fsm::TicketReconcileAction::EnqueueExplicitTriageInbox => {
                    let target_explicit = default_explicit_agent_for_project(&t.project_id);
                    let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                        target_agent_key: target_explicit,
                        project_id: Some(t.project_id.clone()),
                        category: ha_types::InboxCategory::Task,
                        priority: ha_types::InboxPriority::P2,
                        title: format!("[遗留无主工单待分诊] {} · {}", t.ticket_id, t.title),
                        summary: format!(
                            "工单 {}（status={:?}, kind={}）当前无活跃关联任务。请核查：若仍需推进请调用 task.create(ticketId=\"{}\", ...) 重派执行；若已过时/已完成请调用 ticket.reject / ticket.resolve 结案。",
                            t.ticket_id, t.status, t.kind, t.ticket_id
                        ),
                        source: "system:reconcile".into(),
                        dedupe_key: Some(format!("legacy-orphan-ticket:{}", t.ticket_id)),
                        ref_task_id: None,
                        ref_ticket_id: Some(t.ticket_id.clone()),
                    });
                }
            }
        }

        // Pass 2: Reconcile Bugs using the EXACT SAME `compute_in_flight_ticket_ids` operator as `list_bugs`
        let fresh_tickets = self.list_structured_tickets(None);
        let in_flight_ticket_ids = self.compute_in_flight_ticket_ids(&fresh_tickets);
        let live_ticket_ids_from_tasks: std::collections::HashSet<String> = all_tasks
            .iter()
            .filter(|t| {
                (is_live_task_status(&t.snapshot.status)
                    || gate_pending_ids.contains(&t.snapshot.task_id))
                    && !Self::is_shared_main_session_task(&t.snapshot)
            })
            .filter_map(|t| t.snapshot.ticket_id.clone())
            .collect();
        let mut reconciled_bugs: Vec<String> = Vec::new();

        for b in self.list_bugs_raw(None, None, true) {
            let linked: Vec<&TicketRecord> = fresh_tickets
                .iter()
                .filter(|t| {
                    b.linked_ticket_ids.iter().any(|id| id == &t.ticket_id)
                        || t.bug_ids.iter().any(|id| id.eq_ignore_ascii_case(&b.bug_id))
                })
                .collect();
            let has_live_ticket = linked
                .iter()
                .any(|t| in_flight_ticket_ids.contains(&t.ticket_id));
            let has_live_task_ref = b
                .linked_ticket_ids
                .iter()
                .any(|id| live_ticket_ids_from_tasks.contains(id));
            let has_live_work = has_live_ticket
                || has_live_task_ref
                || self.has_open_task_for_bug(&b.bug_id);
            // Patrol supplies ONLY facts (`has_live_work`) and executes the unified Bug table verdict
            // (`BUG_IDLE_ROLLBACK_TABLE`). Never auto-promotes to Resolved and never rolls back Closed/Resolved.
            match self.rollback_idle_bug_if_admitted(
                &b.bug_id,
                has_live_work,
                ha_operators::fsm::bug_fsm_op::BugRollbackTrigger::PatrolReconcile,
                "关联任务已结束且无活动工单，系统自动回退待处理（未自动标记为已解决）",
                None,
                "system:reconcile",
            ) {
                Ok(Some(_)) => reconciled_bugs.push(b.bug_id.clone()),
                Ok(None) => {}
                Err(err) => {
                    eprintln!(
                        "[reconcile] bug {} idle rollback failed: {err}",
                        b.bug_id
                    );
                }
            }
        }

        json!({
            "ok": true,
            "reconciledTickets": reconciled_tickets.len(),
            "reconciledBugs": reconciled_bugs.len(),
            "ticketIds": reconciled_tickets,
            "bugIds": reconciled_bugs,
        })
    }
}

#[cfg(test)]
mod stage2a_ticket_fold_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    impl KernelRuntime {
        pub(crate) fn seed_legacy_ticket_kind_for_test(&self, ticket_id: &str, kind: &str) {
            let mut data = BTreeMap::new();
            data.insert("ticketId".into(), json!(ticket_id));
            data.insert("kind".into(), json!(kind));
            self.store.append(&self.tickets_journal_path(), "ticket.updated", data).unwrap();
        }
    }

    #[tokio::test]
    async fn fold_ticket_journal_matches_runtime_and_cold_hot_reads_have_zero_side_effects() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stage2a-ticket-fold-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws_a = rt.create_workspace("ws-alpha", dir.to_str().unwrap());
        let proj_alpha = ws_a.projects[0].id.clone();
        let proj_alpha_explicit = ha_types::default_explicit_agent_for_project(&proj_alpha);
        let ws_b = rt.create_workspace("ws-beta", dir.to_str().unwrap());
        let proj_beta = ws_b.projects[0].id.clone();
        let proj_beta_explicit = ha_types::default_explicit_agent_for_project(&proj_beta);

        let alpha_feature = rt.create_bug(Some(&proj_alpha), ha_types::BugKind::Feature,
            "Alpha feature", "fold fixture", Some("P2"), None, vec![], vec![], "user").unwrap();
        let beta_bug = rt.create_bug(Some(&proj_beta), ha_types::BugKind::Bug,
            "Beta bug", "fold fixture", Some("P1"), None, vec![], vec![], "user").unwrap();
        let t1 = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_alpha,
                "feature",
                "Ticket Alpha",
                "desc alpha",
                None,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
                &[alpha_feature.bug_id], None, true,
            )
            .unwrap();
        let t2 = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_beta,
                "bug",
                "Ticket Beta",
                "desc beta",
                None,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
                &[beta_bug.bug_id], None, true,
            )
            .unwrap();
        rt.update_structured_ticket(
            &t1.ticket_id,
            &proj_alpha_explicit,
            Some(TicketStatus::InProgress),
            Some("task-123"),
            Some("working"),
        )
        .unwrap();
        rt.resolve_or_reject_ticket(
            &t2.ticket_id,
            "done",
            true,
            &proj_beta_explicit,
        )
        .unwrap();

        let path = rt.tickets_journal_path_for_test();
        let entries = rt.store.replay(&path);
        let pure_proj = fold_ticket_journal(&entries);

        // Clear cache to force a cold read, subscribe to SSE broadcast to prove zero notifications.
        rt.tickets_cache.clear();
        let meta_before = std::fs::metadata(&path).unwrap();
        let mut rx = rt.subscribe_events();

        let cold = rt.list_structured_tickets(None);
        let hot = rt.list_structured_tickets(None);
        let meta_after = std::fs::metadata(&path).unwrap();

        assert_eq!(pure_proj.tickets, cold, "pure fold must match cold runtime read");
        assert_eq!(cold, hot, "hot cached read must match cold read");
        assert_eq!(
            pure_proj.filter_by_project(Some(&proj_alpha)),
            rt.list_structured_tickets(Some(&proj_alpha))
        );
        assert_eq!(
            meta_before.len(),
            meta_after.len(),
            "cold/hot reads must not append to tickets.jsonl"
        );
        assert!(
            rx.try_recv().is_err(),
            "cold/hot reads must not emit SSE business notifications"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_structured_ticket_enforces_ticket_fsm_terminal_and_review_guards() {
        let dir = std::env::temp_dir().join(format!(
            "ha-ticket-fsm-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("proj-fsm");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.join("data")),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace("fsm-proj", &proj_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj_id);
        let bug = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "fsm-guard-bug",
                "desc",
                Some("P1"),
                None,
                vec![],
                vec![],
                "user",
            )
            .unwrap();
        let tkt = rt
            .create_structured_ticket_with_bugs(
                &proj_id,
                "bug",
                "Fix FSM bug",
                "desc",
                Some(&explicit),
                "user",
                None,
                &[bug.bug_id.clone()],
            )
            .unwrap();
        // Engineering ticket cannot transition to Resolved via ticket.update without a valid .md ReviewReceipt
        let err_no_rev = rt
            .update_structured_ticket(
                &tkt.ticket_id,
                &explicit,
                Some(TicketStatus::Resolved),
                None,
                Some("attempting bypass"),
            )
            .expect_err("engineering ticket must not jump to Resolved without ReviewReceipt");
        assert!(err_no_rev.to_string().contains("ReviewReceipt"));

        // Rejecting moves it to terminal Rejected; subsequent transition back to InProgress must be rejected by FSM
        rt.resolve_or_reject_ticket(&tkt.ticket_id, &explicit, true, "duplicate")
            .unwrap();
        let err_terminal = rt
            .update_structured_ticket(
                &tkt.ticket_id,
                &explicit,
                Some(TicketStatus::InProgress),
                None,
                Some("illegal revert"),
            )
            .expect_err("terminal ticket must not revert to InProgress");
        assert!(err_terminal.to_string().contains("终态"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ticket_reuse_distinguishes_delegation_identity_and_patrol_rolls_back_reopened_bug() {
        let dir = std::env::temp_dir().join(format!(
            "ha-ticket-reuse-patrol-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("proj-reuse");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.join("data")),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let ws = rt.create_workspace("reuse-proj", &proj_dir.to_string_lossy());
        let proj_id = ws.projects[0].id.clone();

        let bug = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "delegation-identity-bug",
                "desc",
                Some("P1"),
                None,
                vec![],
                vec![],
                "user",
            )
            .unwrap();

        // 1) Initial cross-project delegation from `alpha:explicit` (lightweight -> upgraded on same-delegation reuse).
        let t1 = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_id,
                "debug",
                "Alpha fix request",
                "desc",
                None,
                "alpha:explicit",
                None,
                &[bug.bug_id.clone()],
                None,
                true,
            )
            .unwrap();

        // Same initiator (`alpha:explicit`) + same remote_origin (`None`) -> REUSES `t1`.
        let t1_reuse = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_id,
                "bug",
                "Alpha retry request",
                "desc retry",
                None,
                "alpha:explicit",
                None,
                &[bug.bug_id.clone()],
                None,
                true,
            )
            .unwrap();
        assert_eq!(t1_reuse.ticket_id, t1.ticket_id);

        // 2) Independent local initiator (`beta:explicit`) MUST NOT reuse `alpha:explicit`'s Ticket!
        let t_beta = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_id,
                "bug",
                "Beta independent request",
                "beta desc",
                None,
                "beta:explicit",
                None,
                &[bug.bug_id.clone()],
                None,
                true,
            )
            .unwrap();
        assert_ne!(
            t_beta.ticket_id, t1.ticket_id,
            "independent initiator must mint its own Ticket commitment"
        );

        // 3) Distinct remote delegation on the same active bug -> REJECTED!
        let remote_err = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_id,
                "bug",
                "Remote delegation conflict",
                "remote desc",
                None,
                "remote:node-x:ceo",
                None,
                &[bug.bug_id.clone()],
                Some(ha_types::RemoteTicketOrigin {
                    node_id: "node-x".into(),
                    from_agent_key: "remote:node-x:ceo".into(),
                    origin_ticket_id: "tkt-remote-1".into(),
                }),
                true,
            )
            .unwrap_err();
        assert!(
            remote_err.to_string().contains("different delegation"),
            "distinct remote delegation must be rejected: {remote_err}"
        );

        // 4) Terminate both active tickets; subsequent request from `alpha:explicit` mints a NEW Ticket!
        rt.resolve_or_reject_ticket(&t1.ticket_id, "alpha:explicit", true, "cancelled")
            .unwrap();
        rt.resolve_or_reject_ticket(&t_beta.ticket_id, "beta:explicit", true, "cancelled")
            .unwrap();
        let t_fresh = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_id,
                "bug",
                "Alpha fresh commitment",
                "after terminal",
                None,
                "alpha:explicit",
                None,
                &[bug.bug_id.clone()],
                None,
                true,
            )
            .unwrap();
        assert_ne!(t_fresh.ticket_id, t1.ticket_id);
        rt.resolve_or_reject_ticket(&t_fresh.ticket_id, "alpha:explicit", true, "done")
            .unwrap();

        // 5) Patrol `system:reconcile` rolls back an orphaned `InProgress` reopened Bug to persisted `Reopened`
        //    strictly via `BUG_IDLE_ROLLBACK_TABLE`!
        rt.discard_bug(&bug.bug_id, Some("temp close"), None, "user")
            .unwrap();
        let reopened = rt
            .reopen_bug(&bug.bug_id, "regression reproduced", None, Some("patrol"), "patrol")
            .unwrap();
        assert_eq!(reopened.status, ha_types::BugStatus::Reopened);
        assert_eq!(reopened.reopen_count, 1);
        rt.update_bug(
            &bug.bug_id,
            Some(ha_types::BugStatus::InProgress),
            Some("started work"),
            None,
            None,
            None,
            "user",
        )
        .unwrap();
        assert_eq!(
            rt.list_bugs_raw(Some(&proj_id), None, true)
                .into_iter()
                .find(|b| b.bug_id == bug.bug_id)
                .unwrap()
                .status,
            ha_types::BugStatus::InProgress
        );
        let rec1 = rt.reconcile_global_ticket_and_bug_states();
        assert_eq!(rec1["reconciledBugs"], json!(1));
        assert_eq!(
            rt.list_bugs_raw(Some(&proj_id), None, true)
                .into_iter()
                .find(|b| b.bug_id == bug.bug_id)
                .unwrap()
                .status,
            ha_types::BugStatus::Reopened,
            "patrol rollback must persist Reopened in bugs.jsonl via BUG_IDLE_ROLLBACK_TABLE"
        );
        // Second pass is strictly idempotent.
        let rec2 = rt.reconcile_global_ticket_and_bug_states();
        assert_eq!(rec2["reconciledBugs"], json!(0));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
