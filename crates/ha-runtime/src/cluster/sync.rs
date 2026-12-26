use std::sync::Arc;
use super::*;
use ha_operators::subjects::s3_cluster_ticket_sync::{
    adjudicate_post_evidence_ticket_resolution, build_cluster_ticket_dispatch_and_record,
    build_cluster_ticket_report_and_outbox, build_remote_agent_comm_op_request_pure,
    evaluate_cluster_ticket_delivery_facts_pure, plan_remote_ask_to_ceo_forward,
    resolve_cluster_active_ceo_route, resolve_peer_relay_targets,
    s3_incoming_ticket_report_settlement_plan, s3_remote_ticket_recovery_plan,
    s9_provider_error_intake_plan, should_skip_recursive_ceo_provider_error,
    validate_existing_origin_ticket_for_dispatch, IncomingTicketReportContext,
    IncomingTicketReportPlan, IncomingTicketReportRequest, PostEvidenceTicketResolutionPlan,
    ProviderErrorIntakeContext, ProviderErrorIntakePlan, ProviderErrorIntakeRequest,
    RemoteTicketRecoveryContext, RemoteTicketRecoveryPlan, RemoteTicketRecoveryRequest,
    DEFAULT_CLUSTER_SYNC_POLICY_TABLE,
};
pub use ha_operators::subjects::s3_cluster_ticket_sync::ProviderErrorReport;
use lease::now_epoch_ms;
use pipeline_runtime::ontology::CompositeChip;

type ClusterTicketDeliveryFacts = (
    Option<ha_types::DeliveryOutcome>,
    Option<ha_types::ReviewReceipt>,
    Option<ha_types::RemoteDeliveryProof>,
);

fn cluster_ticket_delivery_facts(
    rt: &KernelRuntime,
    remote: &CrossMachineTicketRecord,
    status: &str,
) -> Result<ClusterTicketDeliveryFacts, KernelError> {
    let local_ticket = rt.get_structured_ticket(remote.local_task_id.as_deref().unwrap_or(""));
    let exec_task = local_ticket
        .as_ref()
        .and_then(|t| t.linked_task_id.as_deref())
        .and_then(|tid| rt.get_task(tid).map(|v| v.snapshot));
    let candidate_report_path = match (local_ticket.as_ref(), exec_task.as_ref()) {
        (Some(lt), Some(et)) => lt
            .review_receipts
            .iter()
            .chain(et.review_receipts.iter()).rfind(|r| {
                r.verdict == "ok"
                    && r.reviewed_task_id.as_deref() == Some(et.task_id.as_str())
                    && r.reviewed_delivery_version == Some(et.delivery_version)
            })
            .and_then(|r| r.report_path.clone()),
        _ => None,
    };
    let preprobed = candidate_report_path
        .as_deref()
        .map(|p| crate::review_gate::probe_review_report_file(Some(p)));
    evaluate_cluster_ticket_delivery_facts_pure(
        remote,
        status,
        local_ticket.as_ref(),
        exec_task.as_ref(),
        preprobed,
    )
    .map_err(KernelError::Invalid)
}

