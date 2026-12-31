//! Focused whitebox tests for tool-mismatch recognition and role-scoped schema projection.

use ha_config::{RoleSurfaceMask, ROLE_TOOL_SURFACE_BUDGET_TABLE};
use ha_operators::context_op::budget::tool_tokens;
use ha_operators::fsm::turn_tool_policy_op::{
    authorize_turn_tool_calls, resolve_turn_tool_policy, unwrap_meta_tool_call,
    TurnToolAuthDecision, TurnToolPolicyInput,
};
use ha_operators::tool_ops::core_tool_definitions_for_mask;
use ha_operators::tool_ops::vdag_op::{is_local_path_like_device, lower_high_density_tool_call};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn enum_strings(defs: &[ha_types::ToolDefinition], tool: &str, prop: &str) -> Vec<String> {
    let td = defs
        .iter()
        .find(|d| d.name == tool)
        .unwrap_or_else(|| panic!("tool `{tool}` not found in role definitions"));
    td.parameters["properties"][prop]["enum"]
        .as_array()
        .unwrap_or_else(|| panic!("`{tool}.{prop}` missing enum array: {}", td.parameters))
        .iter()
        .filter_map(Value::as_str)
        .map(ToString::to_string)
        .collect()
}

#[test]
fn exec_op_recognizes_shell_command_placed_in_action() {
    let call = ToolCall {
        call_id: "c1".into(),
        name: "exec.op".into(),
        arguments: BTreeMap::from([("action".into(), json!("cd /tmp && ls"))]),
    };
    let lowered = lower_high_density_tool_call(&call).expect("shell command in action lowers");
    assert_eq!(lowered.name, "exec_command");
    assert_eq!(
        lowered.arguments.get("command").and_then(Value::as_str),
        Some("cd /tmp && ls")
    );

    let unknown = ToolCall {
        call_id: "c2".into(),
        name: "exec.op".into(),
        arguments: BTreeMap::from([("action".into(), json!("unknown_word"))]),
    };
    let err = lower_high_density_tool_call(&unknown).expect_err("bare unknown word must fail");
    assert!(
        err.output.contains("valid actions:"),
        "expected valid actions list, got: {}",
        err.output
    );
    assert!(err.output.contains("run") && err.output.contains("remote_run"));
}

#[test]
fn exec_op_distinguishes_local_path_device_from_remote_node_id() {
    assert!(is_local_path_like_device("/Volumes/extension/playground/repo"));
    assert!(is_local_path_like_device("~/code"));
    assert!(is_local_path_like_device("./subdir"));
    assert!(is_local_path_like_device("../parent"));
    assert!(!is_local_path_like_device("coder2"));
    assert!(!is_local_path_like_device("mac-studio"));

    let local_call = ToolCall {
        call_id: "c1".into(),
        name: "exec.op".into(),
        arguments: BTreeMap::from([
            ("action".into(), json!("run")),
            ("device".into(), json!("/Volumes/extension/playground/repo")),
            ("command".into(), json!("git status")),
        ]),
    };
    let lowered_local = lower_high_density_tool_call(&local_call).expect("local path stays local");
    assert_eq!(lowered_local.name, "exec_command");
    assert!(!lowered_local.arguments.contains_key("device"));
    assert_eq!(
        lowered_local.arguments.get("command").and_then(Value::as_str),
        Some("cd '/Volumes/extension/playground/repo' && git status")
    );

    let quoted_call = ToolCall {
        call_id: "c2".into(),
        name: "exec.op".into(),
        arguments: BTreeMap::from([
            ("action".into(), json!("run")),
            ("device".into(), json!("/tmp/it's a dir")),
            ("command".into(), json!("pwd")),
        ]),
    };
    let lowered_quoted = lower_high_density_tool_call(&quoted_call).expect("quoted path lowers");
    assert_eq!(
        lowered_quoted.arguments.get("command").and_then(Value::as_str),
        Some("cd '/tmp/it'\\''s a dir' && pwd")
    );

    let remote_call = ToolCall {
        call_id: "c3".into(),
        name: "exec.op".into(),
        arguments: BTreeMap::from([
            ("action".into(), json!("run")),
            ("device".into(), json!("coder2")),
            ("command".into(), json!("uname -a")),
        ]),
    };
    let lowered_remote = lower_high_density_tool_call(&remote_call).expect("remote node routes");
    assert_eq!(lowered_remote.name, "remote.exec");
    assert_eq!(
        lowered_remote.arguments.get("device").and_then(Value::as_str),
        Some("coder2")
    );
}

