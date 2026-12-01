import { execFile } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, relative, resolve } from 'node:path';
import type { OperatorContext, ToolCall, ToolDefinition, ToolResult } from '../types.js';

function runExecFile(
  file: string,
  args: readonly string[],
  options: { cwd: string; signal: AbortSignal; maxBuffer: number },
): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolvePromise, reject) => {
    execFile(file, args, options, (err, result) => {
      if (err) reject(err);
      else resolvePromise(result);
    });
  });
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
    description: 'Finish the current live turn with a compressed checkpoint and optional rollback directive.',
    parameters: {
      type: 'object',
      properties: {
        summary: { type: 'string' },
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

function resolveWorkspacePath(workspaceRoot: string, rawPath: string): string {
  const full = resolve(workspaceRoot, rawPath);
  const rel = relative(workspaceRoot, full);
  if (rel.startsWith('..') || resolve(workspaceRoot, rel) !== full) {
    throw new Error(`path escapes workspace: ${rawPath}`);
  }
  return full;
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
    if (call.name === 'file.read') {
      const target = resolveWorkspacePath(ctx.workspaceRoot, String(args.path ?? ''));
      output = await readFile(target, 'utf8');
    } else if (call.name === 'file.write') {
      const target = resolveWorkspacePath(ctx.workspaceRoot, String(args.path ?? ''));
      await mkdir(dirname(target), { recursive: true });
      await writeFile(target, String(args.content ?? ''), 'utf8');
      output = `wrote ${relative(ctx.workspaceRoot, target)}`;
    } else if (call.name === 'file.edit') {
      const target = resolveWorkspacePath(ctx.workspaceRoot, String(args.path ?? ''));
      const current = await readFile(target, 'utf8');
      const needle = String(args.target ?? '');
      if (!current.includes(needle)) {
        return { callId: call.callId, name: call.name, ok: false, output: `target not found in ${args.path}` };
      }
      await writeFile(target, current.replace(needle, String(args.replacement ?? '')), 'utf8');
      output = `edited ${relative(ctx.workspaceRoot, target)}`;
    } else if (call.name === 'bash.exec') {
      const { stdout, stderr } = await runExecFile('zsh', ['-lc', String(args.command ?? '')], {
        cwd: ctx.workspaceRoot,
        signal: ctx.signal,
        maxBuffer: 4 * 1024 * 1024,
      });
      output = [stdout, stderr].filter(Boolean).join('\n').trim() || '(no output)';
    } else if (call.name === 'code.search') {
      const { stdout } = await runExecFile('rg', ['-n', '--max-count', '50', String(args.query ?? ''), '.'], {
        cwd: ctx.workspaceRoot,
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
    ctx.trace('tool.completed', { callId: call.callId, name: call.name, ok: true, durationMs: Date.now() - started });
    return { callId: call.callId, name: call.name, ok: true, output };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    ctx.trace('tool.completed', { callId: call.callId, name: call.name, ok: false, error: message, durationMs: Date.now() - started });
    return { callId: call.callId, name: call.name, ok: false, output: message };
  }
}
