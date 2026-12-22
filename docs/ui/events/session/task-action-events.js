/**
 * Events layer: sole owner of task action, panel, runtime, link, and artifact interactions.
 * Driven by declarative phase action tables (SESSION_START / CHECKPOINT / ARTIFACT / SESSION_END)
 * and pure decision circuits in `operators/task-action-chips.js`.
 */

import { openExternalUrlInSystem } from '../../api/bridge.js';
import { abortInFlightNavigationReads, apiClient } from '../../api/client.js';
import { state, findCurrentSelection, resolveProjectAgentKey, enforceExclusiveSpacePanel } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';
import { classifyDeliverableFileKind, renderMarkdown } from '../../operators/checkpoint-view.js';
import {
  closeHtmlDeliverableModal,
  collapseInlineMarkdownByKey,
  copyInlineMarkdownByKey,
  handleHtmlDeliverableActivation,
  isHtmlDeliverableModalOpen,
  openFileViaPlatformDeepLink,
  openHtmlInExternalBrowser,
  toggleInlineMarkdownDeliverable,
} from '../../components/deliverable-renderer.js';
import {
  bindSessionCheckpointDrawerEvents,
  focusTaskCheckpointInSessionDrawer,
  isNarrowCheckpointOverlayViewport,
  isSessionCheckpointDrawerOpen,
  setSessionCheckpointDrawerOpen,
  toggleSessionCheckpointDrawer,
} from '../../components/session-checkpoint-drawer.js';
import { renderToolDiffHtml, renderTimingDetailPopoverHtml } from '../../operators/shell-tool.js';
import { renderStepItem } from '../../components/task-card.js';
import { applyUiNavTransition, captureNavGuard, isNavGuardCurrent } from '../../operators/ui-route-table.js';
import { runUiEffect } from '../../operators/ui-effect-table.js';
import { buildPhaseDispatcher, copyTextWithFallback } from '../../operators/dom-action-table.js';
import { applyMessageInteractionTransition } from '../../operators/message-interaction-table.js';
import { buildAskExplicitDraft, setComposerTargetRef } from '../../views/session/composer-bar.js';
import {
  UI_POPOVER_LAYOUT_CONFIG_TABLE,
  UI_SIMPLE_TASK_OP_SPEC_TABLE,
  UiOverlayAndPopoverChip,
  UiSessionCardFocusAndBatchChip,
  UiWaitingAnswerRouteChip,
} from '../../operators/task-action-chips.js';
import {
  resolveIsolatedTechMasterOwner,
  roleFromAgentKey,
} from '../../operators/ui-state-dag.js';

const _lazyMods = new Map();
function loadLazyMod(spec) {
  if (!_lazyMods.has(spec)) _lazyMods.set(spec, import(spec));
  return _lazyMods.get(spec);
}
const openChangesModal = async (...a) => (await loadLazyMod('../../components/changes-modal.js')).openChangesModal(...a);
const selectChangesModalFile = async (...a) => (await loadLazyMod('../../components/changes-modal.js')).selectChangesModalFile(...a);
const closeChangesModal = () => {
  if (_lazyMods.has('../../components/changes-modal.js')) {
    void _lazyMods.get('../../components/changes-modal.js').then((m) => m.closeChangesModal());
  }
};
const closeWorkspaceModal = () => {
  if (_lazyMods.has('../../components/workspace-modal.js') || document.querySelector('#ws-modal:not(.hidden)')) {
    void loadLazyMod('../../components/workspace-modal.js').then((m) => m.closeWorkspaceModal());
  }
};
const openTaskDetailDrawer = async (...a) => (await loadLazyMod('../../components/task-detail-drawer.js')).openTaskDetailDrawer(...a);
const closeTaskDetailDrawer = async (...a) => (await loadLazyMod('../../components/task-detail-drawer.js')).closeTaskDetailDrawer(...a);
const renderDebugPane = async (...a) => (await loadLazyMod('../../views/debug-pane.js')).renderDebugPane(...a);

function parseEditedCardFiles(card) {
  return card ? UiOverlayAndPopoverChip.parseCardFiles({
    changesPayloadAttr: card.getAttribute('data-changes-payload') || '',
    filesJsonAttr: card.getAttribute('data-files-json') || '',
  }) : [];
}

function resolveHoverDiffPayload(el) {
  if (!el) return null;
  const timingHost = el.closest?.('[data-timing-popover-payload]');
  if (timingHost) {
    const parsed = UiOverlayAndPopoverChip.decodePayload(timingHost.getAttribute('data-timing-popover-payload'));
    const html = parsed ? renderTimingDetailPopoverHtml(parsed) : '';
    if (html) return { anchor: timingHost, kind: 'timing', html };
  }
  const row = el.closest?.('.edited-files-row[data-open-change-path]');
  if (row) {
    const path = row.getAttribute('data-open-change-path');
    const fc = parseEditedCardFiles(row.closest('.edited-files-card')).find((f) => f?.path === path);
    if (fc?.diff) return { anchor: row, kind: 'diff', fileChange: fc };
  }
  const toolHost = el.closest?.('[data-hover-diff-payload]');
  if (toolHost) {
    const fc = UiOverlayAndPopoverChip.decodePayload(toolHost.getAttribute('data-hover-diff-payload'));
    if (fc?.diff) return { anchor: toolHost, kind: 'diff', fileChange: fc };
  }
  return null;
}

let diffPopoverEl = null;
let diffPopoverAnchor = null;
let diffPopoverPinned = false;
let diffPopoverHideTimer = null;

function clearDiffHideTimer() {
  if (diffPopoverHideTimer) { clearTimeout(diffPopoverHideTimer); diffPopoverHideTimer = null; }
}

function ensureDiffPopoverEl() {
  if (diffPopoverEl && document.body.contains(diffPopoverEl)) return diffPopoverEl;
  diffPopoverEl = document.createElement('div');
  diffPopoverEl.id = 'diff-hover-popover';
  diffPopoverEl.className = 'diff-hover-popover hidden';
  diffPopoverEl.setAttribute('role', 'dialog');
  diffPopoverEl.setAttribute('aria-label', '文件变更预览');
  diffPopoverEl.addEventListener('pointerenter', clearDiffHideTimer);
  diffPopoverEl.addEventListener('pointerleave', (ev) => {
    if (ev.pointerType === 'mouse' && !diffPopoverPinned) scheduleHideDiffPopover();
  });
  document.body.appendChild(diffPopoverEl);
  return diffPopoverEl;
}

function positionDiffPopover(pop, anchor) {
  if (!pop || !anchor) return;
  const rect = anchor.getBoundingClientRect();
  const popRect = pop.getBoundingClientRect();
  const plan = UiOverlayAndPopoverChip.evaluate({
    viewportWidth: window.innerWidth,
    viewportHeight: window.innerHeight,
    anchorLeft: rect.left,
    anchorTop: rect.top,
    anchorBottom: rect.bottom,
    popoverWidth: popRect.width,
    popoverHeight: popRect.height,
  });
  pop.style.left = `${plan.leftPx}px`;
  pop.style.top = `${plan.topPx}px`;
}

function showDiffPopover(anchor, payload, { pinned = false } = {}) {
  if (!anchor || !payload) return;
  const isTiming = payload.kind === 'timing';
  const html = isTiming
    ? payload.html
    : renderToolDiffHtml(payload.fileChange || payload, { maxLines: 120, compact: true, closable: true });
  if (!html) return;
  clearDiffHideTimer();
  const pop = ensureDiffPopoverEl();
  diffPopoverAnchor = anchor;
  diffPopoverPinned = pinned;
  pop.classList.toggle('is-timing-popover', isTiming);
  pop.innerHTML = html;
  pop.classList.remove('hidden');
  positionDiffPopover(pop, anchor);
}

function hideDiffPopover() {
  clearDiffHideTimer();
  diffPopoverAnchor = null;
  diffPopoverPinned = false;
  diffPopoverEl?.classList.add('hidden');
}

function scheduleHideDiffPopover() {
  clearDiffHideTimer();
  diffPopoverHideTimer = setTimeout(hideDiffPopover, UI_POPOVER_LAYOUT_CONFIG_TABLE.hideDelayMs);
}

