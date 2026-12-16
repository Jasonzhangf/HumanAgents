//! Pure Table-Driven FSM Operators for Edge Subsystems:
//! 1. External Patrol Pool Event state (`PatrolEventState` / `PatrolEventOp`)
//! 2. Browser Session Arbitrator control state (`BrowserArbitratorState` / `BrowserArbitratorOp`)
//! 3. Native QQBot Gateway lifecycle state (`GatewayLifecycleState` / `GatewayLifecycleOp`)
//!
//! Every transition is strictly declared in static `TransitionRule` tables and evaluated via
//! `table_engine` (zero IO, fail-closed on `Unknown`).

use super::table_engine::{
    declare_ontology_transitions, ontology_enabled_operations, ontology_evaluate_transition,
    TransitionRule,
};
use super::EnabledOp;
use crate::browser_bridge_op::{BrowserControlMode, GateAction};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 1. Patrol Event Pool State FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatrolEventState {
    Ok,
    Alert,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatrolEventOp {
    ReportOk,
    ReportAlert,
}

const PATROL_EVENT_PARSE_TABLE: &[(&str, PatrolEventState)] = &[
    ("ok", PatrolEventState::Ok),
    ("resolved", PatrolEventState::Ok),
    ("normal", PatrolEventState::Ok),
    ("alert", PatrolEventState::Alert),
];

const ALL_PATROL_EVENT_OPS: &[PatrolEventOp] =
    &[PatrolEventOp::ReportOk, PatrolEventOp::ReportAlert];

const PATROL_EVENT_TRANSITIONS: &[TransitionRule<PatrolEventState, PatrolEventOp>] = &[
    TransitionRule::new(
        PatrolEventState::Ok,
        PatrolEventOp::ReportOk,
        PatrolEventState::Ok,
    ),
    TransitionRule::new(
        PatrolEventState::Ok,
        PatrolEventOp::ReportAlert,
        PatrolEventState::Alert,
    ),
    TransitionRule::new(
        PatrolEventState::Alert,
        PatrolEventOp::ReportOk,
        PatrolEventState::Ok,
    ),
    TransitionRule::new(
        PatrolEventState::Alert,
        PatrolEventOp::ReportAlert,
        PatrolEventState::Alert,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn patrol_event_transitions(
        "PatrolEvent",
        PATROL_EVENT_TRANSITIONS: TransitionRule<PatrolEventState, PatrolEventOp>
    )
);

impl PatrolEventState {
    pub fn from_incoming(raw: Option<&str>) -> Self {
        let Some(clean) = raw.map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            return Self::Alert;
        };
        appsdk_table_engine::find_rule(PATROL_EVENT_PARSE_TABLE, |(alias, _)| {
            alias.eq_ignore_ascii_case(clean)
        })
        .expect("PATROL_EVENT_PARSE_TABLE must have unique aliases")
        .map(|(_, st)| *st)
        .unwrap_or(Self::Alert)
    }

    pub fn parse_persisted(raw: &str) -> Self {
        let clean = raw.trim();
        appsdk_table_engine::find_rule(PATROL_EVENT_PARSE_TABLE, |(alias, _)| {
            alias.eq_ignore_ascii_case(clean)
        })
        .expect("PATROL_EVENT_PARSE_TABLE must have unique aliases")
        .map(|(_, st)| *st)
        .unwrap_or(Self::Unknown)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Alert => "alert",
            Self::Unknown => "unknown",
        }
    }

    pub fn to_op(self) -> PatrolEventOp {
        match self {
            Self::Ok => PatrolEventOp::ReportOk,
            Self::Alert | Self::Unknown => PatrolEventOp::ReportAlert,
        }
    }
}

fn patrol_event_deny_reason(_state: PatrolEventState, _op: PatrolEventOp) -> &'static str {
    "未知巡检事件状态（fail-closed 拒绝迁移）"
}

pub fn enabled_patrol_event_ops(state: PatrolEventState) -> Vec<EnabledOp<PatrolEventOp>> {
    ontology_enabled_operations(
        patrol_event_transitions(),
        state,
        ALL_PATROL_EVENT_OPS,
        &(),
        patrol_event_deny_reason,
    )
}

