use ha_types::ConsoleAgentRole;

// Public consumer contract: catch compulsory planning and false success wording in the
// compiled documents actually returned to the runtime, rather than unused source files.
#[test]
fn compiled_roles_route_execution_through_leader_and_workers_with_independent_review() {
    let explicit = ha_config::role_system_prompt(ConsoleAgentRole::Explicit);
    assert!(explicit.contains("Orchestration only, including Turbo"));
    assert!(explicit.contains("swarm.spawn") && explicit.contains("<projectId>:implicit"));
    assert!(!explicit.contains("High Direct Authority") && !explicit.contains("hold the root task yourself"));
    assert!(!explicit.contains("exec_command") && !explicit.contains("read_file"));
    let implicit = ha_config::role_system_prompt(ConsoleAgentRole::Implicit);
    for clause in [
        "swarm.spawn(role=\"worker\"",
        "same Git worktree",
        "Dispatch all ready independent slices",
        "Reuse current facts and verification receipts",
        "deliveryOutcome=\"handed_off\"",
        "deliveryVersion",
        "original session",
    ] {
        assert!(implicit.contains(clause), "missing consumed contract: {clause}");
    }
    assert!(!implicit.contains("execute a clear, single-owner deliverable yourself"));
    assert!(implicit.contains("Keep required independent engineering review"));
    assert!(!implicit.contains("when done or standing by"));
    assert!(!implicit.contains("Non-trivial engineering uses `Planner` ->"));

    let worker = ha_config::worker_system_prompt();
    assert!(worker.contains("task's bound engineering workspace"));
    assert!(worker.contains("describes work allocation and possible overlap"));
    assert!(worker.contains("Do not expand scope or spawn subagents"));
    assert!(worker.contains("executed_pending_review"));
    let reviewer = ha_config::reviewer_system_prompt();
    for clause in ["Result Correctness", "Plan Conformance", "review.write_report", "reviewedDeliveryVersion"] {
        assert!(reviewer.contains(clause));
    }
    assert!(reviewer.contains("Copy the exact `reportPath` returned by `review.write_report`"));

    let scheduling = ha_config::builtin_skill_for_role("concurrent-dag-scheduling", ConsoleAgentRole::Implicit);
    assert!(scheduling.contains("swarm.spawn") && !scheduling.contains("自行执行或委派"));
    assert!(scheduling.contains("不以工具数量"));
    assert!(scheduling.contains("并行读取同一文件"));
    let spawn = ha_config::lookup_op_contract("swarm.spawn").unwrap();
    let schema = ha_config::compile_param_schema(spawn.params);
    let props = &schema["properties"];
    assert!(props["taskKind"]["description"].as_str().unwrap().contains("archive IDs only"));
    assert!(props["forkFromTaskId"]["description"].as_str().unwrap().contains("source reference only"));
    assert!(props["dependsOn"]["description"].as_str().unwrap().contains("required to start"));
    assert!(reviewer.contains("top-level `directive`"));
    assert!(implicit.contains("investigation, implementation and verification"));
    assert!(worker.contains("without step-by-step approval"));
    let delivery = ha_config::builtin_skill_for_role("internal-collaboration-ticket", ConsoleAgentRole::Implicit);
    for clause in ["deliveryVersion", "原会话", "handed_off", "verified_delivered"] {
        assert!(delivery.contains(clause));
    }
}

#[test]
fn inbox_detail_tools_are_visible_only_on_their_authorized_surfaces() {
    use ha_config::{model_exposed_tools_for_mask, RoleSurfaceMask as R};
    for mask in [R::CEO, R::EXPLICIT, R::IMPLICIT, R::PATROL, R::MEMORY, R::AUDITOR,
                 R::SUB_WORKER, R::SUB_REVIEWER, R::SUB_PLANNER, R::SUB_AUDITOR,
                 R::DESIGN_AUTHOR, R::DESIGN_READONLY] {
        let available = model_exposed_tools_for_mask(mask);
        assert_eq!(available.contains(&"comm.inbox"), R::CONSOLE_ALL.contains(mask));
        for op in ["inbox.list", "inbox.claim", "inbox.complete"] {
            assert_eq!(available.contains(&op), R::ORCH.or(R::MEMORY).contains(mask), "{op} {mask:?}");
        }
    }
}
