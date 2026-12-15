use crate::KernelRuntime;
use ha_types::{BugKind, BugRecord, BugStatus, KernelError, DEFAULT_GLOBAL_PROJECT_ID};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoDispatchProjectState {
    last_dispatched_at_ms: i64,
    last_dispatched_count: usize,
    #[serde(default)]
    ticket_ids: Vec<String>,
}

impl KernelRuntime {
    fn bugs_journal_path(&self) -> PathBuf {
        self.config.data_root.join("bugs.jsonl")
    }

    pub(crate) fn list_bugs_raw(
        &self,
        project_id: Option<&str>,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let path = self.bugs_journal_path();
        self.bugs_cache
            .read_or_load_map(
                &path,
                |p| {
                    let entries = self.store.replay(p);
                    ha_operators::bug_op::fold_bug_journal(entries, None, None, true)
                },
                |all| {
                    all.iter()
                        .filter(|b| project_id.map(|p| b.project_id == p).unwrap_or(true))
                        .filter(|b| kind.as_ref().map(|k| &b.kind == k).unwrap_or(true))
                        .filter(|b| include_closed || !b.status.is_closed_like())
                        .cloned()
                        .collect()
                },
            )
            .unwrap_or_default()
    }

    fn next_bug_id(&self, project_id: &str, kind: &BugKind) -> String {
        let existing = self.list_bugs_raw(None, None, true);
        ha_operators::bug_op::next_bug_id(&existing, project_id, kind)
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

    pub fn get_bug(&self, bug_id: &str) -> Option<BugRecord> {
        let needle = bug_id.trim();
        if needle.is_empty() {
            return None;
        }
        self.list_bugs(None, None, true)
            .into_iter()
            .find(|b| b.bug_id.eq_ignore_ascii_case(needle))
    }

    /// Structured archive responsibility survives an idle Explicit turn and a paused
    /// Created task. Only formal task closure or archival releases that responsibility.
    pub(crate) fn has_open_task_for_bug(&self, bug_id: &str) -> bool {
        self.read_state().tasks.values().any(|task| {
            !task.archived && task.stage != Some(ha_types::TaskStage::Closed)
                && task.task_category.is_standard()
                && task.bug_ids.iter().any(|id| id.eq_ignore_ascii_case(bug_id))
        })
    }

    pub fn search_bugs(
        &self,
        project_id: Option<&str>,
        query: &str,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let all = self.list_bugs(project_id, kind, include_closed);
        ha_operators::bug_op::search_bugs_scored(all, query)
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
        let title_trimmed = title.trim();
        let desc_trimmed = description.trim();
        if title_trimmed.is_empty() {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "title is required for bug.create（请提供非空标题）",
            )));
        }
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        if !ha_types::is_global_project(&pid) && !self.project_exists(&pid) {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("目标项目不存在：{pid}，无法创建 Bug/Feature"),
            )));
        }
        let alloc_lock = self.bugs_journal_path().with_extension("alloc.lock");
        let rec = self.store.with_path_lock(&alloc_lock, || -> Result<BugRecord, KernelError> {
            let bug_id = self.next_bug_id(&pid, &kind);
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let rec = BugRecord {
                bug_id: bug_id.clone(),
                project_id: pid,
                kind,
                title: title_trimmed.to_string(),
                description: if desc_trimmed.is_empty() {
                    title_trimmed.to_string()
                } else {
                    desc_trimmed.to_string()
                },
                status: BugStatus::Open,
                severity: Some(ha_operators::bug_op::normalize_bug_severity(
                    severity,
                    title_trimmed,
                )),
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
                created_by: created_by.to_string(),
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

    fn insert_non_empty(data: &mut BTreeMap<String, Value>, key: &str, val: Option<&str>) {
        if let Some(clean) = val.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert(key.into(), Value::String(clean.to_string()));
        }
    }

    fn append_bug_event_and_broadcast(
        &self,
        existing: BugRecord,
        event_type: &str,
        mut data: BTreeMap<String, Value>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        data.insert("bugId".into(), Value::String(existing.bug_id.clone()));
        data.insert("updatedBy".into(), Value::String(updated_by.to_string()));
        self.store.append(&self.bugs_journal_path(), event_type, data)?;
        let updated = self.get_bug(&existing.bug_id).unwrap_or(existing);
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
        if !ha_operators::fsm::is_bug_op_enabled(existing.status, ha_operators::fsm::BugOp::Reopen) {
            return self.update_bug(&existing.bug_id, None, Some(reason), evidence, None, None, updated_by);
        }
        let mut data = BTreeMap::new();
        data.insert("reason".into(), Value::String(reason.trim().to_string()));
        Self::insert_non_empty(&mut data, "evidence", evidence);
        Self::insert_non_empty(&mut data, "source", source);
        self.append_bug_event_and_broadcast(existing, "bug.reopened", data, updated_by)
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
        self.update_bug_inner(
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
        self.update_bug_inner(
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
        self.update_bug_inner(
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
        self.update_bug_inner(bug_id, Some(BugStatus::Closed), note, evidence, None, None, true, None, updated_by)
    }

    /// Executes the authoritative `BUG_IDLE_ROLLBACK_TABLE` verdict against the raw persisted
    /// Bug state. Used by patrol (`system:reconcile`) and Ticket rejection rollback so callers
    /// supply ONLY active-work facts and never make local rollback decisions.
    pub(crate) fn rollback_idle_bug_if_admitted(
        &self,
        bug_id: &str,
        has_active_work: bool,
        trigger: ha_operators::fsm::bug_fsm_op::BugRollbackTrigger,
        note: &str,
        linked_ticket_id: Option<&str>,
        actor: &str,
    ) -> Result<Option<BugRecord>, KernelError> {
        let Some(existing) = self
            .list_bugs_raw(None, None, true)
            .into_iter()
            .find(|bug| bug.bug_id.eq_ignore_ascii_case(bug_id.trim()))
        else {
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
        Self::insert_non_empty(&mut data, "linkedTicketId", linked_ticket_id);
        let updated = self.append_bug_event_and_broadcast(existing, "bug.updated", data, actor)?;
        Ok(Some(updated))
    }

    #[allow(clippy::too_many_arguments)]
    fn update_bug_inner(
        &self,
        bug_id: &str,
        status: Option<BugStatus>,
        note: Option<&str>,
        evidence: Option<&str>,
        resolution: Option<&str>,
        linked_ticket_id: Option<&str>,
        discard: bool,
        actor_task_id: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        // Status writes are adjudicated against the journal's persisted state (`bugs.jsonl`).
        let Some(existing) = self
            .list_bugs_raw(None, None, true)
            .into_iter()
            .find(|bug| bug.bug_id.eq_ignore_ascii_case(bug_id.trim()))
        else {
            return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::ResourceNotFound,
                &format!("bug not found: {bug_id}"),
            )));
        };
        let closes_record = status.as_ref().is_some_and(|st| st.is_closed_like());
        let mut transition_plan = None;
        let actor_tid = actor_task_id.map(str::trim).filter(|s| !s.is_empty());
        let proj_tasks = if closes_record && !discard {
            self.list_tasks(Some(&existing.project_id))
        } else {
            Vec::new()
        };
        // Exclude the calling `actor_task_id` itself so a task closing its own Bug with
        // verified delivery does not self-block; OTHER distinct in-flight tasks still block.
        let live_task_ids: std::collections::HashSet<String> = proj_tasks
            .iter()
            .filter(|t| {
                actor_tid != Some(t.snapshot.task_id.as_str())
                    && !t.snapshot.archived
                    && t.snapshot.stage != Some(ha_types::TaskStage::Closed)
                    && t.snapshot.status.is_in_flight()
                    && t.snapshot.status != ha_types::TaskStatus::ReadyForReview
            })
            .map(|t| t.snapshot.task_id.clone())
            .collect();
        let active_tkt_ids: Vec<String> = if closes_record && !discard {
            self.list_structured_tickets(Some(&existing.project_id))
                .into_iter()
                .filter(|t| {
                    !t.status.is_terminal()
                        && t.bug_ids
                            .iter()
                            .any(|b| b.eq_ignore_ascii_case(&existing.bug_id))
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
                    && t.snapshot.stage != Some(ha_types::TaskStage::Closed)
                    && !Self::is_shared_main_session_task(&t.snapshot)
                    && t.snapshot.status.is_in_flight()
                    && t.snapshot.status != ha_types::TaskStatus::ReadyForReview
                    && t.snapshot
                        .bug_ids
                        .iter()
                        .any(|b| b.eq_ignore_ascii_case(&existing.bug_id))
            })
            .map(|t| t.snapshot.task_id.clone())
            .collect();
        let has_verified_delivery_after_reopen = if closes_record && !discard {
            proj_tasks.iter().map(|t| &t.snapshot).any(|s| {
                ha_operators::fsm::bug_fsm_op::is_task_eligible_for_bug_delivery_evidence(
                    s,
                    &existing.bug_id,
                    existing.reopened_at.as_deref(),
                ) && s.delivery_outcome.is_some_and(|outcome| {
                    outcome.resolves_business_archive()
                        && self
                            .evaluate_task_delivery_acceptance(
                                &s.task_id,
                                ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
                                Some(outcome),
                            )
                            .is_allowed()
                })
            })
        } else {
            false
        };
        let close_action = ha_operators::fsm::bug_fsm_op::adjudicate_bug_close(
            ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationFacts {
                target_kind: ha_operators::fsm::bug_fsm_op::BugCloseTargetKind::from_status(status),
                discard,
                has_active_tickets: !active_tkt_ids.is_empty(),
                has_live_tasks: !live_ticketless.is_empty(),
                has_verified_delivery_after_reopen,
            },
        )
        .map_err(KernelError::Invalid)?;
        match close_action {
            ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::DenyDiscardRequiresClosed => {
                return Err(KernelError::Invalid(
                    "explicit discard requires status=\"closed\"".into(),
                ));
            }
            ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::DenyActiveTickets => {
                return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ActiveTicketBlocksTurnEnd,
                    &format!(
                        "[ERP Bug 状态机拒绝] Bug/Feature `{}` 下仍有 {} 张未结案活跃 Ticket（{}），请先调用 ticket.resolve / ticket.reject 结案所有活跃 Ticket 后再关闭 Bug/Feature。",
                        existing.bug_id,
                        active_tkt_ids.len(),
                        active_tkt_ids.join(", ")
                    ),
                )));
            }
            ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::DenyLiveTasks => {
                return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::LiveChildrenBlockClose,
                    &format!(
                        "拒绝过早关闭业务档案 `{}`：仍有在途工程任务（{}）正在处理该档案。",
                        existing.bug_id,
                        live_ticketless.join(", ")
                    ),
                )));
            }
            ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::DenyMissingVerifiedDelivery => {
                return Err(KernelError::Invalid(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                    &format!(
                        "拒绝将业务档案 `{}` 标为已解决/关闭：关联工程任务的结构化结果尚未取得 verified_delivered 验收交付。",
                        existing.bug_id
                    ),
                )));
            }
            ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::AllowNonClosing
            | ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::AllowDiscardClose
            | ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::AllowVerifiedClose => {}
        }
        if let Some(ref st) = status {
            transition_plan = Some(
                ha_operators::fsm::evaluate_bug_transition(&existing, st.clone(), false)
                    .map_err(KernelError::Invalid)?,
            );
        }
        let mut data = BTreeMap::new();
        if let Some(plan) = &transition_plan {
            data.insert("status".into(), json!(plan.next_status));
        }
        Self::insert_non_empty(&mut data, "note", note);
        Self::insert_non_empty(&mut data, "evidence", evidence);
        if close_action
            != ha_operators::fsm::bug_fsm_op::BugCloseAdjudicationAction::AllowDiscardClose
            && !transition_plan
                .as_ref()
                .is_some_and(|plan| plan.clear_resolution)
        {
            Self::insert_non_empty(&mut data, "resolution", resolution);
        }
        Self::insert_non_empty(&mut data, "linkedTicketId", linked_ticket_id);
        if closes_record {
            data.insert("discarded".into(), json!(discard));
        }
        self.append_bug_event_and_broadcast(existing, "bug.updated", data, updated_by)
    }

    /// Updates a Bug/Feature record's title, description, evidence, and version note in-place
    /// (used when a linked Design deliverable is revised after approval).
    pub fn update_bug_spec(
        &self,
        bug_id: &str,
        title: Option<&str>,
        description: Option<&str>,
        note: Option<&str>,
        evidence: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let Some(existing) = self.get_bug(bug_id) else {
            return Err(KernelError::Invalid(format!("bug not found: {bug_id}")));
        };
        let mut data = BTreeMap::new();
        Self::insert_non_empty(&mut data, "title", title);
        Self::insert_non_empty(&mut data, "description", description);
        Self::insert_non_empty(&mut data, "note", note);
        Self::insert_non_empty(&mut data, "evidence", evidence);
        self.append_bug_event_and_broadcast(existing, "bug.updated", data, updated_by)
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
            // Serialize the read/create/receive sequence for this archive, including retries
            // after a durable task was written but its later projection update failed.
            let lock = self.bugs_journal_path().with_extension("dispatch.lock");
            let result = self.store.with_path_lock(&lock, || -> Result<Value, KernelError> {
                let bug = self.get_bug(&bid)
                    .ok_or_else(|| KernelError::Invalid(format!("未找到 Bug：{bid}")))?;
                if !ha_operators::fsm::is_bug_op_enabled(bug.status, ha_operators::fsm::BugOp::DispatchTicket) {
                    return Err(KernelError::Invalid("该单据已关闭/解决，请先重新打开后再派发".into()));
                }
                let kind = bug.kind.as_str();
                let policy = ha_operators::fsm::classify_ticket_dispatch_kind(kind)
                    .map_err(KernelError::Invalid)?;
                let admission = policy.admission;
                let bug_ids = ha_operators::fsm::validate_dispatch_archive_facts(
                    &bug.project_id,
                    admission,
                    &[ha_operators::fsm::DispatchBugFact {
                        bug_id: bug.bug_id.clone(),
                        project_id: bug.project_id.clone(),
                        kind: bug.kind,
                        is_closed_like: bug.status.is_closed_like(),
                    }],
                    &[],
                )
                .map_err(KernelError::Invalid)?;
                let explicit = ha_types::default_explicit_agent_for_project(&bug.project_id);
                let target = if to_implicit {
                    ha_types::default_implicit_agent_for_project(&bug.project_id)
                } else {
                    explicit.clone()
                };
                // Existing external/legacy commitments retain their identity. This entry
                // never mints a Ticket; dispatch/reuse is adjudicated by `BUG_DISPATCH_REUSE_TABLE`.
                let ticket = self.find_active_ticket_for_bug(&bug.project_id, &bug.bug_id);
                let existing = self.list_tasks(Some(&bug.project_id)).into_iter().find(|t| {
                    let s = &t.snapshot;
                    !s.archived
                        && s.stage != Some(ha_types::TaskStage::Closed)
                        && s.task_category.is_standard()
                        && s.subagent_role.is_none()
                        && (s
                            .bug_ids
                            .iter()
                            .any(|id| id.eq_ignore_ascii_case(&bug.bug_id))
                            || ticket
                                .as_ref()
                                .is_some_and(|tk| tk.linked_task_id.as_deref() == Some(&s.task_id)))
                });
                let dispatch_action = ha_operators::fsm::bug_fsm_op::evaluate_bug_dispatch_reuse(
                    ha_operators::fsm::bug_fsm_op::BugDispatchReuseFacts {
                        to_implicit,
                        has_active_ticket: ticket.is_some(),
                        has_existing_open_task: existing.is_some(),
                    },
                )
                .map_err(KernelError::Invalid)?;
                let (reused, task) = match dispatch_action {
                    ha_operators::fsm::bug_fsm_op::BugDispatchReuseAction::WakeExplicitForExistingTicket => {
                        let ticket = ticket.as_ref().ok_or_else(|| {
                            KernelError::Invalid("BUG_DISPATCH_REUSE_TABLE active ticket fact disappeared".into())
                        })?;
                        let task = self.create_task(ha_operators::task_ops::TaskCreateInput {
                            title: ticket.title.clone(),
                            directive: format!("继续处理已有外部委托 {}。用 task.create 绑定 ticketId 和 bugIds 派发隐式执行任务，完成真实验收后按原委托交回。\n{}", ticket.ticket_id, self.format_bugs_context_for_ticket(&bug_ids)),
                            project_id: Some(bug.project_id.clone()),
                            creator_id: Some(ticket.from_agent_key.clone()),
                            agent_key: Some(explicit.clone()),
                            task_kind: Some(admission.task_kind),
                            delivery_event_id: Some(format!("event:ticket_received:{}", ticket.ticket_id)),
                            ..Default::default()
                        }, true, crate::CreateTrustLevel::Internal)?;
                        return Ok(json!({"bugId": bug.bug_id, "ticketId": ticket.ticket_id,
                            "taskId": task.snapshot.task_id, "projectId": bug.project_id,
                            "explicitAgent": explicit, "reused": true}));
                    }
                    ha_operators::fsm::bug_fsm_op::BugDispatchReuseAction::ReuseExistingTask => {
                        let task = existing.ok_or_else(|| {
                            KernelError::Invalid("BUG_DISPATCH_REUSE_TABLE open task fact disappeared".into())
                        })?;
                        (true, task)
                    }
                    ha_operators::fsm::bug_fsm_op::BugDispatchReuseAction::CreateExplicitIntakeTask => {
                        let directive = format!("来自 Bug 中心的处理请求（{actor}）：请作为项目显式 Agent 接单 {}。用 task.create 将明确 taskKind=\"{kind}\" 与 bugIds=[\"{}\"] 交给独立隐式 Agent；保持本接单任务的父子关系，验收后正式关闭任务并更新业务档案。", bug.bug_id, bug.bug_id);
                        let task = self.create_task(ha_operators::task_ops::TaskCreateInput {
                            title: format!("[{}] {}", bug.bug_id, bug.title),
                            directive: format!("{directive}\n\n{}", self.format_bugs_context_for_ticket(&bug_ids)),
                            project_id: Some(bug.project_id.clone()),
                            ticket_id: None,
                            bug_ids,
                            canonical_dispatch_kind: Some(admission.canonical_kind.as_str().to_string()),
                            creator_id: Some(actor.to_string()),
                            initial_owner: Some(target.clone()),
                            agent_key: Some(target.clone()),
                            workspace_cwd: self.find_project_cwd(&bug.project_id),
                            task_kind: Some(admission.task_kind),
                            ..Default::default()
                        }, false, crate::CreateTrustLevel::Internal)?;
                        (false, task)
                    }
                    ha_operators::fsm::bug_fsm_op::BugDispatchReuseAction::CreateImplicitExecutionTask => {
                        let directive = format!("项目自动派单（{actor}）：处理 {}。在独立工作树完成根因修复、真实入口验证和独立审查，交回 {explicit} 验收。通过 task.close 与 bug.update 正式收口。", bug.bug_id);
                        let ticket_instruction = ticket.as_ref().map(|t| format!(
                            "\n保留已有外部委托 {}，执行任务绑定该 ticketId，验收后按委托合同关闭该 Ticket。", t.ticket_id,
                        )).unwrap_or_default();
                        let task = self.create_task(ha_operators::task_ops::TaskCreateInput {
                            title: format!("[{}] {}", bug.bug_id, bug.title),
                            directive: format!("{directive}{ticket_instruction}\n\n{}", self.format_bugs_context_for_ticket(&bug_ids)),
                            project_id: Some(bug.project_id.clone()),
                            ticket_id: ticket.as_ref().map(|t| t.ticket_id.clone()),
                            bug_ids,
                            canonical_dispatch_kind: Some(admission.canonical_kind.as_str().to_string()),
                            creator_id: Some(explicit.clone()),
                            initial_owner: Some(target.clone()),
                            agent_key: Some(target.clone()),
                            workspace_cwd: self.find_project_cwd(&bug.project_id),
                            task_kind: Some(admission.task_kind),
                            ..Default::default()
                        }, false, crate::CreateTrustLevel::Internal)?;
                        (false, task)
                    }
                };
                let tid = &task.snapshot.task_id;
                if to_implicit && task.snapshot.ticket_id.is_some() {
                    if let Some(ticket) = &ticket {
                        self.update_structured_ticket(&ticket.ticket_id, &explicit,
                            Some(ha_types::TicketStatus::InProgress), Some(tid), None)?;
                    }
                }
                if ha_operators::fsm::is_bug_op_enabled(bug.status, ha_operators::fsm::BugOp::StartProgress) {
                    self.update_bug(&bug.bug_id, Some(BugStatus::InProgress), None, None, None, None, actor)?;
                }
                // Created is the durable retry anchor. Waiting/Blocked/ReadyForReview are
                // owned states and must not be unblocked by a duplicate dispatch request.
                if task.snapshot.status == ha_types::TaskStatus::Created {
                    self.enqueue_created_task_verified(tid, &explicit)?;
                }
                Ok(json!({
                    "bugId": bug.bug_id, "taskId": tid,
                    "ticketId": ticket.as_ref().map(|t| &t.ticket_id),
                    "projectId": bug.project_id, "explicitAgent": explicit,
                    "agentKey": task.snapshot.agent_key, "reused": reused,
                }))
            });
            match result {
                Ok(receipt) => dispatched.push(receipt),
                Err(error) => errors.push(json!({"bugId": bid, "error": error.to_string()})),
            }
        }
        Ok(json!({
            "ok": errors.is_empty(), "dispatchedCount": dispatched.len(),
            "errorCount": errors.len(), "dispatched": dispatched, "errors": errors,
        }))
    }

    fn format_opt_focus(focus: Option<&str>, prefix: &str) -> String {
        focus
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("{prefix}{s}"))
            .unwrap_or_default()
    }

    fn resolve_auditor_agent_key(project_id: Option<&str>) -> String {
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Auditor)
    }

    fn new_audit_task_id() -> String {
        format!("audit-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
    }

    /// Launches an independent read-only Deep Audit Agent (`<projectId>:auditor`, `[subagents.auditor]`)
    /// to audit whether a closed/resolved Bug's fix and evidence actually hold in the codebase.
    fn spawn_deep_audit_task(
        self: &std::sync::Arc<Self>,
        task_id: Option<String>,
        title: String,
        directive: String,
        project_id: Option<String>,
        ticket_id: Option<String>,
        workspace_cwd: Option<String>,
        agent_key: String,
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
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }

    pub fn create_bug_review_task(
        self: &std::sync::Arc<Self>,
        bug_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let bug = self
            .get_bug(bug_id)
            .ok_or_else(|| ha_types::KernelError::Invalid(format!("未找到 Bug 记录：{bug_id}")))?;
        let target_proj = bug.project_id.clone();
        let auditor_key = Self::resolve_auditor_agent_key(Some(&target_proj));
        let cwd = self.find_project_cwd(&target_proj);
        let focus_line = Self::format_opt_focus(focus, "\n- 用户重点关注：");
        let evidence_block = if bug.evidence.is_empty() {
            "（无）".to_string()
        } else {
            bug.evidence.iter().rev().take(5).map(|e| format!("  - {e}")).collect::<Vec<_>>().join("\n")
        };
        let tickets_line = if bug.linked_ticket_ids.is_empty() {
            "（无）".to_string()
        } else {
            bug.linked_ticket_ids.join(", ")
        };
        let directive = format!(
            "[Bug 深度审计 · 只读 Auditor]\n请作为独立只读深度审计 Agent（Auditor），对照当前仓库真实源码与提交历史，深度审计以下已解决/已关闭 Bug 的修复效果与真实闭合情况（严禁修改代码或工单）：\n- Bug ID：{}\n- 标题：{}\n- 当前状态：{:?}\n- 关联 Ticket：{}\n- 结案说明：{}\n- 原始描述：\n{}\n- 最近证据记录：\n{}{}\n\n深度审计要求：\n1. 使用内置 `code.search` / `code.symbols` / `read_file` 或只读 `git log` / `git show` 核实源码中该缺陷是否已从根因真正修复（或确已过时不存在），绝不盲信结案说明。\n2. 核查是否存在遗漏入口、旁路补丁、未合入主干、回归风险或未验证的问题。\n3. 结束时调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\"|\"rejected\", summary=\"...\")`：审计通过则明确写明「审计通过，无需打回，可保持关闭」；若存在缺陷或伪闭合则写明「审计不通过，建议打回显式 Agent 整改」并列出具体 file:line 缺陷与整改建议。",
            bug.bug_id, bug.title, bug.status, tickets_line,
            bug.resolution.as_deref().unwrap_or("（未填写）"),
            bug.description, evidence_block, focus_line,
        );
        self.spawn_deep_audit_task(
            None,
            format!("[深度审计] {} {}", bug.bug_id, bug.title),
            directive,
            Some(target_proj),
            None,
            cwd,
            auditor_key,
        )
    }

    /// Launches an independent read-only Reviewer (`<projectId>:reviewer`) to review the latest
    /// commits of a project for architecture conformance, code redundancy, and concrete refactor recommendations.
    pub fn create_project_code_review_task(
        self: &std::sync::Arc<Self>,
        project_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let pid = project_id.trim();
        if pid.is_empty() {
            return Err(ha_types::KernelError::Invalid("projectId 不能为空".into()));
        }
        let cwd = self.find_project_cwd(pid).ok_or_else(|| {
            ha_types::KernelError::Invalid(format!("未找到项目 {pid} 的有效工作目录"))
        })?;
        let reviewer_key = ha_types::reviewer_agent_for_project(pid);
        let focus_line = Self::format_opt_focus(focus, "\n- 用户重点关注：");
        let directive = format!(
            "[项目最新提交架构与冗余 Review · 独立只读 Reviewer]\n请作为独立只读架构审查者（Reviewer），审查项目 `{pid}`（工作目录：`{cwd}`）的最新提交代码（严禁修改任何文件或提交代码）：{focus_line}\n\n审查步骤：\n1. 在 `{cwd}` 下先执行只读 `git log -n 10 --oneline` 与 `git show --stat` / `git diff` 核查最近提交（默认重点审查最新 5 次提交及变更文件），并对照项目 `AGENTS.md` 核对架构边界。\n2. 围绕以下三项输出结构化报告：\n   - **一、架构一致性核查**：是否遵守单一入口/单一出口、唯一 owner、分层边界与控制面/业务隔离；是否存在越层穿透、旁路补丁、静默吞错或状态漂移。\n   - **二、代码冗余与消融审查**：是否存在同义重复实现、冗余包装/转发层、死代码、无消费的历史字段或可合并算子。\n   - **三、分级整改建议（P0 / P1 / P2）**：每条必须给出确切 `file:line` 锚点、问题根因与最小可执行消融/修复建议。\n3. 结束时调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\"|\"rejected\", summary=\"...\")` 返回完整 Markdown 审查报告与建议。"
        );
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: format!("[项目代码 Review] {pid} 最新提交架构与冗余审查"),
                directive,
                project_id: Some(pid.to_string()),
                creator_id: Some("user".to_string()),
                initial_owner: Some(reviewer_key.clone()),
                agent_key: Some(reviewer_key),
                workspace_cwd: Some(cwd),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
    }

    /// Resolves all canonical Bug / Feature IDs associated with `task_id` by traversing
    /// `task -> ticket -> bug_ids`, `ticket.linked_task_id`, `bug.linked_ticket_ids`, and
    /// parent task ancestry (up to 8 hops).
    pub fn resolve_bug_ids_for_task(&self, task_id: &str) -> Vec<String> {
        let mut collected_tasks: Vec<String> = Vec::new();
        let mut collected_tickets: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut bug_ids: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        {
            let st = self.read_state();
            let mut cur_id = Some(task_id.trim().to_string());
            for _ in 0..8 {
                let Some(tid) = cur_id.take().filter(|s| !s.is_empty()) else {
                    break;
                };
                if collected_tasks.contains(&tid) {
                    break;
                }
                collected_tasks.push(tid.clone());
                let snap_opt = st
                    .tasks
                    .get(&tid)
                    .cloned()
                    .or_else(|| self.store.rebuild_task_snapshot(&tid));
                if let Some(snap) = snap_opt {
                    for bid in &snap.bug_ids {
                        let clean = bid.trim();
                        if !clean.is_empty() && seen.insert(clean.to_ascii_lowercase()) {
                            bug_ids.push(clean.to_string());
                        }
                    }
                    if let Some(ref tkid) = snap.ticket_id {
                        let clean = tkid.trim();
                        if !clean.is_empty() {
                            collected_tickets.insert(clean.to_string());
                        }
                    }
                    cur_id = snap.parent_task_id.clone();
                } else {
                    break;
                }
            }
        }
        let tickets = self.list_structured_tickets(None);
        for tk in &tickets {
            let task_matched = tk
                .linked_task_id
                .as_deref()
                .map(|lt| collected_tasks.iter().any(|t| t == lt))
                .unwrap_or(false)
                || tk
                    .from_task_id
                    .as_deref()
                    .map(|ft| collected_tasks.iter().any(|t| t == ft))
                    .unwrap_or(false);
            if task_matched {
                collected_tickets.insert(tk.ticket_id.clone());
            }
            if task_matched || collected_tickets.contains(&tk.ticket_id) {
                for bid in &tk.bug_ids {
                    let clean = bid.trim();
                    if !clean.is_empty() && seen.insert(clean.to_ascii_lowercase()) {
                        bug_ids.push(clean.to_string());
                    }
                }
            }
        }
        if !collected_tickets.is_empty() {
            for b in self.list_bugs_raw(None, None, true) {
                if b.linked_ticket_ids
                    .iter()
                    .any(|tid| collected_tickets.contains(tid))
                    && seen.insert(b.bug_id.to_ascii_lowercase())
                {
                    bug_ids.push(b.bug_id);
                }
            }
        }
        bug_ids
    }

    /// Spawn an independent read-only Deep Audit (`SubagentRole::Auditor`) for a completed Task.
    /// When the task is linked to a Bug / Feature, anchors the review directly on that Bug / Feature;
    /// otherwise runs a standalone task review explicitly marking the missing Bug / Feature anchor.
    pub fn create_task_audit(
        self: &std::sync::Arc<Self>,
        task_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let linked_bugs = self.resolve_bug_ids_for_task(task_id);
        if let Some(primary_bug_id) = linked_bugs.first() {
            let mut merged_focus = format!("来源已完成任务：{task_id}");
            if linked_bugs.len() > 1 {
                merged_focus.push_str(&format!(
                    "；同任务还关联：{}",
                    linked_bugs[1..].join(", ")
                ));
            }
            if let Some(extra) = focus.map(str::trim).filter(|s| !s.is_empty()) {
                merged_focus.push_str(&format!("\n{extra}"));
            }
            if let Ok(task) = self.create_bug_review_task(primary_bug_id, Some(&merged_focus)) {
                return Ok(task);
            }
        }

        let Some(target) = self.get_task(task_id) else {
            return Err(KernelError::Invalid(format!("未找到目标任务 {task_id}")));
        };
        let snap = &target.snapshot;
        let project_id = snap.project_id.clone();
        let audit_agent_key = Self::resolve_auditor_agent_key(project_id.as_deref());
        let summary_text = snap
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
            .unwrap_or("（无交付摘要）");
        let changed_files: Vec<String> = snap
            .checkpoint
            .as_ref()
            .and_then(|c| c.compressed.as_ref())
            .map(|comp| comp.file_changes.iter().map(|f| f.path.clone()).take(24).collect())
            .unwrap_or_default();
        let files_block = if changed_files.is_empty() {
            "（Checkpoint 未列出具体变更文件，请结合 git log / git diff / task.inspect 自行核查）".to_string()
        } else {
            changed_files.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n")
        };
        let extra_focus = Self::format_opt_focus(focus, "\n\n## 用户补充审计关注点\n");
        let clean_title: String = snap.title.chars().take(72).collect();
        let audit_title = format!("[独立 Review · 无关联 Bug/Feature] {clean_title}");
        let directive = format!(
            "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已完成任务进行严格、基于真实代码与运行证据的深度审查（严禁修改生产代码）。\n\n\
## 锚点说明（无关联 Bug / Feature）\n\
- 该任务未关联任何 Bug 或 Feature 记录，本次独立按该任务自身的交付目标、摘要与代码变更进行 Review。\n\
- 若该任务属于开发/修复/调试类工作（coding / develop / debug / feature）却未挂接 Bug 或 Feature，请在报告中明确指出以便验收把关。\n\n\
## 被审计任务信息\n\
- 任务 ID：{task_id}\n\
- 标题：{title}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始任务描述：\n{orig_directive}\n\n\
- 交付摘要：\n{summary}\n\n\
- 记录的变更文件：\n{files_block}{extra_focus}\n\n\
## 必查审计维度（逐项给出真实文件:行号或命令实测证据）\n\
1. 架构符合度：是否符合本项目的架构边界、唯一 owner、分层收口与「骨架 + 算子 + 配置」原则。\n\
2. 硬编码与补丁排查：是否存在硬编码、魔法字符串、临时兜底、静默吞错或绕过式补丁。\n\
3. 真实完成度核验：对照原始任务描述与源码/git 证据核实是否真实完成。\n\
4. 潜在风险评估：给出明确结论（通过 / 有风险需关注 / 必须返工）与最小修复建议。\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
            task_id = snap.task_id,
            title = snap.title,
            proj = project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
            cwd = snap.workspace_cwd.as_deref().unwrap_or("（未指定）"),
            orig_directive = snap.directive.chars().take(2400).collect::<String>(),
            summary = summary_text.chars().take(1600).collect::<String>(),
            files_block = files_block,
            extra_focus = extra_focus,
        );
        self.spawn_deep_audit_task(
            Some(Self::new_audit_task_id()),
            audit_title,
            directive,
            project_id,
            None,
            snap.workspace_cwd.clone(),
            audit_agent_key,
        )
    }

    /// Batch independent Review for completed Board tasks:
    /// - Tasks linked to a Bug/Feature are grouped & deduplicated by `bug_id` and reviewed via
    ///   `create_bug_review_task` (anchored on the Bug/Feature ledger record).
    /// - Tasks with NO linked Bug/Feature are listed separately in `unlinkedTasks` and reviewed
    ///   individually via `create_task_audit` with an explicit unlinked banner.
    pub fn batch_review_completed_tasks(
        self: &std::sync::Arc<Self>,
        task_ids: &[String],
        focus: Option<&str>,
    ) -> Result<Value, KernelError> {
        let mut clean_ids: Vec<String> = Vec::new();
        let mut seen_tids: std::collections::HashSet<String> = std::collections::HashSet::new();
        for raw in task_ids {
            let tid = raw.trim();
            if !tid.is_empty() && seen_tids.insert(tid.to_string()) {
                clean_ids.push(tid.to_string());
            }
        }
        if clean_ids.is_empty() {
            return Err(KernelError::Invalid("请至少选择一项已完成任务".into()));
        }

        let mut bug_groups: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let mut unlinked_ids: Vec<String> = Vec::new();
        for tid in &clean_ids {
            let linked = self.resolve_bug_ids_for_task(tid);
            if linked.is_empty() {
                unlinked_ids.push(tid.clone());
            } else {
                for bid in linked {
                    bug_groups.entry(bid).or_default().push(tid.clone());
                }
            }
        }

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
                Ok(review_task) => {
                    bug_anchored.push(json!({
                        "bugId": bid,
                        "kind": bug_meta.as_ref().map(|b| b.kind.clone()),
                        "title": bug_meta.as_ref().map(|b| b.title.clone()).unwrap_or_else(|| bid.clone()),
                        "taskIds": source_tids,
                        "reviewTaskId": review_task.snapshot.task_id,
                    }));
                }
                Err(e) => {
                    errors.push(json!({ "target": bid, "error": e.to_string() }));
                }
            }
        }

        for tid in unlinked_ids {
            let title = self
                .get_task(&tid)
                .map(|t| t.snapshot.title)
                .unwrap_or_else(|| tid.clone());
            match self.create_task_audit(&tid, focus) {
                Ok(review_task) => {
                    unlinked_tasks.push(json!({
                        "taskId": tid,
                        "title": title,
                        "reviewTaskId": review_task.snapshot.task_id,
                    }));
                }
                Err(e) => {
                    errors.push(json!({ "target": tid, "error": e.to_string() }));
                }
            }
        }

        let dispatched_count = bug_anchored.len() + unlinked_tasks.len();
        Ok(json!({
            "ok": true,
            "dispatchedCount": dispatched_count,
            "failedCount": errors.len(),
            "bugAnchored": bug_anchored,
            "unlinkedTasks": unlinked_tasks,
            "errors": errors,
        }))
    }

    /// Spawn an independent read-only Deep Audit (`SubagentRole::Auditor`) for a Ticket.
    pub fn create_ticket_audit(
        self: &std::sync::Arc<Self>,
        ticket_id: &str,
        focus: Option<&str>,
    ) -> Result<crate::ProjectedTask, KernelError> {
        let Some(ticket) = self
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == ticket_id)
        else {
            return Err(KernelError::Invalid(format!("未找到目标 Ticket {ticket_id}")));
        };
        if let Some(existing) = self
            .list_tasks(None)
            .into_iter()
            .find(|t| t.snapshot.ticket_id.as_deref() == Some(ticket_id))
        {
            return self.create_task_audit(&existing.snapshot.task_id, focus);
        }
        let project_id = ticket.project_id.clone();
        let workspace_cwd = if !project_id.trim().is_empty() {
            self.find_project_cwd(&project_id)
        } else {
            None
        };
        let audit_agent_key = Self::resolve_auditor_agent_key(Some(&project_id));
        let extra_focus = Self::format_opt_focus(focus, "\n\n## 用户补充审计关注点\n");
        let clean_title: String = ticket.title.chars().take(72).collect();
        let audit_title = format!("[深度审计] [{ticket_id}] {clean_title}");
        let directive = format!(
            "你是独立的只读深度审计 Agent（Auditor），请使用独立视角对已结案协作单及其代码交付进行严格审查（严禁修改生产代码）。\n\n\
## 被审计 Ticket 信息\n\
- Ticket ID：{ticket_id}\n\
- 标题：{title}\n\
- 状态：{status}\n\
- 项目 ID：{proj}\n\
- 工作目录：{cwd}\n\
- 原始需求描述：\n{desc}\n\n\
- 结案 / 交付摘要：\n{resolution}{extra_focus}\n\n\
完成后直接通过 `turn.end(outcome=\"succeeded\", summary=\"...\")` 输出结构化中文审计报告。",
            ticket_id = ticket.ticket_id,
            title = ticket.title,
            status = format!("{:?}", ticket.status),
            proj = if project_id.is_empty() {
                DEFAULT_GLOBAL_PROJECT_ID
            } else {
                project_id.as_str()
            },
            cwd = workspace_cwd.as_deref().unwrap_or("（未指定）"),
            desc = ticket.description.chars().take(2400).collect::<String>(),
            resolution = ticket
                .resolution
                .as_deref()
                .unwrap_or("（无结案摘要）")
                .chars()
                .take(2000)
                .collect::<String>(),
            extra_focus = extra_focus,
        );
        self.spawn_deep_audit_task(
            Some(Self::new_audit_task_id()),
            audit_title,
            directive,
            (!project_id.is_empty()).then_some(project_id),
            Some(ticket.ticket_id.clone()),
            workspace_cwd,
            audit_agent_key,
        )
    }

    /// Bounce a completed Audit task back to its project's Explicit Agent / CEO for rework.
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
        let project_id = snap.project_id.clone();
        let proj_str = project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let owner_agent_key = ha_types::agent_key_for_project(
            proj_str,
            ha_types::ConsoleAgentRole::Explicit,
        );
        let linked_bugs = self.resolve_bug_ids_for_task(audit_task_id);
        for bid in &linked_bugs {
            if let Some(b) = self.get_bug(bid) {
                if b.status.is_closed_like() {
                    let _ = self.reopen_bug(
                        &b.bug_id,
                        &format!("深度审计任务 {audit_task_id} 打回整改"),
                        None,
                        Some("auditor"),
                        "user",
                    );
                }
            }
        }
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
        let bug_anchor_line = if linked_bugs.is_empty() {
            "（原任务未挂接 Bug/Feature，整改派发给隐式 Agent 前请先调用 bug.search / bug.create 建立有效单号并传入 bugIds）".to_string()
        } else {
            format!("关联单号（已确保处于活跃态，可直接作为 bugIds 派发）：{}", linked_bugs.join(", "))
        };
        let audit_report = snap
            .checkpoint
            .as_ref()
            .map(|c| c.summary.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (!snap.output.trim().is_empty()).then_some(snap.output.as_str()))
            .unwrap_or("（审计任务未生成摘要，请查看原审计会话详情）");
        let user_note = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("\n\n## 用户补充打回意见\n{s}"))
            .unwrap_or_default();
        let clean_title: String = snap.title.chars().take(68).collect();
        let rework_title = format!("[审计打回整改] {clean_title}");
        let directive = format!(
            "用户已审阅独立深度审计报告（审计任务 `{audit_id}`），决定将任务打回项目负责人继续整改。\n\n\
## 原审计任务标题\n{orig_title}\n- {bug_anchor_line}\n\n\
## 独立深度审计结论与意见\n{report}{user_note}\n\n\
## 整改要求\n\
1. 作为项目负责人，请立即逐条核查上述审计发现；\n\
2. 携带有效 `bugIds` 调用 `task.create(taskKind=\"debug\"|\"dev\", bugIds=[...])` 派发具体修复任务给隐式编排与 worker，在独占 worktree 中完成根因修复与真实入口验证；\n\
3. 通过独立复核并按项目标准流程完成 commit / push 后，再回报用户并关闭本整改任务。",
            audit_id = snap.task_id,
            orig_title = snap.title,
            bug_anchor_line = bug_anchor_line,
            report = audit_report.chars().take(4000).collect::<String>(),
            user_note = user_note,
        );
        // Do NOT stamp unlinked `TaskKind::Coding` onto the shared Explicit control-plane session,
        // which previously poisoned child dispatches with `TicketBindingSource::None -> HA-ERR-GATE-002`.
        self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: rework_title,
                directive,
                project_id,
                ticket_id: active_ticket_id,
                agent_key: Some(owner_agent_key),
                workspace_cwd: snap.workspace_cwd.clone(),
                creator_id: Some("user".to_string()),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )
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
        let _ = ha_store::mutate_json_document(
            &self.auto_dispatch_state_path(),
            |map: &mut BTreeMap<String, AutoDispatchProjectState>| (f(map), ()),
        );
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

    /// Clears the persisted auto-dispatch cooldown for a project.
    pub fn clear_auto_dispatch_cooldown(&self, proj_id: &str) {
        self.mutate_auto_dispatch_state(|map| map.remove(proj_id).is_some());
    }

    fn effective_dispatch_pool_health_tier(
        &self,
    ) -> ha_operators::provider_health_op::ProviderPoolHealthTier {
        let global_pool_tier = self.provider_pool_health_tier();
        if global_pool_tier == ha_operators::provider_health_op::ProviderPoolHealthTier::Outage {
            ha_operators::provider_health_op::ProviderPoolHealthTier::Outage
        } else {
            self.role_health_tier("explicit")
        }
    }

    /// Single Source of Truth evaluating a project's auto-dispatch gate state via `BUG_DISPATCH_GATE_TABLE`.
    /// Shared by both `get_auto_dispatch_status_map` (UI) and `evaluate_project_automations` (form trigger)
    /// so UI status and execution gate never diverge.
    fn compute_project_dispatch_gate(
        proj: &crate::ProjectNode,
        pool_tier: ha_operators::provider_health_op::ProviderPoolHealthTier,
        in_progress: usize,
        open_count: usize,
        pending_triage: usize,
        dispatch_cooldown_env: Option<u64>,
        last_rec: Option<&AutoDispatchProjectState>,
        now_ms: i64,
    ) -> (&'static str, String, usize, u64, u64, Option<i64>) {
        let _ = pool_tier;
        let effective_target = proj.auto_dispatch_idle_threshold;
        let cooldown_secs = dispatch_cooldown_env.unwrap_or(proj.auto_dispatch_cooldown_secs);
        // Persisted across daemon restarts: wall-clock elapsed seconds since `last_dispatched_at_ms`
        // so restarting the daemon NEVER resets cooldown or re-fires duplicate dispatches.
        let cooldown_remaining_secs = last_rec
            .map(|rec| {
                let elapsed_secs = ((now_ms - rec.last_dispatched_at_ms).max(0) / 1000) as u64;
                cooldown_secs.saturating_sub(elapsed_secs)
            })
            .unwrap_or(0);
        let next_eligible_at_ms = if cooldown_remaining_secs > 0 {
            Some(now_ms + (cooldown_remaining_secs as i64) * 1000)
        } else {
            None
        };

        let (phase_enum, label) = ha_operators::fsm::evaluate_bug_dispatch_gate(
            &ha_operators::fsm::BugDispatchGateFacts {
                enabled: proj.auto_dispatch_bugs_enabled,
                in_progress,
                effective_target,
                pending_triage,
                open_count,
                cooldown_remaining_secs,
            },
        );
        (
            phase_enum.as_str(),
            label,
            effective_target,
            cooldown_secs,
            cooldown_remaining_secs,
            next_eligible_at_ms,
        )
    }

    /// Returns live per-project auto-dispatch status (in-progress count, target, backpressure gate,
    /// provider health tier, and human-readable status label) for immediate UI visibility.
    pub fn get_auto_dispatch_status_map(&self) -> Value {
        let pool_tier = self.effective_dispatch_pool_health_tier();
        let pool_tier_str = match pool_tier {
            ha_operators::provider_health_op::ProviderPoolHealthTier::Healthy => "healthy",
            ha_operators::provider_health_op::ProviderPoolHealthTier::Degraded => "degraded",
            ha_operators::provider_health_op::ProviderPoolHealthTier::Outage => "outage",
        };
        let dispatch_cooldown_env = std::env::var("HA_AUTO_DISPATCH_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());
        let projects: Vec<crate::ProjectNode> = {
            let st = self.read_state();
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .cloned()
                .collect()
        };
        let all_active_bugs = self.list_bugs(None, None, false);
        let all_tickets = self.list_structured_tickets(None);
        let in_flight_ticket_ids = self.compute_in_flight_ticket_ids(&all_tickets);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let persisted_map = self.load_auto_dispatch_state();
        let mut out = serde_json::Map::new();
        for proj in projects {
            let mut in_progress = 0usize;
            let mut open_count = 0usize;
            for b in &all_active_bugs {
                if b.project_id == proj.id {
                    match b.status {
                        BugStatus::InProgress => in_progress += 1,
                        BugStatus::Open | BugStatus::Reopened => open_count += 1,
                        _ => {}
                    }
                }
            }
            // Pure memory truth: only count untriaged Open tickets that are ACTUALLY in-flight
            // (i.e. target project's Explicit Main Session is genuinely Running/Queued right now).
            let pending_triage = all_tickets
                .iter()
                .filter(|t| {
                    t.project_id == proj.id
                        && t.status == ha_types::TicketStatus::Open
                        && t.linked_task_id.as_deref().map(str::trim).unwrap_or("").is_empty()
                        && in_flight_ticket_ids.contains(&t.ticket_id)
                })
                .count();
            let rec = persisted_map.get(&proj.id);
            let (phase, label, effective_target, cooldown_secs, cooldown_remaining_secs, next_eligible_at_ms) =
                Self::compute_project_dispatch_gate(
                    &proj,
                    pool_tier,
                    in_progress,
                    open_count,
                    pending_triage,
                    dispatch_cooldown_env,
                    rec,
                    now_ms,
                );
            let last_dispatched_at_ms = rec.map(|r| r.last_dispatched_at_ms);
            let last_dispatched_count = rec.map(|r| r.last_dispatched_count).unwrap_or(0);

            out.insert(
                proj.id.clone(),
                json!({
                    "enabled": proj.auto_dispatch_bugs_enabled,
                    "inProgressCount": in_progress,
                    "openCount": open_count,
                    "pendingTriageCount": pending_triage,
                    "configuredThreshold": proj.auto_dispatch_idle_threshold,
                    "effectiveThreshold": effective_target,
                    "cooldownSecs": cooldown_secs,
                    "cooldownRemainingSecs": cooldown_remaining_secs,
                    "nextEligibleAtMs": next_eligible_at_ms,
                    "lastDispatchedAtMs": last_dispatched_at_ms,
                    "lastDispatchedCount": last_dispatched_count,
                    "poolHealthTier": pool_tier_str,
                    "phase": phase,
                    "label": label,
                }),
            );
        }
        Value::Object(out)
    }

    /// Evaluates per-project automation switches (`autoAuditEnabled` and `autoDispatchBugsEnabled`).
    /// Both switches default to `false` (OFF), so projects without explicit opt-in are skipped.
    pub fn evaluate_project_automations(self: &std::sync::Arc<Self>) -> Value {
        if self.is_restarting_freeze() {
            return json!({ "ok": true, "evaluated": 0, "skipped": "restarting_freeze", "auditsTriggered": [], "bugsDispatched": [] });
        }
        use std::time::{Duration, Instant};

        let cooldown_secs = std::env::var("HA_AUTO_AUDIT_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1800);
        let dispatch_cooldown_env = std::env::var("HA_AUTO_DISPATCH_COOLDOWN_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());

        // Snapshot projects with at least one automation switch explicitly enabled.
        let enabled_projects: Vec<crate::ProjectNode> = {
            let st = self.read_state();
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .filter(|p| p.auto_audit_enabled || p.auto_dispatch_bugs_enabled)
                .cloned()
                .collect()
        };
        if enabled_projects.is_empty() {
            return json!({ "ok": true, "evaluated": 0, "auditsTriggered": [], "bugsDispatched": [] });
        }

        // Never auto-freeze auto-audit or auto-dispatch based on provider health;
        // real inference outcomes naturally drive observability in the 10-minute rolling window.
        let mut audits_triggered: Vec<Value> = Vec::new();
        let mut bugs_dispatched: Vec<Value> = Vec::new();
        let mut dispatch_errors: Vec<Value> = Vec::new();

        for proj in enabled_projects {
            if self.is_project_paused(&proj.id) {
                continue;
            }
            // 1. Auto-Audit
            if proj.auto_audit_enabled {
                let active_bug_count = self
                    .list_bugs(Some(&proj.id), Some(BugKind::Bug), false)
                    .len();
                let has_live_audit = {
                    let st = self.read_state();
                    st.tasks.values().any(|t| {
                        !t.archived
                            && t.stage != Some(ha_types::TaskStage::Closed)
                            && !t.status.is_terminal()
                            && t.project_id.as_deref() == Some(proj.id.as_str())
                            && t.is_deep_audit()
                    })
                };
                let within_cooldown = {
                    let map = self
                        .last_auto_audit
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    map.get(&proj.id)
                        .map(|t| t.elapsed() < Duration::from_secs(cooldown_secs))
                        .unwrap_or(false)
                };
                if active_bug_count <= proj.auto_audit_bug_threshold
                    && !has_live_audit
                    && !within_cooldown
                {
                    let title = format!("{} 框架架构与功能合规自动审计", proj.name);
                    let directive = format!(
                        "你是项目「{}」（{}）的独立只读审计员（触发原因：当前活跃 Bug 数为 {}，已低于/等于自动审计阈值 {}）。\n\
                         请对本项目执行框架架构合规性审计与核心功能缺陷审计：\n\
                         1. 检查是否违反项目 AGENTS.md 硬红线、唯一 owner、分层收口、状态机不变量及控制面/业务面隔离；\n\
                         2. 检查核心功能路径是否存在真实 Bug、竞态、静默吞错或资源泄漏；\n\
                         3. 对每项有源码/日志实证确认的违规或缺陷，直接调用 `bug.create`（projectId=\"{}\"）入账登记，严禁猜测或空报；\n\
                         4. 仅做只读排查与建单，不直接改代码，最后通过 `turn.end` 汇总本轮审计结论。",
                        proj.name, proj.id, active_bug_count, proj.auto_audit_bug_threshold, proj.id
                    );
                    let pid = ha_types::canonical_project_id(&proj.id).to_string();
                    let resolved_cwd = (!proj.cwd.trim().is_empty())
                        .then(|| proj.cwd.trim().to_string())
                        .or_else(|| self.find_project_cwd(&pid));
                    if let Ok(first) = self.spawn_deep_audit_task(
                        Some(Self::new_audit_task_id()),
                        format!("[深度审计] {title}"),
                        directive,
                        Some(pid),
                        None,
                        resolved_cwd,
                        Self::resolve_auditor_agent_key(Some(&proj.id)),
                    ) {
                        self.last_auto_audit
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(proj.id.clone(), Instant::now());
                        audits_triggered.push(json!({
                            "projectId": proj.id,
                            "taskId": first.snapshot.task_id,
                            "activeBugs": active_bug_count,
                            "threshold": proj.auto_audit_bug_threshold,
                        }));
                    }
                }
            }

            // 2. Auto-Dispatch Bugs: driven strictly by `compute_project_dispatch_gate` (same gate as UI).
            if proj.auto_dispatch_bugs_enabled {
                let proj_bugs = self.list_bugs(Some(&proj.id), None, false);
                let in_progress_count = proj_bugs
                    .iter()
                    .filter(|b| b.status == BugStatus::InProgress)
                    .count();
                let open_count = proj_bugs
                    .iter()
                    .filter(|b| ha_operators::fsm::is_bug_op_enabled(b.status, ha_operators::fsm::BugOp::StartProgress))
                    .count();
                let proj_tickets = self.list_structured_tickets(Some(&proj.id));
                let in_flight_ids = self.compute_in_flight_ticket_ids(&proj_tickets);
                let pending_triage = proj_tickets
                    .iter()
                    .filter(|t| {
                        t.status == ha_types::TicketStatus::Open
                            && t.linked_task_id.as_deref().map(str::trim).unwrap_or("").is_empty()
                            && in_flight_ids.contains(&t.ticket_id)
                    })
                    .count();
                let dispatch_tier = self.effective_dispatch_pool_health_tier();
                let now_ms = chrono::Utc::now().timestamp_millis();
                let persisted_map = self.load_auto_dispatch_state();
                let (phase, _, target_in_progress, dispatch_cooldown_secs, _, _) =
                    Self::compute_project_dispatch_gate(
                        &proj,
                        dispatch_tier,
                        in_progress_count,
                        open_count,
                        pending_triage,
                        dispatch_cooldown_env,
                        persisted_map.get(&proj.id),
                        now_ms,
                    );
                if phase == ha_operators::fsm::BugDispatchGatePhase::Ready.as_str()
                    && in_progress_count < target_in_progress
                {
                    let slots = target_in_progress - in_progress_count;
                    // Priority 1: resume Bugs that ALREADY have an unclosed persistent Ticket
                    // (`Open` | `Triaged` | `InProgress`) so restarts continue existing Tickets
                    // instead of minting new ones.
                    // Priority 2: only fill remaining slots with Open/Reopened Bugs that have no active Ticket.
                    let active_ticket_bug_ids: std::collections::HashSet<String> = proj_tickets
                        .iter()
                        .filter(|t| !ha_operators::fsm::is_ticket_terminal(t.status))
                        .flat_map(|t| t.bug_ids.iter().map(|b| b.to_ascii_lowercase()))
                        .collect();
                    let open_bugs: Vec<&BugRecord> = proj_bugs
                        .iter()
                        .filter(|b| ha_operators::fsm::is_bug_op_enabled(b.status, ha_operators::fsm::BugOp::StartProgress))
                        .collect();
                    let mut candidate_ids: Vec<String> = Vec::with_capacity(slots);
                    for b in &open_bugs {
                        if candidate_ids.len() >= slots {
                            break;
                        }
                        if active_ticket_bug_ids.contains(&b.bug_id.to_ascii_lowercase()) {
                            candidate_ids.push(b.bug_id.clone());
                        }
                    }
                    for b in &open_bugs {
                        if candidate_ids.len() >= slots {
                            break;
                        }
                        if !active_ticket_bug_ids.contains(&b.bug_id.to_ascii_lowercase()) {
                            candidate_ids.push(b.bug_id.clone());
                        }
                    }
                    if !candidate_ids.is_empty() {
                        match self.dispatch_bugs_to_implicit(&candidate_ids, "auto-dispatch") {
                          Ok(res) => {
                            if res["errorCount"].as_u64().unwrap_or(0) > 0 {
                                dispatch_errors.push(json!({"projectId": proj.id, "errors": res["errors"]}));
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
                            self.record_auto_dispatch_state(
                                &proj.id,
                                now_ms,
                                accepted_count,
                                ticket_ids,
                            );
                            bugs_dispatched.push(json!({
                                "projectId": proj.id,
                                "bugIds": candidate_ids,
                                "inProgressBugs": in_progress_count,
                                "targetInProgress": target_in_progress,
                                "cooldownSecs": dispatch_cooldown_secs,
                                "result": res,
                            }));
                          }
                          Err(error) => dispatch_errors.push(json!({"projectId": proj.id, "error": error.to_string()})),
                        }
                    }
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

        let hits = rt.search_bugs(Some(&proj_id), "SSE 重连", Some(BugKind::Bug), true);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].bug_id, bug.bug_id);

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
