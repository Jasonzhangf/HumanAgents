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

use crate::chip::{Chain2, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::fsm::{
    evaluate_patrol_event_transition, evaluate_patrol_trigger, PatrolEventState, PatrolStateView,
    PatrolTriggerDecision,
};
use crate::patrol_pool_op::{
    clamp_silence_secs, compute_fingerprint, normalize_patrol_dedup_key, normalize_patrol_pool_key,
    parse_severity, PatrolEventIngestPayload, PatrolPoolEvent, PatrolSourceConfig,
};
use ha_types::{
    AdmittedPatrolEvent, AdmittedWatchdogSweep, InboxPriority, PatrolIngestDecision,
    PatrolSweepRef, ProjectScopeId, WatchdogSweepPhase, WatchdogSweepPhasePlan,
};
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
struct WatchdogSweepPolicyRule {
    has_project_scope: bool,
    include_ticket_holders: bool,
    reconcile_global_ledgers: bool,
    sweep_orphans: bool,
    alert_abnormal_children: bool,
    wake_settled_child_waves: bool,
    wake_ready_for_review_owners: bool,
    sweep_unattended_ticket_holders: bool,
}

// @table:decisions module=s7_patrol_telemetry object=WatchdogSweepPhasePolicy
const WATCHDOG_SWEEP_PHASE_POLICY_TABLE: &[WatchdogSweepPolicyRule] = &[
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

/// Step 1 (`S7_WATCHDOG_SWEEP`): validates non-empty sweep identity and optional project scope.
pub struct ValidateWatchdogSweepScope;

impl TypedChip<(), WatchdogSweepRequest, ValidatedWatchdogSweepScope, String>
    for ValidateWatchdogSweepScope
{
    fn run(
        &self,
        _: &(),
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateWatchdogSweepScope",
            "watchdog_sweep_request",
            "validated_watchdog_sweep_scope",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 (`S7_WATCHDOG_SWEEP`): selects the ordered 5-phase anomaly sweep plan via
/// `WATCHDOG_SWEEP_PHASE_POLICY_TABLE` (`appsdk_table_engine::find_rule`).
pub struct PlanAnomalySweepPhases;

impl TypedChip<(), ValidatedWatchdogSweepScope, AdmittedWatchdogSweep, String>
    for PlanAnomalySweepPhases
{
    fn run(
        &self,
        _: &(),
        validated: ValidatedWatchdogSweepScope,
    ) -> Result<AdmittedWatchdogSweep, String> {
        let has_project_scope = validated.sweep.project().is_some();
        let rule = appsdk_table_engine::find_rule(WATCHDOG_SWEEP_PHASE_POLICY_TABLE, |r| {
            r.has_project_scope == has_project_scope
                && r.include_ticket_holders == validated.include_ticket_holders
        })
        .map_err(str::to_string)?
        .ok_or_else(|| "WATCHDOG_SWEEP_PHASE_POLICY_TABLE missing rule".to_string())?;

        let mut phases = Vec::with_capacity(7);
        if rule.reconcile_global_ledgers {
            phases.push(WatchdogSweepPhase::ReconcileGlobalLedgers);
        }
        if rule.sweep_orphans {
            phases.push(WatchdogSweepPhase::SweepMissingLivePoolOrphans);
        }
        if rule.alert_abnormal_children {
            phases.push(WatchdogSweepPhase::AlertAbnormalChildrenImmediate);
        }
        if rule.wake_settled_child_waves {
            phases.push(WatchdogSweepPhase::WakeSettledChildWaves);
        }
        if rule.wake_ready_for_review_owners {
            phases.push(WatchdogSweepPhase::WakeReadyForReviewOwners);
        }
        if rule.sweep_unattended_ticket_holders {
            phases.push(WatchdogSweepPhase::SweepUnattendedTicketHolders);
        }
        phases.push(WatchdogSweepPhase::PersistAndFinalizeSweep);

        let phase_plan = WatchdogSweepPhasePlan::new(phases, validated.persist_on_changes)?;
        Ok(AdmittedWatchdogSweep {
            sweep: validated.sweep,
            phase_plan,
            include_ticket_holders: validated.include_ticket_holders,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "PlanAnomalySweepPhases",
            "validated_watchdog_sweep_scope",
            "admitted_watchdog_sweep",
            ChipEffect::Pure,
        )]
    }
}

pub type S7WatchdogSweepChip =
    Composite<Chain2<ValidateWatchdogSweepScope, PlanAnomalySweepPhases, ValidatedWatchdogSweepScope>>;

/// Single authoritative S7 watchdog 5-phase sweep planner chip.
pub static S7_WATCHDOG_SWEEP: S7WatchdogSweepChip = Composite::new(
    "S7WatchdogSweep",
    Chain2::new(ValidateWatchdogSweepScope, PlanAnomalySweepPhases),
);

// ---------------------------------------------------------------------------
// 2. S7PatrolIngestChip:
//    ValidatePatrolEventInput -> AdjudicatePatrolSilenceAndDiff -> AdmittedPatrolEvent
// ---------------------------------------------------------------------------

/// Raw request entering `S7_PATROL_INGEST`.
#[derive(Debug, Clone)]
pub struct PatrolEventIngestRequest {
    pub source: Option<PatrolSourceConfig>,
    pub provided_token: Option<String>,
    pub payload: PatrolEventIngestPayload,
    pub existing_event: Option<PatrolPoolEvent>,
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
enum PatrolTriggerKind {
    Disabled,
    NoNewEvents,
    Silenced,
    Wake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatrolIngestDisposition {
    SkipDisabled,
    MergeUnchanged,
    QueueRecoveryOk,
    QueueChangedSilenced,
    QueueChangedReady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PatrolIngestDispositionRule {
    trigger: PatrolTriggerKind,
    is_recovery_ok: Option<bool>,
    disposition: PatrolIngestDisposition,
}

// @table:decisions module=s7_patrol_telemetry object=PatrolIngestDisposition
const PATROL_INGEST_DISPOSITION_TABLE: &[PatrolIngestDispositionRule] = &[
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

/// Step 1 (`S7_PATROL_INGEST`): validates source registration, `X-Patrol-Token`, and normalizes
/// incoming event fields (`dedup_key`, `status`, `severity`, `summary`, `fingerprint`).
pub struct ValidatePatrolEventInput;

impl TypedChip<(), PatrolEventIngestRequest, ValidatedPatrolEventInput, String>
    for ValidatePatrolEventInput
{
    fn run(
        &self,
        _: &(),
        req: PatrolEventIngestRequest,
    ) -> Result<ValidatedPatrolEventInput, String> {
        let sid = req.payload.source_id.trim();
        if sid.is_empty() {
            return Err("sourceId 不能为空".to_string());
        }
        let Some(source) = req.source else {
            return Err(format!(
                "未注册的外部巡检源：{sid}（必须由外部配置预先登记）"
            ));
        };
        if source.source_id.trim() != sid {
            return Err(format!("外部巡检源标识不匹配：{sid}"));
        }
        if source.enabled {
            let provided = req.provided_token.as_deref().map(str::trim).unwrap_or("");
            if provided.is_empty() || provided != source.token {
                return Err(format!("外部巡检源鉴权失败（X-Patrol-Token 无效）：{sid}"));
            }
        }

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
            .take(1200)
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
            metrics: req.payload.metrics,
            existing_event: req.existing_event,
            silenced_until_epoch: req.silenced_until_epoch,
            now_epoch: req.now_epoch,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidatePatrolEventInput",
            "patrol_event_ingest_request",
            "validated_patrol_event_input",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 (`S7_PATROL_INGEST`): evaluates `PatrolEventState` FSM transition, fingerprint diff,
/// and persisted silence window via `evaluate_patrol_trigger` + `PATROL_INGEST_DISPOSITION_TABLE`.
pub struct AdjudicatePatrolSilenceAndDiff;

impl TypedChip<(), ValidatedPatrolEventInput, AdmittedPatrolEvent, String>
    for AdjudicatePatrolSilenceAndDiff
{
    fn run(
        &self,
        _: &(),
        validated: ValidatedPatrolEventInput,
    ) -> Result<AdmittedPatrolEvent, String> {
        let (next_state, diff_detected) = match validated.existing_event.as_ref() {
            Some(existing) => {
                let prev_state = PatrolEventState::parse_persisted(&existing.status);
                let next_state =
                    evaluate_patrol_event_transition(prev_state, validated.incoming_state.to_op())
                        .unwrap_or(validated.incoming_state);
                let next_status_str = next_state.as_str();
                let diff = existing.fingerprint != validated.fingerprint
                    || existing.status != next_status_str;
                (next_state, diff)
            }
            None => (validated.incoming_state, true),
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
        let (trigger_kind, remaining_silence_secs) = match trigger {
            PatrolTriggerDecision::SkipDisabled => (PatrolTriggerKind::Disabled, 0),
            PatrolTriggerDecision::SkipNoNewEvents => (
                PatrolTriggerKind::NoNewEvents,
                validated
                    .silenced_until_epoch
                    .map(|u| (u - validated.now_epoch).max(0))
                    .unwrap_or(0),
            ),
            PatrolTriggerDecision::SkipSilenced { remaining_secs } => {
                (PatrolTriggerKind::Silenced, remaining_secs.max(0))
            }
            PatrolTriggerDecision::Wake { .. } => (PatrolTriggerKind::Wake, 0),
        };

        let m_opt = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
        let rule = appsdk_table_engine::find_rule(PATROL_INGEST_DISPOSITION_TABLE, |r| {
            r.trigger == trigger_kind && m_opt(r.is_recovery_ok, is_recovery_ok)
        })
        .map_err(str::to_string)?
        .ok_or_else(|| "PATROL_INGEST_DISPOSITION_TABLE missing rule".to_string())?;

        let decision = match rule.disposition {
            PatrolIngestDisposition::SkipDisabled => PatrolIngestDecision::SkipDisabled,
            PatrolIngestDisposition::MergeUnchanged => PatrolIngestDecision::MergeUnchanged,
            PatrolIngestDisposition::QueueRecoveryOk => PatrolIngestDecision::QueueRecoveryOk,
            PatrolIngestDisposition::QueueChangedSilenced => {
                PatrolIngestDecision::QueueChangedSilenced {
                    retry_after_secs: remaining_silence_secs,
                }
            }
            PatrolIngestDisposition::QueueChangedReady => PatrolIngestDecision::QueueChangedReady,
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AdjudicatePatrolSilenceAndDiff",
            "validated_patrol_event_input",
            "admitted_patrol_event",
            ChipEffect::Pure,
        )]
    }
}

pub type S7PatrolIngestChip =
    Composite<Chain2<ValidatePatrolEventInput, AdjudicatePatrolSilenceAndDiff, ValidatedPatrolEventInput>>;

/// Single authoritative S7 external patrol event ingestion & silence/diff gate chip.
pub static S7_PATROL_INGEST: S7PatrolIngestChip = Composite::new(
    "S7PatrolIngest",
    Chain2::new(ValidatePatrolEventInput, AdjudicatePatrolSilenceAndDiff),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::{verify_port_wiring, CompositeChip};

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
        let sweep_steps = S7_WATCHDOG_SWEEP.inspect();
        assert_eq!(
            sweep_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["ValidateWatchdogSweepScope", "PlanAnomalySweepPhases"]
        );
        verify_port_wiring(&sweep_steps).unwrap();
        assert_eq!(S7_WATCHDOG_SWEEP.name(), "S7WatchdogSweep");

        let ingest_steps = S7_PATROL_INGEST.inspect();
        assert_eq!(
            ingest_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["ValidatePatrolEventInput", "AdjudicatePatrolSilenceAndDiff"]
        );
        verify_port_wiring(&ingest_steps).unwrap();
        assert_eq!(S7_PATROL_INGEST.name(), "S7PatrolIngest");
    }

    #[test]
    fn dagpipe_graph_arcs_match_s7_chip_ports() {
        let graph: Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s7-patrol-telemetry.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(nodes.len(), 5);
        assert_eq!(edges.len(), 4);

        for (idx, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], nodes[idx]["id"]);
            assert_eq!(edge["to"], nodes[idx + 1]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx]["output"]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx + 1]["inputs"][0]);
        }

        let sweep_steps = S7_WATCHDOG_SWEEP.inspect();
        for (node, step) in nodes[0..2].iter().zip(&sweep_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let ingest_steps = S7_PATROL_INGEST.inspect();
        for (node, step) in nodes[3..5].iter().zip(&ingest_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }
    }

    #[test]
    fn watchdog_sweep_validates_scope_and_plans_exact_phase_order() {
        let err = S7_WATCHDOG_SWEEP
            .run(
                &(),
                WatchdogSweepRequest {
                    sweep_id: "   ".into(),
                    project_id: None,
                    include_ticket_holders: true,
                    persist_on_changes: true,
                },
            )
            .unwrap_err();
        assert!(err.contains("sweepId"), "{err}");

        let full = S7_WATCHDOG_SWEEP
            .run(&(), WatchdogSweepRequest::default())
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

        let scoped_no_tickets = S7_WATCHDOG_SWEEP
            .run(
                &(),
                WatchdogSweepRequest {
                    sweep_id: "proj-sweep".into(),
                    project_id: Some(" proj-a ".into()),
                    include_ticket_holders: false,
                    persist_on_changes: true,
                },
            )
            .unwrap();
        assert_eq!(
            scoped_no_tickets.sweep.project().map(ProjectScopeId::as_str),
            Some("proj-a")
        );
        assert!(!scoped_no_tickets
            .phase_plan
            .includes_phase(WatchdogSweepPhase::SweepUnattendedTicketHolders));
    }

    #[test]
    fn patrol_ingest_rejects_unregistered_or_bad_token_and_skips_disabled_source() {
        let missing_sid = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: Some(sample_source(true)),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: PatrolEventIngestPayload {
                        source_id: "  ".into(),
                        dedup_key: None,
                        status: None,
                        severity: None,
                        summary: None,
                        fingerprint: None,
                        metrics: None,
                    },
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap_err();
        assert!(missing_sid.contains("sourceId"), "{missing_sid}");

        let unregistered = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: None,
                    provided_token: Some("secret-patrol-token".into()),
                    payload: sample_payload(Some("alert"), Some("timeout")),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap_err();
        assert!(unregistered.contains("未注册"), "{unregistered}");

        let bad_token = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: Some(sample_source(true)),
                    provided_token: Some("wrong-token".into()),
                    payload: sample_payload(Some("alert"), Some("timeout")),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap_err();
        assert!(bad_token.contains("鉴权失败"), "{bad_token}");

        let disabled = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: Some(sample_source(false)),
                    provided_token: None,
                    payload: sample_payload(Some("alert"), Some("timeout")),
                    existing_event: None,
                    silenced_until_epoch: None,
                    now_epoch: 1_000,
                },
            )
            .unwrap();
        assert_eq!(disabled.decision, PatrolIngestDecision::SkipDisabled);
        assert!(!disabled.decision.is_accepted());
        assert!(!disabled.changed);
    }

    #[test]
    fn patrol_ingest_adjudicates_diff_silence_and_recovery_ok() {
        let ready = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: Some(sample_source(true)),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: sample_payload(Some("alert"), Some("  dns   timeout  ")),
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
        let unchanged = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: Some(sample_source(true)),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: sample_payload(Some("alert"), Some("dns timeout")),
                    existing_event: Some(existing.clone()),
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
        let silenced = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: Some(sample_source(true)),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: sample_payload(Some("alert"), Some("wan packet loss 100%")),
                    existing_event: Some(existing.clone()),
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
        let recovery = S7_PATROL_INGEST
            .run(
                &(),
                PatrolEventIngestRequest {
                    source: Some(sample_source(true)),
                    provided_token: Some("secret-patrol-token".into()),
                    payload: sample_payload(Some("resolved"), Some("dns recovered")),
                    existing_event: Some(existing),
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