pub fn evaluate_patrol_event_transition(
    state: PatrolEventState,
    op: PatrolEventOp,
) -> Result<PatrolEventState, String> {
    ontology_evaluate_transition(patrol_event_transitions(), state, op, &(), patrol_event_deny_reason)
}

// ---------------------------------------------------------------------------
// 2. Browser Session Arbitrator Control FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserArbitratorState {
    AgentIdle,
    AgentInFlight,
    TakeoverPending,
    HumanControl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserArbitratorOp {
    BeginAgentOp,
    FinishAgentOp,
    RequestHumanTakeover,
    ReleaseToAgent,
    CancelTakeover,
}

const ALL_BROWSER_ARBITRATOR_OPS: &[BrowserArbitratorOp] = &[
    BrowserArbitratorOp::BeginAgentOp,
    BrowserArbitratorOp::FinishAgentOp,
    BrowserArbitratorOp::RequestHumanTakeover,
    BrowserArbitratorOp::ReleaseToAgent,
    BrowserArbitratorOp::CancelTakeover,
];

const BROWSER_ARBITRATOR_TRANSITIONS: &[TransitionRule<
    BrowserArbitratorState,
    BrowserArbitratorOp,
>] = &[
    // AgentIdle
    TransitionRule::new(
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::BeginAgentOp,
        BrowserArbitratorState::AgentInFlight,
    ),
    TransitionRule::new(
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::FinishAgentOp,
        BrowserArbitratorState::AgentIdle,
    ),
    TransitionRule::new(
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::RequestHumanTakeover,
        BrowserArbitratorState::HumanControl,
    ),
    TransitionRule::new(
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::ReleaseToAgent,
        BrowserArbitratorState::AgentIdle,
    ),
    TransitionRule::new(
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::CancelTakeover,
        BrowserArbitratorState::AgentIdle,
    ),
    // AgentInFlight
    TransitionRule::new(
        BrowserArbitratorState::AgentInFlight,
        BrowserArbitratorOp::FinishAgentOp,
        BrowserArbitratorState::AgentIdle,
    ),
    TransitionRule::new(
        BrowserArbitratorState::AgentInFlight,
        BrowserArbitratorOp::RequestHumanTakeover,
        BrowserArbitratorState::TakeoverPending,
    ),
    TransitionRule::new(
        BrowserArbitratorState::AgentInFlight,
        BrowserArbitratorOp::ReleaseToAgent,
        BrowserArbitratorState::AgentInFlight,
    ),
    TransitionRule::new(
        BrowserArbitratorState::AgentInFlight,
        BrowserArbitratorOp::CancelTakeover,
        BrowserArbitratorState::AgentInFlight,
    ),
    // TakeoverPending (in-flight op still running; finishing unlocks human control)
    TransitionRule::new(
        BrowserArbitratorState::TakeoverPending,
        BrowserArbitratorOp::FinishAgentOp,
        BrowserArbitratorState::HumanControl,
    ),
    TransitionRule::new(
        BrowserArbitratorState::TakeoverPending,
        BrowserArbitratorOp::RequestHumanTakeover,
        BrowserArbitratorState::TakeoverPending,
    ),
    TransitionRule::new(
        BrowserArbitratorState::TakeoverPending,
        BrowserArbitratorOp::ReleaseToAgent,
        BrowserArbitratorState::AgentInFlight,
    ),
    TransitionRule::new(
        BrowserArbitratorState::TakeoverPending,
        BrowserArbitratorOp::CancelTakeover,
        BrowserArbitratorState::AgentInFlight,
    ),
    // HumanControl
    TransitionRule::new(
        BrowserArbitratorState::HumanControl,
        BrowserArbitratorOp::FinishAgentOp,
        BrowserArbitratorState::HumanControl,
    ),
    TransitionRule::new(
        BrowserArbitratorState::HumanControl,
        BrowserArbitratorOp::RequestHumanTakeover,
        BrowserArbitratorState::HumanControl,
    ),
    TransitionRule::new(
        BrowserArbitratorState::HumanControl,
        BrowserArbitratorOp::ReleaseToAgent,
        BrowserArbitratorState::AgentIdle,
    ),
    TransitionRule::new(
        BrowserArbitratorState::HumanControl,
        BrowserArbitratorOp::CancelTakeover,
        BrowserArbitratorState::AgentIdle,
    ),
];

