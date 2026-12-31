use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::ToolCall;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn setup_runtime(label: &str) -> (std::sync::Arc<KernelRuntime>, PathBuf) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    let dir = base.join(format!("ha-ckpt-read-{label}-{}", uuid::Uuid::new_v4().simple()));
    ha_store::ensure_dir_exists(&dir).expect("create temp data root");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

async fn call_checkpoint_op(
    rt: &std::sync::Arc<KernelRuntime>,
    tid: &str,
    snap: &ha_types::TaskSnapshot,
    args: BTreeMap<String, Value>,
) -> Value {
    let call = ToolCall {
        call_id: format!("call-{}", uuid::Uuid::new_v4().simple()),
        name: "checkpoint.op".into(),
        arguments: args,
    };
    let res = rt
        .handle_kernel_tool(tid, snap, "proj-ckpt:explicit", &call, &[])
        .await
        .expect("handle checkpoint.op");
    assert!(res.ok, "checkpoint.op failed: {}", res.output);
    let parsed: Value = serde_json::from_str(&res.output).expect("valid JSON output");
    parsed
}

#[tokio::test]
async fn checkpoint_read_supports_journal_keyword_search_kinds_exact_seq_and_full_checkpoint() {
    let (rt, dir) = setup_runtime("search");
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "checkpoint read search".into(),
                directive: "test native journal read".into(),
                project_id: Some("proj-ckpt".into()),
                creator_id: Some("human".into()),
                initial_owner: Some("proj-ckpt:explicit".into()),
                agent_key: Some("proj-ckpt:explicit".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task");
    let tid = created.snapshot.task_id.clone();
    let jpath = rt.store.journal_path(&tid);

    let padding = "A".repeat(700);
    let needle = "UNIQUE_NEEDLE_消除手写";
    let long_output = format!("{padding} {needle} {padding}");
    let tool_entry = rt
        .store
        .append(
            &jpath,
            "tool.result",
            BTreeMap::from([
                ("name".into(), json!("exec_command")),
                ("ok".into(), json!(true)),
                ("output".into(), json!(long_output)),
            ]),
        )
        .expect("append long tool.result");

    rt.store
        .append(
            &jpath,
            "tool.call",
            BTreeMap::from([
                ("name".into(), json!("read_file")),
                ("arguments".into(), json!({ "path": format!("foo/{needle}.rs") })),
            ]),
        )
        .expect("append matching tool.call");

    let long_detail = format!("{}{needle}{}", "D".repeat(900), "E".repeat(900));
    rt.store
        .append(
            &jpath,
            "checkpoint",
            BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-full-1")),
                ("outcome".into(), json!("waiting")),
                ("title".into(), json!("full checkpoint test")),
                ("summary".into(), json!("summary text")),
                ("detail".into(), json!(long_detail)),
                ("taskStatus".into(), json!("waiting")),
            ]),
        )
        .expect("append checkpoint");

    let snap = rt.store.rebuild_task_snapshot(&tid).expect("snapshot");

    // 1. Keyword search across journal finds needle even past char 700 and emits matchSnippet.
    let kw_res = call_checkpoint_op(
        &rt,
        &tid,
        &snap,
        BTreeMap::from([
            ("action".into(), json!("read")),
            ("keyword".into(), json!("unique_needle_消除手写")),
        ]),
    )
    .await;
    assert_eq!(kw_res["traceTotal"].as_u64(), Some(3), "got: {kw_res}");
    let entries = kw_res["traceEntries"].as_array().expect("traceEntries array");
    let tool_hit = entries
        .iter()
        .find(|e| e["seq"].as_u64() == Some(tool_entry.seq))
        .expect("long tool.result must match keyword");
    let snippet = tool_hit["matchSnippet"].as_str().expect("matchSnippet");
    assert!(snippet.contains(needle), "snippet missing needle: {snippet}");

    // 2. Kinds filter narrows search strictly to tool.result.
    let kinds_res = call_checkpoint_op(
        &rt,
        &tid,
        &snap,
        BTreeMap::from([
            ("action".into(), json!("read")),
            ("keyword".into(), json!(needle)),
            ("params".into(), json!({ "kinds": ["tool.result"] })),
        ]),
    )
    .await;
    assert_eq!(kinds_res["traceTotal"].as_u64(), Some(1), "got: {kinds_res}");
    assert_eq!(kinds_res["traceEntries"][0]["kind"].as_str(), Some("tool.result"));

    // 3. Exact seq read returns full untruncated entry AND paginates losslessly via charOffset/charLimit.
    let mut reconstructed = String::new();
    let mut offset = 0usize;
    let mut pages = 0usize;
    let total_expected;
    loop {
        let page = call_checkpoint_op(
            &rt,
            &tid,
            &snap,
            BTreeMap::from([
                ("action".into(), json!("read")),
                (
                    "params".into(),
                    json!({ "seq": tool_entry.seq, "charOffset": offset, "charLimit": 500 }),
                ),
            ]),
        )
        .await;
        assert_eq!(page["traceFound"].as_bool(), Some(true), "got: {page}");
        let chunk = page["traceEntryText"].as_str().expect("traceEntryText");
        reconstructed.push_str(chunk);
        pages += 1;
        if page["hasMoreChars"].as_bool() != Some(true) {
            total_expected = page["totalChars"].as_u64().unwrap() as usize;
            break;
        }
        offset = page["nextCharOffset"].as_u64().expect("nextCharOffset") as usize;
        assert!(pages < 20, "pagination loop guard");
    }
    assert!(pages >= 3, "expected multi-page read for long entry, got {pages}");
    assert_eq!(reconstructed.chars().count(), total_expected);
    assert!(
        reconstructed.contains(&long_output),
        "paginated seq read must reconstruct the complete untruncated output"
    );

    // 4. Targeted checkpoint full=true returns full detail beyond 600 chars.
    let full_ckpt = call_checkpoint_op(
        &rt,
        &tid,
        &snap,
        BTreeMap::from([
            ("action".into(), json!("read")),
            ("checkpointId".into(), json!("ckpt-full-1")),
            ("params".into(), json!({ "full": true })),
        ]),
    )
    .await;
    let detail = full_ckpt["checkpoints"][0]["detail"]
        .as_str()
        .expect("full detail string");
    assert_eq!(detail.len(), long_detail.len(), "detail must not be clipped at 600 chars");
    assert!(detail.contains(needle));

    if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
        eprintln!("warning: failed to remove temp dir {}: {err}", dir.display());
    }
}


