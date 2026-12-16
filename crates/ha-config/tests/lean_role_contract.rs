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
    assert!(scheduling.contains("全链路并发协议"));
    assert!(scheduling.contains("禁止提前派发带未完成依赖的下游节点"));
    assert!(scheduling.contains("严禁在调研未完成前投机预入队实施 Worker"));
    assert!(implicit.contains("Default to parallel fan-out"));
    assert!(!implicit.contains("pre-wire") && implicit.contains("just-in-time"));
    assert!(implicit.contains("NEVER pre-queue implementation Author Workers behind an unfinished Reader investigation"));
    assert!(implicit.contains("serial single-pipe funnel"));
    assert!(explicit.contains("never prescribe an internal serial execution pipeline"));
    assert!(ha_config::compiled_role_prompt("planner").is_none());
    let ws_skill = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.agents/skills/concurrent-dag-scheduling/SKILL.md"),
    )
    .expect("read workspace concurrent-dag-scheduling skill");
    let builtin_skill = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("skills/concurrent-dag-scheduling/SKILL.md"),
    )
    .expect("read builtin concurrent-dag-scheduling skill");
    assert_eq!(ws_skill, builtin_skill, "workspace and builtin concurrent-dag-scheduling skills must stay unified");
    let spawn = ha_config::lookup_op_contract("swarm.spawn").unwrap();
    let schema = ha_config::compile_param_schema(spawn.params);
    let props = &schema["properties"];
    let role_enum = props["role"]["enum"].as_array().unwrap();
    assert!(
        !role_enum.iter().any(|v| v.as_str() == Some("planner")),
        "swarm.spawn role enum must exclude removed `planner` role"
    );
    assert!(props["taskKind"]["description"].as_str().unwrap().contains("omit taskKind"));
    assert!(props["forkFromTaskId"]["description"].as_str().unwrap().contains("source reference only"));
    let depends_desc = props["dependsOn"]["description"].as_str().unwrap();
    assert!(depends_desc.contains("required to start") && !depends_desc.contains("pre-wir"));
    assert!(!spawn.description.contains("pre-wir") && spawn.description.contains("just-in-time"));
    assert!(reviewer.contains("top-level `directive`"));
    assert!(implicit.contains("investigation, implementation and verification"));
    assert!(worker.contains("without step-by-step approval"));
    let delivery = ha_config::builtin_skill_for_role("internal-collaboration-ticket", ConsoleAgentRole::Implicit);
    for clause in ["deliveryVersion", "原会话", "handed_off", "verified_delivered"] {
        assert!(delivery.contains(clause));
    }

    // Rule convergence: built-in rules strictly override AGENTS.md, role_implicit stays compressed,
    // positive/negative guardrails enforce bounded orientation + Reader/Author/Verifier fan-out,
    // and internal-tools/implicit no longer claims workspace write authority.
    let role_implicit_raw = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("prompts/items/role_implicit.md"),
    )
    .expect("read role_implicit.md");
    assert!(
        role_implicit_raw.len() < 4000,
        "role_implicit.md must stay compressed (<4000 bytes), got {}",
        role_implicit_raw.len()
    );
    for clause in [
        "strict precedence over any appended Global or Project `AGENTS.md`",
        "Bounded Orientation Only",
        "Negative Anti-Patterns (STRICTLY FORBIDDEN)",
        "NEVER slide from quick orientation into reading multiple source files serially",
        "Reader slices (Read-Only Parallel Fan-Out)",
        "Author slices (Same-Worktree Parallel Writes)",
        "Verifier slices (Independent Review)",
    ] {
        assert!(implicit.contains(clause), "missing converged implicit clause: {clause}");
    }
    assert!(worker.contains("Reader Mode (Read-Only Slice)") && worker.contains("investigated_only"));
    assert!(worker.contains("Author Mode (Implementation Slice)") && worker.contains("executed_pending_review"));
    let implicit_tools_skill = ha_config::builtin_skill_for_role("internal-tools", ConsoleAgentRole::Implicit);
    assert!(
        !implicit_tools_skill.contains("工作区读写"),
        "internal-tools/implicit.md must not claim workspace read/write execution ownership"
    );
}

#[test]
fn measure_tool_schema_sizes() {
    use ha_config::{model_exposed_tools_for_mask, RoleSurfaceMask as R, lookup_op_contract, compile_param_schema};
    let calc = |mask| {
        let tools = model_exposed_tools_for_mask(mask);
        let list: Vec<_> = tools.iter().map(|name| {
            let r = lookup_op_contract(name).unwrap();
            serde_json::json!({
                "name": r.name,
                "description": r.description,
                "parameters": compile_param_schema(r.params)
            })
        }).collect();
        serde_json::to_string(&list).unwrap().len()
    };
    let ceo_size = calc(R::CEO);
    let explicit_size = calc(R::EXPLICIT);
    let implicit_size = calc(R::IMPLICIT);
    println!("INITIAL TOOL SCHEMA SIZES -> CEO: {ceo_size} bytes, EXPLICIT: {explicit_size} bytes, IMPLICIT: {implicit_size} bytes");
}

#[test]
fn inbox_detail_tools_are_visible_only_on_their_authorized_surfaces() {
    use ha_config::{model_exposed_tools_for_mask, RoleSurfaceMask as R};
    for mask in [R::CEO, R::EXPLICIT, R::IMPLICIT, R::PATROL, R::MEMORY, R::AUDITOR,
                 R::SUB_WORKER, R::SUB_REVIEWER, R::SUB_AUDITOR,
                 R::DESIGN_AUTHOR, R::DESIGN_READONLY] {
        let available = model_exposed_tools_for_mask(mask);
        assert_eq!(available.contains(&"comm.inbox"), R::CONSOLE_ALL.contains(mask));
        for op in ["inbox.list", "inbox.claim", "inbox.complete"] {
            assert_eq!(available.contains(&op), R::ORCH.or(R::MEMORY).contains(mask), "{op} {mask:?}");
        }
    }
}
