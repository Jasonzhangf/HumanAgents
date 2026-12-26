//! Owns runtime memory curation, approval, reconciliation, and progressive document views.
//! `scan`, `curation`, `approval`, and `reconcile` separate discovery and review workflows.
//! Coordinates scoped memory effects through runtime services; shared memory contracts
//! remain in `ha-types`, separate from task execution and provider protocols.
use crate::KernelRuntime;
use ha_types::{
    MemoryApprovalStatus, MemoryEntry, MemoryTargetScope, TaskStatus, DEFAULT_CEO_AGENT_KEY,
    DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;


mod approval;
mod curation;
mod reconcile;
mod scan;
const MEMORY_TEMPLATE_SUBHEADING_NOISE: &[&str] = &[
    "### 适用场景",
    "### 核心方法或抽象规则",
    "### 价值与边界",
];

const APPROVED_MEMORY_BULLET_PREFIXES: &[&str] = &[
    "- [已审批]",
    "* [已审批]",
];

fn extract_approved_memory_title(line_trimmed: &str) -> Option<String> {
    let matched_prefix = APPROVED_MEMORY_BULLET_PREFIXES
        .iter()
        .copied()
        .find(|prefix| line_trimmed.starts_with(prefix))?;
    let body = line_trimmed
        .strip_prefix(matched_prefix)
        .unwrap_or(line_trimmed)
        .trim();
    let before_colon = body
        .split_once(':')
        .or_else(|| body.split_once('：'))
        .map(|(head, _)| head.trim())
        .unwrap_or(body);
    let clean = if before_colon.is_empty() {
        body
    } else {
        before_colon
    };
    let clipped: String = clean.chars().take(80).collect();
    (!clipped.is_empty()).then_some(clipped)
}

fn collect_approved_memory_toc(trimmed: &str) -> Vec<String> {
    trimmed
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            extract_approved_memory_title(line.trim())
                .map(|title| format!("- L{}: {title}", idx + 1))
        })
        .collect()
}

fn is_template_subheading_noise(line_trimmed: &str) -> bool {
    MEMORY_TEMPLATE_SUBHEADING_NOISE
        .iter()
        .any(|noise| line_trimmed.starts_with(noise))
}

/// Compact index-only Markdown summary for on-demand expansion (zero full bodies).
/// Surfaces newest `max_items` approved entry titles with 1-based line numbers, capped at `max_chars`.
pub(crate) fn build_compact_memory_index(
    raw: &str,
    path: &std::path::Path,
    max_items: usize,
    max_chars: usize,
) -> Option<String> {
    let trimmed = raw.trim();
    let approved_toc = collect_approved_memory_toc(trimmed);
    if approved_toc.is_empty() {
        return None;
    }
    let path_str = path.display().to_string();
    let keep = max_items.max(1);
    let header = format!(
        "<project-memory-index path=\"{path_str}\" totalApproved=\"{}\">\n以下为最新已审批项目记忆标题与行号（零正文），仅在相关时调用 read_file 按行号按需展开：",
        approved_toc.len()
    );
    let footer = "\n</project-memory-index>";
    let budget = max_chars
        .saturating_sub(header.chars().count())
        .saturating_sub(footer.chars().count())
        .saturating_sub(1);
    let mut used = 0usize;
    let mut selected = Vec::new();
    for item in approved_toc.iter().rev().take(keep) {
        let add_len = item.chars().count() + usize::from(used > 0);
        if used + add_len > budget {
            break;
        }
        used += add_len;
        selected.push(item.as_str());
    }
    if selected.is_empty() {
        return None;
    }
    Some(format!("{header}\n{}{footer}", selected.join("\n")))
}

