use super::*;
use lease::now_epoch_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteTicketReportDirection {
    Outbound,
    Inbound,
    Unrelated,
    Invalid,
}

const REMOTE_TICKET_REPORT_RECOVERY_STATES: &[CrossMachineTicketStatus] = &[
    CrossMachineTicketStatus::Dispatched,
    CrossMachineTicketStatus::Accepted,
];
const REMOTE_TICKET_REPORT_DIRECTION_TABLE: &[(bool, bool, RemoteTicketReportDirection)] = &[
    (true, false, RemoteTicketReportDirection::Outbound),
    (false, true, RemoteTicketReportDirection::Inbound),
    (false, false, RemoteTicketReportDirection::Unrelated),
    (true, true, RemoteTicketReportDirection::Invalid),
];
const REMOTE_TICKET_REPORT_STATUS_TABLE: &[(ha_types::TicketStatus, &str)] = &[
    (ha_types::TicketStatus::Resolved, "completed"),
    (ha_types::TicketStatus::Rejected, "blocked"),
];

fn cluster_ticket_delivery_facts(
    rt: &KernelRuntime,
    remote: &CrossMachineTicketRecord,
    status: &str,
) -> Result<(
    Option<ha_types::DeliveryOutcome>,
    Option<ha_types::ReviewReceipt>,
    Option<ha_types::RemoteDeliveryProof>,
), KernelError> {
    let admission = ha_operators::fsm::classify_ticket_dispatch_kind(&remote.kind)
        .map_err(KernelError::Invalid)?;
    if status != "completed" || !admission.requires_review {
        return Ok((None, None, None));
    }
    let local_ticket = rt.get_structured_ticket(remote.local_task_id.as_deref().unwrap_or(""))
        .ok_or_else(|| KernelError::Invalid("engineering return has no local ticket record".into()))?;
    let task_id = local_ticket.linked_task_id.as_deref()
        .ok_or_else(|| KernelError::Invalid("engineering return has no linked execution task".into()))?;
    let task = rt.get_task(task_id)
        .ok_or_else(|| KernelError::Invalid("engineering return execution task is missing".into()))?;
    let outcome = task.snapshot.delivery_outcome
        .filter(|value| *value == ha_types::DeliveryOutcome::VerifiedDelivered)
        .ok_or_else(|| KernelError::Invalid("engineering return requires verified_delivered outcome".into()))?;
    let receipt = local_ticket.review_receipts.iter()
        .chain(task.snapshot.review_receipts.iter())
        .filter(|receipt| {
            receipt.verdict == "ok"
                && receipt.reviewed_task_id.as_deref() == Some(task_id)
                && receipt.reviewed_delivery_version == Some(task.snapshot.delivery_version)
        })
        .last()
        .cloned()
        .ok_or_else(|| KernelError::Invalid("engineering return requires a current independent ReviewReceipt".into()))?;
    let (report_path, report_bytes) = match ha_operators::review_op::probe_review_report_file(receipt.report_path.as_deref()) {
        ha_operators::review_op::ReviewReportFileFact::Valid { path, bytes } => (path, bytes),
        fact => return Err(KernelError::Invalid(fact.describe_failure())),
    };
    let proof = ha_types::RemoteDeliveryProof {
        task_id: task_id.to_string(),
        delivery_version: task.snapshot.delivery_version,
        review_report_path: report_path,
        review_report_bytes: report_bytes,
    };
    ha_operators::review_op::adjudicate_remote_engineering_delivery(
        &remote.kind,
        &remote.project_id,
        Some(outcome),
        Some(&proof),
        Some(&receipt),
    ).map_err(KernelError::Invalid)?;
    Ok((Some(outcome), Some(receipt), Some(proof)))
}

