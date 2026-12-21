// @chip:circuit-pure
//! S3 / S9 Cross-Machine Cluster Ticket Sync & Provider Error Intake Planner
//! (`S3_CLUSTER_TICKET_SYNC_PLAN`):
//! pure, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! deterministic protocol/routing helpers separating terminal cross-machine ticket recovery,
//! incoming ticket report settlement, and provider error CEO intake from
//! `crates/ha-runtime/src/cluster/sync.rs`.
//!
//! Compiled `Effect::Pure` circuits:
//! 1. `S3RemoteTicketRecoveryPlan`:
//!    `ClassifyRecoverableInboundDirection -> ResolveLocalTicketReturnPayload`
//! 2. `S3IncomingTicketReportSettlementPlan`:
//!    `ValidateOriginAndPreviewReportFsm -> AdjudicatePreEvidenceTicketAndOriginTask -> SynthesizeCeoReportNotificationPlan`
//! 3. `S9ProviderErrorIntakePlan`:
//!    `DeduplicateOpenCeoMonitorTask -> SynthesizeCeoProviderRepairDirective`

use crate::cluster_op::{
    apply_ticket_report, ClusterEnvelope, ClusterNodeRole, ClusterState, ClusterTicketDispatch,
    ClusterTicketReport, CrossMachineTicketRecord, CrossMachineTicketStatus,
    PendingClusterOutboxItem, CLUSTER_TICKET_DISPATCH_PROTOCOL, CLUSTER_TICKET_REPORT_PROTOCOL,
};
use crate::fsm::classify_ticket_dispatch_kind;
use crate::l0_shared::{l0_idempotency_gate, L0IdempotencyGate};
use crate::review_op::{adjudicate_remote_engineering_delivery, ReviewReportFileFact};
use appsdk_chip_compiler::compile_chips;
use appsdk_table_engine::find_rule;
use ha_types::{
    DeliveryOutcome, DispatchPurpose, DispatchPurposeKind, RemoteDeliveryProof, ReviewReceipt,
    TaskSnapshot, TaskStage, TicketRecord, TicketStatus, DEFAULT_CEO_AGENT_KEY,
    DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Cross-machine or local provider error report payload routed to Active CEO (`global:ceo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Cold tunable policy parameters for cross-machine ticket report settlement (replaceable in tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterSyncPolicyTable {
    pub inbox_summary_max_chars: usize,
    pub exempt_simple_kinds: &'static [&'static str],
}

// Policy defaults for ClusterSyncPolicy (single constant struct; not a row table).
pub const DEFAULT_CLUSTER_SYNC_POLICY_TABLE: ClusterSyncPolicyTable = ClusterSyncPolicyTable {
    inbox_summary_max_chars: 600,
    exempt_simple_kinds: &["simple", "fast", "search", "discussion"],
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteTicketReportDirection {
    Outbound,
    Inbound,
    Unrelated,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTicketReportRecoveryStateRow {
    pub status: CrossMachineTicketStatus,
}

// @table:decisions object=RemoteTicketRecoveryStates module=s3_cluster_ticket_sync
pub const REMOTE_TICKET_REPORT_RECOVERY_STATES: &[RemoteTicketReportRecoveryStateRow] = &[
    RemoteTicketReportRecoveryStateRow {
        status: CrossMachineTicketStatus::Dispatched,
    },
    RemoteTicketReportRecoveryStateRow {
        status: CrossMachineTicketStatus::Accepted,
    },
];

// @table:decisions object=RemoteTicketDirection module=s3_cluster_ticket_sync
pub const REMOTE_TICKET_REPORT_DIRECTION_TABLE: &[(bool, bool, RemoteTicketReportDirection)] = &[
    (true, false, RemoteTicketReportDirection::Outbound),
    (false, true, RemoteTicketReportDirection::Inbound),
    (false, false, RemoteTicketReportDirection::Unrelated),
    (true, true, RemoteTicketReportDirection::Invalid),
];

// @table:decisions object=RemoteTicketReturnStatus module=s3_cluster_ticket_sync
pub const REMOTE_TICKET_REPORT_STATUS_TABLE: &[(TicketStatus, &str)] = &[
    (TicketStatus::Resolved, "completed"),
    (TicketStatus::Rejected, "blocked"),
];

// ---------------------------------------------------------------------------
// 1. Pure Cluster Ticket Dispatch, Report, Delivery Proof & Routing Helpers
// ---------------------------------------------------------------------------

/// Pure evaluation of cross-machine engineering delivery proof facts from pre-read local
/// `TicketRecord`, execution `TaskSnapshot`, and pre-probed report file fact.
pub fn evaluate_cluster_ticket_delivery_facts_pure(
    remote: &CrossMachineTicketRecord,
    status: &str,
    local_ticket: Option<&TicketRecord>,
    exec_task: Option<&TaskSnapshot>,
    preprobed_report_fact: Option<ReviewReportFileFact>,
) -> Result<
    (
        Option<DeliveryOutcome>,
        Option<ReviewReceipt>,
        Option<RemoteDeliveryProof>,
    ),
    String,
> {
    let admission = classify_ticket_dispatch_kind(&remote.kind)?;
    let needs_review_return = logic::and(cmp::eq(status, "completed"), admission.requires_review);
    let Some(()) = needs_review_return.then_some(()) else {
        return Ok((None, None, None));
    };
    let local_ticket =
        local_ticket.ok_or_else(|| "engineering return has no local ticket record".to_string())?;
    let task_id = local_ticket
        .linked_task_id
        .as_deref()
        .ok_or_else(|| "engineering return has no linked execution task".to_string())?;
    let task =
        exec_task.ok_or_else(|| "engineering return execution task is missing".to_string())?;
    let outcome = task
        .delivery_outcome
        .filter(|value| *value == DeliveryOutcome::VerifiedDelivered)
        .ok_or_else(|| "engineering return requires verified_delivered outcome".to_string())?;
    let receipt = local_ticket
        .review_receipts
        .iter()
        .chain(task.review_receipts.iter())
        .filter(|receipt| {
            receipt.verdict == "ok"
                && receipt.reviewed_task_id.as_deref() == Some(task_id)
                && receipt.reviewed_delivery_version == Some(task.delivery_version)
        })
        .last()
        .cloned()
        .ok_or_else(|| {
            "engineering return requires a current independent ReviewReceipt".to_string()
        })?;
    let fact = preprobed_report_fact.unwrap_or(ReviewReportFileFact::MissingPath);
    let ReviewReportFileFact::Valid { path, bytes } = &fact else {
        return Err(fact.describe_failure());
    };
    let (report_path, report_bytes) = (path.clone(), *bytes);
    let proof = RemoteDeliveryProof {
        task_id: task_id.to_string(),
        delivery_version: task.delivery_version,
        review_report_path: report_path,
        review_report_bytes: report_bytes,
    };
    adjudicate_remote_engineering_delivery(
        &remote.kind,
        &remote.project_id,
        Some(outcome),
        Some(&proof),
        Some(&receipt),
    )?;
    Ok((Some(outcome), Some(receipt), Some(proof)))
}

/// Validates an existing local origin `TicketRecord` before re-dispatching across machines.
#[allow(clippy::too_many_arguments)]
pub fn validate_existing_origin_ticket_for_dispatch(
    existing: &TicketRecord,
    target_node_id: &str,
    project_id: &str,
    kind: &str,
    clean_title: &str,
    clean_directive: &str,
    origin_task_id: &str,
    bug_ids: &[String],
) -> Result<(), String> {
    let expected_assignee = format!("remote:{target_node_id}");
    let mismatched = logic::or3(
        cmp::ne(existing.project_id.as_str(), project_id),
        cmp::ne(existing.kind.as_str(), kind),
        cmp::ne(existing.title.as_str(), clean_title),
    ) || logic::or3(
        cmp::ne(existing.description.as_str(), clean_directive),
        cmp::ne(
            existing.from_task_id.as_deref(),
            Some(origin_task_id.trim()),
        ),
        cmp::ne(
            existing.assignee_agent_key.as_str(),
            expected_assignee.as_str(),
        ),
    ) || logic::or(
        cmp::ne(existing.bug_ids.as_slice(), bug_ids),
        existing.status.is_terminal(),
    );
    let Some(()) = logic::not(mismatched).then_some(()) else {
        return Err(
            "existing origin Ticket does not match the requested cross-machine dispatch".into(),
        );
    };
    Ok(())
}

/// Pure construction of `(ClusterTicketDispatch, CrossMachineTicketRecord, PendingClusterOutboxItem)`
/// for `ActiveCeo` outbound cross-machine ticket dispatch.
#[allow(clippy::too_many_arguments)]
pub fn build_cluster_ticket_dispatch_and_record(
    cluster: &ClusterState,
    origin_ticket_id: &str,
    target_node_id: &str,
    project_id: &str,
    clean_title: &str,
    clean_directive: &str,
    kind: &str,
    bug_ids: &[String],
    parent_ticket_id: Option<String>,
    msg_id: String,
    now_ms: u64,
) -> Result<
    (
        ClusterTicketDispatch,
        CrossMachineTicketRecord,
        PendingClusterOutboxItem,
    ),
    String,
> {
    let Some(()) = cmp::eq(cluster.role, ClusterNodeRole::ActiveCeo).then_some(()) else {
        return Err("only active_ceo can originate cross-machine ticket dispatch".into());
    };
    let project_name = cluster
        .peers
        .get(target_node_id)
        .and_then(|p| p.projects.iter().find(|pr| pr.project_id == project_id))
        .map(|pr| pr.name.clone());
    let dispatch = ClusterTicketDispatch {
        protocol: CLUSTER_TICKET_DISPATCH_PROTOCOL.to_string(),
        message_id: msg_id.clone(),
        idempotency_key: format!("dispatch:{origin_ticket_id}:{}", cluster.lease_epoch),
        ticket_id: origin_ticket_id.to_string(),
        parent_ticket_id: parent_ticket_id.clone(),
        issuer_node_id: cluster.local_node_id.clone(),
        target_node_id: target_node_id.to_string(),
        project_id: project_id.to_string(),
        project_name: project_name.clone(),
        title: clean_title.to_string(),
        directive: mux::mux2_owned(
            clean_directive.is_empty(),
            clean_title.to_string(),
            clean_directive.to_string(),
        ),
        lease_epoch: cluster.lease_epoch,
        sent_at_ms: now_ms,
        kind: kind.to_string(),
        bug_ids: bug_ids.to_vec(),
    };
    let record = CrossMachineTicketRecord {
        ticket_id: origin_ticket_id.to_string(),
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
        updated_at_ms: now_ms,
    };
    let payload = serde_json::to_value(&dispatch)
        .map_err(|error| format!("ticket dispatch serialization failed: {error}"))?;
    let outbox = PendingClusterOutboxItem {
        id: msg_id,
        target_node_id: target_node_id.to_string(),
        topic: CLUSTER_TICKET_DISPATCH_PROTOCOL.to_string(),
        payload,
        created_at_ms: now_ms,
    };
    Ok((dispatch, record, outbox))
}

/// Pure CAS validation + construction of `(ClusterTicketReport, PendingClusterOutboxItem)`
/// for `LocalPresident` return reporting.
#[allow(clippy::too_many_arguments)]
pub fn build_cluster_ticket_report_and_outbox(
    cluster: &ClusterState,
    captured_rec: &CrossMachineTicketRecord,
    requested_ticket_id: &str,
    status: &str,
    summary: &str,
    block_reason: Option<String>,
    delivery_outcome: Option<DeliveryOutcome>,
    review_receipt: Option<ReviewReceipt>,
    delivery_proof: Option<RemoteDeliveryProof>,
    now_ms: u64,
) -> Result<(ClusterTicketReport, PendingClusterOutboxItem), String> {
    let current = cluster
        .remote_tickets
        .get(&captured_rec.ticket_id)
        .ok_or_else(|| format!("remote ticket not found: {requested_ticket_id}"))?;
    let binding_changed = logic::or3(
        cmp::ne(&current.issuer_node_id, &captured_rec.issuer_node_id),
        cmp::ne(&current.local_task_id, &captured_rec.local_task_id),
        cmp::ne(&current.project_id, &captured_rec.project_id),
    );
    let Some(()) = logic::not(binding_changed).then_some(()) else {
        return Err("remote Ticket binding changed while delivery facts were captured".into());
    };
    let canonical_tid = captured_rec.ticket_id.clone();
    let idempotency_key = format!("report:{canonical_tid}:{status}:{}", cluster.lease_epoch);
    let msg_id = format!("ctr-{}", idempotency_key.replace(':', "-"));
    let report = ClusterTicketReport {
        protocol: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
        message_id: msg_id.clone(),
        idempotency_key,
        ticket_id: canonical_tid,
        origin_node_id: captured_rec.issuer_node_id.clone(),
        executor_node_id: cluster.local_node_id.clone(),
        project_id: captured_rec.project_id.clone(),
        status: status.to_string(),
        summary: summary.to_string(),
        block_reason,
        delivery_outcome,
        review_receipt,
        delivery_proof,
        lease_epoch: cluster.lease_epoch,
        sent_at_ms: now_ms,
    };
    let payload = serde_json::to_value(&report)
        .map_err(|error| format!("ticket report serialization failed: {error}"))?;
    let outbox = PendingClusterOutboxItem {
        id: msg_id,
        target_node_id: captured_rec.issuer_node_id.clone(),
        topic: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
        payload,
        created_at_ms: now_ms,
    };
    Ok((report, outbox))
}

/// Pure post-evidence origin ticket conflict vs resolution adjudicator after
/// `record_remote_ticket_report_evidence` writes remote proof to the origin Ticket ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostEvidenceTicketResolutionPlan {
    AlreadySettledIdempotent,
    Resolve { outcome: Option<DeliveryOutcome> },
}

pub fn adjudicate_post_evidence_ticket_resolution(
    ticket_before: &TicketRecord,
    settled_after_evidence: Option<&TicketRecord>,
    report: &ClusterTicketReport,
    is_exempt_simple_kind: bool,
    has_persisted_report_id: bool,
) -> Result<PostEvidenceTicketResolutionPlan, String> {
    let Some(()) = is_exempt_simple_kind.then_some(()) else {
        let outcome = report
            .delivery_outcome
            .ok_or_else(|| "engineering report is missing delivery outcome".to_string())?;
        let receipt = report
            .review_receipt
            .as_ref()
            .ok_or_else(|| "engineering report is missing ReviewReceipt".to_string())?;
        let settled = settled_after_evidence
            .ok_or_else(|| "origin ticket disappeared while attaching ReviewReceipt".to_string())?;
        let Some(()) = settled.status.is_terminal().then_some(()) else {
            return Ok(PostEvidenceTicketResolutionPlan::Resolve {
                outcome: Some(outcome),
            });
        };
        let saved_matches = settled
            .review_receipts
            .iter()
            .any(|saved| saved.receipt_id == receipt.receipt_id);
        let conflicting = logic::or3(
            cmp::ne(settled.resolution.as_deref(), Some(report.summary.as_str())),
            !saved_matches,
            !has_persisted_report_id,
        );
        let Some(()) = logic::not(conflicting).then_some(()) else {
            return Err("origin ticket has a conflicting prior settlement".into());
        };
        return Ok(PostEvidenceTicketResolutionPlan::AlreadySettledIdempotent);
    };
    let Some(()) = ticket_before.status.is_terminal().then_some(()) else {
        return Ok(PostEvidenceTicketResolutionPlan::Resolve {
            outcome: report.delivery_outcome,
        });
    };
    let conflicting = logic::or(
        cmp::ne(
            ticket_before.resolution.as_deref(),
            Some(report.summary.as_str()),
        ),
        !has_persisted_report_id,
    );
    let Some(()) = logic::not(conflicting).then_some(()) else {
        return Err("origin ticket has a conflicting prior settlement".into());
    };
    Ok(PostEvidenceTicketResolutionPlan::AlreadySettledIdempotent)
}

/// Resolves `(is_active_ceo, local_node_id, active_ceo_node_id, ceo_http_base_url)` from cluster state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCeoRouteFacts {
    pub is_active_ceo: bool,
    pub local_node_id: String,
    pub active_ceo_id: Option<String>,
    pub ceo_http_url: Option<String>,
}

pub fn resolve_cluster_active_ceo_route(
    cluster: &ClusterState,
    configured_ceo_url: Option<String>,
) -> ActiveCeoRouteFacts {
    let is_active_ceo = cluster.role == ClusterNodeRole::ActiveCeo;
    let active_ceo_id = cluster.active_ceo_node_id.clone();
    let ceo_http_url = configured_ceo_url
        .or_else(|| {
            active_ceo_id
                .as_deref()
                .and_then(|id| cluster.peers.get(id).and_then(|p| p.endpoint_url.clone()))
        })
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty());
    ActiveCeoRouteFacts {
        is_active_ceo,
        local_node_id: cluster.local_node_id.clone(),
        active_ceo_id,
        ceo_http_url,
    }
}

/// Guard preventing recursive CEO provider-error self-escalation loops on the Active CEO node.
pub fn should_skip_recursive_ceo_provider_error(report: &ProviderErrorReport) -> bool {
    report.agent_key == DEFAULT_CEO_AGENT_KEY
        || report.task_title.starts_with("Provider 异常处置：")
}

/// Resolves target peer node IDs for `relay_cluster_envelope_to_peers`.
pub fn resolve_peer_relay_targets(cluster: &ClusterState, env: &ClusterEnvelope) -> Vec<String> {
    let Some(to) = env.to_node_id.as_ref() else {
        return cluster
            .peers
            .values()
            .filter(|p| logic::and(p.online, cmp::ne(&p.node_id, &cluster.local_node_id)))
            .map(|p| p.node_id.clone())
            .collect();
    };
    vec![to.clone()]
}

/// Pure formatting plan for multi-level remote `ask.agent` escalation to Active CEO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAskForwardPlan {
    pub remote_sender: String,
    pub subject: String,
    pub body: String,
}

pub fn plan_remote_ask_to_ceo_forward(
    source_node_id: &str,
    task_id: &str,
    task_title: &str,
    agent_key: &str,
    question: &str,
    options: &[String],
) -> RemoteAskForwardPlan {
    let opts_block = mux::mux2_owned(
        options.is_empty(),
        String::new(),
        format!("\n可选方案：{}", options.join(" / ")),
    );
    let subject = format!("[远程节点请示 · {source_node_id}] {task_title}");
    let body = format!(
        "来源节点：{source_node_id}\n来源 Agent：{agent_key}\n远端任务：{task_id}\n\n请示内容：\n{question}{opts_block}\n\n请全局 CEO 按紧急程度自主裁决并回复/处置；做出决策后向用户简短汇报，仅在确实紧急或无法自决时再通知询问用户。"
    );
    let remote_sender = format!("remote:{source_node_id}:{agent_key}");
    RemoteAskForwardPlan {
        remote_sender,
        subject,
        body,
    }
}

/// RFC 3986 unreserved percent-encoding + unified `/api/op/agent/:id` payload builder.
pub fn build_remote_agent_comm_op_request_pure(
    base_url: &str,
    from_agent_key: &str,
    to_agent_key: &str,
    subject: &str,
    body: &str,
) -> (String, Value) {
    let mut encoded_from = String::with_capacity(from_agent_key.len() + 8);
    for b in from_agent_key.bytes() {
        let unreserved =
            b.is_ascii_alphanumeric() || logic::or3(b == b'-', b == b'_', b == b'.') || b == b'~';
        unreserved.then(|| encoded_from.push(b as char));
        logic::not(unreserved).then(|| encoded_from.push_str(&format!("%{b:02X}")));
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

// ---------------------------------------------------------------------------
// 2. Circuit 1: S3RemoteTicketRecoveryPlan
//    ClassifyRecoverableInboundDirection -> ResolveLocalTicketReturnPayload
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S3RemoteTicketRecoveryPlan` (`1B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteTicketRecoveryRequest {
    pub enforce_inbound_only: bool,
}

/// Read-only context for `S3RemoteTicketRecoveryPlan`.
pub struct RemoteTicketRecoveryContext<'a> {
    pub remote: &'a CrossMachineTicketRecord,
    pub local_node_id: &'a str,
    pub local_ticket: Option<&'a TicketRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassifiedRecoveryDirection {
    Skip,
    InboundRecoverable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteTicketRecoveryPlan {
    Skip,
    SendReport {
        remote_ticket_id: String,
        status: &'static str,
        summary: String,
    },
}

fn classify_recoverable_inbound_direction(
    ctx: &RemoteTicketRecoveryContext<'_>,
    req: RemoteTicketRecoveryRequest,
) -> Result<ClassifiedRecoveryDirection, String> {
    let recoverable = find_rule(REMOTE_TICKET_REPORT_RECOVERY_STATES, |state| {
        state.status == ctx.remote.status
    })
    .map_err(|error| error.to_string())?;
    let Some(()) = recoverable.is_some().then_some(()) else {
        return Ok(ClassifiedRecoveryDirection::Skip);
    };
    let issuer_is_local = ctx.remote.issuer_node_id == ctx.local_node_id;
    let target_is_local = ctx.remote.target_node_id == ctx.local_node_id;
    let direction = find_rule(
        REMOTE_TICKET_REPORT_DIRECTION_TABLE,
        |(issuer_local, target_local, _)| {
            *issuer_local == issuer_is_local && *target_local == target_is_local
        },
    )
    .map_err(|error| error.to_string())?
    .ok_or_else(|| {
        format!(
            "no direction rule for issuer={}, target={}, local={}",
            ctx.remote.issuer_node_id, ctx.remote.target_node_id, ctx.local_node_id
        )
    })?
    .2;
    'direction: {
        let RemoteTicketReportDirection::Invalid = direction else {
            let RemoteTicketReportDirection::Inbound = direction else {
                let skip = logic::or(
                    req.enforce_inbound_only,
                    cmp::eq(direction, RemoteTicketReportDirection::Unrelated),
                );
                break 'direction Ok(mux::mux2_owned(
                    skip,
                    ClassifiedRecoveryDirection::Skip,
                    ClassifiedRecoveryDirection::InboundRecoverable,
                ));
            };
            break 'direction Ok(ClassifiedRecoveryDirection::InboundRecoverable);
        };
        break 'direction Err(format!(
            "invalid self-directed Ticket: issuer={}, target={}, local={}",
            ctx.remote.issuer_node_id, ctx.remote.target_node_id, ctx.local_node_id
        ));
    }
}

fn resolve_local_ticket_return_payload(
    ctx: &RemoteTicketRecoveryContext<'_>,
    dir: ClassifiedRecoveryDirection,
) -> Result<RemoteTicketRecoveryPlan, String> {
    let Some(()) = cmp::ne(dir, ClassifiedRecoveryDirection::Skip).then_some(()) else {
        return Ok(RemoteTicketRecoveryPlan::Skip);
    };
    let local_ticket_id = ctx
        .remote
        .local_task_id
        .as_deref()
        .ok_or_else(|| "incoming Ticket is missing its local Ticket identity".to_string())?;
    let ticket = ctx.local_ticket.ok_or_else(|| {
        format!("incoming Ticket references missing local Ticket {local_ticket_id}")
    })?;
    let status = find_rule(REMOTE_TICKET_REPORT_STATUS_TABLE, |(ticket_status, _)| {
        *ticket_status == ticket.status
    })
    .map_err(|error| error.to_string())?;
    let Some((_, status)) = status else {
        return Ok(RemoteTicketRecoveryPlan::Skip);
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
    Ok(RemoteTicketRecoveryPlan::SendReport {
        remote_ticket_id: ctx.remote.ticket_id.clone(),
        status,
        summary: summary.to_string(),
    })
}

/// Compile-time wired S3 cross-machine terminal ticket recovery circuit (`S3RemoteTicketRecoveryPlan`).
#[compile_chips(typed)]
pub fn s3_remote_ticket_recovery_plan<'a>() -> impl CompositeChip<
    RemoteTicketRecoveryContext<'a>,
    RemoteTicketRecoveryRequest,
    RemoteTicketRecoveryPlan,
> {
    StaticChain::bind_chips(
        "S3RemoteTicketRecoveryPlan",
        "remote_ticket_recovery_request",
        "remote_ticket_recovery_plan",
        [
            Chip::new(
                "ClassifyRecoverableInboundDirection",
                "remote_ticket_recovery_request",
                "classified_recovery_direction",
                Effect::Pure,
                classify_recoverable_inbound_direction,
            ),
            Chip::new(
                "ResolveLocalTicketReturnPayload",
                "classified_recovery_direction",
                "remote_ticket_recovery_plan",
                Effect::Pure,
                resolve_local_ticket_return_payload,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. Circuit 2: S3IncomingTicketReportSettlementPlan
//    ValidateOriginAndPreviewReportFsm
//      -> AdjudicatePreEvidenceTicketAndOriginTask
//      -> SynthesizeCeoReportNotificationPlan
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S3IncomingTicketReportSettlementPlan` (`8B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncomingTicketReportRequest {
    pub now_epoch_ms: u64,
}

/// Read-only pre-evidence context for `S3IncomingTicketReportSettlementPlan`.
pub struct IncomingTicketReportContext<'a> {
    pub policy: &'a ClusterSyncPolicyTable,
    pub cluster: &'a ClusterState,
    pub report: &'a ClusterTicketReport,
    pub origin_ticket: Option<&'a TicketRecord>,
    pub origin_task: Option<&'a TaskSnapshot>,
    pub origin_task_already_delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewedReportFsm {
    Duplicate {
        ticket_id: String,
        next_status: CrossMachineTicketStatus,
        local_ticket_settled: bool,
    },
    Admitted {
        next_status: CrossMachineTicketStatus,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedReportPreEvidencePlan {
    pub is_exempt_simple_kind: bool,
    pub origin_task_id: Option<String>,
    pub delivery_event_id: String,
    pub callback_message: String,
    pub callback_summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedReportInboxPlan {
    pub target_agent_key: String,
    pub project_id: String,
    pub title: String,
    pub summary: String,
    pub source: String,
    pub dedupe_key: String,
    pub ref_ticket_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreEvidenceAdjudicatedReport {
    Duplicate {
        ticket_id: String,
        next_status: CrossMachineTicketStatus,
        local_ticket_settled: bool,
    },
    Validated {
        next_status: CrossMachineTicketStatus,
        completed: Option<CompletedReportPreEvidencePlan>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingTicketReportPlan {
    Duplicate {
        ticket_id: String,
        next_status: CrossMachineTicketStatus,
        local_ticket_settled: bool,
    },
    Settle {
        next_status: CrossMachineTicketStatus,
        remote_actor: String,
        status_label: &'static str,
        report_msg: String,
        completed: Option<CompletedReportPreEvidencePlan>,
        blocked_inbox: Option<BlockedReportInboxPlan>,
        wake_idle_ceo_on_blocked: bool,
        notify_ceo_chat_and_comm: bool,
        ceo_comm_subject: String,
    },
}

fn validate_origin_and_preview_report_fsm(
    ctx: &IncomingTicketReportContext<'_>,
    req: IncomingTicketReportRequest,
) -> Result<PreviewedReportFsm, String> {
    let Some(()) = cmp::eq(
        ctx.report.origin_node_id.as_str(),
        ctx.cluster.local_node_id.as_str(),
    )
    .then_some(()) else {
        return Err("ticket report is addressed to a different origin node".into());
    };
    let already_applied = ctx
        .cluster
        .remote_tickets
        .get(&ctx.report.ticket_id)
        .is_some_and(|record| {
            record.last_report_idempotency_key.as_deref()
                == Some(ctx.report.idempotency_key.as_str())
        });
    let mut preview = ctx.cluster.clone();
    let next_status = apply_ticket_report(&mut preview, ctx.report, req.now_epoch_ms)?;
    let Some(()) = logic::not(already_applied).then_some(()) else {
        return Ok(PreviewedReportFsm::Duplicate {
            ticket_id: ctx.report.ticket_id.clone(),
            next_status,
            local_ticket_settled: next_status == CrossMachineTicketStatus::Completed,
        });
    };
    Ok(PreviewedReportFsm::Admitted { next_status })
}

fn previewed_duplicate_parts(
    previewed: &PreviewedReportFsm,
) -> Option<(String, CrossMachineTicketStatus, bool)> {
    let PreviewedReportFsm::Duplicate {
        ticket_id,
        next_status,
        local_ticket_settled,
    } = previewed
    else {
        return None;
    };
    Some((ticket_id.clone(), *next_status, *local_ticket_settled))
}

fn adjudicate_pre_evidence_ticket_and_origin_task(
    ctx: &IncomingTicketReportContext<'_>,
    previewed: PreviewedReportFsm,
) -> Result<PreEvidenceAdjudicatedReport, String> {
    let duplicate = previewed_duplicate_parts(&previewed);
    let Some(()) = logic::not(duplicate.is_some()).then_some(()) else {
        let (ticket_id, next_status, local_ticket_settled) =
            duplicate.expect("duplicate preview checked");
        return Ok(PreEvidenceAdjudicatedReport::Duplicate {
            ticket_id,
            next_status,
            local_ticket_settled,
        });
    };
    let PreviewedReportFsm::Admitted { next_status } = previewed else {
        return Err("previewed report variant missing after duplicate check".to_string());
    };
    let completed = cmp::eq(next_status, CrossMachineTicketStatus::Completed)
        .then(
            || -> Result<Option<CompletedReportPreEvidencePlan>, String> {
                let ticket = ctx
                    .origin_ticket
                    .ok_or_else(|| "origin ticket not found for report".to_string())?;
                let origin_task_id = ticket.from_task_id.clone();
                let delivery_event_id =
                    format!("remote-ticket-report:{}", ctx.report.idempotency_key);
                let origin_task = origin_task_id
                    .is_some()
                    .then(|| {
                        ctx.origin_task
                            .ok_or_else(|| "origin task for remote report is missing".to_string())
                    })
                    .transpose()?;
                let closed_before_delivery = origin_task.is_some_and(|task| {
                    logic::and(
                        logic::or(task.archived, cmp::eq(task.stage, Some(TaskStage::Closed))),
                        !ctx.origin_task_already_delivered,
                    )
                });
                let Some(()) = logic::not(closed_before_delivery).then_some(()) else {
                    return Err("origin task is closed before remote report delivery".into());
                };
                let is_exempt_simple_kind = ctx
                    .policy
                    .exempt_simple_kinds
                    .contains(&ticket.kind.as_str());
                let callback_message = format!(
                    "[跨机器交付回执 · 节点 {} · 已完成] {}\n{}",
                    ctx.report.executor_node_id, ctx.report.ticket_id, ctx.report.summary,
                );
                let callback_summary = format!("ticket.callback: {}", ctx.report.ticket_id);
                Ok(Some(CompletedReportPreEvidencePlan {
                    is_exempt_simple_kind,
                    origin_task_id,
                    delivery_event_id,
                    callback_message,
                    callback_summary,
                }))
            },
        )
        .transpose()?
        .flatten();
    Ok(PreEvidenceAdjudicatedReport::Validated {
        next_status,
        completed,
    })
}

fn adjudicated_duplicate_parts(
    adjudicated: &PreEvidenceAdjudicatedReport,
) -> Option<(String, CrossMachineTicketStatus, bool)> {
    let PreEvidenceAdjudicatedReport::Duplicate {
        ticket_id,
        next_status,
        local_ticket_settled,
    } = adjudicated
    else {
        return None;
    };
    Some((ticket_id.clone(), *next_status, *local_ticket_settled))
}

fn adjudicated_validated_parts(
    adjudicated: &PreEvidenceAdjudicatedReport,
) -> Option<(
    CrossMachineTicketStatus,
    Option<CompletedReportPreEvidencePlan>,
)> {
    let PreEvidenceAdjudicatedReport::Validated {
        next_status,
        completed,
    } = adjudicated
    else {
        return None;
    };
    Some((*next_status, completed.clone()))
}

fn synthesize_ceo_report_notification_plan(
    ctx: &IncomingTicketReportContext<'_>,
    adjudicated: PreEvidenceAdjudicatedReport,
) -> Result<IncomingTicketReportPlan, String> {
    let duplicate = adjudicated_duplicate_parts(&adjudicated);
    let Some(()) = logic::not(duplicate.is_some()).then_some(()) else {
        let (ticket_id, next_status, local_ticket_settled) =
            duplicate.expect("duplicate adjudication checked");
        return Ok(IncomingTicketReportPlan::Duplicate {
            ticket_id,
            next_status,
            local_ticket_settled,
        });
    };
    let Some((next_status, completed)) = adjudicated_validated_parts(&adjudicated) else {
        return Err("validated report variant missing after duplicate check".to_string());
    };
    let status_label = mux::mux2(
        cmp::eq(next_status, CrossMachineTicketStatus::Completed),
        "已完成",
        mux::mux2(
            cmp::eq(next_status, CrossMachineTicketStatus::Blocked),
            "受阻待决策",
            "已更新",
        ),
    );
    let reason_line = ctx
        .report
        .block_reason
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|r| format!("\n阻塞原因：{r}"))
        .unwrap_or_default();
    let report_msg = format!(
        "[跨机器回报 · 节点 {} · {}] {}\n{}{}",
        ctx.report.executor_node_id,
        status_label,
        ctx.report.ticket_id,
        ctx.report.summary,
        reason_line
    );
    let remote_actor = format!("remote:{}", ctx.report.executor_node_id);
    let origin_task_id = completed.as_ref().and_then(|c| c.origin_task_id.as_ref());
    let blocked_inbox =
        cmp::eq(next_status, CrossMachineTicketStatus::Blocked).then(|| BlockedReportInboxPlan {
            target_agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
            project_id: DEFAULT_GLOBAL_PROJECT_ID.to_string(),
            title: format!("跨机器 Ticket {} 受阻待裁决", ctx.report.ticket_id),
            summary: report_msg
                .chars()
                .take(ctx.policy.inbox_summary_max_chars)
                .collect(),
            source: remote_actor.clone(),
            dedupe_key: format!("remote_ticket_blocked:{}", ctx.report.ticket_id),
            ref_ticket_id: ctx.report.ticket_id.clone(),
        });
    let wake_idle_ceo_on_blocked = cmp::eq(next_status, CrossMachineTicketStatus::Blocked);
    let notify_ceo_chat_and_comm = logic::or(
        cmp::ne(next_status, CrossMachineTicketStatus::Completed),
        origin_task_id.is_none(),
    );
    let ceo_comm_subject = format!("跨机器 Ticket {} {}", ctx.report.ticket_id, status_label);

    Ok(IncomingTicketReportPlan::Settle {
        next_status,
        remote_actor,
        status_label,
        report_msg,
        completed,
        blocked_inbox,
        wake_idle_ceo_on_blocked,
        notify_ceo_chat_and_comm,
        ceo_comm_subject,
    })
}

/// Compile-time wired S3 incoming cross-machine ticket report settlement circuit.
#[compile_chips(typed)]
pub fn s3_incoming_ticket_report_settlement_plan<'a>() -> impl CompositeChip<
    IncomingTicketReportContext<'a>,
    IncomingTicketReportRequest,
    IncomingTicketReportPlan,
> {
    StaticChain::bind_chips(
        "S3IncomingTicketReportSettlementPlan",
        "incoming_ticket_report_request",
        "incoming_ticket_report_plan",
        [
            Chip::new(
                "ValidateOriginAndPreviewReportFsm",
                "incoming_ticket_report_request",
                "previewed_report_fsm",
                Effect::Pure,
                validate_origin_and_preview_report_fsm,
            ),
            Chip::new(
                "AdjudicatePreEvidenceTicketAndOriginTask",
                "previewed_report_fsm",
                "pre_evidence_adjudicated_report",
                Effect::Pure,
                adjudicate_pre_evidence_ticket_and_origin_task,
            ),
            Chip::new(
                "SynthesizeCeoReportNotificationPlan",
                "pre_evidence_adjudicated_report",
                "incoming_ticket_report_plan",
                Effect::Pure,
                synthesize_ceo_report_notification_plan,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. Circuit 3: S9ProviderErrorIntakePlan
//    DeduplicateOpenCeoMonitorTask -> SynthesizeCeoProviderRepairDirective
// ---------------------------------------------------------------------------

/// Compact hot-port request for `S9ProviderErrorIntakePlan` (`1B <= 64B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderErrorIntakeRequest {
    pub allow_dedup: bool,
}

/// Read-only context for `S9ProviderErrorIntakePlan`.
pub struct ProviderErrorIntakeContext<'a> {
    pub report: &'a ProviderErrorReport,
    pub tasks: &'a [TaskSnapshot],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DedupedProviderError {
    Hit {
        existing_ceo_task_id: String,
        dedup_tag: String,
    },
    Miss {
        dedup_tag: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderErrorIntakePlan {
    Deduplicated {
        existing_ceo_task_id: String,
        dedup_tag: String,
    },
    CreateCeoMonitorTask {
        dedup_tag: String,
        from_sender: String,
        title: String,
        directive: String,
        project_id: String,
        ticket_id: Option<String>,
        dispatch_purpose: DispatchPurpose,
        agent_key: String,
    },
}

impl L0IdempotencyGate<ProviderErrorIntakeContext<'_>> for ProviderErrorIntakeRequest {
    type Output = DedupedProviderError;
    fn decide(ctx: &ProviderErrorIntakeContext<'_>, req: Self) -> Result<Self::Output, String> {
        let dedup_tag = format!(
            "[provider-error:{}:{}:{}]",
            ctx.report.source_node_id.trim(),
            ctx.report.provider_id.trim(),
            ctx.report.code.trim()
        );
        let existing_open_tid = req
            .allow_dedup
            .then(|| {
                ctx.tasks.iter().find_map(|t| {
                    let is_open =
                        logic::and(!t.archived, cmp::ne(t.stage, Some(TaskStage::Closed)));
                    let is_ceo = logic::or(
                        cmp::eq(t.agent_key.as_deref(), Some(DEFAULT_CEO_AGENT_KEY)),
                        cmp::eq(t.current_owner.as_deref(), Some(DEFAULT_CEO_AGENT_KEY)),
                    );
                    let is_monitor = t
                        .dispatch_purpose
                        .as_ref()
                        .is_some_and(|dp| dp.kind == DispatchPurposeKind::ProviderMonitor);
                    logic::and4(
                        is_open,
                        is_ceo,
                        is_monitor,
                        t.directive.contains(&dedup_tag),
                    )
                    .then(|| t.task_id.clone())
                })
            })
            .flatten();
        let Some(existing_ceo_task_id) = existing_open_tid else {
            return Ok(DedupedProviderError::Miss { dedup_tag });
        };
        Ok(DedupedProviderError::Hit {
            existing_ceo_task_id,
            dedup_tag,
        })
    }
}

fn synthesize_ceo_provider_repair_directive(
    ctx: &ProviderErrorIntakeContext<'_>,
    deduped: DedupedProviderError,
) -> Result<ProviderErrorIntakePlan, String> {
    'dedup: {
        let DedupedProviderError::Hit {
            existing_ceo_task_id,
            dedup_tag,
        } = deduped
        else {
            let DedupedProviderError::Miss { dedup_tag } = deduped else {
                break 'dedup Err("deduped provider error variant missing".to_string());
            };
            let r = ctx.report;
            let tried = mux::mux2_owned(
                r.tried_providers.is_empty(),
                "无".to_string(),
                r.tried_providers.join(", "),
            );
            let proj_str = r.project_id.as_deref().unwrap_or("global");
            let tkt_str = r.ticket_id.as_deref().unwrap_or("无");
            let sample_str = r.error_sample_path.as_deref().unwrap_or("无");
            let title = format!(
                "Provider 异常处置：[{}] {} ({})",
                r.source_node_id, r.provider_id, r.code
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
                node = r.source_node_id,
                tid = r.task_id,
                ttitle = r.task_title,
                proj = proj_str,
                agent = r.agent_key,
                tkt = tkt_str,
                prov = r.provider_id,
                model = r.model,
                code = r.code,
                tried = tried,
                sample = sample_str,
                msg = r.message,
            );
            let from_sender = format!("remote:{}:{}", r.source_node_id, r.agent_key);
            break 'dedup Ok(ProviderErrorIntakePlan::CreateCeoMonitorTask {
                dedup_tag,
                from_sender,
                title,
                directive,
                project_id: DEFAULT_GLOBAL_PROJECT_ID.to_string(),
                ticket_id: r.ticket_id.clone(),
                dispatch_purpose: DispatchPurpose {
                    kind: DispatchPurposeKind::ProviderMonitor,
                    source_task_id: Some(r.task_id.clone()),
                    target_id: Some(r.provider_id.clone()),
                    scope_ids: Vec::new(),
                },
                agent_key: DEFAULT_CEO_AGENT_KEY.to_string(),
            });
        };
        break 'dedup Ok(ProviderErrorIntakePlan::Deduplicated {
            existing_ceo_task_id,
            dedup_tag,
        });
    }
}