/// Progressive two-tier memory renderer with approved-entry-first newest TOC indexing and
/// 1-based line numbers so agents can expand sections on demand via `read_file`.
pub(crate) fn format_two_tier_memory_doc(
    raw: &str,
    path: &std::path::Path,
    label: &str,
    head_byte_limit: usize,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_str = path.display().to_string();
    if trimmed.len() <= head_byte_limit {
        return Some(format!("# {label}\n来源：`{path_str}`\n\n{trimmed}"));
    }
    let keep = ha_operators::subjects::s8_memory_approval_plan::DEFAULT_MEMORY_APPROVAL_POLICY_TABLE
        .core_memory_toc_max_items
        .max(1);
    let approved_toc = collect_approved_memory_toc(trimmed);
    if !approved_toc.is_empty() {
        let mut lines: Vec<String> = approved_toc.iter().rev().take(keep).cloned().collect();
        if approved_toc.len() > keep {
            lines.push("- ... (更多历史条目请通过 read_file 展开)".to_string());
        }
        return Some(format!(
            "# {label}\n来源：`{path_str}`（全文 {} 字节，共 {} 条已审批记忆；按需使用 read_file 按行号展开）\n\n## 目录索引（最新优先，按需使用 read_file 逐级展开）\n{}",
            trimmed.len(),
            approved_toc.len(),
            lines.join("\n")
        ));
    }
    let split_at = (0..=head_byte_limit.min(trimmed.len()))
        .rev()
        .find(|&i| trimmed.is_char_boundary(i))
        .unwrap_or(0);
    let head = trimmed[..split_at].trim_end();
    let rest = &trimmed[split_at..];
    let head_lines = head.lines().count();
    let fallback_toc: Vec<String> = rest
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let ltrim = line.trim();
            let is_heading = ltrim.starts_with('#') && !is_template_subheading_noise(ltrim);
            let is_link = ltrim.contains("](")
                && (ltrim.starts_with('-') || ltrim.starts_with('*'));
            (is_heading || is_link).then(|| format!("- L{}: {ltrim}", head_lines + idx + 1))
        })
        .collect();
    let mut fallback_lines: Vec<String> = fallback_toc.iter().rev().take(keep).cloned().collect();
    if fallback_toc.len() > keep {
        fallback_lines.push("- ... (更多目录项请通过 read_file 展开)".to_string());
    }
    let toc_block = if fallback_lines.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n## 目录索引（最新优先，按需使用 read_file 逐级展开）\n{}",
            fallback_lines.join("\n")
        )
    };
    Some(format!(
        "# {label}\n来源：`{path_str}`（首 {split_at} 字节核心摘要 + 目录索引，全文 {} 字节）\n\n{head}{toc_block}",
        trimmed.len()
    ))
}

