import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import type { BrainRole, ModelEndpointConfig, ModelEvent, ModelRequest } from './types.js';

export interface KernelRuntimeConfig {
  readonly dataRoot: string;
  readonly agentCwd: string;
  readonly sessionRoot: string;
  readonly logsRoot: string;
  readonly pluginManifest: string;
  readonly providerMode: 'rcc' | 'fake';
  readonly defaultEndpoint: ModelEndpointConfig;
  readonly endpoints: Readonly<Partial<Record<BrainRole, ModelEndpointConfig>>>;
}

function expandHomePath(rawPath: string, home: string): string {
  const trimmed = rawPath.trim();
  if (trimmed === '~') return home;
  if (trimmed.startsWith('~/')) return join(home, trimmed.slice(2));
  return resolve(trimmed);
}

function ensureDefaultControlLayout(dataRoot: string, sessionRoot: string, logsRoot: string): void {
  for (const dir of [dataRoot, sessionRoot, logsRoot, join(dataRoot, 'main'), join(dataRoot, 'plugins'), join(dataRoot, 'security'), join(dataRoot, 'user')]) {
    mkdirSync(dir, { recursive: true });
  }
  const internalPath = join(dataRoot, 'internal.toml');
  if (!existsSync(internalPath)) {
    const content = [
      'schemaVersion = 1',
      `controlRoot = "${dataRoot}"`,
      `agentCwd = "${dataRoot}"`,
      `sessionRoot = "${sessionRoot}"`,
      `pluginManifest = "${join(dataRoot, 'plugins', 'manifest.json')}"`,
      'releaseChannel = "stable"',
      'configPolicy = "internal-overrides-user"',
      '',
    ].join('\n');
    writeFileSync(internalPath, content, 'utf8');
  }
}

