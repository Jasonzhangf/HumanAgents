use ha_operators::browser_bridge_op::{
    BrowserControlMode, BrowserTakeoverIntentAction, GateAction, RemoteWindowInputGateMode,
};
use ha_operators::runtime_policy_tables::{
    browser_control_plan_mode_for_mode, browser_takeover_plan_action_for_intent,
    remote_window_input_gate_mode_for_action,
};
use ha_operators::subjects::s9_edge_channels::{
    BrowserControlPlanMode, BrowserTakeoverPlanAction,
};

#[test]
fn batch23_remote_window_input_gate_mode_is_table_driven() {
    assert_eq!(remote_window_input_gate_mode_for_action(GateAction::None), None);
    assert_eq!(
        remote_window_input_gate_mode_for_action(GateAction::LockObserveOnly),
        Some(RemoteWindowInputGateMode::ObserveOnly)
    );
    assert_eq!(
        remote_window_input_gate_mode_for_action(GateAction::UnlockOpen),
        Some(RemoteWindowInputGateMode::Open)
    );
}

#[test]
fn batch23_browser_takeover_action_and_control_mode_are_table_driven() {
    assert_eq!(
        browser_takeover_plan_action_for_intent(BrowserTakeoverIntentAction::RequestTakeover),
        BrowserTakeoverPlanAction::RequestTakeover
    );
    assert_eq!(
        browser_takeover_plan_action_for_intent(BrowserTakeoverIntentAction::ReleaseToAgent),
        BrowserTakeoverPlanAction::ReleaseToAgent
    );
    assert_eq!(
        browser_takeover_plan_action_for_intent(BrowserTakeoverIntentAction::Cancel),
        BrowserTakeoverPlanAction::Cancel
    );

    assert_eq!(
        browser_control_plan_mode_for_mode(BrowserControlMode::AgentActive),
        BrowserControlPlanMode::AgentActive
    );
    assert_eq!(
        browser_control_plan_mode_for_mode(BrowserControlMode::HumanControl),
        BrowserControlPlanMode::HumanControl
    );
    assert_eq!(
        browser_control_plan_mode_for_mode(BrowserControlMode::TakeoverPending),
        BrowserControlPlanMode::TakeoverPending
    );
}