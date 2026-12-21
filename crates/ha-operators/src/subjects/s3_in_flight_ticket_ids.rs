// @chip:circuit-pure
//! S3 In-Flight Ticket Selection circuit (`S3InFlightTicketIdsPlan`).
//!
//! Extracted from `crates/ha-runtime/src/tickets.rs::compute_in_flight_ticket_ids`:
//! pure zero-IO classification of live task scopes and in-flight Ticket selection.

use appsdk_chip_compiler::compile_chips;
use ha_types::TaskStatus;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux};
use std::collections::BTreeSet;

/// Cold policy knobs for Ticket in-flight selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InFlightTicketPolicyTable {
    pub include_parent_closure: bool,
    pub include_frozen_tasks: bool,
}

impl Default for InFlightTicketPolicyTable {
    fn default() -> Self {
        Self {
            include_parent_closure: true,
            include_frozen_tasks: true,
        }
    }
}

pub const DEFAULT_S3_IN_FLIGHT_TICKET_POLICY_TABLE: InFlightTicketPolicyTable =
    InFlightTicketPolicyTable {
        include_parent_closure: true,
        include_frozen_tasks: true,
    };

/// One task fact projected from runtime state (no locks, no timestamps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlightTaskFact {
    pub task_id: String,
    pub project_id: Option<String>,
    pub effective_status: TaskStatus,
    pub archived: bool,
    pub closed: bool,
    pub is_shared_main: bool,
}

/// One Ticket fact projected from the ticket ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlightTicketFact {
    pub ticket_id: String,
    pub project_id: String,
    pub linked_task_id: Option<String>,
    pub parent_ticket_id: Option<String>,
    pub is_terminal: bool,
}

/// Pure request for the two-step in-flight Ticket circuit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InFlightTicketsRequest {
    pub tasks: Vec<InFlightTaskFact>,
    pub frozen_task_ids: Vec<String>,
    pub tickets: Vec<InFlightTicketFact>,
}

/// Intermediate classification output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InFlightTaskScopes {
    pub live_dedicated_task_ids: Vec<String>,
    pub shared_main_task_ids: Vec<String>,
    pub live_explicit_project_ids: Vec<String>,
    pub tickets: Vec<InFlightTicketFact>,
    pub include_parent_closure: bool,
}

/// Final selected in-flight Ticket ids (sorted, deterministic).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InFlightTicketsSelection {
    pub ticket_ids: Vec<String>,
}

fn classify_in_flight_task_scopes(
    policy: &InFlightTicketPolicyTable,
    req: InFlightTicketsRequest,
) -> Result<InFlightTaskScopes, String> {
    let mut live_dedicated = BTreeSet::<String>::new();
    let mut shared_main = BTreeSet::<String>::new();
    let mut live_explicit_projects = BTreeSet::<String>::new();

    req.frozen_task_ids
        .into_iter()
        .filter(|_| policy.include_frozen_tasks)
        .for_each(|id| {
            let trimmed = id.trim();
            mux::mux2_lazy(
                logic::not(trimmed.is_empty()),
                trimmed,
                |s| {
                    live_dedicated.insert(s.to_string());
                },
                |_| {},
            );
        });

    let (shared_tasks, dedicated_tasks): (Vec<InFlightTaskFact>, Vec<InFlightTaskFact>) = req
        .tasks
        .into_iter()
        .filter(|task| logic::not(logic::or(task.archived, task.closed)))
        .partition(|task| task.is_shared_main);

    for task in shared_tasks {
        shared_main.insert(task.task_id.clone());
        let active = logic::any(&[
            cmp::eq(task.effective_status, TaskStatus::Running),
            cmp::eq(task.effective_status, TaskStatus::Queued),
        ]);
        task.project_id
            .filter(|project_id| logic::and(active, logic::not(project_id.trim().is_empty())))
            .into_iter()
            .for_each(|project_id| {
                live_explicit_projects.insert(project_id);
            });
    }

    for task in dedicated_tasks
        .into_iter()
        .filter(|task| task.effective_status.is_in_flight())
    {
        live_dedicated.insert(task.task_id);
    }

    Ok(InFlightTaskScopes {
        live_dedicated_task_ids: live_dedicated.into_iter().collect(),
        shared_main_task_ids: shared_main.into_iter().collect(),
        live_explicit_project_ids: live_explicit_projects.into_iter().collect(),
        tickets: req.tickets,
        include_parent_closure: policy.include_parent_closure,
    })
}

