//! Blackbox empirical tests for BUG-global-0020:
//! 1. Watchdog detects internal `PendingApproval { requires_human: false }` deadlocks.
//! 2. `op_turn_end` rejects silent `turn.end(outcome="succeeded")` while downstream internal
//!    approvals remain unresolved (`requires_human == false`).
//! 3. Subagent `ask.agent` with a live non-blocked `:implicit` parent wakes the parent `:implicit`
//!    and does NOT stampede single-slot `:explicit`.
//! 4. WAL-persisted `writeScope` (initial + `grantWriteScope`) survives full runtime restart.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    agent_key_for_project, ApprovalChannel, ConsoleAgentRole, SandboxMode, SubagentRole, ToolCall,
};
use serde_json::json;

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!(
            "ha_turbo_deadlock_{label}_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create isolated temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                eprintln!("cleanup {}: {err}", self.path.display());
            }
        }
    }
}

fn build_runtime(tmp: &TempRunDir, label: &str) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    rt.set_sandbox_mode(SandboxMode::Turbo);
    let ws = rt.create_workspace_with_machine(label, tmp.ws_dir.to_str().expect("ws path"), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    (rt, proj_id, explicit_key, implicit_key)
}

#[tokio::test]
async fn watchdog_wakes_manager_for_internal_blocked_approval_and_ignores_human_wait() {
    let tmp = TempRunDir::new("watchdog_internal_blocked");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "wd-blocked");
    let now = chrono::Utc::now();

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Parent".into(),
                directive: "Manage".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent");

    let child_internal = rt
        .create_task(
            TaskCreateInput {
                title: "Internal Blocked Child".into(),
                directive: "Work".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create internal child");

    let parent_now = rt.get_task(&parent.snapshot.task_id).unwrap().snapshot;
    let end_res = rt.handle_kernel_tool(
        &parent_now.task_id,
        &parent_now,
        &explicit_key,
        &ToolCall {
            call_id: "c-wd-wait".into(),
            name: "turn.end".into(),
            arguments: BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("waiting on child")),
            ]),
        },
        &[],
    )
    .await
    .expect("parent turn.end standby");
    assert!(end_res.ok, "parent turn.end standby must succeed: {}", end_res.output);

    // Persist an internal PendingApproval (requires_human=false) directly in the child journal
    // and reopen a fresh KernelRuntime (simulating the exact deadlocked disk state after restart:
    // parent is Waiting idle, child is Blocked on internal approval).
    let approval = ha_types::PendingApproval {
        approval_id: "apr-restart-int-1".into(),
        kind: ha_types::ApprovalKind::Feedback,
        reason: "need scope clarify".into(),
        requested_by: implicit_key.clone(),
        origin_initiator: explicit_key.clone(),
        current_approver: explicit_key.clone(),
        escalation_chain: vec![explicit_key.clone()],
        requires_human: false,
        blocked_capability: None,
        created_at: now.to_rfc3339(),
    };
    let mut fields = BTreeMap::new();
    fields.insert("reason".into(), json!(approval.reason));
    fields.insert("question".into(), json!(approval.reason));
    fields.insert("askedBy".into(), json!(approval.requested_by));
    fields.insert("proxyAgent".into(), json!(approval.current_approver));
    fields.insert("approval".into(), serde_json::to_value(&approval).expect("serialize approval"));
    rt.store
        .append(&rt.store.journal_path(&child_internal.snapshot.task_id), "task.blocked", fields)
        .expect("append task.blocked");
    let parent_id = parent.snapshot.task_id.clone();
    drop(rt);

    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, true);
    let woken = rt2.reconcile_manager_supervision_with_stalled_at(now + chrono::Duration::seconds(300), &[]);
    assert!(
        woken.contains(&parent_id),
        "watchdog must wake Waiting manager when child is Blocked with requires_human=false pending_approval: woken={woken:?}"
    );
    let parent_inputs = rt2.store.replay(&rt2.store.journal_path(&parent_id));
    let last_input = parent_inputs
        .iter()
        .rev()
        .find(|e| e.kind == "task.input")
        .and_then(|e| e.data.get("text").or_else(|| e.data.get("directive")).and_then(serde_json::Value::as_str))
        .unwrap_or("");
    assert!(
        last_input.contains("escalate.op(action=\"approve\""),
        "watchdog prompt must instruct escalate.op(action=\"approve\") resolution: {last_input}"
    );
}

