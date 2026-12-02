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
    name: 'bash.exec',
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
    name: 'ask.user',
    description: 'Ask the user a clarifying question and pause until answered.',
    parameters: { type: 'object', properties: { question: { type: 'string' } }, required: ['question'] },
  },
  {
    name: 'turn.end',
    description: 'Finish the current live turn with a structured compressed checkpoint (purpose, process, result, summary, detail) and optional rollback directive.',
    parameters: {
      type: 'object',
      properties: {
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

export async function runToolOperator(ctx: OperatorContext, call: ToolCall): Promise<ToolResult> {
  const args = call.arguments;
  if (typeof args.raw === 'string' && Object.keys(args).length === 1) {
    const def = CORE_TOOL_DEFINITIONS.find((t) => t.name === call.name);
    return {
      callId: call.callId,
      name: call.name,
      ok: false,
      output: `Invalid JSON arguments for ${call.name}: "${args.raw.slice(0, 120)}". Expected JSON object matching schema: ${JSON.stringify(def?.parameters ?? {})}`,
    };
  }
  const started = Date.now();
  try {
    let output: string;
    let diff: string | undefined;
    if (call.name === 'file.read') {
      const { target } = resolveWorkspacePath(ctx.workspaceRoot, String(args.path ?? ''), false, ctx.sandbox?.extraAllowedPaths);
      output = await readFile(target, 'utf8');
    } else if (call.name === 'file.write') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids file.write');
      const { realRoot, target } = resolveWorkspacePath(ctx.workspaceRoot, String(args.path ?? ''), true, ctx.sandbox?.extraAllowedPaths);
      await mkdir(dirname(target), { recursive: true });
      const previousContent = existsSync(target) ? await readFile(target, 'utf8').catch(() => '') : '';
      const nextContent = String(args.content ?? '');
      await writeFile(target, nextContent, 'utf8');
      const relPath = relative(realRoot, target);
      diff = buildLineDiff(previousContent, nextContent, relPath);
      output = `wrote ${relPath}`;
    } else if (call.name === 'file.edit') {
      if (ctx.sandbox?.mode === 'read-only') throw new Error('sandbox: read-only mode forbids file.edit');
      const { realRoot, target } = resolveWorkspacePath(ctx.workspaceRoot, String(args.path ?? ''), true, ctx.sandbox?.extraAllowedPaths);
      const current = await readFile(target, 'utf8');
      const needle = String(args.target ?? '');
      if (!current.includes(needle)) {
        const errOut = `target not found in ${args.path}`;
        const errSemantic = resolveToolSemantic({ name: call.name, arguments: args, output: errOut, ok: false });
        return { callId: call.callId, name: call.name, ok: false, output: errOut, semantic: errSemantic };
      }
      const nextContent = current.replace(needle, String(args.replacement ?? ''));
      await writeFile(target, nextContent, 'utf8');
      const relPath = relative(realRoot, target);
      diff = buildLineDiff(current, nextContent, relPath);
      output = `edited ${relPath}`;
    } else if (call.name === 'bash.exec') {
      const mode = ctx.sandbox?.mode ?? 'workspace-write';
      if (mode === 'read-only') throw new Error('sandbox: read-only mode forbids bash.exec');
      const command = String(args.command ?? '');
      const env = sanitizeEnv(ctx.sandbox);
      const realRoot = existsSync(ctx.workspaceRoot) ? realpathSync(ctx.workspaceRoot) : resolve(ctx.workspaceRoot);
      const useSeatbelt = mode === 'workspace-write' && process.platform === 'darwin' && existsSync('/usr/bin/sandbox-exec');
      const file = useSeatbelt ? '/usr/bin/sandbox-exec' : 'zsh';
      const execArgs = useSeatbelt
        ? ['-p', buildSeatbeltProfile(realRoot, ctx.sandbox?.network ?? false, ctx.sandbox?.extraAllowedPaths), 'zsh', '-lc', command]
        : ['-lc', command];
      const { stdout, stderr } = await runExecFile(file, execArgs, {
        cwd: realRoot,
        env,
        signal: ctx.signal,
        maxBuffer: 4 * 1024 * 1024,
      });
      output = [stdout, stderr].filter(Boolean).join('\n').trim() || '(no output)';
    } else if (call.name === 'code.search') {
      const { stdout } = await runExecFile('rg', ['--no-follow', '-n', '--max-count', '50', String(args.query ?? ''), '.'], {
        cwd: ctx.workspaceRoot,
        env: sanitizeEnv(ctx.sandbox),
        signal: ctx.signal,
        maxBuffer: 2 * 1024 * 1024,
      }).catch((err: { stdout?: string; code?: number }) => {
        if (err.code === 1) return { stdout: '(no matches)' };
        throw err;
      });
      output = stdout.trim() || '(no matches)';
    } else if (call.name === 'web.search') {
      const q = encodeURIComponent(String(args.query ?? ''));
      const res = await fetch(`https://api.duckduckgo.com/?q=${q}&format=json&no_html=1`, { signal: ctx.signal }).catch(() => undefined);
      if (res?.ok) {
        const body = (await res.json()) as { AbstractText?: string; Heading?: string };
        output = body.AbstractText || body.Heading || `search completed for: ${String(args.query ?? '')}`;
      } else {
        output = `web.search unavailable for: ${String(args.query ?? '')}`;
      }
    } else if (call.name === 'ask.user') {
      output = String(args.question ?? '请提供更多信息');
    } else {
      return { callId: call.callId, name: call.name, ok: false, output: `unknown tool: ${call.name}` };
    }
    const semantic = resolveToolSemantic({ name: call.name, arguments: args, output, ok: true, ...(diff ? { diff } : {}) });
    ctx.trace('tool.completed', { callId: call.callId, name: call.name, ok: true, durationMs: Date.now() - started });
    return { callId: call.callId, name: call.name, ok: true, output, semantic };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    const semantic = resolveToolSemantic({ name: call.name, arguments: args, output: message, ok: false });
    ctx.trace('tool.completed', { callId: call.callId, name: call.name, ok: false, error: message, durationMs: Date.now() - started });
    return { callId: call.callId, name: call.name, ok: false, output: message, semantic };
  }
}
