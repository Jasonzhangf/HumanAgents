//! Red tests for the nn-code CLI backend of `code.*` tools.
//! Covers: missing binary Fail-Closed, compact `files[f]` restore, `k` edge split,
//! `incomplete` passthrough, `rejected` no-retry, telemetry append.

use ha_operators::code_intel::{execute_with_logging, nncode};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

/// Env-touching tests mutate process-global `NN_CODE_BIN`; serialize them.
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(prefix: &str) -> Self {
        let tmp_root = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let root = tmp_root.join(format!("{prefix}-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, body).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn real_nn_code_available() -> bool {
    with_nn_code_bin(None, || nncode::resolve_binary().is_ok())
}

fn with_nn_code_bin<T>(value: Option<&Path>, f: impl FnOnce() -> T) -> T {
    let _guard = ENV_LOCK.lock().unwrap();
    let previous = std::env::var_os("NN_CODE_BIN");
    match value {
        Some(p) => std::env::set_var("NN_CODE_BIN", p),
        None => std::env::remove_var("NN_CODE_BIN"),
    }
    let out = f();
    match previous {
        Some(v) => std::env::set_var("NN_CODE_BIN", v),
        None => std::env::remove_var("NN_CODE_BIN"),
    }
    out
}

const FAKE_ACHIEVED_SEARCH: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  printf '%s' '{"version":"2.0.0-single-table"}'
  exit 0
fi
printf '%s\n' "$@" > "__ARGS__"
printf '%s|%s\n' "$NN_CALLER" "$NN_TASK_ID" > "__ENV__"
printf '%s' '{"status":"achieved","compact":true,"compactFormat":"short_keys_indexed","files":["crates/ha-runtime/src/dispatch/mod.rs"],"matchCount":1,"matches":[{"c":18,"f":0,"l":287,"s":"    pub async fn handle_kernel_tool("}],"runId":"nn-code-abc","telemetry":{}}'
exit 0
"#;

const FAKE_REJECTED_CALLS: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  printf '%s' '{"version":"2.0.0-single-table"}'
  exit 0
fi
printf '%s\n' "$1" >> "__COUNT__"
printf '%s' '{"schema":"nnanything.nn-code.single-table.v1","status":"rejected","reasonCode":"ARGUMENTS_INVALID","message":"invalid --direction '"'"'bogus'"'"' for calls (valid: callers, callees, both)"}'
exit 4
"#;

const FAKE_INCOMPLETE: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  printf '%s' '{"version":"2.0.0-single-table"}'
  exit 0
fi
printf '%s' '{"status":"incomplete","terminalReason":"STEP_BUDGET_EXHAUSTED","gaps":[{"code":"RUST_SITE_INSIDE_UNEXPANDED_MACRO","count":2}],"files":["crates/ha-runtime/src/dispatch/mod.rs"],"callers":["handle_kernel_tool"],"verifiedCount":1,"verifiedMatches":[{"c":14,"f":0,"fn":0,"k":0,"l":1528}]}'
exit 2
"#;

const FAKE_WRONG_VERSION: &str = r#"#!/bin/sh
printf '%s' '{"version":"1.9.9-old"}'
exit 0
"#;

#[test]
fn missing_binary_is_fail_closed_without_builtin_fallback() {
    let fixture = Fixture::new("nncode-missing");
    let missing = fixture.root.join("no-such-nn-code");
    let args: Vec<String> = ["search", "--repo", "/nonexistent", "--pattern", "x", "--compact"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let err = with_nn_code_bin(Some(&missing), || {
        execute_with_logging(&args, None, Some("task-x"), Some("agent-x"))
    })
    .expect_err("missing nn-code must fail, not fall back to the built-in engine");
    assert!(err.contains("Fail-Closed"), "err should name Fail-Closed: {err}");
    assert!(err.contains("nn-code binary missing"), "err: {err}");
}

#[test]
fn wrong_binary_version_is_fail_closed() {
    let fixture = Fixture::new("nncode-version");
    let bin = fixture.write_script("nn-code", FAKE_WRONG_VERSION);
    let args: Vec<String> = ["search", "--repo", "/x", "--pattern", "x"].iter().map(|s| s.to_string()).collect();
    let err = with_nn_code_bin(Some(&bin), || {
        execute_with_logging(&args, None, None, None)
    })
    .expect_err("version mismatch must fail closed");
    assert!(err.contains("version mismatch"), "err: {err}");
    assert!(err.contains("2.0.0-single-table"), "err: {err}");
}

#[test]
fn compact_files_index_is_restored_to_paths() {
    let payload = r#"{
        "compact": true,
        "compactFormat": "short_keys_indexed",
        "files": ["crates/ha-runtime/src/dispatch/mod.rs", "crates/ha-runtime/src/dispatch/escalation_comm.rs"],
        "matchCount": 2,
        "matches": [
            {"c": 18, "f": 0, "l": 287, "s": "    pub async fn handle_kernel_tool("},
            {"c": 14, "f": 1, "l": 1528, "s": "            .handle_kernel_tool("}
        ],
        "status": "achieved"
    }"#;
    let out = nncode::normalize("search", 0, payload);
    assert!(out.delivered && out.ok, "achieved search must deliver ok");
    assert_eq!(out.verified_count, 2);
    let v: Value = serde_json::from_str(&out.text).unwrap();
    let hits = v["matches"].as_array().unwrap();
    assert_eq!(hits[0]["file"], "crates/ha-runtime/src/dispatch/mod.rs");
    assert_eq!(hits[0]["line"], 287);
    assert_eq!(hits[0]["col"], 18);
    assert_eq!(hits[0]["snippet"], "    pub async fn handle_kernel_tool(");
    assert_eq!(hits[1]["file"], "crates/ha-runtime/src/dispatch/escalation_comm.rs");
    assert!(hits[0].get("f").is_none(), "compact f index must be replaced by file path");
}

#[test]
fn calls_k_bit_splits_call_edge_and_callee_edge() {
    let payload = r#"{
        "status": "achieved",
        "files": ["crates/ha-runtime/src/dispatch/mod.rs"],
        "callers": ["handle_kernel_tool", "handle_kernel_tool_with_save_tail"],
        "kinds": ["call_edge", "callee_edge"],
        "verifiedCount": 3,
        "verifiedMatches": [
            {"c": 14, "f": 0, "fn": 0, "k": 0, "l": 1528},
            {"c": 14, "callee": "handle_kernel_tool_with_save_tail", "f": 0, "fn": 1, "k": 1, "l": 295}
        ]
    }"#;
    let out = nncode::normalize("calls", 0, payload);
    let v: Value = serde_json::from_str(&out.text).unwrap();
    let hits = v["verifiedMatches"].as_array().unwrap();
    assert_eq!(hits[0]["edge"], "call_edge");
    assert_eq!(hits[1]["edge"], "callee_edge");
    assert_eq!(hits[1]["callee"], "handle_kernel_tool_with_save_tail");
    assert_eq!(hits[1]["symbol"], "handle_kernel_tool_with_save_tail");
    assert_eq!(hits[0]["file"], "crates/ha-runtime/src/dispatch/mod.rs");
    assert_eq!(v["callers"][0], "handle_kernel_tool");
}

#[test]
fn value_flow_k_bit_splits_origin_write_and_sink_read() {
    let payload = r#"{
        "status": "achieved",
        "files": ["crates/ha-runtime/src/dispatch/mod.rs"],
        "callers": ["effective_call"],
        "kinds": ["flow_origin_write", "flow_sink_read"],
        "verifiedCount": 2,
        "verifiedMatches": [
            {"c": 13, "f": 0, "fn": 0, "k": 0, "l": 308},
            {"c": 20, "f": 0, "fn": 0, "k": 1, "l": 318}
        ]
    }"#;
    let out = nncode::normalize("value-flow", 0, payload);
    let v: Value = serde_json::from_str(&out.text).unwrap();
    let hits = v["verifiedMatches"].as_array().unwrap();
    assert_eq!(hits[0]["edge"], "flow_origin_write");
    assert_eq!(hits[1]["edge"], "flow_sink_read");
    assert_eq!(hits[0]["line"], 308);
    assert_eq!(hits[1]["line"], 318);
}

