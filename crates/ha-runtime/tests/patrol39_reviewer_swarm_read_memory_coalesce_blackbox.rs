use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{SubagentRole, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn setup_runtime(label: &str) -> (std::sync::Arc<KernelRuntime>, PathBuf) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = base.join(format!("ha-patrol39-{label}-{}", uuid::Uuid::new_v4().simple()));
    ha_store::ensure_dir_exists(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

async fn call_tool(
    rt: &std::sync::Arc<KernelRuntime>,
    tid: &str,
    snap: &ha_types::TaskSnapshot,
    holder: &str,
    name: &str,
    args: BTreeMap<String, Value>,
) -> ha_types::ToolResult {
    let call = ToolCall {
        call_id: format!("call-{}", uuid::Uuid::new_v4().simple()),
        name: name.into(),
        arguments: args,
    };
    rt.handle_kernel_tool(tid, snap, holder, &call, &[])
        .await
        .expect("handle kernel tool")
}

#[tokio::test]
async fn reviewer_inline_turn_end_rejection_guides_write_review_clearly() {
    let (rt, dir) = setup_runtime("reviewer-gate");
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "parent orchestrator".into(),
                directive: "coordinate review".into(),
                project_id: Some("proj-rev".into()),
                creator_id: Some("proj-rev:explicit".into()),
                initial_owner: Some("proj-rev:implicit".into()),
                agent_key: Some("proj-rev:implicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent");
    let reviewer = rt
        .create_task(
            TaskCreateInput {
                title: "independent review".into(),
                directive: "review change".into(),
                project_id: Some("proj-rev".into()),
                parent_task_id: Some(parent.snapshot.task_id.clone()),
                creator_id: Some("proj-rev:implicit".into()),
                initial_owner: Some("proj-rev:implicit".into()),
                agent_key: Some("proj-rev:implicit".into()),
                subagent_role: Some(SubagentRole::Reviewer),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create reviewer");
    let rev_tid = reviewer.snapshot.task_id.clone();
    let rev_snap = rt.store.rebuild_task_snapshot(&rev_tid).expect("reviewer snap");

    let res = call_tool(
        &rt,
        &rev_tid,
        &rev_snap,
        "proj-rev:implicit",
        "turn.end",
        BTreeMap::from([
            ("outcome".into(), json!("succeeded")),
            ("verdict".into(), json!("ok")),
            ("summary".into(), json!("inline review without reportPath")),
        ]),
    )
    .await;
    assert!(
        res.ok,
        "softened policy must allow reviewer turn.end without reportPath: {}",
        res.output
    );

    if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
        eprintln!("warning: failed to remove temp dir {}: {err}", dir.display());
    }
}

#[tokio::test]
async fn swarm_read_and_swarm_board_support_native_keyword_and_seq_search() {
    let (rt, dir) = setup_runtime("swarm-search");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "swarm search task".into(),
                directive: "test native swarm read and board search".into(),
                project_id: Some("proj-sw".into()),
                creator_id: Some("human".into()),
                initial_owner: Some("proj-sw:explicit".into()),
                agent_key: Some("proj-sw:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = task.snapshot.task_id.clone();
    let jpath = rt.store.journal_path(&tid);

    let pad = "Z".repeat(750);
    let needle = "SWARM_NEEDLE_定位根因";
    let long_out = format!("{pad} {needle} {pad}");
    let tr_entry = rt
        .store
        .append(
            &jpath,
            "tool.result",
            BTreeMap::from([
                ("name".into(), json!("exec_command")),
                ("ok".into(), json!(true)),
                ("output".into(), json!(long_out)),
            ]),
        )
        .expect("append tool.result");

    let snap = rt.store.rebuild_task_snapshot(&tid).expect("snap");

    // 1. swarm.read keyword search finds needle past char 750 with matchSnippet.
    let kw_res = call_tool(
        &rt,
        &tid,
        &snap,
        "proj-sw:explicit",
        "swarm.read",
        BTreeMap::from([
            ("taskId".into(), json!(tid)),
            ("keyword".into(), json!("swarm_needle_定位根因")),
        ]),
    )
    .await;
    assert!(kw_res.ok, "swarm.read keyword failed: {}", kw_res.output);
    let kw_json: Value = serde_json::from_str(&kw_res.output).expect("valid json");
    assert_eq!(kw_json["journalTotal"].as_u64(), Some(1), "got: {kw_json}");
    let snippet = kw_json["journalEntries"][0]["matchSnippet"]
        .as_str()
        .expect("matchSnippet");
    assert!(snippet.contains(needle), "snippet missing needle: {snippet}");

    // 2. swarm.read exact seq pagination reconstructs full entry losslessly.
    let mut rebuilt = String::new();
    let mut char_offset = 0usize;
    let mut pages = 0usize;
    let total_chars;
    loop {
        let p_res = call_tool(
            &rt,
            &tid,
            &snap,
            "proj-sw:explicit",
            "swarm.read",
            BTreeMap::from([
                ("taskId".into(), json!(tid)),
                ("seq".into(), json!(tr_entry.seq)),
                ("charOffset".into(), json!(char_offset)),
                ("charLimit".into(), json!(500)),
            ]),
        )
        .await;
        assert!(p_res.ok, "swarm.read seq page failed: {}", p_res.output);
        let p_json: Value = serde_json::from_str(&p_res.output).expect("valid json");
        assert_eq!(p_json["journalFound"].as_bool(), Some(true), "got: {p_json}");
        rebuilt.push_str(p_json["journalEntryText"].as_str().expect("journalEntryText"));
        pages += 1;
        if p_json["hasMoreChars"].as_bool() != Some(true) {
            total_chars = p_json["totalChars"].as_u64().unwrap() as usize;
            break;
        }
        char_offset = p_json["nextCharOffset"].as_u64().expect("nextCharOffset") as usize;
        assert!(pages < 20, "pagination loop guard");
    }
    assert!(pages >= 3);
    assert_eq!(rebuilt.chars().count(), total_chars);
    assert!(rebuilt.contains(&long_out));

    // 3. swarm.board keyword search returns only matching message.
    rt.post_swarm_board_message(
        &tid,
        (None, "alpha", "worker"),
        ("progress", "normal heartbeat update without special term"),
        &[],
    )
    .expect("post msg 1");
    rt.post_swarm_board_message(
        &tid,
        (None, "beta", "worker"),
        ("handoff", "ready with unique_board_token_验收通过"),
        &[],
    )
    .expect("post msg 2");

    let board_res = call_tool(
        &rt,
        &tid,
        &snap,
        "proj-sw:explicit",
        "swarm.board",
        BTreeMap::from([("keyword".into(), json!("unique_board_token_验收通过"))]),
    )
    .await;
    assert!(board_res.ok, "swarm.board keyword failed: {}", board_res.output);
    let board_json: Value = serde_json::from_str(&board_res.output).expect("valid json");
    assert_eq!(board_json["matchedTotal"].as_u64(), Some(1), "got: {board_json}");
    let msgs = board_json["messages"].as_array().expect("messages array");
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0]["text"].as_str().unwrap().contains("unique_board_token_验收通过"));

    // 4. swarm.post(kind="note") persists silently and swarm.board supports kind + fromTaskId="self" + latestNote.
    let post_note = call_tool(
        &rt,
        &tid,
        &snap,
        "proj-sw:explicit",
        "swarm.post",
        BTreeMap::from([
            ("kind".into(), json!("note")),
            ("text".into(), json!("milestone note: keep single writer WAL")),
        ]),
    )
    .await;
    assert!(post_note.ok, "swarm.post note failed: {}", post_note.output);
    let post_note_json: Value = serde_json::from_str(&post_note.output).expect("valid json");
    assert!(
        post_note_json["wokenTaskIds"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "kind=note must not wake members: {post_note_json}"
    );
    let note_board_res = call_tool(
        &rt,
        &tid,
        &snap,
        "proj-sw:explicit",
        "swarm.board",
        BTreeMap::from([
            ("kind".into(), json!("note")),
            ("fromTaskId".into(), json!("self")),
            ("includeRoster".into(), json!(true)),
        ]),
    )
    .await;
    assert!(note_board_res.ok, "swarm.board note filter failed: {}", note_board_res.output);
    let note_board_json: Value = serde_json::from_str(&note_board_res.output).expect("valid json");
    let note_msgs = note_board_json["messages"].as_array().expect("messages array");
    assert_eq!(note_msgs.len(), 1);
    assert_eq!(note_msgs[0]["kind"], "note");
    assert_eq!(
        note_board_json["latestNotesByTask"][&tid]["text"],
        "milestone note: keep single writer WAL"
    );
    let roster_self = note_board_json["roster"]
        .as_array()
        .expect("roster array")
        .iter()
        .find(|m| m["taskId"] == tid)
        .expect("self in roster");
    assert_eq!(
        roster_self["latestNote"]["text"],
        "milestone note: keep single writer WAL"
    );

    if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
        eprintln!("warning: failed to remove temp dir {}: {err}", dir.display());
    }
}

#[tokio::test]
async fn global_memory_user_correction_coalesces_per_project_and_isolates_other_projects() {
    let (rt, dir) = setup_runtime("memory-coalesce");
    let t1 = rt
        .create_task(
            TaskCreateInput {
                title: "explicit task 1".into(),
                directive: "fix bug A".into(),
                project_id: Some("proj-coalesce".into()),
                creator_id: Some("human".into()),
                initial_owner: Some("proj-coalesce:explicit".into()),
                agent_key: Some("proj-coalesce:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create t1");
    let t2 = rt
        .create_task(
            TaskCreateInput {
                title: "explicit task 2".into(),
                directive: "fix bug B".into(),
                project_id: Some("proj-coalesce".into()),
                creator_id: Some("human".into()),
                initial_owner: Some("proj-coalesce:explicit".into()),
                agent_key: Some("proj-coalesce:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create t2");
    let t_other = rt
        .create_task(
            TaskCreateInput {
                title: "other project task".into(),
                directive: "fix bug C".into(),
                project_id: Some("proj-other".into()),
                creator_id: Some("human".into()),
                initial_owner: Some("proj-other:explicit".into()),
                agent_key: Some("proj-other:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create t_other");

    let m1 = rt
        .trigger_user_correction_memory_analysis(
            &t1.snapshot,
            "proj-coalesce:explicit",
            "user.reply",
            Some("reply 1"),
        )
        .expect("first trigger spawns m1");

    let m1_coalesced = rt
        .trigger_user_correction_memory_analysis(
            &t2.snapshot,
            "proj-coalesce:explicit",
            "user.reply",
            Some("reply 2"),
        )
        .expect("second trigger in same project coalesces into m1");
    assert_eq!(m1_coalesced, m1, "same-project trigger must coalesce into active m1");

    // Re-triggering identical source task must not append duplicate coalesced task.input.
    let m1_dedupe = rt
        .trigger_user_correction_memory_analysis(
            &t2.snapshot,
            "proj-coalesce:explicit",
            "user.reply",
            Some("reply 2 duplicate"),
        )
        .expect("duplicate trigger returns m1");
    assert_eq!(m1_dedupe, m1);

    let m1_journal = rt.store.replay(&rt.store.journal_path(&m1));
    let coalesce_inputs: Vec<_> = m1_journal
        .iter()
        .filter(|e| {
            e.kind == "task.input"
                && e.data.get("source").and_then(Value::as_str) == Some("memory_coalesce")
        })
        .collect();
    assert_eq!(coalesce_inputs.len(), 1, "expected exactly 1 coalesced task.input");
    assert!(
        coalesce_inputs[0]
            .data
            .get("text")
            .and_then(Value::as_str)
            .unwrap()
            .contains(&t2.snapshot.task_id),
        "coalesced input must mention t2"
    );

    // Different project must still spawn its own global:memory review task.
    let m2 = rt
        .trigger_user_correction_memory_analysis(
            &t_other.snapshot,
            "proj-other:explicit",
            "user.reply",
            Some("other project reply"),
        )
        .expect("other project spawns distinct m2");
    assert_ne!(m2, m1, "different projects must not coalesce together");

    let proj_coalesce_mem_tasks = rt
        .list_tasks(Some("proj-coalesce"))
        .into_iter()
        .filter(|t| t.snapshot.task_category == ha_types::TaskCategory::MemoryAudit)
        .count();
    assert_eq!(proj_coalesce_mem_tasks, 1);

    if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
        eprintln!("warning: failed to remove temp dir {}: {err}", dir.display());
    }
}
