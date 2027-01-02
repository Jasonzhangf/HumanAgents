//! Two-layer tagged durable memory store (`L1 index.md` + `L2 entries/<id>.md`)
//! and offline consolidation watermark under `<data_root>/memory/`.
//!
//! Layout:
//! - Global:  `memory/index.md` + `memory/entries/<id>.md`
//! - Project: `memory/projects/<projectId>/index.md` + `memory/projects/<projectId>/entries/<id>.md`
//! - Watermark: `memory/consolidation-watermark.json`

use crate::atomic::{atomic_write_bytes, atomic_write_json, read_json_optional, validate_safe_segment};
use crate::error::{StoreError, StoreResult};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Core allowed tags matching `mini_config::storage_memory_policy::CORE_MEMORY_TAGS`.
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

const MAX_DOMAIN_TAGS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Global,
    Project(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaggedMemoryUpsert {
    pub scope: MemoryScope,
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaggedMemoryIndexRow {
    pub id: String,
    pub scope: MemoryScope,
    pub tags: Vec<String>,
    pub title: String,
    pub summary: String,
    pub rel_path: String,
    pub updated_date: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaggedMemoryDetail {
    pub id: String,
    pub scope: MemoryScope,
    pub title: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub body: String,
    pub updated_at: String,
    pub rel_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsolidationWatermark {
    pub last_consolidated_at: String,
    pub last_consolidated_epoch_ms: i64,
    pub notes: String,
}

fn is_valid_domain_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    if !first_ok {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Normalize (trim, strip optional leading `#`, lowercase, deduplicate preserving order)
/// and validate tags: requires `>= 1` tag, allows any core tag plus up to 2 lowercase domain tags.
pub fn normalize_and_validate_memory_tags(raw: &[String]) -> StoreResult<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut domain_count = 0usize;

    for item in raw {
        let normalized = item.trim().trim_start_matches('#').trim().to_ascii_lowercase();
        if normalized.is_empty() || !seen.insert(normalized.clone()) {
            continue;
        }
        if !CORE_MEMORY_TAGS.contains(&normalized.as_str()) {
            if !is_valid_domain_tag(&normalized) {
                return Err(StoreError::InvalidId {
                    label: "memory_tag",
                    value: normalized,
                });
            }
            domain_count += 1;
            if domain_count > MAX_DOMAIN_TAGS {
                return Err(StoreError::InvalidId {
                    label: "memory_domain_tag_limit",
                    value: normalized,
                });
            }
        }
        out.push(normalized);
    }

    if out.is_empty() {
        return Err(StoreError::InvalidId {
            label: "memory_tags",
            value: "at least one tag is required".to_string(),
        });
    }
    Ok(out)
}

fn sanitize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn memory_base_dir(root_dir: &Path, scope: &MemoryScope) -> StoreResult<(PathBuf, String)> {
    match scope {
        MemoryScope::Global => Ok((root_dir.join("memory"), String::new())),
        MemoryScope::Project(pid) => {
            validate_safe_segment("project_id", pid)?;
            Ok((
                root_dir.join("memory").join("projects").join(pid),
                format!("projects/{pid}/"),
            ))
        }
    }
}

fn format_index_line(row: &TaggedMemoryIndexRow) -> String {
    let tags_fmt = row
        .tags
        .iter()
        .map(|t| format!("#{t}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "- [{}] [tags: {}] {} — {} -> {} ({})",
        row.id, tags_fmt, row.title, row.summary, row.rel_path, row.updated_date
    )
}

fn parse_index_line(line: &str, scope: &MemoryScope) -> Option<TaggedMemoryIndexRow> {
    let rest = line.trim().strip_prefix("- [")?;
    let id_end = rest.find("] [tags: ")?;
    let id = rest[..id_end].trim().to_string();
    let after_tags_prefix = &rest[id_end + "] [tags: ".len()..];
    let tags_end = after_tags_prefix.find("] ")?;
    let tags: Vec<String> = after_tags_prefix[..tags_end]
        .split(',')
        .map(|t| t.trim().trim_start_matches('#').to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let after_tags = &after_tags_prefix[tags_end + "] ".len()..];
    let (title_summary, tail) = after_tags.rsplit_once(" -> ")?;
    let (title, summary) = title_summary.split_once(" — ").unwrap_or((title_summary, ""));
    let (rel_path, updated_date) = match tail.rsplit_once(" (") {
        Some((p, d)) => (p.trim(), d.trim_end_matches(')').trim()),
        None => (tail.trim(), ""),
    };
    Some(TaggedMemoryIndexRow {
        id,
        scope: scope.clone(),
        tags,
        title: title.trim().to_string(),
        summary: summary.trim().to_string(),
        rel_path: rel_path.to_string(),
        updated_date: updated_date.to_string(),
    })
}

fn read_index_rows(index_path: &Path, scope: &MemoryScope) -> StoreResult<Vec<TaggedMemoryIndexRow>> {
    let raw = match fs::read_to_string(index_path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(StoreError::io(index_path, e)),
    };
    Ok(raw
        .lines()
        .filter_map(|line| parse_index_line(line, scope))
        .collect())
}

fn write_index_rows(index_path: &Path, scope: &MemoryScope, rows: &[TaggedMemoryIndexRow]) -> StoreResult<()> {
    let heading = match scope {
        MemoryScope::Global => "# Global Memory Index (L1)\n\n",
        MemoryScope::Project(pid) => return write_project_index_rows(index_path, pid, rows),
    };
    let mut out = String::from(heading);
    for row in rows {
        out.push_str(&format_index_line(row));
        out.push('\n');
    }
    atomic_write_bytes(index_path, out.as_bytes())
}

fn write_project_index_rows(
    index_path: &Path,
    project_id: &str,
    rows: &[TaggedMemoryIndexRow],
) -> StoreResult<()> {
    let mut out = format!("# Project Memory Index: {project_id} (L1)\n\n");
    for row in rows {
        out.push_str(&format_index_line(row));
        out.push('\n');
    }
    atomic_write_bytes(index_path, out.as_bytes())
}

fn render_frontmatter(
    id: &str,
    title: &str,
    scope: &MemoryScope,
    tags: &[String],
    summary: &str,
    updated_at: &str,
) -> String {
    let (scope_name, project_line) = match scope {
        MemoryScope::Global => ("global", String::new()),
        MemoryScope::Project(pid) => ("project", format!("projectId: {pid}\n")),
    };
    let tags_yaml = tags.join(", ");
    format!(
        "---\nid: {id}\ntitle: {}\nscope: {scope_name}\n{project_line}tags: [{tags_yaml}]\nsummary: {}\nupdatedAt: {updated_at}\n---\n\n",
        serde_json::to_string(title).unwrap_or_else(|_| format!("\"{}\"", title.replace('"', ""))),
        serde_json::to_string(summary).unwrap_or_else(|_| format!("\"{}\"", summary.replace('"', ""))),
    )
}

/// Upsert an L2 markdown entry with YAML frontmatter and atomically rewrite its L1 `index.md`.
pub fn upsert_tagged_memory(
    root_dir: &Path,
    req: TaggedMemoryUpsert,
) -> StoreResult<TaggedMemoryIndexRow> {
    validate_safe_segment("memory_id", &req.id)?;
    let tags = normalize_and_validate_memory_tags(&req.tags)?;
    let title = sanitize_single_line(&req.title);
    let summary = sanitize_single_line(&req.summary);
    if title.is_empty() {
        return Err(StoreError::InvalidId {
            label: "memory_title",
            value: "empty title".to_string(),
        });
    }

    let (base_dir, rel_prefix) = memory_base_dir(root_dir, &req.scope)?;
    let entries_dir = base_dir.join("entries");
    let detail_path = entries_dir.join(format!("{}.md", req.id));
    let index_path = base_dir.join("index.md");

    let now = Utc::now();
    let updated_at = now.to_rfc3339();
    let updated_date = now.format("%Y-%m-%d").to_string();
    let rel_path = format!("{rel_prefix}entries/{}.md", req.id);

    let mut content = render_frontmatter(&req.id, &title, &req.scope, &tags, &summary, &updated_at);
    content.push_str(&req.detail);
    if !content.ends_with('\n') {
        content.push('\n');
    }
    atomic_write_bytes(&detail_path, content.as_bytes())?;

    let row = TaggedMemoryIndexRow {
        id: req.id.clone(),
        scope: req.scope.clone(),
        tags,
        title,
        summary,
        rel_path,
        updated_date,
    };

    let mut rows = read_index_rows(&index_path, &req.scope)?;
    rows.retain(|existing| existing.id != req.id);
    rows.push(row.clone());
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    write_index_rows(&index_path, &req.scope, &rows)?;
    Ok(row)
}

/// Parse ONLY L1 `index.md` files (global + optional project) and filter by optional tag.
pub fn list_tagged_memory_index(
    root_dir: &Path,
    project_id: Option<&str>,
    tag_filter: Option<&str>,
) -> StoreResult<Vec<TaggedMemoryIndexRow>> {
    let mut rows = read_index_rows(&root_dir.join("memory").join("index.md"), &MemoryScope::Global)?;
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        validate_safe_segment("project_id", pid)?;
        let scope = MemoryScope::Project(pid.to_string());
        let proj_index = root_dir.join("memory").join("projects").join(pid).join("index.md");
        rows.extend(read_index_rows(&proj_index, &scope)?);
    }
    if let Some(raw_tag) = tag_filter.map(str::trim).filter(|s| !s.is_empty()) {
        let needle = raw_tag.trim_start_matches('#').to_ascii_lowercase();
        rows.retain(|row| row.tags.iter().any(|t| t == &needle));
    }
    Ok(rows)
}

/// Read an L2 memory detail markdown file on demand (project entries first if `project_id` given).
pub fn read_tagged_memory_detail(
    root_dir: &Path,
    id: &str,
    project_id: Option<&str>,
) -> StoreResult<Option<String>> {
    validate_safe_segment("memory_id", id)?;
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        validate_safe_segment("project_id", pid)?;
        let p_path = root_dir
            .join("memory")
            .join("projects")
            .join(pid)
            .join("entries")
            .join(format!("{id}.md"));
        match fs::read_to_string(&p_path) {
            Ok(text) => return Ok(Some(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(StoreError::io(&p_path, e)),
        }
    }
    let g_path = root_dir.join("memory").join("entries").join(format!("{id}.md"));
    match fs::read_to_string(&g_path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(StoreError::io(&g_path, e)),
    }
}

/// Delete an L2 entry file and remove its row from the corresponding L1 `index.md` atomically.
pub fn delete_tagged_memory(
    root_dir: &Path,
    id: &str,
    project_id: Option<&str>,
) -> StoreResult<bool> {
    validate_safe_segment("memory_id", id)?;
    let scope = match project_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(pid) => {
            validate_safe_segment("project_id", pid)?;
            MemoryScope::Project(pid.to_string())
        }
        None => MemoryScope::Global,
    };
    let (base_dir, _) = memory_base_dir(root_dir, &scope)?;
    let detail_path = base_dir.join("entries").join(format!("{id}.md"));
    let index_path = base_dir.join("index.md");

    let mut removed = false;
    match fs::remove_file(&detail_path) {
        Ok(()) => removed = true,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(StoreError::io(&detail_path, e)),
    }
    let mut rows = read_index_rows(&index_path, &scope)?;
    let before = rows.len();
    rows.retain(|row| row.id != id);
    if rows.len() != before {
        removed = true;
        write_index_rows(&index_path, &scope, &rows)?;
    }
    Ok(removed)
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Render compact `<memory-l1-index>` combining bounded `memory/memory.md` + Global L1 `index.md`
/// + optional Project L1 `projects/<projectId>/index.md`. NEVER reads L2 `entries/*.md`!
pub fn render_l1_memory_context(
    root_dir: &Path,
    project_id: Option<&str>,
    max_chars: usize,
) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let mut sections = Vec::new();
    let mem_md_path = root_dir.join("memory").join("memory.md");
    if let Ok(raw) = fs::read_to_string(&mem_md_path) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            sections.push(truncate_chars(trimmed, max_chars / 2));
        }
    }
    let g_idx_path = root_dir.join("memory").join("index.md");
    if let Ok(raw) = fs::read_to_string(&g_idx_path) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            sections.push(trimmed.to_string());
        }
    }
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        if validate_safe_segment("project_id", pid).is_ok() {
            let p_idx_path = root_dir
                .join("memory")
                .join("projects")
                .join(pid)
                .join("index.md");
            if let Ok(raw) = fs::read_to_string(&p_idx_path) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    sections.push(trimmed.to_string());
                }
            }
        }
    }
    if sections.is_empty() {
        return None;
    }
    let body = truncate_chars(&sections.join("\n\n"), max_chars);
    Some(format!("<memory-l1-index>\n{body}\n</memory-l1-index>"))
}

pub fn consolidation_watermark_path(root_dir: &Path) -> PathBuf {
    root_dir.join("memory").join("consolidation-watermark.json")
}

pub fn load_consolidation_watermark(root_dir: &Path) -> StoreResult<Option<ConsolidationWatermark>> {
    read_json_optional(&consolidation_watermark_path(root_dir))
}

pub fn advance_consolidation_watermark(
    root_dir: &Path,
    notes: &str,
) -> StoreResult<ConsolidationWatermark> {
    let now = Utc::now();
    let wm = ConsolidationWatermark {
        last_consolidated_at: now.to_rfc3339(),
        last_consolidated_epoch_ms: now.timestamp_millis(),
        notes: notes.to_string(),
    };
    atomic_write_json(&consolidation_watermark_path(root_dir), &wm)?;
    Ok(wm)
}
