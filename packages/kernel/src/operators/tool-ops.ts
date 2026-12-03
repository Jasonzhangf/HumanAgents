import { execFile } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, realpathSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { OperatorContext, SandboxConfig, ToolCall, ToolDefinition, ToolResult } from '../types.js';
import { buildLineDiff, resolveToolSemantic } from './tool-semantics.js';

const BASELINE_ENV_KEYS = ['PATH', 'HOME', 'LANG', 'LC_ALL', 'TERM', 'TMPDIR', 'USER', 'SHELL'] as const;
const PROTECTED_CONTROL_NAMES = new Set(['internal.toml', 'config.toml']);

function runExecFile(
  file: string,
  args: readonly string[],
  options: { cwd: string; env?: Record<string, string | undefined>; signal: AbortSignal; maxBuffer: number },
): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolvePromise, reject) => {
    execFile(file, args, options, (err, stdout, stderr) => {
      if (err) {
        const outStr = String(stdout ?? '').trim();
        const errStr = String(stderr ?? '').trim();
        const code = (err as { code?: unknown }).code;
        const signal = (err as { signal?: string }).signal;
        const exitInfo = typeof code === 'number' ? `exit code ${code}` : signal ? `killed by ${signal}` : 'command failed';
        const combined = [errStr, outStr].filter(Boolean).join('\n');
        const rawMsg = err instanceof Error ? err.message : String(err);
        const fallbackLine = (rawMsg.split('\n')[0] ?? '').slice(0, 200);
        reject(new Error(combined ? `Command failed (${exitInfo}):\n${combined}` : `Command failed (${exitInfo}): ${fallbackLine}`));
      } else {
        resolvePromise({ stdout: String(stdout ?? ''), stderr: String(stderr ?? '') });
      }
    });
  });
}

function sanitizeEnv(sandbox?: SandboxConfig): Record<string, string | undefined> {
  if (!sandbox || sandbox.mode === 'turbo' || sandbox.mode === 'unrestricted') return { ...process.env };
  const out: Record<string, string | undefined> = {};
  for (const key of BASELINE_ENV_KEYS) {
    if (process.env[key] !== undefined) out[key] = process.env[key];
  }
  for (const key of sandbox?.allowEnvKeys ?? []) {
    if (process.env[key] !== undefined) out[key] = process.env[key];
  }
  return out;
}

