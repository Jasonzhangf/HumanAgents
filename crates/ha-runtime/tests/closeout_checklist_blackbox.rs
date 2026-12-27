use ha_operators::closeout_checklist_op::PRE_CLOSE_PROMPTED_EVENT_KIND;
use ha_operators::context_op::render_history_index_only;
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{CloseoutChecklist, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_runtime(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
    let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = temp_root.join(format!(
        "ha-closeout-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, false), dir)
}

fn create_running_task(rt: &Arc<KernelRuntime>, holder: &str, project_id: &str, title: &str) -> (String, ha_types::TaskSnapshot) {
    let created = rt
        .create_task(
            TaskCreateInput {
                title: title.into(),
                directive: "Exercise closeout checklist".into(),
                project_id: Some(project_id.into()),
                creator_id: Some(holder.into()),
                initial_owner: Some(holder.into()),
                agent_key: Some(holder.into()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id;
    let snap = rt
        .store
        .with_task_journal(&tid, |journal| {
            journal
                .append(
                    &journal.journal_path(&tid),
                    "task.started",
                    BTreeMap::from([("holder".into(), json!(holder))]),
                )
                .expect("append task.started");
            journal
                .rebuild_task_snapshot(&tid)
                .ok_or_else(|| "missing rebuilt snapshot".to_string())
        })
        .expect("with_task_journal")
        .expect("started snapshot");
    (tid, snap)
}

fn mk_call(call_id: &str, name: &str, args: Value) -> ToolCall {
    let map: BTreeMap<String, Value> = args
        .as_object()
        .expect("json object")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    ToolCall {
        call_id: call_id.into(),
        name: name.into(),
        arguments: map,
    }
}

#[tokio::test]
async fn readonly_turn_end_succeeds_without_checklist_nudge() {
    let (rt, dir) = make_temp_runtime("readonly");
    let holder = "proj-ro:explicit";
    let (tid, snap) = create_running_task(&rt, holder, "proj-ro", "Readonly Q&A");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([("name".into(), json!("read_file"))]),
        )
        .unwrap();

    let call = mk_call(
        "c-ro-end",
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "Answered question",
            "userSummary": "Done answering"
        }),
    );
    let res = rt
        .handle_kernel_tool(&tid, &snap, holder, &call, &[])
        .await
        .expect("turn.end handled");
    assert!(res.ok, "readonly turn.end must pass without nudge: {}", res.output);
    let entries = rt.store.replay(&jp);
    assert!(
        !entries.iter().any(|e| e.kind == PRE_CLOSE_PROMPTED_EVENT_KIND),
        "readonly turn must not emit pre_close_prompted"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn write_turn_nudges_once_then_allows_second_call_even_without_checklist() {
    let (rt, dir) = make_temp_runtime("nudge-once");
    let holder = "proj-nw:explicit";
    let (tid, snap) = create_running_task(&rt, holder, "proj-nw", "Write task");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([("name".into(), json!("write_file"))]),
        )
        .unwrap();

    let first_call = mk_call(
        "c-write-close-1",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Implemented change",
            "userReply": "Implemented change"
        }),
    );
    let first = rt
        .handle_kernel_tool(&tid, &snap, holder, &first_call, &[])
        .await
        .expect("first task.close handled");
    assert!(!first.ok, "first write closeout without checklist must nudge once");
    assert!(
        first.output.contains("closeoutChecklist"),
        "nudge must tell model the exact field name: {}",
        first.output
    );
    let entries = rt.store.replay(&jp);
    assert!(
        entries.iter().any(|e| e.kind == PRE_CLOSE_PROMPTED_EVENT_KIND),
        "journal must record turn.pre_close_prompted"
    );

    let second_call = mk_call(
        "c-write-close-2",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Implemented change",
            "userReply": "Implemented change"
        }),
    );
    let second = rt
        .handle_kernel_tool(&tid, &snap, holder, &second_call, &[])
        .await
        .expect("second task.close handled");
    assert!(
        second.ok,
        "second closeout in same owner_epoch must pass even without checklist: {}",
        second.output
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn write_turn_with_tolerant_checklist_persists_learned_and_note_and_renders_history() {
    let (rt, dir) = make_temp_runtime("persist-meta");
    let holder = "proj-pm:explicit";
    let (tid, snap) = create_running_task(&rt, holder, "proj-pm", "Persist meta");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([("name".into(), json!("edit_file"))]),
        )
        .unwrap();

    // Pass tolerant 1/0 values + partial checklist + learned + note.
    let call = mk_call(
        "c-turn-end-meta",
        "turn.end",
        json!({
            "outcome": "succeeded",
            "summary": "Updated handler",
            "userSummary": "Updated handler and waiting",
            "learned": "reuse shared LUT helper",
            "note": "left preview server stopped",
            "closeoutChecklist": { "goalsDone": 1, "verified": "yes", "resourcesCleaned": 0 }
        }),
    );
    let res = rt
        .handle_kernel_tool(&tid, &snap, holder, &call, &[])
        .await
        .expect("turn.end handled");
    assert!(res.ok, "tolerant checklist must pass on first call: {}", res.output);

    let rebuilt = rt.store.rebuild_task_snapshot(&tid).expect("rebuild snap");
    let ckpt = rebuilt.checkpoints.last().expect("checkpoint persisted");
    assert_eq!(ckpt.learned.as_deref(), Some("reuse shared LUT helper"));
    assert_eq!(ckpt.note.as_deref(), Some("left preview server stopped"));
    assert_eq!(
        ckpt.closeout_checklist,
        Some(CloseoutChecklist {
            goals_done: true,
            verified: true,
            resources_cleaned: false,
        })
    );

    let entries = rt.store.replay(&jp);
    let (history, _) = render_history_index_only(
        &rebuilt.checkpoints,
        rebuilt.active_checkpoint_id.as_deref(),
        0,
        &entries,
    );
    let history = history.expect("history rendered");
    assert!(history.contains("learned: reuse shared LUT helper"), "history={history}");
    assert!(history.contains("note: left preview server stopped"), "history={history}");

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn task_op_close_forwards_learned_note_and_checklist() {
    let (rt, dir) = make_temp_runtime("task-op-close");
    let holder = "proj-tc:explicit";
    let (tid, snap) = create_running_task(&rt, holder, "proj-tc", "TaskOp close");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([("name".into(), json!("exec.op")), ("arguments".into(), json!({ "action": "run", "command": "echo hi" }))]),
        )
        .unwrap();

    let raw_call = mk_call(
        "c-task-op-close",
        "task.op",
        json!({
            "action": "close",
            "outcome": "succeeded",
            "summary": "Finished via task.op",
            "userReply": "Finished cleanly",
            "learned": "task.op forwards extra fields verbatim",
            "note": "no temp artifacts kept",
            "closeoutChecklist": {
                "goalsDone": true,
                "verified": true,
                "resourcesCleaned": true
            }
        }),
    );
    let lowered = ha_operators::tool_ops::vdag_op::lower_high_density_tool_call(&raw_call)
        .expect("lower task.op");
    let res = rt
        .handle_kernel_tool(&tid, &snap, holder, &lowered, &[])
        .await
        .expect("lowered task.close handled");
    assert!(res.ok, "task.op close must pass on first call: {}", res.output);

    let rebuilt = rt.store.rebuild_task_snapshot(&tid).expect("rebuild snap");
    let ckpt = rebuilt.checkpoints.last().expect("checkpoint persisted");
    assert_eq!(ckpt.learned.as_deref(), Some("task.op forwards extra fields verbatim"));
    assert_eq!(ckpt.note.as_deref(), Some("no temp artifacts kept"));
    assert_eq!(
        ckpt.closeout_checklist,
        Some(CloseoutChecklist {
            goals_done: true,
            verified: true,
            resources_cleaned: true,
        })
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn open_ego_browser_nudges_once_on_failed_turn_and_persists_handoff_note_when_retained() {
    let (rt, dir) = make_temp_runtime("ego-failed-nudge");
    let holder = "proj-ego:explicit";
    let (tid, snap) = create_running_task(&rt, holder, "proj-ego", "Ego failed turn");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-ego-1")),
                ("name".into(), json!("exec_command")),
                (
                    "arguments".into(),
                    json!({ "command": "ego-browser nodejs -e 'await createTaskSpace(\"rc9-ui\")'" }),
                ),
            ]),
        )
        .unwrap();

    let first_call = mk_call(
        "c-ego-end-1",
        "turn.end",
        json!({
            "outcome": "failed",
            "summary": "Timeout during verification",
            "userSummary": "Failed while verifying UI"
        }),
    );
    let first = rt
        .handle_kernel_tool(&tid, &snap, holder, &first_call, &[])
        .await
        .expect("first turn.end handled");
    assert!(!first.ok, "open ego-browser must nudge once even on failed turn");
    assert!(first.output.contains("rc9-ui"), "output={}", first.output);
    assert!(first.output.contains("task.finish"), "output={}", first.output);

    let second_call = mk_call(
        "c-ego-end-2",
        "turn.end",
        json!({
            "outcome": "failed",
            "summary": "Timeout during verification",
            "userSummary": "Failed while verifying UI",
            "note": "保留 ego-browser 给下游排查"
        }),
    );
    let second = rt
        .handle_kernel_tool(&tid, &snap, holder, &second_call, &[])
        .await
        .expect("second turn.end handled");
    assert!(second.ok, "second turn.end must pass: {}", second.output);

    let rebuilt = rt.store.rebuild_task_snapshot(&tid).expect("rebuild snap");
    let ckpt = rebuilt.checkpoints.last().expect("checkpoint persisted");
    let note = ckpt.note.as_deref().unwrap_or("");
    assert!(
        note.contains("[tracked-open-resources: ego-browser:rc9-ui]"),
        "expected retained resource marker in note, got: {note}"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn reviewer_with_open_browser_and_blind_checklist_nudges_once_then_allows_after_finish() {
    let (rt, dir) = make_temp_runtime("reviewer-ego");
    let holder = "proj-rev:reviewer";
    let (tid, snap) = create_running_task(&rt, holder, "proj-rev", "Reviewer ego check");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-rev-ego-1")),
                ("name".into(), json!("exec_command")),
                (
                    "arguments".into(),
                    json!({ "command": "ego-browser nodejs -e 'await createTaskSpace(\"rc9-ui\")'" }),
                ),
            ]),
        )
        .unwrap();

    let first_call = mk_call(
        "c-rev-close-1",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Review done",
            "userReply": "Review done",
            "closeoutChecklist": { "goalsDone": true, "verified": true, "resourcesCleaned": true }
        }),
    );
    let first = rt
        .handle_kernel_tool(&tid, &snap, holder, &first_call, &[])
        .await
        .expect("reviewer first close handled");
    assert!(!first.ok, "reviewer with open browser must nudge once even with blind checklist");
    assert!(first.output.contains("rc9-ui"), "output={}", first.output);

    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-rev-ego-2")),
                ("name".into(), json!("exec_command")),
                (
                    "arguments".into(),
                    json!({ "command": "ego-browser nodejs -e 'const t = await useTaskSpace(\"rc9-ui\"); await t.finish({ keep: [] });'" }),
                ),
            ]),
        )
        .unwrap();

    let second_call = mk_call(
        "c-rev-close-2",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Review done",
            "userReply": "Review done",
            "closeoutChecklist": { "goalsDone": true, "verified": true, "resourcesCleaned": true }
        }),
    );
    let second = rt
        .handle_kernel_tool(&tid, &snap, holder, &second_call, &[])
        .await
        .expect("reviewer second close handled");
    assert!(second.ok, "reviewer second close must pass: {}", second.output);

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn worktree_and_temp_file_emit_soft_unverifiable_closeout_reminder() {
    let (rt, dir) = make_temp_runtime("wt-temp-soft");
    let holder = "proj-wt:explicit";
    let (tid, snap) = create_running_task(&rt, holder, "proj-wt", "Worktree and temp");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-wt-1")),
                ("name".into(), json!("exec_command")),
                ("arguments".into(), json!({ "command": "wt-new sample-wt --base origin/main" })),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-tmp-1")),
                ("name".into(), json!("write_file")),
                ("arguments".into(), json!({ "path": ".live-qa/scratch.py", "content": "print(1)" })),
            ]),
        )
        .unwrap();

    let first_call = mk_call(
        "c-wt-close-1",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Done",
            "userReply": "Done"
        }),
    );
    let first = rt
        .handle_kernel_tool(&tid, &snap, holder, &first_call, &[])
        .await
        .expect("first close handled");
    assert!(!first.ok, "missing checklist with worktree/temp must nudge once");
    assert!(first.output.contains("worktree:sample-wt"), "output={}", first.output);
    assert!(first.output.contains("unverifiable"), "output={}", first.output);
    assert!(first.output.contains("closeoutChecklist"), "output={}", first.output);

    let second_call = mk_call(
        "c-wt-close-2",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Done",
            "userReply": "Done",
            "closeoutChecklist": { "goalsDone": true, "verified": true, "resourcesCleaned": true }
        }),
    );
    let second = rt
        .handle_kernel_tool(&tid, &snap, holder, &second_call, &[])
        .await
        .expect("second close handled");
    assert!(second.ok, "second close must pass: {}", second.output);

    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn direct_gh_pr_merge_with_open_worktree_nudges_once_even_with_blind_checklist() {
    let (rt, dir) = make_temp_runtime("gh-pr-merge-wt");
    let holder = "proj-ghwt:explicit";
    let (tid, snap) = create_running_task(&rt, holder, "proj-ghwt", "Direct gh pr merge");
    let jp = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-wt-new")),
                ("name".into(), json!("exec_command")),
                ("arguments".into(), json!({ "command": "wt-new orphan-wt --base origin/main" })),
            ]),
        )
        .unwrap();
    rt.store
        .append(
            &jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-gh-merge")),
                ("name".into(), json!("exec_command")),
                ("arguments".into(), json!({ "command": "gh pr merge 300 --merge" })),
            ]),
        )
        .unwrap();

    let first_call = mk_call(
        "c-ghwt-close-1",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Merged PR",
            "userReply": "Merged PR",
            "closeoutChecklist": { "goalsDone": true, "verified": true, "resourcesCleaned": true }
        }),
    );
    let first = rt
        .handle_kernel_tool(&tid, &snap, holder, &first_call, &[])
        .await
        .expect("first close handled");
    assert!(!first.ok, "open worktree after gh pr merge must nudge once");
    assert!(first.output.contains("orphan-wt"), "output={}", first.output);
    assert!(first.output.contains("wt-ship"), "output={}", first.output);

    let second_call = mk_call(
        "c-ghwt-close-2",
        "task.close",
        json!({
            "outcome": "succeeded",
            "summary": "Merged PR",
            "userReply": "Merged PR",
            "note": "交接给编排者清理 orphan-wt",
            "closeoutChecklist": { "goalsDone": true, "verified": true, "resourcesCleaned": false }
        }),
    );
    let second = rt
        .handle_kernel_tool(&tid, &snap, holder, &second_call, &[])
        .await
        .expect("second close handled");
    assert!(second.ok, "second close with handoff note must pass: {}", second.output);

    let rebuilt = rt.store.rebuild_task_snapshot(&tid).expect("rebuild snap");
    let ckpt = rebuilt.checkpoints.last().expect("checkpoint persisted");
    let note = ckpt.note.as_deref().unwrap_or("");
    assert!(
        note.contains("[tracked-open-resources: worktree:orphan-wt]"),
        "expected retained worktree marker in note, got: {note}"
    );

    drop(std::fs::remove_dir_all(&dir));
}
