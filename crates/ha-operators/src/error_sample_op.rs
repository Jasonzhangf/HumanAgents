use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static ERROR_INDEX_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub const MAX_ERROR_SAMPLE_INDEX_ENTRIES: usize = 500;

/// Single-Entry, Single-Exit (SESE) acyclic error DAG transition decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorDagAction {
    RetrySame,
    FailoverTo(String),
    TerminalExit,
}

/// Pure, mathematically acyclic SESE failover transition operator.
/// Guarantees monotonic progression over `tried_providers` -> zero cycles, deterministic single exit.
pub fn next_sese_error_action(
    tried_providers: &HashSet<String>,
    candidates: &[String],
    retryable: bool,
    attempt_on_current: usize,
    max_same_provider_retries: usize,
) -> ErrorDagAction {
    if retryable && attempt_on_current < max_same_provider_retries {
        return ErrorDagAction::RetrySame;
    }
    for cand in candidates {
        let trimmed = cand.trim();
        if !trimmed.is_empty() && !tried_providers.contains(trimmed) {
            return ErrorDagAction::FailoverTo(trimmed.to_string());
        }
    }
    ErrorDagAction::TerminalExit
}

/// Redacts Bearer tokens, JWTs (`eyJ...`), and `sk-*` API keys from any error log or request sample.
pub fn redact_secret_text(raw: &str) -> String {
    let mut out = raw.to_string();
    // Redact "Bearer <token>"
    if let Ok(re) = regex::Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._\-]{12,}") {
        out = re.replace_all(&out, "${1}[REDACTED]").into_owned();
    }
    // Redact JWTs (three base64url segments starting with eyJ)
    if let Ok(re) = regex::Regex::new(r"eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{6,}") {
        out = re.replace_all(&out, "[REDACTED_JWT]").into_owned();
    }
    // Redact OpenAI/Anthropic sk-* keys
    if let Ok(re) = regex::Regex::new(r"\bsk-[A-Za-z0-9_\-]{12,}\b") {
        out = re.replace_all(&out, "sk-[REDACTED]").into_owned();
    }
    out
}

/// Full reproducible error sample persisted under `~/.humanagent/logs/errors/YYYY-MM-DD/<id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorSampleRecord {
    pub sample_id: String,
    pub ts: String,
    pub ts_ms: i64,
    pub phase: String,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub provider_id: String,
    pub key_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried_providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_context: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_response_tail: Vec<String>,
}

/// Compact index row appended to `~/.humanagent/logs/errors/index.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorSampleIndexEntry {
    pub sample_id: String,
    pub ts: String,
    pub ts_ms: i64,
    pub phase: String,
    pub code: String,
    pub message: String,
    pub provider_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_key: Option<String>,
    pub sample_path: String,
}

fn set_owner_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

/// Redacts and saves an `ErrorSampleRecord` under `<data_root>/logs/errors/YYYY-MM-DD/<sample_id>.json`
/// and appends an index row to `<data_root>/logs/errors/index.jsonl`. Returns the saved file path.
pub fn save_error_sample(data_root: &Path, mut sample: ErrorSampleRecord) -> Option<String> {
    sample.message = redact_secret_text(&sample.message);
    sample.raw_response_tail = sample
        .raw_response_tail
        .into_iter()
        .map(|s| redact_secret_text(&s))
        .collect();
    if let Some(ref mut ctx) = sample.request_context {
        if let Ok(raw) = serde_json::to_string(ctx) {
            let clean = redact_secret_text(&raw);
            if let Ok(parsed) = serde_json::from_str::<Value>(&clean) {
                *ctx = parsed;
            }
        }
    }

    let date_dir_name = sample
        .ts
        .get(0..10)
        .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-')
        .unwrap_or("unknown");
    let errors_root = data_root.join("logs").join("errors");
    let day_dir = errors_root.join(date_dir_name);
    let _ = std::fs::create_dir_all(&day_dir);

    let file_path: PathBuf = day_dir.join(format!("{}.json", sample.sample_id));
    let pretty = serde_json::to_string_pretty(&sample).ok()?;
    if std::fs::write(&file_path, pretty).is_err() {
        return None;
    }
    set_owner_only(&file_path);

    let path_str = file_path.display().to_string();
    let idx_entry = ErrorSampleIndexEntry {
        sample_id: sample.sample_id,
        ts: sample.ts,
        ts_ms: sample.ts_ms,
        phase: sample.phase,
        code: sample.code,
        message: sample.message.chars().take(320).collect(),
        provider_id: sample.provider_id,
        model: sample.model,
        task_id: sample.task_id,
        agent_key: sample.agent_key,
        sample_path: path_str.clone(),
    };
    let idx_path = errors_root.join("index.jsonl");
    if let Ok(line) = serde_json::to_string(&idx_entry) {
        let _guard = ERROR_INDEX_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&idx_path)
        {
            let _ = writeln!(f, "{line}");
        }
        set_owner_only(&idx_path);
    }
    Some(path_str)
}

