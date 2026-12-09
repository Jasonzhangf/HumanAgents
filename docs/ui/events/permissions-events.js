/**
 * Events layer: sole owner of permission, approval, and inbox control delegation.
 * Exports registerPermissionsEvents for the top-level DOM event registrar.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
const openSettingsModal = async (...args) => (await import('../components/settings-modal.js')).openSettingsModal(...args);
const renderApprovalInboxView = async (...args) => (await import('../views/approval-inbox.js')).renderApprovalInboxView(...args);


export function registerPermissionsEvents(ctx) {
  const { els, refreshAll, renderView, renderSidebar, closePanel } = ctx;
  const { sidebarEl, projectOverviewEl } = els;


  async function inbox(e, next) {
    if (e.target.closest('[data-open-approval-inbox]')) {
      state.viewMode = 'approval-inbox';
      state.selectedTaskId = null;
      sidebarEl.classList.remove('open');
      document.getElementById('sidebar-backdrop')?.classList.add('hidden');
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    const inboxCatBtn = e.target.closest('[data-inbox-cat]');
    if (inboxCatBtn) {
      const cat = inboxCatBtn.getAttribute('data-inbox-cat') || 'all';
      state.inboxCategoryFilter = cat;
      if (state.viewMode === 'approval-inbox') {
        void renderApprovalInboxView(projectOverviewEl, true);
      }
      return;
    }
    const inboxAuditBtn = e.target.closest('button[data-inbox-audit-task]');
    if (inboxAuditBtn) {
      const tid = inboxAuditBtn.getAttribute('data-inbox-audit-task');
      if (tid) {
        inboxAuditBtn.disabled = true;
        inboxAuditBtn.textContent = '独立审计中...';
        try {
          await apiClient.auditApprovalTask(tid);
        } catch (err) {
          window.alert(`发起独立审计失败：${err?.message || err}`);
        }
        await refreshAll();
        if (state.viewMode === 'approval-inbox') {
          await renderApprovalInboxView(projectOverviewEl, true);
        }
      }
      return;
    }
    const inboxApplyAuditBtn = e.target.closest('button[data-inbox-apply-audit]');
    if (inboxApplyAuditBtn) {
      const tid = inboxApplyAuditBtn.getAttribute('data-inbox-apply-audit');
      const rawEnc = inboxApplyAuditBtn.getAttribute('data-audit-advice') || '';
      if (tid && rawEnc) {
        let adviceText = '';
        try { adviceText = decodeURIComponent(rawEnc); } catch { adviceText = rawEnc; }
        const formattedAdvice = `[独立审计建议] ${adviceText}`.replace(/\s+/g, ' ').trim();
        const inboxCard = projectOverviewEl.querySelector(`[data-inbox-item-task="${CSS.escape(tid)}"]`);
        if (inboxCard && state.viewMode === 'approval-inbox') {
          if (!state.inboxDrafts) state.inboxDrafts = new Map();
          const prev = state.inboxDrafts.get(tid) || { decision: 'approve', selectedOption: '', note: '' };
          let otherOpt = prev.selectedOption || '';
          const optBtns = Array.from(inboxCard.querySelectorAll('[data-inbox-item-opt]'));
          const foundOther = optBtns.find((b) => /其他|自定义|other/i.test(b.getAttribute('data-inbox-item-opt') || ''));
          if (foundOther) {
            otherOpt = foundOther.getAttribute('data-inbox-item-opt') || otherOpt;
          }
          state.inboxDrafts.set(tid, {
            ...prev,
            decision: 'approve',
            selectedOption: otherOpt,
            note: formattedAdvice,
          });
          await renderApprovalInboxView(projectOverviewEl, true);
          const noteEl = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`);
          if (noteEl) {
            noteEl.focus();
            noteEl.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
          }
        } else {
          // Board / Session card: fill the card's waiting-form or approval-note-input and highlight "其他"
          const hostCard = inboxApplyAuditBtn.closest(`[data-approval-task="${CSS.escape(tid)}"]`) || document;
          const customOptBtn = hostCard.querySelector(`button[data-ask-task="${CSS.escape(tid)}"][data-ask-custom="true"]`);
          if (customOptBtn) {
            hostCard.querySelectorAll(`button[data-ask-task="${CSS.escape(tid)}"]`).forEach((b) => b.classList.remove('is-selected'));
            customOptBtn.classList.add('is-selected');
          }
          const inputEl = hostCard.querySelector(`form[data-waiting-task="${CSS.escape(tid)}"] input[type="text"]`)
            || hostCard.querySelector('.approval-note-input');
          if (state.waitingDrafts) state.waitingDrafts.set(tid, formattedAdvice);
          if (inputEl) {
            inputEl.value = formattedAdvice;
            inputEl.focus();
            inputEl.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
          }
        }
      }
      return;
    }
    const inboxQuickBtn = e.target.closest('[data-inbox-quick-action]');
    if (inboxQuickBtn) {
      const action = inboxQuickBtn.getAttribute('data-inbox-quick-action');
      const tid = inboxQuickBtn.getAttribute('data-task-id');
      if (tid && action) {
        const noteEl = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`);
        const customNote = noteEl ? noteEl.value.trim() : '';
        const draft = state.inboxDrafts?.get(tid) || { decision: 'approve', selectedOption: '', note: '' };
        let decision = action === 'reject' ? 'reject' : 'approve';
        let finalNote = customNote || undefined;
        if (action === 'approve-option') {
          const chosenOpt = (draft.selectedOption || '').trim();
          if (!chosenOpt && !customNote) {
            window.alert('请先在上方选择一个方案，或在输入框填写自定义说明后再提交。');
            return;
          }
          if (/其他|自定义|other/i.test(chosenOpt) && !customNote) {
            window.alert(`已选择「${chosenOpt}」，请先在下方输入框填写具体说明。`);
            if (noteEl) noteEl.focus();
            return;
          }
          finalNote = (/其他|自定义|other/i.test(chosenOpt) && customNote)
            ? customNote
            : (chosenOpt && customNote ? `${chosenOpt}\n补充说明：${customNote}` : (chosenOpt || customNote));
        }
        const origText = inboxQuickBtn.textContent;
        inboxQuickBtn.disabled = true;
        inboxQuickBtn.textContent = decision === 'reject' ? '拒绝中...' : '传导生效中...';
        try {
          if (action === 'approve-remember') {
            const grantPath = inboxQuickBtn.getAttribute('data-grant-path') || '';
            const grantProj = inboxQuickBtn.getAttribute('data-grant-project') || '';
            if (grantPath && grantProj) {
              await apiClient.addProjectAllowedPath(grantProj, grantPath).catch(() => {});
            }
          }
          const res = await apiClient.resolveApprovalInbox([{ taskId: tid, decision, note: finalNote }], 'human');
          if (res && res.ok === false) {
            const firstErr = (res.results || []).find((r) => !r.ok)?.error || '审批提交失败';
            window.alert(`审批提交失败：${firstErr}`);
          } else {
            state.inboxDrafts?.delete(tid);
          }
          await refreshAll();
          if (state.viewMode === 'approval-inbox') {
            await renderApprovalInboxView(projectOverviewEl, true);
          }
        } catch (err) {
          window.alert(`审批提交失败：${err?.message || err}`);
        } finally {
          if (document.body.contains(inboxQuickBtn)) {
            inboxQuickBtn.disabled = false;
            inboxQuickBtn.textContent = origText;
          }
        }
      }
      return;
    }
    const inboxSelectBtn = e.target.closest('[data-inbox-select-ticket]');
    if (inboxSelectBtn) {
      state.selectedInboxTicketKey = inboxSelectBtn.getAttribute('data-inbox-select-ticket');
      void renderApprovalInboxView(projectOverviewEl, true);
      return;
    }
    const inboxMarkAllBtn = e.target.closest('[data-inbox-mark-all]');
    if (inboxMarkAllBtn) {
      const dec = inboxMarkAllBtn.getAttribute('data-inbox-mark-all');
      const tkKey = inboxMarkAllBtn.getAttribute('data-ticket-key');
      const tk = (state.lastApprovalInboxData?.tickets || []).find((t) => t.ticketKey === tkKey);
      if (tk && dec) {
        if (!state.inboxDrafts) state.inboxDrafts = new Map();
        for (const item of (tk.items || [])) {
          const cur = state.inboxDrafts.get(item.taskId) || { decision: 'approve', note: '' };
          cur.decision = dec;
          state.inboxDrafts.set(item.taskId, cur);
        }
        void renderApprovalInboxView(projectOverviewEl, true);
      }
      return;
    }
    const inboxDecBtn = e.target.closest('[data-inbox-item-decision]');
    if (inboxDecBtn) {
      const dec = inboxDecBtn.getAttribute('data-inbox-item-decision');
      const tid = inboxDecBtn.getAttribute('data-task-id');
      if (tid && dec) {
        if (!state.inboxDrafts) state.inboxDrafts = new Map();
        const cur = state.inboxDrafts.get(tid) || { decision: 'approve', note: '' };
        cur.decision = dec;
        state.inboxDrafts.set(tid, cur);
        void renderApprovalInboxView(projectOverviewEl, true);
      }
      return;
    }
    const inboxOptBtn = e.target.closest('[data-inbox-item-opt]');
    if (inboxOptBtn) {
      const opt = inboxOptBtn.getAttribute('data-inbox-item-opt');
      const tid = inboxOptBtn.getAttribute('data-task-id');
      if (tid && opt) {
        if (!state.inboxDrafts) state.inboxDrafts = new Map();
        const noteEl = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`);
        const cur = state.inboxDrafts.get(tid) || { decision: 'option', selectedOption: '', note: '' };
        cur.decision = 'approve';
        cur.selectedOption = opt;
        if (noteEl) cur.note = noteEl.value;
        state.inboxDrafts.set(tid, cur);
        void renderApprovalInboxView(projectOverviewEl, true).then(() => {
          if (/其他|自定义|other/i.test(opt)) {
            const nextInput = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`);
            if (nextInput) nextInput.focus();
          }
        });
      }
      return;
    }
    const inboxSubmitBtn = e.target.closest('[data-inbox-submit-ticket]');
    if (inboxSubmitBtn) {
      const tkKey = inboxSubmitBtn.getAttribute('data-inbox-submit-ticket');
      const tk = (state.lastApprovalInboxData?.tickets || []).find((t) => t.ticketKey === tkKey);
      if (tk) {
        const payload = [];
        for (let i = 0; i < (tk.items || []).length; i += 1) {
          const item = tk.items[i];
          const opts = Array.isArray(item.options) ? item.options.filter((o) => String(o || '').trim()) : [];
          const hasOptions = opts.length > 0;
          const draft = state.inboxDrafts?.get(item.taskId) || { decision: hasOptions ? 'option' : 'approve', selectedOption: '', note: '' };
          const noteEl = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(item.taskId)}"]`);
          const customNote = noteEl ? noteEl.value.trim() : (draft.note || '').trim();
          const chosenOpt = (draft.selectedOption || '').trim();
          if (hasOptions) {
            if (!chosenOpt && !customNote) {
              window.alert(`第 ${i + 1} 项「${item.title || item.taskId}」包含多个决策选项，请先选择一个方案或填写自定义说明后再提交。`);
              return;
            }
            if (/其他|自定义|other/i.test(chosenOpt) && !customNote) {
              window.alert(`第 ${i + 1} 项选择了「${chosenOpt}」，请在下方输入框填写具体说明后再提交。`);
              if (noteEl) noteEl.focus();
              return;
            }
            const finalNote = (/其他|自定义|other/i.test(chosenOpt) && customNote)
              ? customNote
              : (chosenOpt && customNote ? `${chosenOpt}\n补充说明：${customNote}` : (chosenOpt || customNote));
            payload.push({
              taskId: item.taskId,
              decision: 'approve',
              note: finalNote,
            });
          } else {
            payload.push({
              taskId: item.taskId,
              decision: draft.decision === 'reject' ? 'reject' : 'approve',
              note: customNote || undefined,
            });
          }
        }
        const origLabel = inboxSubmitBtn.textContent;
        inboxSubmitBtn.disabled = true;
        inboxSubmitBtn.textContent = '提交中...';
        try {
          const res = await apiClient.resolveApprovalInbox(payload, 'human');
          if (res && res.ok === false) {
            const firstErr = (res.results || []).find((r) => !r.ok)?.error || '部分审批项提交失败';
            window.alert(`提交审批失败：${firstErr}`);
          } else {
            for (const item of (tk.items || [])) {
              state.inboxDrafts?.delete(item.taskId);
            }
          }
          await refreshAll();
          if (state.viewMode === 'approval-inbox') {
            await renderApprovalInboxView(projectOverviewEl, true);
          }
        } catch (err) {
          window.alert(`提交审批失败：${err?.message || err}`);
        } finally {
          if (document.body.contains(inboxSubmitBtn)) {
            inboxSubmitBtn.disabled = false;
            inboxSubmitBtn.textContent = origLabel;
          }
        }
      }
      return;
    }
    return next?.(e);
  }

  async function permissions(e, next) {
    if (e.target.closest('button[data-open-permissions-modal]')) {
      e.preventDefault();
      e.stopPropagation();
      void openSettingsModal({ tab: 'permissions', onChanged: refreshAll });
      return;
    }
    return next?.(e);
  }

  async function safety(e, next) {
    const brakeAllBtn = e.target.closest('button[data-emergency-stop-all]');
    if (brakeAllBtn) {
      e.preventDefault();
      e.stopPropagation();
      brakeAllBtn.disabled = true;
      brakeAllBtn.textContent = '正在急停…';
      try {
        await apiClient.stopAllReasoning('global-emergency-brake');
      } finally {
        await refreshAll();
      }
      return;
    }
    const resumeAllBtn = e.target.closest('button[data-resume-all]');
    if (resumeAllBtn) {
      e.preventDefault();
      e.stopPropagation();
      resumeAllBtn.disabled = true;
      resumeAllBtn.textContent = '正在恢复…';
      try {
        await apiClient.resumeAllReasoning();
      } finally {
        await refreshAll();
      }
      return;
    }
    const toggleAgentLiveBtn = e.target.closest('button[data-toggle-agent-live]');
    if (toggleAgentLiveBtn) {
      e.preventDefault();
      e.stopPropagation();
      const targetAgentKey = toggleAgentLiveBtn.getAttribute('data-toggle-agent-live');
      const targetLive = toggleAgentLiveBtn.getAttribute('data-target-live') === '1';
      if (targetAgentKey) {
        toggleAgentLiveBtn.disabled = true;
        toggleAgentLiveBtn.textContent = targetLive ? '上线中…' : '停止中…';
        try {
          await apiClient.setAgentRuntime(targetAgentKey, targetLive);
        } finally {
          await refreshAll();
        }
      }
      return;
    }
    const toggleProjPauseBtn = e.target.closest('button[data-toggle-project-pause]');
    if (toggleProjPauseBtn) {
      e.preventDefault();
      e.stopPropagation();
      const pid = toggleProjPauseBtn.getAttribute('data-toggle-project-pause');
      const nextPaused = toggleProjPauseBtn.getAttribute('data-next-paused') === '1';
      if (pid) {
        toggleProjPauseBtn.disabled = true;
        toggleProjPauseBtn.textContent = '…';
        try {
          await apiClient.setProjectPaused(pid, nextPaused);
        } finally {
          await refreshAll();
        }
      }
      return;
    }
    const toggleAgentPauseBtn = e.target.closest('button[data-toggle-agent-pause]');
    if (toggleAgentPauseBtn) {
      e.preventDefault();
      e.stopPropagation();
      const akey = toggleAgentPauseBtn.getAttribute('data-toggle-agent-pause');
      const nextPaused = toggleAgentPauseBtn.getAttribute('data-next-paused') === '1';
      if (akey) {
        toggleAgentPauseBtn.disabled = true;
        toggleAgentPauseBtn.textContent = '…';
        try {
          await apiClient.setAgentPaused(akey, nextPaused);
        } finally {
          await refreshAll();
        }
      }
      return;
    }
    const stopAgentBtn = e.target.closest('button[data-stop-agent]');
    if (stopAgentBtn) {
      e.preventDefault();
      e.stopPropagation();
      const targetAgentKey = stopAgentBtn.getAttribute('data-stop-agent');
      if (targetAgentKey) {
        stopAgentBtn.disabled = true;
        stopAgentBtn.textContent = '…';
        try {
          await apiClient.stopAgent(targetAgentKey, 'agent-cascade-stop');
        } finally {
          await refreshAll();
        }
      }
      return;
    }
    const stopRtBtn = e.target.closest('button[data-stop-runtime-task]');
    if (stopRtBtn) {
      e.preventDefault();
      e.stopPropagation();
      const tid = stopRtBtn.getAttribute('data-stop-runtime-task');
      if (tid) {
        stopRtBtn.disabled = true;
        stopRtBtn.textContent = '…';
        try {
          await apiClient.stopTask(tid);
        } finally {
          await refreshAll();
        }
      }
      return;
    }
    return next?.(e);
  }

  async function approval(e, next) {
    const approveTaskBtn = e.target.closest('button[data-approve-task]');
    if (approveTaskBtn) {
      const tid = approveTaskBtn.getAttribute('data-approve-task');
      const card = approveTaskBtn.closest('[data-approval-task]');
      const note = card?.querySelector('.approval-note-input')?.value?.trim() || '';
      approveTaskBtn.disabled = true;
      await apiClient.approveTask(tid, 'approve', note);
      await refreshAll();
      return;
    }
    const rejectTaskBtn = e.target.closest('button[data-reject-task]');
    if (rejectTaskBtn) {
      const tid = rejectTaskBtn.getAttribute('data-reject-task');
      const card = rejectTaskBtn.closest('[data-approval-task], .task-card');
      const note = card?.querySelector('.approval-note-input')?.value?.trim() || '';
      rejectTaskBtn.disabled = true;
      await apiClient.approveTask(tid, 'reject', note);
      await refreshAll();
      return;
    }
    return next?.(e);
  }

  return { inbox, permissions, safety, approval };
}