impl KernelRuntime {
    pub(crate) fn recover_terminal_cross_machine_ticket_reports(
        self: &Arc<Self>,
    ) -> Result<(), KernelError> {
        let cluster = self.cluster_status();
        let mut errors = Vec::new();
        for remote in cluster.remote_tickets.values() {
            if let Err(error) = self.recover_terminal_cross_machine_ticket_report(
                remote,
                &cluster.local_node_id,
            ) {
                errors.push(format!("{}: {error}", remote.ticket_id));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(KernelError::Invalid(format!(
                "cross-machine Ticket report recovery failed for independent records: {}",
                errors.join("; ")
            )))
        }
    }

    fn recover_terminal_cross_machine_ticket_report(
        self: &Arc<Self>,
        remote: &CrossMachineTicketRecord,
        local_node_id: &str,
    ) -> Result<(), String> {
        let recoverable = appsdk_table_engine::find_rule(
            REMOTE_TICKET_REPORT_RECOVERY_STATES,
            |state| *state == remote.status,
        )
        .map_err(|error| error.to_string())?;
        if recoverable.is_none() {
            return Ok(());
        }
        let issuer_is_local = remote.issuer_node_id == local_node_id;
        let target_is_local = remote.target_node_id == local_node_id;
        let direction = appsdk_table_engine::find_rule(
            REMOTE_TICKET_REPORT_DIRECTION_TABLE,
            |(issuer_local, target_local, _)| {
                *issuer_local == issuer_is_local && *target_local == target_is_local
            },
        )
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            format!(
                "no direction rule for issuer={}, target={}, local={local_node_id}",
                remote.issuer_node_id, remote.target_node_id
            )
        })?
        .2;
        match direction {
            RemoteTicketReportDirection::Outbound | RemoteTicketReportDirection::Unrelated => {
                return Ok(())
            }
            RemoteTicketReportDirection::Invalid => {
                return Err(format!(
                    "invalid self-directed Ticket: issuer={}, target={}, local={local_node_id}",
                    remote.issuer_node_id, remote.target_node_id
                ))
            }
            RemoteTicketReportDirection::Inbound => {}
        }
        let local_ticket_id = remote.local_task_id.as_deref().ok_or_else(|| {
            "incoming Ticket is missing its local Ticket identity".to_string()
        })?;
        let ticket = self.get_structured_ticket(local_ticket_id).ok_or_else(|| {
            format!("incoming Ticket references missing local Ticket {local_ticket_id}")
        })?;
        let status = appsdk_table_engine::find_rule(
            REMOTE_TICKET_REPORT_STATUS_TABLE,
            |(ticket_status, _)| *ticket_status == ticket.status,
        )
        .map_err(|error| error.to_string())?;
        let Some((_, status)) = status else {
            return Ok(());
        };
        let summary = ticket
            .resolution
            .as_deref()
            .or(ticket.summary.as_deref())
            .ok_or_else(|| {
                format!(
                    "terminal local Ticket {} has no persisted return summary",
                    ticket.ticket_id
                )
            })?;
        self.send_cross_machine_ticket_report(&remote.ticket_id, status, summary, None)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn dispatch_cross_machine_ticket(
        self: &Arc<Self>,
        target_node_id: &str,
        origin_task_id: &str,
        project_id: &str,
        title: &str,
        directive: &str,
        kind: &str,
        bug_ids: &[String],
        parent_ticket_id: Option<String>,
        explicit_ticket_id: Option<String>,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let target = target_node_id.trim();
        let pid = project_id.trim();
        let clean_title = title.trim();
        let clean_dir = directive.trim();
        if pid.is_empty() || clean_title.is_empty() {
            return Err(KernelError::Invalid(
                "projectId and title are required".into(),
            ));
        }
        let admission = ha_operators::fsm::evaluate_dispatch_kind_admission(
            Some(kind),
            None,
            None,
            None,
            None,
        )
        .map_err(KernelError::Invalid)?;
        if self.read_cluster().role != ClusterNodeRole::ActiveCeo {
            return Err(KernelError::Invalid(
                "only active_ceo can originate cross-machine ticket dispatch".into(),
            ));
        }
        let _admitted_route = crate::subjects::s9_edge_channels::admit_cluster_route_with_options(
            self,
            target,
            CLUSTER_TICKET_DISPATCH_PROTOCOL,
            false,
            true,
        )?;

        let ticket_id = explicit_ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| KernelError::Invalid(
                "cross-machine dispatch requires a stable origin Ticket id".into(),
            ))?;
        let origin_ticket = match self.get_structured_ticket(ticket_id) {
            Some(existing) => {
                let expected_assignee = format!("remote:{target}");
                if existing.project_id != pid
                    || existing.kind != kind
                    || existing.title != clean_title
                    || existing.description != clean_dir
                    || existing.from_task_id.as_deref() != Some(origin_task_id.trim())
                    || existing.assignee_agent_key != expected_assignee
                    || existing.bug_ids != bug_ids
                    || existing.status.is_terminal()
                {
                    return Err(KernelError::Invalid(
                        "existing origin Ticket does not match the requested cross-machine dispatch".into(),
                    ));
                }
                existing
            }
            None => self.mint_cross_machine_origin_ticket(
                ticket_id,
                origin_task_id,
                target,
                kind,
                admission,
                clean_title,
                clean_dir,
            )?,
        };

