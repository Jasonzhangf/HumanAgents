//! Complete JSON Schema parameter definitions for all 21 `tool-schema-v2` primitives,
//! matching the exact argument keys read by `tools::execute_tool_v2`.

use mini_config::TOOL_SCHEMA_V2_MANIFEST;
use serde_json::{json, Value};

/// Return the JSON Schema `parameters` object for a single `tool-schema-v2` tool.
pub fn tool_parameters_schema(name: &str) -> Value {
    use crate::g15_tables::ToolPrimitiveKind as T;
    let kind = appsdk_table_engine::find_rule(crate::g15_tables::TOOL_PRIMITIVE_TABLE, |r| {
        r.name == name
    })
    .ok()
    .flatten()
    .map(|r| r.kind);
    match kind {
        Some(T::ReadFile) => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path relative to workspace root or absolute path." },
                "startLine": { "type": "integer", "description": "1-indexed start line (inclusive)." },
                "endLine": { "type": "integer", "description": "1-indexed end line (inclusive)." }
            },
            "required": ["path"]
        }),
        Some(T::ReadImage) => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Image file path relative to workspace root or absolute path." }
            },
            "required": ["path"]
        }),
        Some(T::WriteFile) => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Destination file path." },
                "content": { "type": "string", "description": "Full UTF-8 file contents to write atomically." }
            },
            "required": ["path", "content"]
        }),
        Some(T::EditFile) => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Target file path." },
                "target": { "type": "string", "description": "Exact existing text slice to replace." },
                "replacement": { "type": "string", "description": "Replacement text." }
            },
            "required": ["path", "target", "replacement"]
        }),
        Some(T::FsOp) => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["list", "stat", "mkdir", "search"], "description": "Filesystem operation." },
                "path": { "type": "string", "description": "Directory or file path (defaults to workspace root)." },
                "query": { "type": "string", "description": "Substring query when op is search." }
            },
            "required": ["op"]
        }),
        Some(T::ExecCommand) => json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Shell command line to execute under host safety guard." },
                "cwd": { "type": "string", "description": "Optional working directory." },
                "timeoutMs": { "type": "integer", "description": "Timeout in milliseconds (default 60000, min 1000, max 300000)." }
            },
            "required": ["command"]
        }),
        Some(T::ExecOp) => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Local managed job op (list, status, jobs) or remote plugin-zterm op (exec, zterm.status, devices, sessions, create_session, close_session, hub_upload, hub_download)." },
                "jobId": { "type": "string", "description": "Optional local exec job ID filter." },
                "taskId": { "type": "string", "description": "Optional task ID filter for local exec jobs." },
                "command": { "type": "string", "description": "Command line to execute remotely." },
                "device": { "type": "string", "description": "Optional remote device name." },
                "session": { "type": "string", "description": "Optional remote session ID." },
                "timeoutMs": { "type": "integer", "description": "Optional RPC timeout in milliseconds (clamped 5000..=300000)." }
            },
            "required": ["op"]
        }),
        Some(T::ScheduleOp) => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Timer/patrol op: timers.{create,cancel,list,due_check} or patrol.{status,list,create,update,toggle,delete,trigger_now,emit,receive}." },
                "taskId": { "type": "string", "description": "Associated task ID (auto-injected if omitted)." },
                "projectId": { "type": "string", "description": "Associated project ID (auto-injected if omitted)." },
                "delaySecs": { "type": "integer", "description": "Optional relative delay in seconds." },
                "delayMs": { "type": "integer", "description": "Optional relative delay in milliseconds (rounded up to seconds)." },
                "fireAt": { "type": "string", "description": "Optional RFC3339 fire timestamp (empty string ignored)." },
                "title": { "type": "string", "description": "Optional timer or patrol job title." },
                "reason": { "type": "string", "description": "Optional wake/fire reason." },
                "timeoutMs": { "type": "integer", "description": "Optional RPC timeout in milliseconds (> 0; omit or 0 uses plugin default)." }
            },
            "required": ["op"]
        }),
        Some(T::ToolCall) => json!({
            "type": "object",
            "properties": {
                "pluginId": { "type": "string", "description": "Target plugin identifier." },
                "method": { "type": "string", "description": "JSON-RPC method name." },
                "params": { "type": "object", "description": "Method parameters object." }
            },
            "required": ["pluginId", "method"]
        }),
        Some(T::AskUser) => json!({
            "type": "object",
            "properties": {
                "question": { "type": "string", "description": "Last-resort question ONLY when physically blocked on human-only credentials/login/CAPTCHA/2FA or unauthorized destructive/external actions. Never ask for paths, IDs, logs, or engineering/design choices you own." },
                "options": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional selectable answer labels."
                },
                "multiSelect": { "type": "boolean", "description": "Allow multiple selected options." }
            },
            "required": ["question"]
        }),
        Some(T::UserReply) => json!({
            "type": "object",
            "properties": {
                "text": { "type": "string", "description": "Concise progress reply text for the user." },
                "message": { "type": "string", "description": "Alias for text." }
            },
            "required": ["text"]
        }),
        Some(T::UserPresent) => json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Artifact or report title." },
                "text": { "type": "string", "description": "Structured report or artifact content." },
                "content": { "type": "string", "description": "Alias for text." }
            },
            "required": ["text"]
        }),
        Some(T::TurnEnd) => json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string", "description": "Final summary of the turn outcome." },
                "status": { "type": "string", "description": "Completion status (e.g. completed, handed_off, blocked_candidate). Workers never self-block or self-fail: submit blocked_candidate to @your leader; top-level leaders must call ask.user only when human input is genuinely required." },
                "reviewVerdict": { "type": "string", "enum": ["pass", "rework"], "description": "Optional structured reviewer verdict (pass or rework)." },
                "reviewedTaskId": { "type": "string", "description": "Optional target worker task ID being reviewed." },
                "reportPath": { "type": "string", "description": "Optional path to the verification or review report." }
            },
            "required": ["summary"]
        }),
        Some(T::SwarmSpawn) => json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Short child task title." },
                "directive": { "type": "string", "description": "Full instructions for the spawned child task (required, non-empty)." },
                "projectId": { "type": "string", "description": "Optional target project ID." },
                "owner": { "type": "string", "description": "Assignee agent key. For parallel workers/reviewers, assign distinct named keys (e.g. `<projectId>:reviewer`, `<projectId>:worker-store`, `<projectId>:worker-ui`) so each is individually addressable via `@name` on the Scoped Board instead of sharing one anonymous `<projectId>:implicit` key." },
                "agentKey": { "type": "string", "description": "Alias for owner agent key (prefer distinct named keys per concurrent worker)." },
                "subagentRole": { "type": "string", "description": "Optional subagent role (worker, reviewer, auditor)." },
                "taskKind": { "type": "string", "description": "Optional task kind metadata." },
                "bugIds": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional linked bug IDs."
                },
                "workspaceCwd": { "type": "string", "description": "Optional working directory path." },
                "workspaceMode": { "type": "string", "enum": ["inherit", "worktree"], "description": "Optional workspace mode (`inherit` for readers/reviewers, `worktree` for isolated concurrent writers)." },
                "verifyTargetTaskId": { "type": "string", "description": "Optional worker task ID this spawned verifier checks; back-links assignedVerifier on that worker." },
                "assignedVerifier": { "type": "string", "description": "Optional verifier agent key assigned to review this spawned worker task." },
                "sessionId": { "type": "string", "description": "Optional chat session ID." }
            },
            "required": ["title", "directive"]
        }),
        Some(T::SwarmSend) => json!({
            "type": "object",
            "properties": {
                "taskId": { "type": "string", "description": "Target task ID." },
                "message": { "type": "string", "description": "Message or steering instruction." },
                "steer": { "type": "boolean", "description": "If true, deliver as an active steer signal." }
            },
            "required": ["taskId", "message"]
        }),
        Some(T::SwarmStop) => json!({
            "type": "object",
            "properties": {
                "taskId": { "type": "string", "description": "Target task ID to stop." },
                "reason": { "type": "string", "description": "Short stop reason." }
            },
            "required": ["taskId"]
        }),
        Some(T::SwarmOp) => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["list", "status", "children", "wait"], "description": "Swarm inspection operation." }
            },
            "required": ["op"]
        }),
        Some(T::TaskOp) => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Task operation (status, enqueue, start, wait, review, complete, stop, fail, plan, update_goal)." },
                "taskId": { "type": "string", "description": "Target task ID (defaults to current task)." },
                "status": { "type": "string", "description": "Optional target status." },
                "summary": { "type": "string", "description": "Optional status/closeout summary." },
                "goal": { "type": "string", "description": "New task goal/directive when op is update_goal." },
                "title": { "type": "string", "description": "Concise task and session title (<= 50 chars) when op is update_goal." },
                "updateSessionTitle": { "type": "boolean", "description": "Defaults to true: also renames the current interactive chat session title." }
            },
            "required": ["op"]
        }),
        Some(T::CheckpointOp) => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["list", "load", "save"], "description": "Checkpoint operation." },
                "taskId": { "type": "string", "description": "Target task ID (defaults to current task)." },
                "summary": { "type": "string", "description": "Checkpoint summary when op is save." },
                "detail": { "type": "string", "description": "Detailed checkpoint notes." },
                "purpose": { "type": "string", "description": "Optional goal/purpose section." },
                "process": { "type": "string", "description": "Optional process/steps section." },
                "result": { "type": "string", "description": "Optional result/verification section." },
                "keyFacts": { "type": "array", "items": { "type": "string" }, "description": "Verified durable facts, decisions, and constraints to preserve after folding." },
                "artifacts": { "type": "array", "items": { "type": "string" }, "description": "Key file paths, PRs, commits, or artifact locations to preserve after folding." },
                "foldContext": { "type": "boolean", "description": "Defaults to true: immediately folds completed stage history out of live context while retaining BP1–BP3 prefix and root goal." },
                "turnCount": { "type": "integer", "description": "Optional turn count." }
            },
            "required": ["op"]
        }),
        Some(T::LedgerOp) => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Ledger operation: bug.{list,create,update,dispatch_ticket}, ticket.{list,get,create,update,triage,start,resolve,reject,audit,reopen}, board.{list,post}, review.record, memory.{list,read,upsert,delete,consolidate}, workspace.list, design.list." },
                "id": { "type": "string", "description": "Optional bug, ticket, or memory entry ID." },
                "bugId": { "type": "string", "description": "Optional bug ID." },
                "ticketId": { "type": "string", "description": "Optional ticket ID." },
                "projectId": { "type": "string", "description": "Optional project ID (auto-injected from current task if omitted)." },
                "scope": { "type": "string", "description": "Optional scope (`project` or `global`) for board/memory ops." },
                "title": { "type": "string", "description": "Record title for bug/ticket/memory create or upsert." },
                "description": { "type": "string", "description": "Record description (also accepted as fallback body for board.post)." },
                "body": { "type": "string", "description": "Message body for board.post (include `@<target>` to mention/wake members)." },
                "kind": { "type": "string", "description": "Board message kind for board.post (`progress`, `handoff`, `question`, `blocker`, `review_ok`, `done`, `note`)." },
                "author": { "type": "string", "description": "Optional board author agent key (defaults to current caller agent)." },
                "since": { "description": "Optional board.list lower-bound seq integer or `\"unread\"` to read after this task's `lastSeenBoardSeq` cursor." },
                "unreadOnly": { "type": "boolean", "description": "If true on board.list, returns only entries after this task's `lastSeenBoardSeq` cursor and advances the cursor." },
                "includeRoster": { "type": "boolean", "description": "Defaults to true for board.list: returns active non-archived tasks (`roster`) and caller's owned/supervised tasks (`myTasks`)." },
                "rootTaskId": { "type": "string", "description": "Optional root task ID for board.post (defaults to current task)." },
                "reviewerTaskId": { "type": "string", "description": "Optional reviewer task ID for review.record (defaults to fromTaskId)." },
                "reviewedTaskId": { "type": "string", "description": "Optional target worker task ID for review.record." },
                "verdict": { "type": "string", "description": "Review verdict for review.record (`pass`/`approved`/`ok`/`verified`/`lgtm` -> `pass`, `rework`/`reject`/`fail`/`changes_requested` -> `rework`)." },
                "reviewVerdict": { "type": "string", "description": "Alias for verdict on review.record (`pass` or `rework`)." },
                "reportPath": { "type": "string", "description": "Optional review report path for review.record." },
                "status": { "type": "string", "description": "Optional target status." },
                "resolution": { "type": "string", "description": "Optional resolution note for ticket updates." },
                "reviewReceiptId": { "type": "string", "description": "Optional linked review receipt ID for ticket updates." },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Tags array for memory.upsert."
                },
                "tag": { "type": "string", "description": "Tag filter for memory.list." },
                "summary": { "type": "string", "description": "Short L1 summary for memory.upsert." },
                "detail": { "type": "string", "description": "Detailed L2 body for memory.upsert." },
                "notes": { "type": "string", "description": "Notes for memory.consolidate." }
            },
            "required": ["op"]
        }),
        Some(T::CodeOp) => json!({
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["search", "symbols", "discover-verify", "calls", "value-flow", "unused", "ast", "check", "files", "slice", "diff-impact"],
                    "description": "nn-code operation: search (text/regex), symbols (find symbol or list declarations when symbol omitted), discover-verify (verify symbol defs/refs), calls (callers/callees), value-flow (data flow), unused (dead-code check), ast (structural match), check (staged/rev/all rule check), files (repo file tree), slice (exact path:start-end lines), diff-impact (blast radius)."
                },
                "repo": { "type": "string", "description": "Optional repository root (defaults to workspace root)." },
                "pattern": { "type": "string", "description": "Search text/regex or AST pattern (for search/ast)." },
                "query": { "type": "string", "description": "Alias for pattern or symbol." },
                "symbol": { "type": "string", "description": "Target symbol name (for symbols/discover-verify/calls/value-flow/unused). Omit on symbols to list top-level declarations." },
                "scope": { "type": "string", "description": "Optional subdirectory/file scope filter." },
                "language": { "type": "string", "description": "Optional language filter (rust, ts, js, python, c, cpp, swift)." },
                "regex": { "type": "boolean", "description": "Enable regex matching for search." },
                "word": { "type": "boolean", "description": "Enable whole-word matching for search." },
                "declarationsOnly": { "type": "boolean", "description": "Return only declarations for symbols." },
                "direction": { "type": "string", "description": "Direction for calls/value-flow." },
                "maxDepth": { "type": "integer", "description": "Max traversal depth for calls/value-flow/diff-impact." },
                "anchorFile": { "type": "string", "description": "Optional anchor file for calls." },
                "anchorLine": { "type": "integer", "description": "Optional anchor line for calls." },
                "ignoreTests": { "type": "boolean", "description": "Ignore test files for discover-verify/calls/value-flow/unused." },
                "selector": { "type": "string", "description": "AST selector for ast." },
                "strictness": { "type": "string", "description": "AST strictness for ast." },
                "staged": { "type": "boolean", "description": "Check staged changes for check." },
                "rev": { "type": "string", "description": "Git revision for check/diff-impact." },
                "rule": { "type": "string", "description": "Specific rule ID for check." },
                "glob": { "type": "string", "description": "Glob pattern for files." },
                "ext": { "type": "string", "description": "File extension filter for files." },
                "depth": { "type": "integer", "description": "Max depth for files." },
                "tree": { "type": "boolean", "description": "Tree output for files." },
                "range": { "type": "string", "description": "Line range for slice (e.g. src/lib.rs:10-40)." },
                "maxTotalLines": { "type": "integer", "description": "Max returned lines for slice." },
                "maxResults": { "type": "integer", "description": "Max result count." }
            },
            "required": ["op"]
        }),
        None => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Operation name." }
            }
        }),
    }
}

