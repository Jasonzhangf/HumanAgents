/**
 * Events layer: sole owner of settings, account, vault, and provider modal launch controls.
 * Exports registerSettingsEvents for the top-level DOM event registrar.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
const openSettingsModal = async (...args) => (await import('../components/settings-modal.js')).openSettingsModal(...args);
const renderMemoryApprovalsView = async (...args) => (await import('../views/memory-approvals.js')).renderMemoryApprovalsView(...args);
import { refreshComposerQuotaPill } from '../views/session-view.js';


export function registerSettingsEvents(ctx) {
  const { els, refreshAll } = ctx;
  const { projectOverviewEl } = els;

  const providerSelect = document.getElementById('provider-select');
  providerSelect?.addEventListener('change', () => {
    state.selectedProviderId = providerSelect.value || '';
    void refreshComposerQuotaPill(state.selectedProviderId || state.defaultProvider, false);
  });
  document.getElementById('provider-quota-pill')?.addEventListener('click', () => {
    const pid = state.selectedProviderId || providerSelect?.value || state.defaultProvider || '';
    if (pid) void refreshComposerQuotaPill(pid, true);
  });

  let memSearchTimer = null;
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
    const searchInp = e.target.closest?.('input[data-mem-search]');
    if (!searchInp) return;
    if (e.isComposing) return;
    state.memoryCenterSearch = searchInp.value || '';
    if (memSearchTimer) clearTimeout(memSearchTimer);
    memSearchTimer = setTimeout(() => {
      if (state.viewMode === 'memory-approvals') {
        void renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
      }
    }, 180);
  });
  projectOverviewEl?.addEventListener('compositionend', (e) => {
    const searchInp = e.target.closest?.('input[data-mem-search]');
    if (!searchInp) return;
    state.memoryCenterSearch = searchInp.value || '';
    if (memSearchTimer) clearTimeout(memSearchTimer);
    memSearchTimer = setTimeout(() => {
      if (state.viewMode === 'memory-approvals') {
        void renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
      }
    }, 120);
  });


  async function memory(e, next) {
    const copyMemBtn = e.target.closest('button[data-copy-mem]');
    if (copyMemBtn) {
      const card = copyMemBtn.closest('.mem-cand-row');
      const srcEl = card?.querySelector('.mem-copy-source');
      const text = String(srcEl?.value || card?.querySelector('.mem-cand-body')?.textContent || '').trim();
      if (text) {
        let copied = false;
        if (navigator.clipboard?.writeText) {
          try {
            await navigator.clipboard.writeText(text);
            copied = true;
          } catch {}
        }
        if (!copied) {
          const ta = document.createElement('textarea');
          ta.value = text;
          ta.style.position = 'fixed';
          ta.style.opacity = '0';
          document.body.appendChild(ta);
          ta.select();
          try { copied = document.execCommand('copy'); } catch {}
          ta.remove();
        }
        copyMemBtn.textContent = copied ? '已复制' : '复制失败';
        setTimeout(() => { copyMemBtn.textContent = '复制'; }, 1600);
      }
      return;
    }
    const memTabBtn = e.target.closest('button[data-mem-tab]');
    if (memTabBtn) {
      const tab = memTabBtn.getAttribute('data-mem-tab');
      if (tab === 'pending' || tab === 'stored') {
        state.memoryCenterTab = tab;
        if (state.viewMode === 'memory-approvals') {
          await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
        }
      }
      return;
    }
    const memSelectBtn = !e.target.closest('input[data-mem-check]')
      ? e.target.closest('[data-mem-select]')
      : null;
    if (memSelectBtn) {
      const mid = memSelectBtn.getAttribute('data-mem-select');
      if (mid) {
        const keyField = state.memoryCenterTab === 'stored' ? 'selectedStoredMemoryId' : 'selectedPendingMemoryId';
        state[keyField] = mid;
        if (state.viewMode === 'memory-approvals') {
          await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
        }
      }
      return;
    }
    const memStepBtn = e.target.closest('button[data-mem-step]');
    if (memStepBtn) {
      const delta = Number(memStepBtn.getAttribute('data-mem-step') || 0);
      const ids = Array.isArray(state.lastMemoryCenterFlatIds) ? state.lastMemoryCenterFlatIds : [];
      if (delta && ids.length > 0) {
        const keyField = state.memoryCenterTab === 'stored' ? 'selectedStoredMemoryId' : 'selectedPendingMemoryId';
        const curIdx = Math.max(0, ids.indexOf(state[keyField]));
        const nextIdx = Math.max(0, Math.min(ids.length - 1, curIdx + delta));
        state[keyField] = ids[nextIdx];
        if (state.viewMode === 'memory-approvals') {
          await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
        }
      }
      return;
    }
    const runReconcileBtn = e.target.closest('button[data-run-memory-reconcile]');
    if (runReconcileBtn) {
      runReconcileBtn.disabled = true;
      runReconcileBtn.textContent = '启动核对中...';
      await apiClient.runMemoryReconcile(state.memoryApprovalProjId || null).catch(() => {});
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
      }
      await refreshAll();
      return;
    }
    const resolveReconcileBtn = e.target.closest('button[data-reconcile-resolve]');
    if (resolveReconcileBtn) {
      const cid = resolveReconcileBtn.getAttribute('data-reconcile-resolve');
      const action = resolveReconcileBtn.getAttribute('data-reconcile-action');
      if (cid && action) {
        const card = resolveReconcileBtn.closest('.mem-reconcile-card');
        const noteInput = card?.querySelector('.mem-reconcile-note');
        const note = noteInput ? noteInput.value.trim() : '';
        resolveReconcileBtn.disabled = true;
        resolveReconcileBtn.textContent = action === 'fix_code'
          ? '正在报 Bug...'
          : (action === 'update_memory' ? '派发修订中...' : '处理中...');
        await apiClient.resolveMemoryReconcileConflict(cid, action, note).catch(() => {});
        if (state.viewMode === 'memory-approvals') {
          await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
        }
        await refreshAll();
      }
      return;
    }
    const toggleMemAutoBtn = e.target.closest('button[data-toggle-mem-auto-review]');
    if (toggleMemAutoBtn) {
      let next = true;
      try {
        next = localStorage.getItem('ha_mem_auto_reject') !== '1';
        localStorage.setItem('ha_mem_auto_reject', next ? '1' : '0');
      } catch {}
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
      }
      return;
    }
    const memCheckInput = e.target.closest('input[data-mem-check]');
    if (memCheckInput) {
      e.stopPropagation();
      const cid = memCheckInput.getAttribute('data-mem-check');
      if (!(state.selectedMemoryReviewIds instanceof Set)) {
        state.selectedMemoryReviewIds = new Set();
      }
      if (cid) {
        if (memCheckInput.checked) state.selectedMemoryReviewIds.add(cid);
        else state.selectedMemoryReviewIds.delete(cid);
      }
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
      }
      return;
    }
    const memSelectAllInput = e.target.closest('input[data-mem-select-all]');
    if (memSelectAllInput) {
      e.stopPropagation();
      if (!(state.selectedMemoryReviewIds instanceof Set)) {
        state.selectedMemoryReviewIds = new Set();
      }
      state.selectedMemoryReviewIds.clear();
      if (memSelectAllInput.checked) {
        for (const id of (state.lastMemoryCenterFlatIds || [])) {
          if (id) state.selectedMemoryReviewIds.add(id);
        }
      }
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
      }
      return;
    }
    const reviewSelectedMemBtn = e.target.closest('button[data-review-selected-mem]');
    if (reviewSelectedMemBtn) {
      let autoReject = false;
      try { autoReject = localStorage.getItem('ha_mem_auto_reject') === '1'; } catch {}
      const ids = Array.from(state.selectedMemoryReviewIds instanceof Set ? state.selectedMemoryReviewIds : []).filter(Boolean);
      if (ids.length > 0) {
        reviewSelectedMemBtn.disabled = true;
        reviewSelectedMemBtn.textContent = `并发派发中 (${ids.length})...`;
        await Promise.allSettled(ids.map((cid) => apiClient.reviewMemory(cid, autoReject)));
        if (state.selectedMemoryReviewIds instanceof Set) state.selectedMemoryReviewIds.clear();
      }
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
      }
      await refreshAll();
      return;
    }
    const reviewAllMemBtn = e.target.closest('button[data-review-all-mem]');
    if (reviewAllMemBtn) {
      let autoReject = false;
      try { autoReject = localStorage.getItem('ha_mem_auto_reject') === '1'; } catch {}
      const ids = Array.isArray(state.lastMemoryCenterFlatIds) ? state.lastMemoryCenterFlatIds.filter(Boolean) : [];
      reviewAllMemBtn.disabled = true;
      reviewAllMemBtn.textContent = `并发派发中 (${ids.length})...`;
      await Promise.allSettled(ids.map((cid) => apiClient.reviewMemory(cid, autoReject)));
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
      }
      await refreshAll();
      return;
    }
    const reviewMemBtn = e.target.closest('button[data-review-mem]');
    if (reviewMemBtn) {
      const cid = reviewMemBtn.getAttribute('data-review-mem');
      if (cid) {
        let autoReject = false;
        try { autoReject = localStorage.getItem('ha_mem_auto_reject') === '1'; } catch {}
        reviewMemBtn.disabled = true;
        reviewMemBtn.textContent = '审计中...';
        await apiClient.reviewMemory(cid, autoReject).catch(() => {});
        if (state.viewMode === 'memory-approvals') {
          await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
        }
        await refreshAll();
      }
      return;
    }
    const approveMemBtn = e.target.closest('button[data-approve-mem]');
    if (approveMemBtn) {
      const cid = approveMemBtn.getAttribute('data-approve-mem');
      if (cid) {
        approveMemBtn.disabled = true;
        approveMemBtn.textContent = '入库中...';
        await apiClient.approveMemory(cid);
        if (state.viewMode === 'memory-approvals') await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
        else await refreshAll();
      }
      return;
    }
    const removeMemBtn = e.target.closest('button[data-remove-mem]');
    if (removeMemBtn) {
      const cid = removeMemBtn.getAttribute('data-remove-mem');
      if (cid) {
        removeMemBtn.disabled = true;
        await apiClient.removeMemory(cid);
        state.hasUnflushedMemoryRejections = true;
        if (state.viewMode === 'memory-approvals') await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
        await refreshAll();
      }
      return;
    }
    const applyAuditReviseBtn = e.target.closest('button[data-apply-audit-revise]');
    if (applyAuditReviseBtn) {
      const cid = applyAuditReviseBtn.getAttribute('data-apply-audit-revise');
      const card = applyAuditReviseBtn.closest('.mem-cand-row');
      const auditReason = String(card?.querySelector('.mem-audit-reason-source')?.value || '').trim();
      const extraInput = String(card?.querySelector('.mem-comment-input')?.value || '').trim();
      const combined = [
        auditReason ? `独立深度审计意见：\n${auditReason}` : '',
        extraInput ? `用户补充意见：${extraInput}` : '',
      ].filter(Boolean).join('\n\n') || '请按独立深度审计建议重新提炼高级抽象并修正归属。';
      applyAuditReviseBtn.disabled = true;
      const origText = applyAuditReviseBtn.textContent;
      applyAuditReviseBtn.textContent = '已发回记忆 Agent...';
      try {
        await apiClient.reviseMemory(cid, combined);
        if (state.viewMode === 'memory-approvals') {
          await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId, true);
        }
        await refreshAll();
      } catch (err) {
        applyAuditReviseBtn.disabled = false;
        applyAuditReviseBtn.textContent = origText;
        alert(`打回重整失败：${err?.message || err}`);
      }
      return;
    }
    const reviseMemBtn = e.target.closest('button[data-revise-mem]');
    if (reviseMemBtn) {
      const cid = reviseMemBtn.getAttribute('data-revise-mem');
      const card = reviseMemBtn.closest('.mem-cand-row');
      const input = card?.querySelector('.mem-comment-input');
      const comment = String(input?.value || '').trim();
      if (!comment) {
        if (input) {
          input.focus();
          input.placeholder = '请先输入修改意见，再点击打回重整';
        }
        return;
      }
      if (cid) {
        reviseMemBtn.disabled = true;
        reviseMemBtn.textContent = '重整中...';
        await apiClient.reviseMemory(cid, comment);
        if (state.viewMode === 'memory-approvals') await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
        await refreshAll();
      }
      return;
    }
    return next?.(e);
  }

  async function settings(e, next) {
    const settingsBtn = e.target.closest('[data-open-settings-modal]');
    if (settingsBtn) {
      e.preventDefault();
      e.stopPropagation();
      const tab = settingsBtn.getAttribute('data-open-settings-modal') || 'providers';
      void openSettingsModal({ tab, onChanged: refreshAll });
      return;
    }
    if (e.target.closest('button[data-open-providers-modal]')) {
      e.preventDefault();
      e.stopPropagation();
      void openSettingsModal({ tab: 'providers', onChanged: refreshAll });
      return;
    }
    return next?.(e);
  }

  async function account(e, next) {
    if (e.target.closest('button[data-open-account-modal]')) {
      e.preventDefault();
      e.stopPropagation();
      void openSettingsModal({ tab: 'account', onChanged: refreshAll });
      return;
    }
    return next?.(e);
  }

  return { memory, settings, account };
}
