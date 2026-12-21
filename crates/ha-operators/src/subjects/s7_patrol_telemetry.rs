// @chip:circuit-pure
//! S7 Patrol & Telemetry (`WatchdogSweep` + `PatrolEvent` ingestion):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S7 subject:
//! - `S7_WATCHDOG_SWEEP`: `ValidateWatchdogSweepScope -> PlanAnomalySweepPhases`
//!   -> `AdmittedWatchdogSweep`
//! - `S7_PATROL_INGEST`: `ValidatePatrolEventInput -> AdjudicatePatrolSilenceAndDiff`
//!   -> `AdmittedPatrolEvent`
//!
//! All discrete decisions delegate to `appsdk_table_engine::find_rule` and the existing
//! patrol/watchdog operator tables (`evaluate_patrol_event_transition`, `evaluate_patrol_trigger`,
//! `clamp_silence_secs`, `compute_fingerprint`, `parse_severity`). Zero IO, zero wall-clock/RNG
//! side effects.

use crate::fsm::{
    evaluate_patrol_event_transition, evaluate_patrol_trigger, PatrolEventState, PatrolStateView,
    PatrolTriggerDecision,
};
use crate::patrol_pool_op::{
    clamp_silence_secs, compute_fingerprint, normalize_patrol_dedup_key, normalize_patrol_pool_key,
    parse_severity, PatrolEventIngestPayload, PatrolPoolEvent, PatrolSourceConfig,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    AdmittedPatrolEvent, AdmittedWatchdogSweep, InboxPriority, PatrolIngestDecision,
    PatrolSweepRef, ProjectScopeId, WatchdogSweepPhase, WatchdogSweepPhasePlan,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::Value;

// ---------------------------------------------------------------------------
// 1. S7WatchdogSweepChip:
//    ValidateWatchdogSweepScope -> PlanAnomalySweepPhases -> AdmittedWatchdogSweep
// ---------------------------------------------------------------------------

/// Raw request entering `S7_WATCHDOG_SWEEP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogSweepRequest {
    pub sweep_id: String,
    pub project_id: Option<String>,
    pub include_ticket_holders: bool,
    pub persist_on_changes: bool,
}

impl Default for WatchdogSweepRequest {
    fn default() -> Self {
        Self {
            sweep_id: "watchdog-anomaly-sweep".to_string(),
            project_id: None,
            include_ticket_holders: true,
            persist_on_changes: true,
        }
    }
}

/// Port emitted after validating sweep identity and optional project scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedWatchdogSweepScope {
    pub sweep: PatrolSweepRef,
    pub include_ticket_holders: bool,
    pub persist_on_changes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogSweepPolicyRule {
    pub has_project_scope: bool,
    pub include_ticket_holders: bool,
    pub reconcile_global_ledgers: bool,
    pub sweep_orphans: bool,
    pub alert_abnormal_children: bool,
    pub wake_settled_child_waves: bool,
    pub wake_ready_for_review_owners: bool,
    pub sweep_unattended_ticket_holders: bool,
}

// @table:decisions module=s7_patrol_telemetry object=WatchdogSweepPhasePolicy
pub const WATCHDOG_SWEEP_PHASE_POLICY_TABLE: &[WatchdogSweepPolicyRule] = &[
    WatchdogSweepPolicyRule {
        has_project_scope: false,
        include_ticket_holders: true,
        reconcile_global_ledgers: true,
        sweep_orphans: true,
        alert_abnormal_children: true,
        wake_settled_child_waves: true,
        wake_ready_for_review_owners: true,
        sweep_unattended_ticket_holders: true,
    },
    WatchdogSweepPolicyRule {
        has_project_scope: false,
        include_ticket_holders: false,
        reconcile_global_ledgers: true,
        sweep_orphans: true,
        alert_abnormal_children: true,
        wake_settled_child_waves: true,
        wake_ready_for_review_owners: true,
        sweep_unattended_ticket_holders: false,
    },
    WatchdogSweepPolicyRule {
        has_project_scope: true,
        include_ticket_holders: true,
        reconcile_global_ledgers: true,
        sweep_orphans: true,
        alert_abnormal_children: true,
        wake_settled_child_waves: true,
        wake_ready_for_review_owners: true,
        sweep_unattended_ticket_holders: true,
    },
    WatchdogSweepPolicyRule {
        has_project_scope: true,
        include_ticket_holders: false,
        reconcile_global_ledgers: true,
        sweep_orphans: true,
        alert_abnormal_children: true,
        wake_settled_child_waves: true,
        wake_ready_for_review_owners: true,
        sweep_unattended_ticket_holders: false,
    },
];