/** Strip heredoc bodies so code payloads inside <<EOF...EOF do not trigger shell safety rules. */
function stripHeredocBodies(cmd: string): string {
  const lines = cmd.split('\n');
  const out: string[] = [];
  let terminator: string | null = null;
  for (const line of lines) {
    if (terminator !== null) {
      if (line.trim() === terminator) terminator = null;
      continue;
    }
    out.push(line);
    const m = /<<-?\s*['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?/.exec(line);
    if (m?.[1]) terminator = m[1];
  }
  return out.join('\n');
}

/**
 * Turbo Mode safety guard: allows normal dev/file/shell work by default,
 * while blocking bulk destructive deletions and high-risk system/process commands.
 */
export function detectDangerousShellCommand(cmd: string): string | null {
  const effective = stripHeredocBodies(cmd);
  const rules: readonly { readonly re: RegExp; readonly reason: string }[] = [
    { re: /\brm\s+(?:-[a-zA-Z]*[rR][a-zA-Z]*|--recursive)\b[^\n;|&]*(?:\s+(?:\/(?:\s|$|\*)|~(?:\/|\s|$|\*)|\$HOME\b|\.\.(?:\/|\s|$)|\*|\.(?:\s|$)))/, reason: '批量/根目录递归删除 (rm -rf)' },
    { re: /\bsudo\s+rm\b/, reason: '特权删除命令 (sudo rm)' },
    { re: /\bfind\b[^\n;|&]*(?:-delete\b|-exec\s+rm\b)/, reason: '批量查找删除 (find -delete / -exec rm)' },
    { re: /\bgit\s+clean\s+-[a-zA-Z]*f[a-zA-Z]*d/, reason: '批量清理未跟踪文件 (git clean -fd)' },
    { re: /\bgit\s+reset\s+--hard\b/, reason: '破坏性重置工作区 (git reset --hard)' },
    { re: /\bgit\s+push\b[^\n;|&]*(?:--force\b|-f\b)[^\n;|&]*(?:\bmain\b|\bmaster\b)/, reason: '强制推送主分支 (git push --force)' },
    { re: /\btmux\s+(?:kill-server\b|kill-session\s+-a\b)/, reason: '终止全部 tmux 会话 (tmux kill-server / kill-session -a)' },
    { re: /\b(?:killall|pkill)\b/, reason: '批量终止进程 (killall / pkill)' },
    { re: /\b(?:mkfs(?:\.[a-z0-9]+)?|shutdown|reboot|halt|poweroff)\b/, reason: '高危系统/磁盘命令' },
    { re: /\bdd\b[^\n;|&]*\bof=\/dev\//, reason: '直接写设备文件 (dd of=/dev/...)' },
    { re: /\b(?:chmod|chown)\s+-R\b[^\n;|&]*\s+\/(?:\s|$)/, reason: '根目录递归权限修改' },
    { re: /\btccutil\s+reset\b/, reason: '系统隐私权限重置 (tccutil reset)' },
    { re: /:\(\)\s*\{\s*:\|:\s*&\s*\}\s*;\s*:/, reason: 'Fork 炸弹' },
  ];
  for (const rule of rules) {
    if (rule.re.test(effective)) return rule.reason;
  }
  return null;
}

function buildSeatbeltProfile(realWorkspaceRoot: string, network: boolean, extraAllowedPaths: readonly string[] = []): string {
  const writableRoots = [realWorkspaceRoot, ...extraAllowedPaths.map((p) => (existsSync(p) ? realpathSync(p) : resolve(p)))];
  const allowWrites = writableRoots.map((p) => `(subpath ${JSON.stringify(p)})`).join(' ');
  const rules = [
    '(version 1)',
    '(allow default)',
    '(deny file-write*)',
    `(allow file-write* ${allowWrites} (literal "/dev/null"))`,
    `(deny file-write* (literal ${JSON.stringify(resolve(realWorkspaceRoot, 'internal.toml'))}) (literal ${JSON.stringify(resolve(realWorkspaceRoot, 'config.toml'))}) (subpath ${JSON.stringify(resolve(realWorkspaceRoot, 'security'))}))`,
  ];
  if (!network) rules.push('(deny network-outbound)');
  return rules.join('');
}

export const CORE_TOOL_DEFINITIONS: readonly ToolDefinition[] = [
  {
    name: 'file.read',
    description: 'Read a UTF-8 file (source code, AGENTS.md, SKILL.md, docs, or artifacts). Trigger whenever inspecting files or loading a SKILL.md on demand before executing a skill workflow.',
    parameters: {
      type: 'object',
      properties: {
        path: { type: 'string', description: 'Relative path from workspace root or absolute path to the target UTF-8 file.' },
      },
      required: ['path'],
    },
  },
  {
    name: 'file.write',
    description: 'Create a new UTF-8 file or overwrite an existing one inside allowed workspace paths. Do NOT write to protected control files (internal.toml, config.toml) or fabricate unverified outputs.',
    parameters: {
      type: 'object',
      properties: {
        path: { type: 'string', description: 'Target file path (relative to workspace root or allowed absolute path).' },
        content: { type: 'string', description: 'Complete UTF-8 file content to write.' },
      },
      required: ['path', 'content'],
    },
  },
  {
    name: 'file.edit',
    description: 'Perform an exact single-block string replacement in an existing file. Prefer file.edit over file.write for targeted edits to existing source or AGENTS.md files.',
    parameters: {
      type: 'object',
      properties: {
        path: { type: 'string', description: 'Path to the existing UTF-8 file to modify.' },
        target: { type: 'string', description: 'Exact verbatim substring to replace, including leading whitespace and newlines.' },
        replacement: { type: 'string', description: 'Exact drop-in replacement text.' },
      },
      required: ['path', 'target', 'replacement'],
    },
  },
  {
    name: 'shell',
    description: 'Execute a shell command in the active workspace to build, test, inspect git state, or run CLIs. Quote literal text with single quotes or heredocs (never unescaped backticks in double quotes) and verify exit codes before claiming success.',
    parameters: {
      type: 'object',
      properties: {
        command: { type: 'string', description: 'Exact bash/zsh command string to run in the workspace directory.' },
      },
      required: ['command'],
    },
  },
  {
    name: 'code.search',
    description: '[Text & Non-Code Locator] Fast full-text search across BOTH code and non-code text files (.md, .mdx, .toml, .json, .yaml, .txt, logs). Trigger for error logs, Chinese/English prose, Markdown headings/docs, config keys, or regex patterns. For symbol declarations/calls/value-flow in code, prefer code.symbols / code.calls / code.value_flow / code.query.',
    parameters: {
      type: 'object',
      properties: {
        query: { type: 'string', description: 'Literal text or search pattern across code, Markdown (.md), and config files.' },
        scope: { type: 'string', description: 'Optional relative directory or file prefix (comma-separated) to narrow search.' },
        limit: { type: 'number', description: 'Maximum hits to return (default 60).' },
      },
      required: ['query'],
    },
  },
  {
    name: 'code.symbols',
    description: '[Ontology Code Intel 1: Symbol Table & Cross-File References] Pure Rust batch symbol declaration, import, and exact word-boundary reference lookup across TS/JS, Rust, Python, C++ (and Markdown headings when includeText=true). Replaces multiple rg + file.read round-trips when locating definitions or impact references.',
    parameters: {
      type: 'object',
      properties: {
        scope: { type: 'string', description: 'Relative directory or file prefix (comma-separated, e.g. "packages/kernel/src").' },
        language: { type: 'string', enum: ['all', 'ts', 'js', 'rust', 'python', 'cpp', 'markdown'], description: 'Language filter (default "all").' },
        symbol: { type: 'string', description: 'Exact symbol name (or comma-separated names) to filter declarations and cross-file references.' },
        file: { type: 'string', description: 'Optional relative file path filter.' },
        includeText: { type: 'boolean', description: 'Set true to also scan Markdown (.md) headings and text references.' },
        limit: { type: 'number', description: 'Maximum results to return (default 80).' },
      },
    },
  },
  {
    name: 'code.calls',
    description: '[Ontology Code Intel 2: Call Graph & DAG Depth] Pure Rust call-chain and DAG integrity tracer for TS/JS, Rust, Python, C++. Trigger BEFORE coding a new feature or debugging to inspect single-entry/single-exit call depth (callees or callers). Explicitly separates static "known" edges from "unresolved" dynamic edges.',
    parameters: {
      type: 'object',
      properties: {
        entryFile: { type: 'string', description: 'Relative path to the entry file (optional for direction="callers").' },
        entrySymbol: { type: 'string', description: 'Entry function or method symbol name.' },
        direction: { type: 'string', enum: ['callees', 'callers'], description: 'Expand downstream callees or trace upstream callers (default "callees").' },
        maxDepth: { type: 'number', description: 'Maximum call graph traversal depth (default 2).' },
        scope: { type: 'string', description: 'Relative directory prefix to scan.' },
        limit: { type: 'number', description: 'Maximum edges to return (default 80).' },
      },
      required: ['entrySymbol'],
    },
  },
  {
    name: 'code.value_flow',
    description: '[Ontology Code Intel 3: Value Change & State Mutation Flow] Pure Rust exact-boundary value-flow tracer for TS/JS, Rust, Python, C++. Trigger during debugging or refactoring to locate every write, mutate, param, return, and read site of a variable/state symbol.',
    parameters: {
      type: 'object',
      properties: {
        anchorFile: { type: 'string', description: 'Relative path to the anchor file where the symbol originates or is inspected.' },
        anchorSymbol: { type: 'string', description: 'Exact variable, field, or state symbol name to trace.' },
        direction: { type: 'string', enum: ['origin', 'impact', 'both'], description: '"origin" (writes/mutations/params), "impact" (reads/returns/mutations), or "both" (default).' },
        scope: { type: 'string', description: 'Relative directory prefix to scan.' },
        limit: { type: 'number', description: 'Maximum events to return (default 80).' },
      },
      required: ['anchorSymbol'],
    },
  },
  {
    name: 'code.query',
    description: '[Ontology Code Intel 4: Composite Single-Shot Locator] Pure Rust composite query returning declarations + cross-file references + callers/callees DAG + value-flow + non-code (.md/config) textMatches in ONE call, with explicit "unresolved" edges for targeted file.read verification.',
    parameters: {
      type: 'object',
      properties: {
        symbol: { type: 'string', description: 'Target symbol or identifier to locate across code and Markdown/text.' },
        scope: { type: 'string', description: 'Relative directory prefix to narrow scan.' },
        file: { type: 'string', description: 'Optional primary file hint for call-graph anchoring.' },
        maxDepth: { type: 'number', description: 'Call graph depth (default 2).' },
        includeText: { type: 'boolean', description: 'Include non-code Markdown (.md) and config text matches (default true).' },
        limit: { type: 'number', description: 'Maximum items per section (default 50).' },
      },
      required: ['symbol'],
    },
  },
  {
    name: 'web.search',
    description: 'Run a lightweight web search when external up-to-date documentation or facts are required.',
    parameters: {
      type: 'object',
      properties: {
        query: { type: 'string', description: 'Concise search query string.' },
      },
      required: ['query'],
    },
  },
  {
    name: 'task.create',
    description: '[Ontology Trigger 1: dispatch / nested subagent split] Create a managed task or independent subagent (planner / reviewer / worker) with persistent CAS ownerEpoch=1. Explicit/CEO agents MUST set toAgentKey="<projectId>:implicit" — NEVER self-assign routine implementation. Implicit agents may spawn independent read-only Planner (subagentRole="planner"), independent read-only Reviewer (subagentRole="reviewer"), or parallel Worker (subagentRole="worker") subagents with optional provider and model overrides.',
    parameters: {
      type: 'object',
      properties: {
        title: { type: 'string', description: 'Short, user-readable task title (no internal IDs).' },
        directive: { type: 'string', description: 'Complete, actionable execution directive including target files, acceptance criteria, and verification requirements.' },
        toAgentKey: { type: 'string', description: 'Target executor agentKey (e.g. "<projectId>:implicit"). Required for Explicit/CEO dispatch so execution is owned by the Implicit Agent.' },
        parentTaskId: { type: 'string', description: 'Optional parent taskId when splitting a nested sub-task or spawning a Planner/Reviewer/Worker subagent.' },
        subagentRole: { type: 'string', enum: ['planner', 'reviewer', 'worker'], description: 'Optional independent subagent role: "planner" (read-only architecture/plan), "reviewer" (read-only independent review), or "worker" (implementation executor).' },
        provider: { type: 'string', description: 'Optional named provider ID from system config [providers.<id>] (e.g. "codex", "anthropic", "rcc", "reviewer").' },
        model: { type: 'string', description: 'Optional model override for this subagent (e.g. "gpt-5.4", "claude-sonnet-4-6").' },
        dependsOn: { type: 'array', items: { type: 'string' }, description: 'Optional list of prerequisite taskIds in the task DAG that must finish before this subtask starts.' },
        writeScope: { type: 'array', items: { type: 'string' }, description: 'Disjoint file/directory paths this parallel worker owns for writing (no git worktree needed when sibling workers have non-overlapping writeScope).' },
      },
      required: ['title', 'directive'],
    },
  },
  {
    name: 'task.update',
    description: '[Ontology Lifecycle] Record a structured progress note and/or update the semantic stage of an active task without transferring ownership.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string', description: 'Target taskId (defaults to the active task if omitted).' },
        progressNote: { type: 'string', description: 'Concise, evidence-backed progress update.' },
        stage: {
          type: 'string',
          enum: ['dispatching', 'executing', 'waiting_user', 'blocked_escalated', 'ready_for_review'],
          description: 'Lifecycle stage: dispatching (assigned), executing (active work), waiting_user (awaiting user reply), blocked_escalated (needs manager intervention), ready_for_review (deliverables ready for creator review).',
        },
      },
      required: ['progressNote'],
    },
  },
  {
    name: 'task.handoff',
    description: '[Ontology CAS Transfer] Atomically transfer task currentOwner via CAS ownerEpoch. Trigger on: (1) Implicit -> Explicit stage="waiting_user" when user input/decision is needed on the SAME taskId; (2) Implicit -> Explicit stage="blocked_escalated" on unresolvable blockers; (3) Implicit -> creator stage="ready_for_review" after verified completion; (4) Explicit -> Implicit stage="executing" to relay user answers or recovery guidance.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string', description: 'Target taskId to transfer (defaults to current task).' },
        toOwner: { type: 'string', description: 'Next owner agentKey (e.g. "<projectId>:implicit", "<projectId>:explicit", or "gp-mvp:ceo").' },
        stage: {
          type: 'string',
          enum: ['dispatching', 'executing', 'waiting_user', 'blocked_escalated', 'ready_for_review'],
          description: 'Target lifecycle stage accompanying the ownership transfer.',
        },
        expectedEpoch: { type: 'number', description: 'Optional CAS ownerEpoch guard to prevent stale concurrent handoffs.' },
        reason: { type: 'string', description: 'Exact question (for waiting_user), blocker cause + tried paths (for blocked_escalated), or relay guidance (for executing).' },
        progressNote: { type: 'string', description: 'Optional progress note persisted with the handoff.' },
      },
      required: ['toOwner', 'stage'],
    },
  },
  {
    name: 'task.close',
    description: '[Ontology Closure Gate] Close a task in REVIEWING or WAITING_USER. Permitted ONLY for the task creator or project manager/admin after verifying deliverables and confirming ZERO unknown/reconcile_required operations remain. Implicit executors MUST NOT self-close parent tasks.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string', description: 'Target taskId to close.' },
        outcome: { type: 'string', enum: ['succeeded', 'stopped', 'failed'], description: 'Final terminal outcome (never succeeded if acceptance-critical side effects are unknown).' },
        expectedEpoch: { type: 'number', description: 'Optional CAS ownerEpoch guard.' },
        summary: { type: 'string', description: 'Verified closure summary recorded to the task journal.' },
      },
    },
  },
  {
    name: 'task.inspect',
    description: '[Ontology Trigger 2/3/4: RECOVERING / SUPERVISING / REVIEWING] Inspect live currentOwner, ownerEpoch, stage, idle duration, recent trace steps, and checkpoints of a managed task before deciding whether to resume, handoff, close, or ask the user.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string', description: 'Target taskId to inspect.' },
      },
      required: ['taskId'],
    },
  },
  {
    name: 'task.resume',
    description: '[Ontology Trigger 2/3: RECOVERING / SUPERVISING] Resume or push a stopped, interrupted, or idle/stalled implicit task along its existing resumeCheckpointId with optional corrective guidance. Do NOT call on a healthy running task that is actively making progress.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string', description: 'Target taskId to resume.' },
        guidance: { type: 'string', description: 'Optional corrective or continuation guidance appended to the resumed task.' },
      },
      required: ['taskId'],
    },
  },
  {
    name: 'comm.send',
    description: 'Send a structured inter-agent message with delivery receipt for cross-agent coordination or status relay.',
    parameters: {
      type: 'object',
      properties: {
        toAgentKey: { type: 'string', description: 'Recipient agentKey (e.g. "gp-mvp:ceo", "<projectId>:explicit", "<projectId>:implicit").' },
        subject: { type: 'string', description: 'Short message subject.' },
        body: { type: 'string', description: 'Actionable message body with facts and evidence.' },
        taskId: { type: 'string', description: 'Optional taskId mounting this message to a task.' },
      },
      required: ['toAgentKey', 'body'],
    },
  },
  {
    name: 'comm.inbox',
    description: 'Read incoming inter-agent messages and Trigger 3 Interrupt notifications. Call during RECOVERING or SUPERVISING to check pending escalations.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string', description: 'Optional taskId filter.' },
        unprocessedOnly: { type: 'boolean', description: 'Set true to fetch only unacknowledged messages.' },
        ackMessageId: { type: 'string', description: 'Optional messageId to mark as processed.' },
      },
    },
  },
  {
    name: 'board.read',
    description: '[Ontology Trigger 2/4] Read the project task board, live task currentOwner/stage tracking, and pending todos. Call first on RECOVERING, INTAKING (to avoid duplicate tasks), and Patrol.',
    parameters: {
      type: 'object',
      properties: {
        projectId: { type: 'string', description: 'Optional projectId filter (omit to view all accessible projects).' },
      },
    },
  },
  {
    name: 'session.list',
    description: '[Manager Session & Runtime Inspector] Query agent runtime statuses (idle / busy / offline) and list recent live & historical/stopped sessions for a project so Manager can inspect what prior sessions did and resume/continue a matching session via task.resume or route_task before creating a new task.',
    parameters: {
      type: 'object',
      properties: {
        projectId: { type: 'string', description: 'Optional projectId filter (defaults to current project).' },
        includeHistorical: { type: 'boolean', description: 'Whether to include stopped/completed historical sessions (default true).' },
        limit: { type: 'number', description: 'Maximum number of recent sessions to return (default 12).' },
      },
    },
  },
  {
    name: 'scope.status',
    description: '[Manager One-Shot Dashboard] Read all scope-level status in a single call instead of multiple tool calls: subordinate task counts and list, Manager own pending todos/escalations, concurrency budget (globalMaxConcurrency, projectMaxConcurrency, highConcurrency, availableSlots), runtime statuses (idle / busy / offline), and context/checkpoint index summary.',
    parameters: {
      type: 'object',
      properties: {
        projectId: { type: 'string', description: 'Optional projectId filter (defaults to caller scope; CEO sees global scope when omitted).' },
        includeHistorical: { type: 'boolean', description: 'Include recent historical sessions in the snapshot (default true).' },
      },
    },
  },
  {
    name: 'runtime.close',
    description: '[Runtime Lifecycle] Close/unload an IDLE or finished agent runtime so it transitions to OFFLINE and releases its concurrency slot while preserving its session history on disk.',
    parameters: {
      type: 'object',
      properties: {
        targetId: { type: 'string', description: 'Target runtime agentKey (e.g. "<projectId>:explicit") or implicit taskId to close.' },
        reason: { type: 'string', description: 'Reason for closing the runtime.' },
      },
      required: ['targetId'],
    },
  },
  {
    name: 'runtime.load_session',
    description: '[Runtime Session Loader] Mount a historical session/task (mode="revive") or start a fresh empty session (mode="new") on an agent runtime. Explicit agents restore their primary session by default.',
    parameters: {
      type: 'object',
      properties: {
        projectId: { type: 'string', description: 'Target projectId (defaults to caller project).' },
        mode: { type: 'string', enum: ['revive', 'new'], description: '"revive" mounts an existing historical session/task; "new" starts a fresh empty session.' },
        sessionTaskId: { type: 'string', description: 'Historical taskId to revive when mode="revive".' },
        title: { type: 'string', description: 'Short title when mode="new".' },
        directive: { type: 'string', description: 'Directive to run on the loaded session.' },
      },
      required: ['mode'],
    },
  },
  {
    name: 'checkpoint.read',
    description: '[Hierarchical Compression Drill-Down] Read original checkpoint details by checkpointId or expand all checkpoints referenced by a 100-checkpoint hierarchical index layer (indexId).',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string', description: 'Target taskId (defaults to active task).' },
        checkpointId: { type: 'string', description: 'Specific checkpointId to inspect.' },
        indexId: { type: 'string', description: 'Hierarchical checkpoint indexId to expand.' },
      },
    },
  },
  {
    name: 'patrol.status',
    description: 'Inspect patrol schedules, intervals, and last execution timestamps.',
    parameters: {
      type: 'object',
      properties: {
        projectId: { type: 'string', description: 'Optional projectId filter.' },
      },
    },
  },
  {
    name: 'memory.commit_default',
    description: '[Memory Agent Only] Store a routine project execution digest directly into the default project memory store.',
    parameters: {
      type: 'object',
      properties: {
        category: { type: 'string', enum: ['architecture', 'decision', 'convention', 'risk', 'progress', 'general'], description: 'Semantic memory category.' },
        title: { type: 'string', description: 'Short descriptive title.' },
        content: { type: 'string', description: 'Structured Markdown summary.' },
        sourceTaskId: { type: 'string', description: 'Originating taskId.' },
      },
      required: ['title', 'content'],
    },
  },
  {
    name: 'memory.propose_approval',
    description: '[Memory Agent Only] Propose high-value durable project semantics (gates, state machine invariants, architecture decisions, reusable skills, or critical risks) in structured Markdown for user approval. NEVER submit raw execution logs or command transcripts.',
    parameters: {
      type: 'object',
      properties: {
        category: { type: 'string', enum: ['architecture', 'decision', 'convention', 'risk', 'progress', 'general'], description: 'Semantic memory category.' },
        title: { type: 'string', description: 'Concise semantic title.' },
        content: { type: 'string', description: 'Clean Markdown content with clear headings (e.g. ### 核心语义, ### 影响范围与 GATE, ### 关键依据).' },
        sourceTaskId: { type: 'string', description: 'Originating taskId.' },
      },
      required: ['title', 'content'],
    },
  },
  {
    name: 'permission.request',
    description: 'Request explicit user authorization for a path, network host, command, or sensitive operation when blocked by permissions or requiring user sign-off.',
    parameters: {
      type: 'object',
      properties: {
        scope: { type: 'string', enum: ['path', 'network', 'command', 'operation'], description: 'Category of permission requested.' },
        resource: { type: 'string', description: 'Exact target path, host, command, or operation identifier.' },
        reason: { type: 'string', description: 'Clear explanation of why this permission is required and what task it unblocks.' },
        requireUserApproval: { type: 'boolean', description: 'Set true to explicitly pause and wait for user approval even in unrestricted mode.' },
      },
      required: ['scope', 'resource', 'reason'],
    },
  },
  {
    name: 'ask.user',
    description: '[Ontology Explicit/CEO ONLY — NEVER available to Implicit] Trigger in INTAKING (relay) or SUPERVISING -> WAITING_USER ONLY when autonomous recovery is exhausted or user decision/authorization is genuinely required. Locks currentOwner="user" until the user replies on the same taskId.',
    parameters: {
      type: 'object',
      properties: {
        question: { type: 'string', description: 'Clear, concise question stating the decision needed and context.' },
        options: {
          type: 'array',
          description: 'Optional structured choices presented as clickable chips to the user.',
          items: {
            type: 'object',
            properties: {
              id: { type: 'string', description: 'Stable option identifier.' },
              label: { type: 'string', description: 'Short user-facing option label.' },
              description: { type: 'string', description: 'Optional brief consequence/explanation of choosing this option.' },
            },
            required: ['id', 'label'],
          },
        },
        allowCustomAnswer: { type: 'boolean', description: 'Whether the user may type a custom free-text reply (default true).' },
      },
      required: ['question'],
    },
  },
  {
    name: 'turn.end',
    description: '[Ontology Trigger 5: Turn Closure & Checkpoint Commit] MUST be called to finish EVERY live turn. Commits a compressed checkpoint (purpose/process/result/summary/detail), resets Live Turn to 0, and renders userSummary directly in chat. Set outcome="rollback" with rollback.shouldRollback=true when branching back from a failed exploration.',
    parameters: {
      type: 'object',
      properties: {
        userSummary: {
          type: 'string',
          description: 'Complete, self-contained Markdown conclusion rendered directly to the user in chat (1. 核心结论, 2. 已验证改动/关键发现, 3. 产物文件路径).',
        },
        summary: { type: 'string', description: 'Concise 1-2 sentence digest stored on the checkpoint.' },
        purpose: { type: 'string', description: 'Goal of this turn.' },
        process: { type: 'string', description: 'Key verified actions and evidence gathered during this turn.' },
        result: { type: 'string', description: 'Concrete verified outcome or remaining blocker.' },
        detail: { type: 'string', description: 'Full technical narrative persisted to trace via detailRef.' },
        outcome: { type: 'string', enum: ['succeeded', 'blocked', 'rollback'], description: 'Turn result: succeeded (verified completion), blocked (requires escalation/external input), rollback (failed exploration branching back).' },
        keyFacts: { type: 'array', items: { type: 'string' }, description: 'Durable factual takeaways extracted from this turn.' },
        artifacts: { type: 'array', items: { type: 'string' }, description: 'Absolute or workspace-relative paths of files created or modified.' },
        nodeId: { type: 'string', description: 'Optional DAG/pipeline node identifier.' },
        rollback: {
          type: 'object',
          description: 'Required when outcome="rollback" to branch back to an earlier checkpoint and record a failedAttempt.',
          properties: {
            shouldRollback: { type: 'boolean', description: 'Set true to roll back to targetCheckpointId.' },
            targetCheckpointId: { type: 'string', description: 'Checkpoint ID to restore as parent.' },
            targetNodeId: { type: 'string', description: 'Optional node ID to restore.' },
            reason: { type: 'string', description: 'Why this exploration failed so future turns do not repeat it.' },
          },
        },
      },
      required: ['summary', 'outcome'],
    },
  },
];