#[test]
fn role_scoped_schemas_filter_mux_actions_and_swarm_roles() {
    let worker_defs = core_tool_definitions_for_mask(RoleSurfaceMask::SUB_WORKER);
    let worker_escalate = enum_strings(&worker_defs, "escalate.op", "action");
    assert!(worker_escalate.contains(&"ask_agent".to_string()));
    assert!(worker_escalate.contains(&"request_permission".to_string()));
    for forbidden in ["inbox", "comm_inbox", "approve", "reject", "escalate"] {
        assert!(
            !worker_escalate.contains(&forbidden.to_string()),
            "SUB_WORKER escalate.op must exclude `{forbidden}`, got: {worker_escalate:?}"
        );
    }

    let worker_ckpt = enum_strings(&worker_defs, "checkpoint.op", "action");
    assert!(worker_ckpt.contains(&"search".to_string()));
    assert!(!worker_ckpt.contains(&"edit".to_string()));
    assert!(!worker_ckpt.contains(&"prune".to_string()));

    let implicit_defs = core_tool_definitions_for_mask(RoleSurfaceMask::IMPLICIT);
    let implicit_roles = enum_strings(&implicit_defs, "swarm.spawn", "role");
    assert!(implicit_roles.contains(&"worker".to_string()));
    assert!(implicit_roles.contains(&"reviewer".to_string()));
    assert!(implicit_roles.contains(&"auditor".to_string()));
    assert!(
        !implicit_roles.contains(&"lead".to_string()),
        "IMPLICIT swarm.spawn must exclude `lead`, got: {implicit_roles:?}"
    );
    let implicit_sched = enum_strings(&implicit_defs, "schedule.op", "action");
    assert!(!implicit_sched.contains(&"patrol_create".to_string()));
    assert!(!implicit_sched.contains(&"patrol_delete".to_string()));

    let explicit_defs = core_tool_definitions_for_mask(RoleSurfaceMask::EXPLICIT);
    let explicit_roles = enum_strings(&explicit_defs, "swarm.spawn", "role");
    assert!(explicit_roles.contains(&"worker".to_string()));
    assert!(explicit_roles.contains(&"reviewer".to_string()));
    assert!(
        !explicit_roles.contains(&"auditor".to_string()),
        "EXPLICIT swarm.spawn must exclude `auditor`, got: {explicit_roles:?}"
    );

    let memory_defs = core_tool_definitions_for_mask(RoleSurfaceMask::MEMORY);
    let memory_ledger = enum_strings(&memory_defs, "ledger.op", "action");
    assert!(!memory_ledger.contains(&"bug_create".to_string()));
    assert!(!memory_ledger.contains(&"ticket_create".to_string()));

    // Non-orchestrator, non-memory roles must expose schedule.op with ONLY action="timer".
    for (label, mask) in [
        ("SUB_WORKER", RoleSurfaceMask::SUB_WORKER),
        ("SUB_REVIEWER", RoleSurfaceMask::SUB_REVIEWER),
        ("AUDITOR", RoleSurfaceMask::AUDITOR),
        ("TECH_MASTER", RoleSurfaceMask::TECH_MASTER),
    ] {
        let defs = core_tool_definitions_for_mask(mask);
        let sched = enum_strings(&defs, "schedule.op", "action");
        assert_eq!(
            sched,
            vec!["timer".to_string()],
            "{label} schedule.op must expose ONLY timer, got: {sched:?}"
        );
    }

    // Verify L1 token counts stay reported; the model surface is fixed at 21 primitives, so
    // Layer-2 internals such as comm.send must not appear in the model tool definitions.
    let explicit_defs = core_tool_definitions_for_mask(RoleSurfaceMask::EXPLICIT);
    let prop_keys = |name: &str| -> Vec<String> {
        let mut keys: Vec<String> = explicit_defs
            .iter()
            .find(|d| d.name == name)
            .unwrap_or_else(|| panic!("missing tool {name}"))
            .parameters["properties"]
            .as_object()
            .expect("object properties")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    };
    assert_eq!(
        prop_keys("swarm.send"),
        vec!["deliveryMode", "message", "targetTaskId"],
        "swarm.send L1 schema must be task-targeted only without toAgentKey/body/directive noise"
    );
    assert!(
        !explicit_defs.iter().any(|d| d.name == "comm.send"),
        "comm.send must stay Layer-2 outside the fixed 20-primitive model surface"
    );

    let mut report = Vec::new();
    for row in ROLE_TOOL_SURFACE_BUDGET_TABLE {
        let defs = core_tool_definitions_for_mask(row.mask);
        let tokens = tool_tokens(&defs);
        report.push(format!("{}={}/{}", row.name, tokens, row.max_l1_tokens));
        assert!(
            tokens <= 3_750,
            "role {} unexpectedly bloated L1 surface: {}",
            row.name,
            tokens
        );
    }
    eprintln!("L1 tool surface tokens: {}", report.join(", "));
}