/// Cold policy table injected into `s7_watchdog_sweep` via `&S7WatchdogSweepPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S7WatchdogSweepPolicyTable {
    pub phase_rules: &'static [WatchdogSweepPolicyRule],
}

pub const DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE: S7WatchdogSweepPolicyTable =
    S7WatchdogSweepPolicyTable {
        phase_rules: WATCHDOG_SWEEP_PHASE_POLICY_TABLE,
    };

/// Step 1 (`s7_watchdog_sweep`): validates non-empty sweep identity and optional project scope.
fn validate_watchdog_sweep_scope(
    _policy: &S7WatchdogSweepPolicyTable,
    req: WatchdogSweepRequest,
) -> Result<ValidatedWatchdogSweepScope, String> {
    let project = ProjectScopeId::parse_optional(req.project_id.as_deref());
    let sweep = PatrolSweepRef::new(&req.sweep_id, project)?;
    Ok(ValidatedWatchdogSweepScope {
        sweep,
        include_ticket_holders: req.include_ticket_holders,
        persist_on_changes: req.persist_on_changes,
    })
}

/// Step 2 (`s7_watchdog_sweep`): selects the ordered 5-phase anomaly sweep plan via
/// `policy.phase_rules` (`appsdk_table_engine::find_rule`).
fn plan_anomaly_sweep_phases(
    policy: &S7WatchdogSweepPolicyTable,
    validated: ValidatedWatchdogSweepScope,
) -> Result<AdmittedWatchdogSweep, String> {
    let has_project_scope = validated.sweep.project().is_some();
    let rule = appsdk_table_engine::find_rule(policy.phase_rules, |r| {
        r.has_project_scope == has_project_scope
            && r.include_ticket_holders == validated.include_ticket_holders
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "WATCHDOG_SWEEP_PHASE_POLICY_TABLE missing rule".to_string())?;

    let mut phases = Vec::with_capacity(7);
    rule.reconcile_global_ledgers
        .then(|| phases.push(WatchdogSweepPhase::ReconcileGlobalLedgers))
        .unwrap_or(());
    rule.sweep_orphans
        .then(|| phases.push(WatchdogSweepPhase::SweepMissingLivePoolOrphans))
        .unwrap_or(());
    rule.alert_abnormal_children
        .then(|| phases.push(WatchdogSweepPhase::AlertAbnormalChildrenImmediate))
        .unwrap_or(());
    rule.wake_settled_child_waves
        .then(|| phases.push(WatchdogSweepPhase::WakeSettledChildWaves))
        .unwrap_or(());
    rule.wake_ready_for_review_owners
        .then(|| phases.push(WatchdogSweepPhase::WakeReadyForReviewOwners))
        .unwrap_or(());
    rule.sweep_unattended_ticket_holders
        .then(|| phases.push(WatchdogSweepPhase::SweepUnattendedTicketHolders))
        .unwrap_or(());
    phases.push(WatchdogSweepPhase::PersistAndFinalizeSweep);

    let phase_plan = WatchdogSweepPhasePlan::new(phases, validated.persist_on_changes)?;
    Ok(AdmittedWatchdogSweep {
        sweep: validated.sweep,
        phase_plan,
        include_ticket_holders: validated.include_ticket_holders,
    })
}

/// Single authoritative S7 watchdog 5-phase sweep planner chip.
#[compile_chips(typed)]
pub fn s7_watchdog_sweep(
) -> impl CompositeChip<S7WatchdogSweepPolicyTable, WatchdogSweepRequest, AdmittedWatchdogSweep> {
    StaticChain::bind_chips(
        "S7WatchdogSweep",
        "watchdog_sweep_request",
        "admitted_watchdog_sweep",
        [
            Chip::new(
                "ValidateWatchdogSweepScope",
                "watchdog_sweep_request",
                "validated_watchdog_sweep_scope",
                Effect::Pure,
                validate_watchdog_sweep_scope,
            ),
            Chip::new(
                "PlanAnomalySweepPhases",
                "validated_watchdog_sweep_scope",
                "admitted_watchdog_sweep",
                Effect::Pure,
                plan_anomaly_sweep_phases,
            ),
        ],
    )
}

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

    AdmittedPatrolEvent::new(
        validated.sweep,
        &validated.pool_key,
        &validated.source_id,
        &validated.dedup_key,
        status,
        validated.severity,
        validated.summary,
        &validated.fingerprint,
        validated.metrics,
        validated.now_epoch,
        remaining_silence_secs,
        decision,
    )
}

