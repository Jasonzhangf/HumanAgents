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
        json!({
            "ok": true,
            "total": items.len(),
            "items": items,
        })
    }
}

