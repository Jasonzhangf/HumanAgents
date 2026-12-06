/**
 * Components layer: sole owner of the provider settings tab and provider access controls.
 * Exports createProviderTab for the settings modal composition path.
 */

import { apiClient } from '../../api/client.js';
import { esc } from '../../operators/task-tree.js';
import { formatDurationMs } from '../../operators/shell-tool.js';
import { createPoolListRenderer } from './provider/pool-list.js';
import { createOAuthPanel } from './provider/oauth-panel.js';
import { createRoleDefaultsBinder } from './provider/role-defaults.js';

function createProviderState(shared, { modal, renderModal, onChanged, stopOAuthPolling }) {
  const providerState = {
    shared,
    modal,
    renderModal,
    onChanged,
    stopOAuthPolling,
    apiClient,
    esc,
    formatDurationMs,
  };
  let cardMode = null;
  let editingId = null;
  let draft = null;
  let codexStep = 1;
  let codexAuthState = null;
  let probeState = null;
  let probeSelectedModel = '';
  let runDiscoverForDraft = null;
  let rowProbeResults = {};
  let rowQuotaMap = {};
  let discoverBusy = false;
  let discoverNote = '';
  let showHeaders = false;
  let routingDraft = null;
  for (const [key, read, write] of [
    ['cardMode', () => cardMode, (value) => { cardMode = value; }],
    ['editingId', () => editingId, (value) => { editingId = value; }],
    ['draft', () => draft, (value) => { draft = value; }],
    ['codexStep', () => codexStep, (value) => { codexStep = value; }],
    ['codexAuthState', () => codexAuthState, (value) => { codexAuthState = value; }],
    ['probeState', () => probeState, (value) => { probeState = value; }],
    ['probeSelectedModel', () => probeSelectedModel, (value) => { probeSelectedModel = value; }],
    ['rowProbeResults', () => rowProbeResults, (value) => { rowProbeResults = value; }],
    ['rowQuotaMap', () => rowQuotaMap, (value) => { rowQuotaMap = value; }],
    ['discoverBusy', () => discoverBusy, (value) => { discoverBusy = value; }],
    ['discoverNote', () => discoverNote, (value) => { discoverNote = value; }],
    ['showHeaders', () => showHeaders, (value) => { showHeaders = value; }],
    ['routingDraft', () => routingDraft, (value) => { routingDraft = value; }],
    ['runDiscoverForDraft', () => runDiscoverForDraft, (value) => { runDiscoverForDraft = value; }],
  ]) Object.defineProperty(providerState, key, { enumerable: true, get: read, set: write });

  Object.assign(providerState, {
    makeEmptyDraft: (kind = 'codex-oauth') => ({
      id: kind === 'codex-oauth' ? 'codex-oauth' : '',
      kind,
      label: kind === 'codex-oauth' ? 'Codex OAuth 订阅' : '',
      enabled: true,
      protocol: kind === 'codex-oauth' ? 'codex-responses' : 'anthropic',
      baseUrl: kind === 'codex-oauth' ? 'https://chatgpt.com/backend-api' : 'http://127.0.0.1:4444',
      apiKey: '',
      hasApiKey: false,
      models: [],
      headers: [],
      effort: kind === 'agy' ? 'medium' : '',
      promptMode: kind === 'agy' ? 'humanagent' : '',
      customSystemPrompt: '',
    }),
    headersArrayToMap: (arr) => {
      const out = {};
      for (const row of (arr || [])) {
        const k = String(row?.k || '').trim();
        const v = String(row?.v || '').trim();
        if (k) out[k] = v;
      }
      return out;
    },
    modelsForProvider: (pool, pid) => {
      const list = [];
      if (draft && draft.id === pid && Array.isArray(draft.models) && draft.models.length > 0) {
        for (const m of draft.models) {
          if (m && !list.includes(m)) list.push(m);
        }
      }
      const entry = pool.find((p) => p.id === pid);
      if (entry) {
        for (const m of (Array.isArray(entry.models) ? entry.models : [])) {
          if (m && !list.includes(m)) list.push(m);
        }
        if (entry.model && !list.includes(entry.model)) list.unshift(entry.model);
      }
      return list;
    },
    formatResetAfter: (secs) => {
      const n = Number(secs);
      if (!Number.isFinite(n) || n <= 0) return '';
      const days = Math.floor(n / 86400);
      const hours = Math.floor((n % 86400) / 3600);
      const mins = Math.floor((n % 3600) / 60);
      if (days > 0) return `${days}天${hours}小时后重置`;
      if (hours > 0) return `${hours}小时${mins}分钟后重置`;
      return `${Math.max(1, mins)}分钟后重置`;
    },
    formatWindowLabel: (secs) => {
      const n = Number(secs);
      if (!Number.isFinite(n) || n <= 0) return '额度窗口';
      if (n >= 86400 * 6) return '周额度';
      if (n >= 3600 * 4 && n <= 3600 * 6) return '5h 额度';
      if (n >= 86400) return `${Math.round(n / 86400)}天额度`;
      return `${Math.round(n / 3600)}h 额度`;
    },
    renderQuotaBarHtml: (q) => {
      if (!q) return '';
      if (q.loading) {
        return '<div class="muted" style="margin-top:5px;font-size:11px;">正在拉取实时订阅额度…</div>';
      }
      if (q.error) {
        return `<div style="margin-top:5px;font-size:11px;color:#fca5a5;">额度查询失败：${esc(q.error)}</div>`;
      }
      if (!q.supported) return '';
      const plan = q.planType ? String(q.planType).toUpperCase() : '';
      const wins = [q.secondaryWindow, q.primaryWindow].filter((w) => w && typeof w.usedPercent === 'number');
      const winHtml = wins.map((w) => {
        const used = Math.max(0, Math.min(100, Math.round(w.usedPercent)));
        const rem = 100 - used;
        const barColor = used >= 90 ? '#ef4444' : (used >= 70 ? '#f59e0b' : '#22c55e');
        const resetTxt = providerState.formatResetAfter(w.resetAfterSeconds);
        return `<div style="display:flex;align-items:center;gap:8px;font-size:11px;">
          <span style="min-width:54px;color:#cbd5e1;">${esc(providerState.formatWindowLabel(w.windowSeconds))}</span>
          <div style="flex:1;max-width:150px;height:6px;border-radius:999px;background:rgba(255,255,255,0.1);overflow:hidden;">
            <div style="width:${used}%;height:100%;background:${barColor};"></div>
          </div>
          <span style="color:${barColor};font-weight:600;">已用 ${used}%（剩余 ${rem}%）</span>
          ${resetTxt ? `<span class="muted">${esc(resetTxt)}</span>` : ''}
        </div>`;
      }).join('');
      let creditsTxt = '';
      if (q.credits?.unlimited) {
        creditsTxt = 'Credits：无限制';
      } else if (q.credits?.hasCredits && q.credits?.balance) {
        const num = Number(q.credits.balance);
        creditsTxt = `Credits 余额：${Number.isFinite(num) ? num.toFixed(2) : q.credits.balance}`;
      }
      return `<div style="margin-top:6px;padding:6px 8px;border-radius:6px;background:rgba(255,255,255,0.03);border:1px solid rgba(255,255,255,0.07);display:flex;flex-direction:column;gap:4px;">
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:11px;">
          ${plan ? `<span style="padding:0 5px;border-radius:4px;background:rgba(99,102,241,0.22);color:#c7d2fe;font-weight:600;">${esc(plan)}</span>` : ''}
          ${q.limitReached ? '<span style="color:#f87171;font-weight:600;">已触及限额</span>' : '<span style="color:#86efac;">额度可用</span>'}
          ${creditsTxt ? `<span class="muted">· ${esc(creditsTxt)}</span>` : ''}
        </div>
        ${winHtml}
      </div>`;
    },
  });
  return providerState;
}

export function createProviderTab(shared, options) {
  const state = createProviderState(shared, options);
  const renderProvidersBody = createPoolListRenderer(state);
  const bindOAuthPanel = createOAuthPanel(state);
  const bindRoleDefaults = createRoleDefaultsBinder(state);

  const bind = (result) => {
    bindOAuthPanel(result);
    bindRoleDefaults(result);
  };

  return { renderProvidersBody, bind };
}