function resolveNearestReal(target: string): string {
  let cur = target;
  const tail: string[] = [];
  while (!existsSync(cur)) {
    const parent = dirname(cur);
    if (parent === cur) break;
    tail.unshift(relative(parent, cur));
    cur = parent;
  }
  const base = existsSync(cur) ? realpathSync(cur) : cur;
  return resolve(base, ...tail);
}

function isWithinRoot(root: string, target: string): boolean {
  const rel = relative(root, target);
  return !rel.startsWith('..') && resolve(root, rel) === target;
}

function resolveWorkspacePath(
  workspaceRoot: string,
  rawPath: string,
  forWrite = false,
  extraAllowedPaths: readonly string[] = [],
  unrestricted = false,
): { realRoot: string; target: string } {
  const realRoot = existsSync(workspaceRoot) ? realpathSync(workspaceRoot) : resolve(workspaceRoot);
  const full = resolve(realRoot, rawPath);
  const realTarget = resolveNearestReal(full);
  const allowedRoots = [realRoot, ...extraAllowedPaths.map((p) => (existsSync(p) ? realpathSync(p) : resolve(p)))];
  if (!unrestricted && !allowedRoots.some((root) => isWithinRoot(root, realTarget))) {
    throw new Error(`SANDBOX_PATH_APPROVAL_REQUIRED: ${realTarget}`);
  }
  const rel = relative(realRoot, realTarget);
  if (forWrite && isWithinRoot(realRoot, realTarget) && (PROTECTED_CONTROL_NAMES.has(rel) || rel === 'security' || rel.startsWith('security/'))) {
    throw new Error(`sandbox protects control file: ${rel}`);
  }
  return { realRoot, target: realTarget };
}