#[test]
fn dependency_requirements_l1_schema_exposes_allowed_enum_values() {
    let implicit_defs = core_tool_definitions_for_mask(RoleSurfaceMask::IMPLICIT);
    assert!(
        !implicit_defs.iter().any(|d| d.name == "swarm.rewire"),
        "swarm.rewire must stay Layer-2 outside the fixed 20-primitive model surface"
    );
    for tool_name in ["swarm.spawn"] {
        let def = implicit_defs
            .iter()
            .find(|d| d.name == tool_name)
            .unwrap_or_else(|| panic!("IMPLICIT missing {tool_name}"));
        let add_props =
            &def.parameters["properties"]["dependencyRequirements"]["additionalProperties"];
        assert_eq!(
            add_props["type"],
            serde_json::json!("string"),
            "{tool_name} dependencyRequirements must stay string-valued map"
        );
        assert_eq!(
            add_props["enum"],
            serde_json::json!(["submitted", "accepted", "verified"]),
            "{tool_name} L1 schema must constrain dependencyRequirements values to enum"
        );
    }
    let tokens = tool_tokens(&implicit_defs);
    assert!(
        tokens <= 2_900,
        "IMPLICIT unexpectedly bloated L1 surface: {tokens}"
    );
    eprintln!("IMPLICIT L1 tokens with StrMapEnum: {tokens}");
}