let imageLightboxEl = null;
let imageLightboxGallery = [];
let imageLightboxIndex = 0;
let imageLightboxZoomed = false;

function closeImageLightbox() {
  if (imageLightboxEl) {
    imageLightboxEl.classList.add('hidden');
    imageLightboxEl.querySelector('.image-lightbox-img')?.removeAttribute('src');
  }
  imageLightboxGallery = [];
  imageLightboxIndex = 0;
  imageLightboxZoomed = false;
}

function stepLightbox(delta) {
  const plan = UiOverlayAndPopoverChip.evaluateLightbox({
    gallery: imageLightboxGallery,
    currentIndex: imageLightboxIndex,
    delta,
    zoomed: imageLightboxZoomed,
  });
  if (!plan.valid || !plan.hasMultiple) return;
  imageLightboxIndex = plan.index;
  imageLightboxZoomed = plan.zoomed;
  renderImageLightboxContent(plan);
}

function renderImageLightboxContent(precomputedPlan = null) {
  if (!imageLightboxEl || imageLightboxGallery.length === 0) return;
  const plan = precomputedPlan || UiOverlayAndPopoverChip.evaluateLightbox({
    gallery: imageLightboxGallery,
    currentIndex: imageLightboxIndex,
    zoomed: imageLightboxZoomed,
  });
  if (!plan.valid) return;
  const imgEl = imageLightboxEl.querySelector('.image-lightbox-img');
  if (imgEl) {
    imgEl.src = plan.activeSrc;
    imgEl.alt = plan.activeTitle || 'image';
    imgEl.classList.toggle('is-zoomed', plan.zoomed);
  }
  imageLightboxEl.querySelector('.image-lightbox-stage')?.classList.toggle('is-zoomed', plan.zoomed);
  const titleEl = imageLightboxEl.querySelector('.image-lightbox-title');
  if (titleEl) titleEl.textContent = plan.activeTitle;
  const countEl = imageLightboxEl.querySelector('.image-lightbox-count');
  if (countEl) countEl.textContent = plan.countLabel;
  imageLightboxEl.querySelector('[data-lightbox-prev]')?.classList.toggle('hidden', !plan.hasMultiple);
  imageLightboxEl.querySelector('[data-lightbox-next]')?.classList.toggle('hidden', !plan.hasMultiple);
  const zoomBtn = imageLightboxEl.querySelector('[data-lightbox-zoom]');
  if (zoomBtn) zoomBtn.textContent = plan.zoomButtonLabel;
}

const LIGHTBOX_CLICK_TABLE = [
  ['[data-lightbox-close]', () => closeImageLightbox()],
  ['[data-lightbox-zoom]', () => { imageLightboxZoomed = !imageLightboxZoomed; renderImageLightboxContent(); }],
  ['[data-lightbox-prev]', () => stepLightbox(-1)],
  ['[data-lightbox-next]', () => stepLightbox(1)],
];

function ensureImageLightboxEl() {
  if (imageLightboxEl && document.body.contains(imageLightboxEl)) return imageLightboxEl;
  imageLightboxEl = document.createElement('div');
  imageLightboxEl.id = 'image-lightbox-modal';
  imageLightboxEl.className = 'image-lightbox hidden';
  imageLightboxEl.setAttribute('role', 'dialog');
  imageLightboxEl.setAttribute('aria-modal', 'true');
  imageLightboxEl.setAttribute('aria-label', '图片预览');
  imageLightboxEl.innerHTML = `
    <div class="image-lightbox-bar">
      <div class="image-lightbox-meta"><span class="image-lightbox-title">图片预览</span><span class="image-lightbox-count"></span></div>
      <div class="image-lightbox-actions">
        <button type="button" class="subtle-btn" data-lightbox-zoom="1">原图大小</button>
        <button type="button" class="subtle-btn" data-lightbox-close="1" aria-label="关闭">关闭 ×</button>
      </div>
    </div>
    <button type="button" class="image-lightbox-nav prev hidden" data-lightbox-prev="1" aria-label="上一张">‹</button>
    <div class="image-lightbox-stage" data-lightbox-backdrop="1"><img class="image-lightbox-img" alt="preview" /></div>
    <button type="button" class="image-lightbox-nav next hidden" data-lightbox-next="1" aria-label="下一张">›</button>
  `;
  imageLightboxEl.addEventListener('click', (ev) => {
    for (const [sel, fn] of LIGHTBOX_CLICK_TABLE) {
      if (ev.target.closest(sel)) { fn(); return; }
    }
    if (ev.target.classList.contains('image-lightbox-img')) {
      imageLightboxZoomed = !imageLightboxZoomed;
      renderImageLightboxContent();
      return;
    }
    if (ev.target === imageLightboxEl || ev.target.hasAttribute('data-lightbox-backdrop')) closeImageLightbox();
  });
  document.body.appendChild(imageLightboxEl);
  return imageLightboxEl;
}

export function openImageLightbox(src, name = 'image', gallery = null, startIndex = 0) {
  const plan = UiOverlayAndPopoverChip.evaluateLightbox({ src, name, gallery, currentIndex: startIndex, zoomed: false });
  if (!plan.valid) return;
  const el = ensureImageLightboxEl();
  imageLightboxGallery = [...plan.gallery];
  imageLightboxIndex = plan.index;
  imageLightboxZoomed = false;
  renderImageLightboxContent(plan);
  el.classList.remove('hidden');
}

function findAgentByKey(agentKey) {
  if (!agentKey) return null;
  for (const p of [...(state.globalProjects || []), ...(state.workspaces || []).flatMap((w) => w.projects || [])]) {
    const hit = (p.agents || []).find((x) => x.key === agentKey);
    if (hit) return hit;
  }
  return null;
}

function findTaskById(tid) {
  return tid ? (state.tasks.find((t) => t.taskId === tid) || state.allTasks.find((t) => t.taskId === tid) || null) : null;
}

export function registerPanelControls({ openPanel, closePanel, persistLastLocalSelection }) {
  for (const [id, fn] of [
    ['close-panel-btn', () => closePanel()],
    ['open-context-btn', () => void openPanel('context')],
    ['corner-ckpt-btn', () => {
      const sessionEl = document.getElementById('agent-session');
      if (sessionEl && !sessionEl.classList.contains('hidden')) {
        toggleSessionCheckpointDrawer();
      } else {
        void openPanel('checkpoints');
      }
    }],
    ['corner-trace-btn', () => void openPanel('trace')],
    ['corner-comm-btn', () => void openPanel('comm')],
  ]) document.getElementById(id)?.addEventListener('click', fn);
}