impl KernelRuntime {
    pub(crate) fn recover_terminal_cross_machine_ticket_reports(
        self: &Arc<Self>,
    ) -> Result<(), KernelError> {
        let cluster = self.cluster_status();
        let mut errors = Vec::new();
        for remote in cluster.remote_tickets.values() {
            if let Err(error) =
                self.recover_terminal_cross_machine_ticket_report(remote, &cluster.local_node_id)
            {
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
        let local_ticket = remote
            .local_task_id
            .as_deref()
            .and_then(|ltid| self.get_structured_ticket(ltid));
        let plan = {
            let ctx = RemoteTicketRecoveryContext {
                remote,
                local_node_id,
                local_ticket: local_ticket.as_ref(),
            };
            let res = s3_remote_ticket_recovery_plan().run(
                &ctx,
                RemoteTicketRecoveryRequest {
                    enforce_inbound_only: true,
                },
            )?;
            res
        };
        if let RemoteTicketRecoveryPlan::SendReport {
            remote_ticket_id,
            status,
            summary,
        } = plan
        {
            self.send_cross_machine_ticket_report(&remote_ticket_id, status, &summary, None)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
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
            return Err(KernelError::Invalid("projectId and title are required".into()));
        }
        let admission =
            ha_operators::fsm::evaluate_dispatch_kind_admission(Some(kind), None, None, None, None)
                .map_err(KernelError::Invalid)?;
        if self.read_cluster().role != ClusterNodeRole::ActiveCeo {
            return Err(KernelError::Invalid(
                "only active_ceo can originate cross-machine ticket dispatch".into(),
            ));
        }
        let _admitted_route = self.admit_cluster_route_with_options(
            target,
            CLUSTER_TICKET_DISPATCH_PROTOCOL,
            false,
            true,
        )?;

        let ticket_id = explicit_ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                KernelError::Invalid(
                    "cross-machine dispatch requires a stable origin Ticket id".into(),
                )
            })?;
        let origin_ticket = match self.get_structured_ticket(ticket_id) {
            Some(existing) => {
                validate_existing_origin_ticket_for_dispatch(
                    &existing,
                    target,
                    pid,
                    kind,
                    clean_title,
                    clean_dir,
                    origin_task_id,
                    bug_ids,
                )
                .map_err(KernelError::Invalid)?;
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

        let msg_id = format!("ctd-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let dispatch = self.mutate_cluster(|cluster| -> Result<_, KernelError> {
            let (dispatch, record, outbox) = build_cluster_ticket_dispatch_and_record(
                cluster,
                &origin_ticket.ticket_id,
                target,
                pid,
                clean_title,
                clean_dir,
                kind,
                bug_ids,
                parent_ticket_id,
                msg_id,
                now,
            )
            .map_err(KernelError::Invalid)?;
            cluster
                .remote_tickets
                .insert(record.ticket_id.clone(), record);
            enqueue_outbox_item(cluster, outbox);
            Ok(dispatch)
        })?;

        self.try_persist_cluster_state()?;
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));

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

    /// Receives a cross-machine Ticket dispatch on `LocalPresident`, enforces `lease_epoch`
    /// fencing, and idempotently registers a local structured ticket.
    pub fn receive_cross_machine_ticket_dispatch(
        self: &Arc<Self>,
        dispatch: ClusterTicketDispatch,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let lock_path = self.data_root().join("cluster-ticket-receive.lock");
        self.store.with_path_lock(&lock_path, || {
            let mut preview = self.read_cluster().clone();
            record_incoming_ticket_dispatch(&mut preview, &dispatch, None, now)
                .map_err(KernelError::Invalid)?;
            let remote_from = ha_types::agent_key_for_project(
                &format!("remote:{}", dispatch.issuer_node_id),
                ha_types::ConsoleAgentRole::Ceo,
            );
            let created_local_ticket_id = self
                .create_structured_ticket_with_wakeup_opt(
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
                )?
                .ticket_id;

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
            self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));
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
            cluster
                .remote_tickets
                .get(ticket_id)
                .or_else(|| {
                    cluster
                        .remote_tickets
                        .values()
                        .find(|r| r.local_task_id.as_deref() == Some(ticket_id))
                })
                .cloned()
        }
        .ok_or_else(|| KernelError::Invalid(format!("remote ticket not found: {ticket_id}")))?;

