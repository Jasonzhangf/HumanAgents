/**
 * Views layer: sole owner of composer provider/quota, queue, and focus presentation.
 * Exports composer rendering plus provider synchronization and focus capture helpers.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';
import { deferIfEditing } from '../../operators/render-guard.js';
import { getProviderKindSpec } from '../../operators/provider-kind-table.js';
import {
  isPinnedModelAgent,
  isSingleSessionAgent,
  isUserFacingSessionAgent,
} from '../../operators/op-table.js';
import {
  resolveComposerEffectiveOverride,
  resolveComposerProjectOverride,
} from '../../operators/composer-routing-chips.js';

let lastQuotaPillProviderId = '';
let lastQuotaPillFetchedAt = 0;
let lastSyncedScopeKey = '';
let lastSyncedOverrideJson = '';
let composerOverrideSaveInFlight = false;
let composerOverrideSavePromise = null;
let lastComposerOverrideSaveFailed = false;

export function setComposerOverrideSaveInFlight(flag) {
  composerOverrideSaveInFlight = Boolean(flag);
}

export function setComposerOverrideSavePromise(promise) {
  composerOverrideSavePromise = promise || null;
}

export async function waitForComposerOverrideSave() {
  if (!composerOverrideSavePromise) return;
  try {
    await composerOverrideSavePromise;
  } catch {
    // Error is already surfaced via composer error banner by settings-events.
  }
}

export function setLastComposerOverrideSaveFailed(flag) {
  lastComposerOverrideSaveFailed = Boolean(flag);
}

export function didLastComposerOverrideSaveFail() {
  return lastComposerOverrideSaveFailed;
}

export function getModelsForProvider(providerId) {
  const pid = String(providerId || '').trim();
  if (!pid) return [];
  const out = [];
  const push = (m) => {
    const clean = String(m || '').trim();
    if (clean && !out.includes(clean)) out.push(clean);
  };
  const pool = Array.isArray(state.providerPool) ? state.providerPool : [];
  const poolEntry = pool.find((p) => p && p.id === pid);
  if (poolEntry) {
    if (Array.isArray(poolEntry.models)) {
      for (const m of poolEntry.models) push(m);
    }
    if (poolEntry.model) push(poolEntry.model);
  }
  const providers = Array.isArray(state.providers) ? state.providers : [];
  const provEntry = providers.find((p) => p && p.id === pid);
  if (provEntry) {
    if (Array.isArray(provEntry.models)) {
      for (const m of provEntry.models) push(m);
    }
    if (provEntry.model) push(provEntry.model);
  }
  return out;
}

export function resolveProjectProviderOverride(projectId) {
  return resolveComposerProjectOverride(state.projectProviderOverrides, projectId, state.projects);
}

export function mergePoolModelsIntoProviders(providers, pool) {
  const list = Array.isArray(providers) ? providers : [];
  const poolList = Array.isArray(pool) ? pool : [];
  if (list.length === 0 && poolList.length > 0) {
    return poolList
      .filter((p) => p && p.enabled !== false)
      .map((p) => ({
        id: p.id,
        kind: p.kind,
        label: p.label,
        model: p.model,
        models: getModelsForProvider(p.id).length > 0 ? getModelsForProvider(p.id) : (Array.isArray(p.models) ? p.models : []),
        isDefault: p.id === state.defaultProvider,
      }));
  }
  const byId = new Map(poolList.filter((p) => p && p.id).map((p) => [p.id, p]));
  return list.map((p) => {
    const pe = byId.get(p.id);
    if (!pe) return p;
    const mergedModels = [];
    if (Array.isArray(p.models)) {
      for (const m of p.models) if (m && !mergedModels.includes(m)) mergedModels.push(m);
    }
    if (Array.isArray(pe.models)) {
      for (const m of pe.models) if (m && !mergedModels.includes(m)) mergedModels.push(m);
    }
    if (p.model && !mergedModels.includes(p.model)) mergedModels.unshift(p.model);
    if (pe.model && !mergedModels.includes(pe.model)) mergedModels.push(pe.model);
    return { ...p, models: mergedModels };
  });
}

export function rebuildComposerModelOptions(providerId, selectedModel = '', fallbackDefaultModel = '') {
  const modelSelEl = document.getElementById('model-select');
  if (!modelSelEl) return;
  const models = getModelsForProvider(providerId);
  const prov = (Array.isArray(state.providerPool) ? state.providerPool : []).find((p) => p && p.id === providerId)
    || (Array.isArray(state.providers) ? state.providers : []).find((p) => p && p.id === providerId);
  const defLabel = fallbackDefaultModel || prov?.model || models[0] || '';
  const optsHtml = [
    `<option value="">${esc(defLabel ? `默认 (${defLabel})` : '默认模型')}</option>`,
    ...models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`),
    ...(selectedModel && !models.includes(selectedModel)
      ? [`<option value="${esc(selectedModel)}">${esc(selectedModel)} (自定义)</option>`]
      : []),
  ].join('');
  if (modelSelEl.innerHTML !== optsHtml) {
    modelSelEl.innerHTML = optsHtml;
  }
  modelSelEl.value = (selectedModel && (models.includes(selectedModel) || selectedModel)) ? selectedModel : '';
  modelSelEl.disabled = models.length === 0 && !selectedModel;
}

const CONTEXT_RING_CIRCUMFERENCE = 43.98;
const CONTEXT_RING_LEVEL_TABLE = [
  { minPct: 85, warn: false, danger: true },
  { minPct: 70, warn: true, danger: false },
  { minPct: 0, warn: false, danger: false },
];

function formatContextTokensK(n) {
  const v = Math.max(0, Number(n) || 0);
  if (v >= 1000) return `${(v / 1000).toFixed(v >= 100_000 ? 0 : 1)}K`;
  return String(Math.round(v));
}

export function renderComposerContextIndicator(agent = null) {
  if (typeof document === 'undefined') return;
  const ctxPill = document.getElementById('composer-context-indicator');
  const ctxRing = document.getElementById('composer-ctx-ring');
  const ctxText = document.getElementById('composer-ctx-text');
  if (!ctxPill || !ctxRing || !ctxText) return;
  const agentKey = agent?.key || findCurrentSelection()?.agent?.key || state.agentKey || '';
  const budget = (agentKey && state.contextBudgetByAgent instanceof Map)
    ? state.contextBudgetByAgent.get(agentKey) || null
    : null;
  const win = Math.max(1, Number(budget?.windowTokens || state.contextWindowTokens || 262144) || 262144);
  const used = Math.max(0, Number(budget?.usedTokens || 0) || 0);
  const rawPct = budget
    ? (typeof budget.usedPercent === 'number' && Number.isFinite(budget.usedPercent)
      ? budget.usedPercent
      : (used / win) * 100)
    : 0;
  const pct = Math.min(100, Math.max(0, rawPct));
  const pctLabel = pct === 0 || pct >= 10 ? String(Math.round(pct)) : pct.toFixed(1);
  const offset = (CONTEXT_RING_CIRCUMFERENCE * (1 - pct / 100)).toFixed(2);
  ctxRing.setAttribute('stroke-dashoffset', String(offset));
  ctxText.textContent = budget
    ? `${pctLabel}% · ${formatContextTokensK(used)}/${formatContextTokensK(win)}`
    : `0% · ${formatContextTokensK(win)}`;
  const level = CONTEXT_RING_LEVEL_TABLE.find((row) => pct >= row.minPct)
    || CONTEXT_RING_LEVEL_TABLE[CONTEXT_RING_LEVEL_TABLE.length - 1];
  ctxPill.classList.toggle('warn', Boolean(level.warn));
  ctxPill.classList.toggle('danger', Boolean(level.danger));
  if (budget) {
    const modeLabel = budget.isEstimated ? '估算' : '实测';
    const parts = [
      `上下文占用 ${pctLabel}%（${used} / ${win} tokens · ${modeLabel}）`,
      Number.isFinite(budget.systemPromptTokens) ? `系统 ${budget.systemPromptTokens}` : '',
      Number.isFinite(budget.toolsTokens) ? `工具 ${budget.toolsTokens}` : '',
      Number.isFinite(budget.checkpointsTotalTokens) ? `Checkpoints ${budget.checkpointsTotalTokens}` : '',
      Number.isFinite(budget.liveTurnTokens) && budget.liveTurnTokens > 0 ? `实测输入 ${budget.liveTurnTokens}` : '',
    ].filter(Boolean);
    ctxPill.title = parts.join(' · ');
  } else {
    ctxPill.title = `当前上下文窗口 ${formatContextTokensK(win)} tokens`;
  }
}

function formatCompactQuotaText(q) {
  if (!q || !q.supported) return '';
  const parts = [];
  if (q.planType) parts.push(String(q.planType).toUpperCase());
  const w = q.secondaryWindow && typeof q.secondaryWindow.usedPercent === 'number'
    ? q.secondaryWindow
    : (q.primaryWindow && typeof q.primaryWindow.usedPercent === 'number' ? q.primaryWindow : null);
  if (w) {
    const rem = Math.max(0, Math.min(100, Math.round(100 - w.usedPercent)));
    const lbl = Number(w.windowSeconds) >= 86400 * 6 ? '周剩' : '剩';
    parts.push(`${lbl} ${rem}%`);
  }
  if (q.credits?.unlimited) {
    parts.push('Credits ∞');
  } else if (q.credits?.hasCredits && q.credits?.balance) {
    const num = Number(q.credits.balance);
    if (Number.isFinite(num)) {
      parts.push(num >= 1000 ? `Credits ${(num / 1000).toFixed(1)}K` : `Credits ${num.toFixed(0)}`);
    }
  }
  return parts.join(' · ');
}

export async function refreshComposerQuotaPill(providerId, force = false) {
  const pill = document.getElementById('provider-quota-pill');
  if (!pill) return;
  const prov = (state.providers || []).find((p) => p.id === providerId);
  const spec = prov ? getProviderKindSpec(prov.kind) : null;
  const supportsQuota = Boolean(
    spec && (spec.kind === 'agy' || (spec.supportsOAuth && (prov.oauthAuthorized || prov.oauthStatus?.authorized))),
  );
  if (!supportsQuota) {
    pill.classList.add('hidden');
    pill.textContent = '';
    lastQuotaPillProviderId = '';
    return;
  }
  if (!force && lastQuotaPillProviderId === providerId && Date.now() - lastQuotaPillFetchedAt < 45_000 && pill.textContent) {
    pill.classList.remove('hidden');
    return;
  }
  lastQuotaPillProviderId = providerId;
  lastQuotaPillFetchedAt = Date.now();
  pill.classList.remove('hidden');
  if (!pill.textContent || force) pill.textContent = '额度检测中…';
  try {
    const q = await apiClient.getProviderQuota(providerId, force);
    if ((state.selectedProviderId || state.defaultProvider) !== providerId && document.getElementById('provider-select')?.value !== providerId) {
      return;
    }
    const text = formatCompactQuotaText(q);
    if (text) {
      pill.textContent = text;
      pill.style.color = q.limitReached ? '#fca5a5' : '#86efac';
      pill.style.borderColor = q.limitReached ? 'rgba(248,113,113,0.45)' : 'rgba(74,222,128,0.35)';
      pill.classList.remove('hidden');
    } else {
      pill.classList.add('hidden');
    }
  } catch {
    pill.textContent = '额度重试';
    pill.style.color = '#fbbf24';
    pill.classList.remove('hidden');
  }
}

export function syncProviderSelector(rtStatusRes = null) {
  if (rtStatusRes && Array.isArray(rtStatusRes.providers)) {
    state.providers = mergePoolModelsIntoProviders(rtStatusRes.providers, state.providerPool);
    state.defaultProvider = rtStatusRes.defaultProvider || state.defaultProvider || '';
    if (typeof rtStatusRes.defaultModel === 'string' && rtStatusRes.defaultModel) {
      state.defaultModel = rtStatusRes.defaultModel;
    }
    state.contextWindowTokens = rtStatusRes.contextWindowTokens || 262144;
  } else if (Array.isArray(state.providerPool) && state.providerPool.length > 0) {
    state.providers = mergePoolModelsIntoProviders(state.providers, state.providerPool);
  }
  const providers = Array.isArray(state.providers) ? state.providers : [];
  const selEl = document.getElementById('provider-select');
  const modelWrapEl = document.getElementById('model-select-wrap');
  const modelSelEl = document.getElementById('model-select');
  const pickerBtnEl = document.getElementById('composer-provider-picker-btn');
  const pickerLabelEl = document.getElementById('composer-provider-picker-label');
  const projOverrideBtnEl = document.getElementById('composer-project-override-btn');
  if (!selEl && !pickerBtnEl) return;
  // Never mutate `<select>` options while the user has the native dropdown or mobile sheet open.
  if (
    (selEl && document.activeElement === selEl)
    || (modelSelEl && document.activeElement === modelSelEl)
    || document.querySelector('.ha-select-sheet-overlay')
  ) {
    return;
  }
  const { agent, project } = findCurrentSelection();
  const activeRole = agent?.role || '';
  const activeProjectId = String(project?.id || agent?.projectId || '').trim();
  const routing = state.roleRouting || {};

  // Deep Audit Agent (`auditor`) is strictly pinned to its configured independent Auditor model
  // and must never allow switching to (or accidentally inheriting) the global default provider.
  if (isPinnedModelAgent(activeRole)) {
    const slot = routing.auditor || null;
    const slotPid = slot?.provider || '';
    const slotModel = slot?.model || '';
    const matchedProv = providers.find((p) => p.id === slotPid);
    const provLabel = matchedProv ? (matchedProv.label || matchedProv.id) : slotPid;
    const displayText = slotPid
      ? `深度审计固定 · ${provLabel}${slotModel ? ` · ${slotModel}` : ''}`
      : '深度审计固定 · 请在系统设置配置 Auditor 模型';
    const lockedHtml = `<option value="${esc(slotPid)}">${esc(displayText)}</option>`;
    if (selEl) {
      if (selEl.innerHTML !== lockedHtml) selEl.innerHTML = lockedHtml;
      selEl.value = slotPid;
      selEl.disabled = true;
      selEl.title = '深度审计 Auditor 固定使用系统设置中配置的独立审计模型，不跟随全局默认 Provider';
    }
    if (pickerBtnEl) {
      pickerBtnEl.disabled = true;
      pickerBtnEl.classList.remove('is-project-override');
      pickerBtnEl.title = '深度审计 Auditor 固定使用系统设置中配置的独立审计模型，不跟随全局默认 Provider';
    }
    if (pickerLabelEl) pickerLabelEl.textContent = displayText;
    if (projOverrideBtnEl) projOverrideBtnEl.classList.add('hidden');
    if (modelWrapEl) modelWrapEl.classList.add('hidden');
    void refreshComposerQuotaPill(slotPid, false);
    return;
  }

  if (selEl) {
    selEl.disabled = false;
    selEl.title = '选择执行 Provider（选定后再从右侧下拉选择模型；留默认则按系统设置中的角色路由执行）';
  }
  if (pickerBtnEl) {
    pickerBtnEl.disabled = false;
    pickerBtnEl.title = '点击先选择 Provider，再进入挑选该 Provider 支持的模型';
  }
  if (modelWrapEl) modelWrapEl.classList.remove('hidden');
  if (providers.length === 0) return;

  const effectiveOv = resolveComposerEffectiveOverride({
    agent,
    project,
    projects: state.projects,
    projectOverrides: state.projectProviderOverrides,
    roleRouting: routing,
    defaultProvider: state.defaultProvider,
    defaultModel: state.defaultModel,
  });
  const isProjectScoped = effectiveOv.scope === 'project';
  const isCeoScoped = effectiveOv.scope === 'ceo';
  const activeProjOverride = isProjectScoped ? resolveProjectProviderOverride(effectiveOv.projectId) : null;
  const scopeKey = `${agent?.key || ''}::${effectiveOv.scope}::${effectiveOv.projectId}`;
  const scopeChanged = scopeKey !== lastSyncedScopeKey;
  if (scopeChanged) {
    lastComposerOverrideSaveFailed = false;
    const errBanner = document.getElementById('composer-error-banner');
    const errText = document.getElementById('composer-error-text');
    if (errBanner && errText && String(errText.textContent || '').includes('保存会话路由覆盖失败')) {
      errBanner.classList.add('hidden');
      errText.textContent = '';
    }
  }
  const overrideJson = JSON.stringify({
    p: effectiveOv.defaultProvider || '',
    m: effectiveOv.defaultModel || '',
  });
  if (!composerOverrideSaveInFlight && (isProjectScoped || isCeoScoped) && (scopeChanged || overrideJson !== lastSyncedOverrideJson)) {
    state.selectedProviderId = effectiveOv.defaultProvider || '';
    state.selectedModelId = effectiveOv.defaultModel || '';
    lastSyncedScopeKey = scopeKey;
    lastSyncedOverrideJson = overrideJson;
  } else if (!isProjectScoped && !isCeoScoped && scopeChanged) {
    state.selectedProviderId = '';
    state.selectedModelId = '';
    lastSyncedScopeKey = scopeKey;
    lastSyncedOverrideJson = '';
  }

  const roleSlot = isSingleSessionAgent(activeRole) ? routing[activeRole] : null;
  const roleDefaultPid = roleSlot?.provider || state.defaultProvider || '';
  const roleDefaultProv = providers.find((p) => p.id === roleDefaultPid);
  const roleDefaultLabel = roleSlot?.provider
    ? `按默认 (${roleDefaultProv?.label || roleSlot.provider})`
    : `按默认 (${roleDefaultProv?.label || roleDefaultPid || '系统角色路由'})`;
  const optsHtml = [
    `<option value="">${esc(roleDefaultLabel)}</option>`,
    ...providers.map((p) => {
      const kindSpec = getProviderKindSpec(p.kind);
      const kindPrefix = kindSpec.kind === 'codex-oauth' ? '[Codex] ' : (kindSpec.kind === 'agy' ? '[AGY] ' : (kindSpec.kind === 'pi' ? '[Pi] ' : ''));
      const title = p.label || p.id;
      return `<option value="${esc(p.id)}">${esc(`${kindPrefix}${title}`)}${p.isDefault ? ' (全局默认)' : ''}</option>`;
    }),
  ].join('');
  if (selEl) {
    if (selEl.innerHTML !== optsHtml) {
      selEl.innerHTML = optsHtml;
    }
    const currentVal = state.selectedProviderId || '';
    if (currentVal && providers.some((p) => p.id === currentVal)) {
      selEl.value = currentVal;
    } else {
      selEl.value = '';
    }
  }
  const activeSelVal = (state.selectedProviderId && providers.some((p) => p.id === state.selectedProviderId))
    ? state.selectedProviderId
    : '';
  const effectiveProvId = activeSelVal || roleDefaultPid || state.defaultProvider;
  const effectiveProvObj = providers.find((p) => p.id === effectiveProvId);
  const fallbackModel = activeSelVal
    ? (providers.find((p) => p.id === activeSelVal)?.model || '')
    : (roleSlot?.model || state.defaultModel || effectiveProvObj?.model || '');
  const hasAnyScopeOverride = Boolean(
    effectiveOv.hasAnyProjectOverride || (isCeoScoped && effectiveOv.isOverridden)
  );
  const hasSelectionOverride = Boolean(activeSelVal || state.selectedModelId);
  if (pickerLabelEl) {
    const provDisplay = effectiveProvObj ? (effectiveProvObj.label || effectiveProvObj.id) : (effectiveProvId || '默认 Provider');
    const modelDisplay = state.selectedModelId || fallbackModel || '默认模型';
    pickerLabelEl.textContent = hasSelectionOverride
      ? `${provDisplay} · ${modelDisplay}`
      : `默认 · ${provDisplay} · ${modelDisplay}`;
  }
  if (pickerBtnEl) {
    pickerBtnEl.classList.toggle('is-project-override', hasAnyScopeOverride || hasSelectionOverride);
  }
  if (projOverrideBtnEl) {
    projOverrideBtnEl.classList.toggle('hidden', !hasAnyScopeOverride);
  }
  rebuildComposerModelOptions(effectiveProvId, state.selectedModelId || '', fallbackModel);
  void refreshComposerQuotaPill(effectiveProvId, false);
  renderComposerContextIndicator(agent);
}
export function renderComposerQueueBar(agent) {
  const bar = document.getElementById('composer-queue-bar');
  if (!bar) return;
  if (deferIfEditing(bar, () => renderComposerQueueBar(agent))) return;
  const isUserFacing = isUserFacingSessionAgent(agent);
  const items = isUserFacing
    ? (state.queuedPrompts || []).filter((q) => !q.agentKey || q.agentKey === agent.key)
    : [];
  if (items.length === 0) {
    bar.classList.add('hidden');
    bar.innerHTML = '';
    return;
  }
  bar.classList.remove('hidden');
  const mergeBtnHtml = items.length >= 2
    ? `<span class="queue-merge-hint">空槽时将自动合并发送</span><button type="button" class="subtle-btn" data-queue-merge="${esc(agent.key)}">合并为一条编辑</button>`
    : '';
  const rowsHtml = items.map((item, idx) => {
    if (state.editingQueueId === item.id) {
      return `<form class="queue-edit-form" data-queue-edit-form="${esc(item.id)}">
        <textarea class="queue-edit-input" name="text" rows="2">${esc(item.text)}</textarea>
        <div class="queue-item-actions">
          <button type="submit" class="subtle-btn primary-mini">保存</button>
          <button type="button" class="subtle-btn" data-queue-cancel-edit="1">取消</button>
        </div>
      </form>`;
    }
    return `<div class="queue-item-row" data-queue-id="${esc(item.id)}">
      <span class="queue-item-idx">#${idx + 1}</span>
      <span class="queue-item-text" title="${esc(item.text)}">${esc(item.text)}</span>
      <div class="queue-item-actions">
        <button type="button" class="subtle-btn" data-queue-edit="${esc(item.id)}">编辑</button>
        <button type="button" class="subtle-btn steer-mini" data-queue-steer="${esc(item.id)}" title="立即转为 Steer 抢占当前任务">立即 Steer</button>
        <button type="button" class="subtle-btn danger-mini" data-queue-delete="${esc(item.id)}">取消</button>
      </div>
    </div>`;
  }).join('');
  bar.innerHTML = `<div class="queue-bar-head"><span>待派发队列（${items.length}）</span><div class="queue-bar-head-actions">${mergeBtnHtml}</div></div><div class="queue-bar-list">${rowsHtml}</div>`;
}

const DEFAULT_CHAT_PLACEHOLDER = '输入消息或 /compact /clear /new...（Enter 发送，Shift+Enter 换行）';

export function buildAskExplicitDraft(ref) {
  const title = String(ref?.title || ref?.taskId || '当前任务').trim();
  const tid = String(ref?.taskId || '').trim();
  const ticketId = String(ref?.ticketId || '').trim();
  const ticketSeg = ticketId ? ` / Ticket ${ticketId}` : '';
  return `请使用工具查询任务「${title}」(${tid}${ticketSeg})的最新状态、执行进展与阻塞情况，并向我汇报。`;
}

export function renderComposerTargetRef() {
  if (typeof document === 'undefined') return;
  const box = document.getElementById('composer-target-ref');
  const chatInput = document.getElementById('chat-input');
  const ref = state.composerTargetRef || null;
  if (!box) return;
  if (!ref || !ref.taskId) {
    box.classList.add('hidden');
    box.innerHTML = '';
    if (chatInput && chatInput.getAttribute('data-default-placeholder')) {
      chatInput.placeholder = chatInput.getAttribute('data-default-placeholder') || DEFAULT_CHAT_PLACEHOLDER;
    }
    return;
  }
  const modeLabel = ref.mode === 'instruct' ? '指示处理' : '询问交互';
  const modeCls = ref.mode === 'instruct' ? 'is-instruct' : 'is-ask';
  const shortId = String(ref.taskId || '').slice(0, 14);
  const titleText = String(ref.title || shortId || '任务').trim();
  const ticketSeg = ref.ticketId ? ` · Ticket ${String(ref.ticketId).slice(0, 14)}` : '';
  box.innerHTML = `<div class="composer-target-ref-pill ${modeCls}">
    <span class="composer-target-ref-mode">${esc(modeLabel)}</span>
    <span class="composer-target-ref-title" title="${esc(titleText)}">${esc(titleText)}</span>
    <code class="composer-target-ref-id">${esc(shortId)}${esc(ticketSeg)}</code>
    <button type="button" class="composer-target-ref-clear" data-clear-composer-ref="1" aria-label="清除目标任务引用" title="清除引用">✕</button>
  </div>`;
  box.classList.remove('hidden');
  if (chatInput) {
    if (!chatInput.getAttribute('data-default-placeholder')) {
      chatInput.setAttribute('data-default-placeholder', chatInput.placeholder || DEFAULT_CHAT_PLACEHOLDER);
    }
    if (ref.mode === 'instruct') {
      chatInput.placeholder = `输入你对「${titleText}」的处理指示（Enter 发送）…`;
    } else {
      chatInput.placeholder = chatInput.getAttribute('data-default-placeholder') || DEFAULT_CHAT_PLACEHOLDER;
    }
  }
}

export function setComposerTargetRef(ref, { prefillText = null, focusInput = true } = {}) {
  state.composerTargetRef = ref && ref.taskId
    ? {
        mode: ref.mode === 'instruct' ? 'instruct' : 'ask',
        taskId: String(ref.taskId),
        rootTaskId: String(ref.rootTaskId || ref.taskId || ''),
        ticketId: String(ref.ticketId || ''),
        title: String(ref.title || ref.taskId || ''),
        agentKey: String(ref.agentKey || ''),
      }
    : null;
  renderComposerTargetRef();
  if (typeof document === 'undefined') return;
  const chatInput = document.getElementById('chat-input');
  if (!chatInput) return;
  if (typeof prefillText === 'string') {
    chatInput.value = prefillText;
    chatInput.style.height = 'auto';
    const next = Math.min(Math.max(chatInput.scrollHeight || 44, 44), 160);
    chatInput.style.height = `${next}px`;
  }
  if (focusInput) {
    chatInput.focus();
    const len = chatInput.value?.length || 0;
    try {
      chatInput.setSelectionRange(len, len);
    } catch {
      // ignore on non-selectable test stubs
    }
  }
}

export function clearComposerTargetRef() {
  state.composerTargetRef = null;
  renderComposerTargetRef();
}

export function captureWaitingInputFocus(container) {
  if (!container) return null;
  const active = document.activeElement;
  if (!active || (active.tagName !== 'INPUT' && active.tagName !== 'TEXTAREA') || !container.contains(active)) return null;
  const form = active.closest('form[data-waiting-task]');
  const taskId = form?.getAttribute('data-waiting-task') || null;
  const approvalCard = active.closest('.task-approval-card[data-approval-task]');
  const approvalTaskId = approvalCard?.getAttribute('data-approval-task') || null;
  if (taskId && typeof active.value === 'string') {
    state.waitingDrafts.set(taskId, active.value);
  }
  return {
    el: active,
    taskId,
    approvalTaskId,
    value: typeof active.value === 'string' ? active.value : '',
    selectionStart: typeof active.selectionStart === 'number' ? active.selectionStart : (active.value?.length || 0),
    selectionEnd: typeof active.selectionEnd === 'number' ? active.selectionEnd : (active.value?.length || 0),
  };
}

export function restoreWaitingInputFocus(container, focusInfo) {
  if (!container || !focusInfo) return;
  const target = focusInfo.taskId
    ? container.querySelector(`form[data-waiting-task="${CSS.escape(focusInfo.taskId)}"] textarea, form[data-waiting-task="${CSS.escape(focusInfo.taskId)}"] input`)
    : (focusInfo.approvalTaskId
      ? container.querySelector(`.task-approval-card[data-approval-task="${CSS.escape(focusInfo.approvalTaskId)}"] .approval-note-input`)
      : null);
  if (!target) return;
  if (typeof focusInfo.value === 'string' && target.value !== focusInfo.value) {
    target.value = focusInfo.value;
  }
  target.focus({ preventScroll: true });
  try {
    target.setSelectionRange(focusInfo.selectionStart, focusInfo.selectionEnd);
  } catch {
    // ignore selection error on non-selectable input
  }
}
