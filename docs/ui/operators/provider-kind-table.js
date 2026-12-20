/**
 * Operators layer: declarative tables for Provider kinds, effort options, and role routing slots.
 * Single source of truth consumed by provider-tab, pool-list, oauth-panel, and role-defaults.
 */

const EFFORT_LEVEL_TABLE = [
  { value: 'off', label: 'off', codexLabel: 'off（关闭）' },
  { value: 'low', label: 'low', codexLabel: 'low' },
  { value: 'medium', label: 'medium', codexLabel: 'medium' },
  { value: 'high', label: 'high', codexLabel: 'high' },
  { value: 'xhigh', label: 'xhigh', codexLabel: 'xhigh' },
  { value: 'max', label: 'max', codexLabel: 'max（映射到 xhigh）' },
];

export function renderEffortOptionsHtml(esc, selected = '', emptyLabel = '（默认）', useCodexLabels = false) {
  return [
    `<option value="" ${!selected ? 'selected' : ''}>${esc(emptyLabel)}</option>`,
    ...EFFORT_LEVEL_TABLE.map((row) => (
      `<option value="${row.value}" ${selected === row.value ? 'selected' : ''}>${esc(useCodexLabels ? row.codexLabel : row.label)}</option>`
    )),
  ].join('');
}

export const PROVIDER_ROLE_SLOT_TABLE = [
  { key: 'ceo', title: 'CEO 交互总控', builtInEffort: '默认' },
  { key: 'explicit', title: '项目交互 Agent', builtInEffort: '默认' },
  { key: 'implicit', title: '隐式编排 Agent', builtInEffort: '默认' },
  { key: 'worker', title: 'Worker（框架强制）', builtInEffort: '默认: high' },
  { key: 'task_review', title: 'Task Review（任务审查）', fallbackKey: 'reviewer', builtInEffort: '默认: medium' },
  { key: 'memory_review', title: 'Memory Review（记忆审查）', builtInEffort: '默认: medium' },
  { key: 'auditor', title: '深度审计 Auditor（独立模型）', builtInEffort: '默认: medium' },
  { key: 'tech_master', title: '技术大师 TechMaster（独立模型）', builtInEffort: '默认: high' },
  { key: 'patrol', title: '巡检 Patrol（专用模型）', builtInEffort: '默认' },
  { key: 'image_gen', title: '生图模型 ImageGen（统一生图）', builtInEffort: '默认' },
];

export const IMAGE_PROTOCOL_OPTIONS = [
  { value: 'auto', label: '自动识别' },
  { value: 'openai-images', label: 'OpenAI / Codex Images REST' },
  { value: 'responses-image', label: 'Responses image_generation' },
  { value: 'agy-image', label: 'AGY Nano Banana' },
  { value: 'none', label: '不支持生图' },
];

function canonicalProviderKind(kind) {
  if (kind === 'codex' || kind === 'codex-oauth') return 'codex-oauth';
  if (kind === 'agy') return 'agy';
  if (kind === 'pi') return 'pi';
  return 'http';
}

export const PROVIDER_KIND_TABLE = {
  'codex-oauth': {
    kind: 'codex-oauth',
    label: 'Codex OAuth',
    wizardTabLabel: 'Codex OAuth 订阅（分步激活）',
    supportsOAuth: true,
    defaultProtocol: 'codex-responses',
    defaultDraft: {
      id: 'codex-oauth',
      label: 'Codex OAuth 订阅',
      protocol: 'codex-responses',
      baseUrl: 'https://chatgpt.com/backend-api',
      effort: '',
      promptMode: '',
    },
    supportsQuota: (p) => Boolean(p?.oauthStatus?.authorized),
    formatDetails: (p, modelCount) => {
      const oauth = p.oauthStatus || null;
      return [
        p.protocol || 'codex-responses',
        `${modelCount} 个模型`,
        oauth?.email || (oauth?.accountId ? `acct:${oauth.accountId.slice(0, 8)}…` : ''),
        p.baseUrl || 'https://chatgpt.com/backend-api',
      ].filter(Boolean).join(' · ');
    },
  },
  http: {
    kind: 'http',
    label: 'HTTP 接口',
    wizardTabLabel: 'HTTP 兼容接口（Anthropic / Responses / OpenAI Chat / RCC）',
    supportsOAuth: false,
    defaultProtocol: 'responses',
    defaultDraft: {
      id: '',
      label: '',
      protocol: 'anthropic',
      baseUrl: 'http://127.0.0.1:4444',
      effort: '',
      promptMode: '',
    },
    supportsQuota: () => false,
    formatDetails: (p, modelCount) => [
      p.protocol || 'responses',
      `${modelCount} 个模型`,
      p.baseUrl || '',
    ].filter(Boolean).join(' · '),
  },
  agy: {
    kind: 'agy',
    label: 'AGY 订阅',
    wizardTabLabel: 'AGY CLI 托管后端',
    supportsOAuth: false,
    defaultProtocol: 'responses',
    defaultDraft: {
      id: '',
      label: '',
      protocol: 'anthropic',
      baseUrl: 'http://127.0.0.1:4444',
      effort: 'medium',
      promptMode: 'humanagent',
    },
    supportsQuota: () => true,
    formatDetails: (p, modelCount) => [
      p.promptMode === 'native' ? 'AGY 原生默认模式 + 内置工具桥' : 'HumanAgent 深度客制化提示词',
      p.customSystemPrompt ? '已配自定义提示词' : '',
      p.effort ? `档位 ${p.effort}` : '',
      `${modelCount} 个模型`,
    ].filter(Boolean).join(' · '),
  },
  pi: {
    kind: 'pi',
    label: 'Pi CLI',
    wizardTabLabel: 'Pi CLI 托管后端（Checkpoint / Native）',
    supportsOAuth: false,
    defaultProtocol: 'responses',
    defaultDraft: {
      id: '',
      label: '',
      protocol: 'responses',
      baseUrl: '',
      effort: 'medium',
      promptMode: 'humanagent',
    },
    supportsQuota: () => false,
    formatDetails: (p, modelCount) => [
      p.promptMode === 'native' ? 'Pi 原生直接执行模式 + 内置工具桥' : 'HumanAgent 逐轮 Checkpoint 控制模式',
      p.customSystemPrompt ? '已配自定义提示词' : '',
      p.effort ? `档位 ${p.effort}` : '',
      `${modelCount} 个模型`,
    ].filter(Boolean).join(' · '),
  },
};

