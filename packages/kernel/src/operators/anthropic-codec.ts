import type { ModelEvent, ModelRequest, ModelUsage, ToolCall } from '../types.js';

interface AnthropicContentBlock {
  readonly type: string;
  readonly [key: string]: unknown;
}

interface AnthropicTurnMessage {
  readonly role: 'user' | 'assistant';
  readonly content: string | AnthropicContentBlock[];
}

export async function* anthropicCodecOp(req: ModelRequest): AsyncGenerator<ModelEvent> {
  const url = `${req.endpoint.baseUrl.replace(/\/$/, '')}/v1/messages`;
  const headers: Record<string, string> = {
    'content-type': 'application/json',
    'anthropic-version': '2023-06-01',
  };
  if (req.endpoint.apiKey) headers['x-api-key'] = req.endpoint.apiKey;

  const systemText = req.messages
    .filter((m) => m.role === 'system')
    .map((m) => m.content)
    .join('\n\n');

  // Merge consecutive tool results into a single user message content array
  // to strictly satisfy Anthropic's alternating user/assistant turn invariant.
  const nonSystem: AnthropicTurnMessage[] = [];
  for (const m of req.messages) {
    if (m.role === 'system') continue;
    if (m.role === 'tool') {
      const toolBlock: AnthropicContentBlock = {
        type: 'tool_result',
        tool_use_id: m.toolCallId ?? 'tool',
        content: m.content,
      };
      const prev = nonSystem.at(-1);
      if (prev && prev.role === 'user' && Array.isArray(prev.content) && prev.content.every((b) => b.type === 'tool_result')) {
        prev.content.push(toolBlock);
      } else {
        nonSystem.push({ role: 'user', content: [toolBlock] });
      }
      continue;
    }
    if (m.role === 'assistant' && m.toolCalls && m.toolCalls.length > 0) {
      const blocks: AnthropicContentBlock[] = [];
      if (m.content) blocks.push({ type: 'text', text: m.content });
      for (const tc of m.toolCalls) {
        blocks.push({ type: 'tool_use', id: tc.callId, name: tc.name, input: tc.arguments });
      }
      nonSystem.push({ role: 'assistant', content: blocks });
      continue;
    }
    if (m.role === 'user' && m.images && m.images.length > 0) {
      const blocks: AnthropicContentBlock[] = [];
      for (const img of m.images) {
        if (!img?.dataUrl) continue;
        const commaIdx = img.dataUrl.indexOf(',');
        const base64 = commaIdx >= 0 ? img.dataUrl.slice(commaIdx + 1) : img.dataUrl;
        blocks.push({
          type: 'image',
          source: { type: 'base64', media_type: img.mimeType || 'image/png', data: base64 },
        });
      }
      if (m.content) blocks.push({ type: 'text', text: m.content });
      nonSystem.push({ role: 'user', content: blocks });
      continue;
    }
    nonSystem.push({
      role: m.role === 'assistant' ? 'assistant' : 'user',
      content: m.content,
    });
  }

  const body: Record<string, unknown> = {
    model: req.endpoint.model,
    max_tokens: 4096,
    stream: req.stream ?? true,
    messages: nonSystem,
  };
  if (systemText) {
    body.system = [{ type: 'text', text: systemText, cache_control: { type: 'ephemeral' } }];
  }
  if (req.tools && req.tools.length > 0) {
    body.tools = req.tools.map((t, idx) => ({
      name: t.name,
      description: t.description,
      input_schema: t.parameters,
      ...(idx === req.tools!.length - 1 ? { cache_control: { type: 'ephemeral' } } : {}),
    }));
  }

  let res: Response;
  try {
    res = await fetch(url, {
      method: 'POST',
      headers,
      body: JSON.stringify(body),
      signal: req.signal,
    });
  } catch (err) {
    const aborted = req.signal?.aborted === true;
    yield {
      type: 'error',
      code: aborted ? 'abort' : 'provider.network',
      message: err instanceof Error ? err.message : String(err),
      retryable: !aborted,
    };
    return;
  }

  if (!res.ok || !res.body) {
    const errBody = await res.text().catch(() => '');
    yield {
      type: 'error',
      code: `provider.${res.status}`,
      message: errBody || `HTTP ${res.status}`,
      retryable: res.status === 429 || res.status >= 500,
    };
    return;
  }

  const contentType = res.headers.get('content-type') ?? '';
  if (!contentType.includes('text/event-stream')) {
    const data = (await res.json()) as { content?: Array<Record<string, unknown>> };
    let fullText = '';
    const calls: ToolCall[] = [];
    for (const block of data.content ?? []) {
      if (block.type === 'text' && typeof block.text === 'string') {
        fullText += block.text;
        yield { type: 'text_delta', delta: block.text };
      } else if (block.type === 'tool_use') {
        const call: ToolCall = {
          callId: String(block.id ?? 'call'),
          name: String(block.name ?? ''),
          arguments: (block.input as Record<string, unknown>) ?? {},
        };
        calls.push(call);
        yield { type: 'tool_call', call };
      }
    }
    yield { type: 'completed', text: fullText, toolCalls: calls };
    return;
  }

  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let fullText = '';
  const calls: ToolCall[] = [];
  const activeToolBlocks = new Map<number, { id: string; name: string; jsonBuf: string }>();
  let usage: ModelUsage | undefined;

  while (true) {
    const { value, done } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    const lines = buffer.split('\n');
    buffer = lines.pop() ?? '';
    for (const rawLine of lines) {
      const line = rawLine.trim();
      if (!line.startsWith('data:')) continue;
      const payload = line.slice(5).trim();
      if (!payload || payload === '[DONE]') continue;
      let parsed: Record<string, unknown>;
      try {
        parsed = JSON.parse(payload) as Record<string, unknown>;
      } catch {
        continue;
      }
      const type = parsed.type;
      if (type === 'message_start') {
        const msg = parsed.message as { usage?: Record<string, unknown> } | undefined;
        const u = msg?.usage;
        if (u && typeof u === 'object') {
          usage = {
            ...(typeof u.input_tokens === 'number' ? { inputTokens: u.input_tokens } : {}),
            ...(typeof u.output_tokens === 'number' ? { outputTokens: u.output_tokens } : {}),
            ...(typeof u.cache_read_input_tokens === 'number' ? { cachedInputTokens: u.cache_read_input_tokens } : {}),
          };
        }
      } else if (type === 'message_delta') {
        const u = parsed.usage as Record<string, unknown> | undefined;
        if (u && typeof u === 'object') {
          usage = {
            ...(usage ?? {}),
            ...(typeof u.input_tokens === 'number' ? { inputTokens: u.input_tokens } : {}),
            ...(typeof u.output_tokens === 'number' ? { outputTokens: u.output_tokens } : {}),
            ...(typeof u.cache_read_input_tokens === 'number' ? { cachedInputTokens: u.cache_read_input_tokens } : {}),
          };
        }
      } else if (type === 'content_block_start') {
        const idx = Number(parsed.index ?? 0);
        const block = parsed.content_block as Record<string, unknown> | undefined;
        if (block?.type === 'tool_use') {
          activeToolBlocks.set(idx, {
            id: String(block.id ?? `call_${idx}`),
            name: String(block.name ?? ''),
            jsonBuf: '',
          });
        }
      } else if (type === 'content_block_delta') {
        const idx = Number(parsed.index ?? 0);
        const delta = parsed.delta as Record<string, unknown> | undefined;
        if (delta?.type === 'text_delta' && typeof delta.text === 'string') {
          fullText += delta.text;
          yield { type: 'text_delta', delta: delta.text };
        } else if (delta?.type === 'input_json_delta' && typeof delta.partial_json === 'string') {
          const block = activeToolBlocks.get(idx);
          if (block) block.jsonBuf += delta.partial_json;
        }
      } else if (type === 'content_block_stop') {
        const idx = Number(parsed.index ?? 0);
        const block = activeToolBlocks.get(idx);
        if (block) {
          activeToolBlocks.delete(idx);
          let args: Record<string, unknown> = {};
          if (block.jsonBuf.trim()) {
            try {
              args = JSON.parse(block.jsonBuf) as Record<string, unknown>;
            } catch {
              args = { raw: block.jsonBuf };
            }
          }
          const call: ToolCall = { callId: block.id, name: block.name, arguments: args };
          calls.push(call);
          yield { type: 'tool_call', call };
        }
      }
    }
  }
  yield { type: 'completed', text: fullText, toolCalls: calls, ...(usage ? { usage } : {}) };
}
