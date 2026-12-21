/**
 * Events layer: sole owner of settings, account, vault, and memory-center event delegation.
 * Driven by declarative `MEMORY_ACTION_TABLE`, `SETTINGS_ACTION_TABLE`, and `ACCOUNT_ACTION_TABLE`.
 */

import { apiClient } from '../api/client.js';
import { state, findCurrentSelection } from '../state/store.js';
import {
  refreshComposerQuotaPill,
  syncProviderSelector,
  getModelsForProvider,
  resolveProjectProviderOverride,
  rebuildComposerModelOptions,
  setComposerOverrideSaveInFlight,
  setComposerOverrideSavePromise,
  setLastComposerOverrideSaveFailed,
  mergePoolModelsIntoProviders,
} from '../views/session-view.js';
import {
  planComposerRoutingPersist,
  resolveComposerEffectiveOverride,
} from '../operators/composer-routing-chips.js';
import { isGlobalProjectId } from '../operators/agent-identity.js';
import { openComposerProviderPicker } from '../components/composer-provider-picker.js';
import { isSingleSessionAgent } from '../operators/op-table.js';
import { runUiEffect } from '../operators/ui-effect-table.js';
import {
  buildPhaseDispatcher,
  copyTextWithFallback,
  withBusyButton,
} from '../operators/dom-action-table.js';

const openSettingsModal = async (...args) => (await import('../components/settings-modal.js')).openSettingsModal(...args);
const renderMemoryApprovalsView = async (...args) => (await import('../views/memory-approvals.js')).renderMemoryApprovalsView(...args);
const renderMemoryApprovalsFromData = async (...args) => (await import('../views/memory-approvals.js')).renderMemoryApprovalsFromData(...args);
const openPanel = async (...args) => (await import('../views/inspector-panels.js')).openPanel(...args);

const RECONCILE_PENDING_LABELS = {
  fix_code: '正在报 Bug...',
  update_memory: '派发修订中...',
};

function readAutoRejectFlag() {
  try {
    return localStorage.getItem('ha_mem_auto_reject') === '1';
  } catch {
    return false;
  }
}

function ensureSelectedMemorySet() {
  if (!(state.selectedMemoryReviewIds instanceof Set)) {
    state.selectedMemoryReviewIds = new Set();
  }
  return state.selectedMemoryReviewIds;
}