export function normalizeToolName(name: string): string {
  switch (name) {
    case 'shell':
    case 'bash':
    case 'exec_command':
    case 'bash.exec':
      return 'bash.exec';
    case 'read_file':
    case 'file.read':
      return 'file.read';
    case 'write_file':
    case 'file.write':
      return 'file.write';
    case 'edit_file':
    case 'file.edit':
      return 'file.edit';
    case 'grep_search':
    case 'search_files':
    case 'code.search':
      return 'code.search';
    default:
      return name;
  }
}

function resolveCodeIntelBinary(): string | null {
  const binName = process.platform === 'win32' ? 'humanagent-code-intel.exe' : 'humanagent-code-intel';
  const here = dirname(fileURLToPath(import.meta.url));
  const candidates = [
    resolve(here, '..', 'bin', binName),
    resolve(here, '..', '..', 'bin', binName),
    resolve(here, '..', '..', 'dist', 'bin', binName),
    resolve(here, '..', '..', '..', 'node_modules', '@humanagent', 'kernel', 'dist', 'bin', binName),
    resolve(here, '..', '..', '..', 'code-intel', 'target', 'release', binName),
    resolve(process.cwd(), 'packages', 'kernel', 'dist', 'bin', binName),
    resolve(process.cwd(), 'packages', 'code-intel', 'target', 'release', binName),
  ];
  for (const c of candidates) {
    if (existsSync(c)) return c;
  }
  return null;
}

