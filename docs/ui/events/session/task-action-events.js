/**
 * Events layer: sole owner of task action, panel, runtime, link, and artifact interactions.
 * Driven by declarative phase action tables (SESSION_START / CHECKPOINT / ARTIFACT / SESSION_END).
 */

import { abortInFlightNavigationReads, apiClient } from '../../api/client.js';
import { state, findCurrentSelection, resolveProjectAgentKey, enforceExclusiveSpacePanel } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';
import { renderMarkdown } from '../../operators/checkpoint-view.js';
import { renderToolDiffHtml, renderTimingDetailPopoverHtml } from '../../operators/shell-tool.js';
import { renderStepItem } from '../../components/task-card.js';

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
import { applyUiNavTransition, captureNavGuard, isNavGuardCurrent } from '../../operators/ui-route-table.js';
import { runUiEffect } from '../../operators/ui-effect-table.js';
import { buildPhaseDispatcher, copyTextWithFallback } from '../../operators/dom-action-table.js';
import { buildAskExplicitDraft, setComposerTargetRef } from '../../views/session/composer-bar.js';

function parseEditedCardFiles(card) {
  if (!card) return [];
  for (const [attr, decode] of [
    ['data-changes-payload', decodeURIComponent],
    ['data-files-json', (x) => x],
  ]) {
    const raw = card.getAttribute(attr);
    if (!raw) continue;
    try {
      const parsed = JSON.parse(decode(raw));
      if (Array.isArray(parsed)) return parsed;
    } catch {}
  }
  return [];
}

function resolveHoverDiffPayload(el) {
  if (!el) return null;
  const timingHost = el.closest?.('[data-timing-popover-payload]');
  if (timingHost) {
    const raw = timingHost.getAttribute('data-timing-popover-payload');
    if (raw) {
      try {
        const html = renderTimingDetailPopoverHtml(JSON.parse(decodeURIComponent(raw)));
        if (html) return { anchor: timingHost, kind: 'timing', html };
      } catch {}
    }
  }
  const row = el.closest?.('.edited-files-row[data-open-change-path]');
  if (row) {
    const path = row.getAttribute('data-open-change-path');
    const fc = parseEditedCardFiles(row.closest('.edited-files-card')).find((f) => f?.path === path);
    if (fc?.diff) return { anchor: row, kind: 'diff', fileChange: fc };
  }
  const toolHost = el.closest?.('[data-hover-diff-payload]');
  if (toolHost) {
    const raw = toolHost.getAttribute('data-hover-diff-payload');
    if (raw) {
      try {
        const fc = JSON.parse(decodeURIComponent(raw));
        if (fc?.diff) return { anchor: toolHost, kind: 'diff', fileChange: fc };
      } catch {}
    }
  }
  return null;
}

let diffPopoverEl = null;
let diffPopoverAnchor = null;
let diffPopoverPinned = false;
let diffPopoverHideTimer = null;

function clearDiffHideTimer() {
  if (diffPopoverHideTimer) {
    clearTimeout(diffPopoverHideTimer);
    diffPopoverHideTimer = null;
  }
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
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const margin = 10;
  const popRect = pop.getBoundingClientRect();
  const popW = popRect.width || Math.min(560, vw - margin * 2);
  const popH = popRect.height || 260;
  const left = Math.max(margin, Math.min(rect.left, vw - margin - popW));
  let top = rect.top - popH - 8;
  if (top < margin) {
    const belowTop = rect.bottom + 8;
    top = (belowTop + popH <= vh - margin || vh - belowTop > rect.top)
      ? Math.min(belowTop, Math.max(margin, vh - popH - margin))
      : margin;
  }
  pop.style.left = `${Math.round(left)}px`;
  pop.style.top = `${Math.round(top)}px`;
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
  diffPopoverHideTimer = setTimeout(hideDiffPopover, 180);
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
  if (imageLightboxGallery.length <= 1) return;
  imageLightboxIndex = (imageLightboxIndex + delta + imageLightboxGallery.length) % imageLightboxGallery.length;
  imageLightboxZoomed = false;
  renderImageLightboxContent();
}