export function registerSettingsEvents(ctx) {
  const { els, refreshAll } = ctx;
  const { projectOverviewEl } = els;

  const rerenderMemoryIfActive = async (force = false) => {
    if (state.viewMode === 'memory-approvals') {
      await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, force);
    }
  };

  const redrawMemoryFromCache = async () => {
    if (state.viewMode !== 'memory-approvals') return;
    const scopeKey = state.memoryApprovalProjId ? `proj:${state.memoryApprovalProjId}` : 'global';
    if (state.lastMemoryCenterData?.scopeKey === scopeKey) {
      await renderMemoryApprovalsFromData(projectOverviewEl, state.memoryApprovalProjId, state.lastMemoryCenterData, { forceRedraw: true });
    } else {
      await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
    }
  };

  const providerSelect = document.getElementById('provider-select');
  const modelSelect = document.getElementById('model-select');
  const providerPickerBtn = document.getElementById('composer-provider-picker-btn');
  const projectOverrideBtn = document.getElementById('composer-project-override-btn');
  const showComposerRoutingError = (msg) => {
    const banner = document.getElementById('composer-error-banner');
    const textEl = document.getElementById('composer-error-text');
    if (banner && textEl) {
      textEl.textContent = String(msg || '保存会话路由覆盖失败');
      banner.classList.remove('hidden');
    }
  };
  const hideComposerRoutingError = () => {
    const banner = document.getElementById('composer-error-banner');
    const textEl = document.getElementById('composer-error-text');
    if (banner) banner.classList.add('hidden');
    if (textEl) textEl.textContent = '';
  };
  const persistComposerProjectProviderOverride = async () => {
    const { agent, project } = findCurrentSelection();
    const plan = planComposerRoutingPersist({
      agent,
      project,
      projects: state.projects,
      selectedProviderId: state.selectedProviderId || '',
      selectedModelId: state.selectedModelId || '',
      projectOverrides: state.projectProviderOverrides,
      roleRouting: state.roleRouting,
    });
    if (plan.action === 'noop' || !plan.payload) return;
    setComposerOverrideSaveInFlight(true);
    const savePromise = (async () => {
      try {
        const res = await apiClient.updateProviderDefaults(plan.payload);
        if (!res || res.aborted || res.ok === false) {
          if (res?.aborted) return;
          const errMsg = res?.error || res?.message || '保存会话路由覆盖失败';
          setLastComposerOverrideSaveFailed(true);
          showComposerRoutingError(errMsg);
          const fallback = resolveComposerEffectiveOverride({
            agent,
            project,
            projects: state.projects,
            projectOverrides: state.projectProviderOverrides,
            roleRouting: state.roleRouting,
            defaultProvider: state.defaultProvider,
            defaultModel: state.defaultModel,
          });
          state.selectedProviderId = fallback.defaultProvider || '';
          state.selectedModelId = fallback.defaultModel || '';
          return;
        }
        if (res.projectOverrides && typeof res.projectOverrides === 'object') {
          state.projectProviderOverrides = res.projectOverrides;
        }
        if (res.subagentDefaults && typeof res.subagentDefaults === 'object') {
          state.roleRouting = res.subagentDefaults;
        }
        if (Array.isArray(res.pool)) {
          state.providerPool = res.pool;
        }
        setLastComposerOverrideSaveFailed(false);
        hideComposerRoutingError();
        const synced = resolveComposerEffectiveOverride({
          agent,
          project,
          projects: state.projects,
          projectOverrides: state.projectProviderOverrides,
          roleRouting: state.roleRouting,
          defaultProvider: state.defaultProvider,
          defaultModel: state.defaultModel,
        });
        state.selectedProviderId = synced.defaultProvider || '';
        state.selectedModelId = synced.defaultModel || '';
      } catch (err) {
        setLastComposerOverrideSaveFailed(true);
        showComposerRoutingError(`保存会话路由覆盖失败：${err?.message || err}`);
        const fallback = resolveComposerEffectiveOverride({
          agent,
          project,
          projects: state.projects,
          projectOverrides: state.projectProviderOverrides,
          roleRouting: state.roleRouting,
          defaultProvider: state.defaultProvider,
          defaultModel: state.defaultModel,
        });
        state.selectedProviderId = fallback.defaultProvider || '';
        state.selectedModelId = fallback.defaultModel || '';
      } finally {
        setComposerOverrideSaveInFlight(false);
        setComposerOverrideSavePromise(null);
        syncProviderSelector();
      }
    })();
    setComposerOverrideSavePromise(savePromise);
    return savePromise;
  };
  providerPickerBtn?.addEventListener('click', () => {
    if (providerPickerBtn.disabled) return;
    const { agent, project } = findCurrentSelection();
    const activeProjectId = String(project?.id || agent?.projectId || '').trim();
    const activeRole = agent?.role || '';
    const routing = state.roleRouting || {};
    const roleSlot = isSingleSessionAgent(activeRole) ? routing[activeRole] : null;
    const effDefaultProvId = roleSlot?.provider || state.defaultProvider || '';
    const effDefaultModelId = roleSlot?.model || state.defaultModel || '';
    const effectiveOv = resolveComposerEffectiveOverride({
      agent,
      project,
      projects: state.projects,
      projectOverrides: state.projectProviderOverrides,
      roleRouting: routing,
      defaultProvider: state.defaultProvider,
      defaultModel: state.defaultModel,
    });
    const activeOverride = effectiveOv.isOverridden ? effectiveOv : null;
    openComposerProviderPicker({
      providers: Array.isArray(state.providers) ? state.providers : [],
      providerPool: Array.isArray(state.providerPool) ? state.providerPool : [],
      activeProjectId,
      activeProjectName: project?.name || activeProjectId,
      routingScope: effectiveOv.scope,
      activeOverride,
      selectedProviderId: state.selectedProviderId || '',
      selectedModelId: state.selectedModelId || '',
      effectiveDefaultProviderId: effDefaultProvId,
      effectiveDefaultModelId: effDefaultModelId,
      onPoolUpdated: (nextPool) => {
        if (Array.isArray(nextPool)) {
          state.providerPool = nextPool;
          state.providers = mergePoolModelsIntoProviders(state.providers, nextPool);
        }
      },
      onOpenProjectSettings: (pid) => {
        const isGlobal = !pid || isGlobalProjectId(pid);
        void openSettingsModal({
          tab: 'providers',
          routingScope: isGlobal ? 'ceo' : pid,
          onChanged: refreshAll,
        });
      },
      onSelect: ({ providerId, modelId }) => {
        const nextProv = providerId || '';
        const nextModel = modelId || '';
        state.selectedProviderId = nextProv;
        state.selectedModelId = nextModel;
        const effectiveProv = nextProv || effDefaultProvId;
        const fallbackModel = nextProv ? '' : effDefaultModelId;
        rebuildComposerModelOptions(effectiveProv, nextModel, fallbackModel);
        syncProviderSelector();
        void refreshComposerQuotaPill(effectiveProv, false);
        void persistComposerProjectProviderOverride();
      },
    });
  });
  projectOverrideBtn?.addEventListener('click', () => {
    const { agent, project } = findCurrentSelection();
    const activeProjectId = String(project?.id || agent?.projectId || '').trim();
    const isGlobal = !activeProjectId || isGlobalProjectId(activeProjectId);
    void openSettingsModal({
      tab: 'providers',
      routingScope: isGlobal ? 'ceo' : activeProjectId,
      onChanged: refreshAll,
    });
  });
  providerSelect?.addEventListener('change', () => {
    const nextProv = providerSelect.value || '';
    state.selectedProviderId = nextProv;
    const { agent } = findCurrentSelection();
    const roleSlot = agent?.role && state.roleRouting ? state.roleRouting[agent.role] : null;
    const effectiveProv = nextProv || roleSlot?.provider || state.defaultProvider || '';
    const avail = getModelsForProvider(effectiveProv);
    if (!nextProv) {
      state.selectedModelId = '';
    } else if (state.selectedModelId && !avail.includes(state.selectedModelId)) {
      state.selectedModelId = '';
    }
    const fallbackModel = nextProv
      ? ''
      : (roleSlot?.model || state.defaultModel || '');
    rebuildComposerModelOptions(effectiveProv, state.selectedModelId, fallbackModel);
    void refreshComposerQuotaPill(effectiveProv, false);
    void persistComposerProjectProviderOverride();
  });
  modelSelect?.addEventListener('change', () => {
    state.selectedModelId = modelSelect.value || '';
    void persistComposerProjectProviderOverride();
  });
  document.getElementById('provider-quota-pill')?.addEventListener('click', () => {
    const pid = state.selectedProviderId || providerSelect?.value || state.defaultProvider || '';
    if (pid) void refreshComposerQuotaPill(pid, true);
  });

  let memSearchTimer = null;
  const scheduleMemSearch = (inp, delayMs) => {
    state.memoryCenterSearch = inp.value || '';
    if (memSearchTimer) clearTimeout(memSearchTimer);
    memSearchTimer = setTimeout(() => { void redrawMemoryFromCache(); }, delayMs);
  };

  projectOverviewEl?.addEventListener('input', (e) => {
    const inboxNoteInp = e.target.closest?.('input[data-inbox-item-note]');
    if (inboxNoteInp) {
      const tid = inboxNoteInp.getAttribute('data-inbox-item-note');
      if (tid) {
        if (!state.inboxDrafts) state.inboxDrafts = new Map();
        const prev = state.inboxDrafts.get(tid) || { decision: 'approve', selectedOption: '', note: '' };
        state.inboxDrafts.set(tid, { ...prev, note: inboxNoteInp.value || '' });
      }
      return;
    }
    const memNoteInp = e.target.closest?.('input[data-mem-note]');
    if (memNoteInp) {
      const cid = memNoteInp.getAttribute('data-mem-note');
      if (cid) {
        if (!state.memoryDraftNotes) state.memoryDraftNotes = new Map();
        state.memoryDraftNotes.set(cid, memNoteInp.value || '');
      }
      return;
    }
    const searchInp = e.target.closest?.('input[data-mem-search]');
    if (searchInp && !e.isComposing) scheduleMemSearch(searchInp, 180);
  });
  projectOverviewEl?.addEventListener('compositionend', (e) => {
    const searchInp = e.target.closest?.('input[data-mem-search]');
    if (searchInp) scheduleMemSearch(searchInp, 120);
  });

  const MEMORY_ACTION_TABLE = [
    ['button[data-mem-refresh]', async () => {
      await rerenderMemoryIfActive(true);
    }],
    ['button[data-mem-open-doc]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const docPath = btn.getAttribute('data-mem-open-doc') || '';
      const cwd = btn.getAttribute('data-mem-doc-cwd') || '';
      if (!docPath) return;
      await openPanel('doc', { path: docPath, cwd }, els);
    }],
    ['button[data-copy-mem]', async (btn) => {
      const card = btn.closest('.mem-cand-row');
      const text = String(card?.querySelector('.mem-copy-source')?.value || card?.querySelector('.mem-cand-body')?.textContent || '').trim();
      if (!text) return;
      const copied = await copyTextWithFallback(text);
      btn.textContent = copied ? '已复制' : '复制失败';
      setTimeout(() => { btn.textContent = '复制'; }, 1600);
    }],
    ['button[data-mem-tab]', async (btn) => {
      const tab = btn.getAttribute('data-mem-tab');
      if (tab === 'pending' || tab === 'stored') {
        state.memoryCenterTab = tab;
        await redrawMemoryFromCache();
      }
    }],
    ['input[data-mem-check]', async (inp, e) => {
      e.stopPropagation();
      const cid = inp.getAttribute('data-mem-check');
      const set = ensureSelectedMemorySet();
      if (cid) {
        if (inp.checked) set.add(cid);
        else set.delete(cid);
      }
      await redrawMemoryFromCache();
    }],
    ['input[data-mem-select-all]', async (inp, e) => {
      e.stopPropagation();
      const set = ensureSelectedMemorySet();
      set.clear();
      if (inp.checked) {
        for (const id of (state.lastMemoryCenterFlatIds || [])) {
          if (id) set.add(id);
        }
      }
      await redrawMemoryFromCache();
    }],
    ['button[data-run-memory-reconcile]', async (btn) => {
      await withBusyButton(btn, '启动核对中...', async () => {
        await runUiEffect('memory.reconcile', { projectId: state.memoryApprovalProjId || null }, ctx).catch(() => {});
        await rerenderMemoryIfActive(true);
      });
    }],
    ['button[data-reconcile-resolve]', async (btn) => {
      const cid = btn.getAttribute('data-reconcile-resolve');
      const action = btn.getAttribute('data-reconcile-action');
      if (!cid || !action) return;
      const note = btn.closest('.mem-reconcile-card')?.querySelector('.mem-reconcile-note')?.value?.trim() || '';
      await withBusyButton(btn, RECONCILE_PENDING_LABELS[action] || '处理中...', async () => {
        await runUiEffect('memory.resolve_conflict', { conflictId: cid, action, note }, ctx).catch(() => {});
        await rerenderMemoryIfActive(true);
      });
    }],
    ['button[data-toggle-mem-auto-review]', async () => {
      try {
        localStorage.setItem('ha_mem_auto_reject', readAutoRejectFlag() ? '0' : '1');
      } catch {}
      await redrawMemoryFromCache();
    }],
    ['button[data-review-selected-mem], button[data-review-all-mem]', async (btn) => {
      const isSelectedOnly = btn.hasAttribute('data-review-selected-mem');
      const ids = (isSelectedOnly
        ? Array.from(ensureSelectedMemorySet())
        : (Array.isArray(state.lastMemoryCenterFlatIds) ? state.lastMemoryCenterFlatIds : [])
      ).filter(Boolean);
      if (isSelectedOnly && ids.length === 0) {
        await redrawMemoryFromCache();
        return;
      }
      await withBusyButton(btn, `并发派发中 (${ids.length})...`, async () => {
        await runUiEffect('memory.batch_review', { ids, decision: readAutoRejectFlag() }, ctx);
        if (isSelectedOnly) ensureSelectedMemorySet().clear();
        await rerenderMemoryIfActive(true);
      });
    }],
    ['button[data-review-mem]', async (btn) => {
      const cid = btn.getAttribute('data-review-mem');
      if (!cid) return;
      await withBusyButton(btn, '审计中...', async () => {
        await runUiEffect('memory.review', { candidateId: cid, decision: readAutoRejectFlag() }, ctx).catch(() => {});
        await rerenderMemoryIfActive(true);
      });
    }],
    ['button[data-approve-mem]', async (btn) => {
      const cid = btn.getAttribute('data-approve-mem');
      if (!cid) return;
      await withBusyButton(btn, '入库中...', async () => {
        await runUiEffect('memory.approve', { candidateId: cid }, ctx);
        state.memoryDraftNotes?.delete(cid);
        await rerenderMemoryIfActive(true);
      });
    }],
    ['button[data-remove-mem]', async (btn) => {
      const cid = btn.getAttribute('data-remove-mem');
      if (!cid) return;
      await withBusyButton(btn, null, async () => {
        state.hasUnflushedMemoryRejections = true;
        await runUiEffect('memory.remove', { candidateId: cid }, ctx);
        state.memoryDraftNotes?.delete(cid);
        await rerenderMemoryIfActive(true);
      });
    }],
    ['button[data-apply-audit-revise]', async (btn) => {
      const cid = btn.getAttribute('data-apply-audit-revise');
      const card = btn.closest('.mem-cand-row');
      const auditReason = String(card?.querySelector('.mem-audit-reason-source')?.value || '').trim();
      const extraInput = String(card?.querySelector('.mem-comment-input')?.value || '').trim();
      const combined = [
        auditReason ? `独立深度审计意见：\n${auditReason}` : '',
        extraInput ? `用户补充意见：${extraInput}` : '',
      ].filter(Boolean).join('\n\n') || '请按独立深度审计建议重新提炼高级抽象并修正归属。';
      const origText = btn.textContent;
      btn.disabled = true;
      btn.textContent = '已发回记忆 Agent...';
      try {
        await apiClient.reviseMemory(cid, combined);
        state.memoryDraftNotes?.delete(cid);
        await rerenderMemoryIfActive(true);
        await refreshAll();
      } catch (err) {
        btn.disabled = false;
        btn.textContent = origText;
        alert(`打回重整失败：${err?.message || err}`);
      }
    }],
    ['button[data-revise-mem]', async (btn) => {
      const cid = btn.getAttribute('data-revise-mem');
      const input = btn.closest('.mem-cand-row')?.querySelector('.mem-comment-input');
      const comment = String(input?.value || '').trim();
      if (!comment) {
        if (input) {
          input.focus();
          input.placeholder = '请先输入修改意见，再点击打回重整';
        }
        return;
      }
      if (!cid) return;
      await withBusyButton(btn, '重整中...', async () => {
        await apiClient.reviseMemory(cid, comment);
        state.memoryDraftNotes?.delete(cid);
        await rerenderMemoryIfActive(true);
        await refreshAll();
      });
    }],
  ];

  const openModalTab = (tab) => (_btn, e) => {
    e.preventDefault();
    e.stopPropagation();
    void openSettingsModal({ tab, onChanged: refreshAll });
  };

  const SETTINGS_ACTION_TABLE = [
    ['[data-switch-ui-v2]', (_btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const projId = String(state.projId || 'global').trim() || 'global';
      const agentKey = String(state.agentKey || 'global:ceo').trim() || 'global:ceo';
      const qs = new URLSearchParams({ project: projId, agent: agentKey });
      window.location.assign(`/v2/?${qs.toString()}`);
    }],
    ['[data-open-settings-modal]', (btn, e) => openModalTab(btn.getAttribute('data-open-settings-modal') || 'providers')(btn, e)],
    ['button[data-open-providers-modal]', openModalTab('providers')],
  ];

  const ACCOUNT_ACTION_TABLE = [
    ['button[data-open-account-modal]', openModalTab('account')],
  ];

  return {
    memory: buildPhaseDispatcher(MEMORY_ACTION_TABLE),
    settings: buildPhaseDispatcher(SETTINGS_ACTION_TABLE),
    account: buildPhaseDispatcher(ACCOUNT_ACTION_TABLE),
  };
}