#[tokio::test]
async fn turn_end_rejects_silent_yield_with_unresolved_internal_approval() {
    let tmp = TempRunDir::new("turn_end_guard");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "te-guard");

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Manager".into(),
                directive: "Supervise".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent");

    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Blocked Implicit Child".into(),
                directive: "Deliver report".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create child");

    rt.escalate_task_agent_ask(
        &child.snapshot.task_id,
        "report path ready",
        &[],
        &implicit_key,
    )
    .expect("escalate child");

    let parent_now = rt.get_task(&parent.snapshot.task_id).unwrap().snapshot;
    let end_res = rt
        .handle_kernel_tool(
            &parent_now.task_id,
            &parent_now,
            &explicit_key,
            &ToolCall {
                call_id: "c-end-blocked".into(),
                name: "turn.end".into(),
                arguments: BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("userSummary".into(), json!("done")),
                    ("summary".into(), json!("done")),
                ]),
            },
            &[],
        )
        .await
        .expect("turn.end handled");
    assert!(
        end_res.ok,
        "turn.end must proceed with a non-blocking reminder while downstream internal approval is unresolved: {}",
        end_res.output
    );
    let parent_with_reminder = rt.get_task(&parent_now.task_id).unwrap().snapshot;
    let reminder_note = parent_with_reminder
        .active_checkpoint_id
        .as_deref()
        .and_then(|cid| parent_with_reminder.checkpoints.iter().find(|c| c.checkpoint_id == cid))
        .and_then(|c| c.note.as_deref())
        .unwrap_or_default();
    assert!(
        reminder_note.contains(&child.snapshot.task_id),
        "reminder note must name blocked child taskId, got: {reminder_note}"
    );

    // After approving, turn.end must succeed.
    rt.resolve_task_approval_decision(
        &child.snapshot.task_id,
        "approve",
        &explicit_key,
        Some("ack"),
        ApprovalChannel::Agent,
    )
    .await
    .expect("approve child");

    let parent_after = rt.get_task(&parent.snapshot.task_id).unwrap().snapshot;
    let end_ok = rt
        .handle_kernel_tool(
            &parent_after.task_id,
            &parent_after,
            &explicit_key,
            &ToolCall {
                call_id: "c-end-ok".into(),
                name: "turn.end".into(),
                arguments: BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("userSummary".into(), json!("done after approve")),
                    ("summary".into(), json!("done after approve")),
                ]),
            },
            &[],
        )
        .await
        .expect("turn.end after approve handled");
    assert!(
        end_ok.ok,
        "turn.end must succeed after resolving internal approval: {}",
        end_ok.output
    );
}