function renderImageLightboxContent() {
  if (!imageLightboxEl || imageLightboxGallery.length === 0) return;
  const item = imageLightboxGallery[imageLightboxIndex] || imageLightboxGallery[0];
  const imgEl = imageLightboxEl.querySelector('.image-lightbox-img');
  const stageEl = imageLightboxEl.querySelector('.image-lightbox-stage');
  if (imgEl) {
    imgEl.src = item.src || '';
    imgEl.alt = item.name || 'image';
    imgEl.classList.toggle('is-zoomed', imageLightboxZoomed);
  }
  stageEl?.classList.toggle('is-zoomed', imageLightboxZoomed);
  const titleEl = imageLightboxEl.querySelector('.image-lightbox-title');
  if (titleEl) titleEl.textContent = item.name || '图片预览';
  const countEl = imageLightboxEl.querySelector('.image-lightbox-count');
  if (countEl) countEl.textContent = imageLightboxGallery.length > 1 ? `${imageLightboxIndex + 1} / ${imageLightboxGallery.length}` : '';
  const hasMulti = imageLightboxGallery.length > 1;
  imageLightboxEl.querySelector('[data-lightbox-prev]')?.classList.toggle('hidden', !hasMulti);
  imageLightboxEl.querySelector('[data-lightbox-next]')?.classList.toggle('hidden', !hasMulti);
  const zoomBtn = imageLightboxEl.querySelector('[data-lightbox-zoom]');
  if (zoomBtn) zoomBtn.textContent = imageLightboxZoomed ? '适应屏幕' : '原图大小';
}

const LIGHTBOX_CLICK_TABLE = Object.freeze([
  ['[data-lightbox-close]', () => closeImageLightbox()],
  ['[data-lightbox-zoom]', () => { imageLightboxZoomed = !imageLightboxZoomed; renderImageLightboxContent(); }],
  ['[data-lightbox-prev]', () => stepLightbox(-1)],
  ['[data-lightbox-next]', () => stepLightbox(1)],
]);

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
  const validGallery = Array.isArray(gallery) && gallery.length > 0
    ? gallery.filter((g) => g?.src)
    : (src ? [{ src, name }] : []);
  if (validGallery.length === 0) return;
  const el = ensureImageLightboxEl();
  imageLightboxGallery = validGallery;
  imageLightboxIndex = Math.max(0, Math.min(startIndex, validGallery.length - 1));
  imageLightboxZoomed = false;
  renderImageLightboxContent();
  el.classList.remove('hidden');
}

function findAgentByKey(agentKey) {
  if (!agentKey) return null;
  const allProjs = [...(state.globalProjects || []), ...(state.workspaces || []).flatMap((w) => w.projects || [])];
  for (const p of allProjs) {
    const hit = (p.agents || []).find((x) => x.key === agentKey);
    if (hit) return hit;
  }
  return null;
}

function findTaskById(tid) {
  return tid ? (state.tasks.find((t) => t.taskId === tid) || state.allTasks.find((t) => t.taskId === tid) || null) : null;
}

export function registerPanelControls({ openPanel, closePanel }) {
  const PANEL_BTN_TABLE = [
    ['close-panel-btn', () => closePanel()],
    ['open-context-btn', () => void openPanel('context')],
    ['corner-ckpt-btn', () => void openPanel('checkpoints')],
    ['corner-trace-btn', () => void openPanel('trace')],
    ['corner-comm-btn', () => void openPanel('comm')],
  ];
  for (const [id, fn] of PANEL_BTN_TABLE) document.getElementById(id)?.addEventListener('click', fn);
}

