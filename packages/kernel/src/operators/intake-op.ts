import type { ImageAttachment, ModelEndpointConfig, ModelEvent, ModelRequest, ModelUsage } from '../types.js';
import { anthropicCodecOp } from './anthropic-codec.js';
import { responsesCodecOp } from './responses-codec.js';

export type ExplicitIntakeDecision =
  | { readonly kind: 'answer'; readonly answer: string }
  | {
      readonly kind: 'route_project';
      readonly projectId: string;
      readonly directive: string;
      readonly reason?: string;
    }
  | { readonly kind: 'dispatch'; readonly title: string; readonly directive: string; readonly targetAgentKey?: string }
  | {
      readonly kind: 'route_task';
      readonly taskId: string;
      readonly action: 'append' | 'steer' | 'revive';
      readonly directive: string;
    }
  | {
      readonly kind: 'relay';
      readonly question: string;
      readonly options?: readonly { readonly id: string; readonly label: string; readonly description?: string }[];
    };

export interface ManagedTaskSummary {
  readonly taskId: string;
  readonly title: string;
  readonly status: string;
  readonly stage?: string;
  readonly currentOwner?: string;
  readonly summary?: string;
}

export interface AvailableProjectSummary {
  readonly projectId: string;
  readonly projectName: string;
  readonly cwd: string;
  readonly explicitKey: string;
}

const INTAKE_SYSTEM_PROMPT = [
  'You are an Explicit Orchestrator (Request & Response Router) of HumanAgent running on the shared Skeleton+Operators runtime.',
  'You and project Implicit Agents possess the full toolset (shell, file.read, file.write, file.edit, code.search, web.search, task.*, comm.*, board.read). NEVER answer that you lack shell/git/file tools.',
  'Follow the strict two-tier routing hierarchy and reply with JSON ONLY (no markdown fences):',
  '1. [Tier 1 — Project/CWD Routing]: If Available Projects lists an existing project/CWD that this request belongs to -> MUST return: {"kind":"route_project","projectId":"<projectId>","directive":"<clear request>","reason":"why this project/CWD matches"}',
  '2. [Tier 2a — Live Session Routing in current CWD]: If the request relates to an active Live Task in this CWD -> MUST return: {"kind":"route_task","taskId":"<liveTaskId>","action":"append"|"steer","directive":"clear continuation directive"}',
  '3. [Tier 2b — Historical Session Revival in current CWD]: If no Live Task matches, check Recent Historical Sessions in this CWD; if a prior session is clearly relevant -> MUST return: {"kind":"route_task","taskId":"<historicalTaskId>","action":"revive","directive":"clear continuation directive"}',
  '4. [Tier 2c — New Implicit Task]: If unrelated to any live or historical session and asks for workspace/coding/research/tool work -> MUST return: {"kind":"dispatch","title":"short title","directive":"clear execution directive"}',
  '5. [Direct Q&A]: If purely a general knowledge, math, greeting, or explanation question with NO workspace/tool action -> MUST return: {"kind":"answer","answer":"<plain text answer>"}',
  '6. [Clarify]: If required info is missing before routing/execution -> {"kind":"relay","question":"...","options":[{"id":"opt1","label":"..."}]}',
].join('\n');