        let dispatch = self.mutate_cluster(|cluster| -> Result<_, KernelError> {
            if cluster.role != ClusterNodeRole::ActiveCeo {
                return Err(KernelError::Invalid(
                    "only active_ceo can originate cross-machine ticket dispatch".into(),
                ));
            }
            let ticket_id = origin_ticket.ticket_id.clone();
            let project_name = cluster
                .peers
                .get(target)
                .and_then(|p| p.projects.iter().find(|pr| pr.project_id == pid))
                .map(|pr| pr.name.clone());
            let msg_id = format!("ctd-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
            let dispatch = ClusterTicketDispatch {
                protocol: CLUSTER_TICKET_DISPATCH_PROTOCOL.to_string(),
                message_id: msg_id.clone(),
                idempotency_key: format!("dispatch:{ticket_id}:{}", cluster.lease_epoch),
                ticket_id: ticket_id.clone(),
                parent_ticket_id: parent_ticket_id.clone(),
                issuer_node_id: cluster.local_node_id.clone(),
                target_node_id: target.to_string(),
                project_id: pid.to_string(),
                project_name: project_name.clone(),
                title: clean_title.to_string(),
                directive: if clean_dir.is_empty() {
                    clean_title.to_string()
                } else {
                    clean_dir.to_string()
                },
                lease_epoch: cluster.lease_epoch,
                sent_at_ms: now,
                kind: kind.to_string(),
                bug_ids: bug_ids.to_vec(),
            };
            cluster.remote_tickets.insert(
                ticket_id.clone(),
                CrossMachineTicketRecord {
                    ticket_id,
                    parent_ticket_id,
                    issuer_node_id: dispatch.issuer_node_id.clone(),
                    target_node_id: dispatch.target_node_id.clone(),
                    project_id: dispatch.project_id.clone(),
                    project_name,
                    title: dispatch.title.clone(),
                    directive: dispatch.directive.clone(),
                    kind: dispatch.kind.clone(),
                    bug_ids: dispatch.bug_ids.clone(),
                    status: CrossMachineTicketStatus::Dispatched,
                    lease_epoch: dispatch.lease_epoch,
                    local_task_id: None,
                    summary: None,
                    block_reason: None,
                    last_report_idempotency_key: None,
                    last_report_delivery_outcome: None,
                    last_report_review_receipt: None,
                    last_report_delivery_proof: None,
                    updated_at_ms: now,
                },
            );
            let payload = serde_json::to_value(&dispatch)
                .map_err(|error| KernelError::Invalid(format!("ticket dispatch serialization failed: {error}")))?;
            // Persist delivery responsibility before any asynchronous send. The same durable
            // outbox entry covers online, offline, and no-runtime callers.
            enqueue_outbox_item(
                cluster,
                PendingClusterOutboxItem {
                    id: msg_id,
                    target_node_id: target.to_string(),
                    topic: CLUSTER_TICKET_DISPATCH_PROTOCOL.to_string(),
                    payload,
                    created_at_ms: now,
                },
            );
            Ok(dispatch)
        })?;

        self.try_persist_cluster_state()?;
        self.gateway_broadcast("cluster.updated", json!({ "cluster": self.cluster_status() }));

        if tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(self);
            let target = target.to_string();
            tokio::spawn(async move {
                rt.flush_cluster_outbox_for_peer(&target).await;
            });
        }