fn select_in_flight_ticket_ids(
    _policy: &InFlightTicketPolicyTable,
    scopes: InFlightTaskScopes,
) -> Result<InFlightTicketsSelection, String> {
    let InFlightTaskScopes {
        live_dedicated_task_ids,
        shared_main_task_ids,
        live_explicit_project_ids,
        tickets,
        include_parent_closure,
    } = scopes;
    let live_dedicated: BTreeSet<&str> = live_dedicated_task_ids
        .iter()
        .map(String::as_str)
        .collect();
    let shared_main: BTreeSet<&str> = shared_main_task_ids
        .iter()
        .map(String::as_str)
        .collect();
    let live_explicit_projects: BTreeSet<&str> = live_explicit_project_ids
        .iter()
        .map(String::as_str)
        .collect();

    let mut in_flight = BTreeSet::<String>::new();
    for ticket in tickets.iter().filter(|ticket| logic::not(ticket.is_terminal)) {
        let linked = ticket
            .linked_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| logic::not(s.is_empty()));
        let dedicated_linked = linked.filter(|id| logic::not(shared_main.contains(*id)));
        let selected = mux::mux2_lazy(
            cmp::is_some(&dedicated_linked),
            dedicated_linked,
            |id| id.is_some_and(|id| live_dedicated.contains(id)),
            |_| live_explicit_projects.contains(ticket.project_id.as_str()),
        );
        selected
            .then(|| ticket.ticket_id.clone())
            .into_iter()
            .for_each(|ticket_id| {
                in_flight.insert(ticket_id);
            });
    }

    let parent_ids: Vec<String> = tickets
        .iter()
        .filter(|_| include_parent_closure)
        .filter(|ticket| in_flight.contains(&ticket.ticket_id))
        .filter_map(|ticket| ticket.parent_ticket_id.clone())
        .filter(|parent_id| logic::not(parent_id.trim().is_empty()))
        .collect();
    parent_ids.into_iter().for_each(|parent_id| {
        in_flight.insert(parent_id);
    });

    Ok(InFlightTicketsSelection {
        ticket_ids: in_flight.into_iter().collect(),
    })
}

#[compile_chips(typed)]
pub fn s3_in_flight_ticket_ids_plan(
) -> impl CompositeChip<InFlightTicketPolicyTable, InFlightTicketsRequest, InFlightTicketsSelection> {
    StaticChain::bind_chips(
        "S3InFlightTicketIdsPlan",
        "in_flight_tickets_request",
        "in_flight_tickets_selection",
        [
            Chip::new(
                "ClassifyInFlightTaskScopes",
                "in_flight_tickets_request",
                "in_flight_task_scopes",
                Effect::Pure,
                classify_in_flight_task_scopes,
            ),
            Chip::new(
                "SelectInFlightTicketIds",
                "in_flight_task_scopes",
                "in_flight_tickets_selection",
                Effect::Pure,
                select_in_flight_ticket_ids,
            ),
        ],
    )
}

pub fn s3_in_flight_ticket_ids_plan_with_policy(
    policy: &InFlightTicketPolicyTable,
    req: InFlightTicketsRequest,
) -> Result<InFlightTicketsSelection, String> {
    s3_in_flight_ticket_ids_plan().run(policy, req)
}

pub fn evaluate_in_flight_ticket_ids(
    req: InFlightTicketsRequest,
) -> Result<InFlightTicketsSelection, String> {
    s3_in_flight_ticket_ids_plan_with_policy(&DEFAULT_S3_IN_FLIGHT_TICKET_POLICY_TABLE, req)
}
