use std::sync::Arc;
use crate::CreateTrustLevel;
use crate::KernelRuntime;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    default_explicit_agent_for_project, project_id_from_agent_key, AdmittedTicketDispatch,
    BugArchiveRef, KernelError, ProjectScopeId, TaskExecutionRef, TaskStage, TicketCommitmentRef,
    TicketRecord, TicketStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

pub use ha_operators::fsm::{
    apply_ticket_journal_entry, fold_ticket_journal, TicketProjection,
};
use pipeline_runtime::operators::parse_gate;

/// Canonical Ticket ledger path under a data root (owner: tickets module).
pub(crate) fn tickets_ledger_path(root: &std::path::Path) -> PathBuf {
    root.join("tickets.jsonl")
}

/// Owner-only ledger read for maintenance tools (compaction/export).
pub(crate) fn read_tickets_ledger_lines(root: &std::path::Path) -> Result<Vec<String>, String> {
    let path = tickets_ledger_path(root);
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
pub(crate) fn replace_tickets_ledger_atomic(root: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let path = tickets_ledger_path(root);
    ha_types::atomic_fs::atomic_write_bytes(&path, bytes)
        .map_err(|e| format!("atomic write {}: {e}", path.display()))
}

/// Inputs for the admitted structured Ticket creation entrypoint.
pub struct StructuredTicketCreateInput<'a> {
    pub target_proj: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub requested_assignee: Option<&'a str>,
    pub from_agent_key: &'a str,
    pub from_task_id: Option<&'a str>,
    pub bug_ids: &'a [String],
    pub remote_origin: Option<ha_types::RemoteTicketOrigin>,
    pub suppress_explicit_wakeup: bool,
    pub pre_admitted: Option<(&'static ha_operators::fsm::SwarmDispatchAdmissionRow, Vec<String>)>,
}

impl KernelRuntime {
    pub(crate) fn mint_cross_machine_origin_ticket(
        &self,
        (ticket_id, origin_task_id, target_node_id): (&str, &str, &str),
        kind: &str,
        admission: &ha_operators::fsm::SwarmDispatchAdmissionRow,
        (title, description): (&str, &str),
    ) -> Result<TicketRecord, KernelError> {
        let ticket_id = ticket_id.trim();
        let origin_task_id = origin_task_id.trim();
        let target_node_id = target_node_id.trim();
        if origin_task_id.is_empty() {
            return Err(KernelError::Invalid(
                "cross-machine Ticket requires originTaskId".into(),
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
        let bug_ids = self
            .validate_dispatch_bug_ids(project_id, admission, &task.snapshot.bug_ids)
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
        let ticket_id = rec.ticket_id.clone();
        let project_ref = ProjectScopeId::parse(project_id).map_err(KernelError::Invalid)?;
        let ticket_ref = TicketCommitmentRef::new(&ticket_id, project_ref.clone())
            .map_err(KernelError::Invalid)?;
        let bug_refs: Vec<BugArchiveRef> = bug_ids
            .iter()
            .map(|bid| BugArchiveRef::new(bid, project_ref.clone()))
            .collect::<Result<_, _>>()
            .map_err(KernelError::Invalid)?;
        self.link_bugs_to_ticket_and_advance(&bug_refs, &ticket_ref, from_agent_key)?;
        self.post_ticket_assign_board_raw(&rec);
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

    pub(crate) fn append_ticket_journal_event(
        &self,
        ticket: &TicketCommitmentRef,
        event_type: &str,
        mut data: BTreeMap<String, Value>,
    ) -> Result<ha_types::JournalEntry, KernelError> {
        data.insert("ticketId".into(), json!(ticket));
        self.store
            .append(&self.tickets_journal_path(), event_type, data)
    }

    fn post_ticket_assign_board_raw(&self, rec: &TicketRecord) {
        let is_cross = rec
            .from_project_id
            .as_deref()
            .is_some_and(|fp| !fp.is_empty() && fp != rec.project_id);
        let holder_mention = rec.assignee_agent_key.trim().trim_start_matches('@');
        let text = format!(
            "@{holder_mention} 委派 Ticket {}：{}\n发起方：@{}\n目标：{}",
            rec.ticket_id, rec.title, rec.from_agent_key, rec.title
        );
        let explicit_mentions = if holder_mention.is_empty() {
            Vec::new()
        } else {
            vec![holder_mention.to_string()]
        };
        if let Err(err) = self.append_scoped_board_entry_raw(crate::swarm_board::ScopedBoardPostInput {
            project_id: &rec.project_id,
            root_task_id: rec.from_task_id.as_deref().or(rec.linked_task_id.as_deref()),
            ticket_id: Some(&rec.ticket_id),
            from_task_id: rec.from_task_id.as_deref(),
            from_name: &rec.from_agent_key,
            from_role: "issuer",
            kind: "assign",
            text: &text,
            explicit_mentions: &explicit_mentions,
            issuer: Some(&rec.from_agent_key),
            goal: Some(&rec.title),
            outcome: None,
            is_cross_project_ticket: is_cross,
            wake_targets: false,
        }) {
            eprintln!("[tickets] auto-post assign board entry failed for {}: {err}", rec.ticket_id);
        }
    }

    fn post_ticket_done_board_raw(
        &self,
        rec: &TicketRecord,
        actor: &str,
        outcome: &str,
        summary: &str,
    ) {
        let is_cross = rec
            .from_project_id
            .as_deref()
            .is_some_and(|fp| !fp.is_empty() && fp != rec.project_id);
        let issuer_mention = rec.from_agent_key.trim().trim_start_matches('@');
        let clipped_summary = pipeline_runtime::operators::parse_gate::truncate_chars(
            summary.trim(),
            400,
            "...",
        )
        .0;
        let text = format!(
            "@{issuer_mention} Ticket {} 交付结果（{outcome}）：{}\n摘要：{clipped_summary}",
            rec.ticket_id, rec.title
        );
        let mut explicit_mentions = Vec::new();
        if !issuer_mention.is_empty() {
            explicit_mentions.push(issuer_mention.to_string());
        }
        if let Some(ftid) = rec.from_task_id.as_deref().filter(|s| !s.trim().is_empty()) {
            explicit_mentions.push(ftid.to_string());
        }
        if let Err(err) = self.append_scoped_board_entry_raw(crate::swarm_board::ScopedBoardPostInput {
            project_id: &rec.project_id,
            root_task_id: rec.from_task_id.as_deref().or(rec.linked_task_id.as_deref()),
            ticket_id: Some(&rec.ticket_id),
            from_task_id: rec.linked_task_id.as_deref(),
            from_name: actor,
            from_role: "holder",
            kind: "done",
            text: &text,
            explicit_mentions: &explicit_mentions,
            issuer: Some(&rec.from_agent_key),
            goal: Some(&rec.title),
            outcome: Some(outcome),
            is_cross_project_ticket: is_cross,
            wake_targets: false,
        }) {
            eprintln!("[tickets] auto-post done board entry failed for {}: {err}", rec.ticket_id);
        }
    }

    pub(crate) fn allocate_and_append_ticket_created(
        &self,
        dispatch: &AdmittedTicketDispatch,
        effective_parent_ticket: Option<&str>,
        caller_proj: Option<&ProjectScopeId>,
        from_task: Option<&TaskExecutionRef>,
        remote_origin: Option<&ha_types::RemoteTicketOrigin>,
    ) -> Result<(TicketRecord, TicketCommitmentRef), KernelError> {
        let alloc_lock = self.tickets_journal_path().with_extension("alloc.lock");
        self.store
            .with_path_lock(&alloc_lock, || -> Result<(TicketRecord, TicketCommitmentRef), KernelError> {
                let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let ticket_id = match effective_parent_ticket {
                    Some(pt) if !pt.trim().is_empty() => self.next_sub_ticket_id(pt),
                    _ => self.next_root_ticket_id(dispatch.from_agent_key()),
                };
                let ticket_ref = TicketCommitmentRef::new(&ticket_id, dispatch.project().clone())
                    .map_err(KernelError::Invalid)?;
                let rec = TicketRecord {
                    ticket_id: ticket_ref.as_str().to_string(),
                    parent_ticket_id: effective_parent_ticket.map(ToString::to_string),
                    project_id: dispatch.project().as_str().to_string(),
                    kind: dispatch.kind().to_string(),
                    title: dispatch.title().to_string(),
                    description: dispatch.description().to_string(),
                    status: TicketStatus::Open,
                    assignee_agent_key: dispatch.assignee_agent_key().to_string(),
                    from_agent_key: dispatch.from_agent_key().to_string(),
                    from_project_id: caller_proj.map(ToString::to_string),
                    from_task_id: from_task.map(ToString::to_string),
                    linked_task_id: None,
                    remote_origin: remote_origin.cloned(),
                    bug_ids: dispatch.bugs().iter().map(ToString::to_string).collect(),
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
                self.store.append_serialized(
                    &self.tickets_journal_path(),
                    "ticket.created",
                    &rec,
                )?;
                Ok((rec, ticket_ref))
            })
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
                if let Some(from_tid) = parse_gate::first_non_empty(&[t.from_task_id.as_deref()]) {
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
            .read_or_fold(
                &path,
                HashMap::new,
                |by_id, e| {
                    apply_ticket_journal_entry(by_id, &e);
                },
                |by_id| {
                    let mut all: Vec<TicketRecord> = by_id.values().cloned().collect();
                    all.sort_by(|a, b| {
                        b.updated_at
                            .cmp(&a.updated_at)
                            .then_with(|| a.ticket_id.cmp(&b.ticket_id))
                    });
                    TicketLedgerIndex::from_sorted_tickets(all)
                },
            )
            .unwrap_or_default()
    }

    pub(crate) fn list_structured_tickets_by_scope(
        &self,
        project: Option<&ProjectScopeId>,
    ) -> Vec<TicketRecord> {
        self.load_ticket_ledger_index()
            .filter_project(project.map(ProjectScopeId::as_str))
    }

    pub fn list_structured_tickets(&self, project_id: Option<&str>) -> Vec<TicketRecord> {
        self.load_ticket_ledger_index().filter_project(project_id)
    }

    pub(crate) fn get_structured_ticket_by_ref(
        &self,
        ticket: &TicketCommitmentRef,
    ) -> Option<TicketRecord> {
        self.load_ticket_ledger_index()
            .get(ticket.ticket_id())
            .filter(|rec| rec.project_id == ticket.project().as_str())
            .cloned()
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
    fn next_root_ticket_id(&self, from_agent_key: &str) -> String {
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
        let idx = self.load_ticket_ledger_index();
        let mut max_seq: usize = 0;
        for t in &idx.all {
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
    fn next_sub_ticket_id(&self, parent_ticket_id: &str) -> String {
        let prefix = format!("{parent_ticket_id}.");
        let idx = self.load_ticket_ledger_index();
        let mut max_seq: usize = 0;
        for t in &idx.all {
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

    /// Links typed `BugArchiveRef`s to a newly minted/reused `TicketCommitmentRef` and
    /// advances eligible Open/Reopened records to `InProgress`.
    pub(crate) fn link_bugs_to_ticket_and_advance(
        &self,
        bugs: &[BugArchiveRef],
        ticket: &TicketCommitmentRef,
        actor: &str,
    ) -> Result<(), KernelError> {
        for bug_ref in bugs {
            if let Some(existing_bug) = self.get_bug_by_ref(bug_ref) {
                let next_status = if ha_operators::fsm::is_bug_op_enabled(
                    existing_bug.status,
                    ha_operators::fsm::BugOp::StartProgress,
                ) {
                    Some(ha_types::BugStatus::InProgress)
                } else {
                    None
                };
                self.update_bug_by_ref(
                    bug_ref,
                    crate::bugs::BugChipPatch {
                        status: next_status,
                        linked_ticket_id: Some(ticket.as_str()),
                        updated_by: actor,
                        ..Default::default()
                    },
                )?;
            }
        }
        Ok(())
    }



    /// Kept `pub` solely for blackbox zombie-ticket reconciliation tests in `ontology_gates.rs`
    /// (zero callers in `ha-server/src/` or `ha-plugins/src/`).
    pub fn mint_dispatch_ticket_with_kind_and_bugs(
        &self,
        (project_id, parent_ticket_id, explicit_kind): (&str, Option<&str>, Option<&str>),
        (title, description): (&str, &str),
        (from_agent_key, from_task_id): (&str, Option<&str>),
        (assignee_agent_key, linked_task_id): (&str, Option<&str>),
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
            let kind_str = match parse_gate::first_non_empty(&[explicit_kind.as_deref()]) {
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
        let project_ref = ProjectScopeId::parse(project_id).map_err(KernelError::Invalid)?;
        let ticket_ref = TicketCommitmentRef::new(&ticket_id, project_ref.clone())
            .map_err(KernelError::Invalid)?;
        let bug_refs: Vec<BugArchiveRef> = normalized_bug_ids
            .iter()
            .map(|bid| BugArchiveRef::new(bid, project_ref.clone()))
            .collect::<Result<_, _>>()
            .map_err(KernelError::Invalid)?;
        self.link_bugs_to_ticket_and_advance(&bug_refs, &ticket_ref, from_agent_key)?;
        self.post_ticket_assign_board_raw(&rec);
        self.broadcast_update("ticket.created", json!({ "ticket": rec }));
        Ok(rec)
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
        let acceptance_warning = match self.evaluate_ticket_delivery_acceptance(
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
            true,
            None,
        );
        let mut val = json!(rec);
        if let Some(obj) = val.as_object_mut() {
            obj.insert("availableOperations".into(), json!(ops));
            if let Some(warning) = acceptance_warning {
                obj.insert("advisoryWarning".into(), Value::String(warning));
            }
        }
        val
    }

    pub fn project_single_ticket(&self, rec: &TicketRecord) -> Value {
        let live_task_ids: std::collections::HashSet<String> = {
            let st = self.read_scheduler();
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
        ha_operators::shared_chips::shared_main_session_classifier(snap)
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
        let st = self.read_scheduler();
        match st.tasks.get(tid) {
            Some(snap) => Self::is_dedicated_ticket_execution_task(snap, ticket_id),
            // Allow preserving/reconciling a missing/purged task ID when explicitly passed
            None => true,
        }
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
        use ha_operators::subjects::s3_in_flight_ticket_ids::{
            evaluate_in_flight_ticket_ids, InFlightTaskFact, InFlightTicketFact,
            InFlightTicketsRequest,
        };
        let req = {
            let st = self.read_scheduler();
            let mut frozen_task_ids = if st.startup_inference_gate.paused {
                st.startup_inference_gate.pending_task_ids.clone()
            } else {
                Vec::new()
            };
            frozen_task_ids.extend(Self::collect_paused_task_ids_in_state(&st));
            let tasks = st
                .tasks
                .values()
                .map(|t| InFlightTaskFact {
                    task_id: t.task_id.clone(),
                    project_id: t.project_id.clone(),
                    effective_status: Self::effective_task_status_in_state(&st, t),
                    archived: t.archived,
                    closed: t.stage == Some(TaskStage::Closed),
                    is_shared_main: Self::is_shared_main_session_task(t),
                })
                .collect();
            let ticket_facts = tickets
                .iter()
                .map(|t| InFlightTicketFact {
                    ticket_id: t.ticket_id.clone(),
                    project_id: t.project_id.clone(),
                    linked_task_id: t.linked_task_id.clone(),
                    parent_ticket_id: t.parent_ticket_id.clone(),
                    is_terminal: t.status.is_terminal(),
                })
                .collect();
            InFlightTicketsRequest {
                tasks,
                frozen_task_ids,
                tickets: ticket_facts,
            }
        };
        evaluate_in_flight_ticket_ids(req)
            .expect("S3InFlightTicketIdsPlan")
            .ticket_ids
            .into_iter()
            .collect()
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
        let idx = self.load_ticket_ledger_index();
        idx.by_project.get(project_id).and_then(|indices| {
            indices.iter().find_map(|&i| {
                let t = idx.all.get(i)?;
                (!t.status.is_terminal()
                    && t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(needle)))
                .then(|| t.clone())
            })
        })
    }

    /// Creates a structured Ticket; when `suppress_explicit_wakeup` is `true` (used by batch
    /// bug dispatch), skips per-ticket Explicit wakeup so the caller sends ONE consolidated
    /// batch wakeup message to `<project>:explicit` instead of N separate stacked wakeups.
    pub(crate) fn create_structured_ticket_with_wakeup_opt(
        self: &Arc<Self>,
        (target_proj, kind, title, description): (&str, &str, &str, &str),
        (requested_assignee, from_agent_key, from_task_id): (Option<&str>, &str, Option<&str>),
        bug_ids: &[String],
        remote_origin: Option<ha_types::RemoteTicketOrigin>,
        suppress_explicit_wakeup: bool,
    ) -> Result<TicketRecord, KernelError> {
        self.create_structured_ticket_with_wakeup_status_admitted(StructuredTicketCreateInput { target_proj: target_proj, kind: kind, title: title, description: description, requested_assignee: requested_assignee, from_agent_key: from_agent_key, from_task_id: from_task_id, bug_ids: bug_ids, remote_origin: remote_origin, suppress_explicit_wakeup: suppress_explicit_wakeup, pre_admitted: None })
        .map(|(rec, _)| rec)
    }

    /// Single authoritative Ticket creation / reuse entrypoint. Callers that already ran
    /// `admit_ticket_dispatch_and_bugs` (e.g., `op_ticket_create` / `task.create`) pass
    /// `pre_admitted = Some(...)` so kind and `bugIds` are validated once, never twice.
    /// Kept `pub` as a thin wrapper over `create_ticket_via_chip` for blackbox integration tests
    /// (zero callers in `ha-server/src/` or `ha-plugins/src/`).
    pub fn create_structured_ticket_with_wakeup_status_admitted(
        self: &Arc<Self>,
        input: StructuredTicketCreateInput<'_>,
    ) -> Result<(TicketRecord, bool), KernelError> {
        let StructuredTicketCreateInput {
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
            pre_admitted,
        } = input;
        let res = crate::tickets::create_ticket_via_chip(
            self,
            (target_proj, kind, title, description),
            (requested_assignee, from_agent_key, from_task_id),
            bug_ids,
            (remote_origin, suppress_explicit_wakeup),
            pre_admitted,
        )?;
        let created = res.is_created();
        Ok((res.into_record(), created))
    }

    pub(crate) fn wake_structured_ticket_receiver(
        self: &Arc<Self>,
        rec: &TicketRecord,
        ticket: &TicketCommitmentRef,
    ) -> Result<(), KernelError> {
        let project = ticket.project();
        let bug_refs: Vec<BugArchiveRef> = rec
            .bug_ids
            .iter()
            .filter_map(|bid| BugArchiveRef::new(bid, project.clone()).ok())
            .collect();
        let bug_context_block = self.format_bugs_context_for_refs(&bug_refs);
        let title = &rec.title;
        let kind = &rec.kind;
        let description = &rec.description;
        let from_agent_key = &rec.from_agent_key;
        let target_explicit = default_explicit_agent_for_project(project.as_str());
        let triage_directive = format!(
            "[跨项目 Ticket 挂单 {ticket} · 来自 {from_agent_key}]\n类型：{kind}\n标题：{title}\n详情：{description}{bug_context_block}\n\n请作为项目「{project}」的交互 Agent 评估此 Ticket：\n1. 拆解或派发给本项目内部隐式 Agent 执行时，内核会自动将本 Ticket 推进至处理中（无需手动调用 ticket.update(status=\"in_progress\")）；\n2. 完成后调用 ticket.resolve(ticketId=\"{ticket}\", resolution=\"...\") 或 ticket.reject(ticketId=\"{ticket}\", reason=\"...\") 回传结案结果给发起方。"
        );
        // Route inbound cross-project Ticket triage directly into the target project's unique
        // external-ingress interactive session so its single interactive Agent retains full
        // routing authority across user turns and collaboration traffic.
        // NEVER bind a shared Explicit/CEO control-plane task into `rec.linked_task_id`;
        // `linked_task_id` is reserved exclusively for a dedicated 1:1 execution task.
        let target_sid = self.resolve_external_ingress_session_id(&target_explicit);
        self.create_task(
            TaskCreateInput {
                title: format!("Ticket [{ticket}] {title}"),
                directive: triage_directive,
                project_id: Some(project.to_string()),
                // Do NOT bind cross-project `parent_task_id` to originator's task;
                // cross-project tickets wake the originator strictly on ticket.resolve / ticket.reject.
                parent_task_id: None,
                ticket_id: Some(ticket.to_string()),
                creator_id: Some(from_agent_key.to_string()),
                initial_owner: Some(target_explicit.clone()),
                agent_key: Some(target_explicit),
                session_id: Some(target_sid),
                workspace_cwd: self.find_project_cwd(project.as_str()),
                task_kind: ha_operators::fsm::lookup_ticket_kind_spec(kind).map(|s| s.default_task_kind),
                delivery_event_id: Some(format!("event:ticket_received:{ticket}")),
                bug_ids: rec.bug_ids.clone(),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        Ok(())
    }

    fn ticket_has_active_linked_task(&self, rec: &TicketRecord) -> bool {
        rec.linked_task_id
            .as_deref()
            .and_then(|tid| self.get_task(tid))
            .is_some_and(|task| {
                !task.snapshot.archived
                    && task.snapshot.stage != Some(ha_types::TaskStage::Closed)
                    && !task.snapshot.status.is_terminal()
            })
    }

    pub(crate) fn update_structured_ticket_by_ref(
        &self,
        ticket: &TicketCommitmentRef,
        actor: &str,
        status: Option<TicketStatus>,
        linked_task: Option<&TaskExecutionRef>,
        note: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        let existing = self.get_structured_ticket_by_ref(ticket).ok_or_else(|| {
            KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("unknown ticket: {ticket}"),
            ))
        })?;
        self.update_structured_ticket_inner(
            existing,
            ticket.ticket_id(),
            actor,
            status,
            linked_task.map(TaskExecutionRef::as_str),
            note,
        )
    }

    /// Kept `pub` for `ha-server` `op_ticket_triage` / `op_ticket_update`; rejects terminal
    /// `Resolved`/`Rejected` states and runs `ha_operators::fsm::evaluate_ticket_transition`.
    pub fn update_structured_ticket(
        &self,
        ticket_id: &str,
        actor: &str,
        status: Option<TicketStatus>,
        linked_task_id: Option<&str>,
        note: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        let existing = self.get_structured_ticket(ticket_id).ok_or_else(|| {
            KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("unknown ticket: {ticket_id}"),
            ))
        })?;
        self.update_structured_ticket_inner(existing, ticket_id, actor, status, linked_task_id, note)
    }

    fn update_structured_ticket_inner(
        &self,
        existing: TicketRecord,
        ticket_id: &str,
        actor: &str,
        status: Option<TicketStatus>,
        linked_task_id: Option<&str>,
        note: Option<&str>,
    ) -> Result<TicketRecord, KernelError> {
        let terminal_outcome = status.filter(|st| matches!(st, TicketStatus::Resolved | TicketStatus::Rejected));
        if let Some(st) = status {
            if terminal_outcome.is_some() {
                eprintln!(
                    "[tickets][advisory] ticket.update settling {ticket_id} to {st:?} by {actor} (non-blocking mode)"
                );
            }
            if let Err(err) =
                ha_operators::fsm::evaluate_ticket_transition(&existing, st, terminal_outcome.is_some())
            {
                eprintln!(
                    "[tickets][advisory] ticket transition note for {ticket_id} ({:?} -> {st:?}): {err}",
                    existing.status
                );
            }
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
        let event_kind = match terminal_outcome {
            Some(TicketStatus::Resolved) => {
                if let Some(n) = note {
                    data.insert("resolution".into(), Value::String(n.to_string()));
                    data.insert("summary".into(), Value::String(n.to_string()));
                }
                "ticket.resolved"
            }
            Some(TicketStatus::Rejected) => {
                if let Some(n) = note {
                    data.insert("reason".into(), Value::String(n.to_string()));
                    data.insert("summary".into(), Value::String(n.to_string()));
                }
                "ticket.rejected"
            }
            _ => "ticket.updated",
        };
        self.store
            .append(&self.tickets_journal_path(), event_kind, data)?;
        let updated = self.get_structured_ticket(ticket_id).unwrap_or(existing);
        if let Some(st) = terminal_outcome {
            let outcome = if st == TicketStatus::Rejected {
                "rejected"
            } else {
                "resolved"
            };
            let summary = note
                .or(updated.summary.as_deref())
                .or(updated.resolution.as_deref())
                .unwrap_or("已更新状态");
            self.post_ticket_done_board_raw(&updated, actor, outcome, summary);
        }
        self.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        Ok(updated)
    }

    /// Appends a runtime-minted, unforgeable `ReviewReceipt` directly onto `ticket_id` and its
    /// ancestor Ticket chain (up to root) in `tickets.jsonl`, so every Ticket carries verifiable
    /// independent Reviewer traces (`reviewTicketId`, model, verdict, answer summary, standalone `.md` report).
    pub(crate) fn attach_ticket_review_receipt(
        &self,
        ticket_id: &str,
        receipt: &ha_types::ReviewReceipt,
    ) -> Result<(), KernelError> {
        let start = ticket_id.trim();
        if start.is_empty() {
            return Ok(());
        }
        let idx = self.load_ticket_ledger_index();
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
            let Some(rec) = idx.get(cid.as_str()) else {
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
            let fresh = self.load_ticket_ledger_index();
            for uid in updated_ids {
                if let Some(t) = fresh.get(&uid) {
                    self.broadcast_update("ticket.updated", json!({ "ticket": t }));
                }
            }
        }
        Ok(())
    }

    /// Single-exit sub-ticket closure used by subagent `task.close`: writes to `tickets.jsonl`,
    /// cascades linked Bug status, and broadcasts SSE `ticket.updated`, without spawning duplicate
    /// top-level originator callback tasks.
    pub(crate) fn close_sub_ticket(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        rejected: bool,
        resolution: &str,
    ) -> Result<TicketRecord, KernelError> {
        crate::tickets::settle_ticket_via_chip(
            self,
            ticket_id,
            actor,
            (rejected, resolution),
            None,
            (false, None),
        )
    }

    pub(crate) fn resolve_or_reject_ticket(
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

    pub(crate) fn resolve_or_reject_ticket_with_outcome(
        self: &Arc<Self>,
        ticket_id: &str,
        actor: &str,
        rejected: bool,
        resolution: &str,
        explicit_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> Result<TicketRecord, KernelError> {
        crate::tickets::settle_ticket_via_chip(
            self,
            ticket_id,
            actor,
            (rejected, resolution),
            explicit_outcome,
            (actor != "system:reconcile", None),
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
        crate::tickets::settle_ticket_via_chip(
            self,
            ticket_id,
            actor,
            (false, resolution),
            outcome,
            (false, Some(idempotency_key)),
        )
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
        // Single-pass lightweight task inspection under one read lock (zero S11 full task projection).
        // Track `(status, bound_ticket_id, is_shared_main_session)` per task so we NEVER auto-close
        // or auto-reject tickets when a shared Explicit/CEO conversational Main Session ends a turn.
        let (
            task_meta_by_id,
            live_task_ids,
            live_ticket_ids_from_tasks,
            open_task_bug_ids,
        ) = {
            let st = self.read_scheduler();
            let mut gate_pending_ids = Self::collect_paused_task_ids_in_state(&st);
            if st.startup_inference_gate.paused {
                gate_pending_ids.extend(st.startup_inference_gate.pending_task_ids.iter().cloned());
            }
            let mut meta_map: HashMap<String, (TaskStatus, Option<String>, bool)> =
                HashMap::with_capacity(st.tasks.len());
            let mut live_ids: std::collections::HashSet<String> = gate_pending_ids.clone();
            let mut live_tkt_from_tasks: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut open_bug_ids: std::collections::HashSet<String> =
                std::collections::HashSet::new();

            for snap in st.tasks.values() {
                if snap.archived {
                    continue;
                }
                let eff_status = Self::effective_task_status_in_state(&st, snap);
                let is_shared_main_session = if snap.current_owner.as_deref() == Some("user")
                    && eff_status != TaskStatus::Waiting
                {
                    let mut norm = snap.as_ref().clone();
                    norm.status = eff_status;
                    ha_operators::subjects::s11_runtime_projection_plan::normalize_non_waiting_task_owner(&mut norm);
                    Self::is_shared_main_session_task(&norm)
                } else {
                    Self::is_shared_main_session_task(snap)
                };
                let is_live = eff_status.is_live();
                if is_live {
                    live_ids.insert(snap.task_id.clone());
                }
                if (is_live || gate_pending_ids.contains(&snap.task_id)) && !is_shared_main_session
                {
                    if let Some(tid) = snap.ticket_id.as_ref() {
                        live_tkt_from_tasks.insert(tid.clone());
                    }
                }
                if snap.stage != Some(TaskStage::Closed) && snap.task_category.is_standard() {
                    for bid in &snap.bug_ids {
                        open_bug_ids.insert(bid.to_ascii_lowercase());
                    }
                }
                meta_map.insert(
                    snap.task_id.clone(),
                    (eff_status, snap.ticket_id.clone(), is_shared_main_session),
                );
            }
            (meta_map, live_ids, live_tkt_from_tasks, open_bug_ids)
        };

        // Pass 1: Reconcile Tickets strictly via `TICKET_RECONCILE_TABLE` (O(N) indexed, zero deep-clone)
        let initial_idx = self.load_ticket_ledger_index();
        let mut children_by_parent: HashMap<&str, Vec<&TicketRecord>> = HashMap::new();
        for t in &initial_idx.all {
            if let Some(pid) = t.parent_ticket_id.as_deref().filter(|s| !s.is_empty()) {
                children_by_parent.entry(pid).or_default().push(t);
            }
        }
        let mut closed_bug_ids_lower: Option<std::collections::HashSet<String>> = None;
        let mut reconciled_tickets: Vec<String> = Vec::new();

        for t in &initial_idx.all {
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

            let linked_task_fact = ha_operators::fsm::classify_ticket_linked_task_fact(
                &t.ticket_id,
                valid_linked,
                valid_linked.is_some_and(|ltid| live_task_ids.contains(ltid)),
                valid_linked
                    .and_then(|ltid| task_meta_by_id.get(ltid))
                    .map(|(st, btid, shared)| (st, btid.as_deref(), *shared)),
            );

            let (has_children, has_live_child, all_children_terminal_or_dead, any_child_resolved) =
                if linked_task_fact == ha_operators::fsm::TicketLinkedTaskFact::None {
                    if let Some(children) = children_by_parent.get(t.ticket_id.as_str()) {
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
                    }
                } else {
                    (false, false, false, false)
                };

            let parent_is_terminal = t
                .parent_ticket_id
                .as_deref()
                .and_then(|pid| initial_idx.get(pid))
                .map(|p| ha_operators::fsm::is_ticket_terminal(p.status))
                .unwrap_or(false);
            let all_bugs_closed_like = if t.bug_ids.is_empty() {
                false
            } else {
                let closed_set =
                    closed_bug_ids_lower.get_or_insert_with(|| self.closed_like_bug_ids_lower());
                t.bug_ids
                    .iter()
                    .all(|bid| closed_set.contains(&bid.trim().to_ascii_lowercase()))
            };

            let passes_delivery_acceptance = self
                .evaluate_ticket_delivery_acceptance(
                    t,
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
                        if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                            target_agent_key: target_explicit.clone(),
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
                        }) {
                            eprintln!(
                                "[ha-runtime][tickets] failed to enqueue reconcile triage inbox for {} -> {target_explicit}: {err}",
                                t.ticket_id
                            );
                        }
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
                    if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                        target_agent_key: target_explicit.clone(),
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
                    }) {
                        eprintln!(
                            "[ha-runtime][tickets] failed to enqueue orphan ticket triage inbox for {} -> {target_explicit}: {err}",
                            t.ticket_id
                        );
                    }
                }
            }
        }

        // Pass 2: Reconcile InProgress Bugs using the EXACT SAME admission predicates as `list_bugs`
        let in_progress_bugs = self.list_in_progress_bugs();
        let mut reconciled_bugs: Vec<String> = Vec::new();
        if !in_progress_bugs.is_empty() {
            let fresh_idx = if reconciled_tickets.is_empty() {
                initial_idx
            } else {
                self.load_ticket_ledger_index()
            };
            let in_flight_ticket_ids = self.compute_in_flight_ticket_ids(&fresh_idx.all);
            let mut in_flight_bug_ids_lower: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            for tid in &in_flight_ticket_ids {
                if let Some(t) = fresh_idx.get(tid) {
                    for bid in &t.bug_ids {
                        in_flight_bug_ids_lower.insert(bid.to_ascii_lowercase());
                    }
                }
            }

            for b in in_progress_bugs {
                let Ok(bug_proj) = ProjectScopeId::parse(&b.project_id) else {
                    continue;
                };
                let Ok(bug_ref) = BugArchiveRef::new(&b.bug_id, bug_proj) else {
                    continue;
                };
                let bug_id_lower = bug_ref.bug_id().to_ascii_lowercase();
                let has_live_ticket = in_flight_bug_ids_lower.contains(&bug_id_lower)
                    || b.linked_ticket_ids
                        .iter()
                        .any(|id| in_flight_ticket_ids.contains(id) && fresh_idx.get(id).is_some());
                let has_live_task_ref = b
                    .linked_ticket_ids
                    .iter()
                    .any(|id| live_ticket_ids_from_tasks.contains(id));
                let has_live_work = has_live_ticket
                    || has_live_task_ref
                    || open_task_bug_ids.contains(&bug_id_lower);
                // Patrol supplies ONLY facts (`has_live_work`) and executes the unified Bug table verdict
                // (`BUG_IDLE_ROLLBACK_TABLE`). Never auto-promotes to Resolved and never rolls back Closed/Resolved.
                match self.rollback_idle_bug_if_admitted(
                    &bug_ref,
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
                            "[reconcile] bug {bug_ref} idle rollback failed: {err}",
                        );
                    }
                }
            }
        }

        // Pass 3: Reconcile settled `#tkt-*` / stale empty sub-sessions without forcibly closing
        // `IdleYielded` tasks or cascade-stopping live descendants.
        let live_session_slots = {
            let st = self.read_scheduler();
            let mut live_slots: std::collections::HashSet<String> = std::collections::HashSet::new();
            for snap in st.tasks.values() {
                if snap.archived {
                    continue;
                }
                let eff_status = Self::effective_task_status_in_state(&st, snap);
                if snap.stage != Some(TaskStage::Closed) && eff_status.is_live() {
                    if let Some(ak) = snap.agent_key.as_deref() {
                        live_slots.insert(ha_types::effective_session_slot_key(
                            ak,
                            snap.session_id.as_deref(),
                        ));
                    }
                }
            }
            live_slots
        };
        let latest_tickets = self.load_ticket_ledger_index();
        let archived_stale_sessions =
            self.reconcile_stale_sub_sessions(&latest_tickets.all, &live_session_slots);

        json!({
            "ok": true,
            "reconciledTickets": reconciled_tickets.len(),
            "reconciledBugs": reconciled_bugs.len(),
            "convergedZombieTasks": 0,
            "archivedStaleSessions": archived_stale_sessions,
            "ticketIds": reconciled_tickets,
            "bugIds": reconciled_bugs,
        })
    }
}



mod s3_commitment_impl {
//! S3 Commitment runtime Subject (`S3_COMMITMENT`, layer `L1Ledger`).
//!
//! Owns cross-principal `Ticket` creation, delegation reuse, and settlement against
//! `tickets.jsonl`. All pure admission, reuse, delivery acceptance, and FSM transition
//! rules execute through `ha_operators::subjects::s3_commitment::{S3_TICKET_DISPATCH,
//! S3_TICKET_SETTLEMENT}`.

use std::sync::Arc;
use crate::CreateTrustLevel;
use crate::KernelRuntime;
use ha_operators::fsm::ticket_fsm_op::{
    classify_ticket_delegation_identity, ExistingTicketCommitmentState, TicketDelegationIdentity,
    TicketReuseDelegationAction,
};
use ha_operators::fsm::{
    build_collab_delivery_event_id, format_agent_error, lookup_task_dispatch_policy,
    resolve_role_profile_id, AgentErrorCode, DispatchBugFact, SwarmDispatchAdmissionRow,
    TicketParentInheritAction, TicketParentInheritFacts,
};
use ha_operators::review_op::AcceptanceConsumer;
use ha_operators::subjects::s3_commitment::{
    s3_ticket_dispatch, s3_ticket_settlement, TicketDelegationContext, TicketDispatchRequest,
    TicketKindArchiveFacts, TicketSettlementContext, TicketSettlementRequest, DEFAULT_S3_TICKET_CREATE_POLICY_TABLE,
};
use pipeline_runtime::ontology::CompositeChip;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    canonical_project_id, default_explicit_agent_for_project, project_id_from_agent_key,
    BugArchiveRef, ConsoleAgentRole, DeliveryOutcome, KernelError, ProjectScopeId,
    RemoteTicketOrigin, TaskCategory, TaskExecutionRef, TaskStage, TaskStatus,
    TicketCommitmentRef, TicketCreationResult, TicketRecord, TicketStatus,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

fn collect_bug_facts(
    rt: &KernelRuntime,
    raw_bug_ids: &[String],
) -> (Vec<DispatchBugFact>, Vec<String>) {
    let mut cleaned: Vec<String> = Vec::new();
    let mut resolved_facts: Vec<DispatchBugFact> = Vec::new();
    let mut missing_ids: Vec<String> = Vec::new();
    for raw in raw_bug_ids {
        let s = raw.trim();
        if !s.is_empty() && !cleaned.iter().any(|x| x.eq_ignore_ascii_case(s)) {
            cleaned.push(s.to_string());
            match rt.get_bug(s) {
                Some(b) => resolved_facts.push(DispatchBugFact {
                    bug_id: b.bug_id,
                    project_id: b.project_id,
                    kind: b.kind,
                    is_closed_like: b.status.is_closed_like(),
                }),
                None => missing_ids.push(s.to_string()),
            }
        }
    }
    (resolved_facts, missing_ids)
}

/// Authoritative S3 runtime Ticket creation / delegation-reuse entrypoint backed by
/// `S3_TICKET_DISPATCH`. Returns `TicketCreationResult::Created` ONLY when a brand-new
/// Ticket was persisted to `tickets.jsonl`.
pub fn create_ticket_via_chip(
    rt: &Arc<KernelRuntime>,
    (target_proj, kind, title, description): (&str, &str, &str, &str),
    (requested_assignee, from_agent_key, from_task_id): (Option<&str>, &str, Option<&str>),
    bug_ids: &[String],
    (remote_origin, suppress_explicit_wakeup): (Option<RemoteTicketOrigin>, bool),
    pre_admitted: Option<(&'static SwarmDispatchAdmissionRow, Vec<String>)>,
) -> Result<TicketCreationResult, KernelError> {
    if let Some(origin) = remote_origin.as_ref() {
        if let Some(existing) = rt.list_structured_tickets(None).into_iter().find(|t| {
            t.remote_origin.as_ref().is_some_and(|o| {
                o.node_id == origin.node_id && o.origin_ticket_id == origin.origin_ticket_id
            })
        }) {
            if existing.project_id != target_proj
                || existing.kind != kind
                || existing.title != title
                || existing.description != description
                || existing.bug_ids != bug_ids
            {
                return Err(KernelError::Invalid(
                    "remote Ticket replay changed original delegation".into(),
                ));
            }
            if !existing.status.is_terminal() {
                let existing_proj =
                    ProjectScopeId::parse(&existing.project_id).map_err(KernelError::Invalid)?;
                let ticket_ref = TicketCommitmentRef::new(&existing.ticket_id, existing_proj.clone())
                    .map_err(KernelError::Invalid)?;
                let bug_refs: Vec<BugArchiveRef> = existing
                    .bug_ids
                    .iter()
                    .map(|bid| BugArchiveRef::new(bid, existing_proj.clone()))
                    .collect::<Result<_, _>>()
                    .map_err(KernelError::Invalid)?;
                rt.link_bugs_to_ticket_and_advance(&bug_refs, &ticket_ref, from_agent_key)?;
                if !suppress_explicit_wakeup
                    && existing.from_agent_key != existing.assignee_agent_key
                    && !rt.ticket_has_active_linked_task(&existing)
                {
                    rt.wake_structured_ticket_receiver(&existing, &ticket_ref)?;
                }
            }
            return Ok(TicketCreationResult::Reused(existing));
        }
    }

    if !target_proj.trim().is_empty() && !rt.project_exists(target_proj) {
        return Err(KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("目标项目不存在：{target_proj}，无法创建 Ticket"),
        )));
    }

    let (kind_archive, single_bug_needle) = match pre_admitted {
        Some((admission, validated_bug_ids)) => {
            let needle = (validated_bug_ids.len() == 1).then(|| validated_bug_ids[0].clone());
            (
                TicketKindArchiveFacts::PreAdmitted {
                    admission,
                    validated_bug_ids,
                },
                needle,
            )
        }
        None => {
            let (resolved_bug_facts, missing_bug_ids) = collect_bug_facts(rt, bug_ids);
            let needle = (resolved_bug_facts.len() == 1 && missing_bug_ids.is_empty())
                .then(|| resolved_bug_facts[0].bug_id.clone());
            (
                TicketKindArchiveFacts::Raw {
                    raw_kind: kind.to_string(),
                    resolved_bug_facts,
                    missing_bug_ids,
                },
                needle,
            )
        }
    };

    let (existing_commitment, existing_tkt_opt) = if let Some(ref needle) = single_bug_needle {
        let bug_tickets: Vec<TicketRecord> = rt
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
            classify_ticket_delegation_identity(
                &t.from_agent_key,
                t.remote_origin.as_ref(),
                from_agent_key,
                remote_origin.as_ref(),
            ) == TicketDelegationIdentity::SameCrossProjectDelegation
        }) {
            (ExistingTicketCommitmentState::Active, Some(same.clone()))
        } else if let Some(remote_conflict) = active_tickets.iter().find(|t| {
            classify_ticket_delegation_identity(
                &t.from_agent_key,
                t.remote_origin.as_ref(),
                from_agent_key,
                remote_origin.as_ref(),
            ) == TicketDelegationIdentity::DistinctRemoteDelegation
        }) {
            (
                ExistingTicketCommitmentState::Active,
                Some(remote_conflict.clone()),
            )
        } else if let Some(other_local) = active_tickets.into_iter().next() {
            (ExistingTicketCommitmentState::Active, Some(other_local))
        } else if !bug_tickets.is_empty() {
            (ExistingTicketCommitmentState::Terminated, None)
        } else {
            (ExistingTicketCommitmentState::None, None)
        }
    } else {
        (ExistingTicketCommitmentState::None, None)
    };

    let caller_proj = project_id_from_agent_key(from_agent_key);
    let is_cross_project = !target_proj.trim().is_empty()
        && canonical_project_id(target_proj) != caller_proj;
    let caller_dispatch = lookup_task_dispatch_policy(resolve_role_profile_id(
        ConsoleAgentRole::from_agent_key(from_agent_key),
        None,
        false,
        false,
    ));
    let inherited_parent_ticket = from_task_id
        .and_then(|tid| rt.get_task(tid))
        .and_then(|t| t.snapshot.ticket_id);
    let parent_meta = inherited_parent_ticket
        .as_deref()
        .and_then(|pt| rt.get_structured_ticket(pt));

    let delegation_ctx = TicketDelegationContext {
        create_policy: DEFAULT_S3_TICKET_CREATE_POLICY_TABLE,
        existing_commitment,
        existing_ticket_kind: existing_tkt_opt.as_ref().map(|t| t.kind.clone()),
        existing_from_agent_key: existing_tkt_opt
            .as_ref()
            .map(|t| t.from_agent_key.clone()),
        existing_remote_origin: existing_tkt_opt
            .as_ref()
            .and_then(|t| t.remote_origin.clone()),
        incoming_remote_origin: remote_origin.clone(),
        parent_ticket_facts: TicketParentInheritFacts {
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
    };

    let req = TicketDispatchRequest::new(ha_operators::subjects::s3_commitment::TicketDispatchRequestInput {
        target_project_id: target_proj,
        from_agent_key,
        requested_assignee,
        title,
        description,
        kind_archive,
    });
    let plan = s3_ticket_dispatch()
        .run(&delegation_ctx, req)
        .map_err(KernelError::Invalid)?;

    let caller_proj_ref = ProjectScopeId::parse_optional(Some(caller_proj));
    let from_task_ref = from_task_id
        .and_then(|tid| TaskExecutionRef::new(tid, caller_proj_ref.clone()).ok());

    match plan.reuse_action {
        TicketReuseDelegationAction::RejectDistinctDelegation => Err(KernelError::Invalid(
            "Bug already has an active Ticket for a different delegation".into(),
        )),
        TicketReuseDelegationAction::ReuseKeepKind
        | TicketReuseDelegationAction::ReuseUpgradeKind => {
            let mut existing_tkt = existing_tkt_opt.ok_or_else(|| {
                KernelError::Invalid("TICKET_REUSE_DELEGATION_TABLE reuse fact disappeared".into())
            })?;
            let ticket_ref =
                TicketCommitmentRef::new(&existing_tkt.ticket_id, plan.dispatch.project().clone())
                    .map_err(KernelError::Invalid)?;
            if plan.reuse_action == TicketReuseDelegationAction::ReuseUpgradeKind {
                let mut up = BTreeMap::new();
                up.insert("kind".into(), Value::String(plan.dispatch.kind().to_string()));
                up.insert(
                    "updatedBy".into(),
                    Value::String(plan.dispatch.from_agent_key().to_string()),
                );
                rt.append_ticket_journal_event(&ticket_ref, "ticket.updated", up)?;
                existing_tkt.kind = plan.dispatch.kind().to_string();
                rt.broadcast_update(
                    "ticket.updated",
                    json!({
                        "ticketId": ticket_ref,
                        "kind": existing_tkt.kind,
                        "upgradedFromLightweight": true,
                    }),
                );
            }
            if let Some(first_bug) = plan.dispatch.bugs().first() {
                if let Some(existing_bug) = rt.get_bug_by_ref(first_bug) {
                    if ha_operators::fsm::is_bug_op_enabled(
                        existing_bug.status,
                        ha_operators::fsm::BugOp::StartProgress,
                    ) {
                        rt.update_bug_by_ref(
                            first_bug,
                            crate::bugs::BugChipPatch {
                                status: Some(ha_types::BugStatus::InProgress),
                                linked_ticket_id: Some(ticket_ref.as_str()),
                                updated_by: plan.dispatch.from_agent_key(),
                                ..Default::default()
                            },
                        )?;
                    }
                }
            }
            let should_wake_receiver = !suppress_explicit_wakeup
                && existing_tkt.from_agent_key != existing_tkt.assignee_agent_key
                && !rt.ticket_has_active_linked_task(&existing_tkt);
            if is_cross_project && should_wake_receiver {
                let target_explicit =
                    default_explicit_agent_for_project(plan.dispatch.project().as_str());
                let target_cwd = rt.find_project_cwd(plan.dispatch.project().as_str());
                let bug_context_block = rt.format_bugs_context_for_refs(plan.dispatch.bugs());
                let resume_directive = format!(
                    "[续办已有持久化 Ticket {ticket_ref} · 来自 {}]\n类型：{}\n标题：{}\n详情：{}{bug_context_block}\n\n该 Bug 已存在未关闭的持久化 Ticket（{ticket_ref}），请直接沿用此工单继续推进（严禁新建重复单据）：\n1. 若尚未派发独立隐式执行任务，请立即调用 task.create(ticketId=\"{ticket_ref}\", ...) 派发执行；\n2. 完成后调用 ticket.resolve(ticketId=\"{ticket_ref}\", resolution=\"...\") 或 ticket.reject(ticketId=\"{ticket_ref}\", reason=\"...\") 收口。",
                    plan.dispatch.from_agent_key(),
                    existing_tkt.kind,
                    existing_tkt.title,
                    plan.dispatch.description()
                );
                let target_sid = rt.resolve_external_ingress_session_id(&target_explicit);
                rt.create_task(
                    TaskCreateInput {
                        title: format!("续办 Ticket [{ticket_ref}] {}", existing_tkt.title),
                        directive: resume_directive,
                        project_id: Some(plan.dispatch.project().to_string()),
                        parent_task_id: None,
                        ticket_id: Some(ticket_ref.to_string()),
                        creator_id: Some(plan.dispatch.from_agent_key().to_string()),
                        initial_owner: Some(target_explicit.clone()),
                        agent_key: Some(target_explicit),
                        session_id: Some(target_sid),
                        workspace_cwd: target_cwd,
                        task_kind: Some(plan.default_task_kind),
                        delivery_event_id: Some(format!("event:ticket_received:{ticket_ref}")),
                        bug_ids: plan.dispatch.bugs().iter().map(ToString::to_string).collect(),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )?;
            } else if should_wake_receiver {
                rt.wake_structured_ticket_receiver(&existing_tkt, &ticket_ref)?;
            }
            Ok(TicketCreationResult::Reused(existing_tkt))
        }
        TicketReuseDelegationAction::MintNew => {
            let effective_parent_ticket = match plan.parent_action {
                TicketParentInheritAction::Inherit => inherited_parent_ticket,
                TicketParentInheritAction::ClearToRoot => None,
            };
            // Atomic Ticket Allocation & Write-Before-Dispatch Law (via sole ledger owner `tickets.rs`).
            let (rec, ticket_ref) = rt.allocate_and_append_ticket_created(
                &plan.dispatch,
                effective_parent_ticket.as_deref(),
                caller_proj_ref.as_ref(),
                from_task_ref.as_ref(),
                remote_origin.as_ref(),
            )?;

            rt.link_bugs_to_ticket_and_advance(
                plan.dispatch.bugs(),
                &ticket_ref,
                plan.dispatch.from_agent_key(),
            )?;

            let woke_receiver = !suppress_explicit_wakeup && rec.from_agent_key != rec.assignee_agent_key;
            if woke_receiver {
                rt.wake_structured_ticket_receiver(&rec, &ticket_ref)?;
            }

            let holder_mention = rec.assignee_agent_key.trim().trim_start_matches('@');
            let assign_text = format!(
                "@{holder_mention} 委派 Ticket {}：{}\n发起方：@{}\n目标：{}",
                rec.ticket_id, rec.title, rec.from_agent_key, rec.title
            );
            let explicit_mentions = if holder_mention.is_empty() {
                Vec::new()
            } else {
                vec![holder_mention.to_string()]
            };
            if let Err(err) = rt.post_scoped_board_message(crate::swarm_board::ScopedBoardPostInput {
                project_id: &rec.project_id,
                root_task_id: rec.from_task_id.as_deref().or(rec.linked_task_id.as_deref()),
                ticket_id: Some(&rec.ticket_id),
                from_task_id: rec.from_task_id.as_deref(),
                from_name: &rec.from_agent_key,
                from_role: "issuer",
                kind: "assign",
                text: &assign_text,
                explicit_mentions: &explicit_mentions,
                issuer: Some(&rec.from_agent_key),
                goal: Some(&rec.title),
                outcome: None,
                is_cross_project_ticket: is_cross_project,
                wake_targets: !woke_receiver && !suppress_explicit_wakeup,
            }) {
                eprintln!("[tickets] auto-post assign board entry failed for {}: {err}", rec.ticket_id);
            }

            rt.broadcast_update("ticket.created", json!({ "ticket": rec }));
            Ok(TicketCreationResult::Created(rec))
        }
    }
}

/// Authoritative S3 runtime Ticket settlement (`resolve` / `reject`) backed by
/// `S3_TICKET_SETTLEMENT`, with single-point persistence to `tickets.jsonl`.
pub fn settle_ticket_via_chip(
    rt: &Arc<KernelRuntime>,
    ticket_id: &str,
    actor: &str,
    (rejected, resolution): (bool, &str),
    explicit_outcome: Option<DeliveryOutcome>,
    (emit_callback, remote_report_idempotency_key): (bool, Option<&str>),
) -> Result<TicketRecord, KernelError> {
    let existing = rt.get_structured_ticket(ticket_id).ok_or_else(|| {
        KernelError::Invalid(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!("unknown ticket: {ticket_id}"),
        ))
    })?;

    let (
        delivery_outcome,
        acceptance_verdict,
        has_other_active_ticket,
        has_unclosed_live_tasks,
        has_unresolved_linked_bug,
    ) = if !rejected {
        let all_tasks = rt.list_tasks(None);
        let linked_tid_ref = existing.linked_task_id.as_deref();
        let has_unclosed = all_tasks.iter().any(|t| {
            !t.snapshot.archived
                && t.snapshot.stage != Some(TaskStage::Closed)
                && !KernelRuntime::is_shared_main_session_task(&t.snapshot)
                && t.snapshot.ticket_id.as_deref() == Some(ticket_id)
                && linked_tid_ref != Some(t.snapshot.task_id.as_str())
                && !(t.snapshot.subagent_role.is_none()
                    && t.snapshot.agent_key.as_deref() == Some(actor))
                && t.snapshot.status.is_in_flight()
                && t.snapshot.status != TaskStatus::ReadyForReview
        });
        let all_tickets = rt.list_structured_tickets(Some(&existing.project_id));
        let has_other_active = all_tickets.iter().any(|t| {
            t.ticket_id != ticket_id
                && matches!(
                    t.status,
                    TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                )
                && ((!existing.bug_ids.is_empty()
                    && t.bug_ids.iter().any(|b| {
                        existing
                            .bug_ids
                            .iter()
                            .any(|eb| eb.eq_ignore_ascii_case(b))
                    }))
                    || (existing.parent_ticket_id.is_some()
                        && t.parent_ticket_id == existing.parent_ticket_id))
        });
        let consumer = if actor == "system:reconcile" {
            AcceptanceConsumer::SystemReconcile
        } else {
            AcceptanceConsumer::TicketResolve
        };
        let acceptance = match rt.evaluate_ticket_delivery_acceptance(&existing, consumer, explicit_outcome) {
            ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. } => {
                eprintln!(
                    "[tickets][advisory] acceptance check note for {} (non-blocking): {reason}",
                    existing.ticket_id
                );
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                    verified_receipt: None,
                }
            }
            allow => allow,
        };
        let outcome = match (
            &acceptance,
            rt.ticket_delivery_outcome(&existing, explicit_outcome),
        ) {
            (
                ha_operators::review_op::EngineeringDeliveryAcceptanceVerdict::Allow {
                    verified_receipt,
                },
                _res,
            ) if explicit_outcome != Some(DeliveryOutcome::Rejected)
                && (verified_receipt.is_some()
                    || ha_operators::fsm::lookup_admission_by_wire_kind(&existing.kind).is_some_and(
                        |r| r.review_policy == ha_operators::fsm::DispatchReviewPolicy::Exempt,
                    )) =>
            {
                Ok(DeliveryOutcome::VerifiedDelivered)
            }
            (_, res) => res,
        };
        let has_unresolved_bug = if !existing.bug_ids.is_empty() && actor != "system:reconcile" {
            let proj_bugs = rt.list_bugs(Some(&existing.project_id), None, true);
            existing.bug_ids.iter().any(|bid| {
                proj_bugs.iter().any(|b| {
                    b.bug_id.eq_ignore_ascii_case(bid)
                        && !matches!(
                            b.status,
                            ha_types::BugStatus::Resolved | ha_types::BugStatus::Closed
                        )
                })
            })
        } else {
            false
        };
        (
            outcome,
            Some(acceptance),
            has_other_active,
            has_unclosed,
            has_unresolved_bug,
        )
    } else {
        (Ok(DeliveryOutcome::Rejected), None, false, false, false)
    };

    let ctx = TicketSettlementContext {
        ticket: &existing,
        delivery_outcome,
        acceptance_verdict,
        has_other_active_ticket,
        has_unclosed_live_tasks,
        has_unresolved_linked_bug,
    };
    let req = TicketSettlementRequest {
        actor,
        rejected,
        resolution,
        remote_report_idempotency_key,
    };
    let admitted = s3_ticket_settlement()
        .run(&ctx, req)
        .map_err(KernelError::Invalid)?;

    let settled_rejected = admitted.to() == TicketStatus::Rejected;
    let trimmed_res = admitted.resolution().unwrap_or("");
    let kind = if settled_rejected {
        "ticket.rejected"
    } else {
        "ticket.resolved"
    };
    let mut data = BTreeMap::new();
    data.insert("actor".into(), Value::String(actor.to_string()));
    data.insert("summary".into(), Value::String(trimmed_res.to_string()));
    data.insert(
        if settled_rejected {
            "reason"
        } else {
            "resolution"
        }
        .into(),
        Value::String(trimmed_res.to_string()),
    );
    if let Some(id) = remote_report_idempotency_key {
        let clean_id = id.trim();
        data.insert(
            "remoteReportIdempotencyKey".into(),
            Value::String(clean_id.to_string()),
        );
        data.insert(
            "remoteReportSummary".into(),
            Value::String(trimmed_res.to_string()),
        );
    }
    data.insert(
        "deliveryOutcome".into(),
        Value::String(admitted.delivery_outcome().as_str().to_string()),
    );
    let ticket_ref = admitted.ticket();
    let ticket_event = rt.append_ticket_journal_event(ticket_ref, kind, data)?;
    let updated = rt
        .get_structured_ticket_by_ref(ticket_ref)
        .unwrap_or(existing);

    // Update linked Bug/Feature records (never auto-resolving Bugs on Ticket closure).
    if !updated.bug_ids.is_empty() {
        let live_task_ids: HashSet<String> = rt
            .list_tasks(None)
            .into_iter()
            .filter(|t| {
                matches!(
                    t.snapshot.status,
                    TaskStatus::Created
                        | TaskStatus::Queued
                        | TaskStatus::Running
                        | TaskStatus::Waiting
                        | TaskStatus::Blocked
                )
            })
            .map(|t| t.snapshot.task_id)
            .collect();
        let remaining_open_tickets = rt.list_structured_tickets(None);
        for bid in &updated.bug_ids {
            let bug_ref = BugArchiveRef::new(bid, ticket_ref.project().clone())
                .map_err(KernelError::Invalid)?;
            let has_other_active = remaining_open_tickets.iter().any(|t| {
                t.ticket_id != ticket_ref.ticket_id()
                    && matches!(
                        t.status,
                        TicketStatus::Open | TicketStatus::Triaged | TicketStatus::InProgress
                    )
                    && t.bug_ids.iter().any(|b| b.eq_ignore_ascii_case(bug_ref.bug_id()))
                    && t.linked_task_id
                        .as_deref()
                        .map(|tid| live_task_ids.contains(tid))
                        .unwrap_or(false)
            });
            if !settled_rejected {
                let preview: String = trimmed_res.chars().take(180).collect();
                let note = if preview.is_empty() {
                    format!("Ticket {ticket_ref} 已收口（未自动关闭 Bug，待显式验收后调用 bug.update 结案）")
                } else {
                    format!("Ticket {ticket_ref} 已收口：{preview}")
                };
                if let Err(err) = rt.update_bug_by_ref(
                    &bug_ref,
                    crate::bugs::BugChipPatch {
                        note: Some(&note),
                        linked_ticket_id: Some(ticket_ref.as_str()),
                        updated_by: actor,
                        ..Default::default()
                    },
                ) {
                    eprintln!("[ha-runtime][s3_commitment] update_bug_by_ref failed for bug {bug_ref}: {err}");
                }
            } else {
                let has_active_work = has_other_active || rt.has_open_task_for_bug(&bug_ref);
                rt.rollback_idle_bug_if_admitted(
                    &bug_ref,
                    has_active_work,
                    ha_operators::fsm::bug_fsm_op::BugRollbackTrigger::TicketRejected,
                    &format!("Ticket {ticket_ref} 已退回：{trimmed_res}"),
                    Some(ticket_ref),
                    actor,
                )?;
            }
        }
    }

    rt.complete_inbox_items_by_ref(None, Some(ticket_ref.as_str()));

    let outcome_label = if settled_rejected {
        "rejected"
    } else {
        admitted.delivery_outcome().as_str()
    };
    let is_cross_tkt = updated
        .from_project_id
        .as_deref()
        .is_some_and(|fp| !fp.is_empty() && fp != updated.project_id);
    let issuer_mention = updated.from_agent_key.trim().trim_start_matches('@');
    let clipped_res = pipeline_runtime::operators::parse_gate::truncate_chars(trimmed_res, 400, "...").0;
    let done_text = format!(
        "@{issuer_mention} Ticket {} 交付结果（{outcome_label}）：{}\n摘要：{clipped_res}",
        updated.ticket_id, updated.title
    );
    let mut done_mentions = Vec::new();
    if !issuer_mention.is_empty() {
        done_mentions.push(issuer_mention.to_string());
    }
    if let Some(ftid) = updated.from_task_id.as_deref().filter(|s| !s.trim().is_empty()) {
        done_mentions.push(ftid.to_string());
    }
    if let Err(err) = rt.post_scoped_board_message(crate::swarm_board::ScopedBoardPostInput {
        project_id: &updated.project_id,
        root_task_id: updated.from_task_id.as_deref().or(updated.linked_task_id.as_deref()),
        ticket_id: Some(&updated.ticket_id),
        from_task_id: updated.linked_task_id.as_deref(),
        from_name: actor,
        from_role: "holder",
        kind: "done",
        text: &done_text,
        explicit_mentions: &done_mentions,
        issuer: Some(&updated.from_agent_key),
        goal: Some(&updated.title),
        outcome: Some(outcome_label),
        is_cross_project_ticket: is_cross_tkt,
        wake_targets: !emit_callback,
    }) {
        eprintln!("[tickets] auto-post done board entry failed for {}: {err}", updated.ticket_id);
    }

    if !emit_callback {
        rt.archive_ticket_sub_sessions_if_settled(&updated.project_id, &updated.ticket_id);
        rt.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        return Ok(updated);
    }

    if let Some(ref ro) = updated.remote_origin {
        if !ro.node_id.is_empty() && !ro.origin_ticket_id.is_empty() {
            let cluster_status = if settled_rejected {
                "blocked"
            } else {
                "completed"
            };
            let block_reason = settled_rejected.then(|| trimmed_res.to_string());
            let is_structured_dispatch = rt
                .cluster_status()
                .remote_tickets
                .contains_key(&ro.origin_ticket_id);
            if is_structured_dispatch {
                rt.send_cross_machine_ticket_report(
                    &ro.origin_ticket_id,
                    cluster_status,
                    trimmed_res,
                    block_reason,
                )?;
            } else if tokio::runtime::Handle::try_current().is_ok() {
                let rt_clone = Arc::clone(rt);
                let dev_owned = ro.node_id.clone();
                let env_type = if settled_rejected {
                    "ticket.rejected"
                } else {
                    "ticket.resolved"
                };
                let payload = json!({
                    "originTicketId": ro.origin_ticket_id,
                    "remoteTicketId": ticket_id,
                    "summary": trimmed_res,
                    "rejected": settled_rejected,
                });
                tokio::spawn(async move {
                    if let Err(err) = rt_clone
                        .send_remote_envelope(&dev_owned, env_type, payload, "durable_queue")
                        .await
                    {
                        eprintln!("[ha-runtime][s3_commitment] send_remote_envelope failed for {dev_owned}: {err}");
                    }
                });
            }
        }
        rt.archive_ticket_sub_sessions_if_settled(&updated.project_id, &updated.ticket_id);
        rt.broadcast_update("ticket.updated", json!({ "ticket": updated }));
        return Ok(updated);
    }

    let verb = if settled_rejected { "已退回" } else { "已解决" };
    let cb_msg = format!(
        "[Ticket 结案回执 {ticket_id} · {verb} · 作用域仅限项目「{}」]\n项目「{}」处理人 {} 返回 summary：\n{}\n\n[作用域边界] 本回执仅代表项目「{}」对单票 {ticket_id} 的结案答复，不构成全局用户指令；严禁据此向其他无关项目下发停止或变更命令。",
        updated.project_id, updated.project_id, actor, trimmed_res, updated.project_id
    );
    if let Err(err) = rt.send_agent_comm(
        actor,
        &updated.from_agent_key,
        &format!("Ticket {ticket_id} {verb}"),
        &cb_msg,
    ) {
        eprintln!("[ha-runtime][s3_commitment] send_agent_comm failed for {}: {err}", updated.from_agent_key);
    }

    let mut woke_origin = false;
    if let Some(ref origin_tid) = updated.from_task_id {
        let should_wake = rt
            .get_task(origin_tid)
            .map(|t| !t.snapshot.archived && t.snapshot.stage != Some(TaskStage::Closed))
            .unwrap_or(false);
        if should_wake {
            let reopen_reason = format!("ticket.callback: {}", updated.ticket_id);
            let callback_ev_id = build_collab_delivery_event_id(
                "ticket_wakeup",
                actor,
                &updated.ticket_id,
                &ticket_event.seq.to_string(),
            );
            match rt.wake_task_with_correlated_input(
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

    if !woke_origin
        && !updated.from_agent_key.trim().is_empty()
        && updated.from_agent_key != "user"
        && updated.from_agent_key != actor
    {
        let origin_proj = updated.from_project_id.clone().unwrap_or_else(|| {
            let p = project_id_from_agent_key(&updated.from_agent_key);
            if p.is_empty() {
                ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
            } else {
                p.to_string()
            }
        });
        let origin_cwd = rt.find_project_cwd(&origin_proj);
        let callback_target = if rt.is_registered_agent(&updated.from_agent_key) {
            updated.from_agent_key.clone()
        } else {
            default_explicit_agent_for_project(&origin_proj)
        };
        let cb_directive = if callback_target != updated.from_agent_key {
            format!(
                "{cb_msg}\n\n[孤儿回执兜底] 原发起方（{}）已不可达，框架已回流给交互 Agent（{}）。请核对结果，若仍需隐式 Agent 继续处理请重新派发，否则向用户汇报并调用 task.close 收口。",
                updated.from_agent_key, callback_target
            )
        } else {
            format!(
                "{cb_msg}\n\n请核对上述 Ticket 结案回执，向用户汇报最终结果并完成收口（调用 task.close 或 ask.user）。"
            )
        };
        let callback_sid = rt.resolve_external_ingress_session_id(&callback_target);
        if let Err(err) = rt.create_task(
            TaskCreateInput {
                title: format!("Ticket 结案回调 [{ticket_id}] {}", updated.title),
                directive: cb_directive,
                project_id: Some(origin_proj),
                parent_task_id: None,
                creator_id: Some(actor.to_string()),
                initial_owner: Some(callback_target.clone()),
                agent_key: Some(callback_target),
                session_id: Some(callback_sid),
                workspace_cwd: origin_cwd,
                task_category: Some(TaskCategory::WakeupRelay),
                delivery_event_id: Some(build_collab_delivery_event_id(
                    "ticket_wakeup",
                    actor,
                    &updated.ticket_id,
                    &ticket_event.seq.to_string(),
                )),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        ) {
            eprintln!("[ha-runtime][s3_commitment] create_task for wakeup relay failed: {err}");
        }
    }

    rt.archive_ticket_sub_sessions_if_settled(&updated.project_id, &updated.ticket_id);
    rt.broadcast_update("ticket.updated", json!({ "ticket": updated }));
    Ok(updated)
}

}

pub use s3_commitment_impl::*;