#[test]
fn timer_caller_admission_and_managed_exec_kind_labels_cover_all_cases() {
    use ha_operators::patrol_op::{
        evaluate_timer_caller_admission, TimerCallerAdmissionDecision, TimerCallerAdmissionFacts,
    };
    use ha_operators::runtime_policy_tables::managed_exec_kind_label;
    use ha_types::ManagedExecKind;

    assert_eq!(
        evaluate_timer_caller_admission(TimerCallerAdmissionFacts {
            is_orchestrator: true,
            is_recurring: true,
            requests_other_task: true,
        }),
        TimerCallerAdmissionDecision::AllowOrchestrator
    );
    assert_eq!(
        evaluate_timer_caller_admission(TimerCallerAdmissionFacts {
            is_orchestrator: false,
            is_recurring: true,
            requests_other_task: false,
        }),
        TimerCallerAdmissionDecision::DenyRecurringForNonOrchestrator
    );
    assert_eq!(
        evaluate_timer_caller_admission(TimerCallerAdmissionFacts {
            is_orchestrator: false,
            is_recurring: false,
            requests_other_task: true,
        }),
        TimerCallerAdmissionDecision::DenyCrossTaskForNonOrchestrator
    );
    assert_eq!(
        evaluate_timer_caller_admission(TimerCallerAdmissionFacts {
            is_orchestrator: false,
            is_recurring: false,
            requests_other_task: false,
        }),
        TimerCallerAdmissionDecision::AllowOwnTaskOneShot
    );

    for (kind, dev, expected) in [
        (ManagedExecKind::LocalShell, None, "local_shell"),
        (ManagedExecKind::RemoteExec, Some("coder2"), "remote_exec(coder2)"),
        (ManagedExecKind::BrowserTakeover, None, "browser_takeover"),
        (ManagedExecKind::McpCall, None, "mcp_call"),
        (ManagedExecKind::CuaOp, None, "cua_op"),
        (ManagedExecKind::ImageGenerate, None, "image_generate"),
        (ManagedExecKind::NodeUpgrade, None, "node_upgrade"),
        (ManagedExecKind::FileTransfer, None, "file_transfer"),
        (ManagedExecKind::BrowserOp, None, "browser_op"),
        (ManagedExecKind::VscreenOp, None, "vscreen_op"),
    ] {
        assert_eq!(managed_exec_kind_label(kind, dev), expected);
    }

    use ha_operators::fsm::{
        evaluate_exec_wait_mode, resolve_exec_total_timeout_ms, ExecWaitMode, ExecWaitModeFacts,
        DEFAULT_EXEC_SYNC_GRACE_MS, MIN_MANAGED_EXEC_TIMEOUT_SECS,
    };
    assert_eq!(DEFAULT_EXEC_SYNC_GRACE_MS, 12_000);
    assert_eq!(MIN_MANAGED_EXEC_TIMEOUT_SECS, 15);
    let clamped_ms = resolve_exec_total_timeout_ms(None, Some(5), 600_000);
    assert_eq!(clamped_ms, 15_000);
    assert_eq!(
        evaluate_exec_wait_mode(ExecWaitModeFacts {
            explicit_managed: false,
            zero_sync_grace: false,
            total_timeout_within_grace: clamped_ms <= DEFAULT_EXEC_SYNC_GRACE_MS,
        })
        .unwrap(),
        ExecWaitMode::SyncGraceThenAutoDetach
    );

    use ha_operators::fsm::{
        format_managed_exec_batch_notice, EXPLICIT_MANAGED_FAST_FAIL_GRACE_MS,
    };
    use ha_types::{ManagedExecJobRecord, ManagedExecStatus, ManagedExecWakePolicy};
    assert_eq!(EXPLICIT_MANAGED_FAST_FAIL_GRACE_MS, 500);
    let (_, notice) = format_managed_exec_batch_notice(
        &[ManagedExecJobRecord {
            job_id: "exec-rst".into(),
            task_id: "t-1".into(),
            holder_agent: "proj-a:worker".into(),
            kind: ManagedExecKind::LocalShell,
            command: "ffprobe out.mp4".into(),
            device: None,
            cwd: ".".into(),
            purpose: None,
            status: ManagedExecStatus::InterruptedByRestart,
            exit_code: None,
            duration_ms: Some(100),
            timeout_secs: 600,
            wake_policy: ManagedExecWakePolicy::Each,
            log_path: "/tmp/exec-rst.log".into(),
            output_preview: None,
            error: Some("restarted".into()),
            file_changes_recorded: 0,
            started_at: "2026-12-26T00:00:00Z".into(),
            finished_at: Some("2026-12-26T00:00:01Z".into()),
            delivered: false,
            delivery_event_id: None,
        }],
        0,
    );
    assert!(notice.contains("重启中断提示"));
    assert!(notice.contains("ask.agent"));
}

#[test]
fn implicit_and_worker_are_authorized_for_checkpoint_search() {
    let call = ToolCall {
        call_id: "cs1".into(),
        name: "checkpoint.op".into(),
        arguments: BTreeMap::from([
            ("action".into(), json!("search")),
            ("keyword".into(), json!("test")),
        ]),
    };
    let lowered = unwrap_meta_tool_call(&call).expect("checkpoint.op search lowers");
    assert_eq!(lowered.name, "checkpoint.search");

    for (role, sub) in [
        (ConsoleAgentRole::Implicit, None),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)),
        (ConsoleAgentRole::Implicit, Some(SubagentRole::Reviewer)),
    ] {
        let policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
            role,
            subagent_role: sub,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: true,
            project_has_inflight_execution: false,
            has_enabled_mcp_servers: false,
        });
        let decisions = authorize_turn_tool_calls(std::slice::from_ref(&lowered), &policy, &[]);
        assert!(
            matches!(decisions[0].1, TurnToolAuthDecision::Allowed(_)),
            "role={role:?} sub={sub:?} must allow checkpoint.search, got {:?}",
            decisions[0].1
        );
    }
}

