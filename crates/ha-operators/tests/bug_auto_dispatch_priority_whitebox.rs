use ha_operators::provider_health_op::ProviderPoolHealthTier;
use ha_operators::subjects::s2_bug_automation::{
    s2_bug_auto_dispatch_plan, AutoDispatchProjectSpec, BugAutoDispatchContext,
    BugAutoDispatchPlanRequest,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

fn bug_record(id: &str, project_id: &str, severity: &str) -> ha_types::BugRecord {
    serde_json::from_value(json!({
        "bugId": id,
        "projectId": project_id,
        "kind": "bug",
        "title": format!("{severity} {id}"),
        "description": "priority order probe",
        "status": "open",
        "severity": severity,
        "createdBy": "test",
        "createdAt": "2026-12-24T00:00:00Z",
        "updatedAt": "2026-12-24T00:00:00Z"
    }))
    .expect("BugRecord")
}

#[test]
fn auto_dispatch_candidate_selection_starts_from_p0_even_if_input_is_unsorted() {
    let projects = vec![AutoDispatchProjectSpec {
        id: "proj-priority".into(),
        name: "Priority".into(),
        cwd: "/repo/priority".into(),
        resolved_cwd: None,
        is_paused: false,
        auto_audit_enabled: false,
        auto_audit_bug_threshold: 0,
        has_live_audit: false,
        audit_within_cooldown: false,
        auto_dispatch_bugs_enabled: true,
        auto_dispatch_idle_threshold: 1,
        auto_dispatch_cooldown_secs: 0,
    }];
    let bugs = vec![
        bug_record("BUG-P2", "proj-priority", "P2"),
        bug_record("BUG-P0", "proj-priority", "P0"),
    ];
    let tickets: Vec<ha_types::TicketRecord> = Vec::new();
    let in_flight_ticket_ids = HashSet::new();
    let persisted_states = BTreeMap::new();
    let ctx = BugAutoDispatchContext {
        projects: &projects,
        active_bugs: &bugs,
        tickets: &tickets,
        in_flight_ticket_ids: &in_flight_ticket_ids,
        persisted_states: &persisted_states,
    };
    let plan = s2_bug_auto_dispatch_plan()
        .run(
            &ctx,
            BugAutoDispatchPlanRequest {
                now_ms: 1_700_000_000_000,
                pool_tier: ProviderPoolHealthTier::Healthy,
                dispatch_cooldown_env: None,
                evaluate_automations: true,
            },
        )
        .expect("plan");
    assert_eq!(plan.0.auto_dispatch_plans.len(), 1);
    assert_eq!(
        plan.0.auto_dispatch_plans[0].candidate_bug_ids,
        vec!["BUG-P0".to_string()],
        "auto dispatch must start from P0 instead of preserving arrival order"
    );
}
