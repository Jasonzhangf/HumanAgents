// @chip:circuit-pure
//! S7 Patrol Event ingestion: pure compile-time-typed `CompositeChip` pipeline.
//!
//! `S7_PATROL_INGEST`: `ValidatePatrolEventInput -> AdjudicatePatrolSilenceAndDiff`
//! -> `AdmittedPatrolEvent`.
//!
//! All discrete decisions delegate to `appsdk_table_engine::find_rule` and the existing
//! patrol operator tables (`evaluate_patrol_event_transition`, `evaluate_patrol_trigger`,
//! `clamp_silence_secs`, `compute_fingerprint`, `parse_severity`). Zero IO, zero wall-clock/RNG
//! side effects.

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::fsm::{
    evaluate_patrol_event_transition, evaluate_patrol_trigger, PatrolEventState, PatrolStateView,
    PatrolTriggerDecision,
};
use crate::patrol_pool_op::{
    clamp_silence_secs, compute_fingerprint, normalize_patrol_dedup_key, normalize_patrol_pool_key,
    parse_severity, PatrolEventIngestPayload, PatrolPoolEvent, PatrolSourceConfig,
};
use ha_types::{
    AdmittedPatrolEvent, InboxPriority, PatrolIngestDecision, PatrolSweepRef, ProjectScopeId,
};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::Value;

// ---------------------------------------------------------------------------
// 2. S7PatrolIngestChip:
//    ValidatePatrolEventInput -> AdjudicatePatrolSilenceAndDiff -> AdmittedPatrolEvent
// ---------------------------------------------------------------------------

/// Raw request entering `S7_PATROL_INGEST`.
#[derive(Debug, Clone)]
pub struct PatrolEventIngestRequest {
    pub source: Option<Box<PatrolSourceConfig>>,
    pub provided_token: Option<String>,
    pub payload: Box<PatrolEventIngestPayload>,
    pub existing_event: Option<Box<PatrolPoolEvent>>,
    pub silenced_until_epoch: Option<i64>,
    pub now_epoch: i64,
}