#[test]
fn role_step_responsibility_reminder_triggers_after_step_10_for_orchestrators() {
    use ha_operators::fsm::evaluate_role_step_responsibility_reminder;

    for role in [
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Ceo,
    ] {
        assert!(
            evaluate_role_step_responsibility_reminder(role, None, false, "exec_command", 1)
                .is_none()
        );
        assert!(
            evaluate_role_step_responsibility_reminder(role, None, false, "exec_command", 10)
                .is_none()
        );
        for step in [11, 12, 25] {
            let msg =
                evaluate_role_step_responsibility_reminder(role, None, false, "exec_command", step)
                    .expect("expected responsibility reminder after step 10");
            assert!(
                msg.contains(&format!("当前已执行 {step} 步")),
                "missing step count in reminder: {msg}"
            );
            assert!(msg.contains("职责"), "missing role guidance in reminder: {msg}");
        }
        for exempt in ["swarm.spawn", "turn.end", "user.reply", "task.close"] {
            assert!(
                evaluate_role_step_responsibility_reminder(role, None, false, exempt, 15).is_none(),
                "exempt tool `{exempt}` must not emit step reminder"
            );
        }
    }

    assert!(evaluate_role_step_responsibility_reminder(
        ConsoleAgentRole::Implicit,
        Some(SubagentRole::Worker),
        false,
        "exec_command",
        20
    )
    .is_none());
    assert!(evaluate_role_step_responsibility_reminder(
        ConsoleAgentRole::Implicit,
        Some(SubagentRole::Reviewer),
        false,
        "exec_command",
        20
    )
    .is_none());
    assert!(evaluate_role_step_responsibility_reminder(
        ConsoleAgentRole::Explicit,
        None,
        true,
        "exec_command",
        20
    )
    .is_none());
}

#[test]
fn tool_round_execution_footer_reports_slot_time_countdown_and_overage() {
    use ha_operators::fsm::{format_execution_slot_name, format_tool_round_execution_footer};

    assert_eq!(
        format_execution_slot_name("proj-1:explicit", None),
        "proj-1:explicit"
    );
    assert_eq!(
        format_execution_slot_name("proj-1:implicit", Some(SubagentRole::Worker)),
        "proj-1:implicit/worker"
    );

    let local = "2026-12-25T17:44:00-08:00";
    let utc = "2026-12-26T01:44:00Z";

    for role in [
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Ceo,
    ] {
        let slot = format_execution_slot_name("proj-1:orch", None);
        let f3 = format_tool_round_execution_footer(&slot, local, utc, role, None, false, 3);
        assert!(f3.contains("slot=proj-1:orch"), "missing slot: {f3}");
        assert!(f3.contains(local) && f3.contains(utc), "missing time: {f3}");
        assert!(
            f3.contains("本轮已执行 3/10 步，还可原地执行 7 次，之后应改派"),
            "unexpected countdown footer: {f3}"
        );

        let f10 = format_tool_round_execution_footer(&slot, local, utc, role, None, false, 10);
        assert!(
            f10.contains("本轮已执行 10/10 步，原地步数已满，下一步起应改派"),
            "unexpected exact-limit footer: {f10}"
        );

        let f12 = format_tool_round_execution_footer(&slot, local, utc, role, None, false, 12);
        assert!(
            f12.contains("本轮已执行 12/10 步（已超 2 次）"),
            "unexpected overage footer: {f12}"
        );
        assert!(f12.contains("你是"), "missing role guidance on overage: {f12}");
    }

    let worker_slot = format_execution_slot_name("proj-1:implicit", Some(SubagentRole::Worker));
    let fw = format_tool_round_execution_footer(
        &worker_slot,
        local,
        utc,
        ConsoleAgentRole::Implicit,
        Some(SubagentRole::Worker),
        false,
        12,
    );
    assert!(fw.contains("slot=proj-1:implicit/worker"), "missing worker slot: {fw}");
    assert!(fw.contains(local) && fw.contains(utc), "missing time: {fw}");
    assert!(
        fw.contains("本轮已执行 12 步]") && !fw.contains("改派"),
        "leaf worker should not get orchestrator handoff nag: {fw}"
    );

    let explicit_prompt = ha_config::prompt_profile(ConsoleAgentRole::Explicit, None).prompt;
    assert!(
        !explicit_prompt.contains("[执行信息 | slot="),
        "compiled explicit prompt must stay lean and leave runtime execution footer to runtime injection"
    );
}

