// @chip:circuit-pure
//! S4 Swarm Task Spawn Planning (`S4_SWARM_TASK_SPAWN`):
//! pure, zero-IO 4-stage `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuit.
//!
//! Pipeline stages:
//!   `ResolveSwarmRouteAndReplay`
//!     -> `AdjudicateSwarmClassificationAndArchive`
//!     -> `EnforceBreakerLineageAndDirective`
//!     -> `BuildAdmittedSwarmSpawnPlan`
//!
//! Extracts ~430 lines of role/target routing, idempotent replay detection, ticket/archive
//! conservation, single-implicit-leader guard, review circuit-breaker gate, reviewer evidence
//! formatting, wait-graph dead-edge validation, and `TaskCreateInput` construction out of
//! `ha-runtime/src/dispatch/task/create.rs`.

use ha_types::chip_chain::{Chain4, ChipChainSpec, ChipStepSpec};
use crate::dag_sched_op::{validate_dependency_edges_for_dispatch, validate_task_wait_graph_admission};
use crate::fsm::dispatch_policy_op::{
    dispatch_next_action_hint, evaluate_dispatch_kind_admission_with_source,
    evaluate_swarm_role_and_target_admission, evaluate_swarm_send_task_admission,
    evaluate_task_create_dispatch_plan, lookup_subagent_role_dispatch,
    parse_dispatch_delivery_mode, parse_swarm_spawn_role_strict, validate_dispatch_archive_facts,
    ArchiveSource, DependencyPolicy, DispatchBugFact, DispatchDeliveryMode, DispatchScopeKind,
    DispatchTicketBindingPolicy, ParentBindingPolicy, ProviderSource, RequestedSwarmRole,
    StartConditionPolicy, SwarmDispatchAdmissionRow, SwarmTopologyRoute, TaskCreateDispatchFacts,
    TaskCreateDispatchPlan, WorkspaceSource, WriteScopePolicy,
};
use crate::fsm::ProjectSwarmConcurrencyPolicy;
use crate::fsm::{
    format_agent_error, validate_task_ticket_kind_coupling, AgentErrorCode,
};
use crate::review_op::{
    evaluate_review_circuit_breaker, format_review_circuit_breaker_error,
    has_valid_review_escalation_recipient, summarize_valid_review_round,
    ReviewCircuitBreakerAction, ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface,
};
use crate::task_ops::TaskCreateInput;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    canonical_project_id, is_global_project, BugRecord, ConsoleAgentRole, DependencyRequirement,
    JsonOpArgs, SubagentRole, TaskCategory, TaskSnapshot, TaskStage, TaskStatus, TicketRecord,
    TicketStatus, ToolCall, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{CompositeChip, Effect};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub mod admitted_plan;
pub mod breaker_lineage;
pub mod classification_archive;
pub mod policy;
pub mod route_replay;
pub mod types;

pub use admitted_plan::*;
pub use breaker_lineage::*;
pub use classification_archive::*;
pub use policy::*;
pub use route_replay::*;

pub const CHIP_CHAIN_S4_SWARM_TASK_SPAWN: ChipChainSpec<4> = ChipChainSpec::new(
    "S4SwarmTaskSpawn",
    "swarm_task_spawn_request",
    "admitted_swarm_spawn_plan",
    [
        ChipStepSpec::new("ResolveSwarmRouteAndReplay", "swarm_task_spawn_request", "resolved_swarm_route", Effect::Pure),
        ChipStepSpec::new("AdjudicateSwarmClassificationAndArchive", "resolved_swarm_route", "adjudicated_swarm_archive", Effect::Pure),
        ChipStepSpec::new("EnforceBreakerLineageAndDirective", "adjudicated_swarm_archive", "enriched_swarm_directive", Effect::Pure),
        ChipStepSpec::new("BuildAdmittedSwarmSpawnPlan", "enriched_swarm_directive", "admitted_swarm_spawn_plan", Effect::Pure),
    ],
);

/// Compile-time wired 4-stage S4 Swarm Task Spawn planner (`S4SwarmTaskSpawn`).