function writeCodeIntelLog(
  ctx: OperatorContext,
  entry: {
    readonly tool: string;
    readonly subcmd: string;
    readonly repo: string;
    readonly args: readonly string[];
    readonly durationMs: number;
    readonly ok: boolean;
    readonly outputBytes: number;
    readonly error?: string;
  },
): void {
  try {
    const logsDir = ctx.logsRoot ?? join(homedir(), '.humanagent', 'logs');
    mkdirSync(logsDir, { recursive: true });
    const record = {
      ts: new Date().toISOString(),
      taskId: ctx.taskId,
      agentKey: ctx.agentKey ?? null,
      projectId: ctx.projectId ?? null,
      ...entry,
    };
    appendFileSync(join(logsDir, 'code-intel.jsonl'), JSON.stringify(record) + '\n', 'utf8');
  } catch {
    // Logging must never break tool execution.
  }
}

async function runCodeIntel(
  ctx: OperatorContext,
  subcmd: 'symbols' | 'calls' | 'value-flow' | 'query' | 'search',
  cliArgs: readonly string[],
): Promise<string> {
  const started = Date.now();
  const toolLabel = subcmd === 'value-flow' ? 'code.value_flow' : `code.${subcmd}`;
  const bin = resolveCodeIntelBinary();
  const realRoot = existsSync(ctx.workspaceRoot) ? realpathSync(ctx.workspaceRoot) : resolve(ctx.workspaceRoot);
  if (!bin) {
    const errMsg = 'humanagent-code-intel binary not found; run pnpm run build:kernel';
    writeCodeIntelLog(ctx, {
      tool: toolLabel,
      subcmd,
      repo: realRoot,
      args: cliArgs,
      durationMs: Date.now() - started,
      ok: false,
      outputBytes: 0,
      error: errMsg,
    });
    throw new Error(errMsg);
  }
  try {
    const res = await runExecFile(bin, [subcmd, '--repo', realRoot, ...cliArgs], {
      cwd: realRoot,
      env: sanitizeEnv(ctx.sandbox),
      signal: ctx.signal,
      maxBuffer: 2 * 1024 * 1024,
    });
    const out = res.stdout.trim() || '{}';
    writeCodeIntelLog(ctx, {
      tool: toolLabel,
      subcmd,
      repo: realRoot,
      args: cliArgs,
      durationMs: Date.now() - started,
      ok: true,
      outputBytes: Buffer.from(out, 'utf8').length,
    });
    return out;
  } catch (err) {
    const errMsg = err instanceof Error ? err.message : String(err);
    writeCodeIntelLog(ctx, {
      tool: toolLabel,
      subcmd,
      repo: realRoot,
      args: cliArgs,
      durationMs: Date.now() - started,
      ok: false,
      outputBytes: 0,
      error: errMsg.slice(0, 500),
    });
    throw err;
  }
}