        let (delivery_outcome, review_receipt, delivery_proof) =
            cluster_ticket_delivery_facts(self, &rec, status)?;
        let report = self.mutate_cluster(|cluster| -> Result<_, KernelError> {
            let (report, outbox) = build_cluster_ticket_report_and_outbox(
                cluster,
                &rec,
                ticket_id,
                status,
                summary,
                block_reason,
                delivery_outcome,
                review_receipt,
                delivery_proof,
                now,
            )
            .map_err(KernelError::Invalid)?;
            apply_ticket_report(cluster, &report, now).map_err(KernelError::Invalid)?;
            enqueue_outbox_item(cluster, outbox);
            Ok(report)
        })?;
        self.try_persist_cluster_state()?;
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));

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
    /// closing any local structured `originTicketId` and waking the originating task / `global:ceo`.
    pub fn receive_cross_machine_ticket_report(
        self: &Arc<Self>,
        report: ClusterTicketReport,
    ) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let origin_ticket = self.get_structured_ticket(&report.ticket_id);
        let delivery_id_probe = format!("remote-ticket-report:{}", report.idempotency_key);
        let (origin_task, origin_task_already_delivered) = match origin_ticket
            .as_ref()
            .and_then(|t| t.from_task_id.as_deref())
        {
            Some(origin_tid) => {
                let delivered = self.has_task_delivery_input(origin_tid, &delivery_id_probe);
                let task = self.get_task(origin_tid).map(|v| v.snapshot);
                (task, delivered)
            }
            None => (None, false),
        };

        let plan = {
            let cluster = self.read_cluster().clone();
            let ctx = IncomingTicketReportContext {
                policy: &DEFAULT_CLUSTER_SYNC_POLICY_TABLE,
                cluster: &cluster,
                report: &report,
                origin_ticket: origin_ticket.as_ref(),
                origin_task: origin_task.as_ref(),
                origin_task_already_delivered,
            };
            let res = s3_incoming_ticket_report_settlement_plan()
                .run(&ctx, IncomingTicketReportRequest { now_epoch_ms: now })
                .map_err(KernelError::Invalid)?;
            res
        };

        match plan {
            IncomingTicketReportPlan::Duplicate {
                ticket_id,
                next_status,
                local_ticket_settled,
            } => Ok(json!({
                "ok": true,
                "duplicate": true,
                "ticketId": ticket_id,
                "status": next_status,
                "localTicketSettled": local_ticket_settled,
            })),
            IncomingTicketReportPlan::Settle {
                next_status,
                remote_actor,
                status_label: _,
                report_msg,
                completed,
                blocked_inbox,
                wake_idle_ceo_on_blocked,
                notify_ceo_chat_and_comm,
                ceo_comm_subject,
            } => {
                let mut local_ticket_settled = false;
                if let Some(comp) = completed {
                    let ticket_before = origin_ticket.as_ref().ok_or_else(|| {
                        KernelError::Invalid("origin ticket not found for report".into())
                    })?;
                    self.record_remote_ticket_report_evidence(
                        &report.ticket_id,
                        &report.idempotency_key,
                        &report.summary,
                        report.delivery_outcome,
                        report.review_receipt.as_ref(),
                        report.delivery_proof.as_ref(),
                    )?;
                    let settled_after = self.get_structured_ticket(&report.ticket_id);
                    let has_persisted_id =
                        self.has_remote_ticket_report_id(&report.ticket_id, &report.idempotency_key);
                    let post_plan = adjudicate_post_evidence_ticket_resolution(
                        ticket_before,
                        settled_after.as_ref(),
                        &report,
                        comp.is_exempt_simple_kind,
                        has_persisted_id,
                    )
                    .map_err(KernelError::Invalid)?;
                    if let PostEvidenceTicketResolutionPlan::Resolve { outcome } = post_plan {
                        self.resolve_remote_ticket_report(
                            &report.ticket_id,
                            &remote_actor,
                            &report.summary,
                            outcome,
                            &report.idempotency_key,
                        )?;
                    }
                    if let Some(origin_tid) = comp.origin_task_id.as_deref() {
                        let already_delivered =
                            self.has_task_delivery_input(origin_tid, &comp.delivery_event_id);
                        let latest_origin = self.get_task(origin_tid).ok_or_else(|| {
                            KernelError::Invalid("origin task for remote report is missing".into())
                        })?;
                        if (latest_origin.snapshot.archived
                            || latest_origin.snapshot.stage == Some(ha_types::TaskStage::Closed))
                            && !already_delivered
                        {
                            return Err(KernelError::Invalid(
                                "origin task is closed before remote report delivery".into(),
                            ));
                        }
                        if !already_delivered {
                            let woke = self.wake_task_with_correlated_input(
                                origin_tid,
                                &comp.callback_message,
                                &comp.callback_summary,
                                None,
                                "ticket_wakeup",
                                Some(&comp.delivery_event_id),
                            )?;
                            if !woke
                                && !self.has_task_delivery_input(origin_tid, &comp.delivery_event_id)
                            {
                                return Err(KernelError::Invalid(
                                    "origin task did not consume remote report".into(),
                                ));
                            }
                        }
                    }
                    local_ticket_settled = true;
                }

                let mut blocked_wake_target: Option<(String, String)> = None;
                if let Some(inbox) = blocked_inbox {
                    blocked_wake_target =
                        Some((inbox.target_agent_key.clone(), inbox.project_id.clone()));
                    self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                        target_agent_key: inbox.target_agent_key,
                        project_id: Some(inbox.project_id),
                        category: ha_types::InboxCategory::Approval,
                        priority: ha_types::InboxPriority::P1,
                        title: inbox.title,
                        summary: inbox.summary,
                        source: inbox.source,
                        dedupe_key: Some(inbox.dedupe_key),
                        ref_task_id: None,
                        ref_ticket_id: Some(inbox.ref_ticket_id),
                    })?;
                }

                self.mutate_cluster(|cluster| apply_ticket_report(cluster, &report, now))
                    .map_err(KernelError::Invalid)?;
                self.try_persist_cluster_state()?;

                let mut woke_any_holder = false;
                if let Some((ref target_ak, ref proj_id)) = blocked_wake_target {
                    if target_ak != ha_types::DEFAULT_CEO_AGENT_KEY
                        && self.wake_idle_ticket_holder(
                            target_ak,
                            Some(proj_id.as_str()),
                            "cross_machine_ticket_blocked",
                            &report_msg,
                        )
                    {
                        woke_any_holder = true;
                    }
                }
                if wake_idle_ceo_on_blocked
                    && self.wake_idle_ticket_holder(
                        ha_types::DEFAULT_CEO_AGENT_KEY,
                        Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        "cross_machine_ticket_blocked",
                        &report_msg,
                    )
                {
                    woke_any_holder = true;
                }
                if woke_any_holder {
                    self.drain_queue();
                }
                if notify_ceo_chat_and_comm {
                    self.append_chat(
                        "system",
                        &report_msg,
                        Some(ha_types::DEFAULT_CEO_AGENT_KEY),
                        None,
                        &[],
                    );
                    self.send_agent_comm(
                        &remote_actor,
                        ha_types::DEFAULT_CEO_AGENT_KEY,
                        &ceo_comm_subject,
                        &report_msg,
                    )?;
                }
                self.broadcast_update(
                    "cluster.updated",
                    json!({ "cluster": self.cluster_status() }),
                );
                Ok(json!({
                    "ok": true,
                    "ticketId": report.ticket_id,
                    "status": next_status,
                    "localTicketSettled": local_ticket_settled,
                }))
            }
        }
    }

    fn has_task_delivery_input(&self, task_id: &str, delivery_event_id: &str) -> bool {
        self.store
            .replay(&self.store.journal_path(task_id))
            .iter()
            .any(|entry| {
                entry.kind == "task.input"
                    && entry.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(delivery_event_id)
            })
    }

    /// Flushes queued `pending_outbox` items for a peer once it reconnects.
    pub(crate) async fn flush_cluster_outbox_for_peer(&self, peer_node_id: &str) {
        let items: Vec<_> = self
            .read_cluster()
            .pending_outbox
            .iter()
            .filter(|item| item.target_node_id == peer_node_id)
            .cloned()
            .collect();
        for item in items {
            if self
                .send_remote_envelope(
                    &item.target_node_id,
                    &item.topic,
                    item.payload.clone(),
                    "reliable",
                )
                .await
                .is_ok()
            {
                self.mutate_cluster(|cluster| {
                    cluster
                        .pending_outbox
                        .retain(|pending| pending.id != item.id);
                });
                self.persist_cluster_state();
            }
        }
    }

    pub(crate) async fn relay_cluster_envelope_to_peers(&self, env: &ClusterEnvelope) {
        let (local_node_id, targets) = {
            let cluster = self.read_cluster();
            (
                cluster.local_node_id.clone(),
                resolve_peer_relay_targets(&cluster, env),
            )
        };
        if targets.is_empty() {
            return;
        }
        let payload = serde_json::to_value(env).unwrap_or_else(|_| json!({}));
        for target_dev in targets {
            if ha_operators::cache_slot_op::is_local_cluster_relay_target(
                &target_dev,
                &local_node_id,
            ) {
                continue;
            }
            let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
            let in_cooldown = self
                .cluster_relay_backoff
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&target_dev)
                .is_some_and(|(until_ms, _)| now_ms < *until_ms);
            if in_cooldown {
                continue;
            }
            match self
                .send_remote_envelope(
                    &target_dev,
                    CLUSTER_PROTOCOL_VERSION,
                    payload.clone(),
                    "best_effort",
                )
                .await
            {
                Ok(_) => {
                    self.cluster_relay_backoff
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&target_dev);
                }
                Err(err) => {
                    let next_failures = {
                        let mut map = self
                            .cluster_relay_backoff
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let entry = map.entry(target_dev.clone()).or_insert((0, 0));
                        entry.1 = entry.1.saturating_add(1);
                        let delay_ms = ha_operators::cache_slot_op::cluster_relay_backoff_ms(entry.1);
                        entry.0 = now_ms.saturating_add(delay_ms);
                        (entry.1, delay_ms / 1000)
                    };
                    if next_failures.0 == 1 || next_failures.0 % 10 == 0 {
                        eprintln!(
                            "[ha-runtime][cluster] relay_cluster_envelope_to_peers to {target_dev} failed (streak={}, backoff={}s): {err}",
                            next_failures.0, next_failures.1
                        );
                    }
                }
            }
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
        let body = resp
            .json::<Value>()
            .await
            .unwrap_or_else(|_| json!({ "ok": true }));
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

    /// Receives a provider error report on Active CEO, deduplicating open monitor tasks via
    /// `S9ProviderErrorIntakePlan`.
    pub fn receive_provider_error_report(
        self: &Arc<Self>,
        report: ProviderErrorReport,
    ) -> Result<Value, KernelError> {
        let plan = {
            let (tasks, _) = self.task_and_cluster_snapshot();
            let ctx = ProviderErrorIntakeContext {
                report: &report,
                tasks: &tasks,
            };
            let res = s9_provider_error_intake_plan()
                .run(&ctx, ProviderErrorIntakeRequest { allow_dedup: true })
                .map_err(KernelError::Invalid)?;
            res
        };

        match plan {
            ProviderErrorIntakePlan::Deduplicated {
                existing_ceo_task_id,
                ..
            } => {
                self.broadcast_update(
                    "provider.error_reported",
                    json!({
                        "deduplicated": true,
                        "ceoTaskId": existing_ceo_task_id,
                        "sourceNodeId": report.source_node_id,
                        "providerId": report.provider_id,
                        "code": report.code,
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "deduplicated": true,
                    "ceoTaskId": existing_ceo_task_id,
                }))
            }
            ProviderErrorIntakePlan::CreateCeoMonitorTask {
                from_sender,
                title,
                directive,
                project_id,
                ticket_id,
                dispatch_purpose,
                agent_key,
                ..
            } => {
                if let Err(err) = self.send_agent_comm(&from_sender, &agent_key, &title, &directive)
                {
                    eprintln!(
                        "[ha-runtime][cluster] send_agent_comm to {agent_key} failed: {err}"
                    );
                }
                let created = self.create_task(
                    crate::TaskCreateInput {
                        title,
                        directive,
                        project_id: Some(project_id),
                        parent_task_id: None,
                        ticket_id,
                        dispatch_purpose: Some(dispatch_purpose),
                        initial_owner: Some(agent_key.clone()),
                        agent_key: Some(agent_key),
                        workspace_cwd: None,
                        ..Default::default()
                    },
                    true,
                    crate::CreateTrustLevel::Internal,
                )?;
                self.broadcast_update(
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
        }
    }

    /// Routes any terminal provider error to the cluster's Active CEO (`global:ceo`).
    pub fn report_provider_error_to_active_ceo(self: &Arc<Self>, report: ProviderErrorReport) {
        let route = {
            let cluster = self.read_cluster();
            resolve_cluster_active_ceo_route(&cluster, self.configured_ceo_url())
        };
        if route.is_active_ceo {
            if !should_skip_recursive_ceo_provider_error(&report) {
                if let Err(err) = self.receive_provider_error_report(report) {
                    eprintln!(
                        "[ha-runtime][cluster] receive_provider_error_report failed: {err}"
                    );
                }
            }
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            if let Some(base_url) = route.ceo_http_url {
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
            if let Some(ceo_id) = route.active_ceo_id {
                if let Err(err) = rt
                    .send_remote_envelope(&ceo_id, "provider.error", json!(report), "durable_queue")
                    .await
                {
                    eprintln!(
                        "[ha-runtime][cluster] report_provider_error_to_active_ceo to {ceo_id} failed: {err}"
                    );
                }
            }
        });
    }

    /// Multi-level remote escalation: forwards an `ask.agent` question from a remote
    /// `local_president` node up to the cluster's Primary Global CEO (`global:ceo`).
    pub fn forward_remote_ask_to_active_ceo(
        self: &Arc<Self>,
        task_id: &str,
        task_title: &str,
        agent_key: &str,
        question: &str,
        options: &[String],
    ) {
        let route = {
            let cluster = self.read_cluster();
            resolve_cluster_active_ceo_route(&cluster, self.configured_ceo_url())
        };
        if route.is_active_ceo {
            return;
        }
        let ask_plan = plan_remote_ask_to_ceo_forward(
            &route.local_node_id,
            task_id,
            task_title,
            agent_key,
            question,
            options,
        );
        let agent_key_owned = agent_key.to_string();
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            if let Some(base_url) = route.ceo_http_url {
                let (url, payload) = Self::build_remote_agent_comm_op_request(
                    &base_url,
                    &ask_plan.remote_sender,
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    &ask_plan.subject,
                    &ask_plan.body,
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
            if let Some(ceo_id) = route.active_ceo_id {
                if let Err(err) = rt
                    .send_remote_envelope(
                        &ceo_id,
                        "comm.send",
                        json!({
                            "toAgentKey": ha_types::DEFAULT_CEO_AGENT_KEY,
                            "fromAgentKey": agent_key_owned,
                            "subject": ask_plan.subject,
                            "body": ask_plan.body,
                        }),
                        "durable_queue",
                    )
                    .await
                {
                    eprintln!(
                        "[ha-runtime][cluster] forward_remote_ask_to_active_ceo to {ceo_id} failed: {err}"
                    );
                }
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
        build_remote_agent_comm_op_request_pure(
            base_url,
            from_agent_key,
            to_agent_key,
            subject,
            body,
        )
    }
}


impl KernelRuntime {
    /// Adjudicates one cluster target route through `S9_CLUSTER_ROUTE`.
    pub fn admit_cluster_route(
        &self,
        target_node_id: &str,
        topic: &str,
        require_known_peer: bool,
    ) -> Result<ha_types::AdmittedClusterRoute, ha_types::KernelError> {
        self.admit_cluster_route_with_options(target_node_id, topic, require_known_peer, false)
    }

    /// Adjudicates one cluster target route through `S9_CLUSTER_ROUTE` with explicit offline-outbox policy.
    pub fn admit_cluster_route_with_options(
        &self,
        target_node_id: &str,
        topic: &str,
        require_known_peer: bool,
        durable_outbox_on_offline: bool,
    ) -> Result<ha_types::AdmittedClusterRoute, ha_types::KernelError> {
        use ha_operators::subjects::s9_edge_channels::{
            s9_cluster_route, ClusterRouteRequest, DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
        };
        use pipeline_runtime::ontology::CompositeChip;

        let target_trimmed = target_node_id.trim();
        let (local_node_id, endpoint_url, peer_known, peer_online) = {
            let cluster = self.read_cluster();
            let peer = cluster.peers.get(target_trimmed);
            let endpoint = peer.and_then(|p| p.endpoint_url.clone()).or_else(|| {
                if cluster.active_ceo_node_id.as_deref() == Some(target_trimmed) {
                    self.configured_ceo_url()
                } else {
                    None
                }
            });
            (
                cluster.local_node_id.clone(),
                endpoint,
                peer.is_some(),
                peer.is_some_and(|p| p.online),
            )
        };
        s9_cluster_route()
            .run(
                &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
                ClusterRouteRequest {
                    local_node_id,
                    target_node_id: target_trimmed.to_string(),
                    topic: topic.to_string(),
                    endpoint_url,
                    peer_known,
                    peer_online,
                    require_known_peer,
                    durable_outbox_on_offline,
                },
            )
            .map_err(ha_types::KernelError::Invalid)
    }
}