/// Port emitted after verifying source registration, token authentication, and normalized fields.
#[derive(Debug, Clone)]
pub struct ValidatedPatrolEventInput {
    pub sweep: PatrolSweepRef,
    pub source_id: String,
    pub source_enabled: bool,
    pub source_silence_secs: u64,
    pub dedup_key: String,
    pub pool_key: String,
    pub incoming_state: PatrolEventState,
    pub severity: InboxPriority,
    pub summary: String,
    pub fingerprint: String,
    pub metrics: Option<Value>,
    pub existing_event: Option<PatrolPoolEvent>,
    pub silenced_until_epoch: Option<i64>,
    pub now_epoch: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolTriggerKind {
    Disabled,
    NoNewEvents,
    Silenced,
    Wake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolIngestDisposition {
    SkipDisabled,
    MergeUnchanged,
    QueueRecoveryOk,
    QueueChangedSilenced,
    QueueChangedReady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatrolIngestDispositionRule {
    pub trigger: PatrolTriggerKind,
    pub is_recovery_ok: Option<bool>,
    pub disposition: PatrolIngestDisposition,
}

// @table:decisions module=s7_patrol_telemetry object=PatrolIngestDisposition
pub const PATROL_INGEST_DISPOSITION_TABLE: &[PatrolIngestDispositionRule] = &[
    PatrolIngestDispositionRule {
        trigger: PatrolTriggerKind::Disabled,
        is_recovery_ok: None,
        disposition: PatrolIngestDisposition::SkipDisabled,
    },
    PatrolIngestDispositionRule {
        trigger: PatrolTriggerKind::NoNewEvents,
        is_recovery_ok: None,
        disposition: PatrolIngestDisposition::MergeUnchanged,
    },
    PatrolIngestDispositionRule {
        trigger: PatrolTriggerKind::Silenced,
        is_recovery_ok: Some(true),
        disposition: PatrolIngestDisposition::QueueRecoveryOk,
    },
    PatrolIngestDispositionRule {
        trigger: PatrolTriggerKind::Silenced,
        is_recovery_ok: Some(false),
        disposition: PatrolIngestDisposition::QueueChangedSilenced,
    },
    PatrolIngestDispositionRule {
        trigger: PatrolTriggerKind::Wake,
        is_recovery_ok: Some(true),
        disposition: PatrolIngestDisposition::QueueRecoveryOk,
    },
    PatrolIngestDispositionRule {
        trigger: PatrolTriggerKind::Wake,
        is_recovery_ok: Some(false),
        disposition: PatrolIngestDisposition::QueueChangedReady,
    },
];

/// Cold policy table injected into `s7_patrol_ingest` via `&S7PatrolIngestPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S7PatrolIngestPolicyTable {
    pub summary_max_chars: usize,
    pub require_token_when_enabled: bool,
    pub disposition_rules: &'static [PatrolIngestDispositionRule],
}

pub const DEFAULT_S7_PATROL_INGEST_POLICY_TABLE: S7PatrolIngestPolicyTable =
    S7PatrolIngestPolicyTable {
        summary_max_chars: 1200,
        require_token_when_enabled: true,
        disposition_rules: PATROL_INGEST_DISPOSITION_TABLE,
    };

/// Step 1 (`s7_patrol_ingest`): validates source registration, `X-Patrol-Token`, and normalizes
/// incoming event fields (`dedup_key`, `status`, `severity`, `summary`, `fingerprint`).
fn validate_patrol_event_input(
    policy: &S7PatrolIngestPolicyTable,
    req: PatrolEventIngestRequest,
) -> Result<ValidatedPatrolEventInput, String> {
    let sid = req.payload.source_id.trim();
    let Some(()) = logic::not(sid.is_empty()).then_some(()) else {
        return Err("sourceId 不能为空".to_string());
    };
    let Some(source) = req.source else {
        return Err(format!(
            "未注册的外部巡检源：{sid}（必须由外部配置预先登记）"
        ));
    };
    let Some(()) = cmp::eq(source.source_id.trim(), sid).then_some(()) else {
        return Err(format!("外部巡检源标识不匹配：{sid}"));
    };
    let auth_required = logic::and(source.enabled, policy.require_token_when_enabled);
    let provided = req.provided_token.as_deref().map(str::trim).unwrap_or("");
    let auth_failed = logic::and(
        auth_required,
        logic::or(provided.is_empty(), provided != source.token),
    );
    let Some(()) = logic::not(auth_failed).then_some(()) else {
        return Err(format!("外部巡检源鉴权失败（X-Patrol-Token 无效）：{sid}"));
    };

    let project = ProjectScopeId::parse_optional(Some(source.project_id.as_str()));
    let sweep = PatrolSweepRef::new(sid, project)?;
    let dedup_key = normalize_patrol_dedup_key(req.payload.dedup_key.as_deref());
    let pool_key = normalize_patrol_pool_key(sid, Some(&dedup_key));
    let incoming_state = PatrolEventState::from_incoming(req.payload.status.as_deref());
    let severity = parse_severity(req.payload.severity.as_deref());
    let summary = req
        .payload
        .summary
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(policy.summary_max_chars)
        .collect::<String>();
    let fingerprint = compute_fingerprint(
        incoming_state.as_str(),
        severity,
        &summary,
        req.payload.fingerprint.as_deref(),
    );

    Ok(ValidatedPatrolEventInput {
        sweep,
        source_id: sid.to_string(),
        source_enabled: source.enabled,
        source_silence_secs: source.silence_secs,
        dedup_key,
        pool_key,
        incoming_state,
        severity,
        summary,
        fingerprint,
        metrics: req.payload.metrics.clone(),
        existing_event: req.existing_event.map(|b| *b),
        silenced_until_epoch: req.silenced_until_epoch,
        now_epoch: req.now_epoch,
    })
}

/// Step 2 (`s7_patrol_ingest`): evaluates `PatrolEventState` FSM transition, fingerprint diff,
/// and persisted silence window via `evaluate_patrol_trigger` + `policy.disposition_rules`.
fn adjudicate_patrol_silence_and_diff(
    policy: &S7PatrolIngestPolicyTable,
    validated: ValidatedPatrolEventInput,
) -> Result<AdmittedPatrolEvent, String> {
    let (next_state, diff_detected) = 'existing: {
        let Some(existing) = validated.existing_event.as_ref() else {
            break 'existing (validated.incoming_state, true);
        };
        let prev_state = PatrolEventState::parse_persisted(&existing.status);
        let next_state =
            evaluate_patrol_event_transition(prev_state, validated.incoming_state.to_op())
                .unwrap_or(validated.incoming_state);
        let next_status_str = next_state.as_str();
        let diff = logic::or(
            cmp::ne(&existing.fingerprint, &validated.fingerprint),
            cmp::ne(&existing.status, &next_status_str.to_string()),
        );
        break 'existing (next_state, diff);
    };
    let status = next_state.as_str();
    let is_recovery_ok = next_state == PatrolEventState::Ok;

    let lock_secs = clamp_silence_secs(validated.source_silence_secs) as i64;
    let trigger = evaluate_patrol_trigger(
        &PatrolStateView {
            enabled: validated.source_enabled,
            silenced_until_epoch: validated.silenced_until_epoch,
        },
        validated.now_epoch,
        diff_detected,
        lock_secs,
    );
    let (trigger_kind, remaining_silence_secs) = 'trigger: {
        let PatrolTriggerDecision::SkipDisabled = trigger else {
            let PatrolTriggerDecision::SkipNoNewEvents = trigger else {
                let PatrolTriggerDecision::SkipSilenced { remaining_secs } = trigger else {
                    break 'trigger (PatrolTriggerKind::Wake, 0);
                };
                break 'trigger (PatrolTriggerKind::Silenced, remaining_secs.max(0));
            };
            break 'trigger (
                PatrolTriggerKind::NoNewEvents,
                validated
                    .silenced_until_epoch
                    .map(|u| (u - validated.now_epoch).max(0))
                    .unwrap_or(0),
            );
        };
        break 'trigger (PatrolTriggerKind::Disabled, 0);
    };
    let m_opt = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let rule = appsdk_table_engine::find_rule(policy.disposition_rules, |r| {
        r.trigger == trigger_kind && m_opt(r.is_recovery_ok, is_recovery_ok)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "PATROL_INGEST_DISPOSITION_TABLE missing rule".to_string())?;

    let decision = 'decision: {
        let PatrolIngestDisposition::QueueChangedSilenced = rule.disposition else {
            let unit = mux::mux2_owned(
                cmp::eq(rule.disposition, PatrolIngestDisposition::SkipDisabled),
                PatrolIngestDecision::SkipDisabled,
                mux::mux2_owned(
                    cmp::eq(rule.disposition, PatrolIngestDisposition::MergeUnchanged),
                    PatrolIngestDecision::MergeUnchanged,
                    mux::mux2_owned(
                        cmp::eq(rule.disposition, PatrolIngestDisposition::QueueRecoveryOk),
                        PatrolIngestDecision::QueueRecoveryOk,
                        PatrolIngestDecision::QueueChangedReady,
                    ),
                ),
            );
            break 'decision unit;
        };
        break 'decision PatrolIngestDecision::QueueChangedSilenced {
            retry_after_secs: remaining_silence_secs,
        };
    };

    AdmittedPatrolEvent::mint(
        ha_types::ontology::__mint_seal(),
        ha_types::ontology::AdmittedPatrolEventInput {
            sweep: validated.sweep,
            pool_key: &validated.pool_key,
            source_id: &validated.source_id,
            dedup_key: &validated.dedup_key,
            status,
            severity: validated.severity,
            summary: validated.summary,
            fingerprint: &validated.fingerprint,
            metrics: validated.metrics,
            now_epoch: validated.now_epoch,
            retry_after_secs: remaining_silence_secs,
            decision,
        },
    )
}

