//! Dynamic tool routing for `schedule.op` (`plugin-patrol`), `exec.op` (local `exec_jobs`
//! + `plugin-zterm`), and per-plugin RPC timeout resolution.

use crate::plugin_host::PluginHost;
use crate::tools::{ToolDispatchResult, ToolExecContext};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::time::Duration;

const MIN_RPC_TIMEOUT_MS: u64 = 5_000;
const MAX_RPC_TIMEOUT_MS: u64 = 300_000;

/// Resolve plugin RPC timeout honoring positive `params["timeoutMs"]` clamped to `5s..=300s`.
pub(crate) fn resolve_plugin_rpc_timeout(plugin_id: &str, params: &Value) -> Duration {
    if let Some(ms) = params.get("timeoutMs").and_then(Value::as_u64).filter(|ms| *ms > 0) {
        return Duration::from_millis(ms.clamp(MIN_RPC_TIMEOUT_MS, MAX_RPC_TIMEOUT_MS));
    }
    let default_secs = match plugin_id {
        "plugin-zterm" => 120,
        "plugin-browser" => 90,
        "plugin-mcp" | "plugin-cua" => 60,
        _ => 30,
    };
    Duration::from_secs(default_secs)
}

/// Forward a tool call to a sidecar plugin using per-plugin timeout policy.
pub(crate) async fn forward_tool_plugin(
    plugins: &Arc<PluginHost>,
    plugin_id: &str,
    method: &str,
    params: Value,
) -> ToolDispatchResult {
    let timeout = resolve_plugin_rpc_timeout(plugin_id, &params);
    match plugins.call_rpc(plugin_id, method, params, timeout).await {
        Ok(v) => ToolDispatchResult::ok(v),
        Err(e) => ToolDispatchResult::err(json!({ "error": e, "pluginId": plugin_id })),
    }
}

/// Map `schedule.op` `op` names (canonical + short aliases) to `plugin-patrol` RPC methods.
pub(crate) fn resolve_schedule_method(raw_op: &str) -> Option<&'static str> {
    match raw_op.trim() {
        "timers.create" | "timer.create" => Some("timers.create"),
        "timers.cancel" | "timer.cancel" => Some("timers.cancel"),
        "timers.list" | "timer.list" => Some("timers.list"),
        "timers.due_check" | "timer.due_check" => Some("timers.due_check"),
        "patrol.status" | "status" => Some("patrol.status"),
        "patrol.list" | "list" => Some("patrol.list"),
        "patrol.create" | "create" => Some("patrol.create"),
        "patrol.update" | "update" => Some("patrol.update"),
        "patrol.toggle" | "toggle" => Some("patrol.toggle"),
        "patrol.delete" | "delete" => Some("patrol.delete"),
        "patrol.trigger_now" | "patrol.trigger" | "trigger" | "trigger_now" => {
            Some("patrol.trigger_now")
        }
        "patrol.emit" | "emit" => Some("patrol.emit"),
        "patrol.receive" | "receive" => Some("patrol.receive"),
        _ => None,
    }
}

/// Map remote `exec.op` `op` names (canonical + short aliases) to `plugin-zterm` RPC methods.
pub(crate) fn resolve_zterm_exec_method(raw_op: &str) -> Option<&'static str> {
    match raw_op.trim() {
        "zterm.exec" | "exec" => Some("zterm.exec"),
        "zterm.status" => Some("zterm.status"),
        "zterm.devices" | "devices" => Some("zterm.devices"),
        "zterm.sessions" | "sessions" => Some("zterm.sessions"),
        "zterm.create_session" | "create_session" => Some("zterm.create_session"),
        "zterm.close_session" | "close_session" => Some("zterm.close_session"),
        "zterm.hub_upload" | "hub_upload" | "zterm.deliver" | "deliver" => Some("zterm.hub_upload"),
        "zterm.hub_download" | "hub_download" | "zterm.hub_pull" | "hub_pull" => {
            Some("zterm.hub_download")
        }
        _ => None,
    }
}

