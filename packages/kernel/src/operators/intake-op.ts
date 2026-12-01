import type { ModelEndpointConfig, ModelEvent, ModelRequest } from '../types.js';
import { anthropicCodecOp } from './anthropic-codec.js';
import { responsesCodecOp } from './responses-codec.js';

export type ExplicitIntakeDecision =
  | { readonly kind: 'answer'; readonly answer: string }
  | { readonly kind: 'dispatch'; readonly title: string; readonly directive: string }
  | { readonly kind: 'relay'; readonly question: string };

const INTAKE_SYSTEM_PROMPT = [
  'You are the Explicit Brain of HumanAgent.',
  'Decide how to handle the user input and reply with JSON ONLY:',
  '- Simple question or greeting: {"kind":"answer","answer":"..."}',
  '- Missing required info before execution: {"kind":"relay","question":"..."}',
  '- Actionable work or coding/research task: {"kind":"dispatch","title":"short title","directive":"clear execution directive"}',
].join('\n');

export async function intakeOp(input: {
  readonly text: string;
  readonly endpoint: ModelEndpointConfig;
  readonly signal?: AbortSignal;
  readonly modelStreamer?: (req: ModelRequest) => AsyncGenerator<ModelEvent>;
}): Promise<ExplicitIntakeDecision> {
  const req: ModelRequest = {
    endpoint: input.endpoint,
    messages: [
      { role: 'system', content: INTAKE_SYSTEM_PROMPT },
      { role: 'user', content: input.text },
    ],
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
  const jsonStart = trimmed.indexOf('{');
  const jsonEnd = trimmed.lastIndexOf('}');
  if (jsonStart >= 0 && jsonEnd > jsonStart) {
    try {
      const parsed = JSON.parse(trimmed.slice(jsonStart, jsonEnd + 1)) as Record<string, unknown>;
      if (parsed.kind === 'answer' && typeof parsed.answer === 'string') {
        return { kind: 'answer', answer: parsed.answer };
      }
      if (parsed.kind === 'relay' && typeof parsed.question === 'string') {
        return { kind: 'relay', question: parsed.question };
      }
      if (parsed.kind === 'dispatch' && typeof parsed.directive === 'string') {
        return {
          kind: 'dispatch',
          title: typeof parsed.title === 'string' && parsed.title.trim() ? parsed.title.trim() : input.text.slice(0, 60),
          directive: parsed.directive,
        };
      }
    } catch {
      // Tolerant fallback: treat non-JSON response as a direct answer or dispatch.
    }
  }
  if (trimmed.length > 0 && input.text.trim().endsWith('?')) {
    return { kind: 'answer', answer: trimmed };
  }
  return { kind: 'dispatch', title: input.text.trim().slice(0, 60) || 'Task', directive: input.text.trim() };
}
