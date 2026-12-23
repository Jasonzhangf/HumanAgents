use std::sync::Arc;
use super::*;
use ha_types::{default_explicit_agent_for_project, default_implicit_agent_for_project, TaskKind};
use serde_json::json;

fn default_swarm_policy() -> ProjectSwarmConcurrencyPolicy {
    crate::fsm::evaluate_project_swarm_concurrency_policy(
        &ha_types::ProjectConcurrencyConfig {
            high_concurrency: true,
            max_concurrency: 17,
            berserk_mode: false,
        },
    )
}

fn sample_snap(task_id: &str, proj: &str, agent: &str) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": task_id,
        "title": format!("Task {task_id}"),
        "directive": "execute",
        "projectId": proj,
        "agentKey": agent,
        "currentOwner": agent,
        "taskKind": TaskKind::Debug,
        "ownerEpoch": 1,
        "status": TaskStatus::Running,
        "stage": TaskStage::Executing,
        "createdAt": "2026-12-15T00:00:00Z",
        "updatedAt": "2026-12-15T00:01:00Z"
    }))
    .unwrap()
}

#[test]
fn inspect_and_port_wiring_match_for_s4_swarm_task_spawn() {
    let insp = s4_swarm_task_spawn().inspect();
    assert_eq!(insp.graph.id, "S4SwarmTaskSpawn");
    assert_eq!(
        insp.execution
            .iter()
            .map(|s| s.chip.as_str())
            .collect::<Vec<_>>(),
        [
            "ResolveSwarmRouteAndReplay",
            "AdjudicateSwarmClassificationAndArchive",
            "EnforceBreakerLineageAndDirective",
            "BuildAdmittedSwarmSpawnPlan",
        ]
    );
    pipeline_runtime::graph_topology(&insp.graph).unwrap();
    assert!(std::mem::size_of::<SwarmTaskSpawnRequest>() <= 64);
    assert!(std::mem::size_of::<ResolvedSwarmRoutePort>() <= 64);
    assert!(std::mem::size_of::<AdjudicatedSwarmArchivePort>() <= 64);
    assert!(std::mem::size_of::<EnrichedSwarmDirectivePort>() <= 64);
}

#[test]
fn expand_swarm_spawn_shards_caps_at_16_and_fills_numbered_titles() {
    let call = ToolCall {
        call_id: "c-1".into(),
        name: "swarm.spawn".into(),
        arguments: BTreeMap::from([
            ("title".into(), json!("模块审计")),
            (
                "shards".into(),
                json!([{"directive": "part A"}, {"title": "自定义 B", "directive": "part B"}]),
            ),
        ]),
    };
    let expanded = expand_swarm_spawn_shards_with_policy(&call, &default_swarm_policy())
        .unwrap()
        .unwrap();
    assert_eq!(expanded.len(), 2);
    assert_eq!(expanded[0].call_id, "c-1:shard:0");
    assert_eq!(expanded[0].arguments["title"], json!("模块审计 #1"));
    assert_eq!(expanded[1].arguments["title"], json!("自定义 B"));

    let too_many = ToolCall {
        call_id: "c-big".into(),
        name: "swarm.spawn".into(),
        arguments: BTreeMap::from([(
            "shards".into(),
            Value::Array(vec![json!({"directive": "x"}); 17]),
        )]),
    };
    assert!(expand_swarm_spawn_shards_with_policy(&too_many, &default_swarm_policy()).is_err());
}