const BROWSER_STATE_MODE_TABLE: &[(BrowserArbitratorState, BrowserControlMode)] = &[
    (BrowserArbitratorState::AgentIdle, BrowserControlMode::AgentActive),
    (BrowserArbitratorState::AgentInFlight, BrowserControlMode::AgentActive),
    (BrowserArbitratorState::TakeoverPending, BrowserControlMode::TakeoverPending),
    (BrowserArbitratorState::HumanControl, BrowserControlMode::HumanControl),
];

const BROWSER_GATE_ACTION_TABLE: &[(BrowserArbitratorState, BrowserArbitratorOp, GateAction)] = &[
    (
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::BeginAgentOp,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::RequestHumanTakeover,
        GateAction::UnlockOpen,
    ),
    (
        BrowserArbitratorState::TakeoverPending,
        BrowserArbitratorOp::FinishAgentOp,
        GateAction::UnlockOpen,
    ),
    (
        BrowserArbitratorState::HumanControl,
        BrowserArbitratorOp::RequestHumanTakeover,
        GateAction::UnlockOpen,
    ),
    (
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::ReleaseToAgent,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::AgentInFlight,
        BrowserArbitratorOp::ReleaseToAgent,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::TakeoverPending,
        BrowserArbitratorOp::ReleaseToAgent,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::HumanControl,
        BrowserArbitratorOp::ReleaseToAgent,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::AgentIdle,
        BrowserArbitratorOp::CancelTakeover,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::AgentInFlight,
        BrowserArbitratorOp::CancelTakeover,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::TakeoverPending,
        BrowserArbitratorOp::CancelTakeover,
        GateAction::LockObserveOnly,
    ),
    (
        BrowserArbitratorState::HumanControl,
        BrowserArbitratorOp::CancelTakeover,
        GateAction::LockObserveOnly,
    ),
];

declare_ontology_transitions!(
    pub(crate) fn browser_arbitrator_transitions(
        "BrowserArbitrator",
        BROWSER_ARBITRATOR_TRANSITIONS: TransitionRule<BrowserArbitratorState, BrowserArbitratorOp>
    )
);

impl BrowserArbitratorState {
    pub fn from_parts(mode: BrowserControlMode, has_in_flight_op: bool) -> Self {
        match (mode, has_in_flight_op) {
            (BrowserControlMode::HumanControl, _) => Self::HumanControl,
            (BrowserControlMode::TakeoverPending, true) => Self::TakeoverPending,
            (BrowserControlMode::TakeoverPending, false) => Self::HumanControl,
            (BrowserControlMode::AgentActive, true) => Self::AgentInFlight,
            (BrowserControlMode::AgentActive, false) => Self::AgentIdle,
        }
    }

    pub fn control_mode(self) -> BrowserControlMode {
        appsdk_table_engine::find_rule(BROWSER_STATE_MODE_TABLE, |(st, _)| *st == self)
            .expect("BROWSER_STATE_MODE_TABLE must have unique states")
            .map(|(_, mode)| *mode)
            .unwrap_or(BrowserControlMode::AgentActive)
    }
}

fn browser_arbitrator_deny_reason(
    state: BrowserArbitratorState,
    _op: BrowserArbitratorOp,
) -> &'static str {
    match state {
        BrowserArbitratorState::HumanControl => {
            "session is currently in human_control; wait for human to release back to agent"
        }
        BrowserArbitratorState::TakeoverPending => {
            "human takeover is pending; new agent operations are paused"
        }
        BrowserArbitratorState::AgentInFlight => "another browser operation is already in flight",
        BrowserArbitratorState::AgentIdle => "operation not permitted in agent_idle",
    }
}

pub fn enabled_browser_arbitrator_ops(
    state: BrowserArbitratorState,
) -> Vec<EnabledOp<BrowserArbitratorOp>> {
    ontology_enabled_operations(
        browser_arbitrator_transitions(),
        state,
        ALL_BROWSER_ARBITRATOR_OPS,
        &(),
        browser_arbitrator_deny_reason,
    )
}

