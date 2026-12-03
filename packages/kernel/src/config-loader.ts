import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import type { BrainRole, ModelEndpointConfig, ModelEvent, ModelRequest, ProjectConcurrencyConfig, SandboxConfig, SandboxMode, SubagentRole } from './types.js';
import { ensureDefaultAgentsAndSkills } from './operators/context-loader.js';

export const DEFAULT_CONTEXT_WINDOW_TOKENS = 262_144;
export const DEFAULT_PROJECT_HIGH_CONCURRENCY = true;
export const DEFAULT_PROJECT_MAX_CONCURRENCY = 8;

export interface KernelRuntimeConfig {
  readonly dataRoot: string;
  readonly agentCwd: string;
  readonly sessionRoot: string;
  readonly logsRoot: string;
  readonly pluginManifest: string;
  readonly port: number;
  readonly host: string;
  readonly maxConcurrentTasks: number;
  readonly contextWindowTokens: number;
  readonly defaultProjectHighConcurrency: boolean;
  readonly defaultProjectMaxConcurrency: number;
  readonly projectConcurrency: Readonly<Record<string, ProjectConcurrencyConfig>>;
  readonly sandbox: SandboxConfig;
  readonly providerMode: 'rcc' | 'fake';
  readonly defaultEndpoint: ModelEndpointConfig;
  readonly endpoints: Readonly<Partial<Record<BrainRole, ModelEndpointConfig>>>;
  readonly providers: Readonly<Record<string, ModelEndpointConfig>>;
  readonly subagentDefaults: Readonly<Partial<Record<SubagentRole, { readonly provider?: string; readonly model?: string }>>>;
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
  ensureDefaultAgentsAndSkills(dataRoot);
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
  readonly port?: number;
  readonly host?: string;
}): KernelRuntimeConfig {
  const home = homedir();
  const dataRoot = expandHomePath(overrides?.dataRoot ?? process.env.HUMANAGENT_HOME ?? join(home, '.humanagent'), home);
  let agentCwd = dataRoot;
  let sessionRoot = join(dataRoot, 'sessions');
  const logsRoot = join(dataRoot, 'logs');
  let pluginManifest = join(dataRoot, 'plugins', 'manifest.json');

  let port = 10086;
  let host = '127.0.0.1';
  let maxConcurrentTasks = 32;
  let contextWindowTokens = DEFAULT_CONTEXT_WINDOW_TOKENS;
  let defaultProjectHighConcurrency = DEFAULT_PROJECT_HIGH_CONCURRENCY;
  let defaultProjectMaxConcurrency = DEFAULT_PROJECT_MAX_CONCURRENCY;
  const projectConcurrency: Record<string, ProjectConcurrencyConfig> = {};
  let sandboxMode: SandboxMode = 'turbo';
  let sandboxNetwork = true;
  let sandboxAllowEnvKeys: string[] = [];
  let rccBaseUrl = 'http://127.0.0.1:4444';
  let model = 'gpt-5.4';
  let protocol: 'responses' | 'anthropic' = 'responses';
  let timeoutMs = 120_000;
  let providerMode: 'rcc' | 'fake' = 'rcc';
  const namedProviders: Record<string, ModelEndpointConfig> = {};
  const subagentDefaults: Partial<Record<SubagentRole, { readonly provider?: string; readonly model?: string }>> = {};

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
      const serveSec = (toml.serve ?? toml.server) as Record<string, unknown> | undefined;
      if (typeof serveSec?.port === 'number' && Number.isFinite(serveSec.port) && serveSec.port >= 0) port = serveSec.port;
      if (typeof serveSec?.host === 'string' && serveSec.host.trim()) host = serveSec.host.trim();

      const execSec = toml.execution as Record<string, unknown> | undefined;
      const rawGlobalConc = execSec?.max_concurrency ?? execSec?.maxConcurrentTasks ?? toml.max_concurrency;
      if (typeof rawGlobalConc === 'number' && Number.isFinite(rawGlobalConc) && rawGlobalConc >= 1) {
        maxConcurrentTasks = Math.floor(rawGlobalConc);
      }
      const rawCtxWin = execSec?.context_window_tokens ?? execSec?.contextWindowTokens ?? toml.context_window_tokens;
      if (typeof rawCtxWin === 'number' && Number.isFinite(rawCtxWin) && rawCtxWin >= 16_384) {
        contextWindowTokens = Math.floor(rawCtxWin);
      }
      const rawDefHigh = execSec?.default_high_concurrency ?? execSec?.high_concurrency;
      if (typeof rawDefHigh === 'boolean') defaultProjectHighConcurrency = rawDefHigh;
      const rawDefProjMax = execSec?.default_project_max_concurrency ?? execSec?.project_max_concurrency;
      if (typeof rawDefProjMax === 'number' && Number.isFinite(rawDefProjMax) && rawDefProjMax >= 1) {
        defaultProjectMaxConcurrency = Math.min(maxConcurrentTasks, Math.floor(rawDefProjMax));
      }

      const sandboxSec = toml.sandbox as Record<string, unknown> | undefined;
      if (sandboxSec?.mode === 'turbo' || sandboxSec?.mode === 'workspace-write' || sandboxSec?.mode === 'read-only' || sandboxSec?.mode === 'unrestricted') {
        sandboxMode = sandboxSec.mode;
      }
      if (typeof sandboxSec?.network === 'boolean') sandboxNetwork = sandboxSec.network;
      if (typeof sandboxSec?.allowEnvKeys === 'string') {
        sandboxAllowEnvKeys = sandboxSec.allowEnvKeys.split(',').map((s) => s.trim()).filter(Boolean);
      }

      const providerSec = toml.provider as Record<string, unknown> | undefined;
      const cfgProvider = providerSec?.provider ?? providerSec?.mode;
      if (cfgProvider === 'fake' || cfgProvider === 'rcc') providerMode = cfgProvider;
      if (typeof providerSec?.baseUrl === 'string' && providerSec.baseUrl.trim()) rccBaseUrl = providerSec.baseUrl.trim();
      if (typeof providerSec?.model === 'string' && providerSec.model.trim()) model = providerSec.model.trim();
      if (providerSec?.protocol === 'responses' || providerSec?.protocol === 'anthropic') protocol = providerSec.protocol;
      if (typeof providerSec?.timeoutMs === 'number' && providerSec.timeoutMs > 0) timeoutMs = providerSec.timeoutMs;

      // Parse named [providers.<id>] sections & [subagents.<role>] defaults
      for (const [secName, secVal] of Object.entries(toml)) {
        if (typeof secVal !== 'object' || secVal === null) continue;
        const sec = secVal as Record<string, unknown>;
        if (secName.startsWith('providers.')) {
          const pid = secName.slice('providers.'.length).trim();
          if (!pid) continue;
          const pProto = sec.protocol === 'anthropic' || sec.protocol === 'responses' ? sec.protocol : protocol;
          const pUrl = typeof sec.baseUrl === 'string' && sec.baseUrl.trim() ? sec.baseUrl.trim() : rccBaseUrl;
          const pModel = typeof sec.model === 'string' && sec.model.trim() ? sec.model.trim() : model;
          const pKey = typeof sec.apiKey === 'string' && sec.apiKey.trim() ? sec.apiKey.trim() : undefined;
          const pTimeout = typeof sec.timeoutMs === 'number' && sec.timeoutMs > 0 ? sec.timeoutMs : timeoutMs;
          namedProviders[pid] = { protocol: pProto, baseUrl: pUrl, model: pModel, ...(pKey ? { apiKey: pKey } : {}), timeoutMs: pTimeout };
        } else if (secName.startsWith('subagents.')) {
          const sRole = secName.slice('subagents.'.length).trim();
          if (sRole === 'planner' || sRole === 'reviewer' || sRole === 'worker') {
            subagentDefaults[sRole] = {
              ...(typeof sec.provider === 'string' && sec.provider.trim() ? { provider: sec.provider.trim() } : {}),
              ...(typeof sec.model === 'string' && sec.model.trim() ? { model: sec.model.trim() } : {}),
            };
          }
        } else if (secName.startsWith('projects.')) {
          const pKey = secName.slice('projects.'.length).trim();
          if (!pKey) continue;
          const pHigh = typeof sec.high_concurrency === 'boolean'
            ? sec.high_concurrency
            : typeof sec.highConcurrency === 'boolean'
              ? sec.highConcurrency
              : defaultProjectHighConcurrency;
          const rawMax = sec.max_concurrency ?? sec.maxConcurrency;
          const pMax = typeof rawMax === 'number' && Number.isFinite(rawMax) && rawMax >= 1
            ? Math.min(maxConcurrentTasks, Math.floor(rawMax))
            : Math.min(maxConcurrentTasks, defaultProjectMaxConcurrency);
          projectConcurrency[pKey] = { highConcurrency: pHigh, maxConcurrency: pMax };
        }
      }
    } catch {
      // Tolerate malformed user TOML and fall back to defaults.
    }
  }

  const rccConfigPath = join(home, '.rcc', 'config.json');
  if (!overrides?.model && !process.env.HUMANAGENT_MODEL && existsSync(rccConfigPath)) {
    try {
      const parsed = JSON.parse(readFileSync(rccConfigPath, 'utf8')) as { defaultModel?: string };
      if (typeof parsed.defaultModel === 'string' && parsed.defaultModel.trim()) {
        model = parsed.defaultModel.trim();
      }
    } catch {
      // Ignore unreadable external RCC config.
    }
  }

  const envPort = process.env.HUMANAGENT_PORT ?? process.env.PORT;
  if (envPort !== undefined && envPort.trim() !== '' && !Number.isNaN(Number(envPort))) port = Number(envPort);
  if (process.env.HUMANAGENT_HOST?.trim()) host = process.env.HUMANAGENT_HOST.trim();
  if (process.env.RCC_BASE_URL?.trim()) rccBaseUrl = process.env.RCC_BASE_URL.trim();
  if (process.env.HUMANAGENT_MODEL?.trim()) model = process.env.HUMANAGENT_MODEL.trim();
  if (process.env.HUMANAGENT_PROVIDER === 'fake' || process.env.HUMANAGENT_PROVIDER === 'rcc') providerMode = process.env.HUMANAGENT_PROVIDER;
  const envSandboxMode = process.env.HUMANAGENT_SANDBOX_MODE;
  if (envSandboxMode === 'turbo' || envSandboxMode === 'workspace-write' || envSandboxMode === 'read-only' || envSandboxMode === 'unrestricted') {
    sandboxMode = envSandboxMode;
  }

  if (typeof overrides?.port === 'number' && Number.isFinite(overrides.port) && overrides.port >= 0) port = overrides.port;
  if (overrides?.host?.trim()) host = overrides.host.trim();
  if (overrides?.rccBaseUrl?.trim()) rccBaseUrl = overrides.rccBaseUrl.trim();
  if (overrides?.model?.trim()) model = overrides.model.trim();
  if (overrides?.provider === 'fake' || overrides?.provider === 'rcc') providerMode = overrides.provider;

  const defaultEndpoint: ModelEndpointConfig = {
    protocol,
    baseUrl: rccBaseUrl,
    model,
    timeoutMs,
  };
  const providers: Record<string, ModelEndpointConfig> = {
    default: defaultEndpoint,
    rcc: defaultEndpoint,
    anthropic: { ...defaultEndpoint, protocol: 'anthropic' },
    ...namedProviders,
  };

  return {
    dataRoot,
    agentCwd,
    sessionRoot,
    logsRoot,
    pluginManifest,
    port,
    host,
    maxConcurrentTasks,
    contextWindowTokens,
    defaultProjectHighConcurrency,
    defaultProjectMaxConcurrency: Math.min(maxConcurrentTasks, defaultProjectMaxConcurrency),
    projectConcurrency,
    sandbox: {
      mode: sandboxMode,
      network: sandboxNetwork,
      allowEnvKeys: sandboxAllowEnvKeys,
    },
    providerMode,
    defaultEndpoint,
    endpoints: {
      interaction: defaultEndpoint,
      orchestration: defaultEndpoint,
      execution: defaultEndpoint,
      review: providers[subagentDefaults.reviewer?.provider ?? 'anthropic'] ?? { ...defaultEndpoint, protocol: 'anthropic' },
      memory: { ...defaultEndpoint, protocol: 'anthropic' },
    },
    providers,
    subagentDefaults,
  };
}