#[test]
fn s4_swarm_task_spawn_plans_worker_spawn_and_strips_readonly_write_scope() {
    let imp = default_implicit_agent_for_project("p1");
    let exp = default_explicit_agent_for_project("p1");
    let mut caller = sample_snap("lead-1", "p1", &imp);
    caller.creator_id = Some(exp);
    caller.workspace_cwd = Some("/tmp/p1".into());
    caller.delivery_version = 4;

    let mut tasks = HashMap::new();
    tasks.insert("lead-1".into(), Arc::new(caller.clone()));

    let ctx = SwarmSpawnContext {
        tasks: &tasks,
        caller_snap: &caller,
        caller_task_id: "lead-1",
        holder: &imp,
        caller_is_shared_main_session: false,
        project_exists: &|p| p == "p1",
        find_project_cwd: &|_| Some("/tmp/p1".into()),
        lookup_ticket: &|_| None,
        lookup_bug: &|_| None,
        resolve_task_bug_ids: &|_| Vec::new(),
        format_bugs_context: &|_| String::new(),
        subagent_role_has_provider: &|_| false,
        is_shared_main_session: &|_| false,
        is_task_effectively_terminal: &|t| t.status.is_terminal(),
        list_agent_tasks: &|_| Vec::new(),
        check_caller_requires_engineering_review: &|| Ok(true),
        load_caller_origin_reference: &|| Some("[Origin Anchor]".into()),
        load_reviewer_parent_delivery_version: &|| Some(4),
        project_swarm_policy: &|_| {
            crate::fsm::evaluate_project_swarm_concurrency_policy(
                &ha_types::ProjectConcurrencyConfig {
                    high_concurrency: true,
                    max_concurrency: 8,
                    berserk_mode: false,
                },
            )
        },
    };

    // Reviewer with requested writeScope -> stripped & flagged + parent deliveryVersion evidence
    let rev_plan = s4_swarm_task_spawn()
        .run(
            &ctx,
            SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                arguments: BTreeMap::from([
                    ("title".into(), json!("审查改动")),
                    ("directive".into(), json!("执行独立代码审查")),
                    ("role".into(), json!("reviewer")),
                    ("taskKind".into(), json!("search")),
                    ("writeScope".into(), json!(["src/lib.rs"])),
                ]),
                candidate_task_id: "task-rev-9".into(),
            })),
        )
        .unwrap();
    match rev_plan {
        AdmittedSwarmSpawnPlan::CreateTask(p) => {
            assert_eq!(p.swarm_role_label, "reviewer");
            assert!(p.write_scope_stripped_for_readonly);
            assert!(p.task_input.write_scope.is_empty());
            assert!(p.effective_directive.contains("deliveryVersion=4"));
            assert!(p.effective_directive.contains("[Origin Anchor]"));
        }
        other => panic!("expected CreateTask, got {other:?}"),
    }
}