fn extract_appsdk_active_requirements(val: &Value) -> Vec<Value> {
    let mut order: Vec<String> = Vec::new();
    let mut latest_by_id: BTreeMap<String, (String, String, u64)> = BTreeMap::new();

    if let Some(changes) = val.get("changes").and_then(Value::as_array) {
        for ch in changes {
            let result = ch.get("result");
            let req_obj = ch.get("request");
            let req_id = result
                .and_then(|r| r.get("requirement_id"))
                .or_else(|| req_obj.and_then(|r| r.get("requirement_id")))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            if req_id.is_empty() {
                continue;
            }
            let status = result
                .and_then(|r| r.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("active")
                .trim()
                .to_lowercase();
            let text = result
                .and_then(|r| r.get("text"))
                .or_else(|| req_obj.and_then(|r| r.get("text")))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let version = result
                .and_then(|r| r.get("version"))
                .or_else(|| ch.get("version"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if !latest_by_id.contains_key(&req_id) {
                order.push(req_id.clone());
            }
            latest_by_id.insert(req_id, (status, text, version));
        }
        return order
            .into_iter()
            .filter_map(|id| {
                let (status, text, version) = latest_by_id.remove(&id)?;
                if status != "active" || text.is_empty() {
                    return None;
                }
                Some(json!({
                    "id": id,
                    "status": status,
                    "text": text,
                    "version": version,
                }))
            })
            .collect();
    }

    if let Some(reqs) = val.get("requirements").and_then(Value::as_array) {
        return reqs
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let status = item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("active")
                    .trim()
                    .to_lowercase();
                let text = item
                    .get("text")
                    .or_else(|| item.get("description"))
                    .or_else(|| item.get("title"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if status != "active" || text.is_empty() {
                    return None;
                }
                let id = item
                    .get("id")
                    .or_else(|| item.get("requirement_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("req-{}", idx + 1));
                Some(json!({
                    "id": id,
                    "status": status,
                    "text": text,
                    "version": item.get("version").and_then(Value::as_u64).unwrap_or(1),
                }))
            })
            .collect();
    }

    Vec::new()
}

pub(crate) fn extract_project_requirements_memory_doc(
    project_id: &str,
    project_cwd: &str,
) -> Option<Value> {
    use ha_operators::project_center_op::{
        extract_requirements_goal_from_doc, requirements_doc_candidate,
        requirements_doc_candidate_count, RequirementsDocFormat,
    };

    const MAX_MARKDOWN_PREVIEW_BYTES: usize = 24 * 1024;
    let cwd = project_cwd.trim();
    if cwd.is_empty() {
        return None;
    }
    let base = std::path::Path::new(cwd);

    for priority in 1..=requirements_doc_candidate_count() {
        let Some(cand_row) = requirements_doc_candidate(priority) else {
            continue;
        };
        let cand_path = base.join(cand_row.rel_path);
        if !cand_path.is_file() {
            continue;
        }
        match cand_row.format {
            RequirementsDocFormat::AppSdkJson => {
                let val = match ha_store::TypedStateTable::<Value>::new(&cand_path).read_optional()
                {
                    Ok(Some(v)) => v,
                    Ok(None) => continue,
                    Err(err) => {
                        eprintln!(
                            "[memory][requirements] read {} failed: {err}",
                            cand_path.display()
                        );
                        continue;
                    }
                };
                let raw = val.to_string();
                let title = extract_requirements_goal_from_doc(cand_row.format, &raw)
                    .unwrap_or_else(|| "项目需求文档".to_string());
                let entries = extract_appsdk_active_requirements(&val);
                if entries.is_empty() && val.is_null() {
                    continue;
                }
                return Some(json!({
                    "projectId": project_id,
                    "relPath": cand_row.rel_path,
                    "path": cand_path.display().to_string(),
                    "cwd": cwd,
                    "format": "appsdk_json",
                    "title": title,
                    "entries": entries,
                    "markdown": Value::Null,
                }));
            }
            RequirementsDocFormat::MarkdownHeading => {
                let Ok(raw) = std::fs::read_to_string(&cand_path) else {
                    continue;
                };
                let title = extract_requirements_goal_from_doc(cand_row.format, &raw)
                    .unwrap_or_else(|| "项目需求文档".to_string());
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let markdown = if trimmed.len() > MAX_MARKDOWN_PREVIEW_BYTES {
                    let mut end = MAX_MARKDOWN_PREVIEW_BYTES;
                    while !trimmed.is_char_boundary(end) {
                        end -= 1;
                    }
                    format!("{}\n\n…（内容过长，请点击「查看原文」阅读完整文档）", &trimmed[..end])
                } else {
                    trimmed.to_string()
                };
                return Some(json!({
                    "projectId": project_id,
                    "relPath": cand_row.rel_path,
                    "path": cand_path.display().to_string(),
                    "cwd": cwd,
                    "format": "markdown",
                    "title": title,
                    "entries": [],
                    "markdown": markdown,
                }));
            }
        }
    }
    None
}

impl KernelRuntime {
    /// Lists all already-committed (stored) memory entries from `<data_root>/memory/`.
    /// Driven by `MEMORY_SCOPE_SPEC_TABLE` so global/preference/ERP files and project files
    /// share a single declarative schema and parser.
    pub fn list_stored_memories(&self, project_id: Option<&str>) -> Value {
        use ha_operators::memory_lifecycle_op::{
            parse_stored_memory_markdown_entries, MEMORY_SCOPE_SPEC_TABLE,
        };

        let mem_dir = self.config.data_root.join("memory");
        let mut items: Vec<Value> = Vec::new();
        let proj_filter = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !ha_types::is_global_project(s));

        if proj_filter.is_none() {
            for spec in MEMORY_SCOPE_SPEC_TABLE {
                if let Some(rel_file) = spec.global_rel_file {
                    let full_path = mem_dir.join(rel_file);
                    if let Ok(raw) = std::fs::read_to_string(&full_path) {
                        let source_rel = format!("memory/{rel_file}");
                        items.extend(parse_stored_memory_markdown_entries(
                            &raw,
                            spec.wire_code,
                            None,
                            &source_rel,
                        ));
                    }
                }
            }
        }

        let proj_dir = mem_dir.join("projects");
        if let Ok(rd) = std::fs::read_dir(&proj_dir) {
            let mut paths: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect();
            paths.sort();
            for p in paths {
                let stem = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                if stem.is_empty() {
                    continue;
                }
                if let Some(target) = proj_filter {
                    if stem != target {
                        continue;
                    }
                }
                if let Ok(raw) = std::fs::read_to_string(&p) {
                    let rel = format!("memory/projects/{stem}.md");
                    items.extend(parse_stored_memory_markdown_entries(
                        &raw,
                        "project_memory",
                        Some(&stem),
                        &rel,
                    ));
                }
            }
        }

        // Show newest appended entries first so recently committed memories appear at the top.
        items.reverse();
        let project_requirements = proj_filter
            .and_then(|pid| {
                self.find_project_cwd(pid)
                    .and_then(|cwd| extract_project_requirements_memory_doc(pid, &cwd))
            })
            .unwrap_or(Value::Null);
        json!({
            "ok": true,
            "total": items.len(),
            "items": items,
            "projectRequirements": project_requirements,
        })
    }
}


