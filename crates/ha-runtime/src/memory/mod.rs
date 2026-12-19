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
///   1-based line numbers so agents can progressively expand sections via `read_file`.
pub(crate) fn format_two_tier_memory_doc(
    raw: &str,
    path: &std::path::Path,
    label: &str,
    head_byte_limit: usize,
) -> Option<String> {
    let path_str = path.display().to_string();
    ha_operators::subjects::s8_memory_approval_plan::format_two_tier_memory_doc_pure(
        raw,
        &path_str,
        label,
        head_byte_limit,
        ha_operators::subjects::s8_memory_approval_plan::DEFAULT_MEMORY_APPROVAL_POLICY_TABLE
            .core_memory_toc_max_items,
    )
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

#[cfg(test)]
mod project_requirements_memory_tests {
    use super::extract_project_requirements_memory_doc;
    use serde_json::json;

    #[test]
    fn extracts_active_appsdk_requirements_and_markdown_fallback() {
        let root = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("ha-req-mem-test-{}", uuid::Uuid::new_v4().simple()));
        let appsdk_dir = root.join(".appsdk");
        std::fs::create_dir_all(&appsdk_dir).expect("create .appsdk");
        let req_json = json!({
            "changes": [
                {
                    "version": 1,
                    "request": { "requirement_id": "r1", "text": "旧版本需求" },
                    "result": { "requirement_id": "r1", "status": "active", "text": "旧版本需求", "version": 1 }
                },
                {
                    "version": 2,
                    "request": { "requirement_id": "r1", "text": "新版本需求" },
                    "result": { "requirement_id": "r1", "status": "active", "text": "新版本需求", "version": 2 }
                },
                {
                    "version": 3,
                    "request": { "requirement_id": "r2", "text": "已废弃需求" },
                    "result": { "requirement_id": "r2", "status": "removed", "text": "已废弃需求", "version": 3 }
                }
            ]
        });
        std::fs::write(appsdk_dir.join("requirements.json"), req_json.to_string()).unwrap();

        let doc = extract_project_requirements_memory_doc("proj-demo", &root.to_string_lossy())
            .expect("should parse .appsdk/requirements.json");
        assert_eq!(doc["relPath"], ".appsdk/requirements.json");
        assert_eq!(doc["format"], "appsdk_json");
        let entries = doc["entries"].as_array().expect("entries array");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], "r1");
        assert_eq!(entries[0]["text"], "新版本需求");
        assert_eq!(entries[0]["version"], 2);

        // Remove .appsdk/requirements.json and verify markdown fallback.
        std::fs::remove_dir_all(&appsdk_dir).unwrap();
        let docs_dir = root.join("docs");
        std::fs::create_dir_all(&docs_dir).unwrap();
        std::fs::write(docs_dir.join("requirements.md"), "# 项目需求总纲\n\n第一条核心要求").unwrap();
        let md_doc = extract_project_requirements_memory_doc("proj-demo", &root.to_string_lossy())
            .expect("should parse docs/requirements.md");
        assert_eq!(md_doc["relPath"], "docs/requirements.md");
        assert_eq!(md_doc["format"], "markdown");
        assert!(md_doc["markdown"].as_str().unwrap().contains("第一条核心要求"));

        std::fs::remove_dir_all(&root).ok();
    }
}

