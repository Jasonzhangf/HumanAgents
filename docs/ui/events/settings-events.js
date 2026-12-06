/**
 * Events layer: sole owner of settings, account, vault, and provider modal launch controls.
 * Exports registerSettingsEvents for the top-level DOM event registrar.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { openSettingsModal } from '../components/settings-modal.js';
import { renderMemoryApprovalsView } from '../views/memory-approvals.js';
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
    const reviewAllMemBtn = e.target.closest('button[data-review-all-mem]');
    if (reviewAllMemBtn) {
      let autoReject = false;
      try { autoReject = localStorage.getItem('ha_mem_auto_reject') === '1'; } catch {}
      const btns = Array.from(projectOverviewEl.querySelectorAll('button[data-review-mem]:not([disabled])'));
      reviewAllMemBtn.disabled = true;
      reviewAllMemBtn.textContent = '派发审计中...';
      for (const b of btns) {
        const cid = b.getAttribute('data-review-mem');
        if (cid) {
          b.disabled = true;
          b.textContent = '审计中...';
          await apiClient.reviewMemory(cid, autoReject).catch(() => {});
        }
      }
      if (state.viewMode === 'memory-approvals') {
        await renderMemoryApprovalsView(projectOverviewEl, state.memoryApprovalProjId);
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