#[test]
fn incomplete_is_passthrough_not_success() {
    let fixture = Fixture::new("nncode-incomplete");
    let bin = fixture.write_script("nn-code", FAKE_INCOMPLETE);
    let args: Vec<String> = ["calls", "--repo", "/x", "--symbol", "handle_kernel_tool", "--compact"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (text, outcome_ok, outcome_status, count) = with_nn_code_bin(Some(&bin), || {
        let outcome = nncode::execute(&args, Some("task-inc"));
        let text = outcome.result.expect("incomplete still delivers its verified matches");
        (text, outcome.ok, outcome.status, outcome.verified_count)
    });
    assert_eq!(outcome_status, "incomplete");
    assert!(!outcome_ok, "incomplete must not be reported as success");
    assert_eq!(count, 1);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["status"], "incomplete");
    assert_eq!(v["terminalReason"], "STEP_BUDGET_EXHAUSTED");
    assert_eq!(v["gaps"][0]["code"], "RUST_SITE_INSIDE_UNEXPANDED_MACRO");
    assert_eq!(v["verifiedMatches"].as_array().unwrap().len(), 1);
}

#[test]
fn rejected_is_argument_error_and_is_not_retried() {
    let fixture = Fixture::new("nncode-rejected");
    let count_file = fixture.root.join("count.txt");
    let script = FAKE_REJECTED_CALLS.replace("__COUNT__", count_file.to_str().unwrap());
    let bin = fixture.write_script("nn-code", &script);
    let args: Vec<String> = ["calls", "--repo", "/x", "--direction", "bogus"].iter().map(|s| s.to_string()).collect();
    let (err, status, ok) = with_nn_code_bin(Some(&bin), || {
        let outcome = nncode::execute(&args, Some("task-rej"));
        (outcome.result.expect_err("rejected must surface as an error"), outcome.status, outcome.ok)
    });
    assert_eq!(status, "rejected");
    assert!(!ok);
    assert!(err.contains("ARGUMENTS_INVALID"), "err: {err}");
    assert!(err.contains("not retried"), "err: {err}");
    let invocations = fs::read_to_string(&count_file).unwrap().lines().count();
    assert_eq!(invocations, 1, "rejected must invoke nn-code exactly once");
}