        Ok(json!({
            "ok": true,
            "queuedForReconnect": true,
            "dispatch": dispatch,
        }))
    }

    /// Receives a cross-machine Ticket dispatch on `LocalPresident` (via ZTerm or HTTP),
    /// enforces `lease_epoch` fencing, and idempotently registers a local structured ticket.
    pub fn receive_cross_machine_ticket_dispatch(
        self: &Arc<Self>,
        dispatch: ClusterTicketDispatch,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let lock_path = self.data_root().join("cluster-ticket-receive.lock");
        self.store.with_path_lock(&lock_path, || {
        // Run the pure protocol/epoch admission before any Ticket side effect.
        let mut preview = self.read_cluster().clone();
        record_incoming_ticket_dispatch(&mut preview, &dispatch, None, now)
            .map_err(KernelError::Invalid)?;
        let created_local_ticket_id = {
            let remote_from = ha_types::agent_key_for_project(
                &format!("remote:{}", dispatch.issuer_node_id),
                ha_types::ConsoleAgentRole::Ceo,
            );
            self.create_structured_ticket_with_wakeup_opt(
                &dispatch.project_id,
                &dispatch.kind,
                &dispatch.title,
                &dispatch.directive,
                None,
                &remote_from,
                None,
                &dispatch.bug_ids,
                Some(ha_types::RemoteTicketOrigin {
                    node_id: dispatch.issuer_node_id.clone(),
                    from_agent_key: remote_from.clone(),
                    origin_ticket_id: dispatch.ticket_id.clone(),
                }),
                false,
            )
            ?.ticket_id
        };

        let newly_accepted = self
            .mutate_cluster(|cluster| {
                record_incoming_ticket_dispatch(
                    cluster,
                    &dispatch,
                    Some(created_local_ticket_id.clone()),
                    now,
                )
            })
            .map_err(KernelError::Invalid)?;
        self.try_persist_cluster_state()?;
        self.gateway_broadcast("cluster.updated", json!({ "cluster": self.cluster_status() }));
        Ok(json!({
            "ok": true,
            "accepted": newly_accepted,
            "duplicate": !newly_accepted,
            "ticketId": dispatch.ticket_id,
            "localTicketId": created_local_ticket_id,
        }))
        })
    }

    /// Sends a cross-machine Ticket return report (`completed` or `blocked`) from `LocalPresident`
    /// back to the originating `ActiveCeo`. Queues into `pending_outbox` if offline.
    pub fn send_cross_machine_ticket_report(
        self: &Arc<Self>,
        ticket_id: &str,
        status: &str,
        summary: &str,
        block_reason: Option<String>,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let rec = {
            let cluster = self.read_cluster();
            cluster.remote_tickets.get(ticket_id)
                .or_else(|| cluster.remote_tickets.values()
                    .find(|r| r.local_task_id.as_deref() == Some(ticket_id)))
                .cloned()
        }
            .ok_or_else(|| KernelError::Invalid(format!("remote ticket not found: {ticket_id}")))?;
        // Delivery facts read Task and Ticket state. Capture them before taking the Cluster
        // write lock, because RuntimeState owns both stores and nested reads would deadlock.
        let (delivery_outcome, review_receipt, delivery_proof) = cluster_ticket_delivery_facts(self, &rec, status)?;
        let report = self.mutate_cluster(|cluster| -> Result<_, KernelError> {
            let current = cluster
                .remote_tickets
                .get(&rec.ticket_id)
                .ok_or_else(|| KernelError::Invalid(format!("remote ticket not found: {ticket_id}")))?;
            if current.issuer_node_id != rec.issuer_node_id
                || current.local_task_id != rec.local_task_id
                || current.project_id != rec.project_id
            {
                return Err(KernelError::Invalid("remote Ticket binding changed while delivery facts were captured".into()));
            }
            let canonical_tid = rec.ticket_id.clone();
            let idempotency_key = format!("report:{canonical_tid}:{status}:{}", cluster.lease_epoch);
            let msg_id = format!("ctr-{}", idempotency_key.replace(':', "-"));
            let report = ClusterTicketReport {
                protocol: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
                message_id: msg_id.clone(),
                idempotency_key,
                ticket_id: canonical_tid,
                origin_node_id: rec.issuer_node_id.clone(),
                executor_node_id: cluster.local_node_id.clone(),
                project_id: rec.project_id.clone(),
                status: status.to_string(),
                summary: summary.to_string(),
                block_reason: block_reason.clone(),
                delivery_outcome,
                review_receipt,
                delivery_proof,
                lease_epoch: cluster.lease_epoch,
                sent_at_ms: now,
            };
            apply_ticket_report(cluster, &report, now).map_err(KernelError::Invalid)?;
            let payload = serde_json::to_value(&report)
                .map_err(|error| KernelError::Invalid(format!("ticket report serialization failed: {error}")))?;
            enqueue_outbox_item(
                cluster,
                PendingClusterOutboxItem {
                    id: msg_id,
                    target_node_id: rec.issuer_node_id.clone(),
                    topic: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
                    payload,
                    created_at_ms: now,
                },
            );
            Ok(report)
        })?;
        self.try_persist_cluster_state()?;
        self.gateway_broadcast("cluster.updated", json!({ "cluster": self.cluster_status() }));

        if tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(self);
            let target = report.origin_node_id.clone();
            tokio::spawn(async move {
                rt.flush_cluster_outbox_for_peer(&target).await;
            });
        }

        Ok(json!({
            "ok": true,
            "queuedForReconnect": true,
            "report": report,
        }))
    }

    /// Receives a cross-machine Ticket return report (`completed` or `blocked`) on `ActiveCeo`,
    /// closing any local structured `originTicketId` through `resolve_or_reject_ticket` and waking
    /// the originating task / `global:ceo` so cross-machine dispatches never hang unclosed.
    pub fn receive_cross_machine_ticket_report(
        self: &Arc<Self>,
        report: ClusterTicketReport,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        if report.origin_node_id != self.read_cluster().local_node_id {
            return Err(KernelError::Invalid("ticket report is addressed to a different origin node".into()));
        }
        let already_applied = self.read_cluster().remote_tickets.get(&report.ticket_id)
            .is_some_and(|record| record.last_report_idempotency_key.as_deref() == Some(report.idempotency_key.as_str()));
        let mut preview = self.read_cluster().clone();
        let next_status = apply_ticket_report(&mut preview, &report, now).map_err(KernelError::Invalid)?;
        if already_applied {
            return Ok(json!({
                "ok": true,
                "duplicate": true,
                "ticketId": report.ticket_id,
                "status": next_status,
                "localTicketSettled": next_status == CrossMachineTicketStatus::Completed,
            }));
        }
        let status_label = match next_status {
            CrossMachineTicketStatus::Completed => "已完成",
            CrossMachineTicketStatus::Blocked => "受阻待决策",
            _ => "已更新",
        };
        let reason_line = report
            .block_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|r| format!("\n阻塞原因：{r}"))
            .unwrap_or_default();
        let report_msg = format!(
            "[跨机器回报 · 节点 {} · {}] {}\n{}{}",
            report.executor_node_id,
            status_label,
            report.ticket_id,
            report.summary,
            reason_line
        );
        let remote_actor = format!("remote:{}", report.executor_node_id);
        let mut local_ticket_settled = false;
        let mut origin_task_id = None;
        match next_status {
            CrossMachineTicketStatus::Completed => {
                let ticket = self.get_structured_ticket(&report.ticket_id)
                    .ok_or_else(|| KernelError::Invalid("origin ticket not found for report".into()))?;
                origin_task_id = ticket.from_task_id.clone();
                if let Some(origin_tid) = origin_task_id.as_deref() {
                    let delivery_id = format!("remote-ticket-report:{}", report.idempotency_key);
                    let already_delivered = self.store.replay(&self.store.journal_path(origin_tid))
                        .iter()
                        .any(|entry| entry.kind == "task.input"
                            && entry.data.get("deliveryEventId").and_then(|value| value.as_str()) == Some(delivery_id.as_str()));
                    let origin_task = self.get_task(origin_tid)
                        .ok_or_else(|| KernelError::Invalid("origin task for remote report is missing".into()))?;
                    if (origin_task.snapshot.archived || origin_task.snapshot.stage == Some(ha_types::TaskStage::Closed))
                        && !already_delivered
                    {
                        return Err(KernelError::Invalid("origin task is closed before remote report delivery".into()));
                    }
                }
                self.record_remote_ticket_report_evidence(
                    &report.ticket_id,
                    &report.idempotency_key,
                    &report.summary,
                    report.delivery_outcome,
                    report.review_receipt.as_ref(),
                    report.delivery_proof.as_ref(),
                )?;
                if !matches!(ticket.kind.as_str(), "simple" | "fast" | "search" | "discussion") {
                    let outcome = report.delivery_outcome.ok_or_else(|| KernelError::Invalid("engineering report is missing delivery outcome".into()))?;
                    let receipt = report.review_receipt.as_ref().ok_or_else(|| KernelError::Invalid("engineering report is missing ReviewReceipt".into()))?;
                    let settled = self.get_structured_ticket(&report.ticket_id)
                        .ok_or_else(|| KernelError::Invalid("origin ticket disappeared while attaching ReviewReceipt".into()))?;
                    if settled.status.is_terminal() {
                        if settled.resolution.as_deref() != Some(report.summary.as_str())
                            || !settled.review_receipts.iter().any(|saved| saved.receipt_id == receipt.receipt_id)
                            || !self.has_remote_ticket_report_id(&report.ticket_id, &report.idempotency_key)
                        {
                            return Err(KernelError::Invalid("origin ticket has a conflicting prior settlement".into()));
                        }
                    } else {
                        self.resolve_remote_ticket_report(
                            &report.ticket_id,
                            &remote_actor,
                            &report.summary,
                            Some(outcome),
                            &report.idempotency_key,
                        )?;
                    }
                } else {
                    if ticket.status.is_terminal() {
                        if ticket.resolution.as_deref() != Some(report.summary.as_str())
                            || !self.has_remote_ticket_report_id(&report.ticket_id, &report.idempotency_key)
                        {
                            return Err(KernelError::Invalid("origin ticket has a conflicting prior settlement".into()));
                        }
                    } else {
                        self.resolve_remote_ticket_report(
                            &report.ticket_id,
                            &remote_actor,
                            &report.summary,
                            report.delivery_outcome,
                            &report.idempotency_key,
                        )?;
                    }
                }
                if let Some(origin_tid) = origin_task_id.as_deref() {
                    let delivery_id = format!("remote-ticket-report:{}", report.idempotency_key);
                    let already_delivered = self.store.replay(&self.store.journal_path(origin_tid))
                        .iter()
                        .any(|entry| entry.kind == "task.input"
                            && entry.data.get("deliveryEventId").and_then(|value| value.as_str()) == Some(delivery_id.as_str()));
                    let origin_task = self.get_task(origin_tid)
                        .ok_or_else(|| KernelError::Invalid("origin task for remote report is missing".into()))?;
                    if (origin_task.snapshot.archived || origin_task.snapshot.stage == Some(ha_types::TaskStage::Closed))
                        && !already_delivered
                    {
                        return Err(KernelError::Invalid("origin task is closed before remote report delivery".into()));
                    }
                    if !already_delivered {
                        let callback = format!(
                            "[跨机器交付回执 · 节点 {} · 已完成] {}\n{}",
                            report.executor_node_id, report.ticket_id, report.summary,
                        );
                        let woke = self.wake_task_with_correlated_input(
                            origin_tid,
                            &callback,
                            &format!("ticket.callback: {}", report.ticket_id),
                            None,
                            "ticket_wakeup",
                            Some(&delivery_id),
                        )?;
                        if !woke {
                            let delivered_after_wake = self.store.replay(&self.store.journal_path(origin_tid))
                                .iter()
                                .any(|entry| entry.kind == "task.input"
                                    && entry.data.get("deliveryEventId").and_then(|value| value.as_str()) == Some(delivery_id.as_str()));
                            if !delivered_after_wake {
                                return Err(KernelError::Invalid("origin task did not consume remote report".into()));
                            }
                        }
                    }
                }
                local_ticket_settled = true;
            }
            CrossMachineTicketStatus::Blocked => {
                self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                    target_agent_key: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
                    project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                    category: ha_types::InboxCategory::Approval,
                    priority: ha_types::InboxPriority::P1,
                    title: format!("跨机器 Ticket {} 受阻待裁决", report.ticket_id),
                    summary: report_msg.chars().take(600).collect(),
                    source: remote_actor.clone(),
                    dedupe_key: Some(format!("remote_ticket_blocked:{}", report.ticket_id)),
                    ref_task_id: None,
                    ref_ticket_id: Some(report.ticket_id.clone()),
                })?;
            }
            _ => {}
        }
        self.mutate_cluster(|cluster| apply_ticket_report(cluster, &report, now))
            .map_err(KernelError::Invalid)?;
        self.try_persist_cluster_state()?;
        if next_status == CrossMachineTicketStatus::Blocked
            && self.wake_idle_ticket_holder(
                ha_types::DEFAULT_CEO_AGENT_KEY,
                Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                "cross_machine_ticket_blocked",
                &report_msg,
            )
        {
            self.drain_queue();
        }
        if next_status != CrossMachineTicketStatus::Completed || origin_task_id.is_none() {
            self.gateway_append_chat("system", &report_msg, Some(ha_types::DEFAULT_CEO_AGENT_KEY), None, &[]);
            self.send_agent_comm(
                &remote_actor,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                &format!("跨机器 Ticket {} {}", report.ticket_id, status_label),
                &report_msg,
            )?;
        }
        self.gateway_broadcast("cluster.updated", json!({ "cluster": self.cluster_status() }));
        Ok(json!({
            "ok": true,
            "ticketId": report.ticket_id,
            "status": next_status,
            "localTicketSettled": local_ticket_settled,
        }))
    }

    /// Flushes queued `pending_outbox` items for a peer once it reconnects.
    pub(crate) async fn flush_cluster_outbox_for_peer(&self, peer_node_id: &str) {
        let items: Vec<_> = self.read_cluster().pending_outbox.iter()
            .filter(|item| item.target_node_id == peer_node_id)
            .cloned()
            .collect();
        if items.is_empty() {
            return;
        }
        for item in items {
            if self
                .send_remote_envelope(&item.target_node_id, &item.topic, item.payload.clone(), "reliable")
                .await
                .is_ok()
            {
                self.mutate_cluster(|cluster| {
                    cluster.pending_outbox.retain(|pending| pending.id != item.id);
                });
                self.persist_cluster_state();
            }
        }
    }

    pub(crate) async fn relay_cluster_envelope_to_peers(&self, env: &ClusterEnvelope) {
        let targets: Vec<String> = if let Some(ref to) = env.to_node_id {
            vec![to.clone()]
        } else {
            let cluster = self.read_cluster();
            cluster
                .peers
                .values()
                .filter(|p| p.online && p.node_id != cluster.local_node_id)
                .map(|p| p.node_id.clone())
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        let payload = serde_json::to_value(env).unwrap_or_else(|_| json!({}));
        for target_dev in targets {
            let _ = self
                .send_remote_envelope(&target_dev, CLUSTER_PROTOCOL_VERSION, payload.clone(), "best_effort")
                .await;
        }
    }

    /// Pushes local `InfraSyncSnapshot` directly to the configured central CEO HTTP endpoint (`--ceo-url`).
    pub async fn sync_with_ceo_url(&self, ceo_url: &str) -> Result<Value, String> {
        let base = ceo_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return Err("ceo_url is empty".into());
        }
        let snap = self.build_local_infra_envelope(ClusterEnvelopeKind::InfraSyncSnapshot, None);
        let url = format!("{base}/api/cluster/envelope");
        let resp = self
            .client
            .post(&url)
            .header("x-ha-node-id", &snap.from_node_id)
            .json(&snap)
            .send()
            .await
            .map_err(|e| format!("ceo_url post failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("ceo_url returned HTTP {}", resp.status()));
        }
        let body = resp.json::<Value>().await.unwrap_or_else(|_| json!({ "ok": true }));
        let now = now_epoch_ms();
        self.mutate_cluster(|cluster| {
            cluster.last_ceo_heartbeat_ms = now;
            if let Some(ceo_id) = body
                .get("activeCeoNodeId")
                .or_else(|| body.get("localNodeId"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                cluster.active_ceo_node_id = Some(ceo_id.to_string());
            }
        });
        Ok(body)
    }

    /// Background Infrastructure Sync & Heartbeat loop (every 15s, zero LLM tokens):
    /// - Active CEO broadcasts `CeoHeartbeat` with local project summary to all online peers.
    /// - Local President monitors 45s lease TTL (auto-promoting on Active CEO loss) and
    ///   pushes `InfraSyncSnapshot` (project registry + task counts) to Active CEO via
    ///   direct `--ceo-url` HTTP (when configured) and/or ZTerm relay.
    pub fn receive_provider_error_report(
        self: &Arc<Self>,
        report: ProviderErrorReport,
    ) -> Result<Value, KernelError> {
        let dedup_tag = format!(
            "[provider-error:{}:{}:{}]",
            report.source_node_id.trim(),
            report.provider_id.trim(),
            report.code.trim()
        );
        let existing_open_tid = {
            let (tasks, _) = self.task_and_cluster_snapshot();
            tasks.iter().find_map(|t| {
                let is_open = !t.archived && t.stage != Some(ha_types::TaskStage::Closed);
                let is_ceo = t.agent_key.as_deref() == Some(ha_types::DEFAULT_CEO_AGENT_KEY)
                    || t.current_owner.as_deref() == Some(ha_types::DEFAULT_CEO_AGENT_KEY);
                let is_monitor = t
                    .dispatch_purpose
                    .as_ref()
                    .is_some_and(|dp| dp.kind == ha_types::DispatchPurposeKind::ProviderMonitor);
                if is_open && is_ceo && is_monitor && t.directive.contains(&dedup_tag) {
                    Some(t.task_id.clone())
                } else {
                    None
                }
            })
        };
        if let Some(existing_tid) = existing_open_tid {
            self.gateway_broadcast(
                "provider.error_reported",
                json!({
                    "deduplicated": true,
                    "ceoTaskId": existing_tid,
                    "sourceNodeId": report.source_node_id,
                    "providerId": report.provider_id,
                    "code": report.code,
                }),
            );
            return Ok(json!({
                "ok": true,
                "deduplicated": true,
                "ceoTaskId": existing_tid,
            }));
        }

        let tried = if report.tried_providers.is_empty() {
            "无".to_string()
        } else {
            report.tried_providers.join(", ")
        };
        let proj_str = report.project_id.as_deref().unwrap_or("global");
        let tkt_str = report.ticket_id.as_deref().unwrap_or("无");
        let sample_str = report.error_sample_path.as_deref().unwrap_or("无");
        let title = format!(
            "Provider 异常处置：[{}] {} ({})",
            report.source_node_id, report.provider_id, report.code
        );
        let directive = format!(
            "[Provider 异常上报] {dedup_tag}\n\
             - 来源节点：{node}\n\
             - 受损任务：{tid}（「{ttitle}」）\n\
             - 所属项目 / Agent：{proj} / {agent}\n\
             - 关联 Ticket：{tkt}\n\
             - Provider / Model：{prov} / {model}\n\
             - 错误码：{code}\n\
             - 已尝试 Provider：{tried}\n\
             - 错误样本：{sample}\n\
             - 错误详情：{msg}\n\n\
             请 CEO 按 Provider 异常处置规则立即排查并处理（严禁将该错误甩回同一故障节点或伪造人类权限审批）：\n\
             1) 诊断根因（例如远端节点缺少本地 RCC 代理 127.0.0.1:4444、网络/鉴权/配额异常或模型路由不可用）；\n\
             2) 按 CEO 专项规则自动修复（如通过 remote.exec 修正远端 provider 配置/代理，或切换健康 providerId 重派受损任务）；\n\
             3) 仅当所有自动修复路径失败或需要用户提供凭据/配额决策时，通过 ask.user 给出明确根因与备选方案。",
            node = report.source_node_id,
            tid = report.task_id,
            ttitle = report.task_title,
            proj = proj_str,
            agent = report.agent_key,
            tkt = tkt_str,
            prov = report.provider_id,
            model = report.model,
            code = report.code,
            tried = tried,
            sample = sample_str,
            msg = report.message,
        );
        let from_sender = format!("remote:{}:{}", report.source_node_id, report.agent_key);
        let _ = self.send_agent_comm(
            &from_sender,
            ha_types::DEFAULT_CEO_AGENT_KEY,
            &title,
            &directive,
        );
        let created = self.gateway_create_task(
            crate::TaskCreateInput {
                title,
                directive,
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                parent_task_id: None,
                ticket_id: report.ticket_id.clone(),
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::ProviderMonitor,
                    source_task_id: Some(report.task_id.clone()),
                    target_id: Some(report.provider_id.clone()),
                    scope_ids: Vec::new(),
                }),
                initial_owner: Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string()),
                workspace_cwd: None,
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        )?;
        self.gateway_broadcast(
            "provider.error_reported",
            json!({
                "deduplicated": false,
                "ceoTaskId": created.snapshot.task_id,
                "sourceNodeId": report.source_node_id,
                "providerId": report.provider_id,
                "code": report.code,
            }),
        );
        Ok(json!({
            "ok": true,
            "deduplicated": false,
            "ceoTaskId": created.snapshot.task_id,
        }))
    }

    /// Routes any terminal provider error to the cluster's Active CEO (`global:ceo`).
    /// - On the Active CEO node: invokes `receive_provider_error_report` directly (skipping
    ///   recursive self-reports when `global:ceo` itself failed).
    /// - On a remote `local_president` node: forwards via direct HTTP `POST /api/cluster/provider-error`
    ///   with durable ZTerm `provider.error` envelope fallback.
    pub fn report_provider_error_to_active_ceo(self: &Arc<Self>, report: ProviderErrorReport) {
        let (is_ceo, active_ceo_id, ceo_http_url) = {
            let cluster = self.read_cluster();
            let is_ceo = cluster.role == ClusterNodeRole::ActiveCeo;
            let ceo_id = cluster.active_ceo_node_id.clone();
            let http_url = self.configured_ceo_url()
                .or_else(|| {
                    ceo_id.as_deref().and_then(|id| {
                        cluster
                            .peers
                            .get(id)
                            .and_then(|p| p.endpoint_url.clone())
                    })
                })
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty());
            (is_ceo, ceo_id, http_url)
        };

        if is_ceo {
            if report.agent_key == ha_types::DEFAULT_CEO_AGENT_KEY
                || report.task_title.starts_with("Provider 异常处置：")
            {
                return;
            }
            let _ = self.receive_provider_error_report(report);
            return;
        }

        let rt = Arc::clone(self);
        tokio::spawn(async move {
            if let Some(base_url) = ceo_http_url {
                let url = format!("{base_url}/api/cluster/provider-error");
                if let Ok(resp) = rt
                    .client
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(6))
                    .json(&report)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        return;
                    }
                }
            }
            if let Some(ceo_id) = active_ceo_id {
                let _ = rt
                    .send_remote_envelope(&ceo_id, "provider.error", json!(report), "durable_queue")
                    .await;
            }
        });
    }

    /// Multi-level remote escalation: forwards an `ask.agent` question from a remote
    /// `local_president` node up to the cluster's Primary Global CEO (`global:ceo`) so the
    /// remote node never prompts a human directly.
    pub fn forward_remote_ask_to_active_ceo(
        self: &Arc<Self>,
        task_id: &str,
        task_title: &str,
        agent_key: &str,
        question: &str,
        options: &[String],
    ) {
        let (is_ceo, source_node_id, active_ceo_id, ceo_http_url) = {
            let cluster = self.read_cluster();
            let is_ceo = cluster.role == ClusterNodeRole::ActiveCeo;
            let source_node = cluster.local_node_id.clone();
            let ceo_id = cluster.active_ceo_node_id.clone();
            let http_url = self
                .configured_ceo_url()
                .or_else(|| {
                    ceo_id
                        .as_deref()
                        .and_then(|id| cluster.peers.get(id).and_then(|p| p.endpoint_url.clone()))
                })
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty());
            (is_ceo, source_node, ceo_id, http_url)
        };
        if is_ceo {
            return;
        }
        let opts_block = if options.is_empty() {
            String::new()
        } else {
            format!("\n可选方案：{}", options.join(" / "))
        };
        let subject = format!("[远程节点请示 · {source_node_id}] {task_title}");
        let body = format!(
            "来源节点：{source_node_id}\n来源 Agent：{agent_key}\n远端任务：{task_id}\n\n请示内容：\n{question}{opts_block}\n\n请全局 CEO 按紧急程度自主裁决并回复/处置；做出决策后向用户简短汇报，仅在确实紧急或无法自决时再通知询问用户。"
        );
        let remote_sender = format!("remote:{source_node_id}:{agent_key}");
        let agent_key_owned = agent_key.to_string();
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            if let Some(base_url) = ceo_http_url {
                let (url, payload) = Self::build_remote_agent_comm_op_request(
                    &base_url,
                    &remote_sender,
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    &subject,
                    &body,
                );
                if let Ok(resp) = rt
                    .client
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(8))
                    .json(&payload)
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        return;
                    }
                }
            }
            if let Some(ceo_id) = active_ceo_id {
                let _ = rt
                    .send_remote_envelope(
                        &ceo_id,
                        "comm.send",
                        json!({
                            "toAgentKey": ha_types::DEFAULT_CEO_AGENT_KEY,
                            "fromAgentKey": agent_key_owned,
                            "subject": subject,
                            "body": body,
                        }),
                        "durable_queue",
                    )
                    .await;
            }
        });
    }

    pub(crate) fn build_remote_agent_comm_op_request(
        base_url: &str,
        from_agent_key: &str,
        to_agent_key: &str,
        subject: &str,
        body: &str,
    ) -> (String, Value) {
        let mut encoded_from = String::with_capacity(from_agent_key.len() + 8);
        for b in from_agent_key.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    encoded_from.push(b as char);
                }
                _ => encoded_from.push_str(&format!("%{b:02X}")),
            }
        }
        let base = base_url.trim().trim_end_matches('/');
        let url = format!("{base}/api/op/agent/{encoded_from}");
        let payload = json!({
            "op": "comm",
            "toAgentKey": to_agent_key,
            "subject": subject,
            "body": body,
        });
        (url, payload)
    }
}