export function registerRuntimeControls({ els: { toggleRuntimeBtn }, refreshAll, openPanel, closePanel, syncTabBar, persistLastLocalSelection }) {
  toggleRuntimeBtn?.addEventListener('click', async () => {
    const { proj, agent } = findCurrentSelection();
    if (state.viewMode === 'project' && proj) {
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'open_agent_session', {
        agentKey: proj.agents[0]?.key || null,
        projId: proj.id,
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      closePanel();
      await refreshAll();
      return;
    }
    if (!agent) return;
    await apiClient.setAgentRuntime(agent.key, !agent.live);
    await refreshAll();
  });

  const switchCenterTabZeroReload = (panelKind) => {
    if (!panelKind) return;
    if (panelKind === 'session') {
      applyUiNavTransition(state, 'open_agent_session', { keepRemoteNode: Boolean(state.activeNodeId) });
      persistLastLocalSelection?.();
      closePanel();
      return;
    }
    applyUiNavTransition(state, 'switch_center_tab', { panelKind, mobilePane: 'center' });
    persistLastLocalSelection?.();
    void openPanel(panelKind);
  };

  for (const b of document.querySelectorAll('.tool-tab[data-panel]')) {
    b.addEventListener('click', () => switchCenterTabZeroReload(b.dataset.panel));
  }

  const moreBtn = document.getElementById('pc-more-btn');
  const moreMenu = document.getElementById('pc-more-menu');
  moreBtn?.addEventListener('click', (ev) => {
    ev.stopPropagation();
    state.mobileMoreMenuOpen = !state.mobileMoreMenuOpen;
    void syncTabBar?.();
  });
  moreMenu?.addEventListener('click', (ev) => {
    const item = ev.target?.closest?.('[data-panel-more]');
    if (!item) return;
    ev.stopPropagation();
    state.mobileMoreMenuOpen = false;
    switchCenterTabZeroReload(item.getAttribute('data-panel-more'));
  });
  document.addEventListener('click', (ev) => {
    if (!state.mobileMoreMenuOpen || ev.target?.closest?.('#pc-more-wrap')) return;
    state.mobileMoreMenuOpen = false;
    void syncTabBar?.();
  });
}

export function createTaskActionEvents(ctx, { autoGrowChatInput }) {
  const { els, refreshAll, renderChat, renderTaskPills, openPanel, closePanel } = ctx;
  const { debugSummaryEl, debugPaneEl, chatInput, panelContentEl } = els;
  const globalProjIdList = () => (state.globalProjects || []).map((gp) => gp.id);
  bindSessionCheckpointDrawerEvents({ openChangesModal, autoGrowChatInput });

  function buildWaitingRouteContext(taskId) {
    const targetTask = findTaskById(taskId);
    const curSel = findCurrentSelection();
    const taskPool = [...(state.allTasks || []), ...(state.tasks || [])];
    const isolatedDirectSessionOwner = targetTask ? resolveIsolatedTechMasterOwner(targetTask, taskPool) : '';
    const candidates = [
      isolatedDirectSessionOwner,
      targetTask?.agentKey,
      targetTask?.pendingAsk?.askedBy,
      targetTask?.proxyAgent,
      curSel.agent?.key,
      targetTask?.creatorId,
    ].filter(Boolean);
    const roleByAgentKey = {};
    for (const k of candidates) {
      roleByAgentKey[k] = findAgentByKey(k)?.role || roleFromAgentKey(k) || '';
    }
    const pid = targetTask?.projectId || curSel.proj?.id;
    return {
      isolatedDirectSessionOwner,
      targetTaskAgentKey: targetTask?.agentKey || '',
      askedBy: targetTask?.pendingAsk?.askedBy || '',
      proxyAgent: targetTask?.proxyAgent || '',
      currentAgentKey: curSel.agent?.key || '',
      creatorId: targetTask?.creatorId || '',
      roleByAgentKey,
      projectRoleAgents: {
        explicit: resolveProjectAgentKey(pid, 'explicit') || '',
        ceo: resolveProjectAgentKey(pid, 'ceo') || '',
      },
    };
  }

  async function submitWaitingAnswer(taskId, rawInput, { isMulti = false, multiSelected = [], formEl = null, submitBtn = null } = {}) {
    const plan = UiWaitingAnswerRouteChip.evaluate({
      taskId, rawInput, isMulti, multiSelected, ...buildWaitingRouteContext(taskId),
    });
    if (!plan.shouldSubmit) return plan;
    const resolvedForm = formEl
      || (typeof document !== 'undefined' && taskId ? document.querySelector(`form[data-waiting-task="${CSS.escape(taskId)}"]`) : null);
    const resolvedBtn = submitBtn
      || resolvedForm?.querySelector?.('button[type="submit"], button[data-ask-multi-submit]')
      || null;
    const errorEl = resolvedForm?.parentElement?.querySelector?.('.waiting-submit-error') || null;
    if (errorEl) {
      errorEl.hidden = true;
      errorEl.textContent = '';
    }
    const origBtnText = resolvedBtn ? resolvedBtn.textContent : '';
    if (resolvedBtn) {
      resolvedBtn.disabled = true;
      resolvedBtn.textContent = '提交中...';
    }
    try {
      const res = await apiClient.sendChat(plan.payload);
      if (res && res.ok === false) {
        throw new Error(res.error || '提交回复失败');
      }
      state.waitingDrafts.delete(taskId);
      if (plan.clearMultiSelection) state.askMultiSelectedByTask?.delete?.(taskId);
      await refreshAll();
      return plan;
    } catch (err) {
      if (rawInput) state.waitingDrafts.set(taskId, rawInput);
      if (resolvedBtn) {
        resolvedBtn.disabled = false;
        resolvedBtn.textContent = origBtnText;
      }
      const msg = `提交失败：${err?.message || err}`;
      if (errorEl) {
        errorEl.textContent = msg;
        errorEl.hidden = false;
      } else if (typeof window !== 'undefined' && typeof window.alert === 'function') {
        window.alert(msg);
      }
      return { ...plan, ok: false, error: err };
    }
  }

  document.addEventListener('input', (e) => {
    const waitingInput = e.target?.closest?.('form[data-waiting-task] textarea, form[data-waiting-task] input');
    const tid = waitingInput?.closest('form[data-waiting-task]')?.getAttribute('data-waiting-task');
    if (tid) {
      state.waitingDrafts.set(tid, waitingInput.value);
      state.customAskOpenTaskIds?.add?.(tid);
    }
  });

  document.addEventListener('keydown', (e) => {
    const ta = e.target?.closest?.('form[data-waiting-task] textarea');
    if (ta && e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      ta.closest('form[data-waiting-task]')?.requestSubmit?.();
    }
  });

  document.addEventListener('focusin', (e) => {
    const formEl = e.target?.closest?.('form[data-waiting-task] textarea, form[data-waiting-task] input')?.closest('form[data-waiting-task]');
    const tid = formEl?.getAttribute('data-waiting-task');
    if (tid) {
      state.customAskOpenTaskIds?.add?.(tid);
      formEl.parentElement?.querySelector(`button[data-ask-task="${CSS.escape(tid)}"][data-ask-custom="true"]`)?.classList.add('is-selected');
    }
  });

  const FORM_SUBMIT_TABLE = [
    ['form[data-waiting-task]', async (waitingForm) => {
      const taskId = waitingForm.getAttribute('data-waiting-task');
      const rawInput = waitingForm.querySelector('textarea, input')?.value?.trim() || '';
      const isMulti = waitingForm.getAttribute('data-ask-multi') === '1';
      await submitWaitingAnswer(taskId, rawInput, {
        isMulti,
        multiSelected: isMulti ? Array.from(state.askMultiSelectedByTask?.get?.(taskId) || []) : [],
        formEl: waitingForm,
        submitBtn: waitingForm.querySelector('button[type="submit"]'),
      });
    }],
    ['form[data-edit-ckpt-form]', async (editCkptForm) => {
      await apiClient.editCheckpoint(
        editCkptForm.getAttribute('data-edit-ckpt-task'),
        editCkptForm.getAttribute('data-edit-ckpt-form'),
        {
          title: editCkptForm.querySelector('[name="title"]')?.value?.trim() || '',
          summary: editCkptForm.querySelector('[name="summary"]')?.value?.trim() || '',
          detail: editCkptForm.querySelector('[name="detail"]')?.value?.trim() || '',
        },
      );
      editCkptForm.hidden = true;
      await refreshAll();
    }],
    ['form[data-archive-search-form]', async (archiveForm) => {
      const scope = archiveForm.getAttribute('data-archive-search-form') || 'session';
      const q = archiveForm.querySelector('.archive-search-input')?.value?.trim() || '';
      state.archiveSearchQuery = q;
      const resultsEl = archiveForm.parentElement?.parentElement?.querySelector(`[data-archive-results="${scope}"]`)
        || document.querySelector(`[data-archive-results="${scope}"]`);
      if (!resultsEl) return;
      if (!q) { resultsEl.innerHTML = ''; return; }
      const guard = captureNavGuard(state);
      const res = await apiClient.searchArchivedTasks(q, state.agentKey);
      if (res?.aborted || !isNavGuardCurrent(state, guard, { checkAgent: true })) return;
      const items = Array.isArray(res.tasks) ? res.tasks : [];
      resultsEl.innerHTML = items.length === 0
        ? '<div class="muted" style="font-size:11.5px;">未找到匹配的已归档任务</div>'
        : items.map((t) => `<div class="sub-card" style="display:flex;justify-content:space-between;align-items:center;gap:8px;"><div style="min-width:0;flex:1;"><strong>${esc(t.title)}</strong><div class="muted" style="font-size:11px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(t.checkpoint?.summary || t.directive || t.taskId)}</div></div><button type="button" class="send-btn" data-unarchive-task="${esc(t.taskId)}">恢复</button></div>`).join('');
    }],
  ];

  document.addEventListener('submit', async (e) => {
    for (const [sel, fn] of FORM_SUBMIT_TABLE) {
      const formEl = e.target.closest(sel);
      if (formEl) { e.preventDefault(); await fn(formEl); return; }
    }
  });

  function navigateToTaskInAgentView(tid, target) {
    abortInFlightNavigationReads();
    const navPlan = UiSessionCardFocusAndBatchChip.evaluateNav({
      navAction: 'enter_implicit_session',
      taskId: tid,
      targetProjId: target?.projectId || '',
      targetAgentKey: target?.agentKey || '',
      currentProjId: state.projId,
      currentScopeType: state.scopeType,
      globalProjectIds: globalProjIdList(),
      activeNodeId: state.activeNodeId,
    });
    applyUiNavTransition(state, navPlan.navAction, navPlan.payload);
    const feed = document.getElementById('chat-feed');
    if (feed) feed.dataset.lastHtml = '';
    closePanel();
    void refreshAll();
  }

  function openTaskDrawerWithUnifiedNav(tid, taskObj) {
    const resolvedTask = taskObj || findTaskById(tid) || { taskId: tid };
    const resolvedProjId = resolvedTask?.projectId || state.projId || '';
    const switchScopedTab = (panelKind, rootTaskId) => {
      void closeTaskDetailDrawer();
      applyUiNavTransition(state, 'switch_center_tab', { panelKind, rootTaskId: rootTaskId || null, mobilePane: 'center' });
      void openPanel(panelKind);
    };
    void openTaskDetailDrawer(resolvedTask, {
      projectId: resolvedProjId,
      openDoc: (docPath, cwd) => void openPanel('doc', { path: docPath, cwd }),
      openAgentSession: (aKey, taskId) => {
        void closeTaskDetailDrawer();
        abortInFlightNavigationReads();
        const navPlan = UiSessionCardFocusAndBatchChip.evaluateNav({
          navAction: taskId ? 'enter_implicit_session' : 'drill_agent_session',
          taskId: taskId || null,
          targetProjId: resolvedProjId,
          targetAgentKey: aKey || resolvedTask?.agentKey || state.agentKey,
          currentProjId: state.projId,
          currentScopeType: state.scopeType,
          globalProjectIds: globalProjIdList(),
          activeNodeId: state.activeNodeId,
          mobilePane: 'session',
        });
        applyUiNavTransition(state, navPlan.navAction, navPlan.payload);
        const feed = document.getElementById('chat-feed');
        if (feed) feed.dataset.lastHtml = '';
        closePanel();
        void refreshAll();
      },
      openScopedBoard: (rootTaskId) => switchScopedTab('board', rootTaskId),
      openScopedGraph: (rootTaskId) => switchScopedTab('graph', rootTaskId),
      refreshCenter: () => refreshAll(),
    });
  }

  async function runAuditAction(btn, id, apiFn, pendingLabel, errPrefix) {
    if (!id) return;
    btn.disabled = true;
    const origLabel = btn.textContent;
    btn.textContent = pendingLabel;
    try {
      const navPlan = UiSessionCardFocusAndBatchChip.evaluateAuditNav({
        createdTask: (await apiFn(id))?.task || null,
        activeNodeId: state.activeNodeId,
      });
      if (navPlan.shouldNavigate) {
        abortInFlightNavigationReads();
        applyUiNavTransition(state, navPlan.navAction, navPlan.payload);
      }
      await refreshAll();
    } catch (err) {
      btn.disabled = false;
      btn.textContent = origLabel;
      alert(`${errPrefix}：${err?.message || err}`);
    }
  }

  function applyPillOverlayTransition(extra) {
    const p = UiOverlayAndPopoverChip.evaluateTopDockPill({
      openTopDockTab: state.openTopDockTab,
      taskPillBarExpanded: state.taskPillBarExpanded,
      openPillTaskId: state.openPillTaskId,
      ...extra,
    });
    if (p.exclusivePanel) enforceExclusiveSpacePanel(p.exclusivePanel);
    state.openTopDockTab = p.openTopDockTab;
    state.taskPillBarExpanded = p.taskPillBarExpanded;
    state.openPillTaskId = p.openPillTaskId;
    if (p.renderPills) renderTaskPills();
  }

  function activateLiveExplicitComposer(btn, e, attrName, mode) {
    e.preventDefault();
    e.stopPropagation();
    const ref = UiSessionCardFocusAndBatchChip.buildComposerRef({
      mode,
      taskId: btn.getAttribute(attrName) || '',
      rootTaskId: btn.getAttribute('data-root-task-id') || '',
      ticketId: btn.getAttribute('data-ticket-id') || '',
      title: btn.getAttribute('data-task-title') || '',
      agentKey: btn.getAttribute('data-agent-key') || '',
    });
    if (!ref) return;
    setComposerTargetRef(ref, { prefillText: mode === 'ask' ? buildAskExplicitDraft(ref) : '', focusInput: true });
  }

  const SESSION_START_ACTION_TABLE = [
    ['button[data-stop-intake-id]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const requestId = btn.getAttribute('data-stop-intake-id');
      if (!requestId) return;
      const origText = btn.textContent;
      btn.disabled = true;
      btn.textContent = '停止中…';
      try {
        await apiClient.stopIntake(requestId, 'user-intake-card-stop');
        await refreshAll();
      } catch (err) {
        btn.disabled = false;
        btn.textContent = origText;
        alert(`停止接入失败：${err?.message || err}`);
      }
    }],
    ['button[data-open-design-from-session]', (btn) => {
      const designId = btn.getAttribute('data-open-design-from-session');
      if (!designId) return false;
      state.activeDesignId = designId;
      void openPanel('design', { designId, projectId: btn.getAttribute('data-project-id') || '' });
    }],
    ['button[data-ask-multi-submit]', async (btn) => {
      const tid = btn.getAttribute('data-ask-multi-submit');
      if (!tid) return;
      const formEl = btn.closest('form[data-waiting-task]');
      const extraText = formEl?.querySelector('textarea, input')?.value?.trim() || String(state.waitingDrafts?.get?.(tid) || '').trim();
      const multiSelected = Array.from(state.askMultiSelectedByTask?.get?.(tid) || []);
      if (!extraText && multiSelected.length === 0) { formEl?.querySelector('textarea, input')?.focus(); return; }
      await submitWaitingAnswer(tid, extraText, { isMulti: true, multiSelected, formEl, submitBtn: btn });
    }],
    ['button[data-ask-opt][data-ask-task]', async (btn) => {
      const tid = btn.getAttribute('data-ask-task');
      if (btn.getAttribute('data-ask-multi-toggle') === 'true') {
        if (!state.askMultiSelectedByTask) state.askMultiSelectedByTask = new Map();
        const togglePlan = UiWaitingAnswerRouteChip.evaluateOptionToggle({
          currentSelected: Array.from(state.askMultiSelectedByTask.get(tid) || []),
          optionLabel: btn.getAttribute('data-ask-opt') || '',
        });
        state.askMultiSelectedByTask.set(tid, new Set(togglePlan.nextSelected));
        btn.classList.toggle('is-selected', togglePlan.isSelected);
        btn.setAttribute('aria-pressed', togglePlan.ariaPressed);
        const idxEl = btn.querySelector('.ask-choice-idx');
        const arrEl = btn.querySelector('.ask-choice-arrow');
        if (idxEl) idxEl.textContent = togglePlan.checkGlyph;
        if (arrEl) arrEl.textContent = togglePlan.arrowGlyph;
        const submitBtn = document.querySelector(`button[data-ask-multi-submit="${CSS.escape(tid)}"]`);
        if (submitBtn) submitBtn.textContent = togglePlan.submitButtonText;
        return;
      }
      if (btn.getAttribute('data-ask-custom') === 'true') {
        state.customAskOpenTaskIds?.add?.(tid);
        const formEl = document.querySelector(`form[data-waiting-task="${CSS.escape(tid)}"]`);
        if (formEl) {
          formEl.hidden = false;
          const inputEl = formEl.querySelector('textarea, input');
          if (inputEl) { inputEl.placeholder = '请输入你的自定义补充说明...'; inputEl.focus(); }
        }
        return;
      }
      state.customAskOpenTaskIds?.delete?.(tid);
      await submitWaitingAnswer(tid, btn.getAttribute('data-ask-opt'), { submitBtn: btn });
    }],
    ['button[data-top-dock-toggle]', (btn) => applyPillOverlayTransition({ action: 'toggle_top_dock', tab: btn.getAttribute('data-top-dock-toggle') })],
    ['button[data-top-dock-close]', () => applyPillOverlayTransition({ action: 'close_top_dock' })],
    ['button[data-pill-bar-toggle]', () => applyPillOverlayTransition({ action: 'toggle_pill_bar' })],
    ['button[data-pill-task]', (btn) => applyPillOverlayTransition({ action: 'toggle_pill_task', taskId: btn.getAttribute('data-pill-task') })],
    ['button[data-open-drawer-task]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const tid = btn.getAttribute('data-open-drawer-task');
      if (!tid) return;
      applyPillOverlayTransition({ action: 'open_drawer_task' });
      openTaskDrawerWithUnifiedNav(tid, findTaskById(tid));
    }],
  ];

  const CHECKPOINT_ACTION_TABLE = [
    ['button[data-toggle-edit-ckpt]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const cid = btn.getAttribute('data-toggle-edit-ckpt');
      const node = btn.closest('.ckpt-node');
      const details = node?.querySelector('details.ckpt-3layer');
      if (details) details.open = true;
      const form = node?.querySelector(`form[data-edit-ckpt-form="${cid}"]`);
      if (form) form.hidden = !form.hidden;
    }],
    ['button[data-remove-ckpt-task][data-remove-ckpt-id]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      btn.disabled = true;
      await apiClient.removeCheckpoint(btn.getAttribute('data-remove-ckpt-task'), btn.getAttribute('data-remove-ckpt-id'));
      await refreshAll();
    }],
    ['button[data-audit-rework-task]', async (btn) => {
      const tid = btn.getAttribute('data-audit-rework-task');
      if (!tid) return;
      const note = window.prompt('可选：补充你的打回整改说明（直接点确定则按完整审计意见打回项目负责人）：', '') ?? null;
      if (note === null) return;
      btn.disabled = true;
      const origLabel = btn.textContent;
      btn.textContent = '打回派发中...';
      try {
        await apiClient.reworkFromAudit(tid, note.trim());
        await refreshAll();
      } catch (err) {
        btn.disabled = false;
        btn.textContent = origLabel;
        alert(`打回整改失败：${err?.message || err}`);
      }
    }],
    ['button[data-audit-ticket]', (btn) => runAuditAction(btn, btn.getAttribute('data-audit-ticket'), (id) => apiClient.auditTicket(id), '启动 Review 中...', '启动独立 Review 失败')],
    ['button[data-board-batch-select-all], button[data-board-batch-clear]', (btn) => {
      const checked = btn.hasAttribute('data-board-batch-select-all');
      const host = btn.closest('[data-board-completed-block], [data-board-completed-fold]') || document;
      host.querySelectorAll('input[type="checkbox"][data-board-batch-check]').forEach((cb) => { cb.checked = checked; });
    }],
    ['button[data-board-batch-audit], button[data-board-review-block]', async (btn) => {
      const host = btn.closest('[data-board-completed-block], [data-board-completed-fold]') || document;
      const sel = btn.hasAttribute('data-board-review-block')
        ? 'input[type="checkbox"][data-board-batch-check]'
        : 'input[type="checkbox"][data-board-batch-check]:checked';
      const batchPlan = UiSessionCardFocusAndBatchChip.evaluateBatchTokens(
        Array.from(host.querySelectorAll(sel)).map((cb) => cb.getAttribute('data-board-batch-check') || ''),
      );
      if (batchPlan.empty) { alert('请先勾选至少一项已完成任务。'); return; }
      const statusEl = host.querySelector('[data-board-batch-status]');
      const origLabel = btn.textContent;
      btn.disabled = true;
      btn.textContent = batchPlan.pendingButtonLabel;
      if (statusEl) statusEl.textContent = batchPlan.pendingStatusText;
      try {
        const taskRes = batchPlan.taskIds.length > 0 ? await apiClient.batchReviewTasks([...batchPlan.taskIds]) : null;
        const ticketRes = batchPlan.ticketIds.length > 0
          ? await Promise.allSettled(batchPlan.ticketIds.map((id) => apiClient.auditTicket(id)))
          : [];
        host.querySelectorAll('input[type="checkbox"][data-board-batch-check]').forEach((cb) => { cb.checked = false; });
        if (statusEl) {
          statusEl.textContent = UiSessionCardFocusAndBatchChip.formatBatchSummary({
            bugAnchored: taskRes?.bugAnchored,
            unlinkedTasks: taskRes?.unlinkedTasks,
            failedCount: taskRes?.failedCount || 0,
            ticketTotal: batchPlan.ticketIds.length,
            ticketFulfilled: ticketRes.filter((r) => r.status === 'fulfilled').length,
          });
        }
        await refreshAll();
      } catch (err) {
        if (statusEl) statusEl.textContent = `发起 Review 失败：${err?.message || err}`;
      } finally {
        if (document.body.contains(btn)) { btn.disabled = false; btn.textContent = origLabel; }
      }
    }],
    ['button[data-audit-task]', (btn) => runAuditAction(btn, btn.getAttribute('data-audit-task'), (id) => apiClient.auditTask(id), '启动审计中...', '启动深度审计失败')],
  ];

  const ARTIFACT_ACTION_TABLE = [
    ['[data-open-panel]', (btn) => {
      const panelKind = btn.getAttribute('data-open-panel');
      if (!panelKind) return false;
      void openPanel(panelKind);
    }],
    ['button[data-compact-task-card]', (btn) => {
      const tid = btn.getAttribute('data-compact-task-card') || btn.getAttribute('data-enter-task');
      if (!tid) return false;
      const rootId = btn.getAttribute('data-root-task-id') || tid;
      applyUiNavTransition(state, 'switch_center_tab', { panelKind: 'board', rootTaskId: rootId, mobilePane: 'center' });
      void openPanel('board');
    }],
    ['[data-open-doc-path]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const docPath = btn.getAttribute('data-open-doc-path');
      if (!docPath) return;
      const docCwd = btn.getAttribute('data-doc-cwd') || '';
      const docKind = btn.getAttribute('data-doc-kind') || classifyDeliverableFileKind(docPath);
      if (docKind === 'native') {
        void openFileViaPlatformDeepLink({ path: docPath, cwd: docCwd, reveal: false });
        return;
      }
      if (docKind === 'html') {
        void handleHtmlDeliverableActivation({ path: docPath, cwd: docCwd });
        return;
      }
      if (docKind === 'markdown' && !btn.closest('#side-panel, #debug-pane')) {
        void toggleInlineMarkdownDeliverable(btn, { path: docPath, cwd: docCwd });
        return;
      }
      void openPanel('doc', { path: docPath, cwd: docCwd });
    }],
    ['[data-deeplink-open-doc]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const docPath = btn.getAttribute('data-deeplink-open-doc');
      if (!docPath) return;
      const docCwd = btn.getAttribute('data-doc-cwd') || '';
      const reveal = btn.hasAttribute('data-deeplink-reveal');
      btn.classList.add('is-triggered');
      await openFileViaPlatformDeepLink({ path: docPath, cwd: docCwd, reveal });
      setTimeout(() => { btn.classList.remove('is-triggered'); }, 900);
    }],
    ['[data-open-html-browser]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const docPath = btn.getAttribute('data-open-html-browser');
      if (!docPath) return;
      const docCwd = btn.getAttribute('data-doc-cwd') || '';
      await openHtmlInExternalBrowser({ path: docPath, cwd: docCwd });
    }],
    ['[data-deliver-mobile-path]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const filePath = btn.getAttribute('data-deliver-mobile-path');
      if (!filePath || btn.disabled) return;
      const docCwd = btn.getAttribute('data-doc-cwd') || '';
      const labelEl = btn.querySelector('span');
      const prevText = labelEl ? labelEl.textContent : '';
      btn.disabled = true;
      if (labelEl) labelEl.textContent = '发送中…';
      try {
        const res = await apiClient.deliverFileToMobile({ path: filePath, cwd: docCwd, target: 'mobile' });
        if (res && res.ok) {
          if (labelEl) labelEl.textContent = res.queuedOffline ? '已入离线队列' : '已推手机';
          btn.classList.add('is-delivered');
        } else {
          if (labelEl) labelEl.textContent = '推送失败';
          btn.title = res?.error || '推送失败';
        }
      } catch (err) {
        if (labelEl) labelEl.textContent = '推送失败';
        btn.title = err?.message || String(err);
      } finally {
        setTimeout(() => {
          btn.disabled = false;
          if (labelEl && prevText) labelEl.textContent = prevText;
        }, 2800);
      }
    }],
    ['[data-ide-deeplink]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const ideUrl = btn.getAttribute('data-ide-deeplink');
      if (ideUrl) openExternalUrlInSystem(ideUrl);
    }],
    ['[data-inline-md-collapse]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const key = btn.getAttribute('data-inline-md-collapse');
      if (key) collapseInlineMarkdownByKey(key);
    }],
    ['[data-inline-md-copy]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const key = btn.getAttribute('data-inline-md-copy');
      if (key) await copyInlineMarkdownByKey(key, btn);
    }],
    ['[data-inline-md-side]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const docPath = btn.getAttribute('data-inline-md-side');
      if (docPath) void openPanel('doc', { path: docPath, cwd: btn.getAttribute('data-doc-cwd') || '', forceSidePanel: true });
    }],
    ['[data-open-inline-html]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const card = btn.closest('.md-html-fence-card');
      const rawHtml = card?.querySelector('.md-html-fence-source')?.value || '';
      const title = card?.getAttribute('data-html-title') || '内嵌交互网页预览';
      if (rawHtml) void handleHtmlDeliverableActivation({ title, rawHtml });
    }],
    ['[data-open-inline-html-browser]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const card = btn.closest('.md-html-fence-card');
      const rawHtml = card?.querySelector('.md-html-fence-source')?.value || '';
      const title = card?.getAttribute('data-html-title') || '内嵌交互网页预览';
      if (rawHtml) void openHtmlInExternalBrowser({ title, rawHtml });
    }],
    ['[data-copy-inline-html]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const card = btn.closest('.md-html-fence-card');
      const rawHtml = card?.querySelector('.md-html-fence-source')?.value || '';
      if (!rawHtml) return;
      const ok = await copyTextWithFallback(rawHtml);
      const orig = btn.textContent;
      btn.textContent = ok ? '已复制' : '复制失败';
      setTimeout(() => { btn.textContent = orig || '复制源码'; }, 1400);
    }],
    ['[data-copy-doc-preview]', async (btn, e) => {
      e.preventDefault();
      const text = String(panelContentEl?.querySelector('.doc-preview-copy-source')?.value || '').trim();
      if (!text) return;
      const copied = await copyTextWithFallback(text);
      btn.textContent = copied ? '已复制' : '复制失败';
      setTimeout(() => { btn.textContent = '复制'; }, 1500);
    }],
    ['[data-system-open-doc]', async (btn, e) => {
      e.preventDefault();
      const docPath = btn.getAttribute('data-system-open-doc');
      if (!docPath) return;
      btn.disabled = true;
      const orig = btn.textContent;
      btn.textContent = '已调用系统打开';
      await openFileViaPlatformDeepLink({ path: docPath, cwd: btn.getAttribute('data-doc-cwd') || '', reveal: false });
      setTimeout(() => { btn.disabled = false; btn.textContent = orig; }, 1200);
    }],
  ];

  const SIMPLE_TASK_OP_ROWS = UI_SIMPLE_TASK_OP_SPEC_TABLE.map(({ attr, method, passActorAgent, disableBtn }) => [
    `button[${attr}]`,
    async (btn) => {
      const tid = btn.getAttribute(attr);
      if (!tid) return;
      btn.closest('.live-delegated-menu')?.removeAttribute('open');
      if (disableBtn) btn.disabled = true;
      await (passActorAgent ? apiClient[method](tid, state.agentKey || undefined) : apiClient[method](tid));
      await refreshAll();
    },
  ]);

  const SESSION_END_ACTION_TABLE = [
    ...SIMPLE_TASK_OP_ROWS,
    ['button[data-live-ask-explicit]', (btn, e) => activateLiveExplicitComposer(btn, e, 'data-live-ask-explicit', 'ask')],
    ['button[data-live-instruct-explicit]', (btn, e) => activateLiveExplicitComposer(btn, e, 'data-live-instruct-explicit', 'instruct')],
    ['button[data-live-open-graph]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      btn.closest('.live-delegated-menu')?.removeAttribute('open');
      const rootId = btn.getAttribute('data-root-task-id') || btn.getAttribute('data-live-open-graph') || null;
      const targetProjId = btn.getAttribute('data-proj-id') || state.projId || null;
      if (targetProjId && targetProjId !== state.projId) state.projId = targetProjId;
      applyUiNavTransition(state, 'switch_center_tab', { panelKind: 'graph', rootTaskId: rootId, mobilePane: 'center' });
      void openPanel('graph');
    }],
    ['button[data-inspect-stall-task]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const targetTid = btn.getAttribute('data-inspect-stall-task');
      const targetMode = btn.getAttribute('data-inspect-target') || 'superior';
      if (!targetTid) return;
      const origText = btn.textContent;
      btn.disabled = true;
      btn.textContent = '派发检查中...';
      try {
        const res = await runUiEffect('task.inspect_stall', { taskId: targetTid, mode: targetMode }, ctx);
        if (res?.ok) btn.textContent = `已派发给 ${res.targetAgentKey || targetMode}`;
        else { btn.disabled = false; btn.textContent = origText; alert(`派发卡滞检查失败：${res?.error || '未知错误'}`); }
      } catch (err) {
        btn.disabled = false;
        btn.textContent = origText;
        alert(`派发卡滞检查失败：${err?.message || err}`);
      }
    }],
    ['button[data-open-callchain-task]', async (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const targetTid = btn.getAttribute('data-open-callchain-task');
      if (targetTid && debugPaneEl) {
        const tk = findTaskById(targetTid);
        Object.assign(state, { debug: true, debugCollapsed: false, debugPaneMode: 'callchain', debugSelectedTaskId: targetTid });
        if (tk?.agentKey) state.debugSelectedAgentKey = tk.agentKey;
        debugPaneEl.classList.remove('hidden');
        void renderDebugPane(debugPaneEl, findCurrentSelection().agent, targetTid);
      } else {
        await openPanel('callchain', targetTid);
      }
    }],
    ['button[data-jump-callchain-task]', (btn) => {
      const tid = btn.getAttribute('data-jump-callchain-task');
      navigateToTaskInAgentView(tid, findTaskById(tid));
    }],
    ['button[data-jump-callchain-agent]', async (btn) => {
      const drillPlan = UiSessionCardFocusAndBatchChip.evaluateAgentDrillNav({
        targetAgentKey: btn.getAttribute('data-jump-callchain-agent') || '',
        globalProjectIds: globalProjIdList(),
        activeNodeId: state.activeNodeId,
      });
      if (!drillPlan.shouldNavigate) return;
      abortInFlightNavigationReads();
      applyUiNavTransition(state, drillPlan.navAction, drillPlan.payload);
      closePanel();
      await refreshAll();
    }],
    ['button[data-trace-task]', (btn) => openPanel('trace', btn.getAttribute('data-trace-task'))],
    ['button[data-ckpt-task]', (btn) => {
      const tid = btn.getAttribute('data-ckpt-task');
      const sessionEl = document.getElementById('agent-session');
      if (tid && sessionEl && !sessionEl.classList.contains('hidden')) {
        focusTaskCheckpointInSessionDrawer(tid);
      } else {
        void openPanel('checkpoints', tid);
      }
    }],
    ['[data-close-changes-modal]', () => closeChangesModal()],
    ['button[data-select-change-path]', (btn) => selectChangesModalFile(btn.getAttribute('data-select-change-path'))],
    ['[data-timing-popover-payload]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const hit = resolveHoverDiffPayload(btn);
      if (!hit) return;
      if (diffPopoverAnchor === hit.anchor && diffPopoverEl && !diffPopoverEl.classList.contains('hidden') && diffPopoverPinned) hideDiffPopover();
      else showDiffPopover(hit.anchor, hit, { pinned: true });
    }],
    ['.msg-image-btn, .msg-image-link, .msg-image-thumb, .md-body img', (trigger, e) => {
      const imgEl = trigger.tagName === 'IMG' ? trigger : trigger.querySelector('img');
      const src = imgEl?.getAttribute('src') || trigger.getAttribute('href') || '';
      if (!src) return false;
      e.preventDefault();
      e.stopPropagation();
      const container = trigger.closest('.msg-images');
      const siblingImgs = container
        ? Array.from(container.querySelectorAll('img')).map((im) => ({ src: im.getAttribute('src') || '', name: im.getAttribute('alt') || 'image' })).filter((x) => x.src)
        : [{ src, name: imgEl?.getAttribute('alt') || 'image' }];
      openImageLightbox(src, imgEl?.getAttribute('alt') || 'image', siblingImgs, Math.max(0, siblingImgs.findIndex((x) => x.src === src)));
    }],
    ['button[data-close-diff-popover]', (_btn, e) => { e.stopPropagation(); hideDiffPopover(); }],
    ['button[data-toggle-changes], button[data-open-changes]', (btn) => {
      hideDiffPopover();
      const files = parseEditedCardFiles(btn.closest('.edited-files-card'));
      if (files.length > 0) openChangesModal(files, files[0]?.path || null);
    }],
    ['.edited-files-row[data-open-change-path]', (row, e) => {
      const files = parseEditedCardFiles(row.closest('.edited-files-card'));
      const targetPath = row.getAttribute('data-open-change-path');
      if (window.matchMedia?.('(hover: none)')?.matches || e.pointerType === 'touch') {
        const fc = files.find((f) => f?.path === targetPath);
        if (fc?.diff) {
          if (diffPopoverAnchor === row && diffPopoverEl && !diffPopoverEl.classList.contains('hidden')) hideDiffPopover();
          else showDiffPopover(row, fc, { pinned: true });
          return;
        }
      }
      hideDiffPopover();
      if (files.length > 0) openChangesModal(files, targetPath);
    }],
    ['button[data-remove-ckpt-id]', async (btn) => {
      const taskId = btn.getAttribute('data-remove-ckpt-task');
      const checkpointId = btn.getAttribute('data-remove-ckpt-id');
      if (taskId && checkpointId) await runUiEffect('task.remove_checkpoint', { taskId, checkpointId }, ctx);
    }],
    ['button[data-detail-task]', async (btn) => {
      const detailId = btn.getAttribute('data-detail-id');
      const box = document.querySelector(`[data-detail-box="${CSS.escape(detailId)}"]`);
      if (!box) return;
      if (!box.hidden) { box.hidden = true; return; }
      const d = (await apiClient.getTaskDetail(btn.getAttribute('data-detail-task'), detailId))?.detail;
      if (!d) {
        box.innerHTML = '<div>未找到该轮详细流水</div>';
      } else {
        const stepsList = Array.isArray(d.steps) && d.steps.length > 0
          ? `<div class="task-steps">${d.steps.map((s) => renderStepItem(s)).join('')}</div>`
          : '';
        box.innerHTML = `${d.detail ? `<div class="md-body">${renderMarkdown(d.detail)}</div>` : ''}${stepsList}`;
      }
      box.hidden = false;
    }],
    ['button[data-open-task-detail]', (btn) => {
      btn.closest('.live-delegated-menu')?.removeAttribute('open');
      const tid = btn.getAttribute('data-open-task-detail');
      if (tid) openTaskDrawerWithUnifiedNav(tid, findTaskById(tid) || { taskId: tid });
    }],
    ['button[data-copy-seq]', async (btn) => {
      const msg = state.messages.find((m) => m.seq === Number(btn.getAttribute('data-copy-seq')));
      if (msg?.data?.content && navigator.clipboard) {
        await navigator.clipboard.writeText(String(msg.data.content)).catch(() => {});
        btn.classList.add('is-copied');
        btn.setAttribute('data-tooltip', '已复制');
        setTimeout(() => {
          btn.classList.remove('is-copied');
          btn.setAttribute('data-tooltip', '复制');
        }, 1200);
      }
    }],
    ['button[data-msg-more-seq]', (btn) => {
      const seq = Number(btn.getAttribute('data-msg-more-seq'));
      const next = applyMessageInteractionTransition(state, { event: 'toggle_more', seq });
      Object.assign(state, next);
      const { agent } = findCurrentSelection();
      if (agent) renderChat(agent);
    }],
    ['button[data-edit-seq]', (btn) => {
      const seq = Number(btn.getAttribute('data-edit-seq'));
      const msg = state.messages.find((m) => m.seq === seq);
      if (!msg?.data) return;
      const next = applyMessageInteractionTransition(state, { event: 'enter_edit', seq });
      Object.assign(state, next);
      state.editingMsgDraft = String(msg.data.content || '');
      const { agent } = findCurrentSelection();
      if (agent) renderChat(agent);
      requestAnimationFrame(() => {
        const ta = document.querySelector(`.msg-inline-edit-input[data-edit-input-seq="${seq}"]`);
        if (ta) {
          ta.style.height = 'auto';
          ta.style.height = `${Math.max(46, Math.min(260, ta.scrollHeight))}px`;
          ta.focus();
          const end = ta.value.length;
          ta.setSelectionRange(end, end);
        }
      });
    }],
    ['button[data-edit-cancel-seq]', (btn) => {
      const seq = Number(btn.getAttribute('data-edit-cancel-seq'));
      const next = applyMessageInteractionTransition(state, { event: 'cancel_edit', seq });
      Object.assign(state, next);
      state.editingMsgDraft = '';
      const { agent } = findCurrentSelection();
      if (agent) renderChat(agent);
    }],
    ['button[data-edit-send-seq]', async (btn) => {
      const seq = Number(btn.getAttribute('data-edit-send-seq'));
      const ta = document.querySelector(`.msg-inline-edit-input[data-edit-input-seq="${seq}"]`);
      const trimmed = String(ta?.value ?? state.editingMsgDraft ?? '').trim();
      if (!trimmed) return;
      const msg = state.messages.find((m) => m.seq === seq);
      const { agent } = findCurrentSelection();
      if (!agent) return;
      const next = applyMessageInteractionTransition(state, { event: 'submit_edit', seq });
      Object.assign(state, next);
      state.editingMsgDraft = '';
      state.pendingRerunSeq = seq;
      state.pendingRerunAgentKey = agent.key;
      renderChat(agent);
      const images = Array.isArray(msg?.data?.images) ? msg.data.images : [];
      try {
        await runUiEffect('session.rerun', {
          agentKey: agent.key,
          seq,
          input: trimmed,
          providerId: '',
          images,
        }, {
          ...ctx,
          refreshAll: async (...args) => {
            state.pendingRerunSeq = null;
            state.pendingRerunAgentKey = '';
            state.focusedJournalHtmlByTask?.clear?.();
            apiClient.invalidateChatCache?.(agent.key);
            if (typeof ctx?.refreshAll === 'function') await ctx.refreshAll(...args);
          },
        });
      } catch {
        state.pendingRerunSeq = null;
        state.pendingRerunAgentKey = '';
        renderChat(agent);
      }
    }],
    ['button[data-remove-seq]', async (btn) => {
      const seq = Number(btn.getAttribute('data-remove-seq'));
      Object.assign(state, applyMessageInteractionTransition(state, { event: 'clear', seq }));
      const { agent } = findCurrentSelection();
      if (agent) await runUiEffect('session.remove_seq', { agentKey: agent.key, seq }, ctx);
    }],
    ['button[data-fork-seq]', async (btn) => {
      const seq = Number(btn.getAttribute('data-fork-seq'));
      Object.assign(state, applyMessageInteractionTransition(state, { event: 'clear', seq }));
      const { agent } = findCurrentSelection();
      if (agent) await runUiEffect('session.fork_seq', { agentKey: agent.key, seq }, ctx);
    }],
    ['button[data-rerun-seq]', (btn) => {
      const seq = Number(btn.getAttribute('data-rerun-seq'));
      Object.assign(state, applyMessageInteractionTransition(state, { event: 'clear', seq }));
      const plan = UiSessionCardFocusAndBatchChip.evaluateRerun({
        seq,
        message: state.messages.find((m) => m.seq === seq) || null,
        currentAgentKey: state.agentKey || '',
      });
      if (!plan.admitted) return;
      state.rerunFromSeq = plan.rerunFromSeq;
      state.rerunAgentKey = plan.rerunAgentKey;
      state.rerunImages = plan.rerunImages;
      chatInput.value = plan.draftContent;
      autoGrowChatInput();
      chatInput.focus();
      const banner = document.getElementById('rerun-banner');
      const bannerText = document.getElementById('rerun-banner-text');
      if (banner && bannerText) {
        bannerText.textContent = plan.bannerText;
        banner.classList.remove('hidden');
      }
    }],
  ];

  const sessionStart = buildPhaseDispatcher(SESSION_START_ACTION_TABLE, (e) => {
    applyPillOverlayTransition({
      action: 'outside_pill_click',
      insidePillBar: Boolean(e.target.closest('#task-pill-bar')),
    });
    return false;
  });

  const checkpoints = buildPhaseDispatcher(CHECKPOINT_ACTION_TABLE);
  const artifacts = buildPhaseDispatcher(ARTIFACT_ACTION_TABLE);

  const sessionEnd = buildPhaseDispatcher(SESSION_END_ACTION_TABLE, (e) => {
    const subtaskHolder = e.target.closest('[data-subtask-id]');
    const focusHolder = e.target.closest('.task-card[data-task-id], .msg[data-user-seq], .msg[data-msg-seq], .msg[data-task-id]');
    const clickedTid = focusHolder?.getAttribute('data-subtask-id') || focusHolder?.getAttribute('data-task-id') || null;
    const userSeqRaw = focusHolder?.getAttribute('data-user-seq') ?? null;
    const clickedUserSeq = userSeqRaw !== null && userSeqRaw !== '' && !Number.isNaN(Number(userSeqRaw)) ? Number(userSeqRaw) : null;
    const clickedTask = findTaskById(clickedTid);
    const clickPlan = UiSessionCardFocusAndBatchChip.evaluate({
      isInteractiveControl: Boolean(e.target.closest('button, a, input, textarea, select, form')),
      subtaskId: subtaskHolder?.getAttribute('data-subtask-id') || '',
      isSummaryElement: Boolean(e.target.closest('summary')),
      hasFocusHolder: Boolean(focusHolder),
      clickedTaskId: clickedTid,
      clickedUserSeq,
      clickedReqId: focusHolder?.getAttribute('data-request-id') || null,
      inTaskHead: Boolean(e.target.closest('.task-head')),
      clickedTaskAgentKey: clickedTask?.agentKey || '',
      clickedTaskAgentRole: clickedTask?.agentKey ? (findAgentByKey(clickedTask.agentKey)?.role || '') : '',
      clickedTaskProjId: clickedTask?.projectId || '',
      currentAgentKey: state.agentKey || '',
      currentProjId: state.projId || '',
      activeNodeId: state.activeNodeId || '',
    });
    if (clickPlan.decision === 'ignore') return false;
    if (clickPlan.decision === 'native_summary') return true;
    const msgBubble = e.target.closest('.msg[data-msg-seq] .msg-user-bubble, .msg[data-msg-seq] .md-body');
    const hasTextSel = Boolean(window.getSelection?.()?.toString?.());
    if (msgBubble && !hasTextSel && !e.target.closest('button, a, input, textarea, select, form, pre, code')) {
      const msgEl = msgBubble.closest('.msg[data-msg-seq]');
      const seq = Number(msgEl?.getAttribute('data-msg-seq'));
      if (Number.isFinite(seq) && seq > 0) {
        Object.assign(state, applyMessageInteractionTransition(state, { event: 'select_toggle', seq }));
      }
    }
    if (clickPlan.decision === 'navigate_subtask') {
      navigateToTaskInAgentView(clickPlan.subtaskId, findTaskById(clickPlan.subtaskId));
      return true;
    }
    if (clickPlan.decision === 'enter_implicit_session') {
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'enter_implicit_session', clickPlan.navPayload);
      state.debugLocked = true;
      void refreshAll();
      return true;
    }
    Object.assign(state, clickPlan.statePatch);
    debugSummaryEl.textContent = clickPlan.debugSummaryText;
    const { agent } = findCurrentSelection();
    renderChat(agent);
    if (state.debug && agent) void renderDebugPane(debugPaneEl, agent, clickedTid);
    return false;
  });

  document.addEventListener('pointerover', (e) => {
    if (e.pointerType !== 'mouse' || diffPopoverEl?.contains(e.target)) return;
    const hit = resolveHoverDiffPayload(e.target);
    if (!hit) return;
    if (diffPopoverAnchor !== hit.anchor || !diffPopoverEl || diffPopoverEl.classList.contains('hidden')) {
      showDiffPopover(hit.anchor, hit, { pinned: false });
    } else {
      clearDiffHideTimer();
    }
  });

  document.addEventListener('pointerout', (e) => {
    if (e.pointerType !== 'mouse' || diffPopoverPinned || !diffPopoverAnchor) return;
    const related = e.relatedTarget;
    if (related && (diffPopoverAnchor.contains(related) || diffPopoverEl?.contains(related))) return;
    if (diffPopoverAnchor.contains(e.target)) scheduleHideDiffPopover();
  });

  document.addEventListener('pointerdown', (e) => {
    if ((state.moreMenuMsgSeq !== null || state.selectedMsgSeq !== null) && !e.target.closest('.msg[data-msg-seq]')) {
      Object.assign(state, applyMessageInteractionTransition(state, { event: 'clear' }));
      const { agent } = findCurrentSelection();
      if (agent && state.editingMsgSeq === null) renderChat(agent);
    }
    if (!diffPopoverEl || diffPopoverEl.classList.contains('hidden')) return;
    if (diffPopoverEl.contains(e.target) || diffPopoverAnchor?.contains(e.target)) return;
    hideDiffPopover();
  });

  document.addEventListener('input', (e) => {
    const ta = e.target?.closest?.('.msg-inline-edit-input');
    if (!ta) return;
    state.editingMsgDraft = ta.value;
    ta.style.height = 'auto';
    ta.style.height = `${Math.max(46, Math.min(260, ta.scrollHeight))}px`;
    const seq = ta.getAttribute('data-edit-input-seq');
    const sendBtn = document.querySelector(`.msg-edit-send-btn[data-edit-send-seq="${seq}"]`);
    if (sendBtn) sendBtn.disabled = ta.value.trim().length === 0;
  });

  document.addEventListener('keydown', (e) => {
    const editTa = e.target?.closest?.('.msg-inline-edit-input');
    if (editTa) {
      const seq = editTa.getAttribute('data-edit-input-seq');
      if (e.key === 'Escape') {
        e.preventDefault();
        document.querySelector(`.msg-edit-cancel-btn[data-edit-cancel-seq="${seq}"]`)?.click();
        return;
      }
      if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        const sendBtn = document.querySelector(`.msg-edit-send-btn[data-edit-send-seq="${seq}"]`);
        if (sendBtn && !sendBtn.disabled) sendBtn.click();
        return;
      }
    }
    const lightboxOpen = Boolean(imageLightboxEl && !imageLightboxEl.classList.contains('hidden'));
    if (lightboxOpen && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      stepLightbox(e.key === 'ArrowLeft' ? -1 : 1);
      return;
    }
    if (e.key === 'Escape') {
      if (isHtmlDeliverableModalOpen()) { closeHtmlDeliverableModal(); return; }
      if (isNarrowCheckpointOverlayViewport() && isSessionCheckpointDrawerOpen()) {
        setSessionCheckpointDrawerOpen(false);
        return;
      }
      const escPlan = UiOverlayAndPopoverChip.evaluateEscape({
        lightboxOpen,
        openPillTaskId: state.openPillTaskId,
        openTopDockTab: state.openTopDockTab,
      });
      if (escPlan.closeLightbox) { closeImageLightbox(); return; }
      if (escPlan.hideDiffPopover) hideDiffPopover();
      if (escPlan.closePillOverlays) applyPillOverlayTransition({ action: 'open_drawer_task' });
      if (escPlan.closeModals) { closeChangesModal(); closeWorkspaceModal(); }
    }
  });

  return { sessionStart, checkpoints, artifacts, sessionEnd };
}