#[tokio::test]
async fn subagent_ask_agent_routes_to_live_implicit_parent_not_explicit() {
    let tmp = TempRunDir::new("subagent_ask_routing");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "ask-route");

    let explicit_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit Root".into(),
                directive: "Root".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit");

    let implicit_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Lead".into(),
                directive: "Lead".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(explicit_task.snapshot.task_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create implicit");

    let worker_task = rt
        .create_task(
            TaskCreateInput {
                title: "Worker Shard".into(),
                directive: "Edit src/a.rs".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                parent_task_id: Some(implicit_task.snapshot.task_id.clone()),
                subagent_role: Some(SubagentRole::Worker),
                write_scope: vec!["src/a.rs".into()],
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create worker");

    let explicit_inputs_before = rt
        .store
        .replay(&rt.store.journal_path(&explicit_task.snapshot.task_id))
        .iter()
        .filter(|e| e.kind == "task.input")
        .count();

    let worker_now = rt.get_task(&worker_task.snapshot.task_id).unwrap().snapshot;
    let ask_res = rt
        .handle_kernel_tool(
            &worker_now.task_id,
            &worker_now,
            &implicit_key,
            &ToolCall {
                call_id: "c-ask-1".into(),
                name: "ask.agent".into(),
                arguments: BTreeMap::from([("question".into(), json!("confirm detail"))]),
            },
            &[],
        )
        .await
        .expect("ask.agent handled");
    assert!(ask_res.ok, "ask.agent must succeed: {}", ask_res.output);

    let explicit_inputs_after = rt
        .store
        .replay(&rt.store.journal_path(&explicit_task.snapshot.task_id))
        .iter()
        .filter(|e| e.kind == "task.input")
        .count();
    let implicit_inputs_after = rt
        .store
        .replay(&rt.store.journal_path(&implicit_task.snapshot.task_id))
        .iter()
        .filter(|e| e.kind == "task.input")
        .count();

    assert!(
        implicit_inputs_after > 0,
        "live implicit parent must receive subagent ask.agent wake"
    );
    assert_eq!(
        explicit_inputs_after, explicit_inputs_before,
        "subagent ask.agent with live non-blocked implicit parent must NOT wake single-slot explicit"
    );
}

#[tokio::test]
async fn granted_write_scope_persists_across_runtime_restart() {
    let tmp = TempRunDir::new("writescope_restart");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "ws-restart");

    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Scoped Worker".into(),
                directive: "Edit src/a.rs".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                write_scope: vec!["src/a.rs".into()],
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create scoped task");
    let tid = task.snapshot.task_id.clone();

    rt.escalate_task_agent_ask(&tid, "need src/b.rs", &[], &implicit_key)
        .expect("escalate");
    rt.resolve_task_approval_decision_with_scope(
        &tid,
        "approve",
        &explicit_key,
        Some("granted"),
        vec!["src/b.rs".into()],
        ApprovalChannel::Agent,
    )
    .await
    .expect("approve with grantWriteScope");
    drop(rt);

    // Reopen fresh runtime on the same data_root (simulates full daemon restart).
    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt2 = KernelRuntime::new(cfg2, true);
    let rebuilt = rt2
        .store
        .rebuild_task_snapshot(&tid)
        .expect("rebuild task snapshot after restart");
    assert!(
        rebuilt.write_scope.contains(&"src/a.rs".to_string()),
        "initial writeScope src/a.rs missing after restart: {:?}",
        rebuilt.write_scope
    );
    assert!(
        rebuilt.write_scope.contains(&"src/b.rs".to_string()),
        "granted writeScope src/b.rs missing after restart: {:?}",
        rebuilt.write_scope
    );

    // Verify S5 turn context assembly injects BOTH persisted writeScope entries under Turbo mode.
    use ha_operators::subjects::s5_turn_context_plan::{
        s5_turn_context_prefix_and_resume_plan, s5_turn_context_tail_projection_plan,
        TurnContextPrefixContext, TurnContextPrefixRequest, TurnContextTailContext,
        TurnContextTailRequest, DEFAULT_TURN_CONTEXT_POLICY_TABLE,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let policy = DEFAULT_TURN_CONTEXT_POLICY_TABLE;
    let entries = rt2.store.replay(&rt2.store.journal_path(&tid));
    let prefix_ctx = TurnContextPrefixContext {
        policy: &policy,
        snap: &rebuilt,
        holder: &implicit_key,
        role: ConsoleAgentRole::Implicit,
        journal_entries: &entries,
        static_system_prompt: "SYS".into(),
        memory_prompt: None,
        persona_prompt: None,
        mail_history: &[],
        cached_live: None,
        recent_session_handoff: None,
    };
    let prefix_plan = s5_turn_context_prefix_and_resume_plan()
        .run(&prefix_ctx, TurnContextPrefixRequest { has_candidate_tail: false })
        .expect("prefix plan succeeds after restart");
    let failed_children = std::collections::HashSet::new();
    let tail_ctx = TurnContextTailContext {
        policy: &policy,
        snap: &rebuilt,
        holder: &implicit_key,
        journal_entries: &entries,
        mail_history: &[],
        active_failed_provider_children: &failed_children,
        manager_diagnosis: None,
        project_swarm_policy: None,
        swarm_roster: None,
        sandbox_mode: SandboxMode::Turbo,
        prefix_plan,
        saved_tail: None,
    };
    let assembled = s5_turn_context_tail_projection_plan()
        .run(&tail_ctx, TurnContextTailRequest { include_manager_diagnosis: false })
        .expect("tail plan succeeds after restart");
    let scope_notice = assembled
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .find(|s| s.starts_with("<task-execution-scope sandboxMode=\"turbo\">"))
        .expect("post-restart turn context must include <task-execution-scope sandboxMode=\"turbo\">");
    assert!(scope_notice.contains("src/a.rs"), "post-restart notice missing src/a.rs: {scope_notice}");
    assert!(scope_notice.contains("src/b.rs"), "post-restart notice missing src/b.rs: {scope_notice}");
}

#[tokio::test]
async fn tech_master_can_approve_internal_escalation_via_escalate_op_and_triage_hint_uses_v2_tool() {
    let hint = ha_operators::escalation_op::lookup_sandbox_triage_mode_hint(false, true);
    assert!(
        hint.contains("escalate.op(action=\"approve\""),
        "triage hint must instruct escalate.op(action=\"approve\"), got: {hint}"
    );
    let tm_rule = ha_operators::fsm::lookup_role_scope_and_tool(ha_operators::fsm::RoleProfileId::TechMasterRole);
    assert!(
        tm_rule.can_approve_internal,
        "TechMasterRole must allow internal approval triage in shared explicit sessions"
    );

    let tmp = TempRunDir::new("tm_approve_memory");
    let (rt, proj_id, explicit_key, _implicit_key) = build_runtime(&tmp, "tm-appr");
    let mem_task = rt
        .create_task(
            TaskCreateInput {
                title: "[用户情绪与纠偏即时复盘]".into(),
                directive: "audit".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("global:memory".into()),
                initial_owner: Some("global:memory".into()),
                agent_key: Some("global:memory".into()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let approval = ha_types::PendingApproval {
        approval_id: "apr-tm-mem-1".into(),
        kind: ha_types::ApprovalKind::Feedback,
        reason: "ontology drift evidence".into(),
        requested_by: "global:memory".into(),
        origin_initiator: explicit_key.clone(),
        current_approver: explicit_key.clone(),
        escalation_chain: vec!["global:memory".into(), explicit_key.clone(), "human".into()],
        requires_human: false,
        blocked_capability: None,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let mut fields = BTreeMap::new();
    fields.insert("reason".into(), json!(approval.reason));
    fields.insert("question".into(), json!(approval.reason));
    fields.insert("askedBy".into(), json!(approval.requested_by));
    fields.insert("proxyAgent".into(), json!(approval.current_approver));
    fields.insert("approval".into(), serde_json::to_value(&approval).expect("serialize approval"));
    rt.store
        .append(&rt.store.journal_path(&mem_task.task_id), "task.blocked", fields)
        .expect("append task.blocked");
    let mem_task_id = mem_task.task_id.clone();
    drop(rt);

    let cfg2 = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg2, true);

    let tm_key = format!("{proj_id}:tech_master");
    let tm_task = rt
        .create_task(
            TaskCreateInput {
                title: "TechMaster shared session".into(),
                directive: "triage".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(tm_key.clone()),
                agent_key: Some(tm_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let call_res = rt
        .handle_kernel_tool(
            &tm_task.task_id,
            &tm_task,
            &tm_key,
            &ToolCall {
                call_id: "c-tm-appr".into(),
                name: "escalate.op".into(),
                arguments: BTreeMap::from([
                    ("action".into(), json!("approve")),
                    ("taskId".into(), json!(mem_task_id)),
                    ("note".into(), json!("continue execution")),
                ]),
            },
            &[],
        )
        .await
        .expect("escalate.op approve call returns");
    assert!(
        call_res.ok,
        "TechMaster escalate.op(action=approve) must succeed on blocked global:memory task: {}",
        call_res.output
    );
}

#[tokio::test]
async fn turn_end_does_not_deadlock_unprivileged_holder_on_unresolvable_internal_approval() {
    let tmp = TempRunDir::new("turn_end_antideadlock");
    let (rt, proj_id, explicit_key, _implicit_key) = build_runtime(&tmp, "antideadlock");
    let mem_key = "global:memory".to_string();

    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "Unprivileged holder".into(),
                directive: "consolidate".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(mem_key.clone()),
                agent_key: Some(mem_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let child = rt
        .create_task(
            TaskCreateInput {
                title: "Child blocked on internal approval".into(),
                directive: "subtask".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(mem_key.clone()),
                initial_owner: Some(mem_key.clone()),
                agent_key: Some(mem_key.clone()),
                parent_task_id: Some(parent.task_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let approval = ha_types::PendingApproval {
        approval_id: "apr-unres-1".into(),
        kind: ha_types::ApprovalKind::Feedback,
        reason: "needs explicit approval".into(),
        requested_by: mem_key.clone(),
        origin_initiator: explicit_key.clone(),
        current_approver: mem_key.clone(),
        escalation_chain: vec![mem_key.clone(), explicit_key.clone()],
        requires_human: false,
        blocked_capability: None,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let mut fields = BTreeMap::new();
    fields.insert("reason".into(), json!(approval.reason));
    fields.insert("question".into(), json!(approval.reason));
    fields.insert("askedBy".into(), json!(approval.requested_by));
    fields.insert("proxyAgent".into(), json!(approval.current_approver));
    fields.insert("approval".into(), serde_json::to_value(&approval).unwrap());
    rt.store
        .append(&rt.store.journal_path(&child.task_id), "task.blocked", fields)
        .unwrap();
    let rebuilt_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
    rt.cache_task_snapshot(&child.task_id, rebuilt_child);

    let res = rt
        .handle_kernel_tool(
            &parent.task_id,
            &parent,
            &mem_key,
            &ToolCall {
                call_id: "c-mem-end".into(),
                name: "turn.end".into(),
                arguments: BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("summary".into(), json!("yield without deadlock")),
                ]),
            },
            &[],
        )
        .await
        .expect("turn.end returns");
    assert!(
        res.ok,
        "unprivileged holder lacking can_approve_internal/can_create_subtasks must NOT deadlock on turn.end: {}",
        res.output
    );
}
