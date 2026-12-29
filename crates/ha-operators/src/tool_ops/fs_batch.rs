//! In-process, zero-subprocess native batch workspace operators (`fs.read_batch`, `fs.multi_edit`, `fs.regex_replace`).
//!
//! Eliminates Python/sed/cat subprocess spawns for multi-file reads, exact multi-hunk/multi-file edits,
//! and multi-file regex replacements while enforcing 100% identical `S5ToolSandboxPlan` path, symlink,
//! and sandbox boundaries and accounting `FileChangeRecord`s for `deliveryVersion` & Reviewer gates.

use super::{
    arg_str, build_line_diff,
    shell_semantic::{denied_result, fail_result},
    ToolContext,
};
use crate::subjects::s5_tool_sandbox::{
    s5_tool_sandbox_plan, AdmittedToolAction, AdmittedToolExecution, ToolSandboxContext,
    ToolSandboxRequest,
};
use ha_types::{FileChangeRecord, ToolCall, ToolResult, ToolSemantic};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FsNativeBatchKind {
    ReadBatch,
    MultiEdit,
    RegexReplace,
}

// @table:decisions object=FsNativeBatchTool module=fs_batch
const FS_NATIVE_BATCH_TOOL_TABLE: &[(&'static str, FsNativeBatchKind)] = &[
    ("fs.read_batch", FsNativeBatchKind::ReadBatch),
    ("fs.multi_edit", FsNativeBatchKind::MultiEdit),
    ("fs.regex_replace", FsNativeBatchKind::RegexReplace),
];

fn lookup_fs_native_batch_kind(name: &str) -> Option<FsNativeBatchKind> {
    appsdk_table_engine::find_rule(FS_NATIVE_BATCH_TOOL_TABLE, |row| row.0 == name)
        .expect("FS_NATIVE_BATCH_TOOL_TABLE must be conflict-free")
        .map(|row| row.1)
}

pub fn is_fs_native_batch_tool(name: &str) -> bool {
    lookup_fs_native_batch_kind(name).is_some()
}

fn admit_single_read_path(
    ctx: &ToolContext<'_>,
    canonical_repo: &str,
    outer_call: &ToolCall,
    raw_path: &str,
) -> Result<PathBuf, ToolResult> {
    let mut args = BTreeMap::new();
    args.insert("path".to_string(), Value::String(raw_path.to_string()));
    let probe = ToolCall {
        call_id: outer_call.call_id.clone(),
        name: "read_file".to_string(),
        arguments: args,
    };
    let plan_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        ctx.workspace_root,
        canonical_repo.to_string(),
        ctx.sandbox,
        None,
        &probe,
    );
    match s5_tool_sandbox_plan().run(&plan_ctx, ToolSandboxRequest::default()) {
        Ok(AdmittedToolExecution::Execute {
            action: AdmittedToolAction::ReadFile { resolved_path },
            ..
        }) => Ok(resolved_path),
        Ok(AdmittedToolExecution::ImmediateResult(mut denied)) => {
            denied.name = outer_call.name.clone();
            Err(denied)
        }
        Ok(_) => Err(fail_result(
            outer_call,
            &format!("unexpected sandbox admission for read `{raw_path}`"),
        )),
        Err(msg) => Err(fail_result(outer_call, &msg)),
    }
}

fn admit_single_write_path(
    ctx: &ToolContext<'_>,
    canonical_repo: &str,
    outer_call: &ToolCall,
    raw_path: &str,
) -> Result<PathBuf, ToolResult> {
    let mut args = BTreeMap::new();
    args.insert("path".to_string(), Value::String(raw_path.to_string()));
    args.insert("content".to_string(), Value::String(String::new()));
    let probe = ToolCall {
        call_id: outer_call.call_id.clone(),
        name: "write_file".to_string(),
        arguments: args,
    };
    let plan_ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        ctx.workspace_root,
        canonical_repo.to_string(),
        ctx.sandbox,
        None,
        &probe,
    );
    match s5_tool_sandbox_plan().run(&plan_ctx, ToolSandboxRequest::default()) {
        Ok(AdmittedToolExecution::Execute {
            action: AdmittedToolAction::WriteFile { resolved_path, .. },
            ..
        }) => Ok(resolved_path),
        Ok(AdmittedToolExecution::ImmediateResult(mut denied)) => {
            denied.name = outer_call.name.clone();
            Err(denied)
        }
        Ok(_) => Err(fail_result(
            outer_call,
            &format!("unexpected sandbox admission for write `{raw_path}`"),
        )),
        Err(msg) => Err(fail_result(outer_call, &msg)),
    }
}