/// Build OpenAI/Anthropic-compatible tool definitions filtered to a role's allowed tool list.
/// An empty `allowed_tools` slice exposes all 21 `tool-schema-v2` primitives.
pub fn build_tool_defs_for_role(allowed_tools: &[String]) -> Vec<Value> {
    TOOL_SCHEMA_V2_MANIFEST
        .iter()
        .filter(|spec| allowed_tools.is_empty() || allowed_tools.iter().any(|a| a == spec.name))
        .map(|spec| {
            let description = appsdk_table_engine::find_rule(
                crate::g15_tables::TOOL_PRIMITIVE_TABLE,
                |r| r.name == spec.name,
            )
            .ok()
            .flatten()
            .and_then(|r| r.description_override)
            .unwrap_or(spec.summary);
            json!({
                "name": spec.name,
                "description": description,
                "parameters": tool_parameters_schema(spec.name),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_21_tool_schemas_have_non_empty_properties() {
        assert_eq!(TOOL_SCHEMA_V2_MANIFEST.len(), 21);
        for spec in TOOL_SCHEMA_V2_MANIFEST {
            let schema = tool_parameters_schema(spec.name);
            let props = schema
                .get("properties")
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("tool {} missing properties object", spec.name));
            assert!(!props.is_empty(), "tool {} has empty properties", spec.name);
        }
        let all = build_tool_defs_for_role(&[]);
        assert_eq!(all.len(), 21);
        let filtered = build_tool_defs_for_role(&["read_file".to_string(), "turn.end".to_string()]);
        assert_eq!(filtered.len(), 2);
        // Deterministic serialization order across repeated calls for KV-Cache stability.
        for role in mini_config::MINI_PROMPT_ROLE_COMPOSITION_TABLE {
            let allowed: Vec<String> = role.allowed_tools.iter().map(|s| (*s).to_string()).collect();
            let s1 = serde_json::to_string(&build_tool_defs_for_role(&allowed)).expect("serialize 1");
            let s2 = serde_json::to_string(&build_tool_defs_for_role(&allowed)).expect("serialize 2");
            assert_eq!(s1, s2, "tool defs for role {} must be byte-identical", role.role_id);
        }
    }
}