export async function runToolOperator(ctx: OperatorContext, call: ToolCall): Promise<ToolResult> {
  const toolName = normalizeToolName(call.name);
  const args = call.arguments;
  if (typeof args.raw === 'string' && Object.keys(args).length === 1) {
    const def = CORE_TOOL_DEFINITIONS.find((t) => normalizeToolName(t.name) === toolName);
    return {
      callId: call.callId,
      name: call.name,
      ok: false,
      output: `Invalid JSON arguments for ${call.name}: "${args.raw.slice(0, 120)}". Expected JSON object matching schema: ${JSON.stringify(def?.parameters ?? {})}`,
    };
  }
  const started = Date.now();
  try {
    if (ctx.invokeKernelTool) {
      const delegated = await ctx.invokeKernelTool(toolName, args, call.callId);
      if (delegated) {
        const semantic =
          delegated.semantic ??
          resolveToolSemantic({ name: toolName, arguments: args, output: delegated.output, ok: delegated.ok });
        ctx.trace('tool.completed', {
          callId: call.callId,
          name: toolName,
          durationMs: Date.now() - started,
          semantic,
        });
        return { ...delegated, semantic };
      }
    }

    let output: string;
    let diff: string | undefined;
    const filePathArg = String(args.path ?? args.file_path ?? '');
    const isUnrestricted = !ctx.sandbox || ctx.sandbox.mode === 'turbo' || ctx.sandbox.mode === 'unrestricted';
    if (toolName === 'file.read') {
      const { target } = resolveWorkspacePath(ctx.workspaceRoot, filePathArg, false, ctx.sandbox?.extraAllowedPaths, isUnrestricted);
      output = await readFile(target, 'utf8');
    } else if (toolName === 'file.write') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids file.write');
      const { realRoot, target } = resolveWorkspacePath(ctx.workspaceRoot, filePathArg, true, ctx.sandbox?.extraAllowedPaths, isUnrestricted);
      await mkdir(dirname(target), { recursive: true });
      const previousContent = existsSync(target) ? await readFile(target, 'utf8').catch(() => '') : '';
      const nextContent = String(args.content ?? '');
      await writeFile(target, nextContent, 'utf8');
      const relPath = isWithinRoot(realRoot, target) ? relative(realRoot, target) : target;
      diff = buildLineDiff(previousContent, nextContent, relPath);
      output = `wrote ${relPath}`;
    } else if (toolName === 'file.edit') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids file.edit');
      const { realRoot, target } = resolveWorkspacePath(ctx.workspaceRoot, filePathArg, true, ctx.sandbox?.extraAllowedPaths, isUnrestricted);
      const current = await readFile(target, 'utf8');
      const needle = String(args.target ?? args.old_string ?? '');
      if (!current.includes(needle)) {
        const errOut = `target not found in ${filePathArg}`;
        const errSemantic = resolveToolSemantic({ name: toolName, arguments: args, output: errOut, ok: false });
        return { callId: call.callId, name: call.name, ok: false, output: errOut, semantic: errSemantic };
      }
      const nextContent = current.replace(needle, String(args.replacement ?? args.new_string ?? ''));
      await writeFile(target, nextContent, 'utf8');
      const relPath = isWithinRoot(realRoot, target) ? relative(realRoot, target) : target;
      diff = buildLineDiff(current, nextContent, relPath);
      output = `edited ${relPath}`;
    } else if (toolName === 'bash.exec') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids bash.exec');
      const cmd = String(args.command ?? args.cmd ?? '');
      if (!ctx.sandbox || ctx.sandbox.mode === 'turbo') {
        const danger = detectDangerousShellCommand(cmd);
        if (danger) {
          throw new Error(`TURBO_DANGEROUS_COMMAND_APPROVAL_REQUIRED: ${danger}`);
        }
      }
      const realRoot = existsSync(ctx.workspaceRoot) ? realpathSync(ctx.workspaceRoot) : resolve(ctx.workspaceRoot);
      const env = sanitizeEnv(ctx.sandbox);
      const useSeatbelt = process.platform === 'darwin' && ctx.sandbox && ctx.sandbox.mode !== 'turbo' && ctx.sandbox.mode !== 'unrestricted' && existsSync('/usr/bin/sandbox-exec');
      const res = useSeatbelt
        ? await runExecFile(
            '/usr/bin/sandbox-exec',
            ['-p', buildSeatbeltProfile(realRoot, ctx.sandbox!.network, ctx.sandbox!.extraAllowedPaths), '/bin/bash', '-lc', cmd],
            { cwd: realRoot, env, signal: ctx.signal, maxBuffer: 2 * 1024 * 1024 },
          )
        : await runExecFile('/bin/bash', ['-lc', cmd], { cwd: realRoot, env, signal: ctx.signal, maxBuffer: 2 * 1024 * 1024 });
      output = `${res.stdout}${res.stderr}`.trim() || '(no output)';
    } else if (toolName === 'code.search') {
      const query = String(args.query ?? args.pattern ?? '');
      const scope = typeof args.scope === 'string' && args.scope.trim() ? args.scope.trim() : undefined;
      const limit = typeof args.limit === 'number' && args.limit > 0 ? String(Math.floor(args.limit)) : '60';
      const bin = resolveCodeIntelBinary();
      if (bin) {
        const cliArgs = ['--query', query, '--limit', limit, '--include-text', ...(scope ? ['--scope', scope] : [])];
        output = await runCodeIntel(ctx, 'search', cliArgs);
      } else {
        const { realRoot } = resolveWorkspacePath(ctx.workspaceRoot, '.');
        const res = await runExecFile('rg', ['--line-number', '--max-count', '50', query, '.'], {
          cwd: realRoot,
          env: sanitizeEnv(ctx.sandbox),
          signal: ctx.signal,
          maxBuffer: 1024 * 1024,
        }).catch(() => ({ stdout: '(no matches)', stderr: '' }));
        output = res.stdout.trim() || '(no matches)';
      }
    } else if (toolName === 'code.symbols') {
      const cliArgs: string[] = [];
      if (typeof args.scope === 'string' && args.scope.trim()) cliArgs.push('--scope', args.scope.trim());
      if (typeof args.language === 'string' && args.language.trim()) cliArgs.push('--language', args.language.trim());
      if (typeof args.symbol === 'string' && args.symbol.trim()) cliArgs.push('--symbol', args.symbol.trim());
      if (typeof args.file === 'string' && args.file.trim()) cliArgs.push('--file', args.file.trim());
      if (args.includeText === true) cliArgs.push('--include-text');
      if (typeof args.limit === 'number' && args.limit > 0) cliArgs.push('--limit', String(Math.floor(args.limit)));
      output = await runCodeIntel(ctx, 'symbols', cliArgs);
    } else if (toolName === 'code.calls') {
      const cliArgs: string[] = ['--entry-symbol', String(args.entrySymbol ?? args.symbol ?? '')];
      if (typeof args.entryFile === 'string' && args.entryFile.trim()) cliArgs.push('--entry-file', args.entryFile.trim());
      if (typeof args.direction === 'string' && args.direction.trim()) cliArgs.push('--direction', args.direction.trim());
      if (typeof args.maxDepth === 'number' && args.maxDepth > 0) cliArgs.push('--max-depth', String(Math.floor(args.maxDepth)));
      if (typeof args.scope === 'string' && args.scope.trim()) cliArgs.push('--scope', args.scope.trim());
      if (typeof args.limit === 'number' && args.limit > 0) cliArgs.push('--limit', String(Math.floor(args.limit)));
      output = await runCodeIntel(ctx, 'calls', cliArgs);
    } else if (toolName === 'code.value_flow') {
      const cliArgs: string[] = ['--anchor-symbol', String(args.anchorSymbol ?? args.symbol ?? '')];
      if (typeof args.anchorFile === 'string' && args.anchorFile.trim()) cliArgs.push('--anchor-file', args.anchorFile.trim());
      if (typeof args.direction === 'string' && args.direction.trim()) cliArgs.push('--direction', args.direction.trim());
      if (typeof args.scope === 'string' && args.scope.trim()) cliArgs.push('--scope', args.scope.trim());
      if (typeof args.limit === 'number' && args.limit > 0) cliArgs.push('--limit', String(Math.floor(args.limit)));
      output = await runCodeIntel(ctx, 'value-flow', cliArgs);
    } else if (toolName === 'code.query') {
      const cliArgs: string[] = ['--symbol', String(args.symbol ?? args.query ?? '')];
      if (typeof args.scope === 'string' && args.scope.trim()) cliArgs.push('--scope', args.scope.trim());
      if (typeof args.file === 'string' && args.file.trim()) cliArgs.push('--file', args.file.trim());
      if (typeof args.maxDepth === 'number' && args.maxDepth > 0) cliArgs.push('--max-depth', String(Math.floor(args.maxDepth)));
      if (args.includeText !== false) cliArgs.push('--include-text');
      if (typeof args.limit === 'number' && args.limit > 0) cliArgs.push('--limit', String(Math.floor(args.limit)));
      output = await runCodeIntel(ctx, 'query', cliArgs);
    } else if (toolName === 'web.search') {
      if (ctx.sandbox && !ctx.sandbox.network) throw new Error('sandbox: network access disabled');
      const q = String(args.query ?? '').trim();
      if (!q) {
        output = '(empty query)';
      } else {
        const res = await fetch(`https://api.duckduckgo.com/?q=${encodeURIComponent(q)}&format=json&no_html=1&skip_disambig=1`, {
          signal: ctx.signal,
        }).catch(() => undefined);
        if (res && res.ok) {
          const data = (await res.json()) as { AbstractText?: string; Heading?: string; RelatedTopics?: Array<{ Text?: string; FirstURL?: string }> };
          const snippets: string[] = [];
          if (data.AbstractText) snippets.push(`${data.Heading ?? q}: ${data.AbstractText}`);
          for (const item of (data.RelatedTopics ?? []).slice(0, 5)) {
            if (item.Text) snippets.push(`- ${item.Text}${item.FirstURL ? ` (${item.FirstURL})` : ''}`);
          }
          output = snippets.length > 0 ? snippets.join('\n') : `No instant summary found for "${q}".`;
        } else {
          output = `Search unavailable for "${q}".`;
        }
      }
    } else {
      const unknownOut = `unknown tool: ${call.name}`;
      const unknownSem = resolveToolSemantic({ name: call.name, arguments: args, output: unknownOut, ok: false });
      return { callId: call.callId, name: call.name, ok: false, output: unknownOut, semantic: unknownSem };
    }
    const semantic = resolveToolSemantic({ name: toolName, arguments: args, output, ok: true, diff });
    ctx.trace('tool.completed', { callId: call.callId, name: toolName, durationMs: Date.now() - started, semantic });
    return { callId: call.callId, name: call.name, ok: true, output, semantic };
  } catch (err) {
    const errMsg = err instanceof Error ? err.message : String(err);
    const semantic = resolveToolSemantic({ name: toolName, arguments: args, output: errMsg, ok: false });
    return {
      callId: call.callId,
      name: call.name,
      ok: false,
      output: errMsg,
      semantic,
    };
  }
}
