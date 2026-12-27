//! Blackbox regression tests for double-underscore mux alias normalization
//! (BUG-proj-787818a8-0165): `exec__op` / `fs__op` / `swarm__op` must lower to their canonical
//! operator only when the normalized name is a real mux operator, while canonical names,
//! unknown names, role gates, busy-write gates and high-risk gates keep their behavior.

use ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call;
use ha_operators::fsm::{
    authorize_turn_tool_calls, resolve_turn_tool_policy, TurnToolAuthDecision, TurnToolPolicy,
    TurnToolPolicyInput,
};
use ha_operators::tool_ops::vdag_op::lower_high_density_tool_call;
use ha_types::{ConsoleAgentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn call(name: &str, args: Value) -> ToolCall {
    let map: BTreeMap<String, Value> = args
        .as_object()
        .expect("args must be an object")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ToolCall {
        call_id: "call-1".to_string(),
        name: name.to_string(),
        arguments: map,
    }
}

fn policy(role: ConsoleAgentRole, project_has_inflight_execution: bool) -> TurnToolPolicy {
    let scope = vec!["notes/x.md".to_string()];
    resolve_turn_tool_policy(&TurnToolPolicyInput {
        role,
        subagent_role: None,
        is_design_agent: false,
        write_scope: &scope,
        is_active_ceo_node: true,
        project_has_inflight_execution,
        has_enabled_mcp_servers: false,
    })
}

fn denial_output(decision: &TurnToolAuthDecision) -> &str {
    match decision {
        TurnToolAuthDecision::Denied(result) => result.output.as_str(),
        TurnToolAuthDecision::Allowed(c) => panic!("expected denial, got Allowed({})", c.name),
    }
}

#[test]
fn lower_normalizes_double_underscore_aliases() {
    let cases = [
        ("exec__op", json!({"action": "run", "command": "echo hi"}), "exec_command"),
        ("fs__op", json!({"action": "write", "path": "notes/x.md", "content": "x"}), "write_file"),
        ("swarm__op", json!({"action": "list"}), "swarm.list"),
        ("task__op", json!({"action": "plan", "steps": []}), "plan.update"),
        ("checkpoint__op", json!({"action": "save", "title": "t", "conclusion": "c"}), "checkpoint.save"),
        ("checkpoint.op", json!({"action": "rollback", "checkpointId": "c1", "reason": "wrong path", "lessonLearned": "use X", "reclaimChildren": true}), "checkpoint.load"),
        ("ledger__op", json!({"action": "bug_search", "query": "q"}), "bug.search"),
    ];
    for (name, args, canonical) in cases {
        let lowered = lower_high_density_tool_call(&call(name, args))
            .unwrap_or_else(|e| panic!("{name} must lower, got {}", e.output));
        assert_eq!(lowered.name, canonical, "{name} must lower to {canonical}");
    }
    let rollback = lower_high_density_tool_call(&call(
        "checkpoint.op",
        json!({"action": "rollback", "checkpointId": "c1", "reason": "wrong path", "lessonLearned": "use X", "reclaimChildren": true}),
    ))
    .expect("checkpoint.op rollback lowers to checkpoint.load");
    assert_eq!(rollback.arguments.get("checkpointId"), Some(&json!("c1")));
    assert_eq!(rollback.arguments.get("reason"), Some(&json!("wrong path")));
    assert_eq!(rollback.arguments.get("lessonLearned"), Some(&json!("use X")));
    assert_eq!(rollback.arguments.get("reclaimChildren"), Some(&json!(true)));

    let trace = lower_high_density_tool_call(&call(
        "checkpoint.op",
        json!({"action": "trace", "checkpointId": "c1", "keyword": "needle", "seq": 42, "full": true}),
    ))
    .expect("checkpoint.op trace lowers to checkpoint.read");
    assert_eq!(trace.name, "checkpoint.read");
    assert_eq!(trace.arguments.get("includeTrace"), Some(&json!(true)));
    assert_eq!(trace.arguments.get("checkpointId"), Some(&json!("c1")));
    assert_eq!(trace.arguments.get("keyword"), Some(&json!("needle")));
    assert_eq!(trace.arguments.get("seq"), Some(&json!(42)));
    assert_eq!(trace.arguments.get("full"), Some(&json!(true)));
}

#[test]
fn canonical_names_lower_identically_and_unchanged() {
    // (e) canonical `exec.op` path is untouched by alias normalization.
    let canonical = lower_high_density_tool_call(&call(
        "exec.op",
        json!({"action": "run", "command": "echo hi"}),
    ))
    .expect("canonical exec.op lowers");
    assert_eq!(canonical.name, "exec_command");
    assert_eq!(canonical.arguments.get("command"), Some(&json!("echo hi")));

    let remote = lower_high_density_tool_call(&call(
        "exec.op",
        json!({"action": "run", "command": "echo hi", "device": "peer-1"}),
    ))
    .expect("canonical exec.op with device lowers");
    assert_eq!(remote.name, "remote.exec");

    // Non-mux, non-alias names pass through untouched (behavior unchanged).
    let passthrough = lower_high_density_tool_call(&call("read_file", json!({"path": "a"})))
        .expect("plain tool passes through");
    assert_eq!(passthrough.name, "read_file");

    // Authorization of the canonical call is identical to the alias call.
    let p = policy(ConsoleAgentRole::Explicit, false);
    let auth = authorize_turn_tool_calls(&[canonical], &p, &[]);
    match &auth[0].1 {
        TurnToolAuthDecision::Allowed(c) => assert_eq!(c.name, "exec_command"),
        TurnToolAuthDecision::Denied(r) => panic!("canonical exec.op must be allowed: {}", r.output),
    }
}

#[test]
fn authorize_accepts_double_underscore_aliases_after_unwrap() {
    // (a) aliases survive unwrap_meta_tool_call -> authorize_turn_tool_calls without UnknownTool.
    let p = policy(ConsoleAgentRole::Explicit, false);
    let scope = vec!["notes/x.md".to_string()];
    let cases = [
        ("exec__op", json!({"action": "run", "command": "echo hi"}), "exec_command"),
        ("fs__op", json!({"action": "write", "path": "notes/x.md", "content": "x"}), "write_file"),
        ("swarm__op", json!({"action": "list"}), "swarm.list"),
    ];
    for (name, args, canonical) in cases {
        let unwrapped = unwrap_meta_tool_call(&call(name, args))
            .unwrap_or_else(|e| panic!("{name}: {}", e.output));
        assert_eq!(unwrapped.name, canonical);
        let auth = authorize_turn_tool_calls(std::slice::from_ref(&unwrapped), &p, &scope);
        match &auth[0].1 {
            TurnToolAuthDecision::Allowed(c) => assert_eq!(c.name, canonical),
            TurnToolAuthDecision::Denied(r) => panic!("{name} must be allowed: {}", r.output),
        }
    }
}

#[test]
fn unknown_double_underscore_tool_still_reports_original_name() {
    // (b) a truly unknown alias never gets invented into a real tool.
    let raw = call("nonexistent__tool", json!({}));
    let lowered = lower_high_density_tool_call(&raw).expect("unknown names pass through");
    assert_eq!(lowered.name, "nonexistent__tool");
    let unwrapped = unwrap_meta_tool_call(&raw).expect("unwrap passes through");
    assert_eq!(unwrapped.name, "nonexistent__tool");

    let p = policy(ConsoleAgentRole::Explicit, false);
    let auth = authorize_turn_tool_calls(&[lowered], &p, &[]);
    let out = denial_output(&auth[0].1);
    assert!(out.contains("未找到工具"), "must be UnknownTool: {out}");
    assert!(out.contains("nonexistent__tool"), "must keep original name: {out}");
}

#[test]
fn normalized_alias_respects_role_whitelist() {
    // (c) normalization never bypasses the role gate: Memory cannot call exec_command.
    let p = policy(ConsoleAgentRole::Memory, false);
    let lowered = lower_high_density_tool_call(&call(
        "exec__op",
        json!({"action": "run", "command": "echo hi"}),
    ))
    .expect("lowers before role gate");
    assert_eq!(lowered.name, "exec_command");
    let auth = authorize_turn_tool_calls(&[lowered], &p, &[]);
    let out = denial_output(&auth[0].1);
    assert!(out.contains("HA-ERR-PERM-001"), "must be RoleToolNotAllowed: {out}");
    assert!(!out.contains("未找到工具"), "must not be UnknownTool: {out}");
}

#[test]
fn normalized_alias_still_hits_busy_write_and_high_risk_gates() {
    // (d) busy-write gate (Explicit with in-flight background execution) still blocks writes.
    let busy = policy(ConsoleAgentRole::Explicit, true);
    let lowered = lower_high_density_tool_call(&call(
        "fs__op",
        json!({"action": "write", "path": "notes/x.md", "content": "x"}),
    ))
    .expect("lowers");
    assert_eq!(lowered.name, "write_file");
    let scope = vec!["notes/x.md".to_string()];
    let auth = authorize_turn_tool_calls(&[lowered], &busy, &scope);
    let out = denial_output(&auth[0].1);
    assert!(out.contains("并发路由门控拒绝"), "busy gate must fire: {out}");

    // High-risk surface gate (Explicit idle editing a storage/chip path) still blocks writes.
    let idle = policy(ConsoleAgentRole::Explicit, false);
    let high_risk = "crates/ha-store/src/lib.rs".to_string();
    let lowered = lower_high_density_tool_call(&call(
        "fs__op",
        json!({"action": "write", "path": high_risk, "content": "x"}),
    ))
    .expect("lowers");
    let auth = authorize_turn_tool_calls(&[lowered], &idle, &[high_risk]);
    let out = denial_output(&auth[0].1);
    assert!(out.contains("高风险面直改门控拒绝"), "high-risk gate must fire: {out}");
}