fn batch_io_failure(call: &ToolCall, label: &str, err: std::io::Error) -> ToolResult {
    let msg = format!("{label}: {err}");
    match err.kind() {
        std::io::ErrorKind::PermissionDenied => denied_result(call, &msg),
        _ => fail_result(call, &msg),
    }
}

fn ok_batch_result(
    call: &ToolCall,
    category: &str,
    default_title: String,
    output: String,
    file_changes: Vec<FileChangeRecord>,
) -> ToolResult {
    let title = arg_str(call, "purpose")
        .map(ToString::to_string)
        .unwrap_or(default_title);
    let diff = file_changes.first().and_then(|fc| fc.diff.clone());
    let summary = Some(output.chars().take(160).collect());
    ToolResult {
        call_id: call.call_id.clone(),
        name: call.name.clone(),
        ok: true,
        output,
        semantic: Some(ToolSemantic {
            category: category.to_string(),
            title,
            action: Some(call.name.clone()),
            status: "succeeded".to_string(),
            summary,
            diff,
            file_changes,
            permission_blocked: false,
            blocked_capability: None,
            shell_tool: None,
        }),
    }
}

pub fn execute_fs_native_batch_tool(ctx: &ToolContext<'_>, call: &ToolCall) -> ToolResult {
    let canonical_repo = fs::canonicalize(ctx.workspace_root)
        .unwrap_or_else(|_| ctx.workspace_root.to_path_buf())
        .display()
        .to_string();

    match lookup_fs_native_batch_kind(&call.name) {
        Some(FsNativeBatchKind::ReadBatch) => exec_read_batch(ctx, &canonical_repo, call),
        Some(FsNativeBatchKind::MultiEdit) => exec_multi_edit(ctx, &canonical_repo, call),
        Some(FsNativeBatchKind::RegexReplace) => exec_regex_replace(ctx, &canonical_repo, call),
        None => fail_result(call, &format!("unknown batch fs operator `{}`", call.name)),
    }
}

fn exec_read_batch(
    ctx: &ToolContext<'_>,
    canonical_repo: &str,
    call: &ToolCall,
) -> ToolResult {
    let Some(paths_arr) = call.arguments.get("paths").and_then(Value::as_array) else {
        return fail_result(call, "fs.read_batch requires a non-empty `paths` string array");
    };
    let raw_paths: Vec<&str> = paths_arr
        .iter()
        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
        .collect();
    if raw_paths.is_empty() {
        return fail_result(call, "fs.read_batch requires at least one non-empty path in `paths`");
    }
    let start_line = call
        .arguments
        .get("startLine")
        .and_then(Value::as_u64)
        .map(|n| (n.max(1) as usize) - 1);
    let end_line = call
        .arguments
        .get("endLine")
        .and_then(Value::as_u64)
        .map(|n| n.max(1) as usize);

    let mut sections = Vec::with_capacity(raw_paths.len());
    for raw in &raw_paths {
        let resolved = match admit_single_read_path(ctx, canonical_repo, call, raw) {
            Ok(p) => p,
            Err(res) => return res,
        };
        if let Err(denied) = super::check_android_storage_access(
            ctx,
            call,
            std::path::Path::new(raw),
            &resolved,
            crate::android_storage_policy_op::StorageAccessKind::Read,
        ) {
            return denied;
        }
        let content = match fs::read_to_string(&resolved) {
            Ok(t) => t,
            Err(e) => {
                let msg = super::tool_error_hints::format_read_text_io_error(raw, &resolved, &e);
                return match e.kind() {
                    std::io::ErrorKind::PermissionDenied => denied_result(call, &msg),
                    _ => fail_result(call, &msg),
                };
            }
        };
        let body = if start_line.is_some() || end_line.is_some() {
            let lines: Vec<&str> = content.lines().collect();
            let lo = start_line.unwrap_or(0).min(lines.len());
            let hi = end_line.unwrap_or(lines.len()).min(lines.len()).max(lo);
            lines[lo..hi].join("\n")
        } else {
            content
        };
        sections.push(format!("=== {raw} ===\n{body}"));
    }

    ok_batch_result(
        call,
        "read",
        format!("批量读取 {} 个文件", raw_paths.len()),
        sections.join("\n\n"),
        Vec::new(),
    )
}