/** Deterministic fake provider streamer for `--provider fake` & E2E gates across all shared Agent roles. */
export function createFakeModelStreamer(): (req: ModelRequest) => AsyncGenerator<ModelEvent> {
  const retryAttempts = new Map<string, number>();
  return async function* fakeStreamer(req: ModelRequest): AsyncGenerator<ModelEvent> {
    const sys = req.messages.find((m) => m.role === "system")?.content ?? "";
    const lastUser = [...req.messages].reverse().find((m) => m.role === "user")?.content ?? "";
    const lastTool = [...req.messages].reverse().find((m) => m.role === "tool");

    if (sys.includes("[EXPLICIT_REPLY_COMPREHENSION]")) {
      const m = /用户原始回答：([\s\S]+)$/.exec(lastUser);
      const extracted = m?.[1]?.trim() || lastUser.trim();
      yield { type: "completed", text: extracted, toolCalls: [] };
      return;
    }

    if (sys.includes("[EXPLICIT_CREATOR_REVIEW]")) {
      const m = /taskId=([^\s\n]+)/.exec(lastUser);
      const taskId = m?.[1] ?? "";
      if (!lastTool) {
        const call = {
          callId: "close-1",
          name: "task.close",
          arguments: { taskId, outcome: "succeeded", summary: "显式 Agent 已完成交付核验并关闭任务" },
        };
        yield { type: "tool_call", call };
        yield { type: "completed", text: "", toolCalls: [call] };
        return;
      }
      const endCall = {
        callId: "end-review-1",
        name: "turn.end",
        arguments: { summary: "已完成任务验收并关闭", outcome: "succeeded" },
      };
      yield { type: "tool_call", call: endCall };
      yield { type: "completed", text: "验收通过", toolCalls: [endCall] };
      return;
    }

    if (sys.includes("Role: Project-Attached Memory Agent")) {
      if (!lastTool) {
        const taskMatch = /sourceTaskId=([^\s\n]+)/.exec(lastUser);
        const titleMatch = /任务标题：([^\n]+)/.exec(lastUser);
        const sourceTaskId = taskMatch?.[1];
        const taskTitle = titleMatch?.[1]?.trim() || "项目任务执行";
        const calls = [
          {
            callId: "mem-def-1",
            name: "memory.commit_default",
            arguments: {
              category: "progress",
              title: `${taskTitle} 执行总结`,
              content: `已完成任务「${taskTitle}」并记录执行检查点摘要。`,
              ...(sourceTaskId ? { sourceTaskId } : {}),
            },
          },
        ];
        if (lastUser.includes("[memory-approve]") || /(重构|架构|规范|合同|规则)/.test(lastUser)) {
          calls.push({
            callId: "mem-cand-1",
            name: "memory.propose_approval",
            arguments: {
              category: lastUser.includes("规范") ? "convention" : "architecture",
              title: `沉淀「${taskTitle}」关键架构决策`,
              content: `来自任务 ${sourceTaskId ?? ""} 的关键架构与配置调整建议，确认后写入项目记忆库。`,
              ...(sourceTaskId ? { sourceTaskId } : {}),
            },
          });
        }
        for (const c of calls) yield { type: "tool_call", call: c };
        yield { type: "completed", text: "", toolCalls: calls };
        return;
      }
      const endCall = {
        callId: "mem-end-1",
        name: "turn.end",
        arguments: { summary: "已完成项目执行记忆扫描与归档", outcome: "succeeded" },
      };
      yield { type: "tool_call", call: endCall };
      yield { type: "completed", text: "", toolCalls: [endCall] };
      return;
    }

    if (sys.includes("[PATROL_TURN]")) {
      const endCall = {
        callId: "patrol-end-1",
        name: "turn.end",
        arguments: { summary: "周期巡检完成", outcome: "succeeded" },
      };
      yield { type: "tool_call", call: endCall };
      yield { type: "completed", text: "周期巡检正常", toolCalls: [endCall] };
      return;
    }

    if (sys.includes("Explicit Agent") && sys.includes("Decide how to handle the user input") || sys.includes("Explicit Brain") || sys.includes("Decide how to handle the user input")) {
      const isSimpleQa = lastUser.trim().endsWith("?") || lastUser.trim().endsWith("？") || /^(hi|hello|你好|what is|什么是)/i.test(lastUser.trim());
      const payload = isSimpleQa
        ? JSON.stringify({ kind: "answer", answer: `已直接回答：${lastUser.trim()}` })
        : JSON.stringify({ kind: "dispatch", title: lastUser.trim().slice(0, 40) || "新任务", directive: lastUser.trim() });
      yield { type: "completed", text: payload, toolCalls: [] };
      return;
    }

    if (lastUser.includes("[hang]")) {
      await new Promise((_, reject) => {
        req.signal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")));
      });
      return;
    }

    if (lastUser.includes("[retry]") && !lastTool) {
      const count = (retryAttempts.get(lastUser) ?? 0) + 1;
      retryAttempts.set(lastUser, count);
      if (count <= 2) {
        yield { type: "error", code: "provider.503", message: "simulated transient 503", retryable: true };
        return;
      }
    }

    if (lastUser.includes("[ask]") && !lastTool) {
      const hasAskUser = (req.tools ?? []).some((t) => t.name === "ask.user");
      const call = hasAskUser
        ? {
            callId: "ask-1",
            name: "ask.user",
            arguments: {
              question: "请确认目标输出格式？",
              options: [
                { id: "JSON 格式", label: "JSON 格式" },
                { id: "Markdown 格式", label: "Markdown 格式" },
              ],
              allowCustomAnswer: true,
            },
          }
        : {
            callId: "handoff-ask-1",
            name: "task.handoff",
            arguments: {
              stage: "waiting_user",
              reason: "请确认目标输出格式？",
            },
          };
      yield { type: "tool_call", call };
      yield { type: "completed", text: "", toolCalls: [call] };
      return;
    }

    if (lastUser.startsWith("[显式补充指令]\n")) {
      const text = `已根据补充信息完成任务：${lastUser.slice("[显式补充指令]\n".length)}`;
      yield { type: "text_delta", delta: text };
      yield { type: "completed", text, toolCalls: [] };
      return;
    }

    if (lastTool) {
      const text = `已根据补充信息完成任务：${lastTool.content}`;
      yield { type: "text_delta", delta: text };
      yield { type: "completed", text, toolCalls: [] };
      return;
    }

    const text = `已完成指令：${lastUser}`;
    yield { type: "text_delta", delta: text };
    yield { type: "completed", text, toolCalls: [] };
  };
}