/// Route `schedule.op` to the matching `plugin-patrol` method, auto-injecting `taskId`/`projectId`.
pub(crate) async fn exec_schedule_op(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let raw_op = args
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("patrol.status");
    let Some(method) = resolve_schedule_method(raw_op) else {
        return ToolDispatchResult::err(json!({
            "error": format!("unsupported schedule.op `{raw_op}`"),
            "op": raw_op,
        }));
    };
    let mut params = args.clone();
    if let Some(obj) = params.as_object_mut() {
        obj.entry("taskId".to_string())
            .or_insert_with(|| json!(ctx.task_id));
        if let Some(ref pid) = ctx.project_id {
            obj.entry("projectId".to_string())
                .or_insert_with(|| json!(pid));
        }
    }
    forward_tool_plugin(&ctx.plugins, "plugin-patrol", method, params).await
}

/// Query local managed exec jobs from `ctx.exec_jobs` with optional `jobId`/`taskId` filters.
pub(crate) fn query_local_exec_jobs(args: &Value, ctx: &ToolExecContext) -> ToolDispatchResult {
    let job_filter = args
        .get("jobId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let task_filter = args
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let guard = match ctx.exec_jobs.lock() {
        Ok(g) => g,
        Err(_) => {
            return ToolDispatchResult::err(json!({ "error": "exec_jobs lock poisoned" }));
        }
    };
    let jobs: Vec<Value> = guard
        .values()
        .filter(|j| job_filter.is_none_or(|id| j.job_id == id))
        .filter(|j| task_filter.is_none_or(|tid| j.task_id == tid))
        .filter_map(|j| serde_json::to_value(j).ok())
        .collect();
    ToolDispatchResult::ok(json!({ "jobs": jobs, "count": jobs.len() }))
}

/// Route `exec.op`: local `status`/`list`/`jobs` read `ctx.exec_jobs`; remote ops go to `plugin-zterm`.
pub(crate) async fn exec_managed_or_zterm_op(
    args: &Value,
    ctx: &ToolExecContext,
) -> ToolDispatchResult {
    let raw_op = args.get("op").and_then(Value::as_str).unwrap_or("list");
    if matches!(raw_op.trim(), "status" | "list" | "jobs") {
        return query_local_exec_jobs(args, ctx);
    }
    let Some(method) = resolve_zterm_exec_method(raw_op) else {
        return ToolDispatchResult::err(json!({
            "error": format!("unsupported exec.op `{raw_op}`"),
            "op": raw_op,
        }));
    };
    forward_tool_plugin(&ctx.plugins, "plugin-zterm", method, args.clone()).await
}

// ---------------------------------------------------------------------------
// Table-driven `code.op` routing to real `nn-code` CLI (11 subcommands)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NnCodeOpSpec {
    pub op: &'static str,
    pub subcmd: &'static str,
    pub required_flag: Option<&'static str>,
    pub allow_fallback_scan: bool,
}

