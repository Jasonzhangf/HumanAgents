//! Pure zero-I/O two-layer tagged memory & internal/external storage retention policy tables.
//!
//! Single source of truth consumed by `mini-store`, `mini-skeleton`, and role prompts.
//! Strictly zero I/O, zero `for .. in *_TABLE` loops, and zero production panics.

use appsdk_table_engine::find_rule;
use std::path::Path;

/// Default retention window (days) after consolidation watermark before cleanup/offload.
pub const DEFAULT_RETENTION_DAYS: u64 = 7;

/// Hard backstop retention window (days) even if consolidation watermark has not advanced.
pub const DEFAULT_BACKSTOP_DAYS: u64 = 30;

/// Maximum number of non-core lowercase domain tags allowed alongside core tags per entry.
pub const MAX_DOMAIN_MEMORY_TAGS: usize = 2;

/// Interactive roles allowed to own/write durable memory and keep permanent chat history.
pub const INTERACTIVE_MEMORY_ROLES: &[&str] = &["explicit", "ceo", "tech_master"];

/// Canonical core tags for two-layer L1/L2 memory entries (`#tags`).
// @table:config object=CoreMemoryTag module=storage_memory_policy
pub const CORE_MEMORY_TAGS: &[&str] = &[
    "preference",
    "correction",
    "architecture",
    "pitfall",
    "release",
    "workflow",
    "decision",
    "ops",
];

/// Declarative rule governing placement and retention lifecycle of one storage category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageRetentionRule {
    pub key: &'static str,
    pub tier: &'static str,
    pub retention_days: Option<u64>,
    pub backstop_days: Option<u64>,
    pub require_watermark: bool,
    pub permanent: bool,
    pub note: &'static str,
}

/// Authoritative retention matrix covering internal live state vs external cold archives.
// @table:config object=StorageRetentionRule module=storage_memory_policy
pub const STORAGE_RETENTION_POLICY_TABLE: &[StorageRetentionRule] = &[
    StorageRetentionRule {
        key: "tasks_live",
        tier: "internal",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: false,
        note: "Active/non-terminal task directories remain live only on internal storage",
    },
    StorageRetentionRule {
        key: "tasks_cold",
        tier: "external",
        retention_days: Some(DEFAULT_RETENTION_DAYS),
        backstop_days: Some(DEFAULT_BACKSTOP_DAYS),
        require_watermark: true,
        permanent: false,
        note: "Terminal tasks offload to external cold dir; deleted after 7d post-watermark or 30d backstop",
    },
    StorageRetentionRule {
        key: "releases_live",
        tier: "internal",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: true,
        note: "Internal release pointers plus active/LKG binaries",
    },
    StorageRetentionRule {
        key: "releases_archive",
        tier: "external",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: true,
        note: "Historical superseded releases stored on external volume",
    },
    StorageRetentionRule {
        key: "memory_docs",
        tier: "internal",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: true,
        note: "L1/L2 tagged memory docs (`memory.md`, `USER.md`, `index.md`, `entries/`)",
    },
    StorageRetentionRule {
        key: "chat_interactive",
        tier: "internal",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: true,
        note: "Interactive chat timelines (`*_explicit.jsonl`, `global_ceo.jsonl`, `*tech_master*.jsonl`)",
    },
    StorageRetentionRule {
        key: "chat_non_interactive",
        tier: "internal",
        retention_days: Some(DEFAULT_RETENTION_DAYS),
        backstop_days: Some(DEFAULT_BACKSTOP_DAYS),
        require_watermark: true,
        permanent: false,
        note: "Non-interactive worker/implicit/patrol chat logs expire 7d post-watermark or 30d backstop",
    },
    StorageRetentionRule {
        key: "reviews",
        tier: "internal",
        retention_days: Some(DEFAULT_RETENTION_DAYS),
        backstop_days: Some(DEFAULT_BACKSTOP_DAYS),
        require_watermark: true,
        permanent: false,
        note: "Review scratch outputs expire 7d post-watermark or 30d backstop",
    },
    StorageRetentionRule {
        key: "swarm_boards",
        tier: "internal",
        retention_days: Some(DEFAULT_RETENTION_DAYS),
        backstop_days: Some(DEFAULT_BACKSTOP_DAYS),
        require_watermark: true,
        permanent: false,
        note: "Legacy per-task `swarm-boards/` files expire 7d post-watermark or 30d backstop",
    },
    StorageRetentionRule {
        key: "sessions_legacy",
        tier: "internal",
        retention_days: Some(DEFAULT_RETENTION_DAYS),
        backstop_days: Some(DEFAULT_BACKSTOP_DAYS),
        require_watermark: true,
        permanent: false,
        note: "Deprecated legacy `sessions/` entries expire except `chat-sessions.json`",
    },
    StorageRetentionRule {
        key: "tool_idempotency_rotated",
        tier: "internal",
        retention_days: Some(DEFAULT_RETENTION_DAYS),
        backstop_days: Some(DEFAULT_BACKSTOP_DAYS),
        require_watermark: true,
        permanent: false,
        note: "Rotated `tool-idempotency.jsonl.*` segments expire; active file stays live",
    },
    StorageRetentionRule {
        key: "board_ledger",
        tier: "internal",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: true,
        note: "Authoritative scoped `board/` ledger retained permanently",
    },
    StorageRetentionRule {
        key: "bugs_tickets",
        tier: "internal",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: true,
        note: "Authoritative `bugs.jsonl` and `tickets.jsonl` ledgers retained permanently",
    },
    StorageRetentionRule {
        key: "artifacts",
        tier: "external",
        retention_days: None,
        backstop_days: None,
        require_watermark: false,
        permanent: true,
        note: "External artifacts directory left untouched by retention cleanup",
    },
];

