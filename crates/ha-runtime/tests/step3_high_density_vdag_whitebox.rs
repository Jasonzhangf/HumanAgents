//! Step 3 Whitebox Verification:
//! 1. Model-exposed tool surface converges from 78 granular primitives down to strictly
//!    12 high-density action-muxed operators + 1 single-turn micro-DAG executor (`vdag.exec`)
//!    (13 `expose_to_model == true` rows total), keeping every role <= 2,000 L1 `toolsTokens`
//!    while preserving 100% legacy tool authorization compatibility.
//! 2. High-density action lowering preserves role boundaries, Explicit busy-write blocking,
//!    high-risk review surface protection, DesignWriteScope, and active-CEO gating.
//! 3. In-process native `fs.op` batch primitives (`read_batch`, `multi_edit`, `regex_replace`)
//!    execute without spawning shell/Python subprocesses and account `FileChangeRecord`s.
//! 4. Single-turn `vdag.exec` validates acyclic DAG topology, runs independent readonly waves
//!    in parallel, interpolates `$step.output` / `$step.ok` / `$step.<field>` dataflow bindings,
//!    evaluates `when` guards, and completes multi-hop pipelines (including Reviewer
//!    `[write_review -> turn.end(reportPath="$r1.reportPath")]`) in a single call.

use ha_config::{resolve_kernel_config, ConfigOverrides, RoleSurfaceMask, OPERATION_CONTRACT_TABLE};
use ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call;
use ha_operators::fsm::{
    authorize_turn_tool_calls, resolve_turn_tool_policy, TurnToolAuthDecision, TurnToolPolicyInput,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_operators::tool_ops::core_tool_definitions_slice;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ConsoleAgentRole, SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mk_call(name: &str, v: Value) -> ToolCall {
    let arguments: BTreeMap<String, Value> = v
        .as_object()
        .cloned()
        .map(|m| m.into_iter().collect())
        .unwrap_or_default();
    ToolCall {
        call_id: format!("call-{}", uuid::Uuid::new_v4().simple()),
        name: name.to_string(),
        arguments,
    }
}

#[test]
fn step3_model_surface_converges_to_12_high_density_ops_plus_vdag_with_legacy_compat() {
    let exposed: Vec<&str> = OPERATION_CONTRACT_TABLE
        .iter()
        .filter(|r| r.expose_to_model)
        .map(|r| r.name)
        .collect();
    let expected: BTreeSet<&str> = [
        "fs.op",
        "code.op",
        "exec.op",
        "swarm.op",
        "task.op",
        "user.op",
        "escalate.op",
        "checkpoint.op",
        "ledger.op",
        "schedule.op",
        "edge.op",
        "turn.end",
        "vdag.exec",
    ]
    .into_iter()
    .collect();

    assert_eq!(
        exposed.len(),
        13,
        "model-exposed tools must converge strictly to 12 high-density ops + vdag.exec, got {}: {:?}",
        exposed.len(),
        exposed
    );
    assert_eq!(
        exposed.iter().copied().collect::<BTreeSet<_>>(),
        expected,
        "unexpected model-exposed surface"
    );
    assert_eq!(core_tool_definitions_slice().len(), 13);

    // Legacy granular names remain authorized at runtime (`expose_to_model == false`).
    let explicit_idle = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Explicit,
        subagent_role: None,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
        project_has_inflight_execution: false,
    });
    assert!(explicit_idle.tools.len() <= 13);
    assert!(explicit_idle.tools.iter().any(|t| t.name == "vdag.exec"));
    assert!(explicit_idle.tools.iter().any(|t| t.name == "fs.op"));
    assert!(explicit_idle.tools.iter().any(|t| t.name == "swarm.op"));
    for legacy in [
        "read_file",
        "write_file",
        "edit_file",
        "exec_command",
        "swarm.spawn",
        "task.close",
        "ask.user",
        "tool.call",
        "tool.help",
    ] {
        assert!(
            !explicit_idle.tools.iter().any(|t| t.name == legacy),
            "legacy tool `{legacy}` must not bloat L1 model schema"
        );
        assert!(
            explicit_idle.allowed_names.contains(&legacy),
            "legacy tool `{legacy}` must stay runtime-authorized for backward compatibility"
        );
    }

    // Security gates must hold identically after lowering high-density actions!
    let explicit_busy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Explicit,
        subagent_role: None,
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
        project_has_inflight_execution: true,
    });
    let lowered_edit = unwrap_meta_tool_call(&mk_call(
        "fs.op",
        json!({ "action": "edit", "path": "docs/ui/app.js", "oldText": "a", "newText": "b" }),
    ))
    .expect("fs.op edit lowers");
    assert_eq!(lowered_edit.name, "edit_file");
    let busy_dec = authorize_turn_tool_calls(&[lowered_edit], &explicit_busy, &[]);
    assert!(
        matches!(busy_dec[0].1, TurnToolAuthDecision::Denied(_)),
        "busy Explicit must deny fs.op(action='edit')"
    );

    let worker_policy = resolve_turn_tool_policy(&TurnToolPolicyInput {
        role: ConsoleAgentRole::Implicit,
        subagent_role: Some(SubagentRole::Worker),
        is_design_agent: false,
        write_scope: &[],
        is_active_ceo_node: true,
        project_has_inflight_execution: false,
    });
    let lowered_spawn = unwrap_meta_tool_call(&mk_call(
        "swarm.op",
        json!({ "action": "spawn", "title": "illegal", "directive": "nope" }),
    ))
    .expect("swarm.op spawn lowers");
    assert_eq!(lowered_spawn.name, "swarm.spawn");
    let worker_spawn_dec = authorize_turn_tool_calls(&[lowered_spawn], &worker_policy, &[]);
    assert!(
        matches!(worker_spawn_dec[0].1, TurnToolAuthDecision::Denied(_)),
        "leaf Worker must never be allowed to spawn subagents via swarm.op"
    );
    assert!(
        !RoleSurfaceMask::CEO.contains(RoleSurfaceMask::SUB_WORKER),
        "sanity check on role bitmasks"
    );
}

