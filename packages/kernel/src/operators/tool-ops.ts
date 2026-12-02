import { execFile } from 'node:child_process';
import { existsSync, realpathSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, relative, resolve } from 'node:path';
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
      if (err) reject(err);
      else resolvePromise({ stdout: String(stdout ?? ''), stderr: String(stderr ?? '') });
    });
  });
}

function sanitizeEnv(sandbox?: SandboxConfig): Record<string, string | undefined> {
  if (sandbox?.mode === 'unrestricted') return { ...process.env };
  const out: Record<string, string | undefined> = {};
  for (const key of BASELINE_ENV_KEYS) {
    if (process.env[key] !== undefined) out[key] = process.env[key];
  }
  for (const key of sandbox?.allowEnvKeys ?? []) {
    if (process.env[key] !== undefined) out[key] = process.env[key];
  }
  return out;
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
    description: 'Read a UTF-8 file inside the workspace.',
    parameters: { type: 'object', properties: { path: { type: 'string' } }, required: ['path'] },
  },
  {
    name: 'file.write',
    description: 'Write a UTF-8 file inside the workspace.',
    parameters: { type: 'object', properties: { path: { type: 'string' }, content: { type: 'string' } }, required: ['path', 'content'] },
  },
  {
    name: 'file.edit',
    description: 'Replace an exact target string in a workspace file.',
    parameters: {
      type: 'object',
      properties: { path: { type: 'string' }, target: { type: 'string' }, replacement: { type: 'string' } },
      required: ['path', 'target', 'replacement'],
    },
  },
  {
    name: 'shell',
    description: 'Run a shell command in the workspace.',
    parameters: { type: 'object', properties: { command: { type: 'string' } }, required: ['command'] },
  },
  {
    name: 'code.search',
    description: 'Search files in the workspace with ripgrep.',
    parameters: { type: 'object', properties: { query: { type: 'string' } }, required: ['query'] },
  },
  {
    name: 'web.search',
    description: 'Lightweight web search query.',
    parameters: { type: 'object', properties: { query: { type: 'string' } }, required: ['query'] },
  },
  {
    name: 'task.create',
    description: 'Create a task or nested sub-task with persistent CAS owner binding. Explicit/CEO agents MUST specify toAgentKey=<projectId>:implicit to dispatch execution instead of assigning to themselves.',
    parameters: {
      type: 'object',
      properties: {
        title: { type: 'string' },
        directive: { type: 'string' },
        toAgentKey: { type: 'string', description: 'Target implicit agent key (e.g. <projectId>:implicit) to execute the task.' },
        parentTaskId: { type: 'string' },
      },
      required: ['title', 'directive'],
    },
  },
  {
    name: 'task.update',
    description: 'Update progress note, stage, or mounted participants on an active task.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string' },
        progressNote: { type: 'string' },
        stage: { type: 'string', enum: ['dispatching', 'executing', 'waiting_user', 'blocked_escalated', 'ready_for_review'] },
      },
      required: ['progressNote'],
    },
  },
  {
    name: 'task.handoff',
    description: 'Atomically transfer task currentOwner via CAS ownerEpoch (e.g. escalate blocker, dispatch guidance, or submit ready_for_review).',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string' },
        toOwner: { type: 'string' },
        stage: { type: 'string', enum: ['dispatching', 'executing', 'waiting_user', 'blocked_escalated', 'ready_for_review'] },
        expectedEpoch: { type: 'number' },
        reason: { type: 'string' },
        progressNote: { type: 'string' },
      },
      required: ['toOwner', 'stage'],
    },
  },
  {
    name: 'task.close',
    description: 'Close a task after verification. Permitted ONLY for the task creator or project creator/manager/admin.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string' },
        outcome: { type: 'string', enum: ['succeeded', 'stopped', 'failed'] },
        expectedEpoch: { type: 'number' },
        summary: { type: 'string' },
      },
    },
  },
  {
    name: 'task.inspect',
    description: 'Inspect the live execution state, owner, idle duration, recent trace steps, and checkpoints of a managed task and its implicit executor.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string' },
      },
      required: ['taskId'],
    },
  },
  {
    name: 'task.resume',
    description: 'Resume or push a stalled, stopped, or interrupted task along its existing checkpoint path, optionally with new guidance.',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string' },
        guidance: { type: 'string' },
      },
      required: ['taskId'],
    },
  },
  {
    name: 'comm.send',
    description: 'Send a task-mounted or general message to another agent with delivery receipt.',
    parameters: {
      type: 'object',
      properties: {
        toAgentKey: { type: 'string' },
        subject: { type: 'string' },
        body: { type: 'string' },
        taskId: { type: 'string' },
      },
      required: ['toAgentKey', 'body'],
    },
  },
  {
    name: 'comm.inbox',
    description: 'Read incoming agent messages (optionally filtered by taskId or unprocessed status).',
    parameters: {
      type: 'object',
      properties: {
        taskId: { type: 'string' },
        unprocessedOnly: { type: 'boolean' },
        ackMessageId: { type: 'string' },
      },
    },
  },
  {
    name: 'board.read',
    description: 'Read project task board, live task currentOwner/stage tracking, and todos.',
    parameters: {
      type: 'object',
      properties: {
        projectId: { type: 'string' },
      },
    },
  },
  {
    name: 'patrol.status',
    description: 'Inspect multi-cycle patrol schedules and last run timestamps.',
    parameters: {
      type: 'object',
      properties: {
        projectId: { type: 'string' },
      },
    },
  },
  {
    name: 'memory.commit_default',
    description: 'Store a routine project-default execution summary directly into the project memory store.',
    parameters: {
      type: 'object',
      properties: {
        category: { type: 'string', enum: ['architecture', 'decision', 'convention', 'risk', 'progress', 'general'] },
        title: { type: 'string' },
        content: { type: 'string' },
        sourceTaskId: { type: 'string' },
      },
      required: ['title', 'content'],
    },
  },
  {
    name: 'memory.propose_approval',
    description: 'Propose a memory item requiring user approval; stays persistently in User Inbox & Todo List until approved or removed.',
    parameters: {
      type: 'object',
      properties: {
        category: { type: 'string', enum: ['architecture', 'decision', 'convention', 'risk', 'progress', 'general'] },
        title: { type: 'string' },
        content: { type: 'string' },
        sourceTaskId: { type: 'string' },
      },
      required: ['title', 'content'],
    },
  },
  {
    name: 'permission.request',
    description: 'Request user permission grant for a specific path, network, or sensitive operation when authorization is required.',
    parameters: {
      type: 'object',
      properties: {
        scope: { type: 'string', enum: ['path', 'network', 'command', 'operation'] },
        resource: { type: 'string', description: 'Target path, host, or operation identifier.' },
        reason: { type: 'string', description: 'Why this permission is needed.' },
        requireUserApproval: { type: 'boolean', description: 'Set true to explicitly pause and ask the user for approval even in unrestricted mode.' },
      },
      required: ['scope', 'resource', 'reason'],
    },
  },
  {
    name: 'ask.user',
    description: 'Ask the user a clarifying question (with optional multiple-choice options and custom input) and pause until answered.',
    parameters: {
      type: 'object',
      properties: {
        question: { type: 'string' },
        options: {
          type: 'array',
          items: {
            type: 'object',
            properties: {
              id: { type: 'string' },
              label: { type: 'string' },
              description: { type: 'string' },
            },
            required: ['id', 'label'],
          },
        },
        allowCustomAnswer: { type: 'boolean' },
      },
      required: ['question'],
    },
  },
  {
    name: 'turn.end',
    description: 'Finish the current live turn with a user-facing Markdown conclusion (userSummary) spoken directly into the chat conversation, plus structured checkpoint fields (purpose, process, result, summary, detail) and optional rollback directive.',
    parameters: {
      type: 'object',
      properties: {
        userSummary: {
          type: 'string',
          description: 'Complete, human-readable Markdown conclusion spoken directly to the user in the chat conversation (state core conclusion, key findings/metrics/changes, and artifact paths).',
        },
        summary: { type: 'string' },
        purpose: { type: 'string' },
        process: { type: 'string' },
        result: { type: 'string' },
        detail: { type: 'string' },
        outcome: { type: 'string', enum: ['succeeded', 'blocked', 'rollback'] },
        keyFacts: { type: 'array', items: { type: 'string' } },
        artifacts: { type: 'array', items: { type: 'string' } },
        nodeId: { type: 'string' },
        rollback: {
          type: 'object',
          properties: {
            shouldRollback: { type: 'boolean' },
            targetCheckpointId: { type: 'string' },
            targetNodeId: { type: 'string' },
            reason: { type: 'string' },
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
): { realRoot: string; target: string } {
  const realRoot = existsSync(workspaceRoot) ? realpathSync(workspaceRoot) : resolve(workspaceRoot);
  const full = resolve(realRoot, rawPath);
  const realTarget = resolveNearestReal(full);
  const allowedRoots = [realRoot, ...extraAllowedPaths.map((p) => (existsSync(p) ? realpathSync(p) : resolve(p)))];
  if (!allowedRoots.some((root) => isWithinRoot(root, realTarget))) {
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
    if (toolName === 'file.read') {
      const { target } = resolveWorkspacePath(ctx.workspaceRoot, filePathArg, false, ctx.sandbox?.extraAllowedPaths);
      output = await readFile(target, 'utf8');
    } else if (toolName === 'file.write') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids file.write');
      const { realRoot, target } = resolveWorkspacePath(ctx.workspaceRoot, filePathArg, true, ctx.sandbox?.extraAllowedPaths);
      await mkdir(dirname(target), { recursive: true });
      const previousContent = existsSync(target) ? await readFile(target, 'utf8').catch(() => '') : '';
      const nextContent = String(args.content ?? '');
      await writeFile(target, nextContent, 'utf8');
      const relPath = relative(realRoot, target);
      diff = buildLineDiff(previousContent, nextContent, relPath);
      output = `wrote ${relPath}`;
    } else if (toolName === 'file.edit') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids file.edit');
      const { realRoot, target } = resolveWorkspacePath(ctx.workspaceRoot, filePathArg, true, ctx.sandbox?.extraAllowedPaths);
      const current = await readFile(target, 'utf8');
      const needle = String(args.target ?? args.old_string ?? '');
      if (!current.includes(needle)) {
        const errOut = `target not found in ${filePathArg}`;
        const errSemantic = resolveToolSemantic({ name: toolName, arguments: args, output: errOut, ok: false });
        return { callId: call.callId, name: call.name, ok: false, output: errOut, semantic: errSemantic };
      }
      const nextContent = current.replace(needle, String(args.replacement ?? args.new_string ?? ''));
      await writeFile(target, nextContent, 'utf8');
      const relPath = relative(realRoot, target);
      diff = buildLineDiff(current, nextContent, relPath);
      output = `edited ${relPath}`;
    } else if (toolName === 'bash.exec') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids bash.exec');
      const cmd = String(args.command ?? args.cmd ?? '');
      const realRoot = existsSync(ctx.workspaceRoot) ? realpathSync(ctx.workspaceRoot) : resolve(ctx.workspaceRoot);
      const env = sanitizeEnv(ctx.sandbox);
      const useSeatbelt = process.platform === 'darwin' && ctx.sandbox && ctx.sandbox.mode !== 'unrestricted' && existsSync('/usr/bin/sandbox-exec');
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
      const { realRoot } = resolveWorkspacePath(ctx.workspaceRoot, '.');
      const res = await runExecFile('rg', ['--line-number', '--max-count', '50', query, '.'], {
        cwd: realRoot,
        env: sanitizeEnv(ctx.sandbox),
        signal: ctx.signal,
        maxBuffer: 1024 * 1024,
      }).catch(() => ({ stdout: '(no matches)', stderr: '' }));
      output = res.stdout.trim() || '(no matches)';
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