/// Look up a retention rule uniquely via `appsdk_table_engine::find_rule`.
pub fn lookup_storage_retention_rule(
    key: &str,
) -> Result<Option<&'static StorageRetentionRule>, &'static str> {
    find_rule(STORAGE_RETENTION_POLICY_TABLE, |row| row.key == key)
}

/// Returns true iff `tag` matches one of `CORE_MEMORY_TAGS`.
pub fn is_core_memory_tag(tag: &str) -> bool {
    find_rule(CORE_MEMORY_TAGS, |core| *core == tag)
        .ok()
        .flatten()
        .is_some()
}

/// Returns true iff `tag` matches lowercase `[a-z0-9][a-z0-9_-]{0,31}`.
fn is_valid_domain_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let rest_ok = bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-');
    first_ok && rest_ok
}

/// Normalize, deduplicate (preserving first-seen order), and validate memory tags.
///
/// - Lowercases and trims each tag (stripping optional leading `#`).
/// - Requires at least 1 non-empty tag.
/// - Permits any tag in `CORE_MEMORY_TAGS` plus up to 2 domain tags matching
///   `[a-z0-9][a-z0-9_-]{0,31}`.
pub fn normalize_and_validate_memory_tags(raw: &[String]) -> Result<Vec<String>, String> {
    let mut normalized: Vec<String> = Vec::with_capacity(raw.len());
    let mut domain_count = 0usize;

    raw.iter().try_for_each(|entry| {
        let cleaned = entry.trim().trim_start_matches('#').trim().to_ascii_lowercase();
        if cleaned.is_empty() {
            return Ok(());
        }
        if normalized.iter().any(|existing| existing == &cleaned) {
            return Ok(());
        }
        if !is_core_memory_tag(&cleaned) {
            if !is_valid_domain_tag(&cleaned) {
                return Err(format!(
                    "invalid memory tag `{cleaned}`: expected core tag or `[a-z0-9][a-z0-9_-]{{0,31}}`"
                ));
            }
            if domain_count >= MAX_DOMAIN_MEMORY_TAGS {
                return Err(format!(
                    "too many custom domain memory tags (max {MAX_DOMAIN_MEMORY_TAGS}): `{cleaned}`"
                ));
            }
            domain_count += 1;
        }
        normalized.push(cleaned);
        Ok(())
    })?;

    if normalized.is_empty() {
        return Err("at least one valid memory tag is required".to_string());
    }
    Ok(normalized)
}