#[cfg(test)]
mod sync_route_tests {
    use super::*;

    #[test]
    fn remote_agent_comm_op_request_targets_unified_resource_op_route() {
        let (url, payload) = KernelRuntime::build_remote_agent_comm_op_request(
            "https://ceo.humanagent.internal/",
            "remote:node-a:proj-1:implicit",
            ha_types::DEFAULT_CEO_AGENT_KEY,
            "请示",
            "需要裁决",
        );
        assert_eq!(
            url,
            "https://ceo.humanagent.internal/api/op/agent/remote%3Anode-a%3Aproj-1%3Aimplicit"
        );
        assert_eq!(payload["op"], "comm");
        assert_eq!(payload["toAgentKey"], ha_types::DEFAULT_CEO_AGENT_KEY);
        assert_eq!(payload["subject"], "请示");
        assert_eq!(payload["body"], "需要裁决");

        let (storage_url, storage_payload) = KernelRuntime::build_remote_agent_comm_op_request(
            "https://ceo.humanagent.internal",
            "system:storage-retention",
            ha_types::DEFAULT_CEO_AGENT_KEY,
            "存储告警",
            "超过阈值",
        );
        assert_eq!(
            storage_url,
            "https://ceo.humanagent.internal/api/op/agent/system%3Astorage-retention"
        );
        assert_eq!(storage_payload["op"], "comm");
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderErrorReport {
    pub source_node_id: String,
    pub task_id: String,
    pub task_title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub agent_key: String,
    pub provider_id: String,
    pub model: String,
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub tried_providers: Vec<String>,
    #[serde(default)]
    pub ticket_id: Option<String>,
    #[serde(default)]
    pub error_sample_path: Option<String>,
}
