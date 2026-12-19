//! Blackbox tests for S2 Archive (`Bug` / `Feature`) runtime Subject (`subjects::s2_archive`).
//! Verifies end-to-end creation, dispatch, transition/self-close, reopen resolution clearing,
//! closed re-dispatch rejection, and truthful journal reads through public `KernelRuntime`
//! and `subjects::s2_archive` entrypoints.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::subjects::s2_archive::{
    create_bug_via_chip, dispatch_bug_via_chip, update_bug_via_chip,
};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    BugKind, BugStatus, ByteChangeEvidence, FileChangeRecord, SubagentRole, TaskKind, ToolCall,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn call(name: &str, args: Vec<(&str, serde_json::Value)>) -> ToolCall {
    let arguments: BTreeMap<String, serde_json::Value> =
        args.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    ToolCall { call_id: format!("c-{name}"), name: name.to_string(), arguments }
}

#[tokio::test]
async fn s2_archive_full_lifecycle_through_chips_and_runtime() {
    let dir = std::env::temp_dir().join(format!("ha-s2-archive-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("s2-archive", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    rt.pause_project(&proj_id).await;

    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    // 1. Invalid inputs fail closed before any journal write.
    let blank_err = create_bug_via_chip(
        &rt,
        Some(&proj_id),
        BugKind::Bug,
        "   ",
        "desc",
        None,
        None,
        vec![],
        vec![],
        "user",
    )
    .unwrap_err();
    assert!(blank_err.to_string().contains("title is required"));
    let missing_proj_err = create_bug_via_chip(
        &rt,
        Some("no-such-proj"),
        BugKind::Feature,
        "Valid title",
        "desc",
        None,
        None,
        vec![],
        vec![],
        "user",
    )
    .unwrap_err();
    assert!(missing_proj_err.to_string().contains("目标项目不存在"));
    assert!(rt.list_bugs(Some(&proj_id), None, true).is_empty());

    // 2. Same-title Bug & Feature both create with normalized severity and distinct IDs.
    let bug1 = create_bug_via_chip(
        &rt,
        Some(&proj_id),
        BugKind::Bug,
        "[P0] Same title archive",
        "",
        None,
        Some("user"),
        vec!["s2".into()],
        vec![],
        "user",
    )
    .unwrap();
    let bug2 = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Bug,
            "[P0] Same title archive",
            "second bug",
            Some("P1"),
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let feat1 = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Feature,
            "[P0] Same title archive",
            "same-title feature",
            Some("P2"),
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    assert_ne!(bug1.bug_id, bug2.bug_id);
    assert_eq!(bug1.severity.as_deref(), Some("p0"));
    assert_eq!(bug1.description, "[P0] Same title archive");
    assert!(feat1.bug_id.starts_with("FEAT-"));

    // 3. Dispatch to implicit transitions Bug to InProgress and reuses open task idempotently.
    let first_dispatch = dispatch_bug_via_chip(&rt, &bug1.bug_id, "user", true).unwrap();
    assert_eq!(first_dispatch["reused"], false);
    assert_eq!(first_dispatch["agentKey"], implicit_key);
    let task_id = first_dispatch["taskId"].as_str().unwrap().to_string();

    // Truthful list_bugs preserves InProgress.
    assert_eq!(
        rt.list_bugs(Some(&proj_id), None, false)
            .into_iter()
            .find(|b| b.bug_id == bug1.bug_id)
            .unwrap()
            .status,
        BugStatus::InProgress
    );

    let second_dispatch = dispatch_bug_via_chip(&rt, &bug1.bug_id, "user", true).unwrap();
    assert_eq!(second_dispatch["reused"], true);
    assert_eq!(second_dispatch["taskId"], task_id);

    // 4. Zero-write external-merge closure with explicit resolution succeeds without a fake ReviewReceipt,
    //    whereas unverified local code edits MUST still block close until independent review passes.
    let zero_write_bug = rt
        .create_bug(
            Some(&proj_id),
            BugKind::Bug,
            "Zero-write external merge bug",
            "Already fixed on upstream main",
            Some("p1"),
            None,
            vec!["s2".into()],
            vec![],
            "user",
        )
        .unwrap();
    let zero_write_closed = update_bug_via_chip(
        &rt,
        &zero_write_bug.bug_id,
        Some(BugStatus::Resolved),
        None,
        None,
        Some("already merged externally on origin/main"),
        None,
        false,
        None,
        &explicit_key,
    )
    .unwrap();
    assert_eq!(zero_write_closed.status, BugStatus::Resolved);

    // Record a real Worker edit, verify unreviewed code blocks bug close, then pass Reviewer receipt.
    let worker = rt
        .create_task(
            TaskCreateInput {
                title: "S2 Worker".into(),
                directive: "Edit src/lib.rs".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(task_id.clone()),
                bug_ids: vec![bug1.bug_id.clone()],
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Worker),
                write_scope: vec!["src/lib.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let fc = vec![FileChangeRecord {
        path: "src/lib.rs".into(),
        added: 4,
        removed: 1,
        diff: None,
        byte_evidence: Some(ByteChangeEvidence { changed: true }),
    }];
    let w_end = rt
        .handle_kernel_tool(
            &worker.task_id,
            &worker,
            &implicit_key,
            &call("turn.end", vec![("outcome", json!("succeeded")), ("summary", json!("edited"))]),
            &fc,
        )
        .await
        .unwrap();
    assert!(w_end.ok, "{}", w_end.output);
    let _ = rt.stop_task(&worker.task_id, "worker finished").await;

    let blocked = update_bug_via_chip(
        &rt,
        &bug1.bug_id,
        Some(BugStatus::Resolved),
        None,
        None,
        Some("fix"),
        None,
        false,
        Some(&task_id),
        &explicit_key,
    )
    .unwrap_err();
    assert!(blocked.to_string().contains("verified_delivered"));

    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "S2 Reviewer".into(),
                directive: "Audit src/lib.rs".into(),
                project_id: Some(proj_id.clone()),
                parent_task_id: Some(task_id.clone()),
                creator_id: Some(implicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                subagent_role: Some(SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let rw = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &reviewer,
            &implicit_key,
            &call(
                "review.write_report",
                vec![
                    ("title", json!("S2 Review")),
                    ("content", json!("# S2 Review\n\n- Gate 1 & Gate 2: PASS\n- Verdict: ok\n")),
                ],
            ),
            &[],
        )
        .await
        .unwrap();
    assert!(rw.ok, "{}", rw.output);
    let report_path = serde_json::from_str::<serde_json::Value>(&rw.output).unwrap()["reportPath"]
        .as_str()
        .unwrap()
        .to_string();
    let rev_snap = rt.get_task(&reviewer.task_id).unwrap().snapshot;
    let r_end = rt
        .handle_kernel_tool(
            &reviewer.task_id,
            &rev_snap,
            &implicit_key,
            &call(
                "turn.end",
                vec![
                    ("outcome", json!("succeeded")),
                    ("verdict", json!("ok")),
                    ("reportPath", json!(report_path)),
                    ("summary", json!("ok")),
                ],
            ),
            &[],
        )
        .await
        .unwrap();
    assert!(r_end.ok, "{}", r_end.output);
    let _ = rt.stop_task(&reviewer.task_id, "review finished").await;

    let eng_snap = rt.get_task(&task_id).unwrap().snapshot;
    let eng_end = rt
        .handle_kernel_tool(
            &task_id,
            &eng_snap,
            &implicit_key,
            &call(
                "turn.end",
                vec![
                    ("outcome", json!("succeeded")),
                    ("deliveryOutcome", json!("verified_delivered")),
                    ("summary", json!("verified fix")),
                ],
            ),
            &[],
        )
        .await
        .unwrap();
    assert!(eng_end.ok, "{}", eng_end.output);

    // Another active task on the same Bug STILL blocks close.
    let other_task = rt
        .create_task(
            TaskCreateInput {
                title: "Other active".into(),
                directive: "working".into(),
                project_id: Some(proj_id.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Debug),
                bug_ids: vec![bug1.bug_id.clone()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    rt.escalate_task_blocked(
        &other_task.task_id,
        ha_types::ApprovalKind::Permission,
        "other task still active",
        &implicit_key,
    )
    .unwrap();
    let blocked_other = rt
        .update_bug_with_actor(
            &bug1.bug_id,
            Some(BugStatus::Resolved),
            None,
            None,
            Some("fix"),
            None,
            Some(&task_id),
            &explicit_key,
        )
        .unwrap_err();
    assert!(blocked_other.to_string().contains(&other_task.task_id));

    let _ = rt.stop_task(&other_task.task_id, "other finished").await;
    let resolved = rt
        .update_bug_with_actor(
            &bug1.bug_id,
            Some(BugStatus::Resolved),
            None,
            None,
            Some("verified fix"),
            None,
            Some(&task_id),
            &explicit_key,
        )
        .unwrap();
    assert_eq!(resolved.status, BugStatus::Resolved);
    assert_eq!(resolved.resolution.as_deref(), Some("verified fix"));

    // 5. Re-dispatching resolved Bug fails closed; reopen clears resolution and allows re-dispatch.
    let closed_dispatch_err = dispatch_bug_via_chip(&rt, &bug1.bug_id, "user", false).unwrap_err();
    assert!(closed_dispatch_err.to_string().contains("已关闭/解决"));

    let reopened = update_bug_via_chip(
        &rt,
        &bug1.bug_id,
        Some(BugStatus::Open),
        Some("reopened for follow-up"),
        None,
        Some("stale resolution"),
        None,
        false,
        None,
        "user",
    )
    .unwrap();
    assert_eq!(reopened.status, BugStatus::Reopened);
    assert_eq!(reopened.resolution, None);
    assert_eq!(reopened.reopen_count, 1);

    // 6. Discard without status="closed" fails closed; discard with status="closed" clears resolution.
    let bad_discard = update_bug_via_chip(&rt, &bug2.bug_id, Some(BugStatus::Resolved), None, None, None, None, true, None, "user")
        .unwrap_err();
    assert!(bad_discard.to_string().contains("status=\"closed\""));
    let discarded = ha_runtime::subjects::s2_archive::update_bug_via_chip(&rt, &bug2.bug_id, Some(ha_types::BugStatus::Closed), Some("duplicate"), None, None, None, true, None, "user")
        .unwrap();
    assert_eq!(discarded.status, BugStatus::Closed);
    assert!(discarded.discarded);
    assert_eq!(discarded.resolution, None);
}

#[tokio::test]
async fn zero_write_task_closes_without_fake_review_while_code_edits_stay_gated() {
    let dir = std::env::temp_dir().join(format!("ha-cut2-zero-write-{}", uuid::Uuid::new_v4().simple()));
    let ws_dir = dir.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let _cleanup = RemoveOnDrop(dir.clone());

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("cut2-ws", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
    let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

    // 1) Zero-write Debug task completes cleanly via task.close(outcome="succeeded") with zero ReviewReceipt,
    //    and its linked Bug resolves with explicit external-merge resolution.
    let zero_bug = create_bug_via_chip(
        &rt,
        Some(&proj_id),
        BugKind::Bug,
        "Already fixed upstream bug",
        "Check if upstream fix already landed",
        Some("p2"),
        None,
        vec![],
        vec![],
        "user",
    )
    .unwrap();
    let zero_task = rt
        .create_task(
            TaskCreateInput {
                title: "Verify upstream merge".into(),
                directive: "Confirm zero local edits required".into(),
                project_id: Some(proj_id.clone()),
                bug_ids: vec![zero_bug.bug_id.clone()],
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Debug),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let close_zero = rt
        .handle_kernel_tool(
            &zero_task.task_id,
            &zero_task,
            &explicit_key,
            &call(
                "task.close",
                vec![
                    ("taskId", json!(zero_task.task_id)),
                    ("outcome", json!("succeeded")),
                    // A zero-write delivery still has to state its structured result;
                    // `investigated_only` is the sanctioned outcome without code changes.
                    ("deliveryOutcome", json!("investigated_only")),
                    ("summary", json!("Confirmed already merged on main with zero local writes")),
                ],
            ),
            &[],
        )
        .await
        .unwrap();
    assert!(close_zero.ok, "zero-write task must close without ReviewReceipt: {}", close_zero.output);
    let resolved_zero_bug = update_bug_via_chip(
        &rt,
        &zero_bug.bug_id,
        Some(BugStatus::Resolved),
        None,
        None,
        Some("verified already merged on origin/main"),
        None,
        false,
        None,
        &explicit_key,
    )
    .unwrap();
    assert_eq!(resolved_zero_bug.status, BugStatus::Resolved);

    // 2) A Work task carrying local writeScope edits STILL blocks both task.close and bug.update(Resolved)
    //    until an independent Reviewer issues a ReviewReceipt.
    let code_bug = create_bug_via_chip(
        &rt,
        Some(&proj_id),
        BugKind::Bug,
        "Local code bug",
        "Requires real edit and review",
        Some("p1"),
        None,
        vec![],
        vec![],
        "user",
    )
    .unwrap();
    let code_task = rt
        .create_task(
            TaskCreateInput {
                title: "Edit core module".into(),
                directive: "Modify src/core.rs".into(),
                project_id: Some(proj_id.clone()),
                bug_ids: vec![code_bug.bug_id.clone()],
                creator_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                task_kind: Some(TaskKind::Work),
                write_scope: vec!["src/core.rs".into()],
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;
    let close_code_blocked = rt
        .handle_kernel_tool(
            &code_task.task_id,
            &code_task,
            &explicit_key,
            &call(
                "task.close",
                vec![
                    ("taskId", json!(code_task.task_id)),
                    ("outcome", json!("succeeded")),
                    ("summary", json!("Attempt close without review")),
                ],
            ),
            &[],
        )
        .await
        .unwrap();
    assert!(
        !close_code_blocked.ok,
        "code-scoped task without ReviewReceipt MUST stay blocked: {}",
        close_code_blocked.output
    );
    let close_bug_blocked = update_bug_via_chip(
        &rt,
        &code_bug.bug_id,
        Some(BugStatus::Resolved),
        None,
        None,
        Some("fix"),
        None,
        false,
        Some(&code_task.task_id),
        &explicit_key,
    )
    .unwrap_err();
    assert!(close_bug_blocked.to_string().contains("verified_delivered"));
}