/// Compile-time wired S9 provider error Active CEO intake & deduplication circuit.
#[compile_chips(typed)]
pub fn s9_provider_error_intake_plan<'a>() -> impl CompositeChip<
    ProviderErrorIntakeContext<'a>,
    ProviderErrorIntakeRequest,
    ProviderErrorIntakePlan,
> {
    StaticChain::bind_chips(
        "S9ProviderErrorIntakePlan",
        "provider_error_intake_request",
        "provider_error_intake_plan",
        [
            Chip::new(
                "L0IdempotencyGate",
                "provider_error_intake_request",
                "deduped_provider_error",
                Effect::Pure,
                l0_idempotency_gate,
            ),
            Chip::new(
                "SynthesizeCeoProviderRepairDirective",
                "deduped_provider_error",
                "provider_error_intake_plan",
                Effect::Pure,
                synthesize_ceo_provider_repair_directive,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::TaskStatus;
    use std::collections::BTreeMap;

    #[test]
    fn remote_ticket_recovery_state_rows_cover_dispatched_and_accepted() {
        assert_eq!(REMOTE_TICKET_REPORT_RECOVERY_STATES.len(), 2);
        assert!(REMOTE_TICKET_REPORT_RECOVERY_STATES
            .iter()
            .any(|row| row.status == CrossMachineTicketStatus::Dispatched));
        assert!(REMOTE_TICKET_REPORT_RECOVERY_STATES
            .iter()
            .any(|row| row.status == CrossMachineTicketStatus::Accepted));
    }

    fn sample_cluster(local_node_id: &str) -> ClusterState {
        ClusterState {
            local_node_id: local_node_id.to_string(),
            account_id: None,
            role: ClusterNodeRole::ActiveCeo,
            lease_epoch: 3,
            active_ceo_node_id: Some(local_node_id.to_string()),
            last_ceo_heartbeat_ms: 1000,
            sync_version: 1,
            peers: BTreeMap::new(),
            remote_tickets: BTreeMap::new(),
            pending_outbox: Vec::new(),
        }
    }

    fn sample_ticket(id: &str, kind: &str, status: TicketStatus) -> TicketRecord {
        TicketRecord {
            ticket_id: id.to_string(),
            parent_ticket_id: None,
            project_id: "proj-1".to_string(),
            kind: kind.to_string(),
            title: "Test Ticket".to_string(),
            description: "desc".to_string(),
            status,
            assignee_agent_key: "remote:node-b".to_string(),
            from_agent_key: "global:ceo".to_string(),
            from_project_id: None,
            from_task_id: None,
            linked_task_id: None,
            remote_origin: None,
            bug_ids: Vec::new(),
            review_receipts: Vec::new(),
            summary: Some("persisted summary".to_string()),
            resolution: Some("resolved ok".to_string()),
            remote_delivery_outcome: None,
            remote_report_idempotency_key: None,
            remote_report_summary: None,
            remote_delivery_proof: None,
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn remote_ticket_recovery_plan_recovers_inbound_resolved_and_rejects_self_directed() {
        let inbound = CrossMachineTicketRecord {
            ticket_id: "tkt-remote-1".to_string(),
            parent_ticket_id: None,
            issuer_node_id: "ceo-node".to_string(),
            target_node_id: "pres-node".to_string(),
            project_id: "proj-1".to_string(),
            project_name: None,
            title: "Run check".to_string(),
            directive: "Run check".to_string(),
            kind: "simple".to_string(),
            bug_ids: Vec::new(),
            status: CrossMachineTicketStatus::Accepted,
            lease_epoch: 3,
            local_task_id: Some("tkt-local-1".to_string()),
            summary: None,
            block_reason: None,
            last_report_idempotency_key: None,
            last_report_delivery_outcome: None,
            last_report_review_receipt: None,
            last_report_delivery_proof: None,
            updated_at_ms: 1000,
        };
        let local_tkt = sample_ticket("tkt-local-1", "simple", TicketStatus::Resolved);
        let ctx = RemoteTicketRecoveryContext {
            remote: &inbound,
            local_node_id: "pres-node",
            local_ticket: Some(&local_tkt),
        };
        let plan = s3_remote_ticket_recovery_plan()
            .run(
                &ctx,
                RemoteTicketRecoveryRequest {
                    enforce_inbound_only: true,
                },
            )
            .expect("inbound recovery");
        assert_eq!(
            plan,
            RemoteTicketRecoveryPlan::SendReport {
                remote_ticket_id: "tkt-remote-1".to_string(),
                status: "completed",
                summary: "resolved ok".to_string(),
            }
        );

        let mut self_directed = inbound.clone();
        self_directed.issuer_node_id = "pres-node".to_string();
        let bad_ctx = RemoteTicketRecoveryContext {
            remote: &self_directed,
            local_node_id: "pres-node",
            local_ticket: Some(&local_tkt),
        };
        let err = s3_remote_ticket_recovery_plan()
            .run(
                &bad_ctx,
                RemoteTicketRecoveryRequest {
                    enforce_inbound_only: true,
                },
            )
            .expect_err("self-directed must error");
        assert!(err.contains("invalid self-directed Ticket"));
    }

    #[test]
    fn incoming_report_settlement_cold_policy_controls_inbox_truncation_and_exempt_kinds() {
        let mut cluster = sample_cluster("ceo-node");
        cluster.remote_tickets.insert(
            "tkt-1".to_string(),
            CrossMachineTicketRecord {
                ticket_id: "tkt-1".to_string(),
                parent_ticket_id: None,
                issuer_node_id: "ceo-node".to_string(),
                target_node_id: "node-b".to_string(),
                project_id: "proj-1".to_string(),
                project_name: None,
                title: "Build".to_string(),
                directive: "Build".to_string(),
                kind: "simple".to_string(),
                bug_ids: Vec::new(),
                status: CrossMachineTicketStatus::Dispatched,
                lease_epoch: 3,
                local_task_id: None,
                summary: None,
                block_reason: None,
                last_report_idempotency_key: None,
                last_report_delivery_outcome: None,
                last_report_review_receipt: None,
                last_report_delivery_proof: None,
                updated_at_ms: 1000,
            },
        );
        let origin_tkt = sample_ticket("tkt-1", "simple", TicketStatus::InProgress);
        let custom_policy = ClusterSyncPolicyTable {
            inbox_summary_max_chars: 12,
            exempt_simple_kinds: &[],
        };
        let completed_report = ClusterTicketReport {
            protocol: CLUSTER_TICKET_REPORT_PROTOCOL.to_string(),
            message_id: "ctr-1".to_string(),
            idempotency_key: "report:tkt-1:completed:3".to_string(),
            ticket_id: "tkt-1".to_string(),
            origin_node_id: "ceo-node".to_string(),
            executor_node_id: "node-b".to_string(),
            project_id: "proj-1".to_string(),
            status: "completed".to_string(),
            summary: "All good".to_string(),
            block_reason: None,
            delivery_outcome: None,
            review_receipt: None,
            delivery_proof: None,
            lease_epoch: 3,
            sent_at_ms: 2000,
        };
        let ctx_ok = IncomingTicketReportContext {
            policy: &custom_policy,
            cluster: &cluster,
            report: &completed_report,
            origin_ticket: Some(&origin_tkt),
            origin_task: None,
            origin_task_already_delivered: false,
        };
        let plan_ok = s3_incoming_ticket_report_settlement_plan()
            .run(&ctx_ok, IncomingTicketReportRequest { now_epoch_ms: 2000 })
            .expect("custom exempt completed");
        let IncomingTicketReportPlan::Settle { completed, .. } = plan_ok else {
            panic!("expected Settle");
        };
        assert!(!completed.expect("completed plan").is_exempt_simple_kind);

        let mut blocked_report = completed_report.clone();
        blocked_report.status = "blocked".to_string();
        blocked_report.idempotency_key = "report:tkt-1:blocked:3".to_string();
        blocked_report.block_reason = Some("disk full".to_string());
        let ctx_blk = IncomingTicketReportContext {
            policy: &custom_policy,
            cluster: &cluster,
            report: &blocked_report,
            origin_ticket: Some(&origin_tkt),
            origin_task: None,
            origin_task_already_delivered: false,
        };
        let plan_blk = s3_incoming_ticket_report_settlement_plan()
            .run(&ctx_blk, IncomingTicketReportRequest { now_epoch_ms: 2000 })
            .expect("blocked plan");
        let IncomingTicketReportPlan::Settle { blocked_inbox, .. } = plan_blk else {
            panic!("expected Settle");
        };
        assert_eq!(
            blocked_inbox.expect("inbox plan").summary.chars().count(),
            12
        );
    }

    #[test]
    fn provider_error_intake_plan_creates_and_deduplicates_ceo_monitor_task() {
        let report = ProviderErrorReport {
            source_node_id: "homewrt".into(),
            task_id: "task-1".into(),
            task_title: "巡检".into(),
            project_id: Some("proj-1".into()),
            agent_key: "proj-1:explicit".into(),
            provider_id: "rcc-responses".into(),
            model: "gpt-5.4".into(),
            code: "provider.network".into(),
            message: "connection refused".into(),
            tried_providers: vec!["rcc-responses".into()],
            ticket_id: Some("tkt-1".into()),
            error_sample_path: None,
        };
        let ctx_empty = ProviderErrorIntakeContext {
            report: &report,
            tasks: &[],
        };
        let plan_create = s9_provider_error_intake_plan()
            .run(&ctx_empty, ProviderErrorIntakeRequest { allow_dedup: true })
            .expect("create plan");
        let ProviderErrorIntakePlan::CreateCeoMonitorTask {
            directive,
            dispatch_purpose,
            ..
        } = plan_create
        else {
            panic!("expected CreateCeoMonitorTask");
        };

        let mut open_ceo: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "ceo-mon-1",
            "title": "Provider 异常处置",
            "directive": directive,
            "ownerEpoch": 1,
            "status": TaskStatus::Running,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z",
        }))
        .expect("sample open_ceo");
        open_ceo.agent_key = Some(DEFAULT_CEO_AGENT_KEY.into());
        open_ceo.stage = Some(TaskStage::Executing);
        open_ceo.dispatch_purpose = Some(dispatch_purpose);

        let tasks = [open_ceo];
        let ctx_dup = ProviderErrorIntakeContext {
            report: &report,
            tasks: &tasks,
        };
        let plan_dup = s9_provider_error_intake_plan()
            .run(&ctx_dup, ProviderErrorIntakeRequest { allow_dedup: true })
            .expect("dedup plan");
        assert_eq!(
            plan_dup,
            ProviderErrorIntakePlan::Deduplicated {
                existing_ceo_task_id: "ceo-mon-1".into(),
                dedup_tag: "[provider-error:homewrt:rcc-responses:provider.network]".into(),
            }
        );
    }
}
