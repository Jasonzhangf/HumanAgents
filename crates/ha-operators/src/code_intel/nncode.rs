//! nn-code CLI subprocess adapter for `code.*` tools.
//! Resolves the pinned nn-code binary, injects attribution env, and normalizes the
//! compact/full JSON envelope into a single documented shape.
//! Missing binary or a version other than `2.0.0-single-table` is Fail-Closed: no built-in fallback.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Only this nn-code binary version is accepted; anything else is Fail-Closed.
pub const EXPECTED_NN_CODE_VERSION: &str = "2.0.0-single-table";
/// Attribution caller injected into every nn-code subprocess.
pub const NN_CODE_CALLER: &str = "humanagent";

/// Edge discriminant labels for `k` in `verifiedMatches` (delta 2026-12-27 §1/§2).
/// Unknown `(subcmd, k)` pairs keep the raw `k` and carry no `edge` label.
const EDGE_LABEL_ROWS: &[(&str, u64, &str)] = &[
    ("calls", 0, "call_edge"),
    ("calls", 1, "callee_edge"),
    ("value-flow", 0, "flow_origin_write"),
    ("value-flow", 1, "flow_sink_read"),
];

/// Envelope-level keys copied verbatim into the normalized output when present.
const COPIED_ENVELOPE_KEYS: &[&str] = &[
    "runId",
    "durationMs",
    "queryKind",
    "symbol",
    "language",
    "kinds",
    "resolvedAnchor",
    "terminalReason",
    "diagnosticHint",
    "provenanceCommand",
    "unverifiedCandidates",
    "unverifiedTruncated",
    "truncated",
    "skippedFiles",
    "mode",
    "executionTrace",
    "pattern",
    "looseMatches",
    "looseCount",
    "skippedExtensions",
];

/// Result of one `code.*` execution, carrying telemetry fields plus the tool payload.
pub struct Outcome {
    pub status: String,
    pub verified_count: usize,
    pub ok: bool,
    pub result: Result<String, String>,
}

impl Outcome {
    fn error(message: String) -> Self {
        Self {
            status: "error".to_string(),
            verified_count: 0,
            ok: false,
            result: Err(message),
        }
    }
}

/// Normalized nn-code envelope: `delivered=false` means the call is an error for the tool caller.
pub struct Normalized {
    pub status: String,
    pub verified_count: usize,
    pub ok: bool,
    pub delivered: bool,
    pub text: String,
}

/// Resolve the nn-code binary: `NN_CODE_BIN` first, then `$HOME/.nn-node/bin/nn-code`.
pub fn resolve_binary() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os("NN_CODE_BIN") {
        let path = PathBuf::from(explicit);
        if !path.is_file() {
            return Err(format!(
                "nn-code binary missing: {} (from NN_CODE_BIN); code.* backend is Fail-Closed",
                path.display()
            ));
        }
        return Ok(path);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is unset; cannot locate ~/.nn-node/bin/nn-code (code.* Fail-Closed)".to_string())?;
    let path = home.join(".nn-node").join("bin").join("nn-code");
    if !path.is_file() {
        return Err(format!(
            "nn-code binary missing: {}; code.* backend is Fail-Closed (no built-in fallback)",
            path.display()
        ));
    }
    Ok(path)
}

