//! Complete JSON Schema parameter definitions for all 21 `tool-schema-v2` primitives,
//! matching the exact argument keys read by `tools::execute_tool_v2`.

use mini_config::TOOL_SCHEMA_V2_MANIFEST;
use serde_json::{json, Value};

/// Return the JSON Schema `parameters` object for a single `tool-schema-v2` tool.
pub fn tool_parameters_schema(name: &str) -> Value {
    match name {
        "read_file" => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path relative to workspace root or absolute path." },
                "startLine": { "type": "integer", "description": "1-indexed start line (inclusive)." },
                "endLine": { "type": "integer", "description": "1-indexed end line (inclusive)." }
            },
            "required": ["path"]
        }),
        "read_image" => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Image file path relative to workspace root or absolute path." }
            },
            "required": ["path"]
        }),
        "write_file" => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Destination file path." },
                "content": { "type": "string", "description": "Full UTF-8 file contents to write atomically." }
            },
            "required": ["path", "content"]
        }),
        "edit_file" => json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Target file path." },
                "target": { "type": "string", "description": "Exact existing text slice to replace." },
                "replacement": { "type": "string", "description": "Replacement text." }
            },
            "required": ["path", "target", "replacement"]
        }),
        "fs.op" => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["list", "stat", "mkdir", "search"], "description": "Filesystem operation." },
                "path": { "type": "string", "description": "Directory or file path (defaults to workspace root)." },
                "query": { "type": "string", "description": "Substring query when op is search." }
            },
            "required": ["op"]
        }),
        "exec_command" => json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Shell command line to execute under host safety guard." },
                "cwd": { "type": "string", "description": "Optional working directory." },
                "timeoutMs": { "type": "integer", "description": "Timeout in milliseconds (default 60000, min 1000, max 300000)." }
            },
            "required": ["command"]
        }),
        "exec.op" => json!({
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
        "schedule.op" => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Timer/patrol op: timers.{create,cancel,list,due_check} or patrol.{status,list,create,update,toggle,delete,trigger_now,emit,receive}." },
                "taskId": { "type": "string", "description": "Associated task ID (auto-injected if omitted)." },
                "projectId": { "type": "string", "description": "Associated project ID (auto-injected if omitted)." },
                "delayMs": { "type": "integer", "description": "Optional relative delay in milliseconds." },
                "fireAt": { "type": "string", "description": "Optional RFC3339 fire timestamp." },
                "title": { "type": "string", "description": "Optional timer or patrol job title." },
                "reason": { "type": "string", "description": "Optional wake/fire reason." },
                "timeoutMs": { "type": "integer", "description": "Optional RPC timeout in milliseconds (clamped 5000..=300000)." }
            },
            "required": ["op"]
        }),
        "tool.call" => json!({
            "type": "object",
            "properties": {
                "pluginId": { "type": "string", "description": "Target plugin identifier." },
                "method": { "type": "string", "description": "JSON-RPC method name." },
                "params": { "type": "object", "description": "Method parameters object." }
            },
            "required": ["pluginId", "method"]
        }),
        "ask.user" => json!({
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
        "user.reply" => json!({
            "type": "object",
            "properties": {
                "text": { "type": "string", "description": "Concise progress reply text for the user." },
                "message": { "type": "string", "description": "Alias for text." }
            },
            "required": ["text"]
        }),
        "user.present" => json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Artifact or report title." },
                "text": { "type": "string", "description": "Structured report or artifact content." },
                "content": { "type": "string", "description": "Alias for text." }
            },
            "required": ["text"]
        }),
        "turn.end" => json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string", "description": "Final summary of the turn outcome." },
                "status": { "type": "string", "description": "Completion status (e.g. completed, handed_off, blocked_candidate). Workers never self-block or self-fail: submit blocked_candidate to @your leader; top-level leaders must call ask.user only when human input is genuinely required." }
            },
            "required": ["summary"]
        }),
        "swarm.spawn" => json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Short child task title." },
                "directive": { "type": "string", "description": "Full instructions for the spawned child task (required, non-empty)." },
                "projectId": { "type": "string", "description": "Optional target project ID." },
                "owner": { "type": "string", "description": "Optional assignee agent key." },
                "agentKey": { "type": "string", "description": "Alias for owner agent key." },
                "subagentRole": { "type": "string", "description": "Optional subagent role (worker, reviewer, auditor)." },
                "taskKind": { "type": "string", "description": "Optional task kind metadata." },
                "bugIds": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional linked bug IDs."
                },
                "workspaceCwd": { "type": "string", "description": "Optional working directory path." },
                "sessionId": { "type": "string", "description": "Optional chat session ID." }
            },
            "required": ["title", "directive"]
        }),
        "swarm.send" => json!({
            "type": "object",
            "properties": {
                "taskId": { "type": "string", "description": "Target task ID." },
                "message": { "type": "string", "description": "Message or steering instruction." },
                "steer": { "type": "boolean", "description": "If true, deliver as an active steer signal." }
            },
            "required": ["taskId", "message"]
        }),
        "swarm.stop" => json!({
            "type": "object",
            "properties": {
                "taskId": { "type": "string", "description": "Target task ID to stop." },
                "reason": { "type": "string", "description": "Short stop reason." }
            },
            "required": ["taskId"]
        }),
        "swarm.op" => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["list", "status", "children", "wait"], "description": "Swarm inspection operation." }
            },
            "required": ["op"]
        }),
        "task.op" => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Task operation (status, enqueue, start, wait, review, complete, stop, fail, plan)." },
                "taskId": { "type": "string", "description": "Target task ID (defaults to current task)." },
                "status": { "type": "string", "description": "Optional target status." },
                "summary": { "type": "string", "description": "Optional status/closeout summary." }
            },
            "required": ["op"]
        }),
        "checkpoint.op" => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["list", "load", "save"], "description": "Checkpoint operation." },
                "taskId": { "type": "string", "description": "Target task ID (defaults to current task)." },
                "summary": { "type": "string", "description": "Checkpoint summary when op is save." },
                "detail": { "type": "string", "description": "Detailed checkpoint notes." },
                "purpose": { "type": "string", "description": "Optional goal/purpose section." },
                "process": { "type": "string", "description": "Optional process/steps section." },
                "result": { "type": "string", "description": "Optional result/verification section." },
                "turnCount": { "type": "integer", "description": "Optional turn count." }
            },
            "required": ["op"]
        }),
        "ledger.op" => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "description": "Ledger operation (bug.list, bug.create, bug.update, ticket.list, ticket.create, ticket.update)." },
                "id": { "type": "string", "description": "Optional bug or ticket ID." },
                "projectId": { "type": "string", "description": "Optional project ID." },
                "title": { "type": "string", "description": "Record title for create/update." },
                "description": { "type": "string", "description": "Record description." },
                "status": { "type": "string", "description": "Optional target status." }
            },
            "required": ["op"]
        }),
        "code.op" => json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["search", "symbols"], "description": "Code intelligence operation." },
                "query": { "type": "string", "description": "Symbol or text query." },
                "symbol": { "type": "string", "description": "Alias for query." }
            },
            "required": ["query"]
        }),
        _ => json!({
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
            json!({
                "name": spec.name,
                "description": spec.summary,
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