fn exec_multi_edit(
    ctx: &ToolContext<'_>,
    canonical_repo: &str,
    call: &ToolCall,
) -> ToolResult {
    let default_path = arg_str(call, "path");
    let Some(edits_arr) = call.arguments.get("edits").and_then(Value::as_array) else {
        return fail_result(call, "fs.multi_edit requires a non-empty `edits` array");
    };
    if edits_arr.is_empty() {
        return fail_result(call, "fs.multi_edit `edits` array must not be empty");
    }

    struct PlannedEdit {
        file_slot: usize,
        old_text: String,
        new_text: String,
    }
    struct FileBuffer {
        raw_path: String,
        resolved_path: PathBuf,
        original: String,
        working: String,
    }

    let mut files: Vec<FileBuffer> = Vec::new();
    let mut slot_by_resolved: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut planned: Vec<PlannedEdit> = Vec::with_capacity(edits_arr.len());

    for (idx, item) in edits_arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return fail_result(call, &format!("fs.multi_edit edits[{idx}] must be an object"));
        };
        let raw_path = obj
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(default_path);
        let Some(raw_path) = raw_path else {
            return fail_result(
                call,
                &format!("fs.multi_edit edits[{idx}] missing `path` (and no top-level `path` given)"),
            );
        };
        let Some(old_text) = obj.get("oldText").and_then(Value::as_str) else {
            return fail_result(call, &format!("fs.multi_edit edits[{idx}] missing `oldText`"));
        };
        if old_text.is_empty() {
            return fail_result(
                call,
                &format!("fs.multi_edit edits[{idx}] `oldText` must not be empty"),
            );
        }
        let Some(new_text) = obj.get("newText").and_then(Value::as_str) else {
            return fail_result(call, &format!("fs.multi_edit edits[{idx}] missing `newText`"));
        };

        let resolved = match admit_single_write_path(ctx, canonical_repo, call, raw_path) {
            Ok(p) => p,
            Err(res) => return res,
        };
        if let Err(denied) = super::check_android_storage_access(
            ctx,
            call,
            std::path::Path::new(raw_path),
            &resolved,
            crate::android_storage_policy_op::StorageAccessKind::Write,
        ) {
            return denied;
        }
        let slot = if let Some(&existing) = slot_by_resolved.get(&resolved) {
            existing
        } else {
            let content = match fs::read_to_string(&resolved) {
                Ok(t) => t,
                Err(e) => return batch_io_failure(call, &format!("read {}", resolved.display()), e),
            };
            let s = files.len();
            files.push(FileBuffer {
                raw_path: raw_path.to_string(),
                resolved_path: resolved.clone(),
                working: content.clone(),
                original: content,
            });
            slot_by_resolved.insert(resolved, s);
            s
        };
        planned.push(PlannedEdit {
            file_slot: slot,
            old_text: old_text.to_string(),
            new_text: new_text.to_string(),
        });
    }

    // Apply all edits in memory first so any missing `oldText` aborts atomically before writing disk!
    for (idx, ed) in planned.iter().enumerate() {
        let fb = &mut files[ed.file_slot];
        if !fb.working.contains(&ed.old_text) {
            return fail_result(
                call,
                &format!(
                    "fs.multi_edit edits[{idx}] `oldText` not found in {} (atomic rollback: 0 files written)",
                    fb.resolved_path.display()
                ),
            );
        }
        fb.working = fb.working.replacen(&ed.old_text, &ed.new_text, 1);
    }

    let mut file_changes = Vec::new();
    let mut total_added = 0usize;
    let mut total_removed = 0usize;
    let mut touched_paths = Vec::new();
    for fb in &files {
        if fb.working == fb.original {
            continue;
        }
        if let Err(e) = fs::write(&fb.resolved_path, &fb.working) {
            return batch_io_failure(call, &format!("write {}", fb.resolved_path.display()), e);
        }
        let fc = build_line_diff(&fb.raw_path, &fb.original, &fb.working);
        total_added += fc.added;
        total_removed += fc.removed;
        touched_paths.push(fb.raw_path.clone());
        file_changes.push(fc);
    }

    let out = json!({
        "ok": true,
        "editsApplied": planned.len(),
        "filesModified": file_changes.len(),
        "added": total_added,
        "removed": total_removed,
        "paths": touched_paths,
    })
    .to_string();

    ok_batch_result(
        call,
        "write",
        format!("批量编辑 {} 个文件", file_changes.len()),
        out,
        file_changes,
    )
}