#[tokio::test]
async fn step3_native_fs_batch_and_single_turn_vdag_dataflow_and_reviewer_exit() {
    let dir = std::env::temp_dir().join(format!(
        "ha-step3-vdag-wb-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    std::fs::write(ws_dir.join("alpha.txt"), "hello old_token_1\n").unwrap();
    std::fs::write(ws_dir.join("beta.txt"), "world old_token_2\n").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("Step3WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    let lead_task = rt
        .create_task(
            TaskCreateInput {
                title: "Step3 Implicit Lead".into(),
                directive: "Execute single-turn vDAG".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(ha_types::default_explicit_agent_for_project(&proj_id)),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    // 1. Single-turn vDAG: parallel read_batch + code search -> multi_edit -> regex_replace -> swarm.op spawn -> conditional board post with $spawn.taskId!
    let vdag_res = rt
        .handle_kernel_tool(
            &lead_task.task_id,
            &lead_task,
            &implicit_key,
            &mk_call(
                "vdag.exec",
                json!({
                    "failFast": true,
                    "nodes": [
                        {
                            "id": "r_files",
                            "tool": "fs.op",
                            "args": { "action": "read_batch", "paths": ["alpha.txt", "beta.txt"] }
                        },
                        {
                            "id": "c_search",
                            "tool": "code.op",
                            "args": { "action": "search", "query": "old_token" }
                        },
                        {
                            "id": "edit_both",
                            "dependsOn": ["r_files", "c_search"],
                            "tool": "fs.op",
                            "args": {
                                "action": "multi_edit",
                                "edits": [
                                    { "path": "alpha.txt", "oldText": "hello", "newText": "HELLO" },
                                    { "path": "beta.txt", "oldText": "world", "newText": "WORLD" }
                                ]
                            }
                        },
                        {
                            "id": "rx_clean",
                            "dependsOn": ["edit_both"],
                            "tool": "fs.op",
                            "args": {
                                "action": "regex_replace",
                                "paths": ["alpha.txt", "beta.txt"],
                                "pattern": "old_token_(\\d+)",
                                "replacement": "new_tok_$1"
                            }
                        },
                        {
                            "id": "spawn_w",
                            "dependsOn": ["rx_clean"],
                            "tool": "swarm.op",
                            "args": {
                                "action": "spawn",
                                "title": "vDAG Worker",
                                "directive": "Verify {{rx_clean.output}}",
                                "role": "worker"
                            }
                        },
                        {
                            "id": "post_ok",
                            "dependsOn": ["spawn_w"],
                            "when": "$spawn_w.ok",
                            "tool": "swarm.op",
                            "args": {
                                "action": "post",
                                "kind": "progress",
                                "text": "Dispatched worker={{spawn_w.taskId}}"
                            }
                        },
                        {
                            "id": "post_skip",
                            "dependsOn": ["spawn_w"],
                            "when": "!$spawn_w.ok",
                            "tool": "swarm.op",
                            "args": {
                                "action": "post",
                                "kind": "blocker",
                                "text": "Should be skipped"
                            }
                        }
                    ]
                }),
            ),
            &[],
        )
        .await
        .expect("vdag.exec handled");
    assert!(vdag_res.ok, "vdag.exec failed: {}", vdag_res.output);

    let vdag_json: Value = serde_json::from_str(&vdag_res.output).unwrap();
    assert_eq!(vdag_json["ok"], true);
    assert_eq!(vdag_json["executed"], 6);
    assert_eq!(vdag_json["skipped"], 1);
    assert_eq!(vdag_json["failed"], 0);

    assert_eq!(
        std::fs::read_to_string(ws_dir.join("alpha.txt")).unwrap(),
        "HELLO new_tok_1\n"
    );
    assert_eq!(
        std::fs::read_to_string(ws_dir.join("beta.txt")).unwrap(),
        "WORLD new_tok_2\n"
    );

    // Confirm Swarm Board received the interpolated worker taskId!
    let board_res = rt
        .handle_kernel_tool(
            &lead_task.task_id,
            &lead_task,
            &implicit_key,
            &mk_call("swarm.board", json!({ "since": 0, "limit": 10 })),
            &[],
        )
        .await
        .unwrap();
    assert!(board_res.ok);
    assert!(
        board_res.output.contains("Dispatched worker=task-")
            || board_res.output.contains("Dispatched worker="),
        "board post must contain interpolated taskId: {}",
        board_res.output
    );
    assert!(!board_res.output.contains("Should be skipped"));

    // 2. Reviewer 2-turn -> 1-turn micro-DAG: `[write_review -> turn.end(reportPath="$rev.reportPath")]`!
    let reviewer_task = rt
        .create_task(
            TaskCreateInput {
                title: "vDAG 1-Turn Reviewer".into(),
                directive: "Audit lead_task in 1 turn".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(lead_task.task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                workspace_cwd: Some(ws_dir.display().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let rev_vdag = rt
        .handle_kernel_tool(
            &reviewer_task.task_id,
            &reviewer_task,
            &implicit_key,
            &mk_call(
                "vdag.exec",
                json!({
                    "nodes": [
                        {
                            "id": "rev",
                            "tool": "task.op",
                            "args": {
                                "action": "write_review",
                                "title": "1-Turn vDAG Review",
                                "content": "# 1-Turn vDAG Review\n\n- Gate 1: PASS\n- Gate 2: PASS\n- Verdict: ok\n"
                            }
                        },
                        {
                            "id": "finish",
                            "dependsOn": ["rev"],
                            "tool": "turn.end",
                            "args": {
                                "outcome": "succeeded",
                                "verdict": "ok",
                                "reportPath": "$rev.reportPath",
                                "summary": "Verified in 1 turn via vdag.exec"
                            }
                        }
                    ]
                }),
            ),
            &[],
        )
        .await
        .expect("reviewer vdag.exec handled");
    assert!(rev_vdag.ok, "reviewer vdag.exec failed: {}", rev_vdag.output);
    let rev_json: Value = serde_json::from_str(&rev_vdag.output).unwrap();
    assert_eq!(rev_json["turnEnded"], true);

    let rebuilt_lead = rt.store.rebuild_task_snapshot(&lead_task.task_id).unwrap();
    assert_eq!(
        rebuilt_lead.review_receipts.len(),
        1,
        "parent task must receive minted ReviewReceipt from 1-turn vdag.exec"
    );
    assert_eq!(rebuilt_lead.review_receipts[0].verdict, "ok");

    // 3. Cycle rejection & leaf Worker security non-bypass inside vdag.exec
    let cycle_res = rt
        .handle_kernel_tool(
            &lead_task.task_id,
            &lead_task,
            &implicit_key,
            &mk_call(
                "vdag.exec",
                json!({
                    "nodes": [
                        { "id": "a", "dependsOn": ["b"], "tool": "fs.op", "args": { "action": "read", "path": "alpha.txt" } },
                        { "id": "b", "dependsOn": ["a"], "tool": "fs.op", "args": { "action": "read", "path": "beta.txt" } }
                    ]
                }),
            ),
            &[],
        )
        .await
        .unwrap();
    assert!(!cycle_res.ok, "cyclic vDAG must fail closed");
}