pub fn evaluate_browser_arbitrator_transition(
    state: BrowserArbitratorState,
    op: BrowserArbitratorOp,
) -> Result<(BrowserArbitratorState, GateAction), String> {
    let next = ontology_evaluate_transition(
        browser_arbitrator_transitions(),
        state,
        op,
        &(),
        browser_arbitrator_deny_reason,
    )?;
    let gate = appsdk_table_engine::find_rule(BROWSER_GATE_ACTION_TABLE, |(s, o, _)| {
        *s == state && *o == op
    })
    .expect("BROWSER_GATE_ACTION_TABLE must have unique (state, op) keys")
    .map(|(_, _, g)| *g)
    .unwrap_or(GateAction::None);
    Ok((next, gate))
}

// ---------------------------------------------------------------------------
// 3. Native QQBot Gateway Lifecycle FSM
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayLifecycleState {
    Stopped,
    Starting,
    Ready,
    Reconnecting,
    Error,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayLifecycleOp {
    Start,
    MarkReady,
    MarkReconnecting,
    MarkError,
    Stop,
}

const GATEWAY_STATE_STR_TABLE: &[(GatewayLifecycleState, &str, bool)] = &[
    (GatewayLifecycleState::Stopped, "stopped", false),
    (GatewayLifecycleState::Starting, "starting", false),
    (GatewayLifecycleState::Ready, "ready", true),
    (GatewayLifecycleState::Reconnecting, "reconnecting", false),
    (GatewayLifecycleState::Error, "error", false),
];

const ALL_GATEWAY_OPS: &[GatewayLifecycleOp] = &[
    GatewayLifecycleOp::Start,
    GatewayLifecycleOp::MarkReady,
    GatewayLifecycleOp::MarkReconnecting,
    GatewayLifecycleOp::MarkError,
    GatewayLifecycleOp::Stop,
];

const GATEWAY_LIFECYCLE_TRANSITIONS: &[TransitionRule<GatewayLifecycleState, GatewayLifecycleOp>] =
    &[
        // Stopped -> Start
        TransitionRule::new(
            GatewayLifecycleState::Stopped,
            GatewayLifecycleOp::Start,
            GatewayLifecycleState::Starting,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Stopped,
            GatewayLifecycleOp::Stop,
            GatewayLifecycleState::Stopped,
        ),
        // Starting -> Ready / Reconnecting / Error / Stop
        TransitionRule::new(
            GatewayLifecycleState::Starting,
            GatewayLifecycleOp::MarkReady,
            GatewayLifecycleState::Ready,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Starting,
            GatewayLifecycleOp::MarkReconnecting,
            GatewayLifecycleState::Reconnecting,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Starting,
            GatewayLifecycleOp::MarkError,
            GatewayLifecycleState::Error,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Starting,
            GatewayLifecycleOp::Stop,
            GatewayLifecycleState::Stopped,
        ),
        // Ready -> Ready (resumed) / Reconnecting / Error / Stop
        TransitionRule::new(
            GatewayLifecycleState::Ready,
            GatewayLifecycleOp::MarkReady,
            GatewayLifecycleState::Ready,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Ready,
            GatewayLifecycleOp::MarkReconnecting,
            GatewayLifecycleState::Reconnecting,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Ready,
            GatewayLifecycleOp::MarkError,
            GatewayLifecycleState::Error,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Ready,
            GatewayLifecycleOp::Stop,
            GatewayLifecycleState::Stopped,
        ),
        // Reconnecting -> Ready / Reconnecting / Error / Stop
        TransitionRule::new(
            GatewayLifecycleState::Reconnecting,
            GatewayLifecycleOp::MarkReady,
            GatewayLifecycleState::Ready,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Reconnecting,
            GatewayLifecycleOp::MarkReconnecting,
            GatewayLifecycleState::Reconnecting,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Reconnecting,
            GatewayLifecycleOp::MarkError,
            GatewayLifecycleState::Error,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Reconnecting,
            GatewayLifecycleOp::Stop,
            GatewayLifecycleState::Stopped,
        ),
        // Error -> Ready / Reconnecting / Error / Stop
        TransitionRule::new(
            GatewayLifecycleState::Error,
            GatewayLifecycleOp::MarkReady,
            GatewayLifecycleState::Ready,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Error,
            GatewayLifecycleOp::MarkReconnecting,
            GatewayLifecycleState::Reconnecting,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Error,
            GatewayLifecycleOp::MarkError,
            GatewayLifecycleState::Error,
        ),
        TransitionRule::new(
            GatewayLifecycleState::Error,
            GatewayLifecycleOp::Stop,
            GatewayLifecycleState::Stopped,
        ),
    ];

declare_ontology_transitions!(
    pub(crate) fn gateway_lifecycle_transitions(
        "Gateway",
        GATEWAY_LIFECYCLE_TRANSITIONS: TransitionRule<GatewayLifecycleState, GatewayLifecycleOp>
    )
);

impl GatewayLifecycleState {
    pub fn as_str(self) -> &'static str {
        appsdk_table_engine::find_rule(GATEWAY_STATE_STR_TABLE, |(st, _, _)| *st == self)
            .expect("GATEWAY_STATE_STR_TABLE must have unique states")
            .map(|(_, label, _)| *label)
            .unwrap_or("unknown")
    }

    pub fn is_connected(self) -> bool {
        appsdk_table_engine::find_rule(GATEWAY_STATE_STR_TABLE, |(st, _, _)| *st == self)
            .expect("GATEWAY_STATE_STR_TABLE must have unique states")
            .map(|(_, _, conn)| *conn)
            .unwrap_or(false)
    }
}