/** Lightweight TOML key-value & [section] parser for ~/.humanagent/config.toml. */
export function parseSimpleToml(raw: string): Record<string, unknown> {
  const root: Record<string, unknown> = {};
  let section: Record<string, unknown> = root;
  for (const rawLine of raw.split('\n')) {
    const line = rawLine.replace(/#.*$/, '').trim();
    if (!line) continue;
    if (line.startsWith('[') && line.endsWith(']')) {
      const name = line.slice(1, -1).trim();
      const target = (root[name] as Record<string, unknown> | undefined) ?? {};
      root[name] = target;
      section = target;
      continue;
    }
    const eq = line.indexOf('=');
    if (eq <= 0) continue;
    const key = line.slice(0, eq).trim();
    const valRaw = line.slice(eq + 1).trim();
    let val: unknown = valRaw;
    if ((valRaw.startsWith('"') && valRaw.endsWith('"')) || (valRaw.startsWith("'") && valRaw.endsWith("'"))) {
      val = valRaw.slice(1, -1);
    } else if (valRaw === 'true') val = true;
    else if (valRaw === 'false') val = false;
    else if (!Number.isNaN(Number(valRaw)) && valRaw !== '') val = Number(valRaw);
    section[key] = val;
  }
  return root;
}

export function resolveKernelConfig(overrides?: {
  readonly dataRoot?: string;
  readonly rccBaseUrl?: string;
  readonly model?: string;
  readonly provider?: string;
}): KernelRuntimeConfig {
  const home = homedir();
  const dataRoot = expandHomePath(overrides?.dataRoot ?? process.env.HUMANAGENT_HOME ?? join(home, '.humanagent'), home);
  let agentCwd = dataRoot;
  let sessionRoot = join(dataRoot, 'sessions');
  const logsRoot = join(dataRoot, 'logs');
  let pluginManifest = join(dataRoot, 'plugins', 'manifest.json');
  let rccBaseUrl = overrides?.rccBaseUrl ?? process.env.RCC_BASE_URL ?? 'http://127.0.0.1:4444';
  let model = overrides?.model ?? process.env.HUMANAGENT_MODEL ?? 'gpt-5.4';
  const providerMode = (overrides?.provider ?? process.env.HUMANAGENT_PROVIDER) === 'fake' ? 'fake' : 'rcc';

  const internalPath = join(dataRoot, 'internal.toml');
  if (existsSync(internalPath)) {
    try {
      const internal = parseSimpleToml(readFileSync(internalPath, 'utf8'));
      if (typeof internal.agentCwd === 'string' && internal.agentCwd.trim()) agentCwd = expandHomePath(internal.agentCwd, home);
      if (typeof internal.sessionRoot === 'string' && internal.sessionRoot.trim()) sessionRoot = expandHomePath(internal.sessionRoot, home);
      if (typeof internal.pluginManifest === 'string' && internal.pluginManifest.trim()) pluginManifest = expandHomePath(internal.pluginManifest, home);
    } catch {
      // Fall back to default control layout paths on malformed internal.toml.
    }
  }
  ensureDefaultControlLayout(dataRoot, sessionRoot, logsRoot);

  const tomlPath = join(dataRoot, 'config.toml');
  if (existsSync(tomlPath)) {
    try {
      const toml = parseSimpleToml(readFileSync(tomlPath, 'utf8'));
      const providerSec = toml.provider as Record<string, unknown> | undefined;
      if (typeof providerSec?.baseUrl === 'string') rccBaseUrl = providerSec.baseUrl;
      if (typeof providerSec?.model === 'string') model = providerSec.model;
    } catch {
      // Tolerate malformed user TOML and fall back to defaults.
    }
  }

  const rccConfigPath = join(home, '.rcc', 'config.json');
  if (existsSync(rccConfigPath)) {
    try {
      const parsed = JSON.parse(readFileSync(rccConfigPath, 'utf8')) as { defaultModel?: string };
      if (typeof parsed.defaultModel === 'string' && parsed.defaultModel.trim()) {
        model = parsed.defaultModel.trim();
      }
    } catch {
      // Ignore unreadable external RCC config.
    }
  }

  const defaultEndpoint: ModelEndpointConfig = {
    protocol: 'responses',
    baseUrl: rccBaseUrl,
    model,
    timeoutMs: 120_000,
  };

  return {
    dataRoot,
    agentCwd,
    sessionRoot,
    logsRoot,
    pluginManifest,
    providerMode,
    defaultEndpoint,
    endpoints: {
      interaction: defaultEndpoint,
      orchestration: defaultEndpoint,
      execution: defaultEndpoint,
      review: { ...defaultEndpoint, protocol: 'anthropic' },
      memory: { ...defaultEndpoint, protocol: 'anthropic' },
    },
  };
}

/** Deterministic fake provider streamer for `--provider fake` & E2E gates. */
export function createFakeModelStreamer(): (req: ModelRequest) => AsyncGenerator<ModelEvent> {
  const retryAttempts = new Map<string, number>();
  return async function* fakeStreamer(req: ModelRequest): AsyncGenerator<ModelEvent> {
    const sys = req.messages.find((m) => m.role === 'system')?.content ?? '';
    const lastUser = [...req.messages].reverse().find((m) => m.role === 'user')?.content ?? '';
    const lastTool = [...req.messages].reverse().find((m) => m.role === 'tool');

    if (sys.includes('Explicit Brain')) {
      const isSimpleQa = lastUser.trim().endsWith('?') || lastUser.trim().endsWith('？') || /^(hi|hello|你好|what is|什么是)/i.test(lastUser.trim());
      const payload = isSimpleQa
        ? JSON.stringify({ kind: 'answer', answer: `已直接回答：${lastUser.trim()}` })
        : JSON.stringify({ kind: 'dispatch', title: lastUser.trim().slice(0, 40) || '新任务', directive: lastUser.trim() });
      yield { type: 'completed', text: payload, toolCalls: [] };
      return;
    }

    if (lastUser.includes('[hang]')) {
      await new Promise((_, reject) => {
        req.signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')));
      });
      return;
    }

    if (lastUser.includes('[retry]') && !lastTool) {
      const count = (retryAttempts.get(lastUser) ?? 0) + 1;
      retryAttempts.set(lastUser, count);
      if (count <= 2) {
        yield { type: 'error', code: 'provider.503', message: 'simulated transient 503', retryable: true };
        return;
      }
    }

    if (lastUser.includes('[ask]') && !lastTool) {
      const call = { callId: 'ask-1', name: 'ask.user', arguments: { question: '请确认目标输出格式？' } };
      yield { type: 'tool_call', call };
      yield { type: 'completed', text: '', toolCalls: [call] };
      return;
    }

    if (lastTool) {
      const text = `已根据补充信息完成任务：${lastTool.content}`;
      yield { type: 'text_delta', delta: text };
      yield { type: 'completed', text, toolCalls: [] };
      return;
    }

    const text = `已完成指令：${lastUser}`;
    yield { type: 'text_delta', delta: text };
    yield { type: 'completed', text, toolCalls: [] };
  };
}
