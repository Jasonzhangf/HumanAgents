//! S7 Patrol & Telemetry runtime Subject (`S7_PATROL_TELEMETRY`, layer `L3Peripheral`).
//!
//! Orchestrates pure `ha_operators::subjects::s7_patrol_telemetry` chips (`S7_WATCHDOG_SWEEP`,
//! `S7_PATROL_INGEST`) and delegates all durable persistence solely to
//! `patrol_timer_runtime/watchdog/` and `patrol_pool.rs`.

use ha_operators::patrol_pool_op::{
    PatrolEventIngestPayload, PatrolPoolEvent, PatrolSourceConfig,
};
use ha_operators::subjects::s7_patrol_telemetry::{
    s7_patrol_ingest, s7_watchdog_sweep, PatrolEventIngestRequest, WatchdogSweepRequest,
    DEFAULT_S7_PATROL_INGEST_POLICY_TABLE, DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE,
};
use ha_types::{AdmittedPatrolEvent, AdmittedWatchdogSweep, KernelError};
use pipeline_runtime::ontology::CompositeChip;

/// Plans an ordered 5-phase watchdog anomaly sweep through `S7_WATCHDOG_SWEEP`.
pub fn admit_watchdog_sweep(
    project_id: Option<&str>,
    include_ticket_holders: bool,
) -> Result<AdmittedWatchdogSweep, KernelError> {
    let req = WatchdogSweepRequest {
        sweep_id: "watchdog-anomaly-sweep".to_string(),
        project_id: project_id.map(ToString::to_string),
        include_ticket_holders,
        persist_on_changes: true,
    };
    s7_watchdog_sweep()
        .run(&DEFAULT_S7_WATCHDOG_SWEEP_POLICY_TABLE, req)
        .map_err(KernelError::Invalid)
}

/// Adjudicates one external patrol event ingestion request through `S7_PATROL_INGEST`.
pub fn admit_patrol_event_ingest(
    source: Option<PatrolSourceConfig>,
    provided_token: Option<&str>,
    payload: PatrolEventIngestPayload,
    existing_event: Option<PatrolPoolEvent>,
    silenced_until_epoch: Option<i64>,
    now_epoch: i64,
) -> Result<AdmittedPatrolEvent, KernelError> {
    let req = PatrolEventIngestRequest {
        source,
        provided_token: provided_token.map(ToString::to_string),
        payload,
        existing_event,
        silenced_until_epoch,
        now_epoch,
    };
    s7_patrol_ingest()
        .run(&DEFAULT_S7_PATROL_INGEST_POLICY_TABLE, req)
        .map_err(KernelError::Invalid)
}
