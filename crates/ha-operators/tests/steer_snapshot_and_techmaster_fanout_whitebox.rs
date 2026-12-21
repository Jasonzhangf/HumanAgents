//! Whitebox repro & verification for:
//! - Flutter/OHOS/build cache exclusions in DELIVERY_PATH_RULES (Steer snapshot unblock)
//! - TechMaster direct concurrent worker/reviewer/auditor fan-out admission & S4SwarmTaskSpawn
//! (BUG-proj-787818a8-0155).

use ha_operators::fsm::{
    evaluate_project_swarm_concurrency_policy, evaluate_swarm_role_and_target_admission,
    RequestedSwarmRole, SwarmTopologyRoute,
};
use ha_operators::subjects::s4_swarm_spawn::{
    s4_swarm_task_spawn, AdmittedSwarmSpawnPlan, SwarmSpawnContext, SwarmTaskSpawnRequest,
    SwarmTaskSpawnRequestBody,
};
use ha_types::{
    delivery_path_included, ProjectConcurrencyConfig, SubagentRole, TaskSnapshot, TaskStage,
    TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[test]
fn delivery_path_rules_exclude_flutter_ohos_and_common_build_caches() {
    for excluded in [
        ".dart_tool/foo",
        "oh_modules/bar",
        ".hvigor/baz",
        ".ohos_toolchain/x",
        ".cxx/y",
        ".sdk/z",
        ".idea/w",
        ".pub-cache/p",
        "__pycache__/c.pyc",
    ] {
        assert!(
            !delivery_path_included(Path::new(excluded)),
            "expected cache path `{excluded}` to be excluded from DELIVERY_PATH_RULES"
        );
    }
    for included in [
        "lib/main.dart",
        "ohos/entry/src/main/ets/EntryAbility.ets",
    ] {
        assert!(
            delivery_path_included(Path::new(included)),
            "expected source path `{included}` to stay included in DELIVERY_PATH_RULES"
        );
    }
}

#[test]
fn tech_master_direct_may_fan_out_subagents_and_leaf_tech_master_cannot_recurse() {
    for (req_role, expected_sub) in [
        (None, SubagentRole::Worker),
        (Some("worker"), SubagentRole::Worker),
        (Some("reviewer"), SubagentRole::Reviewer),
        (Some("auditor"), SubagentRole::Auditor),
        (Some("tech_master"), SubagentRole::TechMaster),
    ] {
        let route = evaluate_swarm_role_and_target_admission(
            "proj-a:tech_master",
            None,
            false,
            Some("proj-a"),
            None,
            req_role,
        )
        .unwrap_or_else(|e| panic!("tech_master direct spawn role={req_role:?} failed: {e}"));
        assert_eq!(
            route,
            SwarmTopologyRoute::SameProjectSpawnSubagent {
                project_id: "proj-a".into(),
                assignee_agent_key: "proj-a:tech_master".into(),
                subagent_role: expected_sub,
            }
        );
    }

    // Lead nesting is rejected
    assert!(
        evaluate_swarm_role_and_target_admission(
            "proj-a:tech_master",
            None,
            false,
            Some("proj-a"),
            None,
            Some("lead"),
        )
        .is_err(),
        "tech_master must not spawn nested lead"
    );

    // Leaf SubagentRole::TechMaster cannot recursively fan out
    assert!(
        evaluate_swarm_role_and_target_admission(
            "proj-a:tech_master",
            Some(SubagentRole::TechMaster),
            false,
            Some("proj-a"),
            None,
            Some("worker"),
        )
        .is_err(),
        "leaf SubagentRole::TechMaster must not recursively spawn workers"
    );

    // TechMaster cannot spawn subagents targeting :implicit
    assert!(
        evaluate_swarm_role_and_target_admission(
            "proj-a:tech_master",
            None,
            false,
            Some("proj-a"),
            Some("proj-a:implicit"),
            Some("worker"),
        )
        .is_err(),
        "tech_master direct subagents must stay inside proj-a:tech_master"
    );

    let _ = RequestedSwarmRole::Lead;
}

#[test]
fn s4_swarm_task_spawn_allows_tech_master_worker_without_bug_ids_or_task_kind() {
    let tm_key = "proj-a:tech_master";
    let caller: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "tm-root-1",
        "title": "Crack target binary",
        "directive": "reverse engineer target",
        "projectId": "proj-a",
        "creatorId": "user",
        "agentKey": tm_key,
        "currentOwner": tm_key,
        "workspaceCwd": "/Volumes/extension/tmp/p-tm",
        "ownerEpoch": 1,
        "status": TaskStatus::Running,
        "stage": TaskStage::Executing,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:01:00Z"
    }))
    .unwrap();
    let tasks = HashMap::from([(caller.task_id.clone(), caller.clone())]);

    let ctx = SwarmSpawnContext {
        tasks: &tasks,
        caller_snap: &caller,
        caller_task_id: "tm-root-1",
        holder: tm_key,
        caller_is_shared_main_session: true,
        project_exists: &|p| p == "proj-a",
        find_project_cwd: &|_| Some("/Volumes/extension/tmp/p-tm".into()),
        lookup_ticket: &|_| None,
        lookup_bug: &|_| None,
        resolve_task_bug_ids: &|_| Vec::new(),
        format_bugs_context: &|_| String::new(),
        subagent_role_has_provider: &|_| false,
        is_shared_main_session: &|t| t.task_id == "tm-root-1",
        is_task_effectively_terminal: &|t| t.status.is_terminal(),
        list_agent_tasks: &|_| Vec::new(),
        check_caller_requires_engineering_review: &|| Ok(false),
        load_caller_origin_reference: &|| Some("[Origin Anchor]".into()),
        load_reviewer_parent_delivery_version: &|| None,
        project_swarm_policy: &|_| {
            evaluate_project_swarm_concurrency_policy(&ProjectConcurrencyConfig {
                high_concurrency: true,
                max_concurrency: 8,
                berserk_mode: false,
            })
        },
    };

    let plan = s4_swarm_task_spawn()
        .run(
            &ctx,
            SwarmTaskSpawnRequest(Box::new(SwarmTaskSpawnRequestBody {
                arguments: BTreeMap::from([
                    ("role".into(), json!("worker")),
                    ("title".into(), json!("Shard A")),
                    ("directive".into(), json!("probe module A")),
                ]),
                candidate_task_id: "tm-shard-a".into(),
            })),
        )
        .expect("TechMaster worker spawn without bugIds/taskKind must succeed");

    match plan {
        AdmittedSwarmSpawnPlan::CreateTask(exec) => {
            assert_eq!(exec.assignee_agent_key, tm_key);
            assert_eq!(exec.task_input.parent_task_id.as_deref(), Some("tm-root-1"));
            assert_eq!(exec.task_input.subagent_role, Some(SubagentRole::Worker));
            assert!(exec.bug_ids.is_empty());
        }
        other => panic!("expected CreateTask, got {other:?}"),
    }
}