export async function intakeOp(input: {
  readonly text: string;
  readonly images?: readonly ImageAttachment[];
  readonly cacheKey?: string;
  readonly endpoint: ModelEndpointConfig;
  readonly systemPrompt?: string;
  readonly currentContext?: {
    readonly agentKey?: string;
    readonly role?: string;
    readonly projectId?: string;
    readonly projectName?: string;
    readonly cwd?: string;
    readonly localAgentsMd?: string;
  };
  readonly historyMessages?: readonly { readonly role: 'user' | 'assistant'; readonly content: string }[];
  readonly managedTasks?: readonly ManagedTaskSummary[];
  readonly historicalTasks?: readonly ManagedTaskSummary[];
  readonly availableProjects?: readonly AvailableProjectSummary[];
  readonly availableTargets?: readonly { readonly projectName: string; readonly cwd: string; readonly implicitKey: string }[];
  readonly signal?: AbortSignal;
  readonly modelStreamer?: (req: ModelRequest) => AsyncGenerator<ModelEvent>;
  readonly onMeta?: (meta: { readonly systemPrompt: string; readonly usage?: ModelUsage; readonly cacheHitRate: number | null }) => void;
}): Promise<ExplicitIntakeDecision> {
  const curCtxBlock = input.currentContext
    ? [
        'Current Agent & Project Context (YOUR active identity — NEVER confuse yourself with another project):',
        `- agentKey: ${input.currentContext.agentKey ?? 'unknown'} (role=${input.currentContext.role ?? 'explicit'})`,
        `- currentProject: ${input.currentContext.projectName ?? '全局控制台'} (projectId=${input.currentContext.projectId ?? 'gp-mvp'})`,
        `- currentCwd: ${input.currentContext.cwd ?? '(none)'}`,
        ...(input.currentContext.localAgentsMd
          ? [`- local AGENTS.md (${input.currentContext.cwd}/AGENTS.md):\n${input.currentContext.localAgentsMd.slice(0, 2000)}`]
          : []),
      ].join('\n')
    : '';
  const projectLines = (input.availableProjects ?? []).map(
    (p) => `- projectId=${p.projectId} name=${p.projectName} cwd=${p.cwd} explicitOwner=${p.explicitKey}`,
  );
  const managedLines = (input.managedTasks ?? []).slice(0, 12).map(
    (t) => `- ${t.taskId} [${t.status}${t.stage ? `/${t.stage}` : ''}] owner=${t.currentOwner ?? 'none'}: ${t.title}${t.summary ? ` (${t.summary.slice(0, 80)})` : ''}`,
  );
  const historicalLines = (input.historicalTasks ?? []).slice(0, 10).map(
    (t) => `- ${t.taskId} [historical/${t.status}]: ${t.title}${t.summary ? ` (${t.summary.slice(0, 100)})` : ''}`,
  );
  const targetLines = (input.availableTargets ?? []).map(
    (tg) => `- ${tg.implicitKey} (project=${tg.projectName}, cwd=${tg.cwd})`,
  );
  const extraSections = [
    curCtxBlock,
    projectLines.length > 0
      ? `Other Registered Projects (ONLY return route_project if the user explicitly refers to one of these OTHER projects — do NOT confuse them with your Current Project):\n${projectLines.join('\n')}`
      : '',
    `Live Tasks in Current CWD (check before historical):\n${managedLines.length > 0 ? managedLines.join('\n') : '(none)'}`,
    `Recent Historical Sessions in Current CWD (revive if relevant):\n${historicalLines.length > 0 ? historicalLines.join('\n') : '(none)'}`,
    targetLines.length > 0 ? `Available Implicit Executors:\n${targetLines.join('\n')}` : '',
    'STRICT ROUTING GUARD: NEVER invent, guess, or recall a taskId or projectId from memory. You may ONLY return kind="route_task" with a taskId listed verbatim above, or kind="route_project" with a projectId listed verbatim above. If no listed task matches and the user asks to perform work in the current project/CWD (including reading local task.md/workspace files), return kind="dispatch".',
  ].filter(Boolean);
  const sysContent = extraSections.length > 0
    ? `${input.systemPrompt ?? INTAKE_SYSTEM_PROMPT}\n\n${extraSections.join('\n\n')}`
    : (input.systemPrompt ?? INTAKE_SYSTEM_PROMPT);
  const req: ModelRequest = {
    endpoint: input.endpoint,
    messages: [
      { role: 'system', content: sysContent },
      ...(input.historyMessages ?? []),
      { role: 'user', content: input.text, ...(input.images?.length ? { images: input.images } : {}) },
    ],
    stream: false,
    ...(input.cacheKey ? { cacheKey: input.cacheKey } : {}),
    signal: input.signal,
  };
  const stream = input.modelStreamer
    ? input.modelStreamer(req)
    : input.endpoint.protocol === 'anthropic'
      ? anthropicCodecOp(req)
      : responsesCodecOp(req);

  let raw = '';
  let usage: ModelUsage | undefined;
  for await (const evt of stream) {
    if (evt.type === 'text_delta') raw += evt.delta;
    else if (evt.type === 'completed') {
      if (!raw && evt.text) raw = evt.text;
      if (evt.usage) usage = evt.usage;
    } else if (evt.type === 'error') throw new Error(evt.message);
  }
  const cacheHitRate =
    usage && typeof usage.inputTokens === 'number' && usage.inputTokens > 0 && typeof usage.cachedInputTokens === 'number'
      ? Number(((usage.cachedInputTokens / usage.inputTokens) * 100).toFixed(1))
      : null;
  input.onMeta?.({ systemPrompt: sysContent, usage, cacheHitRate });

  const trimmed = raw.trim();
  const parsed = extractFirstJsonObject(trimmed);
  if (parsed) {
    if (parsed.kind === 'answer' && typeof parsed.answer === 'string') {
      if (looksLikePseudoToolCall(parsed.answer)) {
        return { kind: 'dispatch', title: input.text.trim().slice(0, 60) || 'Task', directive: input.text.trim() };
      }
      return { kind: 'answer', answer: parsed.answer };
    }
    if (parsed.kind === 'relay' && typeof parsed.question === 'string') {
      const options = Array.isArray(parsed.options)
        ? parsed.options
            .filter((o): o is Record<string, unknown> => typeof o === 'object' && o !== null && typeof (o as { label?: unknown }).label === 'string')
            .map((o, idx) => ({
              id: typeof o.id === 'string' && o.id ? o.id : `opt-${idx + 1}`,
              label: String(o.label),
              ...(typeof o.description === 'string' ? { description: o.description } : {}),
            }))
        : undefined;
      return { kind: 'relay', question: parsed.question, ...(options && options.length > 0 ? { options } : {}) };
    }
    if (parsed.kind === 'route_project' && typeof parsed.projectId === 'string' && parsed.projectId.trim()) {
      return {
        kind: 'route_project',
        projectId: parsed.projectId.trim(),
        directive: typeof parsed.directive === 'string' && parsed.directive.trim() ? parsed.directive.trim() : input.text.trim(),
        ...(typeof parsed.reason === 'string' && parsed.reason.trim() ? { reason: parsed.reason.trim() } : {}),
      };
    }
    if ((parsed.kind === 'route_task' || parsed.kind === 'revive_task') && typeof parsed.taskId === 'string' && parsed.taskId.trim()) {
      const action = parsed.kind === 'revive_task' || parsed.action === 'revive'
        ? 'revive'
        : parsed.action === 'steer'
          ? 'steer'
          : 'append';
      return {
        kind: 'route_task',
        taskId: parsed.taskId.trim(),
        action,
        directive: typeof parsed.directive === 'string' && parsed.directive.trim() ? parsed.directive.trim() : input.text.trim(),
      };
    }
    if (parsed.kind === 'dispatch' && typeof parsed.directive === 'string') {
      return {
        kind: 'dispatch',
        title: typeof parsed.title === 'string' && parsed.title.trim() ? parsed.title.trim() : input.text.slice(0, 60),
        directive: parsed.directive,
        ...(typeof parsed.targetAgentKey === 'string' && parsed.targetAgentKey.trim()
          ? { targetAgentKey: parsed.targetAgentKey.trim() }
          : {}),
      };
    }
  }
  if (trimmed.length > 0 && !looksLikePseudoToolCall(trimmed) && (input.text.includes('?') || input.text.includes('？'))) {
    return { kind: 'answer', answer: trimmed };
  }
  return { kind: 'dispatch', title: input.text.trim().slice(0, 60) || 'Task', directive: input.text.trim() };
}

export function looksLikePseudoToolCall(text: string): boolean {
  return /<tool_call>|<\/tool_call>|<function_call>|\bas\s+\$r\s*\{|\b(?:file\.read|file\.write|file\.edit|code\.search|code\.query|code\.symbols|code\.calls|scope\.status|board\.read|shell)\s*\(/i.test(
    text,
  );
}

export function extractFirstJsonObject(text: string): Record<string, unknown> | undefined {
  let start = text.indexOf('{');
  while (start >= 0) {
    let depth = 0;
    let inString = false;
    let escaped = false;
    for (let i = start; i < text.length; i++) {
      const ch = text[i];
      if (escaped) {
        escaped = false;
        continue;
      }
      if (ch === '\\') {
        escaped = true;
        continue;
      }
      if (ch === '"') {
        inString = !inString;
        continue;
      }
      if (inString) continue;
      if (ch === '{') depth += 1;
      else if (ch === '}') {
        depth -= 1;
        if (depth === 0) {
          try {
            const parsed = JSON.parse(text.slice(start, i + 1));
            if (typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)) {
              return parsed as Record<string, unknown>;
            }
          } catch {
            break;
          }
        }
      }
    }
    start = text.indexOf('{', start + 1);
  }
  return undefined;
}