export function getProviderKindSpec(kind) {
  return PROVIDER_KIND_TABLE[canonicalProviderKind(kind)];
}

const liveProviderDefaults = {
  firstResponseTimeoutMs: undefined,
};

function parseNonNegativeTimeoutMs(val) {
  if (val === undefined || val === null || val === '') return undefined;
  const num = Number(val);
  return Number.isFinite(num) && num >= 0 ? num : undefined;
}

function extractFirstResponseTimeoutDefault(source) {
  if (!source || typeof source !== 'object') return undefined;
  return parseNonNegativeTimeoutMs(
    source.defaultFirstResponseTimeoutMs
    ?? source.firstResponseTimeoutMs
    ?? source.providerDefaults?.firstResponseTimeoutMs,
  );
}

/**
 * Hydrate provider defaults directly from backend schema (`/api/system/ui-schema`
 * `providerDefaults.firstResponseTimeoutMs` or `/api/providers` `defaultFirstResponseTimeoutMs`).
 */
export function hydrateProviderDefaultsFromBackend(source) {
  const candidate = extractFirstResponseTimeoutDefault(source);
  if (candidate === undefined) return false;
  liveProviderDefaults.firstResponseTimeoutMs = candidate;
  return true;
}

export function getProviderDefaultFirstResponseTimeoutMs(source = null) {
  const direct = extractFirstResponseTimeoutDefault(source);
  return direct !== undefined ? direct : liveProviderDefaults.firstResponseTimeoutMs;
}

export function makeEmptyProviderDraft(kind = 'codex-oauth', backendDefaults = null) {
  const spec = getProviderKindSpec(kind);
  return {
    ...spec.defaultDraft,
    kind,
    enabled: true,
    apiKey: '',
    hasApiKey: false,
    models: [],
    headers: [],
    customSystemPrompt: '',
    timeoutMs: undefined,
    firstResponseTimeoutMs: getProviderDefaultFirstResponseTimeoutMs(backendDefaults),
    maxTokens: 32768,
  };
}

export function hydrateProviderEditDraft(target, models) {
  const spec = getProviderKindSpec(target.kind);
  return {
    id: target.id,
    kind: target.kind,
    label: target.label || '',
    enabled: target.enabled !== false,
    protocol: target.protocol || spec.defaultProtocol,
    baseUrl: target.baseUrl || '',
    apiKey: '',
    hasApiKey: Boolean(target.hasApiKey),
    models,
    headers: Object.entries(target.headers || {}).map(([k, v]) => ({ k, v })),
    effort: target.effort || '',
    promptMode: target.promptMode || ((spec.kind === 'agy' || spec.kind === 'pi') ? 'humanagent' : ''),
    customSystemPrompt: target.customSystemPrompt || '',
    timeoutMs: target.timeoutMs,
    firstResponseTimeoutMs: target.firstResponseTimeoutMs ?? getProviderDefaultFirstResponseTimeoutMs(),
    maxTokens: Number.isFinite(Number(target.maxTokens)) && Number(target.maxTokens) > 0 ? Number(target.maxTokens) : 32768,
  };
}

export function normalizeProviderSavePayload(draft, headersMap) {
  const spec = getProviderKindSpec(draft.kind);
  return {
    id: draft.id,
    kind: draft.kind,
    label: draft.label || undefined,
    enabled: draft.enabled !== false,
    protocol: spec.kind === 'codex-oauth' ? 'codex-responses' : (draft.protocol || undefined),
    baseUrl: draft.baseUrl || undefined,
    apiKey: draft.apiKey || undefined,
    model: draft.models[0] || undefined,
    models: draft.models,
    headers: headersMap,
    effort: draft.effort || undefined,
    promptMode: (spec.kind === 'agy' || spec.kind === 'pi') ? (draft.promptMode || 'humanagent') : undefined,
    customSystemPrompt: (spec.kind === 'agy' || spec.kind === 'pi') ? (String(draft.customSystemPrompt || '').trim() || undefined) : undefined,
    timeoutMs: Number.isFinite(Number(draft.timeoutMs)) && Number(draft.timeoutMs) > 0
      ? Number(draft.timeoutMs)
      : undefined,
    firstResponseTimeoutMs: draft.firstResponseTimeoutMs !== undefined
      && draft.firstResponseTimeoutMs !== null
      && draft.firstResponseTimeoutMs !== ''
      && Number.isFinite(Number(draft.firstResponseTimeoutMs))
      && Number(draft.firstResponseTimeoutMs) >= 0
      ? Number(draft.firstResponseTimeoutMs)
      : undefined,
    maxTokens: Number.isFinite(Number(draft.maxTokens)) && Number(draft.maxTokens) > 0
      ? Math.round(Number(draft.maxTokens))
      : 32768,
  };
}