/// Single authoritative S7 external patrol event ingestion & silence/diff gate chip.
#[compile_chips(typed)]
pub fn s7_patrol_ingest(
) -> impl CompositeChip<S7PatrolIngestPolicyTable, PatrolEventIngestRequest, AdmittedPatrolEvent> {
    StaticChain::bind_chips(
        "S7PatrolIngest",
        "patrol_event_ingest_request",
        "admitted_patrol_event",
        [
            Chip::new(
                "ValidatePatrolEventInput",
                "patrol_event_ingest_request",
                "validated_patrol_event_input",
                Effect::Pure,
                validate_patrol_event_input,
            ),
            Chip::new(
                "AdjudicatePatrolSilenceAndDiff",
                "validated_patrol_event_input",
                "admitted_patrol_event",
                Effect::Pure,
                adjudicate_patrol_silence_and_diff,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pipeline_runtime::ontology::CompositeChip;

    fn sample_source(enabled: bool) -> PatrolSourceConfig {
        PatrolSourceConfig {
            source_id: "homewrt-net".into(),
            project_id: "proj-net".into(),
            target_agent_key: "proj-net:explicit".into(),
            token: "secret-patrol-token".into(),
            silence_secs: 3600,
            min_priority_when_busy: InboxPriority::P0,
            min_priority_when_idle: InboxPriority::P1,
            enabled,
            description: "router monitor".into(),
            updated_at: String::new(),
        }
    }

    fn sample_payload(status: Option<&str>, summary: Option<&str>) -> PatrolEventIngestPayload {
        PatrolEventIngestPayload {
            source_id: "homewrt-net".into(),
            dedup_key: Some("dns-53".into()),
            status: status.map(ToString::to_string),
            severity: Some("P1".into()),
            summary: summary.map(ToString::to_string),
            fingerprint: None,
            metrics: Some(serde_json::json!({ "rttMs": 120 })),
        }
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s7_chips() {
        let sweep = s7_watchdog_sweep();
        let sweep_insp = sweep.inspect();
        assert_eq!(
            sweep_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateWatchdogSweepScope", "PlanAnomalySweepPhases"]
        );
        pipeline_runtime::graph_topology(&sweep_insp.graph).unwrap();
        assert_eq!(sweep_insp.graph.id, "S7WatchdogSweep");

        let ingest = s7_patrol_ingest();
        let ingest_insp = ingest.inspect();
        assert_eq!(
            ingest_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidatePatrolEventInput", "AdjudicatePatrolSilenceAndDiff"]
        );
        pipeline_runtime::graph_topology(&ingest_insp.graph).unwrap();
        assert_eq!(ingest_insp.graph.id, "S7PatrolIngest");
    }

    #[test]
    fn watchdog_sweep_validates_scope_and_plans_exact_phase_order() {
        let err = s7_watchdog_sweep()
            .run(
                &DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE,
                WatchdogSweepRequest {
                    sweep_id: "   ".into(),
                    project_id: None,
                    include_ticket_holders: true,
                    persist_on_changes: true,
                },
            )
            .unwrap_err();
        assert!(err.contains("sweepId"), "{err}");

        let full = s7_watchdog_sweep()
            .run(
                &DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE,
                WatchdogSweepRequest::default(),
            )
            .unwrap();
        assert_eq!(
            full.phase_plan.phases(),
            &[
                WatchdogSweepPhase::ReconcileGlobalLedgers,
                WatchdogSweepPhase::SweepMissingLivePoolOrphans,
                WatchdogSweepPhase::AlertAbnormalChildrenImmediate,
                WatchdogSweepPhase::WakeSettledChildWaves,
                WatchdogSweepPhase::WakeReadyForReviewOwners,
                WatchdogSweepPhase::SweepUnattendedTicketHolders,
                WatchdogSweepPhase::PersistAndFinalizeSweep,
            ]
        );

        let scoped_no_tickets = s7_watchdog_sweep()
            .run(
                &DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE,
                WatchdogSweepRequest {
                    sweep_id: "proj-sweep".into(),
                    project_id: Some(" proj-a ".into()),
                    include_ticket_holders: false,
                    persist_on_changes: true,
                },
            )
            .unwrap();
        assert_eq!(
            scoped_no_tickets
                .sweep
                .project()
                .map(ProjectScopeId::as_str),
            Some("proj-a")
        );
        assert!(!scoped_no_tickets
            .phase_plan
            .phases()
            .contains(&WatchdogSweepPhase::SweepUnattendedTicketHolders));
    }

    #[test]
    fn patrol_ingest_rejects_unregistered_or_bad_token_and_skips_disabled_source() {
        let missing_sid = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: Some(Box::new(sample_source(true))),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: Box::new(PatrolEventIngestPayload {
                        source_id: "  ".into(),
                        dedup_key: None,
                        status: None,
                        severity: None,
                        summary: None,
                        fingerprint: None,
                        metrics: None,
                    }),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap_err();
        assert!(missing_sid.contains("sourceId"), "{missing_sid}");

        let unregistered = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: None,
                    provided_token: Some("secret-patrol-token".into()),
                    payload: Box::new(sample_payload(Some("alert"), Some("timeout"))),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap_err();
        assert!(unregistered.contains("未注册"), "{unregistered}");

        let bad_token = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: Some(Box::new(sample_source(true))),
                    provided_token: Some("wrong-token".into()),
                    payload: Box::new(sample_payload(Some("alert"), Some("timeout"))),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap_err();
        assert!(bad_token.contains("鉴权失败"), "{bad_token}");

        let disabled = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: Some(Box::new(sample_source(false))),
                    provided_token: None,
                    payload: Box::new(sample_payload(Some("alert"), Some("timeout"))),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap();
        assert_eq!(disabled.decision, PatrolIngestDecision::SkipDisabled);
        assert!(!disabled.changed);
    }

    #[test]
    fn patrol_ingest_adjudicates_diff_silence_and_recovery_ok() {
        let ready = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: Some(Box::new(sample_source(true))),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: Box::new(sample_payload(Some("alert"), Some("  dns   timeout  "))),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap();
        assert_eq!(ready.decision, PatrolIngestDecision::QueueChangedReady);
        assert_eq!(ready.pool_key, "homewrt-net:dns-53");
        assert_eq!(ready.fingerprint, "alert:P1:dns timeout");
        assert!(ready.changed);
        assert!(ready.mark_pending_evaluation);

        let existing = PatrolPoolEvent {
            key: ready.pool_key.clone(),
            source_id: ready.source_id.clone(),
            dedup_key: ready.dedup_key.clone(),
            status: ready.status.clone(),
            severity: ready.severity,
            summary: ready.summary.clone(),
            fingerprint: ready.fingerprint.clone(),
            metrics: ready.metrics.clone(),
            occurrence_count: 1,
            first_seen_at: 1_000,
            last_seen_at: 1_000,
            last_evaluated_fingerprint: Some(ready.fingerprint.clone()),
            last_dispatched_at: Some(1_000),
            pending_evaluation: false,
        };

        // Identical snapshot merges without marking changed or pending
        let unchanged = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: Some(Box::new(sample_source(true))),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: Box::new(sample_payload(Some("alert"), Some("dns timeout"))),
                    existing_event: Some(Box::new(existing.clone())),
                    silenced_until_epoch: Some(4_600),
                    now_epoch: 1_200,
                },
            )
            .unwrap();
        assert_eq!(unchanged.decision, PatrolIngestDecision::MergeUnchanged);
        assert!(!unchanged.changed);
        assert!(!unchanged.mark_pending_evaluation);
        assert_eq!(unchanged.retry_after_secs, 3_400);

        // Changed alert while silenced queues with retry_after_secs
        let silenced = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: Some(Box::new(sample_source(true))),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: Box::new(sample_payload(Some("alert"), Some("wan packet loss 100%"))),
                    existing_event: Some(Box::new(existing.clone())),
                    silenced_until_epoch: Some(4_600),
                    now_epoch: 1_200,
                },
            )
            .unwrap();
        assert_eq!(
            silenced.decision,
            PatrolIngestDecision::QueueChangedSilenced {
                retry_after_secs: 3_400
            }
        );
        assert!(silenced.changed);
        assert!(silenced.mark_pending_evaluation);
        assert_eq!(silenced.retry_after_secs, 3_400);

        // Recovery ("resolved" -> "ok") queues as QueueRecoveryOk even inside silence
        let recovery = s7_patrol_ingest()
            .run(
                &DEFAULT_S7_PATROL_INGEST_POLICY_TABLE,
                PatrolEventIngestRequest {
                    source: Some(Box::new(sample_source(true))),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: Box::new(sample_payload(Some("resolved"), Some("dns recovered"))),
                    existing_event: Some(Box::new(existing)),
                    silenced_until_epoch: Some(4_600),
                    now_epoch: 1_300,
                },
            )
            .unwrap();
        assert_eq!(recovery.status, "ok");
        assert_eq!(recovery.decision, PatrolIngestDecision::QueueRecoveryOk);
        assert!(recovery.changed);
        assert!(recovery.mark_pending_evaluation);
    }
}

pub use super::s7_watchdog_repair_plan::*;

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