/// Returns true for interactive chat timelines that are retained permanently:
/// `*_explicit.jsonl`, `global_ceo.jsonl`, and `*tech_master*.jsonl`.
pub fn is_interactive_chat_filename(filename: &str) -> bool {
    let base = Path::new(filename)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(filename)
        .to_ascii_lowercase();
    if !base.ends_with(".jsonl") {
        return false;
    }
    base == "global_ceo.jsonl" || base.ends_with("_explicit.jsonl") || base.contains("tech_master")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_dedupes_and_validates_core_and_domain_tags() {
        let raw = vec![
            " #Preference ".to_string(),
            "preference".to_string(),
            "HumanAgent".to_string(),
            "#ios_ota-2".to_string(),
            "".to_string(),
            "#".to_string(),
        ];
        let out = normalize_and_validate_memory_tags(&raw).expect("valid tags");
        assert_eq!(out, vec!["preference", "humanagent", "ios_ota-2"]);
    }

    #[test]
    fn rejects_empty_invalid_and_excess_domain_tags() {
        assert!(normalize_and_validate_memory_tags(&[]).is_err());
        assert!(normalize_and_validate_memory_tags(&["  #  ".to_string()]).is_err());
        assert!(normalize_and_validate_memory_tags(&["-bad".to_string()]).is_err());
        assert!(normalize_and_validate_memory_tags(&["bad.dot".to_string()]).is_err());
        assert!(normalize_and_validate_memory_tags(&["a".repeat(33)]).is_err());

        let too_many = vec![
            "correction".to_string(),
            "dom1".to_string(),
            "dom2".to_string(),
            "dom3".to_string(),
        ];
        assert!(normalize_and_validate_memory_tags(&too_many).is_err());
    }

    #[test]
    fn retention_table_has_all_14_unique_categories() {
        let expected = [
            "tasks_live",
            "tasks_cold",
            "releases_live",
            "releases_archive",
            "memory_docs",
            "chat_interactive",
            "chat_non_interactive",
            "reviews",
            "swarm_boards",
            "sessions_legacy",
            "tool_idempotency_rotated",
            "board_ledger",
            "bugs_tickets",
            "artifacts",
        ];
        assert_eq!(STORAGE_RETENTION_POLICY_TABLE.len(), expected.len());
        for key in expected {
            let row = lookup_storage_retention_rule(key)
                .expect("unique key")
                .expect("rule present");
            assert_eq!(row.key, key);
        }
        assert!(lookup_storage_retention_rule("memory_docs").unwrap().unwrap().permanent);
        assert!(lookup_storage_retention_rule("chat_interactive").unwrap().unwrap().permanent);
        assert!(!lookup_storage_retention_rule("chat_non_interactive").unwrap().unwrap().permanent);
        assert_eq!(
            lookup_storage_retention_rule("tasks_cold").unwrap().unwrap().tier,
            "external"
        );
    }

    #[test]
    fn classifies_interactive_chat_filenames() {
        assert!(is_interactive_chat_filename("global_ceo.jsonl"));
        assert!(is_interactive_chat_filename("humanagent_explicit.jsonl"));
        assert!(is_interactive_chat_filename("/x/chat/proj_tech_master_main.jsonl"));
        assert!(is_interactive_chat_filename("GLOBAL_CEO.JSONL"));
        assert!(!is_interactive_chat_filename("proj_worker_1.jsonl"));
        assert!(!is_interactive_chat_filename("proj_implicit.jsonl"));
        assert!(!is_interactive_chat_filename("global_patrol.jsonl"));
        assert!(!is_interactive_chat_filename("humanagent_explicit.txt"));
    }
}
