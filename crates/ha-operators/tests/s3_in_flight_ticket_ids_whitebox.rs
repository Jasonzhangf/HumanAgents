use ha_operators::subjects::s3_in_flight_ticket_ids::{
    evaluate_in_flight_ticket_ids, InFlightTaskFact, InFlightTicketFact, InFlightTicketsRequest,
};
use ha_types::TaskStatus;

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
fn whitebox_selects_dedicated_frozen_shared_and_parent_closure_tickets() {
    let req = InFlightTicketsRequest {
        tasks: vec![
            task("frozen", Some("p1"), TaskStatus::Running, false, false, false),
            task("shared", Some("p1"), TaskStatus::Queued, false, false, true),
            task("closed", Some("p1"), TaskStatus::Running, false, true, false),
            task("archived", Some("p1"), TaskStatus::Running, true, false, false),
        ],
        frozen_task_ids: vec!["frozen".into()],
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
}

#[test]
fn whitebox_ignores_level_and_frozen_when_policy_disables_them() {
    use ha_operators::subjects::s3_in_flight_ticket_ids::{
        InFlightTicketPolicyTable, s3_in_flight_ticket_ids_plan_with_policy,
    };
    let policy = InFlightTicketPolicyTable {
        include_parent_closure: false,
        include_frozen_tasks: false,
    };
    let req = InFlightTicketsRequest {
        tasks: vec![task(
            "frozen",
            Some("p1"),
            TaskStatus::Running,
            false,
            true,
            false,
        )],
        frozen_task_ids: vec!["frozen".into()],
        tickets: vec![ticket("T-frozen", "p1", Some("frozen"), Some("T-parent"), false)],
    };
    let selected = s3_in_flight_ticket_ids_plan_with_policy(&policy, req).expect("policy run");
    assert!(selected.ticket_ids.is_empty());
}