#[test]
fn worker_mcp_tools_masked_when_disabled_and_implicit_footer_shows_swarm_slots() {
    use ha_operators::fsm::{
        format_swarm_slot_occupancy_tag, format_tool_round_execution_footer_with_slots,
        resolve_turn_tool_policy, TurnToolPolicyInput,
    };

    let disabled = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Worker),
        is_design_agent: false,
        write_scope: &["src".into()],
        is_active_ceo_node: false,
        project_has_inflight_execution: false,
        has_enabled_mcp_servers: false,
    });
    assert!(
        !disabled.tools.iter().any(|t| matches!(t.name.as_str(), "mcp.call" | "mcp.list_tools" | "mcp.list_servers")),
        "MCP tools must be masked when no MCP servers are enabled"
    );

    let enabled = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Worker),
        is_design_agent: false,
        write_scope: &["src".into()],
        is_active_ceo_node: false,
        project_has_inflight_execution: false,
        has_enabled_mcp_servers: true,
    });
    assert!(
        enabled.tools.iter().any(|t| t.name == "mcp.call"),
        "mcp.call must stay exposed when MCP servers are enabled"
    );

    let worker_prompt =
        ha_config::prompt_profile(ConsoleAgentRole::Implicit, Some(SubagentRole::Worker)).prompt;
    assert!(
        worker_prompt.contains("checkpoint.op(action=\"trace\""),
        "compiled worker prompt must mention checkpoint.op(action=\"trace\") for sibling/prior task inspection"
    );

    let full_tag = format_swarm_slot_occupancy_tag(7, 7, 0);
    assert_eq!(full_tag, "swarm槽位=7/7(满槽勿再spawn)");
    let open_tag = format_swarm_slot_occupancy_tag(3, 7, 4);
    assert_eq!(open_tag, "swarm槽位=3/7(余4)");

    let footer = format_tool_round_execution_footer_with_slots(
        "proj-1:implicit",
        "2026-12-25T22:00:00-08:00",
        "2026-12-26T06:00:00Z",
        ConsoleAgentRole::Implicit,
        None,
        false,
        4,
        Some(&full_tag),
    );
    assert!(footer.contains("swarm槽位=7/7(满槽勿再spawn)"), "footer={footer}");
}

#[test]
fn denied_and_unknown_tool_hints_exclude_tool_help_and_suggest_exposed_alternatives() {
    let worker_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Worker),
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: false,
        project_has_inflight_execution: false,
        has_enabled_mcp_servers: false,
    });
    let worker_comm = ToolCall {
        call_id: "w-comm".into(),
        name: "comm.send".into(),
        arguments: BTreeMap::new(),
    };
    let worker_decisions = authorize_turn_tool_calls(&[worker_comm], &worker_policy, &[]);
    let TurnToolAuthDecision::Denied(worker_err) = &worker_decisions[0].1 else {
        panic!("worker comm.send must be denied");
    };
    assert!(worker_err.output.contains("HA-ERR-PERM-001"), "{}", worker_err.output);
    assert!(!worker_err.output.contains("tool.help"), "{}", worker_err.output);
    assert!(
        worker_err.output.contains("escalate.op(action=\"ask_agent\", ...)"),
        "{}",
        worker_err.output
    );

    let explicit_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Explicit,
        subagent_role: None,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: false,
        project_has_inflight_execution: false,
        has_enabled_mcp_servers: false,
    });
    let explicit_unknown = ToolCall {
        call_id: "e-unk".into(),
        name: "totally_nonexistent_tool".into(),
        arguments: BTreeMap::new(),
    };
    let explicit_decisions =
        authorize_turn_tool_calls(&[explicit_unknown], &explicit_policy, &[]);
    let TurnToolAuthDecision::Denied(unk_res) = &explicit_decisions[0].1 else {
        panic!("expected unknown tool denial");
    };
    assert!(unk_res.output.contains("HA-ERR-INPUT-002"), "{}", unk_res.output);
    assert!(!unk_res.output.contains("tool.help"), "{}", unk_res.output);
    assert!(
        unk_res.output.contains("swarm.send") || unk_res.output.contains("escalate.op"),
        "{}",
        unk_res.output
    );
}