#[test]
fn status_wins_over_rc() {
    let payload = r#"{"status":"rejected","reasonCode":"ARGUMENTS_INVALID","message":"unrecognized flag"}"#;
    let out = nncode::normalize("search", 0, payload);
    assert_eq!(out.status, "rejected");
    assert!(!out.delivered, "rc=0 with status=rejected is still a rejected call");
    let payload = r#"{"status":"achieved","files":["a.rs"],"matchCount":0,"matches":[]}"#;
    let out = nncode::normalize("search", 4, payload);
    assert_eq!(out.status, "achieved");
    assert!(out.delivered && out.ok, "status achieved wins over a non-zero rc");
}

#[test]
fn real_binary_end_to_end_search_restores_paths() {
    if !real_nn_code_available() {
        eprintln!("skipping real nn-code integration test: nn-code binary not installed");
        return;
    }
    let fixture = Fixture::new("nncode-real");
    let logs_root = fixture.root.join("logs");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let args: Vec<String> = [
        "search",
        "--repo",
        &repo,
        "--scope",
        "crates/ha-operators/src/code_intel",
        "--pattern",
        "normalize_hit",
        "--compact",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let out = with_nn_code_bin(None, || {
        execute_with_logging(&args, Some(&logs_root), Some("task-real"), Some("proj:worker"))
    })
    .expect("real nn-code binary must deliver a search result");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["status"], "achieved");
    assert_eq!(v["backend"], "nn-code");
    let hits = v["matches"].as_array().unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0]["file"], "crates/ha-operators/src/code_intel/nncode.rs");
    assert!(hits[0]["line"].as_u64().unwrap() > 0);
    let log = fs::read_to_string(logs_root.join("code-intel.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 1);
}

#[test]
fn execute_with_logging_appends_one_telemetry_line_and_passes_attribution() {
    let fixture = Fixture::new("nncode-telemetry");
    let args_file = fixture.root.join("args.txt");
    let env_file = fixture.root.join("env.txt");
    let script = FAKE_ACHIEVED_SEARCH
        .replace("__ARGS__", args_file.to_str().unwrap())
        .replace("__ENV__", env_file.to_str().unwrap());
    let bin = fixture.write_script("nn-code", &script);
    let logs_root = fixture.root.join("logs");
    let args: Vec<String> = [
        "search", "--repo", "/repo", "--scope", "crates", "--pattern", "handle_kernel_tool", "--compact",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let expected_args = args.clone();
    let out = with_nn_code_bin(Some(&bin), || {
        execute_with_logging(&args, Some(&logs_root), Some("task-telemetry"), Some("proj:worker"))
    })
    .expect("achieved search must deliver");
    assert!(out.contains("crates/ha-runtime/src/dispatch/mod.rs"));

    let argv = fs::read_to_string(&args_file).unwrap();
    assert!(argv.lines().any(|l| l == "--compact"), "argv: {argv}");
    assert!(!argv.contains("--db-path"), "production calls must not pass --db-path: {argv}");
    let env_line = fs::read_to_string(&env_file).unwrap();
    assert_eq!(env_line.trim(), "humanagent|task-telemetry");

    let log = fs::read_to_string(logs_root.join("code-intel.jsonl")).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one telemetry line");
    let rec: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(rec["taskId"], "task-telemetry");
    assert_eq!(rec["agentKey"], "proj:worker");
    assert_eq!(rec["tool"], "code.search");
    assert_eq!(rec["subcmd"], "search");
    assert_eq!(rec["ok"], true);
    assert_eq!(rec["status"], "achieved");
    assert_eq!(rec["verifiedCount"], 1);
    assert_eq!(rec["durationMs"].as_u64().is_some(), true);
    assert_eq!(rec["chars"].as_u64(), Some(out.chars().count() as u64));
    assert_eq!(rec["args"], serde_json::json!(expected_args), "logged args must echo the invoked argv");
}

fn repo_root_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn make_tool_call(id: &str, name: &str, args: &[(&str, Value)]) -> ha_types::ToolCall {
    let mut map = std::collections::BTreeMap::new();
    for (k, v) in args {
        map.insert((*k).to_string(), v.clone());
    }
    ha_types::ToolCall {
        call_id: id.to_string(),
        name: name.to_string(),
        arguments: map,
    }
}

fn code_op(id: &str, action: &str, args: &[(&str, Value)]) -> ha_types::ToolCall {
    let mut op = make_tool_call(id, "code.op", args);
    op.arguments.insert("action".into(), action.into());
    let call = ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call(&op).unwrap();
    assert_eq!(call.name, format!("code.{action}"));
    call
}

#[test]
fn code_op_unknown_action_is_rejected_before_dispatch() {
    let op = make_tool_call("unknown", "code.op", &[("action", "unknown".into())]);
    let err = ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call(&op).unwrap_err();
    assert!(!err.ok);
    assert!(err.output.contains("unknown action `unknown` for `code.op`"));
}

fn readonly_sandbox() -> ha_types::SandboxConfig {
    ha_types::SandboxConfig {
        mode: ha_types::SandboxMode::ReadOnly,
        ..Default::default()
    }
}

fn run_real_entry(call: ha_types::ToolCall, expected_logs: usize, check: impl FnOnce(ha_types::ToolResult)) {
    if !real_nn_code_available() {
        eprintln!("skipping real nn-code integration test: nn-code binary not installed");
        return;
    }
    let fixture = Fixture::new("nncode-entry-e2e");
    let logs_root = fixture.root.join("logs");
    let repo = repo_root_path();
    let sandbox = readonly_sandbox();
    let ctx = ha_operators::tool_ops::ToolContext {
        task_id: "task-entry-e2e",
        agent_key: Some("proj:worker"),
        workspace_root: &repo,
        logs_root: Some(&logs_root),
        sandbox: &sandbox,
        is_runtime_data_root: false,
        android_storage_policy: None,
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let result = with_nn_code_bin(None, || {
        rt.block_on(ha_operators::tool_ops::run_tool_operator_with_cancel(
            &ctx, &call, None, None,
        ))
    });
    check(result);
    let path = logs_root.join("code-intel.jsonl");
    if expected_logs == 0 {
        assert!(!path.try_exists().unwrap());
    } else {
        assert_eq!(fs::read_to_string(path).unwrap().lines().count(), expected_logs);
    }
}

#[test]
fn code_op_real_search() {
    let unwrapped_search = code_op("c-search", "search", &[
        ("query", serde_json::json!("normalize_hit")),
        ("scope", serde_json::json!("crates/ha-operators/src/code_intel")),
    ]);
    run_real_entry(unwrapped_search, 1, |r_search| {
        assert!(r_search.ok, "code.search failed: {}", r_search.output);
        let v_search: Value = serde_json::from_str(&r_search.output).unwrap();
        assert_eq!(v_search["backend"], "nn-code");
        assert_eq!(v_search["status"], "achieved");
        assert_eq!(
            v_search["matches"][0]["file"],
            "crates/ha-operators/src/code_intel/nncode.rs"
        );
    });
}

#[test]
fn code_op_real_symbols() {
    let symbols_call = code_op(
        "c-symbols",
        "symbols",
        &[
            ("symbol", serde_json::json!("execute_with_logging")),
            ("scope", serde_json::json!("crates/ha-operators/src/code_intel")),
        ],
    );
    run_real_entry(symbols_call, 1, |r_symbols| {
        assert!(r_symbols.ok, "code.symbols failed: {}", r_symbols.output);
        let v_symbols: Value = serde_json::from_str(&r_symbols.output).unwrap();
        assert_eq!(v_symbols["status"], "achieved");
        assert_eq!(
            v_symbols["verifiedMatches"][0]["file"],
            "crates/ha-operators/src/code_intel/mod.rs"
        );
    });
}

#[test]
fn code_op_real_calls() {
    let calls_call = code_op(
        "c-calls",
        "calls",
        &[
            ("params", serde_json::json!({
                "entrySymbol": "execute_with_logging_sandboxed",
                "direction": "callers",
                "maxDepth": 2
            })),
            ("scope", serde_json::json!("crates/ha-operators/src")),
        ],
    );
    run_real_entry(calls_call, 1, |r_calls| {
        assert!(r_calls.ok, "code.calls failed: {}", r_calls.output);
        let v_calls: Value = serde_json::from_str(&r_calls.output).unwrap();
        assert_eq!(v_calls["status"], "achieved");
        assert_eq!(v_calls["verifiedMatches"][0]["edge"], "call_edge");
    });
}

#[test]
fn code_op_real_value_flow() {
    let vf_call = code_op(
        "c-vf",
        "value_flow",
        &[
            ("params", serde_json::json!({
                "anchorSymbol": "outcome",
                "direction": "origin"
            })),
            ("scope", serde_json::json!("crates/ha-operators/src/code_intel/mod.rs")),
        ],
    );
    run_real_entry(vf_call, 1, |r_vf| {
        assert!(r_vf.ok, "code.value_flow failed: {}", r_vf.output);
        let v_vf: Value = serde_json::from_str(&r_vf.output).unwrap();
        assert_eq!(v_vf["status"], "incomplete");
        assert_eq!(v_vf["verifiedMatches"][0]["edge"], "flow_origin_write");
    });
}

#[test]
fn code_op_real_query() {
    let query_call = code_op(
        "c-query",
        "query",
        &[("symbol", serde_json::json!("execute_with_logging"))],
    );
    run_real_entry(query_call, 1, |r_query| {
        assert!(r_query.ok, "code.query failed: {}", r_query.output);
        let v_query: Value = serde_json::from_str(&r_query.output).unwrap();
        assert_eq!(v_query["status"], "achieved");
        assert!(v_query["verifiedCount"].as_u64().unwrap() >= 1);
        let rust_entry = v_query["resultsByLanguage"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["language"] == "rust")
            .expect("rust entry in resultsByLanguage");
        assert_eq!(
            rust_entry["verifiedMatches"][0]["file"],
            "crates/ha-operators/src/code_intel/mod.rs"
        );
    });
}

#[test]
fn code_op_real_invalid_direction() {
    let bad_dir_call = code_op(
        "c-bad-dir",
        "calls",
        &[
            ("params", serde_json::json!({
                "entrySymbol": "execute_with_logging",
                "direction": "origin"
            })),
        ],
    );
    run_real_entry(bad_dir_call, 0, |r_bad| {
        assert!(!r_bad.ok, "invalid direction must fail in policy table");
        assert!(r_bad.output.contains("invalid --direction"));
    });
}

#[test]
fn humanagent_code_tool_entry_missing_binary_is_fail_closed() {
    let fixture = Fixture::new("nncode-entry-missing");
    let logs_root = fixture.root.join("logs");
    let missing_bin = fixture.root.join("does-not-exist-nn-code");
    let repo = repo_root_path();
    let sandbox = readonly_sandbox();
    let ctx = ha_operators::tool_ops::ToolContext {
        task_id: "task-entry-missing",
        agent_key: Some("proj:worker"),
        workspace_root: &repo,
        logs_root: Some(&logs_root),
        sandbox: &sandbox,
        is_runtime_data_root: false,
        android_storage_policy: None,
    };
    let call = code_op(
        "c-missing",
        "search",
        &[("query", serde_json::json!("normalize_hit"))],
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let res = with_nn_code_bin(Some(&missing_bin), || {
        rt.block_on(ha_operators::tool_ops::run_tool_operator_with_cancel(
            &ctx, &call, None, None,
        ))
    });
    assert!(!res.ok, "missing nn-code binary must fail closed");
    assert!(
        res.output.contains("Fail-Closed"),
        "expected Fail-Closed error, got: {}",
        res.output
    );
}

#[test]
fn code_intel_seatbelt_and_scope_boundary_enforced_under_readonly() {
    use ha_operators::subjects::s5_tool_sandbox::{
        s5_tool_sandbox_plan, AdmittedToolAction, AdmittedToolExecution, ToolSandboxContext,
        ToolSandboxRequest,
    };
    use pipeline_runtime::ontology::CompositeChip;

    let repo = repo_root_path();
    let repo_str = repo.display().to_string();
    let sandbox = readonly_sandbox();

    // 1. macOS with seatbelt available emits a strict deny-all-writes + .nn-node-only profile.
    let call_ok = make_tool_call("c-sb-ok", "code.search", &[("query", serde_json::json!("normalize_hit"))]);
    let mut ctx_ok = ToolSandboxContext::from_runtime_with_canonical_repo(
        &repo,
        repo_str.clone(),
        &sandbox,
        None,
        &call_ok,
    );
    ctx_ok.is_macos_host = true;
    ctx_ok.macos_seatbelt_available = true;
    let plan_ok = s5_tool_sandbox_plan()
        .run(&ctx_ok, ToolSandboxRequest::default())
        .expect("plan succeeds");
    match plan_ok {
        AdmittedToolExecution::Execute {
            action: AdmittedToolAction::ExecCodeIntel { seatbelt_profile, .. },
            ..
        } => {
            let prof = seatbelt_profile.expect("macOS ReadOnly must emit seatbelt profile");
            assert!(prof.contains("(deny file-write*)"), "must deny writes globally: {prof}");
            assert!(prof.contains(".nn-node"), "must allow .nn-node telemetry writes: {prof}");
        }
        other => panic!("expected ExecCodeIntel with seatbelt profile, got {other:?}"),
    }

    // 2. macOS without /usr/bin/sandbox-exec fails closed instead of running unsandboxed.
    let ctx_no_sb = ToolSandboxContext {
        macos_seatbelt_available: false,
        ..ctx_ok.clone()
    };
    match s5_tool_sandbox_plan()
        .run(&ctx_no_sb, ToolSandboxRequest::default())
        .expect("plan returns rejection")
    {
        AdmittedToolExecution::ImmediateResult(res) => {
            assert!(!res.ok);
            assert!(res.output.contains("sandbox-exec"), "got: {}", res.output);
        }
        other => panic!("expected ImmediateResult refusal when seatbelt unavailable, got {other:?}"),
    }

    // 3. Sensitive credential path in `--scope` or `--anchor-file` is denied at boundary.
    let call_ssh = make_tool_call(
        "c-sb-ssh",
        "code.search",
        &[
            ("query", serde_json::json!("id_rsa")),
            ("scope", serde_json::json!("~/.ssh")),
        ],
    );
    let mut ctx_ssh = ToolSandboxContext::from_runtime_with_canonical_repo(
        &repo,
        repo_str,
        &sandbox,
        None,
        &call_ssh,
    );
    ctx_ssh.is_macos_host = true;
    ctx_ssh.macos_seatbelt_available = true;
    assert_eq!(
        s5_tool_sandbox_plan()
            .run(&ctx_ssh, ToolSandboxRequest::default())
            .expect_err("non-repository-relative credential scope must be rejected"),
        "code-intel boundary rejected: code-intel path must be repository-relative: `~/.ssh`",
    );

    let tool_ctx = ha_operators::tool_ops::ToolContext {
        task_id: "task-boundary-ssh",
        agent_key: Some("proj:worker"),
        workspace_root: &repo,
        logs_root: None,
        sandbox: &sandbox,
        is_runtime_data_root: false,
        android_storage_policy: None,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let res = rt.block_on(ha_operators::tool_ops::run_tool_operator_with_cancel(
        &tool_ctx, &call_ssh, None, None,
    ));
    assert!(!res.ok, "sensitive credential scope must fail closed");
    assert_eq!(
        res.output,
        "code-intel boundary rejected: code-intel path must be repository-relative: `~/.ssh`",
    );
}

#[test]
fn code_op_multi_lang_failure_overrides_verified_hits() {
    let fixture = Fixture::new("nncode-failure");
    let logs_root = fixture.root.join("logs");
    let repo = repo_root_path();
    let sandbox = readonly_sandbox();
    let ctx = ha_operators::tool_ops::ToolContext {
        task_id: "task-failure",
        agent_key: Some("proj:worker"),
        workspace_root: &repo,
        logs_root: Some(&logs_root),
        sandbox: &sandbox,
        is_runtime_data_root: false,
        android_storage_policy: None,
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let call = code_op("failure", "query", &[("symbol", "execute_with_logging".into())]);
    for (status, diagnostic) in [("rejected", "rejected arguments (BAD_QUERY"), ("error", "failed with rc=0")] {
        let envelope = serde_json::json!({
            "status": status, "reasonCode": "BAD_QUERY", "message": "query failed",
            "totalVerified": 1,
            "resultsByLanguage": [{"language": "rust", "status": "achieved", "verifiedCount": 1}]
        });
        let script = format!(r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  printf '%s' '{{"version":"2.0.0-single-table"}}'
else
  printf '%s' '{envelope}'
fi
"#);
        let bin = fixture.write_script(status, &script);
        let result = with_nn_code_bin(Some(&bin), || {
            rt.block_on(ha_operators::tool_ops::run_tool_operator_with_cancel(&ctx, &call, None, None))
        });
        assert!(!result.ok, "{status} delivered: {}", result.output);
        assert!(result.output.contains(diagnostic), "{}", result.output);
        assert!(result.output.contains("query failed"));
    }
    let log = fs::read_to_string(logs_root.join("code-intel.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 2);
    for (line, status) in log.lines().zip(["rejected", "error"]) {
        let record: Value = serde_json::from_str(line).unwrap();
        assert_eq!(record["status"], status);
        assert_eq!(record["ok"], false);
        assert_eq!(record["verifiedCount"], 0);
    }
}


#[test]
fn bug0199_search_envelope_preserves_trace_and_loose_evidence() {
    let raw = serde_json::json!({
        "status": "not_found", "pattern": "missing", "matches": [],
        "executionTrace": {"backend": "rg", "rgExitCode": 1},
        "looseMatches": [{"file": "src/lib.rs", "line": 3, "matchTier": "loose"}],
        "looseCount": 1, "skippedExtensions": [".txt"]
    });
    let out = nncode::normalize("search", 1, &raw.to_string());
    assert!(out.delivered && !out.ok);
    let actual: Value = serde_json::from_str(&out.text).unwrap();
    for key in ["executionTrace", "pattern", "looseMatches", "looseCount", "skippedExtensions"] {
        assert_eq!(actual.get(key), raw.get(key), "lost {key}: {}", out.text);
    }
}

#[test]
fn bug0199_single_language_symbols_not_found_preserves_trace() {
    let raw = serde_json::json!({
        "status": "not_found", "language": "rust", "queryKind": "symbols",
        "symbol": "BUG0199_absent_symbol", "verifiedCount": 0, "verifiedMatches": [],
        "executionTrace": {"astVerifiedSites": 0, "steps": [{"op": "RG_EXACT", "rgExitCode": 1}]}
    });
    let out = nncode::normalize("symbols", 1, &raw.to_string());
    assert!(out.delivered && !out.ok);
    let actual: Value = serde_json::from_str(&out.text).unwrap();
    assert_eq!(actual["status"], "not_found");
    assert_eq!(actual["language"], "rust");
    assert!(actual.get("resultsByLanguage").is_none());
    assert_eq!(actual.get("executionTrace"), raw.get("executionTrace"));
}

#[test]
fn bug0199_code_op_real_search_not_found_envelope() {
    if !real_nn_code_available() {
        eprintln!("skipping real nn-code integration test: nn-code binary not installed");
        return;
    }
    let call = code_op("bug0199-search", "search", &[
        ("query", serde_json::json!("BUG0199_absent_search_pattern")),
        ("scope", serde_json::json!("crates/ha-operators/src/code_intel/nncode.rs")),
    ]);
    run_real_entry(call, 1, |r| {
        println!("BUG0199 real code.op search: ok={} output={}", r.ok, r.output);
        assert!(r.ok, "not_found is a delivered result: {}", r.output);
        let v: Value = serde_json::from_str(&r.output).unwrap();
        assert_eq!(v["status"], "not_found");
        assert_eq!(v["rc"], 1);
        assert_eq!(v["pattern"], "BUG0199_absent_search_pattern");
        assert_eq!(v["matches"], serde_json::json!([]));
        assert_eq!(v["executionTrace"]["backend"], "rg", "{}", r.output);
        assert_eq!(v["executionTrace"]["rgExitCode"], 1, "{}", r.output);
    });
}

#[test]
fn bug0199_code_op_real_single_language_symbols_not_found_trace() {
    if !real_nn_code_available() {
        eprintln!("skipping real nn-code integration test: nn-code binary not installed");
        return;
    }
    let call = code_op("bug0199-symbols", "symbols", &[
        ("symbol", serde_json::json!("BUG0199_absent_symbol")),
        ("scope", serde_json::json!("crates/ha-operators/src/code_intel/nncode.rs")),
    ]);
    run_real_entry(call, 1, |r| {
        println!("BUG0199 real code.op symbols: ok={} output={}", r.ok, r.output);
        let v: Value = serde_json::from_str(&r.output).unwrap();
        assert_eq!(v["status"], "not_found");
        assert_eq!(v["language"], "rust");
        assert_eq!(v["rc"], 1);
        assert!(v.get("resultsByLanguage").is_none(), "must be truly single-language");
        assert!(v["executionTrace"]["steps"].is_array(), "{}", r.output);
    });
}

#[test]
fn bug0213_normalize_preserves_complete_diagnostic_hint() {
    let raw = serde_json::json!({
        "status": "not_found", "pattern": "a|b", "matches": [],
        "diagnosticHint": {"code": "LITERAL_PATTERN_LOOKS_REGEX", "message": "Use regex: true", "patterns": ["|", ".*", "\\.", "^"]}
    });
    let out = nncode::normalize("search", 1, &raw.to_string());
    assert!(out.delivered && !out.ok);
    let actual: Value = serde_json::from_str(&out.text).unwrap();
    assert_eq!(actual.get("diagnosticHint"), raw.get("diagnosticHint"), "{}", out.text);
}

#[test]
#[ignore = "requires the installed pinned nn-code; run explicitly for BUG0213 acceptance"]
fn bug0213_real_code_op_literal_search_preserves_diagnostic_hint() {
    assert!(real_nn_code_available(), "BUG0213 requires the installed real nn-code binary");
    let repo = repo_root_path();
    let scope = "crates/ha-operators/src/code_intel/nncode.rs";
    let raw = with_nn_code_bin(None, || {
        std::process::Command::new(nncode::resolve_binary().unwrap())
            .args(["search", "--repo", repo.to_str().unwrap(), "--scope", scope, "--pattern", "a|b", "--compact"])
            .output().unwrap()
    });
    println!("BUG0213 raw command: nn-code search --repo {} --scope {scope} --pattern 'a|b' --compact", repo.display());
    println!("BUG0213 raw rc={:?} output={}", raw.status.code(), String::from_utf8_lossy(&raw.stdout));
    assert_eq!(raw.status.code(), Some(1));
    let expected: Value = serde_json::from_slice(&raw.stdout).unwrap();
    assert!(expected.get("diagnosticHint").is_some(), "real binary must emit diagnosticHint: {expected}");
    let call = code_op("bug0213-search", "search", &[
        ("params", serde_json::json!({"pattern": "a|b", "scope": scope})),
    ]);
    run_real_entry(call, 1, |r| {
        println!("BUG0213 normalized code.op(action=search, params={{pattern:a|b,scope:{scope}}}): ok={} output={}", r.ok, r.output);
        assert!(r.ok, "not_found must be delivered: {}", r.output);
        let actual: Value = serde_json::from_str(&r.output).unwrap();
        assert_eq!(actual["status"], "not_found");
        assert_eq!(actual["pattern"], "a|b");
        assert_eq!(actual["executionTrace"]["mode"], "literal_substring");
        assert_eq!(actual.get("diagnosticHint"), expected.get("diagnosticHint"));
    });
}

#[test]
fn symbols_wildcard_precedes_binary_resolution() {
    let f = Fixture::new("symbols-wildcard");
    with_nn_code_bin(Some(&f.root.join("missing")), || {
        for name in ["*", "foo*", "fo?o"] {
            let out = nncode::execute(&["symbols".into(), "--symbol".into(), name.into()], None);
            let err = out.result.unwrap_err();
            assert!(
                err.contains("list: true") && err.contains("action: \"files\""),
                "{err}"
            );
            assert_eq!(out.status, "rejected");
        }
    });
}

#[test]
fn symbols_exact_and_list_reach_backend() {
    let f = Fixture::new("symbols-exact");
    let args = f.root.join("args");
    let bin = f.write_script(
        "nn-code",
        &FAKE_ACHIEVED_SEARCH
            .replace("__ARGS__", args.to_str().unwrap())
            .replace("__ENV__", f.root.join("env").to_str().unwrap()),
    );
    with_nn_code_bin(Some(&bin), || {
        for argv in [
            vec!["symbols", "--symbol", "alpha"],
            vec!["symbols", "--symbol", "^a.[b]+$"],
            vec!["symbols", "--list"],
        ] {
            let cli = argv.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            assert!(nncode::execute(&cli, None).ok);
            assert_eq!(fs::read_to_string(&args).unwrap(), argv.join("\n") + "\n");
        }
    });
}