fn exec_regex_replace(
    ctx: &ToolContext<'_>,
    canonical_repo: &str,
    call: &ToolCall,
) -> ToolResult {
    let Some(pattern) = call
        .arguments
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return fail_result(call, "fs.regex_replace requires a non-empty `pattern`");
    };
    let Some(replacement) = call.arguments.get("replacement").and_then(Value::as_str) else {
        return fail_result(call, "fs.regex_replace requires string `replacement`");
    };
    let re = match regex::Regex::new(pattern) {
        Ok(r) => r,
        Err(e) => return fail_result(call, &format!("invalid regex `pattern`: {e}")),
    };

    let mut raw_paths: Vec<String> = Vec::new();
    let mut seen_raw = BTreeSet::new();
    if let Some(p) = arg_str(call, "path") {
        if seen_raw.insert(p.to_string()) {
            raw_paths.push(p.to_string());
        }
    }
    if let Some(arr) = call.arguments.get("paths").and_then(Value::as_array) {
        for item in arr {
            if let Some(p) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if seen_raw.insert(p.to_string()) {
                    raw_paths.push(p.to_string());
                }
            }
        }
    }
    if raw_paths.is_empty() {
        return fail_result(
            call,
            "fs.regex_replace requires at least one target file in `path` or `paths`",
        );
    }

    let mut targets: Vec<(String, PathBuf, String)> = Vec::with_capacity(raw_paths.len());
    let mut seen_resolved = BTreeSet::new();
    for raw in &raw_paths {
        let resolved = match admit_single_write_path(ctx, canonical_repo, call, raw) {
            Ok(p) => p,
            Err(res) => return res,
        };
        if let Err(denied) = super::check_android_storage_access(
            ctx,
            call,
            std::path::Path::new(raw),
            &resolved,
            crate::android_storage_policy_op::StorageAccessKind::Write,
        ) {
            return denied;
        }
        if !seen_resolved.insert(resolved.clone()) {
            continue;
        }
        let orig = match fs::read_to_string(&resolved) {
            Ok(t) => t,
            Err(e) => return batch_io_failure(call, &format!("read {}", resolved.display()), e),
        };
        targets.push((raw.clone(), resolved, orig));
    }

    let mut file_changes = Vec::new();
    let mut total_replacements = 0usize;
    let mut modified_paths = Vec::new();
    for (raw, resolved, orig) in &targets {
        let matches = re.find_iter(orig).count();
        if matches == 0 {
            continue;
        }
        let updated = re.replace_all(orig, replacement).into_owned();
        if updated == *orig {
            continue;
        }
        if let Err(e) = fs::write(resolved, &updated) {
            return batch_io_failure(call, &format!("write {}", resolved.display()), e);
        }
        total_replacements += matches;
        modified_paths.push(raw.clone());
        file_changes.push(build_line_diff(raw, orig, &updated));
    }

    let out = json!({
        "ok": true,
        "filesChecked": targets.len(),
        "filesModified": file_changes.len(),
        "replacements": total_replacements,
        "paths": modified_paths,
    })
    .to_string();

    ok_batch_result(
        call,
        "write",
        format!("正则替换 {} 个文件", file_changes.len()),
        out,
        file_changes,
    )
}