/// Verify the binary reports exactly `EXPECTED_NN_CODE_VERSION` on `--version`.
pub fn verify_version(bin: &Path) -> Result<(), String> {
    let out = Command::new(bin)
        .arg("--version")
        .output()
        .map_err(|e| format!("nn-code --version failed to spawn ({}): {e}", bin.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let version = serde_json::from_str::<Value>(stdout.trim())
        .ok()
        .and_then(|v| v.get("version").and_then(Value::as_str).map(str::to_string));
    match version {
        Some(v) if v == EXPECTED_NN_CODE_VERSION => Ok(()),
        Some(v) => Err(format!(
            "nn-code version mismatch: expected {EXPECTED_NN_CODE_VERSION}, got {v} ({}); Fail-Closed",
            bin.display()
        )),
        None => Err(format!(
            "nn-code --version produced no version field (rc={:?}, stdout={:?}); Fail-Closed",
            out.status.code(),
            stdout.trim()
        )),
    }
}

/// Execute one nn-code subcommand (`cli_args[0]` is the subcommand) and normalize its envelope.
pub fn execute(cli_args: &[String], task_id: Option<&str>) -> Outcome {
    execute_with_seatbelt(cli_args, task_id, None)
}

pub fn execute_with_seatbelt(
    cli_args: &[String],
    task_id: Option<&str>,
    seatbelt_profile: Option<&str>,
) -> Outcome {
    let subcmd = cli_args.first().map(String::as_str).unwrap_or("");
    if let Some(message) = ha_config::code_argument_rejection(subcmd, cli_args) {
        return Outcome {
            status: "rejected".into(),
            ..Outcome::error(message.into())
        };
    }
    let bin = match resolve_binary() {
        Ok(b) => b,
        Err(e) => return Outcome::error(e),
    };
    if let Err(e) = verify_version(&bin) {
        return Outcome::error(e);
    }
    let mut cmd = if let Some(profile) = seatbelt_profile {
        let mut sb = Command::new("/usr/bin/sandbox-exec");
        sb.arg("-p").arg(profile).arg(&bin);
        sb
    } else {
        Command::new(&bin)
    };
    cmd.args(cli_args);
    cmd.env("NN_CALLER", NN_CODE_CALLER);
    if let Some(task) = task_id {
        cmd.env("NN_TASK_ID", task);
    }
    if std::env::var_os("NN_NODE_HOME").is_none() {
        if let Some(home) = std::env::var_os("HOME") {
            cmd.env("NN_NODE_HOME", PathBuf::from(home).join(".nn-node"));
        }
    }
    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) => return Outcome::error(format!("nn-code {subcmd} spawn failed ({}): {e}", bin.display())),
    };
    let rc = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Outcome::error(format!(
            "nn-code {subcmd} produced empty stdout (rc={rc}): {}",
            stderr.trim()
        ));
    }
    let normalized = normalize(subcmd, rc, &stdout);
    Outcome {
        status: normalized.status,
        verified_count: normalized.verified_count,
        ok: normalized.ok,
        result: if normalized.delivered {
            Ok(normalized.text)
        } else {
            Err(normalized.text)
        },
    }
}

fn status_from_rc(rc: i32) -> &'static str {
    match rc {
        0 => "achieved",
        1 => "not_found",
        2 => "incomplete",
        4 => "rejected",
        _ => "error",
    }
}