export function registerRuntimeControls({ els: { toggleRuntimeBtn }, refreshAll, openPanel, closePanel, syncTabBar }) {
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
      closePanel();
      return;
    }
    applyUiNavTransition(state, 'switch_center_tab', {
      panelKind,
      mobilePane: 'center',
    });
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
    const targetPanel = item.getAttribute('data-panel-more');
    state.mobileMoreMenuOpen = false;
    switchCenterTabZeroReload(targetPanel);
  });
  document.addEventListener('click', (ev) => {
    if (!state.mobileMoreMenuOpen) return;
    if (ev.target?.closest?.('#pc-more-wrap')) return;
    state.mobileMoreMenuOpen = false;
    void syncTabBar?.();
  });
}



export function createTaskActionEvents(ctx, { autoGrowChatInput }) {
  const { els, refreshAll, renderChat, renderTaskPills, openPanel, closePanel } = ctx;
  const { debugSummaryEl, debugPaneEl, chatInput, panelContentEl } = els;

  async function submitWaitingAnswer(taskId, input) {
    if (!taskId || !input) return;
    state.waitingDrafts.delete(taskId);
    const targetTask = findTaskById(taskId);
    const curSel = findCurrentSelection();
    const candidates = [targetTask?.pendingAsk?.askedBy, targetTask?.proxyAgent, curSel.agent?.key, targetTask?.creatorId].filter(Boolean);
    let targetAgentKey = candidates.find((k) => {
      const role = findAgentByKey(k)?.role;
      return role === 'ceo' || role === 'explicit';
    });
    if (!targetAgentKey) {
      const pid = targetTask?.projectId || curSel.proj?.id;
      targetAgentKey = resolveProjectAgentKey(pid, 'explicit') || resolveProjectAgentKey(pid, 'ceo') || curSel.agent?.key;
    }
    await apiClient.sendChat({ input, taskId, ...(targetAgentKey ? { agentKey: targetAgentKey } : {}) });
    await refreshAll();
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
    const waitingInput = e.target?.closest?.('form[data-waiting-task] textarea, form[data-waiting-task] input');
    const formEl = waitingInput?.closest('form[data-waiting-task]');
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
      if (waitingForm.getAttribute('data-ask-multi') === '1') {
        const picked = Array.from(state.askMultiSelectedByTask?.get?.(taskId) || []);
        if (rawInput) picked.push(rawInput);
        if (picked.length === 0) return;
        state.askMultiSelectedByTask?.delete?.(taskId);
        await submitWaitingAnswer(taskId, picked.length === 1 ? picked[0] : `已选择：\n${picked.map((x) => `- ${x}`).join('\n')}`);
      } else if (rawInput) {
        await submitWaitingAnswer(taskId, rawInput);
      }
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
    const nextProjId = target?.projectId || state.projId;
    const nextScope = target?.projectId
      ? ((state.globalProjects || []).some((gp) => gp.id === target.projectId) ? 'global' : 'workspace')
      : state.scopeType;
    applyUiNavTransition(state, 'enter_implicit_session', {
      taskId: tid,
      ...(target?.agentKey ? { agentKey: target.agentKey } : {}),
      ...(nextProjId ? { projId: nextProjId, scopeType: nextScope } : {}),
      keepRemoteNode: Boolean(state.activeNodeId),
    });
    const feed = document.getElementById('chat-feed');
    if (feed) feed.dataset.lastHtml = '';
    closePanel();
    void refreshAll();
  }

  function openTaskDrawerWithUnifiedNav(tid, taskObj) {
    const resolvedTask = taskObj || findTaskById(tid) || { taskId: tid };
    const resolvedProjId = resolvedTask?.projectId || state.projId || '';
    const resolvedScope = resolvedProjId
      ? ((state.globalProjects || []).some((gp) => gp.id === resolvedProjId) ? 'global' : 'workspace')
      : state.scopeType;
    void openTaskDetailDrawer(resolvedTask, {
      projectId: resolvedProjId,
      openDoc: (docPath, cwd) => void openPanel('doc', { path: docPath, cwd }),
      openAgentSession: (aKey, taskId) => {
        void closeTaskDetailDrawer();
        abortInFlightNavigationReads();
        const nextTaskId = taskId || null;
        const nextAgentKey = aKey || resolvedTask?.agentKey || state.agentKey;
        applyUiNavTransition(state, nextTaskId ? 'enter_implicit_session' : 'drill_agent_session', {
          agentKey: nextAgentKey,
          ...(resolvedProjId ? { projId: resolvedProjId, scopeType: resolvedScope } : {}),
          ...(nextTaskId ? { taskId: nextTaskId } : {}),
          keepRemoteNode: Boolean(state.activeNodeId),
          mobilePane: 'session',
        });
        const feed = document.getElementById('chat-feed');
        if (feed) feed.dataset.lastHtml = '';
        closePanel();
        void refreshAll();
      },
      openScopedBoard: (rootTaskId) => {
        void closeTaskDetailDrawer();
        applyUiNavTransition(state, 'switch_center_tab', {
          panelKind: 'board',
          rootTaskId: rootTaskId || null,
          mobilePane: 'center',
        });
        void openPanel('board');
      },
      openScopedGraph: (rootTaskId) => {
        void closeTaskDetailDrawer();
        applyUiNavTransition(state, 'switch_center_tab', {
          panelKind: 'graph',
          rootTaskId: rootTaskId || null,
          mobilePane: 'center',
        });
        void openPanel('graph');
      },
      refreshCenter: () => refreshAll(),
    });
  }

  async function runAuditAction(btn, id, apiFn, pendingLabel, errPrefix) {
    if (!id) return;
    btn.disabled = true;
    const origLabel = btn.textContent;
    btn.textContent = pendingLabel;
    try {
      const created = (await apiFn(id))?.task || null;
      if (created?.taskId) {
        abortInFlightNavigationReads();
        applyUiNavTransition(state, 'enter_implicit_session', {
          taskId: created.taskId,
          ...(created.agentKey ? { agentKey: created.agentKey } : {}),
          ...(created.projectId ? { projId: created.projectId } : {}),
          scopeType: (!created.projectId || created.projectId === 'global') ? 'global' : 'workspace',
          keepRemoteNode: Boolean(state.activeNodeId),
        });
      }
      await refreshAll();
    } catch (err) {
      btn.disabled = false;
      btn.textContent = origLabel;
      alert(`${errPrefix}：${err?.message || err}`);
    }
  }

  const SESSION_START_ACTION_TABLE = [
    ['button[data-open-design-from-session]', (btn) => {
      const designId = btn.getAttribute('data-open-design-from-session');
      if (!designId) return false;
      state.activeDesignId = designId;
      void openPanel('design', {
        designId,
        projectId: btn.getAttribute('data-project-id') || '',
      });
    }],
    ['button[data-ask-multi-submit]', async (btn) => {
      const tid = btn.getAttribute('data-ask-multi-submit');
      if (!tid) return;
      const formEl = btn.closest('form[data-waiting-task]');
      const extraText = formEl?.querySelector('textarea, input')?.value?.trim() || String(state.waitingDrafts?.get?.(tid) || '').trim();
      const picked = Array.from(state.askMultiSelectedByTask?.get?.(tid) || []);
      if (extraText) picked.push(extraText);
      if (picked.length === 0) { formEl?.querySelector('input')?.focus(); return; }
      btn.disabled = true;
      state.askMultiSelectedByTask?.delete?.(tid);
      await submitWaitingAnswer(tid, picked.length === 1 ? picked[0] : `已选择：\n${picked.map((x) => `- ${x}`).join('\n')}`);
    }],
    ['button[data-ask-opt][data-ask-task]', async (btn) => {
      const tid = btn.getAttribute('data-ask-task');
      if (btn.getAttribute('data-ask-multi-toggle') === 'true') {
        const label = btn.getAttribute('data-ask-opt') || '';
        if (!state.askMultiSelectedByTask) state.askMultiSelectedByTask = new Map();
        const set = state.askMultiSelectedByTask.get(tid) || new Set();
        set.has(label) ? set.delete(label) : set.add(label);
        state.askMultiSelectedByTask.set(tid, set);
        const isSel = set.has(label);
        btn.classList.toggle('is-selected', isSel);
        btn.setAttribute('aria-pressed', isSel ? 'true' : 'false');
        const idxEl = btn.querySelector('.ask-choice-idx');
        const arrEl = btn.querySelector('.ask-choice-arrow');
        if (idxEl) idxEl.textContent = isSel ? '☑' : '☐';
        if (arrEl) arrEl.textContent = isSel ? '✓' : '+';
        const submitBtn = document.querySelector(`button[data-ask-multi-submit="${CSS.escape(tid)}"]`);
        if (submitBtn) submitBtn.textContent = `提交已选${set.size > 0 ? ` (${set.size})` : ''}`;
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
      await submitWaitingAnswer(tid, btn.getAttribute('data-ask-opt'));
    }],
    ['button[data-top-dock-toggle]', (btn) => {
      const tab = btn.getAttribute('data-top-dock-toggle');
      const nextTab = state.openTopDockTab === tab ? null : tab;
      if (nextTab) enforceExclusiveSpacePanel('pillPopover');
      state.openTopDockTab = nextTab;
      renderTaskPills();
    }],
    ['button[data-top-dock-close]', () => { state.openTopDockTab = null; renderTaskPills(); }],
    ['button[data-pill-bar-toggle]', () => {
      const nextExpanded = !state.taskPillBarExpanded;
      if (nextExpanded) enforceExclusiveSpacePanel('pillBar');
      else state.openPillTaskId = null;
      state.taskPillBarExpanded = nextExpanded;
      renderTaskPills();
    }],
    ['button[data-pill-task]', (btn) => {
      const tid = btn.getAttribute('data-pill-task');
      const nextOpen = state.openPillTaskId === tid ? null : tid;
      if (nextOpen) { enforceExclusiveSpacePanel('pillPopover'); state.taskPillBarExpanded = true; }
      state.openPillTaskId = nextOpen;
      renderTaskPills();
    }],
    ['button[data-open-drawer-task]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const tid = btn.getAttribute('data-open-drawer-task');
      if (!tid) return;
      state.openTopDockTab = null;
      state.openPillTaskId = null;
      renderTaskPills();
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
      const checked = Array.from(host.querySelectorAll(sel)).map((cb) => cb.getAttribute('data-board-batch-check') || '').filter(Boolean);
      if (checked.length === 0) { alert('请先勾选至少一项已完成任务。'); return; }
      const taskIds = checked.filter((tok) => tok.startsWith('task:')).map((tok) => tok.slice(5));
      const ticketIds = checked.filter((tok) => tok.startsWith('ticket:')).map((tok) => tok.slice(7));
      const statusEl = host.querySelector('[data-board-batch-status]');
      const origLabel = btn.textContent;
      btn.disabled = true;
      btn.textContent = `解析锚点并派发中 (${checked.length})...`;
      if (statusEl) statusEl.textContent = `正在按 Bug/Feature 锚点解析并派发 ${checked.length} 项独立 Review...`;
      try {
        const summaryLines = [];
        if (taskIds.length > 0) {
          const res = await apiClient.batchReviewTasks(taskIds);
          const bugAnchored = Array.isArray(res?.bugAnchored) ? res.bugAnchored : [];
          const unlinked = Array.isArray(res?.unlinkedTasks) ? res.unlinkedTasks : [];
          if (bugAnchored.length > 0) summaryLines.push(`已按关联 Bug/Feature 锚点派发 Review（${bugAnchored.length} 项）：${bugAnchored.map((b) => `${b.bugId}（${b.title}）`).join('、')}`);
          if (unlinked.length > 0) summaryLines.push(`未关联 Bug/Feature，已单独按任务派发 Review（${unlinked.length} 项）：${unlinked.map((u) => `「${u.title}」`).join('、')}`);
          if ((res?.failedCount || 0) > 0) summaryLines.push(`失败 ${res.failedCount} 项。`);
        }
        if (ticketIds.length > 0) {
          const tRes = await Promise.allSettled(ticketIds.map((id) => apiClient.auditTicket(id)));
          summaryLines.push(`已按 Ticket 派发 Review（${tRes.filter((r) => r.status === 'fulfilled').length}/${ticketIds.length} 项）。`);
        }
        host.querySelectorAll('input[type="checkbox"][data-board-batch-check]').forEach((cb) => { cb.checked = false; });
        if (statusEl) {
          statusEl.textContent = summaryLines.length > 0
            ? `${summaryLines.join('\n')}\n请在左侧「深度审计 Auditor」查看进度。`
            : '已派发独立 Review，请在左侧「深度审计 Auditor」查看进度。';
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
    ['[data-open-doc-path]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const docPath = btn.getAttribute('data-open-doc-path');
      if (docPath) void openPanel('doc', { path: docPath, cwd: btn.getAttribute('data-doc-cwd') || '' });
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
      await runUiEffect('system.open_file', { path: docPath, cwd: btn.getAttribute('data-doc-cwd') || '' }, ctx);
      setTimeout(() => { btn.disabled = false; btn.textContent = orig; }, 1200);
    }],
  ];

  const SIMPLE_TASK_OP_ROWS = [
    ['data-close-task', (id) => apiClient.closeTask(id, state.agentKey || undefined), true],
    ['data-stop-task', (id) => apiClient.stopTask(id), false],
    ['data-resume-task', (id) => apiClient.resumeTask(id), false],
    ['data-reopen-task', (id) => apiClient.reopenTask(id), true],
    ['data-start-task', (id) => apiClient.startTask(id), false],
    ['data-archive-task', (id) => apiClient.archiveTask(id), true],
    ['data-unarchive-task', (id) => apiClient.unarchiveTask(id), true],
    ['data-remove-task', (id) => apiClient.removeTask(id), false],
  ].map(([attr, fn, disableBtn]) => [
    `button[${attr}]`,
    async (btn) => {
      const tid = btn.getAttribute(attr);
      if (!tid) return;
      btn.closest('.live-delegated-menu')?.removeAttribute('open');
      if (disableBtn) btn.disabled = true;
      await fn(tid);
      await refreshAll();
    },
  ]);

  const SESSION_END_ACTION_TABLE = [
    ...SIMPLE_TASK_OP_ROWS,
    ['button[data-live-ask-explicit]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const taskId = btn.getAttribute('data-live-ask-explicit') || '';
      if (!taskId) return;
      const ref = {
        mode: 'ask',
        taskId,
        rootTaskId: btn.getAttribute('data-root-task-id') || taskId,
        ticketId: btn.getAttribute('data-ticket-id') || '',
        title: btn.getAttribute('data-task-title') || taskId,
        agentKey: btn.getAttribute('data-agent-key') || '',
      };
      setComposerTargetRef(ref, { prefillText: buildAskExplicitDraft(ref), focusInput: true });
    }],
    ['button[data-live-instruct-explicit]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      const taskId = btn.getAttribute('data-live-instruct-explicit') || '';
      if (!taskId) return;
      const ref = {
        mode: 'instruct',
        taskId,
        rootTaskId: btn.getAttribute('data-root-task-id') || taskId,
        ticketId: btn.getAttribute('data-ticket-id') || '',
        title: btn.getAttribute('data-task-title') || taskId,
        agentKey: btn.getAttribute('data-agent-key') || '',
      };
      setComposerTargetRef(ref, { prefillText: '', focusInput: true });
    }],
    ['button[data-live-open-graph]', (btn, e) => {
      e.preventDefault();
      e.stopPropagation();
      btn.closest('.live-delegated-menu')?.removeAttribute('open');
      const rootId = btn.getAttribute('data-root-task-id') || btn.getAttribute('data-live-open-graph') || null;
      const targetProjId = btn.getAttribute('data-proj-id') || state.projId || null;
      if (targetProjId && targetProjId !== state.projId) {
        state.projId = targetProjId;
      }
      applyUiNavTransition(state, 'switch_center_tab', {
        panelKind: 'graph',
        rootTaskId: rootId,
        mobilePane: 'center',
      });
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
      const targetKey = btn.getAttribute('data-jump-callchain-agent');
      if (!targetKey) return;
      abortInFlightNavigationReads();
      const pid = targetKey.split(':')[0];
      const isGlobalProj = Boolean(pid && (state.globalProjects || []).some((gp) => gp.id === pid));
      applyUiNavTransition(state, 'drill_agent_session', {
        agentKey: targetKey,
        ...(pid ? { projId: pid, scopeType: isGlobalProj ? 'global' : 'workspace' } : {}),
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      closePanel();
      await refreshAll();
    }],
    ['button[data-trace-task]', (btn) => openPanel('trace', btn.getAttribute('data-trace-task'))],
    ['button[data-ckpt-task]', (btn) => openPanel('checkpoints', btn.getAttribute('data-ckpt-task'))],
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
      if (!tid) return;
      const taskObj = (state.tasks || []).find((t) => t?.taskId === tid)
        || (state.allTasks || []).find((t) => t?.taskId === tid)
        || { taskId: tid };
      openTaskDrawerWithUnifiedNav(tid, taskObj);
    }],
    ['button[data-copy-seq]', async (btn) => {
      const msg = state.messages.find((m) => m.seq === Number(btn.getAttribute('data-copy-seq')));
      if (msg?.data?.content && navigator.clipboard) {
        await navigator.clipboard.writeText(String(msg.data.content)).catch(() => {});
        btn.textContent = '已复制';
        setTimeout(() => { btn.textContent = '复制'; }, 1200);
      }
    }],
    ['button[data-remove-seq]', async (btn) => {
      const { agent } = findCurrentSelection();
      if (agent) await runUiEffect('session.remove_seq', { agentKey: agent.key, seq: Number(btn.getAttribute('data-remove-seq')) }, ctx);
    }],
    ['button[data-fork-seq]', async (btn) => {
      const { agent } = findCurrentSelection();
      if (agent) await runUiEffect('session.fork_seq', { agentKey: agent.key, seq: Number(btn.getAttribute('data-fork-seq')) }, ctx);
    }],
    ['button[data-rerun-seq]', (btn) => {
      const seq = Number(btn.getAttribute('data-rerun-seq'));
      const msg = state.messages.find((m) => m.seq === seq);
      if (!msg) return;
      const content = String(msg.data?.content || '');
      const imgs = Array.isArray(msg.data?.images) ? msg.data.images.slice() : [];
      if (!content && imgs.length === 0) return;
      state.rerunFromSeq = seq;
      state.rerunAgentKey = state.agentKey || '';
      state.rerunImages = imgs;
      chatInput.value = content;
      autoGrowChatInput();
      chatInput.focus();
      const banner = document.getElementById('rerun-banner');
      const bannerText = document.getElementById('rerun-banner-text');
      if (banner && bannerText) {
        const imgHint = imgs.length > 0 ? `（附带 ${imgs.length} 张原图）` : '';
        bannerText.textContent = `重跑自 #${seq}${imgHint}（将回退 #${seq} 及之后的上下文与显示，可直接发送或编辑后发送）`;
        banner.classList.remove('hidden');
      }
    }],
  ];

  const sessionStart = buildPhaseDispatcher(SESSION_START_ACTION_TABLE, (e) => {
    if ((state.openPillTaskId || state.openTopDockTab) && !e.target.closest('#task-pill-bar')) {
      state.openPillTaskId = null;
      state.openTopDockTab = null;
      renderTaskPills();
    }
    return false;
  });

  const checkpoints = buildPhaseDispatcher(CHECKPOINT_ACTION_TABLE);
  const artifacts = buildPhaseDispatcher(ARTIFACT_ACTION_TABLE);

  const sessionEnd = buildPhaseDispatcher(SESSION_END_ACTION_TABLE, (e) => {
    if (e.target.closest('button, a, input, textarea, select, form')) return false;
    const subtaskHolder = e.target.closest('[data-subtask-id]');
    if (subtaskHolder) {
      const subTid = subtaskHolder.getAttribute('data-subtask-id');
      if (subTid) { navigateToTaskInAgentView(subTid, findTaskById(subTid)); return true; }
    }
    if (e.target.closest('summary')) return true;
    const focusHolder = e.target.closest('.task-card[data-task-id], .msg[data-user-seq], .msg[data-msg-seq], .msg[data-task-id]');
    if (!focusHolder) return false;
    const clickedTid = focusHolder.getAttribute('data-subtask-id') || focusHolder.getAttribute('data-task-id') || null;
    const userSeqRaw = focusHolder.getAttribute('data-user-seq');
    const clickedUserSeq = userSeqRaw !== null && userSeqRaw !== '' && !Number.isNaN(Number(userSeqRaw)) ? Number(userSeqRaw) : null;
    const clickedReqId = focusHolder.getAttribute('data-request-id') || null;
    const clickedTask = findTaskById(clickedTid);
    if (
      clickedTid &&
      e.target.closest('.task-head') &&
      clickedTask?.agentKey &&
      findAgentByKey(clickedTask.agentKey)?.role === 'implicit' &&
      state.agentKey !== clickedTask.agentKey
    ) {
      const targetProjId = clickedTask.projectId || state.projId;
      abortInFlightNavigationReads();
      applyUiNavTransition(state, 'enter_implicit_session', {
        agentKey: clickedTask.agentKey,
        ...(targetProjId ? { projId: targetProjId } : {}),
        taskId: clickedTid,
        keepRemoteNode: Boolean(state.activeNodeId),
      });
      state.debugLocked = true;
      void refreshAll();
      return true;
    }
    Object.assign(state, {
      debugLocked: true, selectedTaskId: clickedTid, selectedUserSeq: clickedUserSeq,
      selectedRequestId: clickedReqId, debugReqIndex: null,
    });
    debugSummaryEl.textContent = clickedUserSeq !== null
      ? `Debug · 已锁定请求 #${clickedUserSeq}${clickedTid ? ` (${clickedTid})` : ''}`
      : (clickedTid ? `Debug · 已锁定任务 ${clickedTid}` : 'Debug · 已锁定当前请求');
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
    if (!diffPopoverEl || diffPopoverEl.classList.contains('hidden')) return;
    if (diffPopoverEl.contains(e.target) || diffPopoverAnchor?.contains(e.target)) return;
    hideDiffPopover();
  });

  document.addEventListener('keydown', (e) => {
    if (imageLightboxEl && !imageLightboxEl.classList.contains('hidden')) {
      if (e.key === 'Escape') { closeImageLightbox(); return; }
      if (e.key === 'ArrowLeft') { stepLightbox(-1); return; }
      if (e.key === 'ArrowRight') { stepLightbox(1); return; }
    }
    if (e.key === 'Escape') {
      hideDiffPopover();
      if (state.openPillTaskId || state.openTopDockTab) {
        state.openPillTaskId = null;
        state.openTopDockTab = null;
        renderTaskPills();
      }
      closeChangesModal();
      closeWorkspaceModal();
    }
  });

  return { sessionStart, checkpoints, artifacts, sessionEnd };
}
