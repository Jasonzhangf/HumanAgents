import type { ModelEvent, ModelRequest, ToolCall } from '../types.js';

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

export async function* anthropicCodecOp(req: ModelRequest): AsyncGenerator<ModelEvent> {
  const url = `${req.endpoint.baseUrl.replace(/\/$/, '')}/v1/messages`;
  const headers: Record<string, string> = {
    'content-type': 'application/json',
    'anthropic-version': '2023-06-01',
  };
  if (req.endpoint.apiKey) headers['x-api-key'] = req.endpoint.apiKey;

  const systemParts = req.messages.filter((m) => m.role === 'system').map((m) => m.content).join('\n\n');
  const messages = req.messages
    .filter((m) => m.role !== 'system')
    .map((m) => {
      if (m.role === 'tool') {
        return { role: 'user', content: [{ type: 'tool_result', tool_use_id: m.toolCallId ?? '', content: m.content }] };
      }
      if (m.role === 'assistant' && m.toolCalls && m.toolCalls.length > 0) {
        const blocks: unknown[] = [];
        if (m.content) blocks.push({ type: 'text', text: m.content });
        for (const c of m.toolCalls) {
          blocks.push({ type: 'tool_use', id: c.callId, name: c.name, input: c.arguments });
        }
        return { role: 'assistant', content: blocks };
      }
      return { role: m.role, content: m.content };
    });

  const response = await fetch(url, {
    method: 'POST',
    headers,
    signal: req.signal,
    body: JSON.stringify({
      model: req.endpoint.model,
      max_tokens: 4096,
      stream: true,
      ...(systemParts ? { system: systemParts } : {}),
      messages,
      ...(req.tools && req.tools.length > 0
        ? {
            tools: req.tools.map((t) => ({
              name: t.name,
              description: t.description,
              input_schema: t.parameters,
            })),
          }
        : {}),
    }),
  });

  if (!response.ok || !response.body) {
    yield {
      type: 'error',
      code: `provider.${response.status}`,
      message: `Anthropic HTTP ${response.status}`,
      retryable: response.status === 429 || response.status >= 500,
    };
    return;
  }

  let fullText = '';
  const blocks = new Map<number, { callId: string; name: string; args: string }>();
  const toolCalls: ToolCall[] = [];
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';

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
      if (kind === 'content_block_start') {
        const idx = typeof evt.index === 'number' ? evt.index : -1;
        const block = evt.content_block as Record<string, unknown> | undefined;
        if (block?.type === 'tool_use' && typeof block.id === 'string' && typeof block.name === 'string') {
          blocks.set(idx, { callId: block.id, name: block.name, args: '' });
        }
      } else if (kind === 'content_block_delta') {
        const idx = typeof evt.index === 'number' ? evt.index : -1;
        const delta = evt.delta as Record<string, unknown> | undefined;
        if (delta?.type === 'text_delta' && typeof delta.text === 'string') {
          fullText += delta.text;
          yield { type: 'text_delta', delta: delta.text };
        } else if (delta?.type === 'input_json_delta' && typeof delta.partial_json === 'string') {
          const b = blocks.get(idx);
          if (b) b.args += delta.partial_json;
        }
      } else if (kind === 'content_block_stop') {
        const idx = typeof evt.index === 'number' ? evt.index : -1;
        const b = blocks.get(idx);
        if (b) {
          const call: ToolCall = { callId: b.callId, name: b.name, arguments: safeJsonParse(b.args || '{}') };
          toolCalls.push(call);
          yield { type: 'tool_call', call };
          blocks.delete(idx);
        }
      } else if (kind === 'error') {
        yield {
          type: 'error',
          code: 'provider.stream_error',
          message: String((evt.error as { message?: string } | undefined)?.message ?? 'Anthropic stream error'),
          retryable: true,
        };
        return;
      }
    }
  }

  yield { type: 'completed', text: fullText, toolCalls };
}
