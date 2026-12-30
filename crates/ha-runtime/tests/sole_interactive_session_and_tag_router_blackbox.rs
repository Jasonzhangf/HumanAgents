//! End-to-end blackbox verification for:
//! 1. Sole Interactive Session & Inbound Delivery Convergence (`<projectId>:explicit` -> `"main"`).
//! 2. Concurrent Multi-Task Auto-Tagging (`goal:A`, `goal:B`, ...) & Scoped Target Routing.

use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{ConsoleAgentRole, InteractiveMode, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-sole-sess-tag-router-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

fn to_args(v: Value) -> BTreeMap<String, Value> {
    v.as_object()
        .cloned()
        .expect("object args")
        .into_iter()
        .collect()
}

#[tokio::test]
async fn all_inbound_deliveries_converge_to_sole_explicit_main_session_without_extra_sessions() {
    let (rt, dir) = make_temp_runtime("convergence");
    let repo_a = dir.join("alpha");
    let repo_b = dir.join("beta");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();
    let ws_a = rt.create_workspace_with_machine("Alpha", repo_a.to_str().unwrap(), None, None);
    let ws_b = rt.create_workspace_with_machine("Beta", repo_b.to_str().unwrap(), None, None);
    let proj_a = ws_a.projects[0].id.clone();
    let proj_b = ws_b.projects[0].id.clone();
    let exp_a = format!("{proj_a}:explicit");
    let imp_a = format!("{proj_a}:implicit");
    let exp_b = format!("{proj_b}:explicit");

    // Pre-seed dirty historical chat-sessions.json with a stale explicit sub-session and an implicit entry,
    // then reload KernelRuntime + run boot_recovery() so ChatSessionStore loads and self-heals it.
    let sessions_dir = dir.join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let main_key = format!("{exp_a}#main");
    let stale_key = format!("{exp_a}#sess-0b033bd9");
    let imp_key = format!("{imp_a}#main");
    std::fs::write(
        sessions_dir.join("chat-sessions.json"),
        serde_json::to_string_pretty(&json!({
            "sessions": {
                main_key: {
                    "sessionId": "main",
                    "agentKey": exp_a,
                    "projectId": proj_a,
                    "role": "explicit",
                    "title": "主会话",
                    "createdAt": "2026-12-29T00:00:00Z",
                    "updatedAt": "2026-12-29T00:00:00Z",
                    "messageCount": 1,
                    "archived": false,
                    "isMain": true,
                    "isSubSession": false
                },
                stale_key: {
                    "sessionId": "sess-0b033bd9",
                    "agentKey": exp_a,
                    "projectId": proj_a,
                    "role": "explicit",
                    "title": "Stale Sub Session",
                    "createdAt": "2026-12-29T01:00:00Z",
                    "updatedAt": "2026-12-29T01:00:00Z",
                    "messageCount": 2,
                    "archived": false,
                    "isMain": false,
                    "isSubSession": true
                },
                imp_key: {
                    "sessionId": "main",
                    "agentKey": imp_a,
                    "projectId": proj_a,
                    "role": "implicit",
                    "title": "主会话",
                    "createdAt": "2026-12-29T01:00:00Z",
                    "updatedAt": "2026-12-29T01:00:00Z",
                    "messageCount": 1,
                    "archived": false,
                    "isMain": true,
                    "isSubSession": false
                }
            },
            "lastActiveByAgent": {
                exp_a.clone(): "sess-0b033bd9"
            },
            "externalIngressByAgent": {
                exp_a.clone(): "sess-0b033bd9"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    drop(rt);
    let reloaded_cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(reloaded_cfg, false);

    // 1. Dirty chat-sessions.json self-heals to the single active pointer session (sess-0b033bd9).
    let active_sid = "sess-0b033bd9";
    assert_eq!(
        rt.resolve_effective_session_id(&exp_a, Some(active_sid)),
        active_sid
    );
    let active_exp_sessions = rt.list_sessions_json_for_agent(&exp_a, false, None);
    assert_eq!(active_exp_sessions.len(), 1);
    assert_eq!(active_exp_sessions[0]["sessionId"], json!(active_sid));

    // 2. Seed ONLY a TechMaster-mode root task in exp_a's sole "main" session, and verify
    //    external CEO ticket.create + peer comm.send reuse it WITHOUT overwriting TechMaster mode
    //    or creating extra sessions!
    let tm_root = rt
        .create_task(
            TaskCreateInput {
                title: "Interactive TechMaster Root".into(),
                directive: "Active TechMaster session".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_a.clone()),
                agent_key: Some(exp_a.clone()),
                session_id: Some("main".into()),
                interactive_mode: Some(InteractiveMode::TechMaster),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create tech_master-mode explicit root");
    let root_tid = tm_root.snapshot.task_id.clone();

    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "CEO Router".into(),
                directive: "Dispatch cross-project work".into(),
                project_id: Some("global".into()),
                creator_id: Some("user".into()),
                initial_owner: Some("global:ceo".into()),
                agent_key: Some("global:ceo".into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create ceo task");

    let tkt_out = rt
        .handle_kernel_tool(
            &ceo_task.snapshot.task_id,
            &ceo_task.snapshot,
            "global:ceo",
            &ToolCall {
                call_id: "ceo-tkt-1".into(),
                name: "ticket.create".into(),
                arguments: to_args(json!({
                    "projectId": proj_a,
                    "title": "Audit transport framing",
                    "kind": "discussion",
                    "description": "Verify framing invariants and report back",
                    "tags": ["transport", "framing"],
                })),
            },
            &[],
        )
        .await
        .expect("ceo ticket.create");
    assert!(tkt_out.ok, "ticket.create failed: {}", tkt_out.output);
    let tkt_json: Value = serde_json::from_str(&tkt_out.output).unwrap();
    assert_eq!(
        tkt_json["goalId"],
        json!("goal:A"),
        "CEO ticket.create must auto-mint goal:A in CEO portfolio"
    );
    let tkt_id = tkt_json["ticket"]["ticketId"]
        .as_str()
        .expect("created ticketId");
    let exp_a_root_tasks: Vec<_> = rt
        .list_tasks_for_agent(Some(&exp_a))
        .into_iter()
        .filter(|t| t.snapshot.agent_key.as_deref() == Some(exp_a.as_str()))
        .collect();
    assert_eq!(
        exp_a_root_tasks.len(),
        2,
        "CEO ticket delivery must create a fresh tagged root in the active session alongside the existing root"
    );
    let ticket_task = exp_a_root_tasks
        .iter()
        .find(|t| t.snapshot.task_id != root_tid)
        .expect("ticket delivery created a new root task");
    assert_eq!(
        ticket_task.snapshot.session_id.as_deref(),
        Some(active_sid),
        "new ticket root must enter the single active session"
    );
    assert!(
        rt.store
            .replay(&rt.store.journal_path(&ticket_task.snapshot.task_id))
            .iter()
            .any(|e| format!("{:?}", e.data).contains(tkt_id)),
        "new ticket root task journal must receive ticket wakeup {tkt_id}"
    );
    assert_eq!(
        rt.get_task(&root_tid).unwrap().snapshot.interactive_mode,
        Some(InteractiveMode::TechMaster),
        "external ticket delivery must NOT overwrite user's TechMaster mode back to None"
    );

    // 3. Peer project comm.send also converges to the exact same "main" root task.
    let peer_task = rt
        .create_task(
            TaskCreateInput {
                title: "Peer Explicit".into(),
                directive: "Send sync".into(),
                project_id: Some(proj_b.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_b.clone()),
                agent_key: Some(exp_b.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("peer task");
    let comm_out = rt
        .handle_kernel_tool(
            &peer_task.snapshot.task_id,
            &peer_task.snapshot,
            &exp_b,
            &ToolCall {
                call_id: "peer-cm-1".into(),
                name: "comm.send".into(),
                arguments: to_args(json!({
                    "toAgentKey": exp_a,
                    "subject": "API Sync",
                    "message": "Schema v2 is live",
                    "wake": true,
                })),
            },
            &[],
        )
        .await
        .expect("peer comm.send");
    assert!(comm_out.ok, "comm.send failed: {}", comm_out.output);
    let comm_json: Value = serde_json::from_str(&comm_out.output).unwrap();
    assert_eq!(comm_json["targetSessionId"], json!(active_sid));
    let comm_task_id = comm_json["wokenTaskId"]
        .as_str()
        .expect("comm.send wakes a fresh task");
    assert_ne!(comm_task_id, root_tid, "comm.send must not merge into an existing root");
    assert_ne!(comm_task_id, ticket_task.snapshot.task_id, "comm.send must create its own tagged root");
    let comm_task = rt.get_task(comm_task_id).expect("comm task exists").snapshot;
    assert_eq!(comm_task.session_id.as_deref(), Some(active_sid));
    assert_eq!(
        rt.get_task(&root_tid).unwrap().snapshot.interactive_mode,
        Some(InteractiveMode::TechMaster),
        "external comm.send must NOT overwrite user's TechMaster mode back to None"
    );

    // 4. Background :implicit task creation & chat emission must NEVER pollute user-facing session lists.
    let _imp_task = rt
        .create_task(
            TaskCreateInput {
                title: "Implicit Background Execution".into(),
                directive: "Execute slice".into(),
                project_id: Some(proj_a.clone()),
                creator_id: Some(exp_a.clone()),
                initial_owner: Some(imp_a.clone()),
                agent_key: Some(imp_a.clone()),
                session_id: Some("tkt-ceo-0046".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("implicit task");

    let bulk_scope = rt.list_sessions_json_for_scope(None, None, true, Some(50));
    let by_agent = bulk_scope["byAgent"].as_object().expect("byAgent map");
    assert!(
        !by_agent.keys().any(|k| k.ends_with(":implicit")),
        ":implicit agents must never appear in user-facing session lists: {bulk_scope}"
    );
    let exp_active_after = rt.list_sessions_json_for_agent(&exp_a, false, None);
    assert_eq!(
        exp_active_after.len(),
        1,
        "proj_a:explicit must still have strictly ONE active session ('{active_sid}'): {exp_active_after:?}"
    );
    assert_eq!(exp_active_after[0]["sessionId"], json!(active_sid));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn concurrent_tasks_auto_tag_goals_and_project_into_inflight_router_context() {
    let (rt, dir) = make_temp_runtime("tag-router");
    let repo = dir.join("workspace");
    std::fs::create_dir_all(&repo).unwrap();
    let ws = rt.create_workspace_with_machine("Workspace", repo.to_str().unwrap(), None, None);
    let pid = ws.projects[0].id.clone();
    let exp_key = format!("{pid}:explicit");
    rt.update_project_with_automation(
        &pid,
        ha_runtime::ProjectAutomationPatch {
            high_concurrency: Some(true),
            max_concurrency: Some(6),
            ..Default::default()
        },
    )
    .expect("enable project high_concurrency");

    let root = rt
        .create_task(
            TaskCreateInput {
                title: "项目唯一交互路由会话".into(),
                directive: "统筹并路由多任务并行需求".into(),
                project_id: Some(pid.clone()),
                creator_id: Some("user".into()),
                initial_owner: Some(exp_key.clone()),
                agent_key: Some(exp_key.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create explicit root");
    let root_id = root.snapshot.task_id.clone();

    // 1. Dispatch Task 1 without explicit goalId -> auto-mints goal:A with tags=["auth", "oauth"].
    let root_snap1 = rt.get_task(&root_id).unwrap().snapshot;
    let spawn_a = rt
        .handle_kernel_tool(
            &root_id,
            &root_snap1,
            &exp_key,
            &ToolCall {
                call_id: "sp-a".into(),
                name: "swarm.spawn".into(),
                arguments: to_args(json!({
                    "title": "重构 OAuth 登录刷新链路",
                    "directive": "Refactor OAuth token refresh and add regression tests",
                    "tags": ["auth", "oauth"],
                })),
            },
            &[],
        )
        .await
        .expect("spawn task A");
    assert!(spawn_a.ok, "spawn A failed: {}", spawn_a.output);
    let parsed_a: Value = serde_json::from_str(&spawn_a.output).unwrap();
    assert_eq!(parsed_a["goalId"], json!("goal:A"));
    assert_eq!(parsed_a["tags"], json!(["auth", "oauth"]));
    let task_a_id = parsed_a["taskId"]
        .as_str()
        .or_else(|| parsed_a["snapshot"]["taskId"].as_str())
        .expect("task A id")
        .to_string();

    // 2. Dispatch Task 2 concurrently without explicit goalId -> auto-mints goal:B with tags=["billing", "retry"].
    let root_snap2 = rt.get_task(&root_id).unwrap().snapshot;
    let spawn_b = rt
        .handle_kernel_tool(
            &root_id,
            &root_snap2,
            &exp_key,
            &ToolCall {
                call_id: "sp-b".into(),
                name: "swarm.spawn".into(),
                arguments: to_args(json!({
                    "title": "修复账单网关超时幂等重试",
                    "directive": "Fix billing gateway timeout idempotency retry",
                    "tags": ["billing", "retry"],
                })),
            },
            &[],
        )
        .await
        .expect("spawn task B");
    assert!(spawn_b.ok, "spawn B failed: {}", spawn_b.output);
    let parsed_b: Value = serde_json::from_str(&spawn_b.output).unwrap();
    assert_eq!(parsed_b["goalId"], json!("goal:B"));
    assert_eq!(parsed_b["tags"], json!(["billing", "retry"]));
    let task_b_id = parsed_b["taskId"]
        .as_str()
        .or_else(|| parsed_b["snapshot"]["taskId"].as_str())
        .expect("task B id")
        .to_string();
    assert_ne!(task_a_id, task_b_id);

    // 3. User sends a new follow-up question targeting the earlier OAuth task (goal:A, NOT the latest goal:B!).
    rt.deliver_followup_input_with_delivery_id(
        &root_id,
        "刚才那个 OAuth 登录刷新还需要兼容 PKCE 模式",
        Vec::new(),
        Some("ev-user-followup-oauth"),
    )
    .await
    .expect("deliver user follow-up");

    let root_proj = rt.get_task(&root_id).unwrap();
    let root_snap3 = root_proj.snapshot.clone();
    let dbg_ctx = rt.debug_context_projection(&exp_key, Some(&root_proj));

    // System prompt guides sole-session multi-task tag routing in concise English.
    assert_eq!(dbg_ctx.role, ConsoleAgentRole::Explicit);
    assert!(
        dbg_ctx
            .system_prompt
            .contains("Sole Interactive Session & Multi-Task Tag Router"),
        "system prompt must carry Sole Interactive Session & Multi-Task Tag Router guidance"
    );

    // Portfolio ledger / buoy links goal:A -> task_a_id and goal:B -> task_b_id.
    let (portfolio_ledger, _buoy, pre_items) =
        ha_operators::goal_patch_op::fold_portfolio_goals(&root_snap3.goal_patches, None);
    assert!(
        pre_items
            .iter()
            .any(|it| it.goal_id == "goal:A" && it.linked_task_ids.contains(&task_a_id)),
        "portfolio ledger must link goal:A to {task_a_id}: {portfolio_ledger:?}"
    );
    assert!(
        pre_items
            .iter()
            .any(|it| it.goal_id == "goal:B" && it.linked_task_ids.contains(&task_b_id)),
        "portfolio ledger must link goal:B to {task_b_id}: {portfolio_ledger:?}"
    );
    let traj_ctx = ha_operators::goal_patch_op::format_goal_trajectory_context(
        &root_snap3.directive,
        &root_snap3.goal_patches,
        &[],
    );

    // <inflight-project-tasks> exposes both tagged tasks so the router unambiguously picks task_a_id!
    let inflight = rt.collect_project_inflight_tasks(&root_id, &pid);
    let inflight_digest =
        ha_operators::fsm::format_coordinator_inflight_tail_digest_with_trajectory(
            ha_operators::fsm::TurnContextInflightProjectionMode::ProjectInflightWithGoalUpdateHint,
            &inflight,
            Some(&traj_ctx),
        )
        .expect("inflight digest");
    assert!(
        inflight_digest.contains("<inflight-project-tasks"),
        "turn context must project <inflight-project-tasks>: {inflight_digest}"
    );
    assert!(
        inflight_digest.contains("[goal:A | tags:auth,oauth | implicit |"),
        "inflight projection must carry [goal:A | tags:auth,oauth | implicit | ...]: {inflight_digest}"
    );
    assert!(
        inflight_digest.contains("[goal:B | tags:billing,retry | implicit |"),
        "inflight projection must carry [goal:B | tags:billing,retry | implicit | ...]: {inflight_digest}"
    );

    // 4. Scoped routing to goal:A updates goal:A and task_a_id without touching sibling goal:B!
    let send_a = rt
        .handle_kernel_tool(
            &root_id,
            &root_snap3,
            &exp_key,
            &ToolCall {
                call_id: "route-a-1".into(),
                name: "swarm.send".into(),
                arguments: to_args(json!({
                    "targetTaskId": task_a_id,
                    "deliveryMode": "queue",
                    "message": "[goal:A] Also support OAuth PKCE code_verifier exchange",
                })),
            },
            &[],
        )
        .await
        .expect("swarm.send to task A");
    assert!(send_a.ok, "swarm.send failed: {}", send_a.output);

    let upd_a = rt
        .handle_kernel_tool(
            &root_id,
            &root_snap3,
            &exp_key,
            &ToolCall {
                call_id: "upd-a-1".into(),
                name: "task.op".into(),
                arguments: to_args(json!({
                    "action": "update_goal",
                    "goalId": "goal:A",
                    "mode": "append",
                    "goal": "Support OAuth PKCE code_verifier exchange",
                })),
            },
            &[],
        )
        .await
        .expect("scoped update_goal on goal:A");
    assert!(upd_a.ok, "scoped update_goal failed: {}", upd_a.output);

    let final_root = rt.get_task(&root_id).unwrap().snapshot;
    let (_, _, folded_items) =
        ha_operators::goal_patch_op::fold_portfolio_goals(&final_root.goal_patches, None);
    assert_eq!(folded_items.len(), 2);
    let item_a = folded_items.iter().find(|it| it.goal_id == "goal:A").unwrap();
    let item_b = folded_items.iter().find(|it| it.goal_id == "goal:B").unwrap();
    assert!(item_a
        .details
        .iter()
        .any(|(_, _, d)| d.contains("OAuth PKCE")));
    assert!(
        item_b.details.is_empty(),
        "sibling goal:B must remain untouched when routing follow-up to goal:A"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