fn gateway_deny_reason(state: GatewayLifecycleState, _op: GatewayLifecycleOp) -> &'static str {
    match state {
        GatewayLifecycleState::Stopped => "网关已停止，必须先 Start",
        GatewayLifecycleState::Unknown => "未知网关状态（fail-closed 拒绝迁移）",
        _ => "当前网关生命周期状态不允许该迁移",
    }
}

pub fn enabled_gateway_lifecycle_ops(
    state: GatewayLifecycleState,
) -> Vec<EnabledOp<GatewayLifecycleOp>> {
    ontology_enabled_operations(
        gateway_lifecycle_transitions(),
        state,
        ALL_GATEWAY_OPS,
        &(),
        gateway_deny_reason,
    )
}

pub fn evaluate_gateway_lifecycle_transition(
    state: GatewayLifecycleState,
    op: GatewayLifecycleOp,
) -> Result<GatewayLifecycleState, String> {
    ontology_evaluate_transition(gateway_lifecycle_transitions(), state, op, &(), gateway_deny_reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_fsms_enforce_patrol_browser_and_gateway_tables() {
        // Patrol
        assert_eq!(
            PatrolEventState::from_incoming(Some("resolved")),
            PatrolEventState::Ok
        );
        assert_eq!(
            evaluate_patrol_event_transition(PatrolEventState::Ok, PatrolEventOp::ReportAlert)
                .unwrap(),
            PatrolEventState::Alert
        );
        assert!(evaluate_patrol_event_transition(
            PatrolEventState::Unknown,
            PatrolEventOp::ReportOk
        )
        .is_err());

        // Browser Arbitrator
        let (st1, gate1) = evaluate_browser_arbitrator_transition(
            BrowserArbitratorState::AgentIdle,
            BrowserArbitratorOp::BeginAgentOp,
        )
        .unwrap();
        assert_eq!(st1, BrowserArbitratorState::AgentInFlight);
        assert_eq!(gate1, GateAction::LockObserveOnly);

        let (st2, gate2) = evaluate_browser_arbitrator_transition(
            st1,
            BrowserArbitratorOp::RequestHumanTakeover,
        )
        .unwrap();
        assert_eq!(st2, BrowserArbitratorState::TakeoverPending);
        assert_eq!(gate2, GateAction::None);

        let (st3, gate3) =
            evaluate_browser_arbitrator_transition(st2, BrowserArbitratorOp::FinishAgentOp)
                .unwrap();
        assert_eq!(st3, BrowserArbitratorState::HumanControl);
        assert_eq!(gate3, GateAction::UnlockOpen);
        assert!(evaluate_browser_arbitrator_transition(st3, BrowserArbitratorOp::BeginAgentOp)
            .is_err());

        // Gateway
        let g1 = evaluate_gateway_lifecycle_transition(
            GatewayLifecycleState::Stopped,
            GatewayLifecycleOp::Start,
        )
        .unwrap();
        let g2 = evaluate_gateway_lifecycle_transition(g1, GatewayLifecycleOp::MarkReady).unwrap();
        assert!(g2.is_connected());
        assert_eq!(g2.as_str(), "ready");
        assert!(evaluate_gateway_lifecycle_transition(
            GatewayLifecycleState::Stopped,
            GatewayLifecycleOp::MarkReady
        )
        .is_err());
    }
}
