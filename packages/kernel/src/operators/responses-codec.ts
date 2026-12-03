import type { ModelEvent, ModelRequest, ModelUsage, ToolCall } from '../types.js';

function safeJsonParse(raw: string): Record<string, unknown> {
  try {
    const parsed = JSON.parse(raw);
    return typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : { raw };
  } catch {
    return { raw };
  }
}

export async function* responsesCodecOp(req: ModelRequest): AsyncGenerator<ModelEvent> {
  const url = `${req.endpoint.baseUrl.replace(/\/$/, '')}/v1/responses`;
  const headers: Record<string, string> = { 'content-type': 'application/json' };
  if (req.endpoint.apiKey) headers.authorization = `Bearer ${req.endpoint.apiKey}`;
  if (req.cacheKey) {
    headers['x-session-id'] = req.cacheKey;
    headers['x-routecodex-session-id'] = req.cacheKey;
  }

  const input: unknown[] = [];
  for (const m of req.messages) {
    if (m.role === 'tool') {
      input.push({ type: 'function_call_output', call_id: m.toolCallId ?? '', output: m.content });
    } else if (m.role === 'assistant' && m.toolCalls && m.toolCalls.length > 0) {
      if (m.content) input.push({ role: 'assistant', content: m.content });
      for (const c of m.toolCalls) {
        input.push({ type: 'function_call', call_id: c.callId, name: c.name, arguments: JSON.stringify(c.arguments) });
      }
    } else if (m.role === 'user' && m.images && m.images.length > 0) {
      const parts: unknown[] = [];
      if (m.content) parts.push({ type: 'input_text', text: m.content });
      for (const img of m.images) {
        if (img?.dataUrl) parts.push({ type: 'input_image', image_url: img.dataUrl });
      }
      input.push({ role: 'user', content: parts });
    } else {
      input.push({ role: m.role === 'system' ? 'developer' : m.role, content: m.content });
    }
  }

  const response = await fetch(url, {
    method: 'POST',
    headers,
    signal: req.signal,
    body: JSON.stringify({
      model: req.endpoint.model,
      stream: req.stream !== false,
      ...(req.cacheKey ? { prompt_cache_key: req.cacheKey } : {}),
      input,
      ...(req.tools && req.tools.length > 0
        ? {
            tools: req.tools.map((t) => ({
              type: 'function',
              name: t.name,
              description: t.description,
              parameters: t.parameters,
            })),
          }
        : {}),
    }),
  });

  if (!response.ok || !response.body) {
    yield {
      type: 'error',
      code: `provider.${response.status}`,
      message: `Responses HTTP ${response.status}`,
      retryable: response.status === 429 || response.status >= 500,
    };
    return;
  }

  let fullText = '';
  let hasDeltaText = false;
  const pendingArgs = new Map<string, { name: string; args: string }>();
  const toolCalls: ToolCall[] = [];

  if (response.headers.get('content-type')?.includes('application/json')) {
    const body = (await response.json()) as {
      output?: Record<string, unknown>[];
      usage?: {
        input_tokens?: number;
        output_tokens?: number;
        total_tokens?: number;
        input_tokens_details?: { cached_tokens?: number };
      };
    };
    for (const item of body.output ?? []) {
      if (item.type === 'message' && Array.isArray(item.content)) {
        for (const part of item.content as Record<string, unknown>[]) {
          if (part.type === 'output_text' && typeof part.text === 'string') {
            fullText += part.text;
            yield { type: 'text_delta', delta: part.text };
          }
        }
      } else if (item.type === 'function_call' && typeof item.call_id === 'string' && typeof item.name === 'string') {
        const call: ToolCall = {
          callId: item.call_id,
          name: item.name,
          arguments: safeJsonParse(typeof item.arguments === 'string' ? item.arguments : '{}'),
        };
        toolCalls.push(call);
        yield { type: 'tool_call', call };
      }
    }
    const u = body.usage;
    const jsonUsage: ModelUsage | undefined =
      u && (typeof u.input_tokens === 'number' || typeof u.output_tokens === 'number')
        ? {
            inputTokens: Number(u.input_tokens ?? 0),
            outputTokens: Number(u.output_tokens ?? 0),
            ...(typeof u.input_tokens_details?.cached_tokens === 'number'
              ? { cachedInputTokens: u.input_tokens_details.cached_tokens }
              : {}),
            ...(typeof u.total_tokens === 'number' ? { totalTokens: u.total_tokens } : {}),
          }
        : undefined;
    yield { type: 'completed', text: fullText, toolCalls, ...(jsonUsage ? { usage: jsonUsage } : {}) };
    return;
  }

  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let usage: ModelUsage | undefined;

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    const lines = buffer.split('\n');
    buffer = lines.pop() ?? '';
    for (const line of lines) {
      if (!line.startsWith('data:')) continue;
      const raw = line.slice(5).trim();
      if (!raw || raw === '[DONE]') continue;
      let evt: Record<string, unknown>;
      try {
        evt = JSON.parse(raw) as Record<string, unknown>;
      } catch {
        continue;
      }
      const kind = evt.type;
      if (kind === 'response.output_text.delta' && typeof evt.delta === 'string') {
        hasDeltaText = true;
        fullText += evt.delta;
        yield { type: 'text_delta', delta: evt.delta };
      } else if (kind === 'response.output_item.added') {
        const item = evt.item as Record<string, unknown> | undefined;
        if (item?.type === 'function_call' && typeof item.call_id === 'string' && typeof item.name === 'string') {
          pendingArgs.set(item.call_id, { name: item.name, args: '' });
        }
      } else if (kind === 'response.function_call_arguments.delta' && typeof evt.call_id === 'string' && typeof evt.delta === 'string') {
        const entry = pendingArgs.get(evt.call_id);
        if (entry) entry.args += evt.delta;
      } else if (kind === 'response.function_call_arguments.done' && typeof evt.call_id === 'string') {
        const entry = pendingArgs.get(evt.call_id);
        const call: ToolCall = {
          callId: evt.call_id,
          name: typeof evt.name === 'string' ? evt.name : (entry?.name ?? 'unknown'),
          arguments: safeJsonParse(typeof evt.arguments === 'string' ? evt.arguments : (entry?.args ?? '{}')),
        };
        toolCalls.push(call);
        yield { type: 'tool_call', call };
      } else if (kind === 'response.output_item.done') {
        const item = evt.item as Record<string, unknown> | undefined;
        if (!hasDeltaText && item?.type === 'message' && Array.isArray(item.content)) {
          for (const part of item.content as Record<string, unknown>[]) {
            if (part.type === 'output_text' && typeof part.text === 'string') {
              fullText += part.text;
              yield { type: 'text_delta', delta: part.text };
            }
          }
        } else if (item?.type === 'function_call' && typeof item.call_id === 'string' && typeof item.name === 'string') {
          if (!toolCalls.some((c) => c.callId === item.call_id)) {
            const call: ToolCall = {
              callId: item.call_id,
              name: item.name,
              arguments: safeJsonParse(typeof item.arguments === 'string' ? item.arguments : '{}'),
            };
            toolCalls.push(call);
            yield { type: 'tool_call', call };
          }
        }
      } else if (kind === 'response.completed') {
        const resp = evt.response as { output?: Record<string, unknown>[]; usage?: Record<string, unknown> } | undefined;
        if (resp?.usage && typeof resp.usage === 'object') {
          const u = resp.usage;
          const details = u.input_tokens_details as Record<string, unknown> | undefined;
          usage = {
            ...(typeof u.input_tokens === 'number' ? { inputTokens: u.input_tokens } : {}),
            ...(typeof u.output_tokens === 'number' ? { outputTokens: u.output_tokens } : {}),
            ...(typeof u.total_tokens === 'number' ? { totalTokens: u.total_tokens } : {}),
            ...(typeof details?.cached_tokens === 'number' ? { cachedInputTokens: details.cached_tokens } : {}),
          };
        }
        if (Array.isArray(resp?.output) && !fullText && toolCalls.length === 0) {
          for (const item of resp.output) {
            if (item.type === 'message' && Array.isArray(item.content)) {
              for (const part of item.content as Record<string, unknown>[]) {
                if (part.type === 'output_text' && typeof part.text === 'string') {
                  fullText += part.text;
                  yield { type: 'text_delta', delta: part.text };
                }
              }
            } else if (item.type === 'function_call' && typeof item.call_id === 'string' && typeof item.name === 'string') {
              const call: ToolCall = {
                callId: item.call_id,
                name: item.name,
                arguments: safeJsonParse(typeof item.arguments === 'string' ? item.arguments : '{}'),
              };
              toolCalls.push(call);
              yield { type: 'tool_call', call };
            }
          }
        }
      } else if (kind === 'error') {
        yield {
          type: 'error',
          code: 'provider.stream_error',
          message: String(evt.message ?? 'Responses stream error'),
          retryable: true,
        };
        return;
      }
    }
  }

  yield { type: 'completed', text: fullText, toolCalls, ...(usage ? { usage } : {}) };
}
