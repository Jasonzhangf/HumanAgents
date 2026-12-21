use ha_operators::subjects::s3_in_flight_ticket_ids::{
    evaluate_in_flight_ticket_ids, InFlightTicketPolicyTable, InFlightTaskFact,
    InFlightTicketFact, InFlightTicketsRequest, s3_in_flight_ticket_ids_plan_with_policy,
};
use ha_types::TaskStatus;

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

fn task(
    id: &str,
    project_id: Option<&str>,
    status: TaskStatus,
    archived: bool,
    closed: bool,
    shared_main: bool,
) -> InFlightTaskFact {
    InFlightTaskFact {
        task_id: id.to_string(),
        project_id: project_id.map(str::to_string),
        effective_status: status,
        archived,
        closed,
        is_shared_main: shared_main,
    }
}

fn ticket(
    id: &str,
    project_id: &str,
    linked_task_id: Option<&str>,
    parent_ticket_id: Option<&str>,
    terminal: bool,
) -> InFlightTicketFact {
    InFlightTicketFact {
        ticket_id: id.to_string(),
        project_id: project_id.to_string(),
        linked_task_id: linked_task_id.map(str::to_string),
        parent_ticket_id: parent_ticket_id.map(str::to_string),
        is_terminal: terminal,
    }
}

#[test]
fn z2c_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s3_in_flight_ticket_ids.rs",
        "src/subjects/s5_turn_verification/task_review_tier.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2c_inflight_ticket_selection_preserves_policy_and_ordering() {
    let req = InFlightTicketsRequest {
        tasks: vec![
            task("frozen", Some("p1"), TaskStatus::Running, false, false, false),
            task("shared", Some("p1"), TaskStatus::Queued, false, false, true),
            task("closed", Some("p1"), TaskStatus::Running, false, true, false),
            task("archived", Some("p1"), TaskStatus::Running, true, false, false),
        ],
        frozen_task_ids: vec![" frozen ".into(), "  ".into()],
        tickets: vec![
            ticket("T-frozen", "p1", Some("frozen"), Some("T-parent"), false),
            ticket("T-shared", "p1", Some("shared"), None, false),
            ticket("T-closed", "p1", Some("closed"), None, false),
            ticket("T-archived", "p1", Some("archived"), None, false),
            ticket("T-terminal", "p1", Some("frozen"), None, true),
            ticket("T-no-link", "p1", None, None, false),
            ticket("T-other-project", "p2", None, None, false),
        ],
    };
    let selected = evaluate_in_flight_ticket_ids(req).expect("in-flight ticket circuit");
    assert_eq!(
        selected.ticket_ids,
        vec![
            "T-frozen".to_string(),
            "T-no-link".to_string(),
            "T-parent".to_string(),
            "T-shared".to_string(),
        ]
    );

    let policy = InFlightTicketPolicyTable {
        include_parent_closure: false,
        include_frozen_tasks: false,
    };
    let req = InFlightTicketsRequest {
        tasks: vec![task("frozen", Some("p1"), TaskStatus::Running, false, true, false)],
        frozen_task_ids: vec!["frozen".into()],
        tickets: vec![ticket("T-frozen", "p1", Some("frozen"), Some("T-parent"), false)],
    };
    let selected = s3_in_flight_ticket_ids_plan_with_policy(&policy, req).expect("policy run");
    assert!(selected.ticket_ids.is_empty());
}
