use super::*;

impl KernelRuntime {
    pub(crate) fn is_registered_agent(&self, agent_key: &str) -> bool {
        let key = agent_key.trim();
        if key.is_empty() {
            return false;
        }
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut any_registered = false;
        for proj in st
            .workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
        {
            for a in &proj.agents {
                any_registered = true;
                if a.key == key {
                    return true;
                }
            }
        }
        !any_registered
    }

    /// Resolve the registered user-facing Explicit/CEO agent key for a task so that terminal
    /// summaries ALWAYS advance the visible Explicit/CEO session conversation (never falling into
    /// an unregistered orphan key).
    pub(crate) fn resolve_registered_explicit_hub(&self, snap: &TaskSnapshot) -> String {
        let registered_agents: HashSet<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .flat_map(|p| p.agents.iter().map(|a| a.key.clone()))
                .collect()
        };
        let origin = self.resolve_origin_initiator(snap);
        if ha_operators::status_projection_op::is_user_facing_role(
            ConsoleAgentRole::from_agent_key(&origin),
        ) && (registered_agents.is_empty() || registered_agents.contains(&origin))
        {
            return origin;
        }
        if let Some(pid) = snap.project_id.as_deref() {
            let proj_exp = ha_types::default_explicit_agent_for_project(pid);
            if registered_agents.contains(&proj_exp) {
                return proj_exp;
            }
        }
        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Emits a formal conclusion summary into the Explicit/CEO session when a top-level task
    /// (or a task whose parent is already closed/absent) terminates, advancing the session
    /// forward as the Live Zone clears.
    pub(crate) fn emit_explicit_session_summary_if_top_level(&self, task_id: &str, summary: &str) {
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            return;
        }
        let (snap_opt, has_live_parent) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let snap = st.tasks.get(task_id).cloned();
            let live_parent = snap
                .as_ref()
                .and_then(|s| s.parent_task_id.as_deref())
                .and_then(|pid| st.tasks.get(pid))
                .map(|p| {
                    !p.archived
                        && p.stage != Some(TaskStage::Closed)
                        && !ha_operators::status_projection_op::classify_task_status(p.status)
                            .is_parent_terminal_for_review
                })
                .unwrap_or(false);
            (snap, live_parent)
        };
        let Some(snap) = snap_opt else {
            return;
        };
        // Table-driven Session Chat Purity: only direct user-facing Explicit/CEO task conclusions
        // may enter the Explicit/CEO Session chat. Memory Agent audits, internal Ticket/Implicit
        // lifecycles, and subagent tasks NEVER leak into the user's Session conversation.
        let task_owner_key = snap
            .agent_key
            .as_deref()
            .or(snap.current_owner.as_deref())
            .unwrap_or("");
        let task_role = ha_types::ConsoleAgentRole::from_agent_key(task_owner_key);
        let is_internal_ticket_task = snap.ticket_id.is_some()
            || snap.title.starts_with("Ticket [")
            || snap.title.starts_with("[记忆审计:");
        let chat_source = ha_operators::fsm::classify_task_conclusion_chat_source(
            task_role,
            snap.subagent_role.is_some(),
            has_live_parent,
            is_internal_ticket_task,
        );
        if ha_operators::fsm::evaluate_session_chat_visibility(chat_source)
            != ha_operators::fsm::CrossObjectVerdict::Allow
        {
            return;
        }
        let hub = self.resolve_registered_explicit_hub(&snap);
        self.append_task_conclusion_chat(trimmed, &hub, task_id);
    }

    /// Live-Turn Checkpoint + Summary Law:
    /// Every live turn exit MUST increment a checkpoint with a non-empty summary AND advance the
    /// Explicit/CEO session conversation with that summary before the Live Zone clears.
    pub(crate) fn ensure_terminal_checkpoint_and_summary(
        &self,
        task_id: &str,
        outcome: &str,
        summary_opt: Option<&str>,
        process_label: &str,
        file_changes: &[ha_types::FileChangeRecord],
    ) {
        let snap_opt = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .get(task_id)
            .cloned();
        let Some(snap) = snap_opt else {
            return;
        };
        let resolved_summary = summary_opt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                snap.checkpoint
                    .as_ref()
                    .map(|c| c.summary.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                snap.progress_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| format!("任务「{}」已结束（{outcome}）", snap.title));

        let already_has_matching_ckpt = snap
            .checkpoint
            .as_ref()
            .map(|c| {
                c.outcome.eq_ignore_ascii_case(outcome)
                    && !c.summary.trim().is_empty()
                    && (summary_opt.is_none() || c.summary.trim() == resolved_summary)
            })
            .unwrap_or(false);

        if !already_has_matching_ckpt {
            let _ = commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: outcome.to_string(),
                    summary: resolved_summary.clone(),
                    turn_count: snap.turn_count + 1,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: resolved_summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some(process_label.to_string()),
                        result: Some(resolved_summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: file_changes.to_vec(),
                    }),
                    recovery_state: None,
                },
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
        }
        self.emit_explicit_session_summary_if_top_level(task_id, &resolved_summary);
    }

    /// Resolve the registered upward receiver for a completed non-explicit task so summaries
    /// NEVER fall into a black hole when `creator_id == holder` or `creator_id` is an unregistered
    /// orphan agent key. Falls back to the project's registered Explicit agent or `global:ceo`.
    fn resolve_registered_return_target(&self, snap: &TaskSnapshot, holder: &str) -> String {
        let registered_agents: HashSet<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .flat_map(|p| p.agents.iter().map(|a| a.key.clone()))
                .collect()
        };
        let is_valid_receiver = |cand: &str| -> bool {
            let c = cand.trim();
            !c.is_empty() && c != "user" && c != holder && registered_agents.contains(c)
        };

        // 1. Live parent task's agent_key
        if let Some(pid) = snap.parent_task_id.as_deref() {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some(parent) = st.tasks.get(pid) {
                if let Some(ak) = parent.agent_key.as_deref() {
                    if is_valid_receiver(ak) {
                        return ak.to_string();
                    }
                }
            }
        }
        // 2. Canonical Ticket issuer (`from_agent_key`)
        if let Some(tkt_id) = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let tickets = self.list_structured_tickets(None);
            if let Some(rec) = tickets.iter().find(|t| t.ticket_id == tkt_id) {
                if is_valid_receiver(&rec.from_agent_key) {
                    return rec.from_agent_key.clone();
                }
            }
        }
        // 3. Explicit creator_id if registered (or well-formed Explicit/CEO role) and distinct from holder
        if let Some(creator) = snap.creator_id.as_deref() {
            let c = creator.trim();
            let is_explicit_or_ceo = matches!(
                ConsoleAgentRole::from_agent_key(c),
                ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
            );
            if is_valid_receiver(c) || (!c.is_empty() && c != "user" && c != holder && is_explicit_or_ceo) {
                return c.to_string();
            }
        }
        // 4. Root origin initiator (if registered and distinct from holder)
        let origin = self.resolve_origin_initiator(snap);
        if is_valid_receiver(&origin) {
            return origin;
        }
        // 5. Same project's registered Explicit agent
        if let Some(proj_id) = snap.project_id.as_deref() {
            let exp = ha_types::default_explicit_agent_for_project(proj_id);
            if is_valid_receiver(&exp) {
                return exp;
            }
        }
        // 6. Guaranteed top-level fallback: Global CEO (`global:ceo`)
        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Walks `parent_task_id` chain up to find the root task ID for full concurrent dispatch correlation.
    pub fn resolve_root_task_id(&self, task_id: &str) -> String {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut cur = task_id.to_string();
        for _ in 0..16 {
            let Some(parent) = st
                .tasks
                .get(&cur)
                .and_then(|t| t.parent_task_id.as_deref())
                .filter(|p| !p.trim().is_empty() && *p != cur.as_str())
            else {
                break;
            };
            cur = parent.to_string();
        }
        cur
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_dispatch_event(
        &self,
        task_id: &str,
        parent_task_id: Option<&str>,
        ticket_id: Option<&str>,
        actor_agent_key: &str,
        target_agent_key: Option<&str>,
        subagent_role: Option<ha_types::SubagentRole>,
        task_kind: Option<ha_types::TaskKind>,
        action: &str,
        status: &str,
        review_receipt_id: Option<&str>,
        summary: Option<&str>,
    ) {
        let root_task_id = self.resolve_root_task_id(task_id);
        let role_str = subagent_role.map(|r| match r {
            ha_types::SubagentRole::Planner => "planner".to_string(),
            ha_types::SubagentRole::Worker => "worker".to_string(),
            ha_types::SubagentRole::Reviewer => "reviewer".to_string(),
            ha_types::SubagentRole::Auditor => "auditor".to_string(),
        });
        let kind_str = task_kind.map(|k| match k {
            ha_types::TaskKind::Simple => "simple".to_string(),
            ha_types::TaskKind::Fast => "fast".to_string(),
            ha_types::TaskKind::Search => "search".to_string(),
            ha_types::TaskKind::Coding => "coding".to_string(),
            ha_types::TaskKind::Debug => "debug".to_string(),
            ha_types::TaskKind::Work => "work".to_string(),
        });
        let ev = ha_operators::dispatch_log_op::DispatchLogEvent {
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            root_task_id,
            task_id: task_id.to_string(),
            parent_task_id: parent_task_id.map(ToString::to_string),
            ticket_id: ticket_id.map(ToString::to_string),
            actor_agent_key: actor_agent_key.to_string(),
            target_agent_key: target_agent_key.map(ToString::to_string),
            subagent_role: role_str,
            task_kind: kind_str,
            action: action.to_string(),
            status: status.to_string(),
            review_receipt_id: review_receipt_id.map(ToString::to_string),
            summary: summary.map(|s| s.chars().take(240).collect()),
        };
        ha_operators::dispatch_log_op::append_dispatch_event(&self.config.data_root, &ev);
    }

    /// Mints an unforgeable runtime `ReviewReceipt` on BOTH the parent task's journal AND
    /// the authoritative Ticket ledger (`tickets.jsonl`) when an independent `reviewer` finishes.
    pub fn mint_review_receipt_for_parent(
        &self,
        reviewer_snap: &TaskSnapshot,
        reviewer_holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
        report_path: Option<&str>,
    ) -> Option<ha_types::ReviewReceipt> {
        let parent_tid = reviewer_snap.parent_task_id.as_deref()?;
        let receipt = ha_operators::review_op::build_review_receipt(
            reviewer_snap,
            reviewer_holder,
            outcome,
            explicit_verdict,
            summary_note,
            report_path,
        );
        if let Ok(Value::Object(map)) = serde_json::to_value(&receipt) {
            let mut bm = BTreeMap::new();
            for (k, v) in map {
                bm.insert(k, v);
            }
            let _ = self
                .store
                .append(&self.store.journal_path(parent_tid), "review.receipt", bm);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(parent_tid) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(parent_tid.to_string(), rebuilt);
            }
        }
        // Attach the unforgeable ReviewReceipt directly onto the Ticket lineage in `tickets.jsonl`
        // (both the reviewer sub-ticket and the parent/root business Ticket) so anyone inspecting
        // the Ticket sees the exact review sub-ticket, reviewer model, verdict, answer, and `.md` report.
        let parent_ticket_id = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .get(parent_tid)
                .and_then(|t| t.ticket_id.clone())
        };
        if let Some(ref rtkt) = reviewer_snap.ticket_id {
            self.attach_ticket_review_receipt(rtkt, &receipt);
        }
        if let Some(ref ptkt) = parent_ticket_id {
            if Some(ptkt.as_str()) != reviewer_snap.ticket_id.as_deref() {
                self.attach_ticket_review_receipt(ptkt, &receipt);
            }
        }
        self.record_dispatch_event(
            parent_tid,
            None,
            reviewer_snap.ticket_id.as_deref(),
            reviewer_holder,
            None,
            Some(ha_types::SubagentRole::Reviewer),
            reviewer_snap.task_kind,
            "review.receipt",
            &receipt.verdict,
            Some(&receipt.receipt_id),
            Some(summary_note),
        );
        Some(receipt)
    }

    /// Table-driven check (`REVIEW_GATE_POLICY_TABLE`): returns `true` ONLY when task `tid`
    /// genuinely requires an independent Reviewer `.md` report receipt before acceptance/close.
    /// Pure read-only / search / simple / fast tasks and Explicit/CEO roots whose children are
    /// exempt (`fast`/`simple`/`search`) return `false`.
    pub fn task_requires_plan_and_review(&self, tid: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let Some(task) = st.tasks.get(tid) else {
            return false;
        };
        let has_file_changes = |t: &TaskSnapshot| -> bool {
            t.checkpoints.iter().any(|c| {
                c.compressed
                    .as_ref()
                    .map(|cm| !cm.file_changes.is_empty())
                    .unwrap_or(false)
            })
        };
        let role = task
            .agent_key
            .as_deref()
            .map(ConsoleAgentRole::from_agent_key)
            .unwrap_or(ConsoleAgentRole::Implicit);
        let is_explicit_or_ceo_root = task.parent_task_id.is_none()
            && matches!(role, ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo);
        let skips_gate_by_kind = task
            .task_kind
            .map(|k| k.skips_plan_and_review_gate())
            .unwrap_or(false);
        let requires_gate_by_kind = task
            .task_kind
            .map(|k| k.requires_plan_and_review())
            .unwrap_or(false);
        let has_own_write_scope_or_file_changes =
            !task.write_scope.is_empty() || has_file_changes(task);
        let has_non_exempt_engineering_child = st.tasks.values().any(|child| {
            if child.archived || child.parent_task_id.as_deref() != Some(tid) {
                return false;
            }
            // A write-scoped Worker always delivers engineering changes: its auto-derived
            // lightweight kind (e.g. from a minted `task`/`subticket` carrier) must not exempt
            // the parent from the independent Review gate.
            if child.subagent_role == Some(ha_types::SubagentRole::Worker)
                && !child.write_scope.is_empty()
            {
                return true;
            }
            if child
                .task_kind
                .map(|k| k.skips_plan_and_review_gate())
                .unwrap_or(false)
            {
                return false;
            }
            child
                .task_kind
                .map(|k| k.requires_plan_and_review())
                .unwrap_or(false)
                || (child.subagent_role == Some(ha_types::SubagentRole::Worker)
                    && !child.write_scope.is_empty())
                || (child.subagent_role.is_none() && has_file_changes(child))
        });

        ha_operators::review_op::evaluate_review_gate_requirement(
            ha_operators::review_op::ReviewGateFacts {
                skips_gate_by_kind,
                requires_gate_by_kind,
                is_explicit_or_ceo_root,
                has_own_write_scope_or_file_changes,
                has_non_exempt_engineering_child,
            },
        ) == ha_operators::review_op::ReviewGateRequirement::RequireStandaloneMdReview
    }

    /// Enforces the runtime-minted `ReviewReceipt` gate before returning/closing a coding/debug task.
    /// Returns `Ok(Some(receipt))` when a valid `verdict == "ok"` receipt exists, `Ok(None)` when
    /// the task is non-coding/search or when an independent reviewer exhausted all providers (3-tier fallback),
    /// or `Err(reason)` when blocked.
    pub fn check_review_receipt_gate(&self, tid: &str) -> Result<Option<ha_types::ReviewReceipt>, String> {
        if !self.task_requires_plan_and_review(tid) {
            return Ok(None);
        }
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let Some(task) = st.tasks.get(tid) else {
            return Ok(None);
        };
        // Only enforce on root Implicit orchestrator tasks (not on leaf planner/worker/reviewer
        // subagents, nor on nested child tasks whose parent is already an `:implicit` orchestrator
        // owning the unified ReviewReceipt gate for the subtree).
        if task.subagent_role.is_some() {
            return Ok(None);
        }
        if let Some(pid) = task.parent_task_id.as_deref() {
            if let Some(parent) = st.tasks.get(pid) {
                let parent_is_implicit = parent
                    .agent_key
                    .as_deref()
                    .map(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                    .unwrap_or(false);
                if parent_is_implicit {
                    return Ok(None);
                }
            }
        }
        let rejected_rounds = task
            .review_receipts
            .iter()
            .filter(|r| r.verdict != "ok")
            .count();
        let verify_receipt = |rec: &ha_types::ReviewReceipt| -> Result<ha_types::ReviewReceipt, String> {
            if rec.verdict != "ok" {
                let report_hint = rec
                    .report_path
                    .as_deref()
                    .map(|p| format!("（独立审查报告：`{p}`）"))
                    .unwrap_or_default();
                if rejected_rounds >= ha_types::MAX_REVIEW_REJECT_ROUNDS {
                    return Err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                        &format!(
                            "[ERP 验收门禁拒绝] 当前阶段：审查已累计打回 {rejected_rounds} 轮（已达 {} 轮熔断上限，禁止继续重派 Reviewer / Worker）。最新独立 Review（{} / {}）结论为 `{}`{}，未通过审查严禁标记为已解决。\n可选下一步：\n1. 调用 `turn.end(outcome=\"failed\", summary=\"...\")` 或 `ask.agent(question=\"...\")` 将核心分歧与最小可行方案交回显式 Agent / CEO 裁决；\n2. 若确认工单作废或无法继续，调用 `ticket.reject(reason=\"...\")` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                            ha_types::MAX_REVIEW_REJECT_ROUNDS,
                            rec.receipt_id,
                            rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                            rec.verdict,
                            report_hint
                        ),
                    ));
                }
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                    &format!(
                        "[ERP 验收门禁拒绝] 当前阶段：审查打回待返工。最新独立 Review（{} / {}）结论为 `{}`{}，尚未通过。\n可选下一步：\n1. 按审查报告逐项修复问题并验证后，重新派发 `task.create(subagentRole=\"reviewer\")` 生成新的独立 `.md` 报告并取得 `verdict=\"ok\"`；\n2. 若连续 2 轮未收敛或确认无法继续，使用 `ticket.reject(reason=\"...\")` 或 `turn.end(outcome=\"failed\", ...)` 退回派发者。\n（详见内置 Skill `internal-collaboration-ticket`）",
                        rec.receipt_id,
                        rec.review_ticket_id.as_deref().unwrap_or(&rec.reviewer_task_id),
                        rec.verdict,
                        report_hint
                    ),
                ));
            }
            let Some(rp) = rec.report_path.as_deref() else {
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                    &format!(
                        "[ERP 验收门禁拒绝] 审查回执 `{}` 缺少独立 `.md` 报告路径 `reportPath`（严禁内联文本代替报告）。\n可选下一步：\n1. 派发独立只读 Reviewer `task.create(subagentRole=\"reviewer\")`，由 Reviewer 调用 `review.write_report` 生成独立 `.md` 报告并 `turn.end(outcome=\"succeeded\", verdict=\"ok\", reportPath=\"...\")` 后重新交付；\n2. 若本单已过时/重复，改用 `ticket.reject(reason=\"...\")`。\n（详见内置 Skill `internal-collaboration-ticket`）",
                        rec.receipt_id
                    ),
                ));
            };
            ha_operators::review_op::validate_review_report_file(rp).map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                    &format!(
                        "[ERP 验收门禁拒绝] 审查回执 `{}` 的独立 `.md` 报告校验失败：{e}\n请重新派发独立 Reviewer 调用 `review.write_report` 生成有效 `.md` 报告并签发回执。",
                        rec.receipt_id
                    ),
                )
            })?;
            Ok(rec.clone())
        };
        // 1) Check LATEST ReviewReceipt on the task itself (a newer `"rejected"` invalidates stale `"ok"`).
        if let Some(latest) = task.review_receipts.last() {
            return verify_receipt(latest).map(Some);
        }
        // 2) For Explicit/CEO closing a parent task: verify ALL direct coding/debug/work child Implicit tasks
        //    have their LATEST ReviewReceipt == `"ok"` WITH a verified standalone `.md` report.
        let coding_children: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|c| {
                !c.archived
                    && c.parent_task_id.as_deref() == Some(tid)
                    && c.subagent_role.is_none()
                    && c.task_kind.map(|k| k.requires_plan_and_review()).unwrap_or(false)
            })
            .collect();
        if !coding_children.is_empty() {
            let mut last_verified: Option<ha_types::ReviewReceipt> = None;
            for child in &coding_children {
                let Some(latest_child_rev) = child.review_receipts.last() else {
                    return Err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
                        &format!(
                            "[ERP 验收门禁拒绝] 当前阶段：等待交付验收。子任务 `{}`（{}）缺失必填验收字段：`ReviewReceipt(verdict=\"ok\")` 与独立 `.md` 审查报告。\n可选下一步：\n1. 通知隐式 Agent 或直接派发独立只读 Reviewer `task.create(subagentRole=\"reviewer\")`，完成 `review.write_report` + `turn.end(verdict=\"ok\", reportPath=\"...\")` 后再验收；\n2. 若该工单作废/重复，使用 `ticket.reject(reason=\"...\")`；\n3. 若仅关闭过程子任务，直接调用 `task.close(taskId=..., outcome=\"stopped\", summary=\"...\")`。\n（详见内置 Skill `internal-collaboration-ticket`）",
                            child.task_id, child.title
                        ),
                    ));
                };
                last_verified = Some(verify_receipt(latest_child_rev)?);
            }
            if let Some(rec) = last_verified {
                return Ok(Some(rec));
            }
        }
        // 3) Hard Acceptance Gate: no valid ReviewReceipt + standalone `.md` report -> REFUSE acceptance!
        Err(ha_operators::fsm::format_agent_error(
            ha_operators::fsm::AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 验收门禁拒绝] 当前阶段：执行完成 -> 待验收交付。任务 `{tid}` 属于需要系统性 Review 的工程任务（debug / dev / work），当前缺失必填验收字段：`ReviewReceipt(verdict=\"ok\")` 与独立 `.md` 审查报告路径。\n可选下一步：\n1. 正常交付：先派发独立只读 Reviewer `task.create(subagentRole=\"reviewer\", title=\"...\", directive=\"...\")`，由 Reviewer 调用 `review.write_report` 写入独立 `.md` 报告后调用 `turn.end(outcome=\"succeeded\", verdict=\"ok\", reportPath=\"...\", summary=\"...\")`；内核自动将回执写入本任务与 Ticket，随后即可重新 `turn.end` / `ticket.resolve`；\n2. 退回/作废：若发现重复、过时或无法交付，改用 `ticket.reject(reason=\"...\")` 或 `turn.end(outcome=\"failed\", summary=\"...\")`。\n（详见内置 Skill `internal-collaboration-ticket`）"
            ),
        ))
    }

    pub fn return_ownership_to_creator(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
    ) -> Option<String> {
        self.return_ownership_to_creator_with_report(
            task_id,
            snap,
            holder,
            outcome,
            explicit_verdict,
            summary_note,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn return_ownership_to_creator_with_report(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
        report_path: Option<&str>,
    ) -> Option<String> {
        // Memory Approval independent Reviewer callback: record advice, auto-reject only on
        // REJECT when auto mode is enabled (APPROVE always requires human confirmation), and self-close.
        if self.complete_memory_independent_review(snap, outcome, summary_note) {
            return None;
        }
        // Approval Inbox independent Reviewer callback: record advice and self-close.
        if self.complete_approval_independent_audit(snap, outcome, summary_note) {
            return None;
        }
        // Memory Ontology Reconciliation Reviewer callback: parse conflicts and self-close.
        if self.complete_memory_reconcile(snap, outcome, summary_note) {
            return None;
        }
        let holder_role = ConsoleAgentRole::from_agent_key(holder);
        let is_non_explicit = matches!(
            holder_role,
            ConsoleAgentRole::Implicit | ConsoleAgentRole::Memory
        );
        let target = if is_non_explicit {
            self.resolve_registered_return_target(snap, holder)
        } else {
            let creator = snap.creator_id.as_deref()?;
            if creator.trim().is_empty() || creator == holder || creator == "user" {
                return None;
            }
            creator.to_string()
        };
        // Runtime-Minted ReviewReceipt Law: ONLY when an independent `reviewer` subagent
        // completes its turn does the runtime mint an unforgeable `review.receipt` event on
        // the parent task's journal — even when both reviewer and parent share `proj:implicit`.
        if snap.subagent_role == Some(ha_types::SubagentRole::Reviewer) {
            let _ = self.mint_review_receipt_for_parent(
                snap,
                holder,
                outcome,
                explicit_verdict,
                summary_note,
                report_path,
            );
        }
        let is_same_agent_subagent = target == holder
            && (snap
                .parent_task_id
                .as_deref()
                .map(|p| !p.trim().is_empty())
                .unwrap_or(false)
                || snap.subagent_role.is_some());
        if target.trim().is_empty() || (target == holder && !is_same_agent_subagent) {
            return None;
        }
        // Leaf subagents (Reviewer/Worker/Planner/Auditor) and `stopped` turns transition
        // directly to `Closed` so they never dangle in `ReadyForReview` and trigger
        // repeated watchdog/patrol wakeups.
        let is_reviewer_subagent = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
        let is_same_project_leaf = snap.subagent_role.is_some();
        let target_stage = if is_same_project_leaf || outcome == "stopped" {
            TaskStage::Closed
        } else {
            TaskStage::ReadyForReview
        };
        let reason = match outcome {
            "failed" if is_reviewer_subagent => "reviewer_rejected_return_to_parent",
            "failed" => "execution_failed_return_to_creator",
            "stopped" => "execution_stopped_return_to_creator",
            _ => "execution_completed_return_to_creator",
        };
        let cur_epoch = self
            .store
            .rebuild_task_snapshot(task_id)
            .map(|s| s.owner_epoch)
            .unwrap_or(snap.owner_epoch);
        let handed_ok = if let Ok(handed) = task_handoff_op(
            &self.store,
            task_id,
            holder,
            &target,
            cur_epoch,
            target_stage,
            Some(reason),
            Some(summary_note),
        ) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(task_id.to_string(), handed);
            true
        } else {
            false
        };

        self.record_dispatch_event(
            task_id,
            snap.parent_task_id.as_deref(),
            snap.ticket_id.as_deref(),
            holder,
            Some(&target),
            snap.subagent_role,
            snap.task_kind,
            "ownership.return",
            outcome,
            None,
            Some(summary_note),
        );

        // Guaranteed Final Summary Presentation Law:
        // When a non-explicit runtime (`:implicit`) finishes and there is NO open parent task
        // left to wake up and synthesize, deliver a clear final summary directly to the receiving
        // user-facing Explicit/CEO agent's chat so the user NEVER faces a silent idle screen.
        let clean_summary = summary_note.trim();
        if is_non_explicit && !clean_summary.is_empty() && holder_role != ConsoleAgentRole::Memory {
            let has_open_parent_to_wake = snap
                .parent_task_id
                .as_deref()
                .and_then(|pid| self.get_task(pid))
                .map(|p| {
                    !p.snapshot.archived
                        && p.snapshot.stage != Some(TaskStage::Closed)
                        && !p.snapshot.status.is_terminal()
                })
                .unwrap_or(false);
            let target_role = ConsoleAgentRole::from_agent_key(&target);
            if !has_open_parent_to_wake
                && matches!(target_role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit)
            {
                let card_status = match outcome {
                    "failed" => "failed",
                    "stopped" => "stopped",
                    _ => "succeeded",
                };
                let project_has_other_live = snap.project_id.as_deref().map(|pid| {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.values().any(|t| {
                        t.task_id != task_id
                            && !t.archived
                            && t.project_id.as_deref() == Some(pid)
                            && t.stage != Some(TaskStage::Closed)
                            && !t.status.is_terminal()
                    })
                }).unwrap_or(false);
                let event_card = json!({
                    "kind": "task_delivery",
                    "status": card_status,
                    "sourceAgent": holder,
                    "taskId": task_id,
                    "taskTitle": snap.title,
                    "ticketId": snap.ticket_id,
                    "projectId": snap.project_id,
                    "projectDone": !project_has_other_live,
                    "summary": clean_summary,
                });
                self.append_human_event_chat(
                    &target,
                    Some(task_id),
                    event_card,
                    clean_summary,
                );
            }
        }

        if handed_ok {
            Some(target)
        } else {
            None
        }
    }

    pub(crate) fn live_child_ids(&self, parent_task_id: &str) -> Vec<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut ids: Vec<String> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.parent_task_id.as_deref() == Some(parent_task_id)
                    && !matches!(t.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                    && (st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || ha_operators::status_projection_op::classify_task_status(t.status)
                            .is_non_terminal_live_child)
            })
            .map(|t| t.task_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn has_live_children(&self, parent_task_id: &str) -> bool {
        !self.live_child_ids(parent_task_id).is_empty()
    }

    pub(crate) fn live_outgoing_ticket_ids(&self, from_task_id: &str) -> Vec<String> {
        // Read tickets.jsonl BEFORE acquiring self.state.read() so we never hold RwLock across disk I/O.
        let tickets = self.list_structured_tickets(None);
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut ids: Vec<String> = tickets
            .into_iter()
            .filter(|t| {
                if t.from_task_id.as_deref() != Some(from_task_id)
                    || !ha_operators::status_projection_op::classify_ticket_status(t.status)
                        .is_live_outgoing
                {
                    return false;
                }
                if let Some(ref ltid) = t.linked_task_id {
                    if let Some(child) = st.tasks.get(ltid) {
                        let still_live = !child.archived
                            && !matches!(child.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                            && (st.active.contains(ltid)
                                || st.queue.iter().any(|q| q == ltid)
                                || ha_operators::status_projection_op::classify_task_status(
                                    child.status,
                                )
                                .is_non_terminal_live_child);
                        if !still_live {
                            return false;
                        }
                    }
                }
                true
            })
            .map(|t| t.ticket_id)
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn has_inflight_delegations(&self, task_id: &str) -> bool {
        self.has_live_children(task_id)
            || !self.live_outgoing_ticket_ids(task_id).is_empty()
            || self.has_pending_timer(task_id)
    }

    pub(crate) fn cascade_close_reviewed_children(&self, parent_task_id: &str, outcome: &str) {
        let child_ids: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.parent_task_id.as_deref() == Some(parent_task_id)
                        && t.stage != Some(TaskStage::Closed)
                        && t.status == TaskStatus::ReadyForReview
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        for cid in child_ids {
            if let Ok(closed) = ha_operators::task_ops::task_close_op(
                &self.store,
                &cid,
                "admin",
                &[],
                outcome,
                Some("父任务已正式关闭，级联收口待验收子任务"),
            ) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(cid.clone(), closed);
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": cid, "closed": true, "cascadeFromParent": parent_task_id }),
                );
            }
        }
    }

    /// Non-blocking Manager Advisory for unproductive zero-progress handoff loops.
    /// Normal multi-round collaboration across Explicit <-> Implicit or across projects is NEVER
    /// brutally circuit-broken. Only if >= 6 consecutive handoffs occur between the same pair
    /// with ZERO real progress (`checkpoint`, successful `tool.result`, or `task.input`), return
    /// an advisory prompting the Explicit/CEO Manager to inspect details and stop/close or redirect.
    pub(crate) fn detect_unproductive_handoff_advisory(
        &self,
        task_id: &str,
        from_owner: &str,
        to_owner: &str,
    ) -> Option<String> {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let last_progress_seq = entries
            .iter()
            .rev()
            .find(|e| {
                matches!(
                    e.kind.as_str(),
                    "task.input" | "task.approval_resolved" | "checkpoint"
                ) || (e.kind == "tool.result"
                    && e.data.get("ok").and_then(|v| v.as_bool()) == Some(true)
                    && e.data.get("name").and_then(|v| v.as_str()) != Some("task.handoff"))
            })
            .map(|e| e.seq)
            .unwrap_or(0);
        let mut pair_bounces = 0usize;
        let norm_pair = |a: &str, b: &str| -> (String, String) {
            if a <= b {
                (a.to_string(), b.to_string())
            } else {
                (b.to_string(), a.to_string())
            }
        };
        let target_pair = norm_pair(from_owner, to_owner);
        for e in entries.iter().filter(|e| e.seq > last_progress_seq) {
            if e.kind == "task.handoff" {
                let a = e
                    .data
                    .get("fromOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let b = e
                    .data
                    .get("toOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !a.is_empty() && !b.is_empty() && norm_pair(a, b) == target_pair {
                    pair_bounces += 1;
                }
            }
        }
        if pair_bounces >= 6 {
            Some(format!(
                "Manager 提示：该任务在无新进展（无新 checkpoint/有效工具结果）的情况下已在 {} ↔ {} 之间连续往返 {} 次。请由显式 Manager 自行调用 task.inspect / checkpoint.read 核查细节，并决定调整方案或直接调用 task.close 停止关闭。",
                from_owner, to_owner, pair_bounces
            ))
        } else {
            None
        }
    }

    pub(crate) fn project_exists(&self, project_id: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .any(|p| p.id == project_id)
    }

    pub(crate) fn notify_dag_reevaluation(&self, trigger_task_id: &str, trigger_kind: &str) {
        {
            let st = self.read_state();
            if st
                .tasks
                .get(trigger_task_id)
                .map(|s| s.is_design_member())
                .unwrap_or(false)
            {
                return;
            }
        }
        let (summary, parent_owner, task_title, task_status) = {
            let st = self.read_state();
            let snap = st.tasks.get(trigger_task_id);
            let proj_id = snap.and_then(|s| s.project_id.clone());
            let scoped: HashMap<String, TaskSnapshot> = st
                .tasks
                .iter()
                .filter(|(_, t)| proj_id.is_none() || t.project_id == proj_id)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let summary = ha_operators::dag_sched_op::summarize_dag_state(&scoped, &st.active);
            let parent_owner = snap
                .and_then(|s| s.parent_task_id.as_deref())
                .and_then(|pid| st.tasks.get(pid))
                .and_then(|p| p.current_owner.clone().or_else(|| p.creator_id.clone()));
            let implicit_target = parent_owner
                .filter(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                .or_else(|| {
                    snap.and_then(|s| s.agent_key.clone())
                        .filter(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                })
                .or_else(|| proj_id.as_deref().map(ha_types::default_implicit_agent_for_project));
            (
                summary,
                implicit_target,
                snap.map(|s| s.title.clone()).unwrap_or_default(),
                snap.map(|s| s.status),
            )
        };
        self.broadcast_update(
            "dag.reevaluated",
            json!({
                "triggerTaskId": trigger_task_id,
                "triggerKind": trigger_kind,
                "dagSummary": summary,
            }),
        );
        if let Some(parent_key) = parent_owner {
            if !summary.blocked_by_failure.is_empty()
                || matches!(task_status, Some(TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Blocked))
            {
                let body = format!(
                    "任务 {}（{}）触发 DAG 重评（{}）：就绪 {} 个、运行中 {} 个、受上游失败阻塞 {} 个。",
                    task_title,
                    trigger_task_id,
                    trigger_kind,
                    summary.ready_ids.len(),
                    summary.active_ids.len(),
                    summary.blocked_by_failure.len()
                );
                let _ = self.send_agent_comm("dag-scheduler", &parent_key, "DAG 重评通知", &body);
            }
        }
    }

}

#[cfg(test)]
mod contract_gate_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{BugKind, BugStatus, ToolCall};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn mk_args(v: Value) -> BTreeMap<String, Value> {
        v.as_object()
            .cloned()
            .map(|m| m.into_iter().collect())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn contract_gate_dispatch_classification_and_bug_ids() {
        let dir = std::env::temp_dir().join(format!(
            "ha-contract-dispatch-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("DemoWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式分诊会话".into(),
                    directive: "处理派单".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let exp_tid = exp_task.snapshot.task_id.clone();
        let exp_snap = exp_task.snapshot.clone();

        let open_bug = rt
            .create_bug(Some(&proj_id), BugKind::Bug, "空指针崩溃", "复现路径", Some("P1"), None, vec![], vec![], &explicit_key)
            .unwrap();
        let open_feat = rt
            .create_bug(Some(&proj_id), BugKind::Feature, "新增导出按钮", "需求说明", Some("P2"), None, vec![], vec![], &explicit_key)
            .unwrap();
        let closed_bug = rt
            .create_bug(Some(&proj_id), BugKind::Bug, "旧历史问题", "已关闭", Some("P2"), None, vec![], vec![], &explicit_key)
            .unwrap();
        rt.update_bug(&closed_bug.bug_id, Some(BugStatus::Closed), None, None, Some("done"), None, &explicit_key)
            .unwrap();

        // 1) ticket.create: simple / fast succeed WITHOUT bugIds
        for kind in ["simple", "fast", "search"] {
            let res = rt
                .handle_kernel_tool(
                    &exp_tid,
                    &exp_snap,
                    &explicit_key,
                    &ToolCall {
                        call_id: format!("tkt-{kind}"),
                        name: "ticket.create".into(),
                        arguments: mk_args(json!({
                            "projectId": proj_id,
                            "kind": kind,
                            "title": format!("{kind} inquiry"),
                            "description": "no bug needed",
                            "assigneeAgentKey": implicit_key,
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(res.ok, "ticket.create(kind={kind}) should succeed without bugIds: {}", res.output);
        }

        // 2) ticket.create: legacy kind="task" or omitted kind MUST fail
        for bad_args in [
            json!({ "projectId": proj_id, "title": "missing kind", "assigneeAgentKey": implicit_key }),
            json!({ "projectId": proj_id, "kind": "task", "title": "legacy task", "assigneeAgentKey": implicit_key }),
        ] {
            let res = rt
                .handle_kernel_tool(
                    &exp_tid,
                    &exp_snap,
                    &explicit_key,
                    &ToolCall {
                        call_id: "tkt-bad-kind".into(),
                        name: "ticket.create".into(),
                        arguments: mk_args(bad_args),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(!res.ok, "unclassified/legacy ticket.create MUST fail");
        }

        // 3) ticket.create: debug/bug/feature/dev/work reject missing, nonexistent, closed, or mismatched bugIds
        let invalid_cases = [
            ("debug", json!([]), "empty bugIds"),
            ("bug", json!(["BUG-nonexistent-9999"]), "nonexistent bugId"),
            ("debug", json!([open_feat.bug_id]), "feature ID on debug ticket"),
            ("feature", json!([open_bug.bug_id]), "bug ID on feature ticket"),
            ("bug", json!([closed_bug.bug_id]), "closed bug ID"),
            ("dev", json!([]), "dev without bugIds"),
            ("work", json!(["BUG-missing-0001"]), "work with missing bugId"),
        ];
        for (kind, bugs, label) in invalid_cases {
            let res = rt
                .handle_kernel_tool(
                    &exp_tid,
                    &exp_snap,
                    &explicit_key,
                    &ToolCall {
                        call_id: format!("tkt-invalid-{kind}"),
                        name: "ticket.create".into(),
                        arguments: mk_args(json!({
                            "projectId": proj_id,
                            "kind": kind,
                            "title": format!("invalid {label}"),
                            "description": "should fail",
                            "bugIds": bugs,
                            "assigneeAgentKey": implicit_key,
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(!res.ok, "ticket.create({label}) MUST fail explicitly, got: {}", res.output);
        }

        // 4) ticket.create: valid matching bugIds succeed
        for (kind, bid) in [
            ("debug", open_bug.bug_id.as_str()),
            ("feature", open_feat.bug_id.as_str()),
            ("dev", open_bug.bug_id.as_str()),
            ("work", open_feat.bug_id.as_str()),
        ] {
            let res = rt
                .handle_kernel_tool(
                    &exp_tid,
                    &exp_snap,
                    &explicit_key,
                    &ToolCall {
                        call_id: format!("tkt-ok-{kind}"),
                        name: "ticket.create".into(),
                        arguments: mk_args(json!({
                            "projectId": proj_id,
                            "kind": kind,
                            "title": format!("valid {kind} dispatch"),
                            "description": "has valid open bugId",
                            "bugIds": [bid],
                            "assigneeAgentKey": implicit_key,
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(res.ok, "ticket.create(kind={kind}, bug={bid}) must succeed: {}", res.output);
        }

        // 5) top-level task.create: missing taskKind fails; simple/fast succeed without bugIds; debug/dev/work require bugIds
        let no_kind = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-no-kind".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "未分类任务",
                        "directive": "做点什么",
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!no_kind.ok, "top-level task.create without taskKind MUST fail");

        let fast_ok = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-fast".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "快速改一行文案",
                        "directive": "改 README 拼写",
                        "taskKind": "fast",
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(fast_ok.ok, "task.create(taskKind=fast) should succeed without bugIds: {}", fast_ok.output);

        let dev_no_bug = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-dev-no-bug".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "无单号开发",
                        "directive": "直接写功能",
                        "taskKind": "dev",
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!dev_no_bug.ok, "task.create(taskKind=dev) without bugIds MUST fail");

        let work_ok = rt
            .handle_kernel_tool(
                &exp_tid,
                &exp_snap,
                &explicit_key,
                &ToolCall {
                    call_id: "tc-work-ok".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "有单号工程任务",
                        "directive": "实现导出按钮",
                        "taskKind": "work",
                        "bugIds": [open_feat.bug_id],
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(work_ok.ok, "task.create(taskKind=work) with valid open FEAT must succeed: {}", work_ok.output);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn contract_gate_unforgeable_standalone_md_review_and_ticket_trace() {
        let dir = std::env::temp_dir().join(format!(
            "ha-contract-review-md-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-rev");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("RevWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式会话".into(),
                    directive: "派发 debug 任务".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let bug = rt
            .create_bug(Some(&proj_id), BugKind::Bug, "状态未同步", "复现", Some("P1"), None, vec![], vec![], &explicit_key)
            .unwrap();

        // Dispatch a `debug` ticket bound to the Bug -> automatically creates linked `:implicit` task
        let tkt_res = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "tkt-debug".into(),
                    name: "ticket.create".into(),
                    arguments: mk_args(json!({
                        "projectId": proj_id,
                        "kind": "debug",
                        "title": "修复状态同步 Bug",
                        "description": "根因修复并验证",
                        "bugIds": [bug.bug_id],
                        "assigneeAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(tkt_res.ok, "debug ticket.create must succeed: {}", tkt_res.output);
        let tkt_json: Value = serde_json::from_str(&tkt_res.output).unwrap();
        let root_ticket_id = tkt_json["ticket"]["ticketId"].as_str().unwrap().to_string();
        let imp_tid = tkt_json["ticket"]["linkedTaskId"].as_str().unwrap().to_string();
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;

        // 1) Non-reviewer (executor) attempting to forge `review.write_report` MUST FAIL
        let forged_rep = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "forge-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "content": "# Fake Review\n\nI reviewed my own code and it looks fine."
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!forged_rep.ok, "non-reviewer MUST NOT be allowed to call review.write_report");

        // 2) Attempting `ticket.resolve` or `turn.end(succeeded)` BEFORE any ReviewReceipt MUST FAIL
        let early_resolve = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "early-resolve".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": root_ticket_id,
                        "resolution": "声称已修完但未做 review",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!early_resolve.ok, "ticket.resolve before review MUST be rejected");

        let early_end = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "early-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "试图无 review 直接收口",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!early_end.ok, "turn.end(succeeded) on debug task before review MUST be rejected");

        // 3) Spawn independent Reviewer #1 (gets review sub-ticket `<root>.1`)
        let rev1_create = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "spawn-rev1".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "独立审查第一轮",
                        "directive": "审查根因修复与测试证据",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev1_create.ok, "spawning reviewer #1 must succeed: {}", rev1_create.output);
        let rev1_json: Value = serde_json::from_str(&rev1_create.output).unwrap();
        let rev1_tid = rev1_json["taskId"].as_str().unwrap().to_string();
        let rev1_snap = rt.get_task(&rev1_tid).unwrap().snapshot;
        let rev1_ticket_id = rev1_snap.ticket_id.clone().expect("reviewer must have review sub-ticket");

        // 3a) Reviewer #1 inline-only turn.end MUST be rejected
        let inline_fail = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-inline".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "rejected",
                        "summary": "内联打回不写 md",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!inline_fail.ok, "inline-only reviewer turn.end MUST be rejected");

        // 3b) Reviewer #1 writes standalone `.md` report and submits `verdict="rejected"`
        let rev1_md = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "title": "第一轮独立审查报告（打回）",
                        "content": "# 第一轮审查\n\n- Gate 1 失败：边界条件空值未覆盖，缺少负向单测。\n- 结论：rejected\n",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev1_md.ok, "reviewer #1 review.write_report must succeed: {}", rev1_md.output);
        let rev1_report_path = serde_json::from_str::<Value>(&rev1_md.output).unwrap()["reportPath"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(std::path::Path::new(&rev1_report_path).is_file());

        // Passing a spoofed/mismatched path MUST fail
        let fake_file = proj_dir.join("README.md");
        std::fs::write(&fake_file, "# Not a real review report content exceeding 30 bytes\n").unwrap();
        let spoof_fail = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-spoof".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "ok",
                        "reportPath": fake_file.display().to_string(),
                        "summary": "试图用 README.md 冒充审查报告",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!spoof_fail.ok, "spoofing reportPath with unrelated workspace .md MUST fail");

        let rev1_end = rt
            .handle_kernel_tool(
                &rev1_tid,
                &rev1_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev1-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "rejected",
                        "reportPath": rev1_report_path,
                        "summary": "第一轮审查打回：缺少空值边界单测",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev1_end.ok, "reviewer #1 turn.end(rejected) must succeed: {}", rev1_end.output);
        let _ = rt.close_task_by_actor(&rev1_tid, &implicit_key, Some("已收到打回意见"));

        // Verify root Ticket now carries Reviewer #1's unforgeable rejected receipt!
        let root_tkt_after_rev1 = rt
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == root_ticket_id)
            .expect("root ticket must exist");
        assert_eq!(root_tkt_after_rev1.review_receipts.len(), 1);
        assert_eq!(root_tkt_after_rev1.review_receipts[0].verdict, "rejected");
        assert_eq!(
            root_tkt_after_rev1.review_receipts[0].review_ticket_id.as_deref(),
            Some(rev1_ticket_id.as_str())
        );
        assert_eq!(
            root_tkt_after_rev1.review_receipts[0].report_path.as_deref(),
            Some(rev1_report_path.as_str())
        );

        // Parent still CANNOT resolve or close after rejected receipt
        let imp_snap_after_rev1 = rt.get_task(&imp_tid).unwrap().snapshot;
        let still_blocked = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_after_rev1,
                &implicit_key,
                &ToolCall {
                    call_id: "blocked-after-rej".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": root_ticket_id,
                        "resolution": "强行结案",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!still_blocked.ok, "ticket.resolve MUST fail when latest review verdict is rejected");

        // 4) Spawn independent Reviewer #2 -> writes standalone `.md` report -> `verdict="ok"`
        let rev2_create = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_after_rev1,
                &implicit_key,
                &ToolCall {
                    call_id: "spawn-rev2".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "独立审查第二轮",
                        "directive": "复核修复后的边界单测与根因",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev2_create.ok, "spawning reviewer #2 must succeed: {}", rev2_create.output);
        let rev2_tid = serde_json::from_str::<Value>(&rev2_create.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let rev2_snap = rt.get_task(&rev2_tid).unwrap().snapshot;
        let rev2_ticket_id = rev2_snap.ticket_id.clone().expect("reviewer #2 must have review sub-ticket");

        let rev2_md = rt
            .handle_kernel_tool(
                &rev2_tid,
                &rev2_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev2-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "title": "第二轮独立审查报告（通过）",
                        "content": "# 第二轮审查\n\n- Gate 1 通过：空值边界单测已补充并通过。\n- Gate 2 通过：严格符合计划范围。\n- 结论：ok\n",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev2_md.ok);
        let rev2_report_path = serde_json::from_str::<Value>(&rev2_md.output).unwrap()["reportPath"]
            .as_str()
            .unwrap()
            .to_string();

        let rev2_end = rt
            .handle_kernel_tool(
                &rev2_tid,
                &rev2_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "rev2-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "ok",
                        "reportPath": rev2_report_path,
                        "summary": "第二轮独立审查通过，所有边界与计划项核验无误",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev2_end.ok, "reviewer #2 turn.end(ok) must succeed: {}", rev2_end.output);
        let _ = rt.close_task_by_actor(&rev2_tid, &implicit_key, Some("二审通过"));

        // Verify root Ticket now carries BOTH receipts (rejected -> ok) with review ticket IDs and `.md` paths
        let root_tkt_final = rt
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == root_ticket_id)
            .expect("root ticket must exist");
        assert_eq!(root_tkt_final.review_receipts.len(), 2);
        assert_eq!(root_tkt_final.review_receipts[0].verdict, "rejected");
        assert_eq!(root_tkt_final.review_receipts[1].verdict, "ok");
        assert_eq!(
            root_tkt_final.review_receipts[1].review_ticket_id.as_deref(),
            Some(rev2_ticket_id.as_str())
        );
        assert_eq!(
            root_tkt_final.review_receipts[1].report_path.as_deref(),
            Some(rev2_report_path.as_str())
        );

        // 5) Now `ticket.resolve` and `turn.end(succeeded)` MUST SUCCEED!
        let imp_snap_final = rt.get_task(&imp_tid).unwrap().snapshot;
        let resolved = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_final,
                &implicit_key,
                &ToolCall {
                    call_id: "valid-resolve".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": root_ticket_id,
                        "resolution": "已修复并通过独立审查（见二审独立 .md 报告）",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(resolved.ok, "ticket.resolve after verified ok ReviewReceipt + .md MUST succeed: {}", resolved.output);

        let final_end = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_final,
                &implicit_key,
                &ToolCall {
                    call_id: "valid-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "修复完成并通过独立审查",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(final_end.ok, "turn.end(succeeded) after verified ok ReviewReceipt + .md MUST succeed: {}", final_end.output);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn contract_gate_migration_grandfathers_legacy_ticket_dispatch_and_guides_delivery_review() {
        let dir = std::env::temp_dir().join(format!(
            "ha-contract-migration-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-mig");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("MigWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // Simulate a pre-migration legacy open Ticket (`kind = "task"`, empty `bug_ids`) already in `tickets.jsonl`
        let legacy_tkt = rt
            .create_structured_ticket(
                &proj_id,
                "task",
                "迁移前遗留工单",
                "升级前已建单但无 bugIds",
                Some(&explicit_key),
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
            )
            .unwrap();
        assert_eq!(legacy_tkt.kind, "task");
        assert!(legacy_tkt.bug_ids.is_empty());

        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式迁移续办会话".into(),
                    directive: "续办存量工单".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        // 1) Coupled Bug-Ticket-Task FSM law: Debug engineering task MUST NOT run under lightweight kind=task ticket
        let debug_on_legacy = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "mig-continue-debug-reject".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "续办迁移前工单",
                        "directive": "继续完成修复并验证",
                        "taskKind": "debug",
                        "ticketId": legacy_tkt.ticket_id,
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !debug_on_legacy.ok && debug_on_legacy.output.contains("三层类别耦合拒绝"),
            "debug task under legacy kind=task ticket MUST be rejected: {}",
            debug_on_legacy.output
        );

        // Lightweight `fast` continuation under legacy `kind=task` ticket is allowed
        let cont_res = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "mig-continue".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "续办迁移前工单",
                        "directive": "继续完成轻量核查",
                        "taskKind": "fast",
                        "ticketId": legacy_tkt.ticket_id,
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            cont_res.ok,
            "legacy open kind=task ticket MUST allow fast continuation: {}",
            cont_res.output
        );
        let _fast_imp_tid = serde_json::from_str::<Value>(&cont_res.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();

        // 2) Brand-new debug dispatch without legacy ticketId and without bugIds MUST still fail
        let fresh_fail = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "mig-fresh-fail".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "新建无单号排障",
                        "directive": "没有 bugId",
                        "taskKind": "debug",
                        "toAgentKey": implicit_key,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!fresh_fail.ok, "brand-new debug dispatch without bugIds must still be rejected");

        // 3) At delivery, a debug task under a bug Ticket hits the ERP gate with actionable next-step guidance
        let mig_bug = rt
            .create_bug(Some(&proj_id), BugKind::Bug, "迁移门禁回归", "复现", Some("P1"), None, vec![], vec![], &explicit_key)
            .unwrap();
        let bug_tkt = rt
            .create_structured_ticket_with_bugs(
                &proj_id,
                "bug",
                "迁移门禁回归工单",
                "修复并验证",
                Some(&implicit_key),
                &explicit_key,
                None,
                &[mig_bug.bug_id.clone()],
            )
            .unwrap();
        let imp_tid = bug_tkt.linked_task_id.clone().expect("bug ticket must bind implicit task");
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        let early_end = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-early-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "在途任务试图直接交付",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!early_end.ok, "delivery without independent .md review must be rejected");
        assert!(
            early_end.output.contains("[ERP 验收门禁拒绝]")
                && early_end.output.contains("review.write_report")
                && early_end.output.contains("internal-collaboration-ticket"),
            "ERP rejection must clearly guide the agent to next steps, got: {}",
            early_end.output
        );

        // 4) Agent follows ERP guidance -> dispatches Reviewer -> writes standalone `.md` -> delivery succeeds!
        let rev_create = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-spawn-rev".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "存量任务交付前独立审查",
                        "directive": "核验修复并写入独立 .md 报告",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev_create.ok, "spawning reviewer must succeed: {}", rev_create.output);
        let rev_tid = serde_json::from_str::<Value>(&rev_create.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let rev_snap = rt.get_task(&rev_tid).unwrap().snapshot;

        let rev_md = rt
            .handle_kernel_tool(
                &rev_tid,
                &rev_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-rev-md".into(),
                    name: "review.write_report".into(),
                    arguments: mk_args(json!({
                        "title": "迁移在途任务审查报告",
                        "content": "# 存量任务独立审查\n\n- Gate 1 通过：根因已修复，测试通过。\n- Gate 2 通过：符合任务范围。\n- 结论：ok\n",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev_md.ok);
        let rep_path = serde_json::from_str::<Value>(&rev_md.output).unwrap()["reportPath"]
            .as_str()
            .unwrap()
            .to_string();

        let rev_end = rt
            .handle_kernel_tool(
                &rev_tid,
                &rev_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-rev-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "verdict": "ok",
                        "reportPath": rep_path,
                        "summary": "存量任务独立审查通过",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev_end.ok, "reviewer turn.end must succeed: {}", rev_end.output);
        let _ = rt.close_task_by_actor(&rev_tid, &implicit_key, Some("审查通过"));

        let imp_snap_final = rt.get_task(&imp_tid).unwrap().snapshot;
        let final_end = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap_final,
                &implicit_key,
                &ToolCall {
                    call_id: "mig-final-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "已按 ERP 门禁补齐独立审查报告并交付",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(final_end.ok, "delivery after proactive review must succeed: {}", final_end.output);

        // Verify bug Ticket now carries the unforgeable ReviewReceipt trace
        let updated_bug_tkt = rt
            .list_structured_tickets(Some(&proj_id))
            .into_iter()
            .find(|t| t.ticket_id == bug_tkt.ticket_id)
            .unwrap();
        assert_eq!(updated_bug_tkt.review_receipts.len(), 1);
        assert_eq!(updated_bug_tkt.review_receipts[0].verdict, "ok");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug0110_worker_on_engineering_ticket_skips_subticket_and_fail_closes_lightweight() {
        let dir = std::env::temp_dir().join(format!(
            "ha-bug0110-subticket-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-bug0110");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("bug0110-ws", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // Create TWO open bugs on one engineering Ticket (`kind="bug"`) so single-bug lookup
        // (`bug_ids.len() == 1`) does NOT match — reproducing the exact `proj-8fc7dfb8` 0024 path.
        let b1 = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "根因一",
                "复现一",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let b2 = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "根因二",
                "复现二",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let eng_tkt = rt
            .create_structured_ticket_with_bugs(
                &proj_id,
                "bug",
                "工程缺陷工单 0024",
                "修复两处缺陷",
                Some(&implicit_key),
                &explicit_key,
                None,
                &[b1.bug_id.clone(), b2.bug_id.clone()],
            )
            .unwrap();
        let imp_tid = eng_tkt
            .linked_task_id
            .clone()
            .expect("engineering ticket must bind implicit task");
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        let tickets_before = rt.list_structured_tickets(Some(&proj_id)).len();

        // 1) Implicit spawns a Worker WITHOUT explicit `ticketId`: MUST bind directly to `eng_tkt`
        //    and MUST NOT mint any `kind="subticket"` ticket.
        let worker_res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "bug0110-worker-ok".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "实施根因修复",
                        "directive": "在隔离 worktree 中实施修复",
                        "subagentRole": "worker",
                        "writeScope": ["src/lib.rs"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            worker_res.ok,
            "worker under engineering ticket must succeed without subticket coupling error: {}",
            worker_res.output
        );
        let worker_tid = serde_json::from_str::<Value>(&worker_res.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let worker_snap = rt.get_task(&worker_tid).unwrap().snapshot;
        assert_eq!(
            worker_snap.ticket_id.as_deref(),
            Some(eng_tkt.ticket_id.as_str()),
            "worker must bind directly to parent engineering ticket"
        );
        let tickets_after_ok = rt.list_structured_tickets(Some(&proj_id));
        assert_eq!(
            tickets_after_ok.len(),
            tickets_before,
            "must NOT mint any orphan subticket when binding engineering worker"
        );
        let refreshed_eng_tkt = tickets_after_ok
            .iter()
            .find(|t| t.ticket_id == eng_tkt.ticket_id)
            .unwrap();
        assert_eq!(
            refreshed_eng_tkt.linked_task_id.as_deref(),
            Some(imp_tid.as_str()),
            "leaf worker binding must not clobber parent implicit task's linked_task_id"
        );

        // 2) Fail-closed on lightweight ticket: engineering `taskKind="debug"` under a `fast` ticket
        //    MUST be rejected BEFORE minting any subticket.
        let fast_tkt = rt
            .create_structured_ticket(
                &proj_id,
                "fast",
                "轻量工单",
                "轻量核查",
                Some(&implicit_key),
                &explicit_key,
                None,
            )
            .unwrap();
        let fast_tid = fast_tkt.linked_task_id.clone().unwrap();
        let fast_snap = rt.get_task(&fast_tid).unwrap().snapshot;
        let tickets_before_reject = rt.list_structured_tickets(Some(&proj_id)).len();

        let rej = rt
            .handle_kernel_tool(
                &fast_tid,
                &fast_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "bug0110-lightweight-reject".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "企图在轻量票下开 debug worker",
                        "directive": "绕过工程票",
                        "subagentRole": "worker",
                        "taskKind": "debug",
                        "writeScope": ["src/lib.rs"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !rej.ok && rej.output.contains("三层类别耦合拒绝"),
            "engineering worker under lightweight ticket must fail closed: {}",
            rej.output
        );
        assert_eq!(
            rt.list_structured_tickets(Some(&proj_id)).len(),
            tickets_before_reject,
            "fail-closed rejection must NOT mint any orphan subticket"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bug0110_lease_holder_stays_implicit_after_handoff_and_blocks_non_writer_write_scope() {
        let dir = std::env::temp_dir().join(format!(
            "ha-bug0110-lease-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-lease");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("lease-ws", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // 1) Non-writing roles (`Explicit`, `Planner`, `Reviewer`) with non-empty `writeScope`
        //    MUST be rejected fail-closed at task creation.
        for (agent_key, sub_role) in [
            (explicit_key.clone(), None),
            (implicit_key.clone(), Some(ha_types::SubagentRole::Planner)),
            (implicit_key.clone(), Some(ha_types::SubagentRole::Reviewer)),
        ] {
            let err = rt
                .create_task(
                    ha_operators::task_ops::TaskCreateInput {
                        title: "非法写域角色".into(),
                        directive: "尝试持写域".into(),
                        project_id: Some(proj_id.clone()),
                        agent_key: Some(agent_key),
                        subagent_role: sub_role,
                        write_scope: vec!["src/main.rs".into()],
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .expect_err("non-writer role with write_scope must be rejected");
            assert!(
                err.to_string().contains("租约写域一致性拒绝"),
                "unexpected error: {err}"
            );
        }

        // 2) Implicit task handed off to Explicit (`current_owner = explicit`, `agent_key = implicit`):
        //    when re-executed, the lease MUST be acquired by `implicit`, NEVER `explicit`.
        let imp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "隐式写域任务".into(),
                    directive: "执行修复".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    write_scope: vec!["src/lib.rs".into()],
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = imp_task.snapshot.task_id.clone();

        // Simulate handoff to explicit (`ready_for_review`), leaving `current_owner = explicit`
        // while `agent_key` remains `implicit`.
        let _ = ha_operators::task_ops::task_handoff_op(
            &rt.store,
            &tid,
            &implicit_key,
            &explicit_key,
            imp_task.snapshot.owner_epoch,
            ha_types::TaskStage::ReadyForReview,
            Some("等待复核"),
            None,
        )
        .unwrap();
        let handed_snap = rt.store.rebuild_task_snapshot(&tid).unwrap();
        assert_eq!(handed_snap.agent_key.as_deref(), Some(implicit_key.as_str()));
        assert_eq!(handed_snap.current_owner.as_deref(), Some(explicit_key.as_str()));
        {
            rt.write_state().tasks.insert(tid.clone(), handed_snap.clone());
        }

        let auth = ha_operators::fsm::resolve_and_validate_execution_lease(&handed_snap)
            .expect("lease resolver must pick implicit agent_key");
        assert_eq!(auth.holder, implicit_key.as_str());

        // Wake & execute in fake mode -> verify journal `task.lease_acquired` holder is `implicit_key`.
        rt.wake_task_with_input(&tid, "继续执行修复", "resume_after_handoff", None)
            .unwrap();
        for _ in 0..40 {
            let entries = rt.store.replay(&rt.store.journal_path(&tid));
            if entries.iter().any(|e| e.kind == "task.lease_acquired") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let entries = rt.store.replay(&rt.store.journal_path(&tid));
        let lease_entry = entries
            .iter()
            .find(|e| e.kind == "task.lease_acquired")
            .expect("task.lease_acquired must be recorded");
        assert_eq!(
            lease_entry.data.get("holder").and_then(|v| v.as_str()),
            Some(implicit_key.as_str()),
            "activeLease.holder MUST be implicit, never explicit"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sese_gates_prevent_empty_target_perm007_readonly_perm003_multibug_gate002_and_2round_review_deadlock() {
        let dir = std::env::temp_dir().join(format!(
            "ha-sese-dispatch-gates-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("ws-sese");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("SeseWS", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // Create Explicit Main Session that happens to hold a lightweight `fast` ticket first
        let fast_tkt = rt
            .create_structured_ticket(
                &proj_id,
                "fast",
                "前置轻量咨询单",
                "轻量问答",
                Some(&explicit_key),
                "user",
                None,
            )
            .unwrap();
        let exp_task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "显式主会话".into(),
                    directive: "分诊与派发".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some(fast_tkt.ticket_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("user".into()),
                    workspace_cwd: Some(proj_dir.display().to_string()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();

        // Trap 3 regression: Explicit dispatches an engineering task with 2 validated open bugs
        // and NO pre-existing engineering ticket (even while Explicit carries an unrelated `fast` ticketId).
        let b1 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "空串 toAgentKey 误判跨项目",
                "复现 1",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();
        let b2 = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "二审熔断与 turn.end 死锁",
                "复现 2",
                Some("P1"),
                None,
                vec![],
                vec![],
                &explicit_key,
            )
            .unwrap();

        let eng_dispatch = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "sese-mint-eng".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "修复派发与熔断死锁",
                        "directive": "完成两项缺陷根因修复",
                        "taskKind": "debug",
                        "bugIds": [b1.bug_id, b2.bug_id],
                        "toAgentKey": "",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            eng_dispatch.ok,
            "engineering task.create with validated open bugIds and empty toAgentKey must mint engineering ticket without HA-ERR-GATE-002 or HA-ERR-PERM-007: {}",
            eng_dispatch.output
        );
        let eng_val: Value = serde_json::from_str(&eng_dispatch.output).unwrap();
        let imp_tid = eng_val["snapshot"]["taskId"]
            .as_str()
            .or_else(|| eng_val["taskId"].as_str())
            .unwrap()
            .to_string();
        let imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
        assert_eq!(imp_snap.agent_key.as_deref(), Some(implicit_key.as_str()));
        let minted_tkt_id = imp_snap.ticket_id.clone().expect("must bind minted engineering ticket");
        let minted_tkt = rt.get_structured_ticket(&minted_tkt_id).unwrap();
        assert!(
            ha_operators::fsm::ticket_kind_requires_review(&minted_tkt.kind),
            "minted ticket kind `{}` must be an engineering kind requiring review",
            minted_tkt.kind
        );

        // Trap 1 & Trap 5 regression: Implicit spawns `Planner` with `toAgentKey: ""` and `.ha-scratch/...` writeScope,
        // and spawns `Worker` with `toAgentKey: "   "` — neither hits HA-ERR-PERM-007 or HA-ERR-PERM-003!
        let planner_res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-planner-empty-target".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "只读调查规划",
                        "directive": "输出最小改动计划",
                        "subagentRole": "planner",
                        "toAgentKey": "",
                        "writeScope": [".ha-scratch/plan-demo.md"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            planner_res.ok,
            "Planner with empty toAgentKey and scratch writeScope must succeed cleanly: {}",
            planner_res.output
        );
        let planner_val: Value = serde_json::from_str(&planner_res.output).unwrap();
        assert_eq!(planner_val["writeScopeStrippedForReadonlyRole"], json!(true));
        let planner_tid = planner_val["snapshot"]["taskId"]
            .as_str()
            .or_else(|| planner_val["taskId"].as_str())
            .unwrap()
            .to_string();
        assert!(rt.get_task(&planner_tid).unwrap().snapshot.write_scope.is_empty());
        let _ = rt.close_task_by_actor(&planner_tid, &implicit_key, Some("规划完成"));

        let worker_res = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_snap,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-worker-whitespace-target".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "执行代码修改",
                        "directive": "实施修复",
                        "subagentRole": "worker",
                        "toAgentKey": "   ",
                        "writeScope": ["src/lib.rs"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            worker_res.ok,
            "Worker with whitespace toAgentKey must normalize to caller project without HA-ERR-PERM-007: {}",
            worker_res.output
        );
        let worker_val: Value = serde_json::from_str(&worker_res.output).unwrap();
        let worker_tid = worker_val["snapshot"]["taskId"]
            .as_str()
            .or_else(|| worker_val["taskId"].as_str())
            .unwrap()
            .to_string();
        let _ = rt.close_task_by_actor(&worker_tid, &implicit_key, Some("修改完成"));

        // Trap 2 regression: 2 rounds of Reviewer `verdict="rejected"` -> breaker trips ->
        // `ticket.resolve` stays blocked (with 2-round breaker guidance), AND `turn.end(outcome="succeeded")`
        // cleanly escalates as `failed` back to Explicit instead of deadlocking on HA-ERR-GATE-006!
        for round in 1..=2 {
            let cur_imp_snap = rt.get_task(&imp_tid).unwrap().snapshot;
            let rev_create = rt
                .handle_kernel_tool(
                    &imp_tid,
                    &cur_imp_snap,
                    &implicit_key,
                    &ToolCall {
                        call_id: format!("sese-rev-{round}"),
                        name: "task.create".into(),
                        arguments: mk_args(json!({
                            "title": format!("独立审查第 {round} 轮"),
                            "directive": "核验交付",
                            "subagentRole": "reviewer",
                            "toAgentKey": "",
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(rev_create.ok, "round {round} reviewer create failed: {}", rev_create.output);
            let rev_val: Value = serde_json::from_str(&rev_create.output).unwrap();
            let rev_tid = rev_val["snapshot"]["taskId"]
                .as_str()
                .or_else(|| rev_val["taskId"].as_str())
                .unwrap()
                .to_string();
            let rev_snap = rt.get_task(&rev_tid).unwrap().snapshot;
            let md_res = rt
                .handle_kernel_tool(
                    &rev_tid,
                    &rev_snap,
                    &implicit_key,
                    &ToolCall {
                        call_id: format!("sese-rev-md-{round}"),
                        name: "review.write_report".into(),
                        arguments: mk_args(json!({
                            "title": format!("第 {round} 轮打回报告"),
                            "content": format!("# 第 {round} 轮独立审查\n\n- Gate 1 未收敛：核心架构边界仍存在分歧（第 {round} 轮）。\n- 结论：rejected\n"),
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(md_res.ok);
            let rp = serde_json::from_str::<Value>(&md_res.output).unwrap()["reportPath"]
                .as_str()
                .unwrap()
                .to_string();
            let end_res = rt
                .handle_kernel_tool(
                    &rev_tid,
                    &rev_snap,
                    &implicit_key,
                    &ToolCall {
                        call_id: format!("sese-rev-end-{round}"),
                        name: "turn.end".into(),
                        arguments: mk_args(json!({
                            "outcome": "succeeded",
                            "verdict": "rejected",
                            "reportPath": rp,
                            "summary": format!("第 {round} 轮独立审查打回"),
                        })),
                    },
                    &[],
                )
                .await
                .unwrap();
            assert!(end_res.ok);
        }

        let imp_after_2_rejs = rt.get_task(&imp_tid).unwrap().snapshot;
        // Spawning a 3rd Reviewer is blocked by the 2-round breaker
        let rev3_blocked = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_after_2_rejs,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-rev-3-blocked".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "企图第 3 轮审查",
                        "directive": "继续原地自旋",
                        "subagentRole": "reviewer",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!rev3_blocked.ok && rev3_blocked.output.contains("熔断"));

        // `ticket.resolve` MUST still be blocked (unapproved code cannot mark Ticket Resolved),
        // and its error message must cite the 2-round breaker rather than asking for a 3rd Reviewer.
        let resolve_blocked = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_after_2_rejs,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-resolve-blocked".into(),
                    name: "ticket.resolve".into(),
                    arguments: mk_args(json!({
                        "ticketId": minted_tkt_id,
                        "resolution": "试图绕过两轮打回强行结案",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !resolve_blocked.ok && resolve_blocked.output.contains("熔断上限"),
            "ticket.resolve after 2 rejected reviews must fail with 2-round breaker guidance: {}",
            resolve_blocked.output
        );

        // `turn.end(outcome="succeeded", ...)` MUST NOT deadlock on HA-ERR-GATE-006:
        // it escalates cleanly as `failed` back to Explicit, rejects the Ticket, and keeps Bugs open!
        let turn_end_escalated = rt
            .handle_kernel_tool(
                &imp_tid,
                &imp_after_2_rejs,
                &implicit_key,
                &ToolCall {
                    call_id: "sese-turn-end-escalate".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "两轮审查对边界范围存在分歧，整理最小方案交显式 Agent 裁决",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            turn_end_escalated.ok,
            "turn.end after 2-round review breaker must escalate cleanly instead of deadlocking: {}",
            turn_end_escalated.output
        );
        let end_val: Value = serde_json::from_str(&turn_end_escalated.output).unwrap();
        assert_eq!(end_val["outcome"], json!("failed"));
        assert_eq!(end_val["reviewCircuitBreakerEscalated"], json!(true));
        let tkt_after_escalate = rt.get_structured_ticket(&minted_tkt_id).unwrap();
        assert_eq!(
            tkt_after_escalate.status,
            ha_types::TicketStatus::Rejected,
            "unapproved engineering ticket must never be marked Resolved on breaker escalation"
        );
        assert!(
            !rt.get_bug(&b1.bug_id).unwrap().status.is_closed_like(),
            "linked Bug must remain open/unclosed for Explicit arbitration"
        );

        // Trap 4 regression: terminal Ticket `ticket.update(status="in_progress")` fails with real tool guidance
        // (zero nonexistent `ticket.reopen`), while `ticket.update(status="open")` reopens cleanly via TICKET_TRANSITIONS!
        let bad_revert = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "sese-tkt-bad-revert".into(),
                    name: "ticket.update".into(),
                    arguments: mk_args(json!({
                        "ticketId": minted_tkt_id,
                        "status": "in_progress",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            !bad_revert.ok
                && bad_revert.output.contains("HA-ERR-GATE-007")
                && !bad_revert.output.contains("ticket.reopen"),
            "terminal -> in_progress rejection must carry HA-ERR-GATE-007 without nonexistent ticket.reopen: {}",
            bad_revert.output
        );
        let reopen_ok = rt
            .handle_kernel_tool(
                &exp_task.snapshot.task_id,
                &exp_task.snapshot,
                &explicit_key,
                &ToolCall {
                    call_id: "sese-tkt-reopen-open".into(),
                    name: "ticket.update".into(),
                    arguments: mk_args(json!({
                        "ticketId": minted_tkt_id,
                        "status": "open",
                        "note": "显式裁决后重开返工",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            reopen_ok.ok,
            "ticket.update(status=\"open\") on terminal ticket must succeed via TICKET_TRANSITIONS: {}",
            reopen_ok.output
        );
        assert_eq!(
            rt.get_structured_ticket(&minted_tkt_id).unwrap().status,
            ha_types::TicketStatus::Open
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
