use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const MAX_ERROR_SAMPLE_INDEX_ENTRIES: usize = 500;

/// Redacts Bearer tokens, JWTs (`eyJ...`), and `sk-*` API keys from any error log or request sample.
pub fn redact_secret_text(raw: &str) -> String {
    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    static JWT_RE: OnceLock<Regex> = OnceLock::new();
    static SK_RE: OnceLock<Regex> = OnceLock::new();

    let bearer_re = BEARER_RE.get_or_init(|| {
        Regex::new(r"(?i)(Bearer\s+)[A-Za-z0-9._\-]{12,}").expect("valid bearer regex")
    });
    let jwt_re = JWT_RE.get_or_init(|| {
        Regex::new(r"eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{6,}")
            .expect("valid jwt regex")
    });
    let sk_re = SK_RE.get_or_init(|| {
        Regex::new(r"\bsk-[A-Za-z0-9_\-]{12,}\b").expect("valid sk regex")
    });

    let out = bearer_re.replace_all(raw, "${1}[REDACTED]");
    let out = jwt_re.replace_all(&out, "[REDACTED_JWT]");
    sk_re.replace_all(&out, "sk-[REDACTED]").into_owned()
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
    ha_types::atomic_write_bytes_with_mode(&file_path, pretty.as_bytes(), Some(0o600)).ok()?;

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
    ha_types::append_jsonl_line_with_mode(&idx_path, &idx_entry, Some(0o600)).ok()?;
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