pub const CHIP_CHAIN_S7_PATROL_INGEST: ChipChainSpec<2> = ChipChainSpec::new(
    "S7PatrolIngest",
    "patrol_event_ingest_request",
    "admitted_patrol_event",
    [
        ChipStepSpec::new("ValidatePatrolEventInput", "patrol_event_ingest_request", "validated_patrol_event_input", Effect::Pure),
        ChipStepSpec::new("AdjudicatePatrolSilenceAndDiff", "validated_patrol_event_input", "admitted_patrol_event", Effect::Pure),
    ],
);

/// Single authoritative S7 external patrol event ingestion & silence/diff gate chip.

pub fn s7_patrol_ingest(
) -> impl CompositeChip<S7PatrolIngestPolicyTable, PatrolEventIngestRequest, AdmittedPatrolEvent> {
    Chain2::new(
        &CHIP_CHAIN_S7_PATROL_INGEST,
        validate_patrol_event_input,
        adjudicate_patrol_silence_and_diff,
    )
}



// ---------------------------------------------------------------------------
// Patrol job planning helpers (runner normalization, check-state delta, event routing)
// ---------------------------------------------------------------------------

/// Normalizes a requested patrol runner key and validates its role against the
/// authoritative patrol runner whitelist. A project-scoped Patrol key collapses to global:patrol.
pub fn plan_patrol_runner_key(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let Some(()) = logic::not(trimmed.is_empty()).then_some(()) else {
        return Err("巡检执行体 runnerAgentKey 不能为空".to_string());
    };
    let is_patrol = cmp::eq(
        ha_types::ConsoleAgentRole::from_agent_key(trimmed),
        ha_types::ConsoleAgentRole::Patrol,
    );
    let normalized = mux::mux2_owned(
        is_patrol,
        ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string(),
        trimmed.to_string(),
    );
    let role = ha_types::ConsoleAgentRole::from_agent_key(&normalized);
    let allowed = crate::fsm::patrol_fsm_op::is_allowed_patrol_runner_role(role);
    let Some(()) = allowed.then_some(()) else {
        return Err(format!(
            "巡检执行体 runnerAgentKey 必须为全局 Patrol (global:patrol) 或 Explicit/CEO 角色，禁止使用：{normalized}"
        ));
    };
    Ok(normalized)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatrolCheckUpdatePlan {
    pub fill_updated_at: bool,
    pub cs_delta: Option<String>,
    pub cs_alert: bool,
    pub last_delta_from_arg_or_cs: Option<String>,
    pub set_last_changed: bool,
}

/// Combines an incoming check_state snapshot with optional delta/changed arguments.
pub fn plan_patrol_check_update(
    check_state: Option<&ha_types::PatrolCheckState>,
    delta_summary_arg: Option<&str>,
    changed: Option<bool>,
) -> PatrolCheckUpdatePlan {
    let cs_delta = check_state
        .filter(|cs| crate::patrol_op::is_meaningful_delta_text(&cs.last_delta))
        .map(|cs| cs.last_delta.trim().to_string());
    let cs_alert = check_state.is_some_and(|cs| {
        matches!(
            cs.status,
            ha_types::PatrolCheckStatus::Degraded | ha_types::PatrolCheckStatus::Blocked
        )
    });
    let last_delta_from_arg_or_cs = delta_summary_arg
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| cs_delta.clone())
        .or_else(|| (changed == Some(false)).then(|| "无变化".to_string()));
    PatrolCheckUpdatePlan {
        fill_updated_at: check_state.is_some_and(|cs| cs.updated_at.trim().is_empty()),
        cs_delta,
        cs_alert,
        last_delta_from_arg_or_cs,
        set_last_changed: changed == Some(true) || (changed.is_none() && cs_alert),
    }
}

/// Selects the patrol job targeted by an external project event: enabled project-scoped jobs
/// take priority over disabled jobs, preserving the caller-provided ordering within each tier.
pub fn select_patrol_event_job(jobs: &[ha_types::PatrolJob], project_id: &str) -> Option<String> {
    let in_scope = |j: &ha_types::PatrolJob| {
        j.project_id == project_id || j.target_project_ids.iter().any(|t| t == project_id)
    };
    jobs.iter()
        .find(|j| j.enabled && in_scope(j))
        .or_else(|| jobs.iter().find(|j| in_scope(j)))
        .map(|j| j.id.clone())
}
