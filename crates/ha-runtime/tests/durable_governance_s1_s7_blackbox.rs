//! Blackbox regression suite for BUG-proj-787818a8-0225 (S1-S7 Durable Multi-Task,
//! Swarm-Board, Unbiased-Memory & Unified Single-Table Action-Parameterized Tool Surface).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, TaskKind, ToolCall};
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
            "durable_gov_s1_s7_{}_{}",
            label,
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn setup_runtime(tmp: &TempRunDir) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(
        "DurableGovSuite",
        tmp.ws_dir.to_str().expect("ws path"),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    (rt, proj_id, explicit_key, implicit_key)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s3_tier1_permission_learning_promotes_and_one_strike_revokes_on_failure() {
    let tmp = TempRunDir::new("s3_perm_learning");
    let (rt, proj_id, explicit_key, _) = setup_runtime(&tmp);
    let outside_dir = tmp.path.join("shared_docs");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let outside_str = outside_dir.to_str().unwrap().to_string();

    let mk_waiting_task = |idx: u32| {
        let t = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Cross-ws ask {idx}"),
                    directive: "Write shared doc".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit_key.clone()),
                    initial_owner: Some(explicit_key.clone()),
                    workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let _ = rt.escalate_task_blocked(
            &t.task_id,
            ha_types::ApprovalKind::Feedback,
            &format!("准备修改外部目录 `{outside_str}`，是否继续？"),
            &explicit_key,
        );
        t.task_id
    };

    let t1 = mk_waiting_task(1);
    rt.resolve_task_approval_decision(
        &t1,
        "approve",
        "human",
        Some("批准本次修改"),
        ha_types::ApprovalChannel::Human,
    )
    .await
    .unwrap();
    assert!(
        rt.active_pre_confirmed_scopes_for_project(&proj_id, chrono::Utc::now().timestamp_millis())
            .is_empty(),
        "Single human approval without remember opt-in must remain candidate (not yet active)"
    );

    let t2 = mk_waiting_task(2);
    rt.resolve_task_approval_decision(
        &t2,
        "approve",
        "human",
        Some("批准第二次"),
        ha_types::ApprovalChannel::Human,
    )
    .await
    .unwrap();
    let active =
        rt.active_pre_confirmed_scopes_for_project(&proj_id, chrono::Utc::now().timestamp_millis());
    assert_eq!(active.len(), 1, "2 consecutive human approvals must promote Tier-1 scope");
    assert_eq!(active[0].1, outside_str);

    // One-strike revocation: closing a task in that project with outcome="failed" immediately revokes.
    let fail_task = rt
        .create_task(
            TaskCreateInput {
                title: "Failing task".into(),
                directive: "Simulate failure".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let close_res = rt
        .handle_kernel_tool(
            &fail_task.task_id,
            &fail_task,
            &explicit_key,
            &ToolCall {
                call_id: "c-fail-close".into(),
                name: "task.close".into(),
                arguments: [
                    ("taskId".into(), json!(fail_task.task_id)),
                    ("outcome".into(), json!("failed")),
                    ("summary".into(), json!("Regression detected")),
                    (
                        "userReply".into(),
                        json!("检测到回归失败，已中止本轮任务并触发一票否决自动撤销本工作区已学习的跨目录豁免。"),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(close_res.ok, "task.close(failed) failed: {}", close_res.output);
    assert!(
        rt.active_pre_confirmed_scopes_for_project(&proj_id, chrono::Utc::now().timestamp_millis())
            .is_empty(),
        "One-strike revocation must clear active learned scopes immediately on project task failure"
    );
    assert!(
        tmp.path
            .join("memory-audit")
            .join("policy-mutations.jsonl")
            .exists(),
        "Policy mutation audit log must record promotion and one-strike revocation"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s4_project_explicit_cannot_pollute_global_user_md_while_ceo_upserts_keyed_rules() {
    let tmp = TempRunDir::new("s4_habits_scope");
    let (rt, proj_id, explicit_key, _) = setup_runtime(&tmp);

    let explicit_task = rt
        .create_task(
            TaskCreateInput {
                title: "Explicit habit test".into(),
                directive: "Save project rule".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some("user".into()),
                agent_key: Some(explicit_key.clone()),
                initial_owner: Some(explicit_key.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let explicit_save = rt
        .handle_kernel_tool(
            &explicit_task.task_id,
            &explicit_task,
            &explicit_key,
            &ToolCall {
                call_id: "c-exp-habit".into(),
                name: "user.habits_save".into(),
                arguments: [
                    ("target".into(), json!("user")),
                    ("content".into(), json!("- Project-local preference leaked globally")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(
        !explicit_save.ok,
        "Project `<projectId>:explicit` must be forbidden from writing global USER.md/memory.md: {}",
        explicit_save.output
    );

    let ceo_task = rt
        .create_task(
            TaskCreateInput {
                title: "CEO habit upsert".into(),
                directive: "Save global user habit".into(),
                creator_id: Some("user".into()),
                agent_key: Some("global:ceo".into()),
                initial_owner: Some("global:ceo".into()),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let ceo_save_v1 = rt
        .handle_kernel_tool(
            &ceo_task.task_id,
            &ceo_task,
            "global:ceo",
            &ToolCall {
                call_id: "c-ceo-habit-1".into(),
                name: "user.habits_save".into(),
                arguments: [
                    ("target".into(), json!("user")),
                    ("ruleKey".into(), json!("reply-lang")),
                    ("userQuote".into(), json!("Always answer me in concise Chinese")),
                    ("content".into(), json!("Reply to user in concise Chinese v1")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ceo_save_v1.ok, "CEO save v1 failed: {}", ceo_save_v1.output);

    let ceo_save_v2 = rt
        .handle_kernel_tool(
            &ceo_task.task_id,
            &ceo_task,
            "global:ceo",
            &ToolCall {
                call_id: "c-ceo-habit-2".into(),
                name: "user.habits_save".into(),
                arguments: [
                    ("target".into(), json!("user")),
                    ("ruleKey".into(), json!("reply-lang")),
                    ("userQuote".into(), json!("Always answer me in direct Chinese")),
                    ("content".into(), json!("Reply to user in direct Chinese v2")),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(ceo_save_v2.ok, "CEO save v2 failed: {}", ceo_save_v2.output);

    let user_md = std::fs::read_to_string(tmp.path.join("memory").join("USER.md")).unwrap();
    assert!(
        !user_md.contains("v1") && user_md.contains("v2"),
        "Keyed ruleKey upsert must supersede v1 instead of blind duplicate tail append: {user_md}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s5_boot_recovery_tombstones_zero_byte_corrupted_orphan_task_dirs_once() {
    let tmp = TempRunDir::new("s5_orphan_tombstone");
    let orphan_dir = tmp.path.join("tasks").join("task-dead0001");
    std::fs::create_dir_all(&orphan_dir).unwrap();
    std::fs::write(orphan_dir.join("journal.jsonl"), b"").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let _rt1 = KernelRuntime::new(cfg.clone(), false);

    assert!(
        !orphan_dir.exists(),
        "0-byte unrebuildable task dir must be moved out of active tasks/ on boot_recover"
    );
    let tomb = tmp
        .path
        .join("archive")
        .join("corrupted-orphans")
        .join("task-dead0001")
        .join("tombstone.json");
    assert!(tomb.exists(), "tombstone.json must exist at {}", tomb.display());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn s6_swarm_spawn_assigns_short_member_aliases_and_routes_closed_peer_mentions_to_leader() {
    let tmp = TempRunDir::new("s6_swarm_board");
    let (rt, proj_id, explicit_key, implicit_key) = setup_runtime(&tmp);

    let lead = rt
        .create_task(
            TaskCreateInput {
                title: "Swarm Lead".into(),
                directive: "Coordinate w1 and w2".into(),
                project_id: Some(proj_id.clone()),
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Work),
                workspace_cwd: Some(tmp.ws_dir.to_str().unwrap().into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.escalate_task_blocked(
        &lead.task_id,
        ha_types::ApprovalKind::Feedback,
        "Hold lead for swarm mention routing fixture",
        &explicit_key,
    )
    .expect("block lead to keep it non-terminal during swarm routing");

    let spawn_res = rt
        .handle_kernel_tool(
            &lead.task_id,
            &lead,
            &implicit_key,
            &ToolCall {
                call_id: "c-spawn".into(),
                name: "swarm.spawn".into(),
                arguments: [
                    ("role".into(), json!("worker")),
                    (
                        "shards".into(),
                        json!([
                            {"title": "Slice A", "directive": "Edit A", "writeScope": ["src/a.rs"]},
                            {"title": "Slice B", "directive": "Edit B", "writeScope": ["src/b.rs"]}
                        ]),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(spawn_res.ok, "swarm.spawn failed: {}", spawn_res.output);

    let board_res = rt
        .handle_kernel_tool(
            &lead.task_id,
            &rt.get_task(&lead.task_id).unwrap().snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "c-board".into(),
                name: "swarm.op".into(),
                arguments: [
                    ("action".into(), json!("board")),
                    ("includeRoster".into(), json!(true)),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(board_res.ok, "swarm.op(board) failed: {}", board_res.output);
    assert!(
        board_res.output.contains("@w1") && board_res.output.contains("@w2"),
        "Swarm board roster & division-of-labor post must expose @w1 and @w2 short aliases: {}",
        board_res.output
    );

    let board_json: serde_json::Value = serde_json::from_str(&board_res.output).unwrap();
    let roster = board_json["roster"].as_array().expect("roster array");
    let w1_tid = roster
        .iter()
        .find(|r| r["alias"] == "@w1")
        .and_then(|r| r["taskId"].as_str())
        .expect("w1 taskId")
        .to_string();
    let w2_tid = roster
        .iter()
        .find(|r| r["alias"] == "@w2")
        .and_then(|r| r["taskId"].as_str())
        .expect("w2 taskId")
        .to_string();

    // Ensure @w1 is terminal (fake provider may finish @w1 immediately), then have @w2 post a
    // progress note mentioning @w1 (plus code-span `@all` and email `dev@company.com`).
    if !rt.get_task(&w1_tid).unwrap().snapshot.status.is_terminal() {
        let close_w1 = rt
            .handle_kernel_tool(
                &lead.task_id,
                &rt.get_task(&lead.task_id).unwrap().snapshot,
                &implicit_key,
                &ToolCall {
                    call_id: "c-close-w1".into(),
                    name: "task.close".into(),
                    arguments: [
                        ("taskId".into(), json!(w1_tid)),
                        ("outcome".into(), json!("succeeded")),
                        ("summary".into(), json!("Slice A finished early")),
                    ]
                    .into_iter()
                    .collect(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(close_w1.ok, "close w1 failed: {}", close_w1.output);
    }

    let post_res = rt
        .handle_kernel_tool(
            &w2_tid,
            &rt.get_task(&w2_tid).unwrap().snapshot,
            &implicit_key,
            &ToolCall {
                call_id: "c-post-w2".into(),
                name: "swarm.op".into(),
                arguments: [
                    ("action".into(), json!("post")),
                    ("kind".into(), json!("note")),
                    (
                        "text".into(),
                        json!("Slice B ready; need @w1 to align types (ignore `@all` in code and dev@company.com)"),
                    ),
                ]
                .into_iter()
                .collect(),
            },
            &[],
        )
        .await
        .unwrap();
    assert!(post_res.ok, "post failed: {}", post_res.output);
    let post_json: serde_json::Value = serde_json::from_str(&post_res.output).unwrap();
    assert_eq!(
        post_json["mentions"],
        json!(["w1"]),
        "Inline code `@all` and email `dev@company.com` must be stripped from mentions: {post_json}"
    );
    assert_eq!(
        post_json["escalatedClosedMentions"][0]["escalatedToLeaderTaskId"],
        json!(lead.task_id),
        "Mentioning closed @w1 must automatically escalate fallback notice to @leader: {post_json} roster={board_json}"
    );
}
