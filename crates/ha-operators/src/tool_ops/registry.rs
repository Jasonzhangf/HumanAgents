use ha_types::ToolDefinition;
use serde_json::json;

/// Canonical tool schema table shared across all HumanAgent organ roles.
pub fn core_tool_definitions() -> Vec<ToolDefinition> {
    core_tool_definitions_for_role(ha_types::ConsoleAgentRole::Implicit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCreateSchemaKind {
    ManagerControlPlane,
    PatrolLocal,
    ImplicitOrchestrator,
}

pub struct TaskCreateSchemaRule {
    pub kind: TaskCreateSchemaKind,
    pub description: &'static str,
}

// @table:config object=ToolSchema module=tool_registry
pub const TASK_CREATE_SCHEMA_TABLE: &[TaskCreateSchemaRule] = &[
    TaskCreateSchemaRule {
        kind: TaskCreateSchemaKind::ManagerControlPlane,
        description: "Dispatch an execution task to this project's Implicit Orchestration Agent (<project>:implicit), OR set subagentRole=\"reviewer\" to dispatch an independent read-only Reviewer (<project>:reviewer) to verify a report or proposed adjudication before you decide. Explicit/CEO never spawns planner/worker subagents or DAG waves.",
    },
    TaskCreateSchemaRule {
        kind: TaskCreateSchemaKind::PatrolLocal,
        description: "Dispatch an execution task to this project's Implicit Orchestration Agent (<project>:implicit). Patrol has NO subagent-spawning capability.",
    },
    TaskCreateSchemaRule {
        kind: TaskCreateSchemaKind::ImplicitOrchestrator,
        description: "Create a managed task or parallel subagent (planner/reviewer/worker) with optional dependsOn and disjoint writeScope (no separate git worktree).",
    },
];

fn task_create_schema_for_role(role: ha_types::ConsoleAgentRole) -> (&'static str, serde_json::Value) {
    let policy = crate::fsm::lookup_role_policy(role, None, false);
    let kind = if policy.is_control_plane_slot {
        TaskCreateSchemaKind::ManagerControlPlane
    } else if policy.profile == crate::fsm::RoleProfileId::Patrol {
        TaskCreateSchemaKind::PatrolLocal
    } else {
        TaskCreateSchemaKind::ImplicitOrchestrator
    };
    let desc = TASK_CREATE_SCHEMA_TABLE
        .iter()
        .find(|r| r.kind == kind)
        .expect("TASK_CREATE_SCHEMA_TABLE covers every TaskCreateSchemaKind")
        .description;
    let params = match kind {
        TaskCreateSchemaKind::ManagerControlPlane => json!({ "type": "object", "properties": { "title": { "type": "string" }, "directive": { "type": "string" }, "taskKind": { "type": "string", "enum": ["simple", "fast", "search", "debug", "dev", "work", "coding"], "description": "Mandatory classification: simple/fast/search do NOT require bugIds or systematic review; debug/dev/work/coding REQUIRE valid existing bugIds (debug requires BugKind::Bug) and independent Reviewer .md report before acceptance." }, "subagentRole": { "type": "string", "enum": ["", "reviewer"], "description": "Optional: leave empty string \"\" when dispatching execution work to :implicit; set to \"reviewer\" ONLY when dispatching an independent read-only Reviewer to verify facts or audit a proposed adjudication before you decide." }, "deliveryMode": { "type": "string", "enum": ["parallel", "queue", "steer"], "description": "Dispatch mode: parallel (default, concurrent runtime), queue (wait behind current running task; editable before start with zero interruption), steer (immediately preempt target running task and update plan)." }, "targetTaskId": { "type": "string", "description": "Target running taskId when deliveryMode=\"steer\"." }, "afterTaskId": { "type": "string", "description": "Optional predecessor taskId when deliveryMode=\"queue\"." }, "ticketId": { "type": "string", "description": "Optional existing open Ticket ID to reuse/bind instead of minting a duplicate ticket." }, "bugIds": { "type": "array", "items": { "type": "string" }, "description": "Mandatory for debug/dev/work/coding tasks: canonical open BUG-... / FEAT-... IDs (exempt for simple/fast/search)." } }, "required": ["title", "directive", "taskKind"] }),
        TaskCreateSchemaKind::PatrolLocal => json!({ "type": "object", "properties": { "title": { "type": "string" }, "directive": { "type": "string" }, "taskKind": { "type": "string", "enum": ["simple", "fast", "search", "debug", "dev", "work", "coding"] }, "deliveryMode": { "type": "string", "enum": ["parallel", "queue", "steer"], "description": "Dispatch mode: parallel (default, concurrent runtime), queue (wait behind current running task; editable before start with zero interruption), steer (immediately preempt target running task and update plan)." }, "targetTaskId": { "type": "string", "description": "Target running taskId when deliveryMode=\"steer\"." }, "afterTaskId": { "type": "string", "description": "Optional predecessor taskId when deliveryMode=\"queue\"." }, "bugIds": { "type": "array", "items": { "type": "string" }, "description": "Mandatory for debug/dev/work/coding tasks: canonical open BUG-... / FEAT-... IDs (exempt for simple/fast/search)." } }, "required": ["title", "directive", "taskKind"] }),
        TaskCreateSchemaKind::ImplicitOrchestrator => json!({ "type": "object", "properties": { "title": { "type": "string" }, "directive": { "type": "string" }, "taskKind": { "type": "string", "enum": ["simple", "fast", "search", "debug", "dev", "work", "coding"], "description": "Task classification: simple/fast/search (no mandatory bugIds or reviewer receipt), debug/dev/work/coding (requires bugIds at dispatch and independent Reviewer .md report receipt before acceptance)." }, "deliveryMode": { "type": "string", "enum": ["parallel", "queue", "steer"], "description": "Dispatch mode: parallel (default), queue (serialize behind active/afterTaskId; editable before start), steer (preempt & redirect targetTaskId)." }, "targetTaskId": { "type": "string" }, "afterTaskId": { "type": "string" }, "toAgentKey": { "type": "string" }, "parentTaskId": { "type": "string" }, "subagentRole": { "type": "string", "enum": ["planner", "reviewer", "worker"] }, "dependsOn": { "type": "array", "items": { "type": "string" } }, "writeScope": { "type": "array", "items": { "type": "string" } }, "bugIds": { "type": "array", "items": { "type": "string" }, "description": "Optional canonical BUG-... / FEAT-... IDs carried by this task." }, "providerId": { "type": "string", "description": "Optional alternative providerId when recovering from a failed subagent provider." } }, "required": ["title", "directive"] }),
    };
    (desc, params)
}

pub fn core_tool_definitions_for_role(role: ha_types::ConsoleAgentRole) -> Vec<ToolDefinition> {
    let (task_create_desc, task_create_params) = task_create_schema_for_role(role);
    vec![
        ToolDefinition {
            name: "read_file".into(),
            description: "Read a text file in the workspace (alias: file.read).".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" } }, "required": ["path"] }),
        },
        ToolDefinition {
            name: "write_file".into(),
            description: "Create or overwrite a file in the workspace (alias: file.write).".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "content": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" } }, "required": ["path", "content"] }),
        },
        ToolDefinition {
            name: "edit_file".into(),
            description: "Replace an exact substring in a file (alias: file.edit).".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" }, "oldText": { "type": "string" }, "newText": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" } }, "required": ["path", "oldText", "newText"] }),
        },
        ToolDefinition {
            name: "exec_command".into(),
            description: "Run a shell command in the workspace (alias: shell; default timeout 180000ms / 3m, pass timeoutMs or timeoutSecs if longer is needed). Prefer code.* and read_file for code/text search.".into(),
            parameters: json!({ "type": "object", "properties": { "command": { "type": "string" }, "purpose": { "type": "string", "description": "Optional concise human-readable purpose for this call" }, "timeoutMs": { "type": "integer", "description": "Optional timeout override in milliseconds (defaults to 180000ms = 3 minutes; set higher for long builds/tests)." }, "timeoutSecs": { "type": "integer", "description": "Optional timeout override in seconds (defaults to 180s = 3 minutes)." } }, "required": ["command"] }),
        },
        ToolDefinition {
            name: "code.search".into(),
            description: "Fast in-process Rust text & non-code locator (.md, .toml, .json, logs, code).".into(),
            parameters: json!({ "type": "object", "properties": { "query": { "type": "string" }, "scope": { "type": "string" }, "limit": { "type": "number" } }, "required": ["query"] }),
        },
        ToolDefinition {
            name: "code.symbols".into(),
            description: "In-process Rust symbol declarations, imports, and cross-file references (TS/JS, Rust, Python, C++).".into(),
            parameters: json!({ "type": "object", "properties": { "symbol": { "type": "string" }, "scope": { "type": "string" }, "language": { "type": "string" }, "file": { "type": "string" }, "limit": { "type": "number" } } }),
        },
        ToolDefinition {
            name: "code.calls".into(),
            description: "In-process Rust call-graph / DAG tracer returning known and unresolved edges.".into(),
            parameters: json!({ "type": "object", "properties": { "entrySymbol": { "type": "string" }, "entryFile": { "type": "string" }, "direction": { "type": "string" }, "maxDepth": { "type": "number" }, "scope": { "type": "string" } }, "required": ["entrySymbol"] }),
        },
        ToolDefinition {
            name: "code.value_flow".into(),
            description: "In-process Rust value-flow tracer (write, mutate, param, return, read).".into(),
            parameters: json!({ "type": "object", "properties": { "anchorSymbol": { "type": "string" }, "anchorFile": { "type": "string" }, "direction": { "type": "string" }, "scope": { "type": "string" } }, "required": ["anchorSymbol"] }),
        },
        ToolDefinition {
            name: "code.query".into(),
            description: "1-shot in-process Rust composite locator returning declarations, refs, callers/callees, value-flow, and Markdown/text matches.".into(),
            parameters: json!({ "type": "object", "properties": { "symbol": { "type": "string" }, "scope": { "type": "string" }, "file": { "type": "string" }, "maxDepth": { "type": "number" }, "limit": { "type": "number" } }, "required": ["symbol"] }),
        },
        ToolDefinition {
            name: "scope.status".into(),
            description: "One-shot Manager Dashboard: subordinate tasks, concurrency budget (global/project/highConcurrency/availableSlots), and runtime statuses.".into(),
            parameters: json!({ "type": "object", "properties": { "projectId": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "inbox.list".into(),
            description: "List all queued/claimed items in your persistent priority task bar (sorted P0 > P1 > P2 > P3; resource & approval categories at top). Inspect all pending items and decide autonomously which to claim.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "category": { "type": "string", "enum": ["resource", "approval", "task", "memory", "watchdog"] },
                    "includeDone": { "type": "boolean" }
                }
            }),
        },
        ToolDefinition {
            name: "inbox.claim".into(),
            description: "Claim one or more queued items from your priority task bar to start working on them (either individually or batched together). Unclaimed items remain queued in your task bar.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ids": { "type": "array", "items": { "type": "string" }, "description": "One or more inbox item IDs (ibx-...) to claim." }
                },
                "required": ["ids"]
            }),
        },
        ToolDefinition {
            name: "inbox.complete".into(),
            description: "Mark one or more claimed/queued inbox items as done (or dismissed when dismiss=true) after finishing or deciding they are no longer needed.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ids": { "type": "array", "items": { "type": "string" } },
                    "dismiss": { "type": "boolean" }
                },
                "required": ["ids"]
            }),
        },
        ToolDefinition {
            name: "board.read".into(),
            description: "Read tasks and todos for a project.".into(),
            parameters: json!({ "type": "object", "properties": { "projectId": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "session.list".into(),
            description: "List live and historical sessions/tasks for a project.".into(),
            parameters: json!({ "type": "object", "properties": { "projectId": { "type": "string" }, "limit": { "type": "number" } } }),
        },
        ToolDefinition {
            name: "checkpoint.read".into(),
            description: "Expand a 100-checkpoint hierarchical index layer or inspect a raw checkpoint.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "checkpointId": { "type": "string" }, "indexId": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "qqbot.send".into(),
            description: "External QQ Bot gateway (External Gate): once loaded, every project's Explicit Agent (<project>:explicit), Patrol Agent (<project>:patrol / global:patrol), and global CEO can directly send text, image (imagePath), or file (filePath) to the paired QQ user.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Text message or caption (first line MUST carry sender header: [CEO], [<project>], or [<machine>.<project>])." },
                    "imagePath": { "type": "string", "description": "Optional local absolute path to an image file to send." },
                    "filePath": { "type": "string", "description": "Optional local absolute path to a file attachment to send." },
                    "fileName": { "type": "string", "description": "Optional display filename when sending filePath." }
                }
            }),
        },
        ToolDefinition {
            name: "workspace.create".into(),
            description: "CEO-only built-in tool: create and register a new local (or remote machine) workspace and its initial project + Explicit Agent (<projectId>:explicit). Idempotent when the same cwd is already registered.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional workspace display name (defaults to directory name)." },
                    "cwd": { "type": "string", "description": "Absolute path of the workspace directory." },
                    "projectName": { "type": "string", "description": "Optional initial project display name." },
                    "createIfMissing": { "type": "boolean", "description": "Create the local directory if it does not exist yet (default false)." },
                    "machineId": { "type": "string", "description": "Optional remote ZTerm machine ID." },
                    "machineName": { "type": "string", "description": "Optional remote machine display name." }
                },
                "required": ["cwd"]
            }),
        },
        ToolDefinition {
            name: "policy.manage".into(),
            description: "Scope-bound dynamic permission & access policy manager: CEO (global:ceo) can inspect/modify global and any project's policy table and allowed paths; a Project Explicit Agent (<project>:explicit) can inspect/modify ONLY its own project's policy table and allowed paths. DestructiveCapability safety guards can never be bypassed.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["inspect", "update_policy", "add_allowed_path", "remove_allowed_path"],
                        "description": "Operation to perform on the runtime permission policy table or project allowed-paths registry."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["global", "project"],
                        "description": "Target scope: 'global' (CEO only) or 'project' (CEO for any project, Explicit Agent for own project only)."
                    },
                    "projectId": {
                        "type": "string",
                        "description": "Target projectId when scope='project' (defaults to caller's own projectId for Explicit Agent)."
                    },
                    "path": {
                        "type": "string",
                        "description": "Absolute filesystem path for add_allowed_path / remove_allowed_path."
                    },
                    "roleSandboxUnrestricted": {
                        "type": "object",
                        "additionalProperties": { "type": "boolean" },
                        "description": "Optional map of ConsoleAgentRole (e.g. 'implicit') -> bool overriding workspace sandbox exemption."
                    },
                    "roleWriteScopeExtendsSandbox": {
                        "type": "object",
                        "additionalProperties": { "type": "boolean" },
                        "description": "Optional map of RoleProfileId (e.g. 'worker') -> bool overriding writeScope sandbox extension."
                    },
                    "approvalRouteOverrides": {
                        "type": "array",
                        "description": "Optional list of { role, trigger, route, requiresHuman, rationale } approval routing overrides."
                    }
                },
                "required": ["action"]
            }),
        },
        ToolDefinition {
            name: "task.create".into(),
            description: task_create_desc.into(),
            parameters: task_create_params,
        },
        ToolDefinition {
            name: "task.inspect".into(),
            description: "Inspect live status, ownerEpoch, and checkpoints of a task.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "task.handoff".into(),
            description: "Atomically transfer task ownership to another agent via CAS ownerEpoch. Do NOT use task.handoff to finish a subagent turn — subagents (planner/worker/reviewer) MUST finish via turn.end(outcome, summary).".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "toOwner": { "type": "string" }, "stage": { "type": "string" }, "reason": { "type": "string" } }, "required": ["toOwner", "stage"] }),
        },
        ToolDefinition {
            name: "task.close".into(),
            description: "Close a task with a mandatory final summary (creator/manager/admin only; Explicit/CEO uses task.close when a user-facing task is fully complete with no in-flight children/tickets; subagents MUST NOT self-close and must finish via turn.end). Set preserveTicket=true when closing a verification/adjudication/callback task without mutating the linked business Ticket or Bug.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "outcome": { "type": "string" }, "summary": { "type": "string", "description": "Mandatory final summary of results and evidence." }, "preserveTicket": { "type": "boolean", "description": "When true, closes only this task without resolving/rejecting its linked business Ticket or Bug." } }, "required": ["taskId", "summary"] }),
        },
        ToolDefinition {
            name: "task.resume".into(),
            description: "Resume a stopped, blocked, or interrupted task (optionally supplying updated guidance in directive).".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "directive": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "task.update".into(),
            description: "Update a task: if the task is still Queued/Created, edits its directive/title/progressNote in-place with zero interruption; if Running, deliveryMode=\"steer\" (default when directive is given) preempts & steers it immediately, while deliveryMode=\"queue\" queues a follow-up behind it without interrupting.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "title": { "type": "string" }, "progressNote": { "type": "string" }, "directive": { "type": "string" }, "deliveryMode": { "type": "string", "enum": ["steer", "queue"], "description": "When target task is Running and directive is provided: steer (preempt & redirect immediately) or queue (queue follow-up behind current task)." }, "stage": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "user.reply".into(),
            description: "Immediately post a concise, human-readable reply or progress update to the user in the Explicit/CEO Session chat WITHOUT ending your turn, and optionally update the live one-line focus shown in the UI. Call this FIRST when receiving a user request to acknowledge what you know and what you are about to do, and call it again whenever you dispatch work or receive meaningful downstream progress. Write plain human semantics only — NEVER mention internal ticket IDs (tkt-...), task IDs, or internal tool/dispatch mechanics.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "message": {
                        "type": "string",
                        "description": "Concise plain-language message for the user (no ticket IDs, no raw internal tool chatter)."
                    },
                    "focus": {
                        "type": "string",
                        "description": "Optional short plain-language live status phrase shown in the UI while you work (e.g. '正在核对项目阻塞点', '正在安排后台实施'). No IDs or jargon."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["ack", "progress", "update"],
                        "description": "Message kind: ack (immediate acknowledgement before execution), progress (after dispatching or receiving downstream update), update (mid-turn status change)."
                    }
                },
                "required": ["message"]
            }),
        },
        ToolDefinition {
            name: "ask.user".into(),
            description: "Ask the human user for a high-level decision ONLY when you genuinely cannot resolve the issue yourself (Explicit/CEO/Auditor direct user chat only). NEVER include low-level implementation details, file paths, ticket/task IDs, or who-did-what logs; state ONLY plain abstract semantics (what goal we are working on, why we cannot solve it ourselves, why user direction is needed) with 2-4 high-level decision directions as clickable options (a trailing custom-input option is appended automatically).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "Concise abstract-semantics summary for the human user: (1) what business goal we are doing, (2) why we genuinely cannot resolve it ourselves, (3) why user adjudication is needed. No code/ticket/internal operational jargon."
                    },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "2-4 high-level decision directions / guidance principles the user can pick (e.g. ['优先保证兼容旧数据再推进', '放弃旧方案直接按新架构重构']). A trailing custom option is appended automatically."
                    },
                    "multiSelect": {
                        "type": "boolean",
                        "description": "Set true when the user may select multiple options together (and optionally add custom text) before submitting."
                    }
                },
                "required": ["question", "options"]
            }),
        },
        ToolDefinition {
            name: "ask.agent".into(),
            description: "Ask the upstream agent that issued your ticket/task for approval, clarification, or a decision (Implicit Agent only; the runtime strictly routes ONLY to your ticket/task issuer and relays user choices through the Explicit/CEO agent — never directly to the human user).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "description": "Clear question or approval request for the ticket issuer." },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional 2-4 concrete candidate options for the issuer / user to choose from."
                    }
                },
                "required": ["question"]
            }),
        },
        ToolDefinition {
            name: "permission.request".into(),
            description: "Escalate a permission block to the parent layer / initiator / human for approval.".into(),
            parameters: json!({ "type": "object", "properties": { "reason": { "type": "string" } }, "required": ["reason"] }),
        },
        ToolDefinition {
            name: "approval.approve".into(),
            description: "Approve a blocked or waiting child task if within this agent's authority and resume execution.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "note": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "approval.reject".into(),
            description: "Explicitly reject a blocked/waiting task approval, marking the task failed and closed.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "note": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "approval.escalate".into(),
            description: "Escalate a pending approval to the next upper layer (parent/CEO/human) when lacking authority.".into(),
            parameters: json!({ "type": "object", "properties": { "taskId": { "type": "string" }, "note": { "type": "string" } }, "required": ["taskId"] }),
        },
        ToolDefinition {
            name: "memory.commit_default".into(),
            description: "Commit a non-conflicting factual observation into Layer 1 stream memory.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["title", "content"]
            }),
        },
        ToolDefinition {
            name: "memory.propose_approval".into(),
            description: "Propose a curated memory, Ontology conflict resolution, or ERP workflow Skill improvement for user approval (`user_preference`, `global_memory`, `project_memory`, or `erp_skill`). When `scope=\"erp_skill\"`, pass `targetSkill` (e.g. `internal-collaboration-ticket`, `ceo-explicit-routing`, `concurrent-dag-scheduling`, `internal-tools`) — once the user approves, the kernel automatically updates that Skill document and archives the change in `memory/erp-improvements.md`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "enum": ["user_preference", "global_memory", "project_memory", "erp_skill"] },
                    "projectId": { "type": "string" },
                    "targetSkill": { "type": "string", "description": "Required when scope=\"erp_skill\": target Skill slug to update on approval (e.g. internal-collaboration-ticket, ceo-explicit-routing, concurrent-dag-scheduling, internal-tools)." },
                    "title": { "type": "string" },
                    "content": { "type": "string" },
                    "conflict": { "type": "string" }
                },
                "required": ["scope", "title", "content"]
            }),
        },
        ToolDefinition {
            name: "bug.search".into(),
            description: "Search the local Bug & Feature ledger (including resolved/closed history by default) BEFORE filing or dispatching coding/debug work: reopen closed matches, reuse active matches, or create a new bug/feature. Pure search tasks do not require a bugId.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "query": { "type": "string", "description": "Keywords, error text, file path, or bugId to search." },
                    "kind": { "type": "string", "enum": ["bug", "feature"] },
                    "includeClosed": { "type": "boolean", "description": "Defaults to true so recurring closed bugs can be reopened." }
                }
            }),
        },
        ToolDefinition {
            name: "bug.create".into(),
            description: "Create a new Bug (defect/patrol/reviewer/test finding) or Feature (new user requirement) in the local ledger without human confirmation, returning a canonical BUG-... or FEAT-... ID to pass via ticket.create(bugIds=[...]).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "kind": { "type": "string", "enum": ["bug", "feature"], "description": "Use 'bug' for defects/detected issues and 'feature' for new user requirements." },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "severity": { "type": "string", "enum": ["p0", "p1", "p2", "p3"], "description": "Required priority/severity: p0 (blocker/data loss/security), p1 (major defect/core path broken), p2 (normal issue/feature), p3 (minor/cosmetic)." },
                    "source": { "type": "string", "enum": ["user", "patrol", "reviewer", "test", "runtime"] },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "evidence": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["kind", "title", "description", "severity"]
            }),
        },
        ToolDefinition {
            name: "bug.reopen".into(),
            description: "Reopen a previously resolved/closed Bug or Feature when the issue recurs or needs follow-up, incrementing reopenCount and attaching new evidence.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "bugId": { "type": "string" },
                    "reason": { "type": "string" },
                    "evidence": { "type": "string" },
                    "source": { "type": "string", "enum": ["user", "patrol", "reviewer", "test", "runtime"] }
                },
                "required": ["bugId", "reason"]
            }),
        },
        ToolDefinition {
            name: "bug.update".into(),
            description: "Update an existing Bug or Feature status (open/in_progress/resolved/closed), append evidence/notes, record resolution, or link a Ticket.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "bugId": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "in_progress", "reopened", "resolved", "closed"] },
                    "note": { "type": "string" },
                    "evidence": { "type": "string" },
                    "resolution": { "type": "string" },
                    "linkedTicketId": { "type": "string" }
                },
                "required": ["bugId"]
            }),
        },
        ToolDefinition {
            name: "ticket.create".into(),
            description: "Create a structured internal ticket on a project. First classify kind: simple/fast/search/discussion do NOT require bugIds; bug/debug/feature/dev/work REQUIRE existing open bugIds matching the Bug/Feature kind (rejected explicitly if missing or mismatched).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "title": { "type": "string" },
                    "kind": { "type": "string", "enum": ["simple", "fast", "search", "discussion", "bug", "debug", "feature", "dev", "work"] },
                    "description": { "type": "string" },
                    "bugIds": { "type": "array", "items": { "type": "string" }, "description": "Required for bug/debug/feature/dev/work tickets: existing open BUG-... / FEAT-... IDs (exempt for simple/fast/search/discussion)." },
                    "assigneeAgentKey": { "type": "string" }
                },
                "required": ["title", "kind", "description"]
            }),
        },
        ToolDefinition {
            name: "ticket.list".into(),
            description: "List existing structured tickets for a project to avoid duplicate filings and inspect active issues/discussions.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: "ticket.update".into(),
            description: "Update a ticket's status (triaged/in_progress), linkedTaskId, or note.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "status": { "type": "string", "enum": ["open", "triaged", "in_progress"] },
                    "linkedTaskId": { "type": "string" },
                    "note": { "type": "string" }
                },
                "required": ["ticketId"]
            }),
        },
        ToolDefinition {
            name: "ticket.resolve".into(),
            description: "Return and resolve a ticket/sub-ticket with a mandatory non-empty summary for the issuer, automatically waking the issuer to continue or present the final report.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "summary": { "type": "string", "description": "Mandatory structured summary returned to the ticket issuer." },
                    "resolution": { "type": "string", "description": "Alias for summary." }
                },
                "required": ["ticketId", "summary"]
            }),
        },
        ToolDefinition {
            name: "ticket.reject".into(),
            description: "Return and reject/stop a ticket/sub-ticket with a mandatory non-empty summary/reason for the issuer, automatically waking the issuer.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ticketId": { "type": "string" },
                    "summary": { "type": "string", "description": "Mandatory reason/summary returned to the ticket issuer." },
                    "reason": { "type": "string", "description": "Alias for summary." }
                },
                "required": ["ticketId", "summary"]
            }),
        },
        ToolDefinition {
            name: "comm.send".into(),
            description: "Deliver a structured message to another agent's inbox (cross-project targets MUST be <project>:explicit). Set wake=true to wake the recipient or autoFix=true to create a fix task.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "toAgentKey": { "type": "string" },
                    "subject": { "type": "string" },
                    "body": { "type": "string" },
                    "wake": { "type": "boolean" },
                    "autoFix": { "type": "boolean" }
                },
                "required": ["toAgentKey", "body"]
            }),
        },
        ToolDefinition {
            name: "comm.inbox".into(),
            description: "Read unread inbox messages for the current agent and advance the read cursor.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "includeRead": { "type": "boolean" }
                }
            }),
        },
        ToolDefinition {
            name: "timer.schedule".into(),
            description: "Schedule a built-in one-shot timer to wake this agent/task after delaySecs. MANDATORY for any wait longer than 2 minutes (120s) instead of shell `sleep` (automatically defers if agent is busy).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "delaySecs": { "type": "integer", "description": "Seconds until timer wakeup (5..86400). Use for any wait > 120s instead of shell sleep." },
                    "reason": { "type": "string", "description": "What anchor/condition to check when woken." },
                    "taskId": { "type": "string", "description": "Optional taskId to wake when the timer fires." }
                },
                "required": ["delaySecs", "reason"]
            }),
        },
        ToolDefinition {
            name: "patrol.status".into(),
            description: "Inspect active patrol subscriptions and run a framework state-anomaly check.".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        },
        ToolDefinition {
            name: "patrol.subscribe".into(),
            description: "Actively subscribe to periodic task-state patrol reports for dispatched tasks (remember to call patrol.unsubscribe when done).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "intervalSecs": { "type": "integer", "description": "Check interval in seconds (15..3600, default 120)." },
                    "taskIds": { "type": "array", "items": { "type": "string" } },
                    "reason": { "type": "string", "description": "Why this patrol subscription is needed." }
                }
            }),
        },
        ToolDefinition {
            name: "patrol.unsubscribe".into(),
            description: "Cancel an active periodic patrol subscription once monitored tasks are closed.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "subscriptionId": { "type": "string" }
                },
                "required": ["subscriptionId"]
            }),
        },
        ToolDefinition {
            name: "patrol.create".into(),
            description: "Create and activate a persistent periodic Patrol Job. Every project can own periodic patrols (not only health checks, primarily for frequent external input polling such as emails, external APIs, webhooks, and recurring checks). Within a project, patrol refers to that project's own patrol (<projectId>:patrol); CEO MUST NEVER hardcode a specific project and should ask the user via ask.user when target project is unspecified (defaulting to CEO's own local global patrol `global` if user does not pick a project). checkPrompt MUST include concrete action items specifying (1) what action to take for each condition encountered and (2) when to call patrol.update / plan.update. Set independentPatrolAgent=true to run on a dedicated parallel <projectId>:patrol runtime.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short human-readable patrol job title." },
                    "description": { "type": "string", "description": "Semantic summary confirmed with the user (what is checked, anomaly criteria, expected outcome)." },
                    "checkPrompt": { "type": "string", "description": "Concrete inspection instruction with explicit action items: condition -> action, plus triggers for updating patrol objective, prompt (patrol.update), and task plan (plan.update)." },
                    "scheduleKind": { "type": "string", "enum": ["interval", "daily"], "description": "'interval' for every N minutes/hours, or 'daily' for fixed HH:MM in timezone." },
                    "intervalMinutes": { "type": "integer", "description": "Required when scheduleKind='interval' (1..43200, e.g. 30 for every 30 min, 120 for every 2 hours)." },
                    "timeOfDay": { "type": "string", "description": "Required when scheduleKind='daily' (24h HH:MM, e.g. '09:00' or '22:30')." },
                    "weekdays": { "type": "array", "items": { "type": "integer" }, "description": "Optional ISO weekdays (1=Mon..7=Sun) for daily schedule; empty means every day." },
                    "timezone": { "type": "string", "description": "IANA timezone (e.g. 'Asia/Shanghai', 'America/Los_Angeles', 'UTC') or fixed offset ('+08:00'). Defaults to 'Asia/Shanghai'." },
                    "deliverToAgentKey": { "type": "string", "description": "Target agent key to deliver discovered issues to. Defaults to current project's explicit agent ('<projectId>:explicit', or 'global:ceo' for global)." },
                    "runnerAgentKey": { "type": "string", "description": "Optional patrol executor agent key. Defaults to Explicit Agent; set to '<projectId>:patrol' (or set independentPatrolAgent=true) only when defining a dedicated parallel patrol runtime." },
                    "independentPatrolAgent": { "type": "boolean", "description": "When true, binds runnerAgentKey to '<projectId>:patrol' so the patrol runs in parallel with '<projectId>:explicit'." },
                    "projectId": { "type": "string", "description": "Optional project ID (defaults to current project)." },
                    "enabled": { "type": "boolean", "description": "Whether the patrol job starts enabled (default true)." }
                },
                "required": ["title", "description", "checkPrompt", "scheduleKind"]
            }),
        },
        ToolDefinition {
            name: "patrol.list".into(),
            description: "List configured persistent periodic patrol jobs for the current project (or all projects for CEO).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" }
                }
            }),
        },
        ToolDefinition {
            name: "patrol.update".into(),
            description: "Update an existing periodic patrol job's objective (title/description), checkPrompt (action items), schedule/timezone, deliverToAgentKey, runnerAgentKey/independentPatrolAgent, or enabled state.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string" },
                    "title": { "type": "string" },
                    "description": { "type": "string" },
                    "checkPrompt": { "type": "string" },
                    "scheduleKind": { "type": "string", "enum": ["interval", "daily"] },
                    "intervalMinutes": { "type": "integer" },
                    "timeOfDay": { "type": "string" },
                    "weekdays": { "type": "array", "items": { "type": "integer" } },
                    "timezone": { "type": "string" },
                    "deliverToAgentKey": { "type": "string" },
                    "runnerAgentKey": { "type": "string" },
                    "independentPatrolAgent": { "type": "boolean" },
                    "enabled": { "type": "boolean" },
                    "checkState": {
                        "type": "object",
                        "properties": {
                            "status": { "type": "string", "enum": ["ok", "degraded", "blocked", "unknown"] },
                            "stateSummary": { "type": "string" },
                            "lastDelta": { "type": "string" },
                            "nextCheckFocus": { "type": "string" },
                            "updatedAt": { "type": "string" }
                        },
                        "required": ["status", "stateSummary"]
                    },
                    "actionItems": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "actionId": { "type": "string" },
                                "issueFound": { "type": "string" },
                                "remediationPlan": { "type": "string" },
                                "owner": { "type": "string" },
                                "trackingId": { "type": "string" },
                                "status": { "type": "string", "enum": ["open", "in_progress", "blocked", "verified_closed"] },
                                "nextCheckItem": { "type": "string" }
                            },
                            "required": ["actionId", "issueFound", "remediationPlan", "status"]
                        }
                    }
                },
                "required": ["jobId"]
            }),
        },
        ToolDefinition {
            name: "patrol.silence".into(),
            description: "Extend the persisted silence window for a patrol source/jobId (minimum 300s, extend-only) so repeated healthy/known alerts stay suppressed without spawning duplicate wakeups.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "sourceId": { "type": "string", "description": "Patrol source key or jobId to silence." },
                    "durationSecs": { "type": "integer", "description": "Silence duration in seconds (>= 300)." },
                    "reason": { "type": "string", "description": "Human-readable reason for extending silence." }
                },
                "required": ["sourceId"]
            }),
        },
        ToolDefinition {
            name: "patrol.delete".into(),
            description: "Delete a persistent periodic patrol job by jobId.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string" }
                },
                "required": ["jobId"]
            }),
        },
        ToolDefinition {
            name: "patrol.trigger".into(),
            description: "Immediately execute a configured patrol job once on demand.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string" }
                },
                "required": ["jobId"]
            }),
        },
        ToolDefinition {
            name: "plan.update".into(),
            description: "Update the live checklist of sub-steps for the current task (supports pending, in_progress, done, edited, and removed steps; automatically tracks edits and marks dropped steps as removed) and optionally update the live one-line focus phrase.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string" },
                    "focus": {
                        "type": "string",
                        "description": "Optional short plain-language live status phrase shown in the UI (e.g. '正在跑通 CLI 实测'). No IDs or internal jargon."
                    },
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "title": { "type": "string" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "done", "edited", "removed", "failed", "skipped"] }
                            },
                            "required": ["title", "status"]
                        }
                    }
                },
                "required": ["steps"]
            }),
        },
        ToolDefinition {
            name: "checkpoint.search".into(),
            description: "Search and sort checkpoints by keyword, date (before / onDate), and time order (asc/desc) to locate records or preview candidates before pruning.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "keyword": { "type": "string" },
                    "before": { "type": "string", "description": "ISO date prefix e.g. 2026-12-02" },
                    "onDate": { "type": "string", "description": "ISO date prefix e.g. 2026-12-01" },
                    "sort": { "type": "string", "enum": ["desc", "asc"] }
                }
            }),
        },
        ToolDefinition {
            name: "checkpoint.edit".into(),
            description: "Edit a checkpoint's title (<=50 chars), summary, or detail.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "taskId": { "type": "string" },
                    "checkpointId": { "type": "string" },
                    "title": { "type": "string" },
                    "summary": { "type": "string" },
                    "detail": { "type": "string" }
                },
                "required": ["checkpointId"]
            }),
        },
        ToolDefinition {
            name: "checkpoint.prune".into(),
            description: "Remove checkpoints by checkpointIds, keyword, or date (before/onDate). Pass dryRun=true first to preview and confirm with the user before deleting.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "checkpointIds": { "type": "array", "items": { "type": "string" } },
                    "keyword": { "type": "string" },
                    "before": { "type": "string" },
                    "onDate": { "type": "string" },
                    "dryRun": { "type": "boolean" }
                }
            }),
        },
        ToolDefinition {
            name: "web.search".into(),
            description: "Multi-engine web search with OpenMinis intent-based fallback chains (Perplexity, Metaso AI, Google, Bing, Brave, DuckDuckGo, Baidu, Sogou), local ego-browser semantic extraction, automatic remote VPS failover for overseas/blocked sites, and persistent route memory (~/.humanagent/memory/search-routes.json). Set `inspectRoutes=true` to view learned overseas VPS capabilities and site routing memory.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query text (required unless inspectRoutes=true)" },
                    "intent": { "type": "string", "enum": ["deep", "zh_deep", "web", "privacy", "general"], "description": "Optional search intent; auto-inferred from query if omitted" },
                    "engines": { "type": "array", "items": { "type": "string" }, "description": "Optional explicit engine priority override (e.g. ['perplexity', 'google', 'bing'])" },
                    "device": { "type": "string", "description": "Optional explicit remote ZTerm VPS deviceId to route through (e.g. 'hk-vps')" },
                    "timeoutMs": { "type": "integer", "description": "Per-attempt timeout in ms (default 20000, range 5000..60000)" },
                    "maxEngines": { "type": "integer", "description": "Max fallback engines to try (default 3, range 1..5)" },
                    "inspectRoutes": { "type": "boolean", "description": "If true, return persisted site/VPS route memory and online remote nodes without running a search" },
                    "cleanup": { "type": "boolean", "description": "If true, one-click reclaim all tracked ego-browser search TaskSpaces and temporary headless Chrome profile directories" },
                    "noBrowser": { "type": "boolean", "description": "If true, skip browser tiers and use zero-dependency HTTP/HTML fallback directly" }
                }
            }),
        },
        ToolDefinition {
            name: "web.fetch".into(),
            description: "Fetch clean readable Markdown/text from a URL using tiered routing: fast headless readers (defuddle.md -> r.jina.ai) -> local ego-browser -> remote overseas VPS failover via ZTerm, with persistent site/VPS route memory (~/.humanagent/memory/search-routes.json).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Target webpage URL to fetch" },
                    "useBrowser": { "type": "boolean", "description": "If true, skip HTTP readers and render directly with browser" },
                    "device": { "type": "string", "description": "Optional explicit remote ZTerm VPS deviceId (e.g. 'hk-vps')" },
                    "timeoutMs": { "type": "integer", "description": "Per-attempt timeout in ms (default 20000, range 5000..60000)" }
                },
                "required": ["url"]
            }),
        },
        ToolDefinition {
            name: "remote.machines".into(),
            description: "Enumerate all connected ZTerm daemon machines and cluster peers with OS/arch, online state, silent-update capability, and whether local vault sudo credentials exist (passwords are never returned).".into(),
            parameters: json!({ "type": "object", "properties": { "purpose": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "remote.exec".into(),
            description: "Execute a shell command directly on a remote machine via the integrated ZTerm daemon (`zterm exec`). Set `useSudo=true` to automatically inject the machine's stored password from the local security vault (`~/.humanagent/security/machine-vault.json`) without exposing secrets in logs or output.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine / ZTerm device ID or name (e.g. huawei-opwrt, hk-vps, coder2)" },
                    "command": { "type": "string", "description": "Shell command to execute on the remote machine" },
                    "useSudo": { "type": "boolean", "description": "If true, inject stored sudo password from local machine vault via stdin" },
                    "timeoutSec": { "type": "integer", "description": "Timeout in seconds (default 60, max 300)" },
                    "purpose": { "type": "string", "description": "Concise human-readable purpose for this remote command" }
                },
                "required": ["device", "command"]
            }),
        },
        ToolDefinition {
            name: "node.upgrade".into(),
            description: "Trigger remote OTA upgrade on a target cluster node (`nodeId`) or across all silent-capable Linux/OpenWrt nodes (`nodeId=\"all\"`). Linux/OpenWrt upgrade silently with automatic permission reconciliation; macOS/Android require manual OS verification unless explicitly forced.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "nodeId": { "type": "string", "description": "Target peer nodeId, or \"all\" for fleet-wide upgrade" },
                    "onlySilentPlatforms": { "type": "boolean", "description": "When nodeId=\"all\", skip macOS/Android manual-verification platforms (default true)" },
                    "force": { "type": "boolean", "description": "Force remote upgrade even if same version (default true)" },
                    "downloadUrl": { "type": "string", "description": "Optional explicit binary download URL" },
                    "version": { "type": "string", "description": "Optional target version tag" },
                    "restart": { "type": "boolean", "description": "Restart target daemon with auto-rollback after staging (default true)" }
                },
                "required": ["nodeId"]
            }),
        },
        ToolDefinition {
            name: "vault.request_credential".into(),
            description: "Pop up the local Password Vault dialog in the UI when a machine login, SSH, or sudo password is missing. Displays machine name, account/username, context reason, and optional screenshot preview so the user can enter and save the password locally for future automatic reuse.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine deviceId / key" },
                    "machineName": { "type": "string", "description": "Human-readable machine name" },
                    "username": { "type": "string", "description": "Account/username requiring a password (e.g. root, ubuntu, admin)" },
                    "credentialKind": { "type": "string", "enum": ["sudo", "ssh", "login"], "description": "Credential type (default login)" },
                    "reason": { "type": "string", "description": "Context explaining why login/password is needed" },
                    "screenshotPath": { "type": "string", "description": "Optional local image path (png/jpg/webp) to display as visual context in the dialog" },
                    "screenshotDataUrl": { "type": "string", "description": "Optional data:image/... URL to display as visual context" }
                },
                "required": ["device"]
            }),
        },
        ToolDefinition {
            name: "browser.nodes".into(),
            description: "List local and remote ZTerm machines with `browser-bridge` capability, active browser sessions, and bound remote-window targets.".into(),
            parameters: json!({ "type": "object", "properties": { "purpose": { "type": "string" } } }),
        },
        ToolDefinition {
            name: "browser.op".into(),
            description: "Execute an atomic browser operation (`open`, `navigate`, `snapshot`, `click`, `fill`, `extract`, `screenshot`, `wait`, `close`, `status`) on the local or a remote machine via `zterm-daemon`. Automatically locks the remote window input gate to `observe_only` during automation.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine deviceId (omit or 'local' for local browser)" },
                    "sessionId": { "type": "string", "description": "Stable browser session identifier (e.g. 'search-1')" },
                    "op": { "type": "string", "enum": ["open", "navigate", "snapshot", "click", "fill", "extract", "screenshot", "wait", "close", "status"] },
                    "url": { "type": "string", "description": "URL for open/navigate/wait" },
                    "selector": { "type": "string", "description": "Target selector or ref for click/fill/wait" },
                    "text": { "type": "string", "description": "Input text for fill" },
                    "script": { "type": "string", "description": "Optional JS expression/function for extract" },
                    "timeoutMs": { "type": "integer", "description": "Timeout in ms (default 15000)" },
                    "spaceName": { "type": "string", "description": "Optional ego-browser TaskSpace name" },
                    "cdpPort": { "type": "integer", "description": "Optional Chrome CDP port fallback (default 9222)" }
                },
                "required": ["sessionId", "op"]
            }),
        },
        ToolDefinition {
            name: "browser.takeover".into(),
            description: "Hand over a local or remote browser session to human control via ZTerm's dedicated takeover page (unlocks the window input gate to `open` and sends `browser.takeover.request.v1`). Set `waitForResume=true` to wait until the human clicks '完成并交还 Agent' and receive the updated URL, title, and page snapshot.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "device": { "type": "string", "description": "Target machine deviceId (omit or 'local' for local browser)" },
                    "sessionId": { "type": "string", "description": "Browser session identifier" },
                    "reason": { "type": "string", "description": "Human-readable reason why takeover is needed (e.g. '请扫码登录' or '需要完成验证码')" },
                    "waitForResume": { "type": "boolean", "description": "If true, wait for human to click release_to_agent and return fresh page state (default true)" },
                    "timeoutSec": { "type": "integer", "description": "Max wait seconds when waitForResume=true (default 300, max 1800)" }
                },
                "required": ["sessionId", "reason"]
            }),
        },
        ToolDefinition {
            name: "review.write_report".into(),
            description: "Independent Reviewer ONLY: writes your standalone Markdown review report to `~/.humanagent/reviews/<ticket-or-task>.md` and returns the verified `reportPath` required by `turn.end`. Inline-only reviews without a standalone `.md` file are rejected.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Optional report heading." },
                    "content": { "type": "string", "description": "Mandatory full Markdown review report (verified files, Gate 1 correctness evidence, Gate 2 plan conformance, and itemized defects if rejected)." }
                },
                "required": ["content"]
            }),
        },
        ToolDefinition {
            name: "turn.end".into(),
            description: "Commit a 3-layer checkpoint and finish the current turn with a non-empty summary. Use turn.end for: (1) any subagent (planner/worker/reviewer) returning results to its parent task (Reviewer MUST first write a standalone .md report via review.write_report and pass reportPath + verdict='ok'|'rejected'; runtime mints an unforgeable ReviewReceipt onto both task and Ticket); (2) Implicit returning results to Explicit/CEO (debug/dev/work requires a verified ok ReviewReceipt + standalone .md report first); (3) Explicit/CEO yielding to IDLE while delegated children/tickets are running. For a completed user-facing Explicit/CEO task with no running children, call task.close instead.".into(),
            parameters: json!({ "type": "object", "properties": { "outcome": { "type": "string", "enum": ["succeeded", "failed", "stopped"] }, "verdict": { "type": "string", "enum": ["ok", "rejected"], "description": "Required for independent Reviewer subagents: explicitly declare 'ok' (approved) or 'rejected' (blocking defects found)." }, "reportPath": { "type": "string", "description": "Required for independent Reviewer subagents: standalone .md report path returned by review.write_report (inline-only review is rejected)." }, "title": { "type": "string" }, "summary": { "type": "string", "description": "Mandatory non-empty summary returned to the issuer." }, "detail": { "type": "string" }, "purpose": { "type": "string" }, "process": { "type": "string" }, "result": { "type": "string" }, "userSummary": { "type": "string" } }, "required": ["outcome", "summary"] }),
        },
    ]
}

pub fn is_pure_readonly_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "file.read"
            | "code.query"
            | "code.symbols"
            | "code.calls"
            | "code.value_flow"
            | "code.search"
            | "list_dir"
            | "find_by_name"
            | "grep_search"
    )
}

pub fn is_permission_block_error(res: &ha_types::ToolResult) -> bool {
    if res.semantic.as_ref().map(|s| s.permission_blocked).unwrap_or(false) {
        return true;
    }
    let lower = res.output.to_ascii_lowercase();
    lower.starts_with("sandbox:")
        || lower.starts_with("safety guard")
        || lower.starts_with("turbo safety guard")
        || lower.contains("permission denied (os error 13)")
        || lower.contains("eacces")
}