/// Normalize one nn-code JSON envelope. `status` wins over `rc`; `rc` only fills a missing status.
pub fn normalize(subcmd: &str, rc: i32, stdout: &str) -> Normalized {
    let value: Value = match serde_json::from_str(stdout.trim()) {
        Ok(v) => v,
        Err(e) => {
            return Normalized {
                status: "error".to_string(),
                verified_count: 0,
                ok: false,
                delivered: false,
                text: format!("nn-code {subcmd} stdout is not JSON (rc={rc}): {e}"),
            }
        }
    };
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| status_from_rc(rc).to_string());
    if status == "rejected" {
        let reason = value
            .get("reasonCode")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN");
        let message = value.get("message").and_then(Value::as_str).unwrap_or("");
        return Normalized {
            status,
            verified_count: 0,
            ok: false,
            delivered: false,
            text: format!("nn-code {subcmd} rejected arguments ({reason}, rc={rc}, not retried): {message}"),
        };
    }
    if status == "error" {
        return Normalized {
            status,
            verified_count: 0,
            ok: false,
            delivered: false,
            text: format!("nn-code {subcmd} failed with rc={rc}: {}", stdout.trim()),
        };
    }
    if let Some(lang_results) = value.get("resultsByLanguage").and_then(Value::as_array) {
        return normalize_multi_lang(subcmd, rc, &value, lang_results);
    }

    let files: Vec<String> = value
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect())
        .unwrap_or_default();
    let callers: Vec<String> = value
        .get("callers")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect())
        .unwrap_or_default();

    let mut root = Map::new();
    root.insert("backend".to_string(), json!("nn-code"));
    root.insert("subcmd".to_string(), json!(subcmd));
    root.insert("status".to_string(), json!(status));
    root.insert("rc".to_string(), json!(rc));
    for key in COPIED_ENVELOPE_KEYS {
        if let Some(v) = value.get(*key) {
            root.insert((*key).to_string(), v.clone());
        }
    }
    if let Some(gaps) = value.get("gaps") {
        let non_empty = gaps.as_array().map(|a| !a.is_empty()).unwrap_or(false);
        if non_empty {
            root.insert("gaps".to_string(), gaps.clone());
        }
    }
    if !files.is_empty() {
        root.insert("files".to_string(), json!(files));
    }
    if !callers.is_empty() {
        root.insert("callers".to_string(), json!(callers));
    }

    let mut verified_count = 0usize;
    for (key, label) in [
        ("verifiedCount", "verifiedMatches"),
        ("matchCount", "matches"),
        ("symbolCount", "symbols"),
    ] {
        if let Some(count) = value.get(key).and_then(Value::as_u64) {
            root.insert(key.to_string(), json!(count));
            verified_count = count as usize;
        }
        if let Some(hits) = value.get(label).and_then(Value::as_array) {
            let mut normalized_hits = Vec::with_capacity(hits.len());
            for hit in hits {
                let Some(obj) = hit.as_object() else {
                    return Normalized {
                        status: "error".to_string(),
                        verified_count: 0,
                        ok: false,
                        delivered: false,
                        text: format!("nn-code {subcmd} {label} entry is not an object"),
                    };
                };
                if label == "symbols" {
                    normalized_hits.push(hit.clone());
                    continue;
                }
                match normalize_hit(subcmd, obj, &files, &callers) {
                    Ok(h) => normalized_hits.push(h),
                    Err(e) => {
                        return Normalized {
                            status: "error".to_string(),
                            verified_count: 0,
                            ok: false,
                            delivered: false,
                            text: format!("nn-code {subcmd} {label} normalization failed: {e}"),
                        }
                    }
                }
            }
            root.insert(label.to_string(), Value::Array(normalized_hits));
        }
    }
    if verified_count == 0 {
        verified_count = root
            .get("verifiedMatches")
            .or_else(|| root.get("matches"))
            .or_else(|| root.get("symbols"))
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
    }

    Normalized {
        status: status.clone(),
        verified_count,
        ok: status == "achieved",
        delivered: true,
        text: Value::Object(root).to_string(),
    }
}