pub fn s4_swarm_task_spawn<'a>(
) -> impl CompositeChip<SwarmSpawnContext<'a>, SwarmTaskSpawnRequest, AdmittedSwarmSpawnPlan> + 'a {
    Chain4::new(
        &CHIP_CHAIN_S4_SWARM_TASK_SPAWN,
        resolve_swarm_route_and_replay,
        adjudicate_swarm_classification_and_archive,
        enforce_breaker_lineage_and_directive,
        build_admitted_swarm_spawn_plan,
    )
}

#[cfg(test)]
mod q2_two_hop_spawn_circuit_tests {
    use super::*;

    fn explicit_caller_snap(task_id: &str, project_id: &str) -> TaskSnapshot {
        serde_json::from_value(serde_json::json!({
            "taskId": task_id,
            "title": "Coordinate standard task",
            "directive": "Ship small feature with independent review",
            "projectId": project_id,
            "agentKey": format!("{project_id}:explicit"),
            "currentOwner": format!("{project_id}:explicit"),
            "ownerEpoch": 1,
            "taskKind": "work",
            "status": "running",
            "createdAt": "2026-12-25T00:00:00Z",
            "updatedAt": "2026-12-25T00:00:00Z"
        }))
        .expect("deserialize caller snapshot")
    }

    #[test]
    fn explicit_coordinator_circuit_plans_direct_worker_and_reviewer_under_parent() {
        let caller_tid = "task-exp-001";
        let caller = explicit_caller_snap(caller_tid, "demo");
        let mut tasks = HashMap::new();
        tasks.insert(caller_tid.to_string(), std::sync::Arc::new(caller.clone()));

        let project_exists = |pid: &str| pid == "demo";
        let find_project_cwd = |pid: &str| (pid == "demo").then(|| "/tmp/demo".to_string());
        let lookup_ticket = |_: &str| None;
        let lookup_bug = |_: &str| None;
        let resolve_task_bug_ids = |_: &str| Vec::new();
        let format_bugs_context = |_: &[String]| String::new();
        let subagent_role_has_provider = |_: &str| false;
        let is_shared_main_session = |_: &TaskSnapshot| false;
        let is_task_effectively_terminal = |t: &TaskSnapshot| t.status.is_terminal();
        let list_agent_tasks = |_: &str| Vec::new();
        let check_review = || Ok(false);
        let load_origin = || None;
        let load_ver = || Some(1u64);
        let policy = |_: &str| ProjectSwarmConcurrencyPolicy {
            high_concurrency: true,
            max_concurrency: 4,
            mode: crate::fsm::ProjectSwarmMode::Parallel,
            effective_worker_queue_cap: 8,
            max_parallel_fanout: 4,
            allow_multi_worker_fanout: true,
            berserk_mode: false,
        };

        let ctx = SwarmSpawnContext {
            tasks: &tasks,
            caller_snap: &caller,
            caller_task_id: caller_tid,
            holder: "demo:explicit",
            caller_is_shared_main_session: false,
            project_exists: &project_exists,
            find_project_cwd: &find_project_cwd,
            lookup_ticket: &lookup_ticket,
            lookup_bug: &lookup_bug,
            resolve_task_bug_ids: &resolve_task_bug_ids,
            format_bugs_context: &format_bugs_context,
            subagent_role_has_provider: &subagent_role_has_provider,
            is_shared_main_session: &is_shared_main_session,
            is_task_effectively_terminal: &is_task_effectively_terminal,
            list_agent_tasks: &list_agent_tasks,
            check_caller_requires_engineering_review: &check_review,
            load_caller_origin_reference: &load_origin,
            load_reviewer_parent_delivery_version: &load_ver,
            project_swarm_policy: &policy,
            project_online_concurrency: &|_| crate::fsm::ProjectOnlineConcurrencyFacts {
                max_concurrency: 4,
                interactive_online: 1,
                lead_online: 0,
                worker_online: 0,
            },
        };

        for (role_arg, expected_role, expected_label) in [
            ("worker", SubagentRole::Worker, "worker"),
            ("reviewer", SubagentRole::Reviewer, "reviewer"),
        ] {
            let mut arguments = BTreeMap::new();
            arguments.insert("role".into(), Value::String(role_arg.into()));
            arguments.insert("title".into(), Value::String(format!("Direct {role_arg}")));
            arguments.insert("directive".into(), Value::String("Run 2-hop slice".into()));
            let plan = s4_swarm_task_spawn()
                .run(
                    &ctx,
                    SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                        arguments,
                        candidate_task_id: format!("task-sub-{role_arg}"),
                    })),
                )
                .expect("explicit direct spawn must succeed");
            let AdmittedSwarmSpawnPlan::CreateTask(create_plan) = plan else {
                panic!("expected CreateTask, got {plan:?}");
            };
            assert_eq!(create_plan.swarm_role_label, expected_label);
            assert_eq!(create_plan.task_input.subagent_role, Some(expected_role));
            assert_eq!(create_plan.task_input.parent_task_id.as_deref(), Some(caller_tid));
            assert_eq!(create_plan.task_input.manager_id.as_deref(), Some("demo:explicit"));
            assert_eq!(create_plan.task_input.agent_key.as_deref(), Some("demo:implicit"));
        }
    }

    #[test]
    fn explicit_empty_bug_ids_clears_inheritance_and_lineage_skips_cross_project_bugs() {
        let caller_tid = "task-imp-cross-001";
        let caller = explicit_caller_snap(caller_tid, "proj-cb4a27fd");
        let mut tasks = HashMap::new();
        tasks.insert(caller_tid.to_string(), std::sync::Arc::new(caller.clone()));

        let foreign_bug = BugRecord {
            bug_id: "BUG-proj-787818a8-0001".into(),
            project_id: "proj-787818a8".into(),
            kind: ha_types::BugKind::Bug,
            title: "Foreign bug".into(),
            description: String::new(),
            status: ha_types::BugStatus::Open,
            severity: Some("p1".into()),
            source: "agent".into(),
            reopen_count: 0,
            reopened_at: None,
            discarded: false,
            tags: Vec::new(),
            evidence: Vec::new(),
            linked_ticket_ids: Vec::new(),
            resolution: None,
            created_by: "proj-787818a8:explicit".into(),
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
        };
        let local_bug = BugRecord {
            bug_id: "BUG-proj-cb4a27fd-0002".into(),
            project_id: "proj-cb4a27fd".into(),
            kind: ha_types::BugKind::Bug,
            title: "Local bug".into(),
            description: String::new(),
            status: ha_types::BugStatus::Open,
            severity: Some("p2".into()),
            source: "agent".into(),
            reopen_count: 0,
            reopened_at: None,
            discarded: false,
            tags: Vec::new(),
            evidence: Vec::new(),
            linked_ticket_ids: Vec::new(),
            resolution: None,
            created_by: "proj-cb4a27fd:explicit".into(),
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
        };

        let project_exists = |pid: &str| pid == "proj-cb4a27fd";
        let find_project_cwd =
            |pid: &str| (pid == "proj-cb4a27fd").then(|| "/tmp/proj-cb4a27fd".to_string());
        let lookup_ticket = |_: &str| None;
        let lookup_bug = |bid: &str| {
            (bid == foreign_bug.bug_id)
                .then(|| foreign_bug.clone())
                .or_else(|| (bid == local_bug.bug_id).then(|| local_bug.clone()))
        };
        let resolve_task_bug_ids =
            |_: &str| vec![foreign_bug.bug_id.clone(), local_bug.bug_id.clone()];
        let format_bugs_context = |_: &[String]| String::new();
        let subagent_role_has_provider = |_: &str| false;
        let is_shared_main_session = |_: &TaskSnapshot| false;
        let is_task_effectively_terminal = |t: &TaskSnapshot| t.status.is_terminal();
        let list_agent_tasks = |_: &str| Vec::new();
        let check_review = || Ok(false);
        let load_origin = || None;
        let load_ver = || Some(1u64);
        let policy = |_: &str| ProjectSwarmConcurrencyPolicy {
            high_concurrency: true,
            max_concurrency: 4,
            mode: crate::fsm::ProjectSwarmMode::Parallel,
            effective_worker_queue_cap: 8,
            max_parallel_fanout: 4,
            allow_multi_worker_fanout: true,
            berserk_mode: false,
        };
        let ctx = SwarmSpawnContext {
            tasks: &tasks,
            caller_snap: &caller,
            caller_task_id: caller_tid,
            holder: "proj-cb4a27fd:explicit",
            caller_is_shared_main_session: false,
            project_exists: &project_exists,
            find_project_cwd: &find_project_cwd,
            lookup_ticket: &lookup_ticket,
            lookup_bug: &lookup_bug,
            resolve_task_bug_ids: &resolve_task_bug_ids,
            format_bugs_context: &format_bugs_context,
            subagent_role_has_provider: &subagent_role_has_provider,
            is_shared_main_session: &is_shared_main_session,
            is_task_effectively_terminal: &is_task_effectively_terminal,
            list_agent_tasks: &list_agent_tasks,
            check_caller_requires_engineering_review: &check_review,
            load_caller_origin_reference: &load_origin,
            load_reviewer_parent_delivery_version: &load_ver,
            project_swarm_policy: &policy,
            project_online_concurrency: &|_| crate::fsm::ProjectOnlineConcurrencyFacts {
                max_concurrency: 4,
                interactive_online: 1,
                lead_online: 0,
                worker_online: 0,
            },
        };

        // 1. Explicit bugIds: [] clears inherited lineage completely.
        let mut clear_args = BTreeMap::new();
        clear_args.insert("role".into(), Value::String("worker".into()));
        clear_args.insert("title".into(), Value::String("Clear bugs".into()));
        clear_args.insert("directive".into(), Value::String("Simple slice".into()));
        clear_args.insert("taskKind".into(), Value::String("simple".into()));
        clear_args.insert("bugIds".into(), Value::Array(Vec::new()));
        let clear_plan = s4_swarm_task_spawn()
            .run(
                &ctx,
                SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                    arguments: clear_args,
                    candidate_task_id: "task-clear-bugs".into(),
                })),
            )
            .expect("explicit bugIds=[] must clear inherited cross-project archive");
        let AdmittedSwarmSpawnPlan::CreateTask(clear_create) = clear_plan else {
            panic!("expected CreateTask, got {clear_plan:?}");
        };
        assert!(
            clear_create.task_input.bug_ids.is_empty(),
            "expected empty bug_ids, got {:?}",
            clear_create.task_input.bug_ids
        );

        // 2. Omitted bugIds (ParentTaskLineage) skips foreign bug and keeps local bug.
        let mut inherit_args = BTreeMap::new();
        inherit_args.insert("role".into(), Value::String("worker".into()));
        inherit_args.insert("title".into(), Value::String("Inherit local only".into()));
        inherit_args.insert("directive".into(), Value::String("Simple slice".into()));
        inherit_args.insert("taskKind".into(), Value::String("simple".into()));
        let inherit_plan = s4_swarm_task_spawn()
            .run(
                &ctx,
                SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                    arguments: inherit_args,
                    candidate_task_id: "task-inherit-local".into(),
                })),
            )
            .expect("inherited lineage must filter cross-project bug");
        let AdmittedSwarmSpawnPlan::CreateTask(inherit_create) = inherit_plan else {
            panic!("expected CreateTask, got {inherit_plan:?}");
        };
        assert_eq!(
            inherit_create.task_input.bug_ids,
            vec!["BUG-proj-cb4a27fd-0002".to_string()]
        );

        // 3. Explicit cross-project bugIds STILL fails closed with HA-ERR-INPUT-002.
        let mut explicit_foreign_args = BTreeMap::new();
        explicit_foreign_args.insert("role".into(), Value::String("worker".into()));
        explicit_foreign_args.insert("title".into(), Value::String("Explicit foreign".into()));
        explicit_foreign_args.insert("directive".into(), Value::String("Simple slice".into()));
        explicit_foreign_args.insert("taskKind".into(), Value::String("simple".into()));
        explicit_foreign_args.insert(
            "bugIds".into(),
            Value::Array(vec![Value::String("BUG-proj-787818a8-0001".into())]),
        );
        let err = s4_swarm_task_spawn()
            .run(
                &ctx,
                SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                    arguments: explicit_foreign_args,
                    candidate_task_id: "task-explicit-foreign".into(),
                })),
            )
            .expect_err("explicit cross-project bugId must still fail closed");
        assert!(err.contains("HA-ERR-INPUT-002"), "got err: {err}");
    }
}

