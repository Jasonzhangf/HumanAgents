/**
 * Components layer: sole owner of the provider settings tab state and minimal quota formatting.
 * Exports createProviderTab for the settings modal composition path.
 */

import { apiClient } from '../../api/client.js';
import { esc } from '../../operators/task-tree.js';
import { formatDurationMs } from '../../operators/shell-tool.js';
import { makeEmptyProviderDraft } from '../../operators/provider-kind-table.js';
import { createPoolListRenderer } from './provider/pool-list.js';
import { createOAuthPanel } from './provider/oauth-panel.js';
import { createRoleDefaultsBinder } from './provider/role-defaults.js';

function createProviderState(shared, { modal, renderModal, onChanged, stopOAuthPolling, initialRoutingScope = 'global' }) {
  return {
    shared,
    modal,
    renderModal,
    onChanged,
    stopOAuthPolling,
    apiClient,
    esc,
    formatDurationMs,
    cardMode: null,
    editingId: null,
    draft: null,
    codexAuthState: null,
    probeState: null,
    probeSelectedModel: '',
    runDiscoverForDraft: null,
    rowProbeResults: {},
    rowQuotaMap: {},
    rowDiscoverBusy: {},
    rowDiscoverResults: {},
    discoverAllBusy: false,
    probeAllBusy: false,
    discoverBusy: false,
    discoverNote: '',
    showHeaders: false,
    showAdvancedEditor: false,
    showMoreRoles: false,
    activePopover: null,
    routingScope: initialRoutingScope || 'global',
    activeSection: 'routing',
    routingDraft: null,
    savingSlotKey: '',
    slotErrors: {},
    saveBusy: false,
    saveFeedback: null,
    routingSaveBusy: false,
    routingFeedback: null,
    makeEmptyDraft: makeEmptyProviderDraft,
    headersArrayToMap: (arr) => {
      const out = {};
      for (const row of (arr || [])) {
        const k = String(row?.k || '').trim();
        const v = String(row?.v || '').trim();
        if (k) out[k] = v;
      }
      return out;
    },
    modelsForProvider(pool, pid) {
      const list = [];
      if (this.draft?.id === pid && Array.isArray(this.draft.models)) {
        for (const m of this.draft.models) if (m && !list.includes(m)) list.push(m);
      }
      const entry = (pool || []).find((p) => p.id === pid);
      if (entry) {
        for (const m of (Array.isArray(entry.models) ? entry.models : [])) {
          if (m && !list.includes(m)) list.push(m);
        }
        if (entry.model && !list.includes(entry.model)) list.unshift(entry.model);
      }
      return list;
    },
    formatWindowLabel: (secs) => {
      const n = Number(secs);
      if (!Number.isFinite(n) || n <= 0) return '额度';
      if (n >= 86400 * 6) return '周剩';
      if (n >= 3600 * 4 && n <= 3600 * 6) return '5h剩';
      return '剩';
    },
    formatCompactQuotaSummary(q) {
      if (!q) return '';
      if (q.loading) return '检测中…';
      if (q.error) return '额度失败';
      if (!q.supported) return '';
      const parts = [];
      if (q.planType) parts.push(String(q.planType).toUpperCase());
      const w = (typeof q.secondaryWindow?.usedPercent === 'number' ? q.secondaryWindow : null)
        || (typeof q.primaryWindow?.usedPercent === 'number' ? q.primaryWindow : null);
      if (w) {
        const rem = Math.max(0, Math.min(100, Math.round(100 - w.usedPercent)));
        parts.push(`${this.formatWindowLabel(w.windowSeconds)} ${rem}%`);
      } else if (q.limitReached) {
        parts.push('已限额');
      } else {
        parts.push('可用');
      }
      return parts.join(' · ');
    },
    renderQuotaBarHtml(q) {
      const txt = this.formatCompactQuotaSummary(q);
      if (!txt) return '';
      const color = q?.limitReached || q?.error ? '#fca5a5' : 'rgba(244,244,245,0.72)';
      return `<span class="prov-quota-inline" style="color:${color};">${esc(txt)}</span>`;
    },
  };
}

export function createProviderTab(shared, options) {
  const state = createProviderState(shared, options);
  const renderProvidersBody = createPoolListRenderer(state);
  const bindOAuthPanel = createOAuthPanel(state);
  const bindRoleDefaults = createRoleDefaultsBinder(state);
  return {
    renderProvidersBody,
    bind: (result) => {
      bindOAuthPanel(result);
      bindRoleDefaults(result);
    },
  };
}
