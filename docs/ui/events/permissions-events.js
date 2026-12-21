/**
 * Events layer: sole owner of permission, approval, and inbox control delegation.
 * Driven by declarative selector -> action phase tables (`INBOX_ACTION_TABLE`, `SAFETY_ACTION_TABLE`, `APPROVAL_ACTION_TABLE`).
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectAgentKey } from '../state/store.js';
import {
  bindLongPressPauseGuard,
  buildPhaseDispatcher,
  requiresLongPressPause,
  withBusyButton,
} from '../operators/dom-action-table.js';
import { runUiEffect } from '../operators/ui-effect-table.js';
import { applyUiNavTransition } from '../operators/ui-route-table.js';

const openSettingsModal = async (...args) => (await import('../components/settings-modal.js')).openSettingsModal(...args);
const renderApprovalInboxView = async (...args) => (await import('../views/approval-inbox.js')).renderApprovalInboxView(...args);
const renderApprovalInboxFromData = async (...args) => (await import('../views/approval-inbox.js')).renderApprovalInboxFromData(...args);

const IS_CUSTOM_OPT_RE = /其他|自定义|other/i;

function resolveChosenOptionNote(chosenOpt, customNote) {
  if (IS_CUSTOM_OPT_RE.test(chosenOpt) && customNote) return customNote;
  if (chosenOpt && customNote) return `${chosenOpt}\n补充说明：${customNote}`;
  return chosenOpt || customNote || undefined;
}

function ensureInboxDrafts() {
  if (!state.inboxDrafts) state.inboxDrafts = new Map();
  return state.inboxDrafts;
}

export function registerPermissionsEvents(ctx) {
  const { els, refreshAll, renderView, renderSidebar, closePanel } = ctx;
  const { sidebarEl, projectOverviewEl } = els;

  const refreshInboxIfVisible = async (force = true) => {
    if (state.viewMode === 'approval-inbox') {
      await renderApprovalInboxView(projectOverviewEl, force);
    }
  };

  const redrawInboxFromCache = async () => {
    if (state.viewMode !== 'approval-inbox') return;
    if (state.lastApprovalInboxData) {
      await renderApprovalInboxFromData(projectOverviewEl, state.lastApprovalInboxData, { forceRedraw: true });
    } else {
      await renderApprovalInboxView(projectOverviewEl, true);
    }
  };

  async function submitInboxItems(btn, pendingLabel, items, cleanupIds = []) {
    await withBusyButton(btn, pendingLabel, async () => {
      try {
        const res = await apiClient.resolveApprovalInbox(items, 'human');
        if (res && res.ok === false) {
          const firstErr = (res.results || []).find((r) => !r.ok)?.error || '审批提交失败';
          window.alert(`审批提交失败：${firstErr}`);
        } else {
          for (const tid of cleanupIds) state.inboxDrafts?.delete(tid);
        }
        await refreshInboxIfVisible(true);
        await refreshAll();
      } catch (err) {
        window.alert(`审批提交失败：${err?.message || err}`);
      }
    }, { restore: true });
  }

  const INBOX_ACTION_TABLE = [
    ['[data-open-approval-inbox]', () => {
      applyUiNavTransition(state, 'switch_overview', { viewMode: 'approval-inbox' });
      sidebarEl.classList.remove('open');
      document.getElementById('sidebar-backdrop')?.classList.add('hidden');
      closePanel();
      renderSidebar();
      renderView();
    }],
    ['[data-inbox-refresh]', () => {
      void refreshInboxIfVisible(true);
    }],
    ['[data-inbox-cat]', (btn) => {
      state.inboxCategoryFilter = btn.getAttribute('data-inbox-cat') || 'all';
      void redrawInboxFromCache();
    }],
    ['button[data-inbox-audit-task]', async (btn) => {
      const tid = btn.getAttribute('data-inbox-audit-task');
      if (!tid) return;
      await withBusyButton(btn, '独立审计中...', async () => {
        try {
          await runUiEffect('approval.audit', { taskId: tid }, ctx);
        } catch (err) {
          window.alert(`发起独立审计失败：${err?.message || err}`);
        }
        await refreshInboxIfVisible();
      });
    }],
    ['button[data-inbox-apply-audit]', async (btn) => {
      const tid = btn.getAttribute('data-inbox-apply-audit');
      const rawEnc = btn.getAttribute('data-audit-advice') || '';
      if (!tid || !rawEnc) return;
      let adviceText = rawEnc;
      try { adviceText = decodeURIComponent(rawEnc); } catch {}
      const formattedAdvice = `[独立审计建议] ${adviceText}`.replace(/\s+/g, ' ').trim();
      const inboxCard = projectOverviewEl.querySelector(`[data-inbox-item-task="${CSS.escape(tid)}"]`);
      if (inboxCard && state.viewMode === 'approval-inbox') {
        const drafts = ensureInboxDrafts();
        const prev = drafts.get(tid) || { decision: 'approve', selectedOption: '', note: '' };
        const foundOther = Array.from(inboxCard.querySelectorAll('[data-inbox-item-opt]'))
          .find((b) => IS_CUSTOM_OPT_RE.test(b.getAttribute('data-inbox-item-opt') || ''));
        drafts.set(tid, {
          ...prev,
          decision: 'approve',
          selectedOption: foundOther?.getAttribute('data-inbox-item-opt') || prev.selectedOption || '',
          note: formattedAdvice,
        });
        await redrawInboxFromCache();
        projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`)?.focus();
        return;
      }
      const hostCard = btn.closest(`[data-approval-task="${CSS.escape(tid)}"]`) || document;
      const customOptBtn = hostCard.querySelector(`button[data-ask-task="${CSS.escape(tid)}"][data-ask-custom="true"]`);
      if (customOptBtn) {
        hostCard.querySelectorAll(`button[data-ask-task="${CSS.escape(tid)}"]`).forEach((b) => b.classList.remove('is-selected'));
        customOptBtn.classList.add('is-selected');
      }
      const inputEl = hostCard.querySelector(`form[data-waiting-task="${CSS.escape(tid)}"] textarea, form[data-waiting-task="${CSS.escape(tid)}"] input[type="text"]`)
        || hostCard.querySelector('.approval-note-input');
      state.waitingDrafts?.set(tid, formattedAdvice);
      if (inputEl) {
        inputEl.value = formattedAdvice;
        inputEl.focus();
      }
    }],
    ['[data-inbox-quick-action]', async (btn) => {
      const action = btn.getAttribute('data-inbox-quick-action');
      const tid = btn.getAttribute('data-task-id');
      if (!tid || !action) return;
      const noteEl = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`);
      const customNote = noteEl ? noteEl.value.trim() : '';
      const draft = state.inboxDrafts?.get(tid) || { decision: 'approve', selectedOption: '', note: '' };
      const decision = action === 'reject' ? 'reject' : 'approve';
      let finalNote = customNote || undefined;
      if (action === 'approve-option') {
        const chosenOpt = (draft.selectedOption || '').trim();
        if (!chosenOpt && !customNote) {
          window.alert('请先在上方选择一个方案，或在输入框填写自定义说明后再提交。');
          return;
        }
        if (IS_CUSTOM_OPT_RE.test(chosenOpt) && !customNote) {
          window.alert(`已选择「${chosenOpt}」，请先在下方输入框填写具体说明。`);
          noteEl?.focus();
          return;
        }
        finalNote = resolveChosenOptionNote(chosenOpt, customNote);
      }
      if (action === 'approve-remember') {
        const grantPath = btn.getAttribute('data-grant-path') || '';
        const grantProj = btn.getAttribute('data-grant-project') || '';
        const agentKey = grantProj ? resolveProjectAgentKey(grantProj, 'explicit') : '';
        if (grantPath && agentKey) {
          await apiClient.addAgentPath(agentKey, grantPath).catch(() => {});
        }
      }
      await submitInboxItems(btn, decision === 'reject' ? '拒绝中...' : '传导生效中...', [{ taskId: tid, decision, note: finalNote }], [tid]);
    }],
    ['[data-inbox-mark-all]', (btn) => {
      const dec = btn.getAttribute('data-inbox-mark-all');
      const tk = (state.lastApprovalInboxData?.tickets || []).find((t) => t.ticketKey === btn.getAttribute('data-ticket-key'));
      if (!tk || !dec) return;
      const drafts = ensureInboxDrafts();
      for (const item of (tk.items || [])) {
        drafts.set(item.taskId, { ...(drafts.get(item.taskId) || { note: '' }), decision: dec });
      }
      void redrawInboxFromCache();
    }],
    ['[data-inbox-item-decision]', (btn) => {
      const dec = btn.getAttribute('data-inbox-item-decision');
      const tid = btn.getAttribute('data-task-id');
      if (!tid || !dec) return;
      const drafts = ensureInboxDrafts();
      drafts.set(tid, { ...(drafts.get(tid) || { note: '' }), decision: dec });
      void redrawInboxFromCache();
    }],
    ['[data-inbox-item-opt]', (btn) => {
      const opt = btn.getAttribute('data-inbox-item-opt');
      const tid = btn.getAttribute('data-task-id');
      if (!tid || !opt) return;
      const drafts = ensureInboxDrafts();
      const noteEl = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`);
      const cur = drafts.get(tid) || { decision: 'option', selectedOption: '', note: '' };
      drafts.set(tid, { ...cur, decision: 'approve', selectedOption: opt, ...(noteEl ? { note: noteEl.value } : {}) });
      void redrawInboxFromCache().then(() => {
        if (IS_CUSTOM_OPT_RE.test(opt)) {
          projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(tid)}"]`)?.focus();
        }
      });
    }],
    ['[data-inbox-submit-ticket]', async (btn) => {
      const tk = (state.lastApprovalInboxData?.tickets || []).find((t) => t.ticketKey === btn.getAttribute('data-inbox-submit-ticket'));
      if (!tk) return;
      const payload = [];
      const items = tk.items || [];
      for (let i = 0; i < items.length; i += 1) {
        const item = items[i];
        const hasOptions = Array.isArray(item.options) && item.options.some((o) => String(o || '').trim());
        const draft = state.inboxDrafts?.get(item.taskId) || { decision: hasOptions ? 'option' : 'approve', selectedOption: '', note: '' };
        const noteEl = projectOverviewEl.querySelector(`input[data-inbox-item-note="${CSS.escape(item.taskId)}"]`);
        const customNote = noteEl ? noteEl.value.trim() : (draft.note || '').trim();
        const chosenOpt = (draft.selectedOption || '').trim();
        if (hasOptions) {
          if (!chosenOpt && !customNote) {
            window.alert(`第 ${i + 1} 项「${item.title || item.taskId}」包含多个决策选项，请先选择一个方案或填写自定义说明后再提交。`);
            return;
          }
          if (IS_CUSTOM_OPT_RE.test(chosenOpt) && !customNote) {
            window.alert(`第 ${i + 1} 项选择了「${chosenOpt}」，请在下方输入框填写具体说明后再提交。`);
            noteEl?.focus();
            return;
          }
          payload.push({ taskId: item.taskId, decision: 'approve', note: resolveChosenOptionNote(chosenOpt, customNote) });
        } else {
          payload.push({ taskId: item.taskId, decision: draft.decision === 'reject' ? 'reject' : 'approve', note: customNote || undefined });
        }
      }
      await submitInboxItems(btn, '提交中...', payload, items.map((it) => it.taskId));
    }],
  ];

  // Declarative safety control specification table:
  // [attrName, resolvePendingLabel, invokeApiFn]
  const SAFETY_BUTTON_SPECS = [
    ['data-emergency-stop-all', () => '正在急停…', () => apiClient.stopAllReasoning('global-emergency-brake')],
    ['data-resume-all', () => '正在恢复…', () => apiClient.resumeAllReasoning()],
    ['data-toggle-agent-live', (b) => (b.getAttribute('data-target-live') === '1' ? '上线中…' : '停止中…'), (b, v) => apiClient.setAgentRuntime(v, b.getAttribute('data-target-live') === '1')],
    ['data-toggle-project-pause', () => '…', (b, v) => apiClient.setProjectPaused(v, b.getAttribute('data-next-paused') === '1')],
    ['data-toggle-agent-pause', () => '…', (b, v) => apiClient.setAgentPaused(v, b.getAttribute('data-next-paused') === '1')],
    ['data-stop-agent', () => '…', (_b, v) => apiClient.stopAgent(v, 'agent-cascade-stop')],
    ['data-stop-runtime-task', () => '…', (_b, v) => apiClient.stopTask(v)],
  ];

  const executeSafetyButton = async (btn, attr, getLabel, runApi) => {
    const val = btn.getAttribute(attr);
    if (attr !== 'data-emergency-stop-all' && attr !== 'data-resume-all' && !val) return;
    await withBusyButton(btn, getLabel(btn), () => runApi(btn, val), { finallyFn: refreshAll });
  };

  const longPressGuard = bindLongPressPauseGuard(typeof document !== 'undefined' ? document : null, {
    onTrigger: async (btn) => {
      for (const [attr, getLabel, runApi] of SAFETY_BUTTON_SPECS) {
        if (btn.hasAttribute(attr)) {
          await executeSafetyButton(btn, attr, getLabel, runApi);
          return;
        }
      }
    },
  });

  const SAFETY_ACTION_TABLE = SAFETY_BUTTON_SPECS.map(([attr, getLabel, runApi]) => [
    `button[${attr}]`,
    async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      if (requiresLongPressPause(btn)) {
        if (btn.dataset?.longPressFired === '1') {
          delete btn.dataset.longPressFired;
          return;
        }
        longPressGuard.flashHint(btn);
        return;
      }
      await executeSafetyButton(btn, attr, getLabel, runApi);
    },
  ]);

  const APPROVAL_ACTION_TABLE = [
    ['data-approve-task', 'approve', '[data-approval-task]'],
    ['data-reject-task', 'reject', '[data-approval-task], .task-card'],
  ].map(([attr, decision, cardSel]) => [
    `button[${attr}]`,
    async (btn) => {
      const tid = btn.getAttribute(attr);
      const card = btn.closest(cardSel);
      const note = card?.querySelector('.approval-note-input, .waiting-reply-textarea')?.value?.trim() || '';
      const origText = btn.textContent;
      btn.disabled = true;
      try {
        await apiClient.approveTask(tid, decision, note);
        await refreshAll();
      } catch (err) {
        btn.disabled = false;
        btn.textContent = origText;
        const msg = `审批操作失败：${err?.message || err}`;
        if (typeof window !== 'undefined' && typeof window.alert === 'function') {
          window.alert(msg);
        }
      }
    },
  ]);

  const PERMISSIONS_ACTION_TABLE = [
    ['button[data-open-permissions-modal]', (_btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      void openSettingsModal({ tab: 'permissions', onChanged: refreshAll });
    }],
  ];

  return {
    inbox: buildPhaseDispatcher(INBOX_ACTION_TABLE),
    permissions: buildPhaseDispatcher(PERMISSIONS_ACTION_TABLE),
    safety: buildPhaseDispatcher(SAFETY_ACTION_TABLE),
    approval: buildPhaseDispatcher(APPROVAL_ACTION_TABLE),
  };
}