fn normalize_multi_lang(
    subcmd: &str,
    rc: i32,
    value: &Value,
    lang_results: &[Value],
) -> Normalized {
    let total_verified = value
        .get("totalVerified")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            if total_verified > 0 {
                "achieved".to_string()
            } else if lang_results
                .iter()
                .any(|e| e.get("status").and_then(Value::as_str) == Some("incomplete"))
            {
                "incomplete".to_string()
            } else {
                status_from_rc(rc).to_string()
            }
        });

    let mut normalized_langs = Vec::with_capacity(lang_results.len());
    for entry in lang_results {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let files: Vec<String> = obj
            .get("files")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect())
            .unwrap_or_default();
        let callers: Vec<String> = obj
            .get("callers")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect())
            .unwrap_or_default();
        let mut norm_entry = obj.clone();
        for label in ["verifiedMatches", "matches"] {
            if let Some(hits) = obj.get(label).and_then(Value::as_array) {
                let mut norm_hits = Vec::with_capacity(hits.len());
                for hit in hits {
                    if let Some(hit_obj) = hit.as_object() {
                        match normalize_hit(subcmd, hit_obj, &files, &callers) {
                            Ok(h) => norm_hits.push(h),
                            Err(e) => {
                                return Normalized {
                                    status: "error".to_string(),
                                    verified_count: 0,
                                    ok: false,
                                    delivered: false,
                                    text: format!(
                                        "nn-code {subcmd} resultsByLanguage {label} normalization failed: {e}"
                                    ),
                                };
                            }
                        }
                    }
                }
                norm_entry.insert(label.to_string(), Value::Array(norm_hits));
            }
        }
        normalized_langs.push(Value::Object(norm_entry));
    }

    let mut root = Map::new();
    root.insert("backend".to_string(), json!("nn-code"));
    root.insert("subcmd".to_string(), json!(subcmd));
    root.insert("status".to_string(), json!(status));
    root.insert("rc".to_string(), json!(rc));
    root.insert("verifiedCount".to_string(), json!(total_verified));
    root.insert("totalVerified".to_string(), json!(total_verified));
    for key in ["schema", "skippedExtensions"] {
        if let Some(v) = value.get(key) {
            root.insert(key.to_string(), v.clone());
        }
    }
    root.insert("resultsByLanguage".to_string(), Value::Array(normalized_langs));

    Normalized {
        status: status.clone(),
        verified_count: total_verified,
        ok: status == "achieved",
        delivered: true,
        text: Value::Object(root).to_string(),
    }
}

fn normalize_hit(
    subcmd: &str,
    obj: &Map<String, Value>,
    files: &[String],
    callers: &[String],
) -> Result<Value, String> {
    let mut rest = obj.clone();
    let mut out = Map::new();

    if let Some(v) = rest.remove("c").or_else(|| rest.remove("col")) {
        out.insert("col".to_string(), v);
    }
    if let Some(v) = rest.remove("f") {
        let idx = v
            .as_u64()
            .ok_or_else(|| format!("compact file index is not an integer: {v}"))? as usize;
        let path = files
            .get(idx)
            .ok_or_else(|| format!("compact files[{idx}] out of range (len {})", files.len()))?;
        out.insert("file".to_string(), json!(path));
    } else if let Some(v) = rest.remove("file") {
        out.insert("file".to_string(), v);
    }
    if let Some(v) = rest.remove("l").or_else(|| rest.remove("line")) {
        out.insert("line".to_string(), v);
    }
    if let Some(v) = rest.remove("s").or_else(|| rest.remove("snippet")) {
        out.insert("snippet".to_string(), v);
    }
    if let Some(v) = rest.remove("fn") {
        match v.as_u64().and_then(|i| callers.get(i as usize)) {
            Some(name) => {
                out.insert("symbol".to_string(), json!(name));
            }
            None => {
                out.insert("fn".to_string(), v);
            }
        }
    }
    if let Some(k) = rest.get("k").and_then(Value::as_u64) {
        let row = appsdk_table_engine::find_rule(EDGE_LABEL_ROWS, |(s, d, _)| *s == subcmd && *d == k)
            .map_err(|code| format!("EDGE_LABEL_ROWS conflict: {code}"))?;
        if let Some((_, _, label)) = row {
            out.insert("edge".to_string(), json!(label));
        }
    }
    let span_unverified = match (
        rest.get("bodyStartLine").and_then(Value::as_u64),
        rest.get("bodyEndLine").and_then(Value::as_u64),
    ) {
        (Some(start), Some(end)) => start == end,
        _ => false,
    };
    for (k, v) in rest {
        out.insert(k, v);
    }
    if span_unverified {
        out.insert("bodySpanUnverified".to_string(), json!(true));
    }
    Ok(Value::Object(out))
}