// @table:protocols object=NnCodeOpSpec module=tool_routing
pub(crate) const NN_CODE_OP_TABLE: &[NnCodeOpSpec] = &[
    NnCodeOpSpec { op: "search", subcmd: "search", required_flag: Some("--pattern"), allow_fallback_scan: true },
    NnCodeOpSpec { op: "symbols", subcmd: "symbols", required_flag: None, allow_fallback_scan: false },
    NnCodeOpSpec { op: "discover-verify", subcmd: "discover-verify", required_flag: Some("--symbol"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "discover_verify", subcmd: "discover-verify", required_flag: Some("--symbol"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "calls", subcmd: "calls", required_flag: Some("--symbol"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "value-flow", subcmd: "value-flow", required_flag: Some("--symbol"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "value_flow", subcmd: "value-flow", required_flag: Some("--symbol"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "unused", subcmd: "unused", required_flag: Some("--symbol"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "ast", subcmd: "ast", required_flag: Some("--pattern"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "check", subcmd: "check", required_flag: None, allow_fallback_scan: false },
    NnCodeOpSpec { op: "files", subcmd: "files", required_flag: None, allow_fallback_scan: false },
    NnCodeOpSpec { op: "slice", subcmd: "slice", required_flag: Some("--range"), allow_fallback_scan: false },
    NnCodeOpSpec { op: "diff-impact", subcmd: "diff-impact", required_flag: None, allow_fallback_scan: false },
    NnCodeOpSpec { op: "diff_impact", subcmd: "diff-impact", required_flag: None, allow_fallback_scan: false },
];

fn push_opt_str(cli: &mut Vec<String>, args: &Value, keys: &[&str], flag: &str) {
    if let Some(v) = crate::tools::first_non_empty_str(args, keys) {
        cli.push(flag.to_string());
        cli.push(v.to_string());
    }
}

fn push_opt_num(cli: &mut Vec<String>, args: &Value, key: &str, flag: &str) {
    if let Some(n) = args.get(key).and_then(Value::as_u64) {
        cli.push(flag.to_string());
        cli.push(n.to_string());
    }
}

fn push_opt_bool(cli: &mut Vec<String>, args: &Value, key: &str, flag: &str) {
    if args.get(key).and_then(Value::as_bool) == Some(true) {
        cli.push(flag.to_string());
    }
}

pub(crate) fn build_nn_code_args(
    spec: &NnCodeOpSpec,
    args: &Value,
    repo_dir: &str,
) -> Result<Vec<String>, String> {
    let mut cli = vec![spec.subcmd.to_string(), "--repo".to_string(), repo_dir.to_string()];
    match spec.subcmd {
        "search" => {
            let Some(pat) = crate::tools::first_non_empty_str(args, &["pattern", "query", "symbol"]) else {
                return Err("code.op `search` requires `pattern` (or `query`)".to_string());
            };
            cli.extend(["--pattern".to_string(), pat.to_string()]);
            push_opt_str(&mut cli, args, &["scope"], "--scope");
            push_opt_bool(&mut cli, args, "regex", "--regex");
            push_opt_bool(&mut cli, args, "word", "--word");
            push_opt_str(&mut cli, args, &["language", "lang"], "--language");
            push_opt_num(&mut cli, args, "maxResults", "--max-results");
        }
        "symbols" => {
            if let Some(sym) = crate::tools::first_non_empty_str(args, &["symbol", "query"]) {
                cli.extend(["--symbol".to_string(), sym.to_string()]);
            } else {
                cli.push("--list".to_string());
            }
            push_opt_str(&mut cli, args, &["scope"], "--scope");
            push_opt_str(&mut cli, args, &["language", "lang"], "--language");
            push_opt_bool(&mut cli, args, "declarationsOnly", "--declarations-only");
            push_opt_num(&mut cli, args, "maxResults", "--max-results");
        }
        "discover-verify" | "unused" => {
            let Some(sym) = crate::tools::first_non_empty_str(args, &["symbol", "query"]) else {
                return Err(format!("code.op `{}` requires `symbol`", spec.subcmd));
            };
            cli.extend(["--symbol".to_string(), sym.to_string()]);
            push_opt_bool(&mut cli, args, "ignoreTests", "--ignore-tests");
        }
        "calls" | "value-flow" => {
            let Some(sym) = crate::tools::first_non_empty_str(args, &["symbol", "query"]) else {
                return Err(format!("code.op `{}` requires `symbol`", spec.subcmd));
            };
            cli.extend(["--symbol".to_string(), sym.to_string()]);
            push_opt_str(&mut cli, args, &["direction"], "--direction");
            push_opt_num(&mut cli, args, "maxDepth", "--max-depth");
            push_opt_str(&mut cli, args, &["anchorFile"], "--anchor-file");
            push_opt_num(&mut cli, args, "anchorLine", "--anchor-line");
            push_opt_bool(&mut cli, args, "ignoreTests", "--ignore-tests");
        }
        "ast" => {
            let Some(pat) = crate::tools::first_non_empty_str(args, &["pattern", "query"]) else {
                return Err("code.op `ast` requires `pattern`".to_string());
            };
            cli.extend(["--pattern".to_string(), pat.to_string()]);
            push_opt_str(&mut cli, args, &["scope"], "--scope");
            push_opt_str(&mut cli, args, &["language", "lang"], "--language");
            push_opt_str(&mut cli, args, &["selector"], "--selector");
            push_opt_str(&mut cli, args, &["strictness"], "--strictness");
            push_opt_num(&mut cli, args, "maxResults", "--max-results");
        }
        "check" => {
            if args.get("staged").and_then(Value::as_bool) == Some(true) {
                cli.push("--staged".to_string());
            } else if let Some(rev) = crate::tools::first_non_empty_str(args, &["rev"]) {
                cli.extend(["--rev".to_string(), rev.to_string()]);
            } else {
                cli.push("--all-files".to_string());
            }
            push_opt_str(&mut cli, args, &["scope"], "--scope");
            push_opt_str(&mut cli, args, &["rule"], "--rule");
        }
        "files" => {
            push_opt_str(&mut cli, args, &["scope"], "--scope");
            push_opt_str(&mut cli, args, &["glob"], "--glob");
            push_opt_str(&mut cli, args, &["ext"], "--ext");
            push_opt_num(&mut cli, args, "depth", "--depth");
            push_opt_bool(&mut cli, args, "tree", "--tree");
            push_opt_num(&mut cli, args, "maxResults", "--max-results");
        }
        "slice" => {
            let Some(range) = crate::tools::first_non_empty_str(args, &["range"]) else {
                return Err("code.op `slice` requires `range` (e.g. path/to/file.rs:10-40)".to_string());
            };
            cli.extend(["--range".to_string(), range.to_string()]);
            push_opt_num(&mut cli, args, "maxTotalLines", "--max-total-lines");
        }
        "diff-impact" => {
            push_opt_str(&mut cli, args, &["rev"], "--rev");
            push_opt_str(&mut cli, args, &["scope"], "--scope");
            push_opt_num(&mut cli, args, "maxDepth", "--max-depth");
        }
        _ => {
            return Err(format!("unsupported nn-code subcommand `{}`", spec.subcmd));
        }
    }
    cli.push("--compact".to_string());
    Ok(cli)
}

fn find_nn_code_bin() -> Option<std::path::PathBuf> {
    if let Ok(home) = std::env::var("HOME") {
        let local = std::path::PathBuf::from(home).join(".local/bin/nn-code");
        if local.is_file() {
            return Some(local);
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("nn-code"))
            .find(|p| p.is_file())
    })
}

/// Dispatch `code.op` to real `nn-code` CLI using `NN_CODE_OP_TABLE`.
pub(crate) async fn exec_code_op(args: &Value, ws: &std::path::Path) -> ToolDispatchResult {
    let raw_op = args
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("search");
    let Some(spec) = appsdk_table_engine::find_rule(NN_CODE_OP_TABLE, |r| r.op == raw_op)
        .ok()
        .flatten()
    else {
        let supported: Vec<&str> = NN_CODE_OP_TABLE.iter().map(|r| r.op).collect();
        return ToolDispatchResult::err(json!({
            "error": format!("unsupported code.op `{raw_op}`"),
            "supportedOps": supported,
        }));
    };
    let repo_path = crate::tools::first_non_empty_str(args, &["repo"])
        .map(|r| crate::tools::resolve_ws_path(ws, r))
        .unwrap_or_else(|| ws.to_path_buf());
    if let Err(code) = crate::tools::check_path_safety(&repo_path) {
        return ToolDispatchResult::err(json!({ "error": code, "repo": repo_path.display().to_string() }));
    }
    let repo_str = repo_path.display().to_string();
    let cli_args = match build_nn_code_args(spec, args, &repo_str) {
        Ok(a) => a,
        Err(msg) => {
            return ToolDispatchResult::err(json!({
                "error": msg,
                "op": spec.subcmd,
                "requiredFlag": spec.required_flag,
            }));
        }
    };
    let Some(nn_code) = find_nn_code_bin() else {
        if spec.allow_fallback_scan {
            let query = crate::tools::first_non_empty_str(args, &["pattern", "query", "symbol"]).unwrap_or("");
            let matches = crate::tools::simple_text_search(&repo_path, query, 40);
            return ToolDispatchResult::ok(json!({
                "op": spec.subcmd,
                "query": query,
                "matches": matches,
                "engine": "workspace_scan",
                "hint": "nn-code binary not found; install ~/.local/bin/nn-code for AST/call-graph/value-flow analysis.",
            }));
        }
        return ToolDispatchResult::err(json!({
            "error": "NN_CODE_NOT_FOUND: ~/.local/bin/nn-code is unavailable",
            "op": spec.subcmd,
        }));
    };
    let mut cmd = tokio::process::Command::new(&nn_code);
    cmd.args(&cli_args);
    match tokio::time::timeout(Duration::from_secs(30), cmd.output()).await {
        Ok(Ok(out)) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let parsed = serde_json::from_str::<Value>(&text)
                .unwrap_or_else(|_| json!({ "raw": text.trim() }));
            ToolDispatchResult::ok(parsed)
        }
        Ok(Ok(out)) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            ToolDispatchResult::err(json!({
                "error": "NN_CODE_EXIT_NONZERO",
                "op": spec.subcmd,
                "exitCode": out.status.code(),
                "stderr": stderr,
                "stdout": stdout,
            }))
        }
        Ok(Err(err)) => ToolDispatchResult::err(json!({
            "error": format!("NN_CODE_SPAWN_FAILED: {err}"),
            "op": spec.subcmd,
        })),
        Err(_) => ToolDispatchResult::err(json!({
            "error": "NN_CODE_TIMEOUT_30S",
            "op": spec.subcmd,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_plugin_rpc_timeout_honors_defaults_and_clamps_override() {
        let empty = json!({});
        assert_eq!(resolve_plugin_rpc_timeout("plugin-zterm", &empty), Duration::from_secs(120));
        assert_eq!(resolve_plugin_rpc_timeout("plugin-browser", &empty), Duration::from_secs(90));
        assert_eq!(resolve_plugin_rpc_timeout("plugin-mcp", &empty), Duration::from_secs(60));
        assert_eq!(resolve_plugin_rpc_timeout("plugin-cua", &empty), Duration::from_secs(60));
        assert_eq!(resolve_plugin_rpc_timeout("plugin-patrol", &empty), Duration::from_secs(30));

        assert_eq!(
            resolve_plugin_rpc_timeout("plugin-zterm", &json!({ "timeoutMs": 100 })),
            Duration::from_millis(5_000)
        );
        assert_eq!(
            resolve_plugin_rpc_timeout("plugin-zterm", &json!({ "timeoutMs": 999_999 })),
            Duration::from_millis(300_000)
        );
        assert_eq!(
            resolve_plugin_rpc_timeout("plugin-browser", &json!({ "timeoutMs": 45_000 })),
            Duration::from_millis(45_000)
        );
    }

    #[test]
    fn schedule_and_exec_method_maps_cover_canonical_aliases_and_reject_unknown() {
        for (input, expected) in [
            ("timers.create", "timers.create"),
            ("timer.create", "timers.create"),
            ("timers.cancel", "timers.cancel"),
            ("timers.list", "timers.list"),
            ("timers.due_check", "timers.due_check"),
            ("patrol.status", "patrol.status"),
            ("status", "patrol.status"),
            ("list", "patrol.list"),
            ("create", "patrol.create"),
            ("update", "patrol.update"),
            ("toggle", "patrol.toggle"),
            ("delete", "patrol.delete"),
            ("trigger", "patrol.trigger_now"),
            ("patrol.trigger_now", "patrol.trigger_now"),
            ("emit", "patrol.emit"),
            ("receive", "patrol.receive"),
        ] {
            assert_eq!(resolve_schedule_method(input), Some(expected), "schedule {input}");
        }
        assert_eq!(resolve_schedule_method("bogus.op"), None);

        for (input, expected) in [
            ("zterm.exec", "zterm.exec"),
            ("exec", "zterm.exec"),
            ("zterm.status", "zterm.status"),
            ("devices", "zterm.devices"),
            ("sessions", "zterm.sessions"),
            ("create_session", "zterm.create_session"),
            ("close_session", "zterm.close_session"),
            ("hub_upload", "zterm.hub_upload"),
            ("zterm.deliver", "zterm.hub_upload"),
            ("hub_pull", "zterm.hub_download"),
            ("zterm.hub_pull", "zterm.hub_download"),
        ] {
            assert_eq!(resolve_zterm_exec_method(input), Some(expected), "zterm {input}");
        }
        assert_eq!(resolve_zterm_exec_method("unknown.exec"), None);
    }

    #[test]
    fn resolve_plugin_rpc_timeout_treats_zero_as_default() {
        assert_eq!(
            resolve_plugin_rpc_timeout("plugin-patrol", &json!({ "timeoutMs": 0 })),
            Duration::from_secs(30)
        );
        assert_eq!(
            resolve_plugin_rpc_timeout("plugin-patrol", &json!({ "timeoutMs": 1000 })),
            Duration::from_secs(5)
        );
    }

    #[tokio::test]
    async fn exec_op_local_jobs_filters_by_job_id_and_task_id() {
        let dir = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("mini-tool-route-{}", crate::util::now_ms()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let plugins = PluginHost::new(dir.clone()).expect("plugin host");
        let mut jobs = std::collections::BTreeMap::new();
        for (jid, tid) in [("j1", "t1"), ("j2", "t2")] {
            jobs.insert(
                jid.to_string(),
                mini_config::ManagedExecJob {
                    job_id: jid.to_string(),
                    task_id: tid.to_string(),
                    command: "echo ok".to_string(),
                    cwd: None,
                    status: "completed".to_string(),
                    pid: None,
                    exit_code: Some(0),
                    started_at: "2027-01-01T00:00:00Z".to_string(),
                    finished_at: Some("2027-01-01T00:00:01Z".to_string()),
                    extra: std::collections::BTreeMap::new(),
                },
            );
        }
        let mut cfg = crate::runtime::MiniRuntimeConfig::for_data_root(dir.clone());
        cfg.provider_mode = crate::dag_executor::ProviderMode::FakeEcho;
        let rt = crate::runtime::MiniRuntime::boot(cfg).await.expect("boot");
        let ctx = ToolExecContext {
            task_id: "t1".into(),
            agent_key: "global:ceo".into(),
            project_id: Some("demo".into()),
            workspace_root: dir.clone(),
            data_root: dir.clone(),
            plugins,
            exec_jobs: Arc::new(std::sync::Mutex::new(jobs)),
            hooks: rt as Arc<dyn crate::tools::ToolRuntimeHooks>,
        };

        let all = exec_managed_or_zterm_op(&json!({ "op": "list" }), &ctx).await;
        assert!(all.ok);
        assert_eq!(all.output["count"], 2);

        let by_job = exec_managed_or_zterm_op(&json!({ "op": "status", "jobId": "j2" }), &ctx).await;
        assert!(by_job.ok);
        assert_eq!(by_job.output["count"], 1);
        assert_eq!(by_job.output["jobs"][0]["jobId"], "j2");

        let by_task = exec_managed_or_zterm_op(&json!({ "op": "jobs", "taskId": "t1" }), &ctx).await;
        assert!(by_task.ok);
        assert_eq!(by_task.output["count"], 1);
        assert_eq!(by_task.output["jobs"][0]["taskId"], "t1");

        let bad_exec = exec_managed_or_zterm_op(&json!({ "op": "nonexistent" }), &ctx).await;
        assert!(!bad_exec.ok);
        let bad_sched = exec_schedule_op(&json!({ "op": "nonexistent" }), &ctx).await;
        assert!(!bad_sched.ok);

        if let Err(e) = std::fs::remove_dir_all(&dir) {
            eprintln!("cleanup warning: {e}");
        }
    }
}