#[test]
fn swarm_fanout_policy_gates_parallel_workers_and_shards_while_allowing_serial_chains_and_reviewers() {
    let imp = default_implicit_agent_for_project("p1");
    let exp = default_explicit_agent_for_project("p1");
    let mut caller = sample_snap("lead-1", "p1", &imp);
    caller.creator_id = Some(exp);
    caller.workspace_cwd = Some("/Volumes/extension/tmp/p1".into());
    caller.delivery_version = 1;

    let serial_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
        &ha_types::ProjectConcurrencyConfig {
            high_concurrency: false,
            max_concurrency: 2,
            berserk_mode: false,
        },
    );
    assert_eq!(serial_policy.max_parallel_fanout, 1);

    // 2 parallel worker shards rejected when max_parallel_fanout = 1
    let two_worker_shards = ToolCall {
        call_id: "c-shards-2".into(),
        name: "swarm.spawn".into(),
        arguments: BTreeMap::from([
            ("title".into(), json!("并行工作")),
            ("role".into(), json!("worker")),
            (
                "shards".into(),
                json!([{"directive": "part 1"}, {"directive": "part 2"}]),
            ),
        ]),
    };
    assert!(expand_swarm_spawn_shards_with_policy(&two_worker_shards, &serial_policy).is_err());

    // 2 parallel reviewer shards remain allowed
    let two_reviewer_shards = ToolCall {
        call_id: "c-rev-shards-2".into(),
        name: "swarm.spawn".into(),
        arguments: BTreeMap::from([
            ("title".into(), json!("并行审查")),
            ("role".into(), json!("reviewer")),
            (
                "shards".into(),
                json!([{"directive": "rev 1"}, {"directive": "rev 2"}]),
            ),
        ]),
    };
    assert_eq!(
        expand_swarm_spawn_shards_with_policy(&two_reviewer_shards, &serial_policy)
            .unwrap()
            .unwrap()
            .len(),
        2
    );

    let parallel_policy = crate::fsm::evaluate_project_swarm_concurrency_policy(
        &ha_types::ProjectConcurrencyConfig {
            high_concurrency: true,
            max_concurrency: 4,
            berserk_mode: false,
        },
    );
    assert_eq!(
        expand_swarm_spawn_shards_with_policy(&two_worker_shards, &parallel_policy)
            .unwrap()
            .unwrap()
            .len(),
        2
    );

    // Live unblocked worker blocks spawning a 2nd unblocked worker under serial policy
    let mut w1 = sample_snap("w-1", "p1", "p1:worker");
    w1.subagent_role = Some(SubagentRole::Worker);
    w1.parent_task_id = Some("lead-1".into());
    let mut tasks = HashMap::new();
    tasks.insert("lead-1".into(), Arc::new(caller.clone()));
    tasks.insert("w-1".into(), Arc::new(w1.clone()));

    let ctx = SwarmSpawnContext {
        tasks: &tasks,
        caller_snap: &caller,
        caller_task_id: "lead-1",
        holder: &imp,
        caller_is_shared_main_session: false,
        project_exists: &|p| p == "p1",
        find_project_cwd: &|_| Some("/Volumes/extension/tmp/p1".into()),
        lookup_ticket: &|_| None,
        lookup_bug: &|_| None,
        resolve_task_bug_ids: &|_| Vec::new(),
        format_bugs_context: &|_| String::new(),
        subagent_role_has_provider: &|_| false,
        is_shared_main_session: &|_| false,
        is_task_effectively_terminal: &|t| t.status.is_terminal(),
        list_agent_tasks: &|_| Vec::new(),
        check_caller_requires_engineering_review: &|| Ok(false),
        load_caller_origin_reference: &|| None,
        load_reviewer_parent_delivery_version: &|| Some(1),
        project_swarm_policy: &|_| serial_policy,
    };

    let second_unblocked = s4_swarm_task_spawn().run(
        &ctx,
        SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
            arguments: BTreeMap::from([
                ("title".into(), json!("第二路并行 worker")),
                ("directive".into(), json!("concurrent work")),
                ("role".into(), json!("worker")),
                ("taskKind".into(), json!("search")),
            ]),
            candidate_task_id: "w-2".into(),
        })),
    );
    assert!(second_unblocked.is_err());

    // Reviewer remains allowed under serial policy while Worker w-1 is running
    let reviewer_spawn = s4_swarm_task_spawn().run(
        &ctx,
        SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
            arguments: BTreeMap::from([
                ("title".into(), json!("只读复核")),
                ("directive".into(), json!("review work")),
                ("role".into(), json!("reviewer")),
                ("taskKind".into(), json!("search")),
            ]),
            candidate_task_id: "rev-1".into(),
        })),
    );
    assert!(reviewer_spawn.is_ok(), "reviewer should not be blocked by worker fanout cap: {reviewer_spawn:?}");

    // Once w-1 is terminal (Succeeded), sequential follow-up worker w-3 (with dependsOn=["w-1"]) is allowed
    let mut tasks_after_done = tasks.clone();
    {
        let w1 = Arc::make_mut(tasks_after_done.get_mut("w-1").unwrap());
        w1.status = TaskStatus::Succeeded;
        w1.stage = Some(TaskStage::Closed);
    }
    let ctx_done = SwarmSpawnContext {
        tasks: &tasks_after_done,
        caller_snap: &caller,
        caller_task_id: "lead-1",
        holder: &imp,
        caller_is_shared_main_session: false,
        project_exists: &|p| p == "p1",
        find_project_cwd: &|_| Some("/Volumes/extension/tmp/p1".into()),
        lookup_ticket: &|_| None,
        lookup_bug: &|_| None,
        resolve_task_bug_ids: &|_| Vec::new(),
        format_bugs_context: &|_| String::new(),
        subagent_role_has_provider: &|_| false,
        is_shared_main_session: &|_| false,
        is_task_effectively_terminal: &|t| t.status.is_terminal(),
        list_agent_tasks: &|_| Vec::new(),
        check_caller_requires_engineering_review: &|| Ok(false),
        load_caller_origin_reference: &|| None,
        load_reviewer_parent_delivery_version: &|| Some(1),
        project_swarm_policy: &|_| serial_policy,
    };
    let chained_worker = s4_swarm_task_spawn().run(
        &ctx_done,
        SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
            arguments: BTreeMap::from([
                ("title".into(), json!("串联后续 worker")),
                ("directive".into(), json!("chained work")),
                ("role".into(), json!("worker")),
                ("taskKind".into(), json!("search")),
                ("dependsOn".into(), json!(["w-1"])),
            ]),
            candidate_task_id: "w-3".into(),
        })),
    );
    assert!(chained_worker.is_ok(), "sequential worker after terminal w-1 failed: {chained_worker:?}");
}