/// Loads up to `limit` most recent error sample index entries (newest first).
pub fn load_recent_error_samples(data_root: &Path, limit: usize) -> Vec<ErrorSampleIndexEntry> {
    let idx_path = data_root.join("logs").join("errors").join("index.jsonl");
    let Ok(raw) = std::fs::read_to_string(idx_path) else {
        return Vec::new();
    };
    let mut entries: Vec<ErrorSampleIndexEntry> = raw
        .lines()
        .filter_map(|l| serde_json::from_str::<ErrorSampleIndexEntry>(l).ok())
        .collect();
    entries.reverse();
    entries.truncate(limit.clamp(1, MAX_ERROR_SAMPLE_INDEX_ENTRIES));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_bearer_jwt_and_sk_keys() {
        let raw = "Authorization: Bearer abcdef1234567890 key=sk-proj-1234567890abcdef jwt=eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig123456";
        let clean = redact_secret_text(raw);
        assert!(!clean.contains("abcdef1234567890"));
        assert!(!clean.contains("sk-proj-1234567890abcdef"));
        assert!(!clean.contains("eyJhbGciOiJSUzI1NiJ9"));
        assert!(clean.contains("[REDACTED]"));
        assert!(clean.contains("[REDACTED_JWT]"));
    }

    #[test]
    fn sese_dag_is_strictly_acyclic_and_terminates() {
        let candidates = vec!["codex-oauth".into(), "rcc-responses".into(), "rcc-anthropic".into()];
        let mut tried = HashSet::new();
        tried.insert("codex-oauth".into());

        // Non-retryable 400 -> 0 same-provider retries, immediately fails over to rcc-responses
        assert_eq!(
            next_sese_error_action(&tried, &candidates, false, 0, 3),
            ErrorDagAction::FailoverTo("rcc-responses".into())
        );

        // Transient 429 on attempt 1 < 3 -> retries same provider
        assert_eq!(
            next_sese_error_action(&tried, &candidates, true, 1, 3),
            ErrorDagAction::RetrySame
        );

        // After trying all candidates -> guaranteed single TerminalExit (zero cycles)
        tried.insert("rcc-responses".into());
        tried.insert("rcc-anthropic".into());
        assert_eq!(
            next_sese_error_action(&tried, &candidates, true, 3, 3),
            ErrorDagAction::TerminalExit
        );
    }

    #[test]
    fn saves_and_loads_redacted_error_sample() {
        let dir = std::env::temp_dir().join(format!("ha-err-sample-{}", uuid::Uuid::new_v4()));
        let sample = ErrorSampleRecord {
            sample_id: "err-test-1".into(),
            ts: "2026-12-05T12:00:00Z".into(),
            ts_ms: 1796472000000,
            phase: "execution".into(),
            code: "provider.400".into(),
            message: "failed with Bearer supersecrettoken12345".into(),
            retryable: false,
            provider_id: "codex-oauth".into(),
            key_id: "oauth:0fe4b87a".into(),
            model: "gpt-6.2-sol".into(),
            task_id: Some("task-1".into()),
            agent_key: Some("gp-mvp:implicit".into()),
            project_id: Some("gp-mvp".into()),
            tried_providers: vec!["codex-oauth".into()],
            request_context: Some(serde_json::json!({ "apiKey": "sk-secret1234567890" })),
            raw_response_tail: vec!["data: {\"type\":\"error\"}".into()],
        };
        let saved_path = save_error_sample(&dir, sample).expect("sample saved");
        let content = std::fs::read_to_string(&saved_path).unwrap();
        assert!(!content.contains("supersecrettoken12345"));
        assert!(!content.contains("sk-secret1234567890"));
        let recent = load_recent_error_samples(&dir, 10);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].sample_id, "err-test-1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