#[tokio::test]
async fn checkpoint_read_rejects_cross_project_task_id() {
    let (rt, dir) = setup_runtime("cross-project");
    let owner_a = "proj-a:explicit";
    let owner_b = "proj-b:explicit";
    let task_a = rt
        .create_task(
            TaskCreateInput {
                title: "project A task".into(),
                directive: "secret project A context".into(),
                project_id: Some("proj-a".into()),
                creator_id: Some("human".into()),
                initial_owner: Some(owner_a.into()),
                agent_key: Some(owner_a.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task A");
    let task_b = rt
        .create_task(
            TaskCreateInput {
                title: "project B task".into(),
                directive: "project B context".into(),
                project_id: Some("proj-b".into()),
                creator_id: Some("human".into()),
                initial_owner: Some(owner_b.into()),
                agent_key: Some(owner_b.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task B");
    let snap_b = rt.get_task(&task_b.snapshot.task_id).unwrap().snapshot;
    let call = ToolCall {
        call_id: "call-cross-project-checkpoint-read".into(),
        name: "checkpoint.op".into(),
        arguments: BTreeMap::from([
            ("action".into(), json!("read")),
            ("taskId".into(), json!(task_a.snapshot.task_id)),
        ]),
    };
    let res = rt
        .handle_kernel_tool(&task_b.snapshot.task_id, &snap_b, owner_b, &call, &[])
        .await
        .expect("handle checkpoint.op");
    assert!(
        !res.ok,
        "cross-project checkpoint read must be denied: {}",
        res.output
    );
    assert!(
        res.output.contains("CrossProjectAccessDenied") || res.output.contains("跨项目访问拒绝"),
        "unexpected denial output: {}",
        res.output
    );
    drop(std::fs::remove_dir_all(&dir));
}
