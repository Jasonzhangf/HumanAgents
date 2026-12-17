use crate::context_op::{
    assemble_static_system_prompt_for_role_id, build_checkpoints_reference_message,
    build_memory_reference_message, build_prompt_cache_key,
};
use crate::error_sample_op::redact_secret_text;
use ha_types::{CheckpointData, ConsoleAgentRole, ModelUsage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SAMPLE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSampleResponse {
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_turn_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ModelUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Full redacted wire-level model request/response sample persisted when sample capture is enabled.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSampleRecord {
    pub sample_id: String,
    pub ts: String,
    pub ts_ms: i64,
    pub protocol: String,
    pub url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub request_body: Value,
    pub response: ModelSampleResponse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairCacheDiff {
    pub cache_key: String,
    pub prev_file: String,
    pub curr_file: String,
    pub tools_identical: bool,
    pub instructions_identical: bool,
    pub matched_input_messages: usize,
    pub prev_input_messages: usize,
    pub common_prefix_chars: usize,
    pub prev_total_chars: usize,
    pub theoretical_prefix_hit_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_cache_hit_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_divergence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleCacheAuditReport {
    pub scanned_files: usize,
    pub valid_samples: usize,
    pub cache_key_groups: usize,
    pub compared_pairs: usize,
    pub pairs_with_tools_match: usize,
    pub pairs_with_instructions_match: usize,
    pub avg_theoretical_prefix_hit_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_actual_cache_hit_pct: Option<f64>,
    pub pairs: Vec<PairCacheDiff>,
}

fn is_sensitive_header(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("authorization")
        || low.contains("api-key")
        || low.contains("apikey")
        || low.contains("cookie")
        || low.contains("secret")
        || low.contains("token")
}

pub fn redact_headers(headers: &[(String, String)]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in headers {
        let val = if is_sensitive_header(k) {
            "[REDACTED]".to_string()
        } else {
            redact_secret_text(v)
        };
        out.insert(k.clone(), val);
    }
    out
}

/// Resolves the sample capture directory if explicitly enabled via `HUMANAGENT_SAMPLE_DIR`
/// or `HUMANAGENT_CAPTURE_MODEL_SAMPLES=1` (defaults to `~/.humanagent/debug/model-samples`).
pub fn resolve_sample_capture_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("HUMANAGENT_SAMPLE_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let enabled = std::env::var("HUMANAGENT_CAPTURE_MODEL_SAMPLES")
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if !enabled {
        return None;
    }
    let home = std::env::var("HOME").ok()?;
    Some(PathBuf::from(home).join(".humanagent").join("debug").join("model-samples"))
}

fn set_owner_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

/// Persists a redacted request/response sample to `base_dir/YYYY-MM-DD/<ts_ms>-<seq>-<key>.json`.
pub fn write_model_sample(
    base_dir: &Path,
    protocol: &str,
    url: &str,
    model: &str,
    cache_key: Option<&str>,
    headers: &[(String, String)],
    request_body: &Value,
    response: ModelSampleResponse,
) -> Option<PathBuf> {
    let now = chrono::Utc::now();
    let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let ts_ms = now.timestamp_millis();
    let day = now.format("%Y-%m-%d").to_string();
    let seq = SAMPLE_SEQ.fetch_add(1, Ordering::Relaxed);
    let slug: String = cache_key
        .unwrap_or("no-key")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(48)
        .collect();
    let sample_id = format!("{ts_ms}-{seq:04}-{slug}");
    let day_dir = base_dir.join(&day);
    std::fs::create_dir_all(&day_dir).ok()?;
    let path = day_dir.join(format!("{sample_id}.json"));

    let mut clean_resp = response;
    if let Some(err) = clean_resp.error.take() {
        clean_resp.error = Some(redact_secret_text(&err));
    }

    let record = ModelSampleRecord {
        sample_id,
        ts,
        ts_ms,
        protocol: protocol.to_string(),
        url: redact_secret_text(url),
        model: model.to_string(),
        cache_key: cache_key.map(ToString::to_string),
        headers: redact_headers(headers),
        request_body: request_body.clone(),
        response: clean_resp,
    };
    let json_text = serde_json::to_string_pretty(&record).ok()?;
    std::fs::write(&path, json_text).ok()?;
    set_owner_only(&path);
    Some(path)
}

/// Returns `true` when redacted wire-level model sample capture is enabled by env vars.
pub fn is_sample_capture_enabled() -> bool {
    resolve_sample_capture_dir().is_some()
}

/// Captures a redacted wire-level model sample ONLY when explicitly enabled by env vars.
pub fn capture_model_sample_if_enabled(
    protocol: &str,
    url: &str,
    model: &str,
    cache_key: Option<&str>,
    headers: &[(String, String)],
    request_body: &Value,
    response: ModelSampleResponse,
) -> Option<PathBuf> {
    let dir = resolve_sample_capture_dir()?;
    write_model_sample(&dir, protocol, url, model, cache_key, headers, request_body, response)
}

struct NormalizedSample {
    file: String,
    sort_key: (i64, String),
    cache_key: String,
    tools: String,
    instructions: String,
    inputs: Vec<String>,
    actual_cache_hit_pct: Option<f64>,
}

fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let p = ent.path();
        if p.is_dir() {
            collect_json_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("json") {
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if fname == "manifest.json" || fname == "provider-response.json" {
                continue;
            }
            out.push(p);
        }
    }
}

fn parse_normalized_sample(path: &Path) -> Option<NormalizedSample> {
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let obj = val.as_object()?;

    // Support both HumanAgent `ModelSampleRecord` (`requestBody`) and RCC `client-request.json` (`body` / root)
    let (ts_ms, cache_key, body, usage_hit) = if let Some(req_body) = obj.get("requestBody") {
        let ts = obj.get("tsMs").and_then(|v| v.as_i64()).unwrap_or(0);
        let ck = obj
            .get("cacheKey")
            .and_then(|v| v.as_str())
            .or_else(|| req_body.get("prompt_cache_key").and_then(|v| v.as_str()))
            .unwrap_or("no-key")
            .to_string();
        let hit = obj.get("response").and_then(|r| r.get("usage")).and_then(|u| {
            let inp = u.get("inputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
            let cached = u.get("cachedInputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
            if inp > 0 {
                Some((cached as f64) * 100.0 / (inp as f64))
            } else {
                None
            }
        });
        (ts, ck, req_body, hit)
    } else {
        let req_body = obj.get("body").or_else(|| obj.get("request")).unwrap_or(&val);
        if !req_body.is_object()
            || (req_body.get("input").is_none() && req_body.get("messages").is_none())
        {
            return None;
        }
        let ck = req_body
            .get("prompt_cache_key")
            .and_then(|v| v.as_str())
            .filter(|s| *s != "[REDACTED]")
            .or_else(|| req_body.get("model").and_then(|v| v.as_str()))
            .unwrap_or("unknown")
            .to_string();
        (0, ck, req_body, None)
    };

    let tools = body
        .get("tools")
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .unwrap_or_default();
    let instructions = body
        .get("instructions")
        .or_else(|| body.get("system"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => serde_json::to_string(other).unwrap_or_default(),
        })
        .unwrap_or_default();
    let arr = body
        .get("input")
        .or_else(|| body.get("messages"))
        .and_then(|v| v.as_array())?;
    let inputs: Vec<String> = arr
        .iter()
        .map(|item| serde_json::to_string(item).unwrap_or_default())
        .collect();

    let file_str = path.display().to_string();
    Some(NormalizedSample {
        sort_key: (ts_ms, file_str.clone()),
        file: file_str,
        cache_key,
        tools,
        instructions,
        inputs,
        actual_cache_hit_pct: usage_hit,
    })
}

fn common_prefix_chars(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(ca, cb)| ca == cb).count()
}

fn snippet_at_char(s: &str, start: usize, len: usize) -> String {
    s.chars().skip(start).take(len).collect()
}

/// Scans a directory of saved model samples (HumanAgent or RCC `codex-samples`) and audits
/// byte-level prefix stability across consecutive requests sharing the same `cacheKey`.
pub fn analyze_sample_dir(dir: &Path) -> SampleCacheAuditReport {
    let mut files = Vec::new();
    collect_json_files(dir, &mut files);
    let scanned_files = files.len();

    let mut groups: BTreeMap<String, Vec<NormalizedSample>> = BTreeMap::new();
    let mut valid_samples = 0usize;
    for f in &files {
        if let Some(s) = parse_normalized_sample(f) {
            valid_samples += 1;
            groups.entry(s.cache_key.clone()).or_default().push(s);
        }
    }

    let mut pairs = Vec::new();
    let mut tools_ok = 0usize;
    let mut instr_ok = 0usize;
    let mut sum_theory = 0.0f64;
    let mut sum_actual = 0.0f64;
    let mut cnt_actual = 0usize;

    for (ck, mut list) in groups {
        list.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
        for w in list.windows(2) {
            let prev = &w[0];
            let curr = &w[1];
            let tools_identical = prev.tools == curr.tools;
            let instructions_identical = prev.instructions == curr.instructions;
            if tools_identical {
                tools_ok += 1;
            }
            if instructions_identical {
                instr_ok += 1;
            }

            let prev_total_chars = prev.tools.chars().count()
                + prev.instructions.chars().count()
                + prev.inputs.iter().map(|s| s.chars().count()).sum::<usize>();

            let mut matched_chars = 0usize;
            let mut matched_msgs = 0usize;
            let mut first_div: Option<String> = None;

            if !tools_identical {
                let cp = common_prefix_chars(&prev.tools, &curr.tools);
                matched_chars += cp;
                first_div = Some(format!(
                    "tools diverged at char {cp}: prev={:?} curr={:?}",
                    snippet_at_char(&prev.tools, cp, 48),
                    snippet_at_char(&curr.tools, cp, 48)
                ));
            } else {
                matched_chars += prev.tools.chars().count();
                if !instructions_identical {
                    let cp = common_prefix_chars(&prev.instructions, &curr.instructions);
                    matched_chars += cp;
                    first_div = Some(format!(
                        "instructions diverged at char {cp}: prev={:?} curr={:?}",
                        snippet_at_char(&prev.instructions, cp, 48),
                        snippet_at_char(&curr.instructions, cp, 48)
                    ));
                } else {
                    matched_chars += prev.instructions.chars().count();
                    for (idx, p_msg) in prev.inputs.iter().enumerate() {
                        match curr.inputs.get(idx) {
                            Some(c_msg) if c_msg == p_msg => {
                                matched_chars += p_msg.chars().count();
                                matched_msgs += 1;
                            }
                            Some(c_msg) => {
                                let cp = common_prefix_chars(p_msg, c_msg);
                                matched_chars += cp;
                                first_div = Some(format!(
                                    "input[{idx}] diverged at char {cp}: prev={:?} curr={:?}",
                                    snippet_at_char(p_msg, cp, 48),
                                    snippet_at_char(c_msg, cp, 48)
                                ));
                                break;
                            }
                            None => {
                                first_div = Some(format!(
                                    "input truncated at index {idx} (prev had {} msgs, curr has {})",
                                    prev.inputs.len(),
                                    curr.inputs.len()
                                ));
                                break;
                            }
                        }
                    }
                }
            }

            let pct = if prev_total_chars > 0 {
                (matched_chars as f64) * 100.0 / (prev_total_chars as f64)
            } else {
                100.0
            };
            sum_theory += pct;
            if let Some(a) = curr.actual_cache_hit_pct {
                sum_actual += a;
                cnt_actual += 1;
            }
            pairs.push(PairCacheDiff {
                cache_key: ck.clone(),
                prev_file: prev.file.clone(),
                curr_file: curr.file.clone(),
                tools_identical,
                instructions_identical,
                matched_input_messages: matched_msgs,
                prev_input_messages: prev.inputs.len(),
                common_prefix_chars: matched_chars,
                prev_total_chars,
                theoretical_prefix_hit_pct: (pct * 10.0).round() / 10.0,
                actual_cache_hit_pct: curr.actual_cache_hit_pct.map(|v| (v * 10.0).round() / 10.0),
                first_divergence: first_div,
            });
        }
    }

    let compared_pairs = pairs.len();
    SampleCacheAuditReport {
        scanned_files,
        valid_samples,
        cache_key_groups: pairs
            .iter()
            .map(|p| p.cache_key.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        compared_pairs,
        pairs_with_tools_match: tools_ok,
        pairs_with_instructions_match: instr_ok,
        avg_theoretical_prefix_hit_pct: if compared_pairs > 0 {
            ((sum_theory / compared_pairs as f64) * 10.0).round() / 10.0
        } else {
            0.0
        },
        avg_actual_cache_hit_pct: if cnt_actual > 0 {
            Some(((sum_actual / cnt_actual as f64) * 10.0).round() / 10.0)
        } else {
            None
        },
        pairs,
    }
}

/// Runs a zero-network dry-run that constructs realistic multi-turn & multi-step Codex/Responses
/// payloads using HumanAgent's real context operators, writes them as samples under `out_dir`,
/// and audits prefix stability with `analyze_sample_dir`.
pub fn run_synthetic_cache_dryrun(out_dir: &Path) -> SampleCacheAuditReport {
    let _ = std::fs::create_dir_all(out_dir);
    let ck = build_prompt_cache_key(
        Some("proj-dryrun"),
        ConsoleAgentRole::Explicit,
        None,
        "turn",
        Some("task-dryrun"),
    );
    let static_sys = assemble_static_system_prompt_for_role_id(
        "explicit",
        &"# HumanAgent Runtime Prompt\n\n\
          You are HumanAgent (`Project Explicit Agent`), an autonomous always-on agent running on the native Rust runtime.\n\n\
          ## Core Principles\n\
          - Mainline Only & Single Owner: Stay strictly on the latest user goal; fix root causes at their single authoritative owner.\n\
          - Minimal Workflow: Simple Q&A finishes in one pass; engineering fans out parallel Workers -> independent Reviewer.\n\
          - Built-in Code Intel First: Default to code.search, code.symbols, code.calls, code.value_flow, code.query, and read_file.\n\
          - Ticket & Bug Discipline: Locate or file Bug/Feature records before issuing engineering Tickets; verify real evidence before resolving.\n\
          - Board & Priority Inbox: Inspect live tasks and Priority Inbox in a single pass without polling stale task IDs.\n\
          - Autonomous Adjudication: Verify facts directly via read-only tools and decide internal engineering escalations without punting to the user.\n\
          - Clean Human Communication: Reply in concise natural language on the same channel without leaking internal IDs or protocol jargon.\n"
            .repeat(3),
        None,
        None,
    );
    let mem_msg = build_memory_reference_message("# Project Memory\n- Rule 1: Keep prefix stable.")
        .unwrap_or_default();
    let directive = "Implement feature X and verify tests.";

    let mk_ckpt = |id: &str, title: &str, summary: &str| CheckpointData {
        checkpoint_id: id.into(),
        turn_count: 1,
        outcome: "succeeded".into(),
        title: title.into(),
        summary: summary.into(),
        detail: String::new(),
        created_at: "2026-12-05T15:00:00Z".into(),
        compressed: None,
        recovery_state: None,
    };
    let c1 = mk_ckpt("ckpt-1", "Read architecture", "Located owner in context_op.rs");
    let c2 = mk_ckpt("ckpt-2", "Add unit tests", "Added append-only prefix tests");

    let tools = json!([
        { "type": "function", "name": "file__read", "description": "Read file", "parameters": { "type": "object" } },
        { "type": "function", "name": "shell__exec", "description": "Run shell", "parameters": { "type": "object" } }
    ]);

    // Turn 1, Step 1
    let ckpt_t1 = build_checkpoints_reference_message(&[c1.clone()]).unwrap_or_default();
    let req1 = json!({
        "model": "gpt-6.2-sol",
        "store": false,
        "stream": true,
        "instructions": static_sys,
        "prompt_cache_key": ck,
        "tools": tools,
        "input": [
            { "role": "user", "content": mem_msg },
            { "role": "user", "content": directive },
            { "role": "user", "content": ckpt_t1 },
            { "role": "user", "content": "[Turn 1 / Step 1 | 2026-12-05 15:00 UTC]" }
        ]
    });
    let _ = write_model_sample(
        out_dir,
        "codex-responses",
        "https://chatgpt.com/backend-api/codex/responses",
        "gpt-6.2-sol",
        Some(&ck),
        &[
            ("authorization".into(), "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig".into()),
            ("session-id".into(), ck.clone()),
            ("thread-id".into(), ck.clone()),
        ],
        &req1,
        ModelSampleResponse {
            status: 200,
            response_turn_state: Some("sticky-turn-1".into()),
            usage: Some(ModelUsage {
                input_tokens: Some(10_000),
                output_tokens: Some(200),
                cached_input_tokens: Some(0),
                total_tokens: Some(10_200),
            }),
            finish_reason: Some("tool_calls".into()),
            error: None,
        },
    );

    // Turn 1, Step 2 (append-only after tool call + tool error)
    let req2 = json!({
        "model": "gpt-6.2-sol",
        "store": false,
        "stream": true,
        "instructions": static_sys,
        "prompt_cache_key": ck,
        "tools": tools,
        "input": [
            { "role": "user", "content": mem_msg },
            { "role": "user", "content": directive },
            { "role": "user", "content": ckpt_t1 },
            { "role": "user", "content": "[Turn 1 / Step 1 | 2026-12-05 15:00 UTC]" },
            { "type": "function_call", "call_id": "c1", "name": "shell__exec", "arguments": "{\"cmd\":\"cargo test\"}" },
            { "type": "function_call_output", "call_id": "c1", "output": "[tool=shell ok=false] test failed" }
        ]
    });
    let _ = write_model_sample(
        out_dir,
        "codex-responses",
        "https://chatgpt.com/backend-api/codex/responses",
        "gpt-6.2-sol",
        Some(&ck),
        &[
            ("session-id".into(), ck.clone()),
            ("x-codex-turn-state".into(), "sticky-turn-1".into()),
        ],
        &req2,
        ModelSampleResponse {
            status: 200,
            response_turn_state: Some("sticky-turn-1".into()),
            usage: Some(ModelUsage {
                input_tokens: Some(10_500),
                output_tokens: Some(250),
                cached_input_tokens: Some(9_984),
                total_tokens: Some(10_750),
            }),
            finish_reason: Some("completed".into()),
            error: None,
        },
    );

    // Turn 2, Step 1 (new checkpoint c2 appended — tools + instructions + memory + directive + c1 must stay byte-identical)
    let ckpt_t2 = build_checkpoints_reference_message(&[c1, c2]).unwrap_or_default();
    let req3 = json!({
        "model": "gpt-6.2-sol",
        "store": false,
        "stream": true,
        "instructions": static_sys,
        "prompt_cache_key": ck,
        "tools": tools,
        "input": [
            { "role": "user", "content": mem_msg },
            { "role": "user", "content": directive },
            { "role": "user", "content": ckpt_t2 },
            { "role": "user", "content": "[Turn 2 / Step 1 | 2026-12-05 15:05 UTC]" }
        ]
    });
    let _ = write_model_sample(
        out_dir,
        "codex-responses",
        "https://chatgpt.com/backend-api/codex/responses",
        "gpt-6.2-sol",
        Some(&ck),
        &[
            ("session-id".into(), ck.clone()),
            ("x-codex-turn-state".into(), "sticky-turn-1".into()),
        ],
        &req3,
        ModelSampleResponse {
            status: 200,
            response_turn_state: Some("sticky-turn-1".into()),
            usage: Some(ModelUsage {
                input_tokens: Some(10_300),
                output_tokens: Some(180),
                cached_input_tokens: Some(9_728),
                total_tokens: Some(10_480),
            }),
            finish_reason: Some("completed".into()),
            error: None,
        },
    );

    analyze_sample_dir(out_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_dryrun_captures_redacted_samples_and_verifies_prefix_stability() {
        let tmp = std::env::temp_dir().join(format!("ha-dryrun-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let report = run_synthetic_cache_dryrun(&tmp);
        assert_eq!(report.valid_samples, 3);
        assert_eq!(report.compared_pairs, 2);
        assert_eq!(report.pairs_with_tools_match, 2);
        assert_eq!(report.pairs_with_instructions_match, 2);
        // Step 1 -> Step 2 (append-only): 100% prefix preserved
        assert_eq!(report.pairs[0].theoretical_prefix_hit_pct, 100.0);
        assert!(report.pairs[0].first_divergence.is_none());
        // Turn 1 -> Turn 2: tools + instructions + memory + directive + earlier checkpoint prefix preserved (>90%)
        assert!(
            report.pairs[1].theoretical_prefix_hit_pct >= 90.0,
            "expected >= 90% cross-turn prefix reuse, got {:?}",
            report.pairs[1]
        );
        // Verify authorization header was redacted on disk
        let raw_sample = std::fs::read_to_string(&report.pairs[0].prev_file).unwrap();
        assert!(!raw_sample.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(raw_sample.contains("[REDACTED]"));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
