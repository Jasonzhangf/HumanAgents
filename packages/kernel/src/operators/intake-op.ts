import type { ModelEndpointConfig, ModelEvent, ModelRequest } from '../types.js';
import { anthropicCodecOp } from './anthropic-codec.js';
import { responsesCodecOp } from './responses-codec.js';

export type ExplicitIntakeDecision =
  | { readonly kind: 'answer'; readonly answer: string }
  | { readonly kind: 'dispatch'; readonly title: string; readonly directive: string; readonly targetAgentKey?: string }
  | {
      readonly kind: 'route_task';
      readonly taskId: string;
      readonly action: 'append' | 'steer';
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

const INTAKE_SYSTEM_PROMPT = [
  'You are the Explicit Agent of HumanAgent running on the shared Skeleton+Operators runtime.',
  'You and the project Implicit Agent possess the full toolset (shell, file.read, file.write, file.edit, code.search, web.search, task.*, comm.*, board.read). NEVER answer that you lack shell/git/file tools.',
  'Decide how to handle the user input and reply with JSON ONLY (no markdown fences):',
  '- If the input is a follow-up, modification, or steering instruction for an existing managed task -> MUST be: {"kind":"route_task","taskId":"<existing taskId>","action":"append"|"steer","directive":"clear continuation directive"}',
  '- If the input asks to create/write/read/edit/delete files, run commands, use tools, or do new coding/research work -> MUST be: {"kind":"dispatch","title":"short title","directive":"clear execution directive"}',
  '- If the input is purely a general knowledge, math, greeting, or explanation question with NO workspace/tool action -> MUST be: {"kind":"answer","answer":"<plain text answer>"}',
  '- If required info is missing before execution -> {"kind":"relay","question":"...","options":[{"id":"opt1","label":"..."}]}',
].join('\n');

export async function intakeOp(input: {
  readonly text: string;
  readonly endpoint: ModelEndpointConfig;
  readonly systemPrompt?: string;
  readonly historyMessages?: readonly { readonly role: 'user' | 'assistant'; readonly content: string }[];
  readonly managedTasks?: readonly ManagedTaskSummary[];
  readonly availableTargets?: readonly { readonly projectName: string; readonly cwd: string; readonly implicitKey: string }[];
  readonly signal?: AbortSignal;
  readonly modelStreamer?: (req: ModelRequest) => AsyncGenerator<ModelEvent>;
}): Promise<ExplicitIntakeDecision> {
  const managedLines = (input.managedTasks ?? []).slice(0, 12).map(
    (t) => `- ${t.taskId} [${t.status}${t.stage ? `/${t.stage}` : ''}] owner=${t.currentOwner ?? 'none'}: ${t.title}${t.summary ? ` (${t.summary.slice(0, 80)})` : ''}`,
  );
  const targetLines = (input.availableTargets ?? []).map(
    (tg) => `- ${tg.implicitKey} (project=${tg.projectName}, cwd=${tg.cwd})`,
  );
  const extraSections = [
    managedLines.length > 0 ? `Managed Tasks Catalog:\n${managedLines.join('\n')}` : '',
    targetLines.length > 0 ? `Available Implicit Executors:\n${targetLines.join('\n')}` : '',
  ].filter(Boolean);
  const sysContent = extraSections.length > 0
    ? `${input.systemPrompt ?? INTAKE_SYSTEM_PROMPT}\n\n${extraSections.join('\n\n')}`
    : (input.systemPrompt ?? INTAKE_SYSTEM_PROMPT);
  const req: ModelRequest = {
    endpoint: input.endpoint,
    messages: [
      { role: 'system', content: sysContent },
      ...(input.historyMessages ?? []),
      { role: 'user', content: input.text },
    ],
    stream: false,
    signal: input.signal,
  };
  const stream = input.modelStreamer
    ? input.modelStreamer(req)
    : input.endpoint.protocol === 'anthropic'
      ? anthropicCodecOp(req)
      : responsesCodecOp(req);

  let raw = '';
  for await (const evt of stream) {
    if (evt.type === 'text_delta') raw += evt.delta;
    else if (evt.type === 'completed' && !raw && evt.text) raw = evt.text;
    else if (evt.type === 'error') throw new Error(evt.message);
  }

  const trimmed = raw.trim();
  const parsed = extractFirstJsonObject(trimmed);
  if (parsed) {
    if (parsed.kind === 'answer' && typeof parsed.answer === 'string') {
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
    if (parsed.kind === 'route_task' && typeof parsed.taskId === 'string' && parsed.taskId.trim()) {
      return {
        kind: 'route_task',
        taskId: parsed.taskId.trim(),
        action: parsed.action === 'steer' ? 'steer' : 'append',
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
  if (trimmed.length > 0 && (input.text.includes('?') || input.text.includes('？'))) {
    return { kind: 'answer', answer: trimmed };
  }
  return { kind: 'dispatch', title: input.text.trim().slice(0, 60) || 'Task', directive: input.text.trim() };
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
