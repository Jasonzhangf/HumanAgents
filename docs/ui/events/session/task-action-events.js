/**
 * Events layer: sole owner of task action, panel, runtime, link, and artifact interactions.
 * Exports task-action factories plus image, panel, and runtime control registrars.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection, resolveProjectAgentKey } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';
import { renderMarkdown } from '../../operators/checkpoint-view.js';
import { renderToolDiffHtml, renderTimingDetailPopoverHtml } from '../../operators/shell-tool.js';
import { openChangesModal, selectChangesModalFile, closeChangesModal } from '../../components/changes-modal.js';
import { closeWorkspaceModal } from '../../components/workspace-modal.js';
import { renderStepItem } from '../../components/task-card.js';
import { renderDebugPane } from '../../views/debug-pane.js';
import { pushNavSnapshot } from '../../views/session-view.js';

function parseEditedCardFiles(card) {
  if (!card) return [];
  const encPayload = card.getAttribute('data-changes-payload');
  if (encPayload) {
    try {
      const parsed = JSON.parse(decodeURIComponent(encPayload));
      if (Array.isArray(parsed)) return parsed;
    } catch {}
  }
  const raw = card.getAttribute('data-files-json');
  if (raw) {
    try {
      const parsed = JSON.parse(raw);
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
        const timingPayload = JSON.parse(decodeURIComponent(raw));
        const html = renderTimingDetailPopoverHtml(timingPayload);
        if (html) return { anchor: timingHost, kind: 'timing', html };
      } catch {}
    }
  }
  const row = el.closest?.('.edited-files-row[data-open-change-path]');
  if (row) {
    const path = row.getAttribute('data-open-change-path');
    const files = parseEditedCardFiles(row.closest('.edited-files-card'));
    const fc = files.find((f) => f && f.path === path) || null;
    if (fc && fc.diff) return { anchor: row, kind: 'diff', fileChange: fc };
  }
  const toolHost = el.closest?.('[data-hover-diff-payload]');
  if (toolHost) {
    const raw = toolHost.getAttribute('data-hover-diff-payload');
    if (raw) {
      try {
        const fc = JSON.parse(decodeURIComponent(raw));
        if (fc && fc.diff) return { anchor: toolHost, kind: 'diff', fileChange: fc };
      } catch {}
    }
  }
  return null;
}

let diffPopoverEl = null;
let diffPopoverAnchor = null;
let diffPopoverPinned = false;
let diffPopoverHideTimer = null;

function ensureDiffPopoverEl() {
  if (diffPopoverEl && document.body.contains(diffPopoverEl)) return diffPopoverEl;
  diffPopoverEl = document.createElement('div');
  diffPopoverEl.id = 'diff-hover-popover';
  diffPopoverEl.className = 'diff-hover-popover hidden';
  diffPopoverEl.setAttribute('role', 'dialog');
  diffPopoverEl.setAttribute('aria-label', '文件变更预览');
  diffPopoverEl.addEventListener('pointerenter', () => {
    if (diffPopoverHideTimer) {
      clearTimeout(diffPopoverHideTimer);
      diffPopoverHideTimer = null;
    }
  });
  diffPopoverEl.addEventListener('pointerleave', (ev) => {
    if (ev.pointerType === 'mouse' && !diffPopoverPinned) {
      scheduleHideDiffPopover();
    }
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

  let left = rect.left;
  if (left + popW > vw - margin) left = vw - margin - popW;
  if (left < margin) left = margin;

  let top = rect.top - popH - 8;
  if (top < margin) {
    const belowTop = rect.bottom + 8;
    if (belowTop + popH <= vh - margin || vh - belowTop > rect.top) {
      top = Math.min(belowTop, Math.max(margin, vh - popH - margin));
    } else {
      top = margin;
    }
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
  if (diffPopoverHideTimer) {
    clearTimeout(diffPopoverHideTimer);
    diffPopoverHideTimer = null;
  }
  const pop = ensureDiffPopoverEl();
  diffPopoverAnchor = anchor;
  diffPopoverPinned = pinned;
  pop.classList.toggle('is-timing-popover', isTiming);
  pop.innerHTML = html;
  pop.classList.remove('hidden');
  positionDiffPopover(pop, anchor);
}

function hideDiffPopover() {
  if (diffPopoverHideTimer) {
    clearTimeout(diffPopoverHideTimer);
    diffPopoverHideTimer = null;
  }
  diffPopoverAnchor = null;
  diffPopoverPinned = false;
  if (diffPopoverEl) diffPopoverEl.classList.add('hidden');
}

function scheduleHideDiffPopover() {
  if (diffPopoverHideTimer) clearTimeout(diffPopoverHideTimer);
  diffPopoverHideTimer = setTimeout(() => {
    hideDiffPopover();
  }, 180);
}

let imageLightboxEl = null;
let imageLightboxGallery = [];
let imageLightboxIndex = 0;
let imageLightboxZoomed = false;

function closeImageLightbox() {
  if (imageLightboxEl) {
    imageLightboxEl.classList.add('hidden');
    const imgEl = imageLightboxEl.querySelector('.image-lightbox-img');
    if (imgEl) imgEl.removeAttribute('src');
  }
  imageLightboxGallery = [];
  imageLightboxIndex = 0;
  imageLightboxZoomed = false;
}

function renderImageLightboxContent() {
  if (!imageLightboxEl || imageLightboxGallery.length === 0) return;
  const item = imageLightboxGallery[imageLightboxIndex] || imageLightboxGallery[0];
  const imgEl = imageLightboxEl.querySelector('.image-lightbox-img');
  const titleEl = imageLightboxEl.querySelector('.image-lightbox-title');
  const countEl = imageLightboxEl.querySelector('.image-lightbox-count');
  const prevBtn = imageLightboxEl.querySelector('[data-lightbox-prev]');
  const nextBtn = imageLightboxEl.querySelector('[data-lightbox-next]');
  const zoomBtn = imageLightboxEl.querySelector('[data-lightbox-zoom]');
  const stageEl = imageLightboxEl.querySelector('.image-lightbox-stage');
  if (imgEl) {
    imgEl.src = item.src || '';
    imgEl.alt = item.name || 'image';
    imgEl.classList.toggle('is-zoomed', imageLightboxZoomed);
  }
  if (stageEl) stageEl.classList.toggle('is-zoomed', imageLightboxZoomed);
  if (titleEl) titleEl.textContent = item.name || '图片预览';
  if (countEl) {
    countEl.textContent = imageLightboxGallery.length > 1
      ? `${imageLightboxIndex + 1} / ${imageLightboxGallery.length}`
      : '';
  }
  const hasMulti = imageLightboxGallery.length > 1;
  prevBtn?.classList.toggle('hidden', !hasMulti);
  nextBtn?.classList.toggle('hidden', !hasMulti);
  if (zoomBtn) zoomBtn.textContent = imageLightboxZoomed ? '适应屏幕' : '原图大小';
}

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
      <div class="image-lightbox-meta">
        <span class="image-lightbox-title">图片预览</span>
        <span class="image-lightbox-count"></span>
      </div>
      <div class="image-lightbox-actions">
        <button type="button" class="subtle-btn" data-lightbox-zoom="1">原图大小</button>
        <button type="button" class="subtle-btn" data-lightbox-close="1" aria-label="关闭">关闭 ×</button>
      </div>
    </div>
    <button type="button" class="image-lightbox-nav prev hidden" data-lightbox-prev="1" aria-label="上一张">‹</button>
    <div class="image-lightbox-stage" data-lightbox-backdrop="1">
      <img class="image-lightbox-img" alt="preview" />
    </div>
    <button type="button" class="image-lightbox-nav next hidden" data-lightbox-next="1" aria-label="下一张">›</button>
  `;
  imageLightboxEl.addEventListener('click', (ev) => {
    if (ev.target.closest('[data-lightbox-close]')) {
      closeImageLightbox();
      return;
    }
    if (ev.target.closest('[data-lightbox-zoom]')) {
      imageLightboxZoomed = !imageLightboxZoomed;
      renderImageLightboxContent();
      return;
    }
    if (ev.target.closest('[data-lightbox-prev]')) {
      if (imageLightboxGallery.length > 1) {
        imageLightboxIndex = (imageLightboxIndex - 1 + imageLightboxGallery.length) % imageLightboxGallery.length;
        imageLightboxZoomed = false;
        renderImageLightboxContent();
      }
      return;
    }
    if (ev.target.closest('[data-lightbox-next]')) {
      if (imageLightboxGallery.length > 1) {
        imageLightboxIndex = (imageLightboxIndex + 1) % imageLightboxGallery.length;
        imageLightboxZoomed = false;
        renderImageLightboxContent();
      }
      return;
    }
    if (ev.target.classList.contains('image-lightbox-img')) {
      imageLightboxZoomed = !imageLightboxZoomed;
      renderImageLightboxContent();
      return;
    }
    if (ev.target === imageLightboxEl || ev.target.hasAttribute('data-lightbox-backdrop')) {
      closeImageLightbox();
    }
  });
  document.body.appendChild(imageLightboxEl);
  return imageLightboxEl;
}

export function openImageLightbox(src, name = 'image', gallery = null, startIndex = 0) {
  const validGallery = Array.isArray(gallery) && gallery.length > 0
    ? gallery.filter((g) => g && g.src)
    : (src ? [{ src, name }] : []);
  if (validGallery.length === 0) return;
  const el = ensureImageLightboxEl();
  imageLightboxGallery = validGallery;
  imageLightboxIndex = Math.max(0, Math.min(startIndex, validGallery.length - 1));
  imageLightboxZoomed = false;
  renderImageLightboxContent();
  el.classList.remove('hidden');
}

function isAgentImplicit(agentKey) {
  if (!agentKey) return false;
  for (const p of state.globalProjects) {
    const a = p.agents?.find((x) => x.key === agentKey);
    if (a) return a.role === 'implicit';
  }
  for (const ws of state.workspaces) {
    for (const p of ws.projects) {
      const a = p.agents?.find((x) => x.key === agentKey);
      if (a) return a.role === 'implicit';
    }
  }
  return false;
}



export function registerPanelControls({ openPanel, closePanel }) {
  document.getElementById('close-panel-btn')?.addEventListener('click', closePanel);
  document.getElementById('back-to-session-tab-btn')?.addEventListener('click', closePanel);
  document.getElementById('open-context-btn')?.addEventListener('click', () => void openPanel('context'));
  document.getElementById('corner-ckpt-btn')?.addEventListener('click', () => void openPanel('checkpoints'));
  document.getElementById('corner-trace-btn')?.addEventListener('click', () => void openPanel('trace'));
  document.getElementById('corner-comm-btn')?.addEventListener('click', () => void openPanel('comm'));

}

export function registerRuntimeControls({ els: { toggleRuntimeBtn }, refreshAll, openPanel, closePanel }) {
  toggleRuntimeBtn?.addEventListener('click', async () => {
    const { proj, agent } = findCurrentSelection();
    if (state.viewMode === 'project' && proj) {
      state.viewMode = 'agent';
      state.agentKey = proj.agents[0]?.key || null;
      closePanel();
      await refreshAll();
      return;
    }
    if (!agent) return;
    await apiClient.setAgentRuntime(agent.key, !agent.live);
    await refreshAll();
  });

  for (const b of document.querySelectorAll('.tool-tab')) {
    b.addEventListener('click', () => {
      if (b.dataset.panel === 'session') closePanel();
      else void openPanel(b.dataset.panel);
    });
  }

}

export function createTaskActionEvents(ctx, { autoGrowChatInput }) {
  const { els, refreshAll, renderView, renderChat, renderTaskPills, openPanel, closePanel } = ctx;
  const { toggleRuntimeBtn, debugToggleBtn, debugSummaryEl, debugPaneEl, chatForm, chatInput, turboModeBtn } = els;
  document.addEventListener('input', (e) => {
    const form = e.target.closest?.('form[data-waiting-task]');
    if (!form) return;
    const tid = form.getAttribute('data-waiting-task');
    if (tid && e.target instanceof HTMLInputElement) {
      state.waitingDrafts.set(tid, e.target.value);
    }
  });

  async function submitWaitingAnswer(taskId, input) {
    if (!taskId || !input) return;
    state.waitingDrafts.delete(taskId);
    const targetTask = state.tasks.find((t) => t.taskId === taskId)
      || state.allTasks.find((t) => t.taskId === taskId);
    const curSel = findCurrentSelection();
    const isExplicitRole = (key) => {
      if (!key) return false;
      const allProjs = [...(state.globalProjects || []), ...(state.workspaces || []).flatMap((w) => w.projects || [])];
      for (const p of allProjs) {
        const matched = (p.agents || []).find((a) => a.key === key);
        if (matched) return matched.role === 'ceo' || matched.role === 'explicit';
      }
      return false;
    };
    const candidates = [
      targetTask?.pendingAsk?.askedBy,
      targetTask?.proxyAgent,
      curSel.agent?.key,
      targetTask?.creatorId,
    ].filter(Boolean);
    let targetAgentKey = candidates.find(isExplicitRole);
    if (!targetAgentKey) {
      const pid = targetTask?.projectId || curSel.proj?.id;
      targetAgentKey = resolveProjectAgentKey(pid, 'explicit') || resolveProjectAgentKey(pid, 'ceo') || curSel.agent?.key;
    }
    await apiClient.sendChat({ input, taskId, ...(targetAgentKey ? { agentKey: targetAgentKey } : {}) });
    await refreshAll();
  }

  document.addEventListener('input', (e) => {
    const waitingInput = e.target?.closest?.('form[data-waiting-task] input');
    if (waitingInput) {
      const formEl = waitingInput.closest('form[data-waiting-task]');
      const tid = formEl?.getAttribute('data-waiting-task');
      if (tid) {
        state.waitingDrafts.set(tid, waitingInput.value);
        state.customAskOpenTaskIds?.add?.(tid);
      }
    }
  });

  document.addEventListener('focusin', (e) => {
    const waitingInput = e.target?.closest?.('form[data-waiting-task] input');
    if (waitingInput) {
      const formEl = waitingInput.closest('form[data-waiting-task]');
      const tid = formEl?.getAttribute('data-waiting-task');
      if (tid) {
        state.customAskOpenTaskIds?.add?.(tid);
        const customBtn = formEl.parentElement?.querySelector(`button[data-ask-task="${CSS.escape(tid)}"][data-ask-custom="true"]`);
        if (customBtn) customBtn.classList.add('is-selected');
      }
    }
  });

  document.addEventListener('submit', async (e) => {
    const waitingForm = e.target.closest('form[data-waiting-task]');
    if (waitingForm) {
      e.preventDefault();
      const taskId = waitingForm.getAttribute('data-waiting-task');
      const isMulti = waitingForm.getAttribute('data-ask-multi') === '1';
      const rawInput = waitingForm.querySelector('input')?.value?.trim() || '';
      if (isMulti) {
        const picked = Array.from(state.askMultiSelectedByTask?.get?.(taskId) || []);
        if (rawInput) picked.push(rawInput);
        if (picked.length === 0) return;
        state.askMultiSelectedByTask?.delete?.(taskId);
        await submitWaitingAnswer(taskId, picked.length === 1 ? picked[0] : `已选择：\n${picked.map((x) => `- ${x}`).join('\n')}`);
        return;
      }
      if (!rawInput) return;
      await submitWaitingAnswer(taskId, rawInput);
      return;
    }
    const editCkptForm = e.target.closest('form[data-edit-ckpt-form]');
    if (editCkptForm) {
      e.preventDefault();
      const tid = editCkptForm.getAttribute('data-edit-ckpt-task');
      const cid = editCkptForm.getAttribute('data-edit-ckpt-form');
      const title = editCkptForm.querySelector('[name="title"]')?.value?.trim() || '';
      const summary = editCkptForm.querySelector('[name="summary"]')?.value?.trim() || '';
      const detail = editCkptForm.querySelector('[name="detail"]')?.value?.trim() || '';
      await apiClient.editCheckpoint(tid, cid, { title, summary, detail });
      editCkptForm.hidden = true;
      await refreshAll();
      return;
    }
    const archiveForm = e.target.closest('form[data-archive-search-form]');
    if (!archiveForm) return;
    e.preventDefault();
    const scope = archiveForm.getAttribute('data-archive-search-form') || 'session';
    const q = archiveForm.querySelector('.archive-search-input')?.value?.trim() || '';
    state.archiveSearchQuery = q;
    const resultsEl = archiveForm.parentElement?.parentElement?.querySelector(`[data-archive-results="${scope}"]`)
      || document.querySelector(`[data-archive-results="${scope}"]`);
    if (!resultsEl) return;
    if (!q) {
      resultsEl.innerHTML = '';
      return;
    }
    const res = await apiClient.searchArchivedTasks(q, state.agentKey);
    const items = Array.isArray(res.tasks) ? res.tasks : [];
    resultsEl.innerHTML = items.length === 0
      ? '<div class="muted" style="font-size:11.5px;">未找到匹配的已归档任务</div>'
      : items.map((t) => `
          <div class="sub-card" style="display:flex;justify-content:space-between;align-items:center;gap:8px;">
            <div style="min-width:0;flex:1;">
              <strong>${esc(t.title)}</strong>
              <div class="muted" style="font-size:11px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(t.checkpoint?.summary || t.directive || t.taskId)}</div>
            </div>
            <button type="button" class="send-btn" data-unarchive-task="${esc(t.taskId)}">恢复</button>
          </div>
        `).join('');
  });


  async function sessionStart(e, next) {
    const openDesignBtn = e.target.closest('button[data-open-design-from-session]');
    if (openDesignBtn) {
      const designId = openDesignBtn.getAttribute('data-open-design-from-session');
      if (designId) {
        state.activeDesignId = designId;
        void openPanel('design');
        return;
      }
    }
    const multiSubmitBtn = e.target.closest('button[data-ask-multi-submit]');
    if (multiSubmitBtn) {
      const tid = multiSubmitBtn.getAttribute('data-ask-multi-submit');
      if (!tid) return;
      const formEl = multiSubmitBtn.closest('form[data-waiting-task]');
      const extraText = formEl?.querySelector('input')?.value?.trim() || String(state.waitingDrafts?.get?.(tid) || '').trim();
      const picked = Array.from(state.askMultiSelectedByTask?.get?.(tid) || []);
      if (extraText) picked.push(extraText);
      if (picked.length === 0) {
        formEl?.querySelector('input')?.focus();
        return;
      }
      multiSubmitBtn.disabled = true;
      state.askMultiSelectedByTask?.delete?.(tid);
      await submitWaitingAnswer(tid, picked.length === 1 ? picked[0] : `已选择：\n${picked.map((x) => `- ${x}`).join('\n')}`);
      return;
    }
    const askOptBtn = e.target.closest('button[data-ask-opt][data-ask-task]');
    if (askOptBtn) {
      const tid = askOptBtn.getAttribute('data-ask-task');
      if (askOptBtn.getAttribute('data-ask-multi-toggle') === 'true') {
        const label = askOptBtn.getAttribute('data-ask-opt') || '';
        if (!state.askMultiSelectedByTask) state.askMultiSelectedByTask = new Map();
        const set = state.askMultiSelectedByTask.get(tid) || new Set();
        if (set.has(label)) set.delete(label);
        else set.add(label);
        state.askMultiSelectedByTask.set(tid, set);
        const isSel = set.has(label);
        askOptBtn.classList.toggle('is-selected', isSel);
        askOptBtn.setAttribute('aria-pressed', isSel ? 'true' : 'false');
        const idxEl = askOptBtn.querySelector('.ask-choice-idx');
        const arrEl = askOptBtn.querySelector('.ask-choice-arrow');
        if (idxEl) idxEl.textContent = isSel ? '☑' : '☐';
        if (arrEl) arrEl.textContent = isSel ? '✓' : '+';
        const submitBtn = document.querySelector(`button[data-ask-multi-submit="${CSS.escape(tid)}"]`);
        if (submitBtn) submitBtn.textContent = `提交已选${set.size > 0 ? ` (${set.size})` : ''}`;
        return;
      }
      if (askOptBtn.getAttribute('data-ask-custom') === 'true') {
        state.customAskOpenTaskIds?.add?.(tid);
        const formEl = document.querySelector(`form[data-waiting-task="${CSS.escape(tid)}"]`);
        if (formEl) {
          formEl.hidden = false;
          const inputEl = formEl.querySelector('input');
          if (inputEl) {
            inputEl.placeholder = '请输入你的自定义补充说明...';
            inputEl.focus();
          }
        }
        return;
      }
      state.customAskOpenTaskIds?.delete?.(tid);
      await submitWaitingAnswer(tid, askOptBtn.getAttribute('data-ask-opt'));
      return;
    }
    const pillBtn = e.target.closest('button[data-pill-task]');
    if (pillBtn) {
      const tid = pillBtn.getAttribute('data-pill-task');
      state.openPillTaskId = state.openPillTaskId === tid ? null : tid;
      renderTaskPills();
      return;
    }
    const openDrawerBtn = e.target.closest('button[data-open-drawer-task]');
    if (openDrawerBtn) {
      e.preventDefault();
      e.stopPropagation();
      const tid = openDrawerBtn.getAttribute('data-open-drawer-task');
      const target = state.tasks.find((t) => t.taskId === tid) || state.allTasks.find((t) => t.taskId === tid);
      pushNavSnapshot();
      state.openPillTaskId = null;
      state.viewMode = 'agent';
      state.historyScope = null;
      state.sessionStickToBottom = true;
      state.selectedTaskId = tid;
      if (target?.agentKey) state.agentKey = target.agentKey;
      if (target?.projectId) {
        state.projId = target.projectId;
        state.scopeType = (state.globalProjects || []).some((gp) => gp.id === target.projectId) ? 'global' : 'workspace';
        state.expandedProjIds.add(target.projectId);
      }
      state.debugLocked = false;
      const feed = document.getElementById('chat-feed');
      if (feed) feed.dataset.lastHtml = '';
      closePanel();
      void refreshAll();
      return;
    }
    if (state.openPillTaskId && !e.target.closest('#task-pill-bar')) {
      state.openPillTaskId = null;
      renderTaskPills();
    }
    return next?.(e);
  }

  async function checkpoints(e, next) {
    const toggleEditCkptBtn = e.target.closest('button[data-toggle-edit-ckpt]');
    if (toggleEditCkptBtn) {
      e.preventDefault();
      e.stopPropagation();
      const cid = toggleEditCkptBtn.getAttribute('data-toggle-edit-ckpt');
      const node = toggleEditCkptBtn.closest('.ckpt-node');
      const details = node?.querySelector('details.ckpt-3layer');
      if (details) details.open = true;
      const form = node?.querySelector(`form[data-edit-ckpt-form="${cid}"]`);
      if (form) form.hidden = !form.hidden;
      return;
    }
    const removeCkptDirectBtn = e.target.closest('button[data-remove-ckpt-task][data-remove-ckpt-id]');
    if (removeCkptDirectBtn) {
      e.preventDefault();
      e.stopPropagation();
      removeCkptDirectBtn.disabled = true;
      await apiClient.removeCheckpoint(
        removeCkptDirectBtn.getAttribute('data-remove-ckpt-task'),
        removeCkptDirectBtn.getAttribute('data-remove-ckpt-id'),
      );
      await refreshAll();
      return;
    }
    const auditReworkBtn = e.target.closest('button[data-audit-rework-task]');
    if (auditReworkBtn) {
      const tid = auditReworkBtn.getAttribute('data-audit-rework-task');
      if (!tid) return;
      const note = window.prompt('可选：补充你的打回整改说明（直接点确定则按完整审计意见打回项目负责人）：', '') ?? null;
      if (note === null) return;
      auditReworkBtn.disabled = true;
      const origLabel = auditReworkBtn.textContent;
      auditReworkBtn.textContent = '打回派发中...';
      try {
        await apiClient.reworkFromAudit(tid, note.trim());
        await refreshAll();
      } catch (err) {
        auditReworkBtn.disabled = false;
        auditReworkBtn.textContent = origLabel;
        alert(`打回整改失败：${err?.message || err}`);
      }
      return;
    }
    const auditTicketBtn = e.target.closest('button[data-audit-ticket]');
    if (auditTicketBtn) {
      const tkId = auditTicketBtn.getAttribute('data-audit-ticket');
      if (!tkId) return;
      auditTicketBtn.disabled = true;
      const origLabel = auditTicketBtn.textContent;
      auditTicketBtn.textContent = '启动 Review 中...';
      try {
        const res = await apiClient.auditTicket(tkId);
        const created = res?.task || null;
        if (created?.taskId) {
          pushNavSnapshot();
          if (created.projectId) state.expandedProjIds?.add?.(created.projectId);
          state.viewMode = 'agent';
          state.activePanel = null;
          state.historyScope = null;
          state.selectedTaskId = created.taskId;
          if (created.agentKey) state.agentKey = created.agentKey;
          if (created.projectId) state.projId = created.projectId;
          state.scopeType = (!created.projectId || created.projectId === 'global') ? 'global' : 'workspace';
        }
        await refreshAll();
      } catch (err) {
        auditTicketBtn.disabled = false;
        auditTicketBtn.textContent = origLabel;
        alert(`启动独立 Review 失败：${err?.message || err}`);
      }
      return;
    }
    const batchSelAllBtn = e.target.closest('button[data-board-batch-select-all]');
    if (batchSelAllBtn) {
      const host = batchSelAllBtn.closest('[data-board-completed-block], [data-board-completed-fold]') || document;
      host.querySelectorAll('input[type="checkbox"][data-board-batch-check]').forEach((cb) => { cb.checked = true; });
      return;
    }
    const batchClearBtn = e.target.closest('button[data-board-batch-clear]');
    if (batchClearBtn) {
      const host = batchClearBtn.closest('[data-board-completed-block], [data-board-completed-fold]') || document;
      host.querySelectorAll('input[type="checkbox"][data-board-batch-check]').forEach((cb) => { cb.checked = false; });
      return;
    }
    const batchAuditBtn = e.target.closest('button[data-board-batch-audit], button[data-board-review-block]');
    if (batchAuditBtn) {
      const host = batchAuditBtn.closest('[data-board-completed-block], [data-board-completed-fold]') || document;
      const isWholeBlock = batchAuditBtn.hasAttribute('data-board-review-block');
      const boxes = isWholeBlock
        ? Array.from(host.querySelectorAll('input[type="checkbox"][data-board-batch-check]'))
        : Array.from(host.querySelectorAll('input[type="checkbox"][data-board-batch-check]:checked'));
      const checked = boxes
        .map((cb) => cb.getAttribute('data-board-batch-check') || '')
        .filter(Boolean);
      if (checked.length === 0) {
        alert('请先勾选至少一项已完成任务。');
        return;
      }
      const taskIds = checked
        .filter((tok) => tok.startsWith('task:'))
        .map((tok) => tok.slice('task:'.length));
      const ticketIds = checked
        .filter((tok) => tok.startsWith('ticket:'))
        .map((tok) => tok.slice('ticket:'.length));
      const statusEl = host.querySelector('[data-board-batch-status]');
      const origLabel = batchAuditBtn.textContent;
      batchAuditBtn.disabled = true;
      batchAuditBtn.textContent = `解析锚点并派发中 (${checked.length})...`;
      if (statusEl) statusEl.textContent = `正在按 Bug/Feature 锚点解析并派发 ${checked.length} 项独立 Review...`;
      try {
        const summaryLines = [];
        if (taskIds.length > 0) {
          const res = await apiClient.batchReviewTasks(taskIds);
          const bugAnchored = Array.isArray(res?.bugAnchored) ? res.bugAnchored : [];
          const unlinked = Array.isArray(res?.unlinkedTasks) ? res.unlinkedTasks : [];
          if (bugAnchored.length > 0) {
            const labels = bugAnchored.map((b) => `${b.bugId}（${b.title}）`).join('、');
            summaryLines.push(`已按关联 Bug/Feature 锚点派发 Review（${bugAnchored.length} 项）：${labels}`);
          }
          if (unlinked.length > 0) {
            const labels = unlinked.map((u) => `「${u.title}」`).join('、');
            summaryLines.push(`未关联 Bug/Feature，已单独按任务派发 Review（${unlinked.length} 项）：${labels}`);
          }
          if ((res?.failedCount || 0) > 0) {
            summaryLines.push(`失败 ${res.failedCount} 项。`);
          }
        }
        if (ticketIds.length > 0) {
          const tRes = await Promise.allSettled(ticketIds.map((id) => apiClient.auditTicket(id)));
          const okT = tRes.filter((r) => r.status === 'fulfilled').length;
          summaryLines.push(`已按 Ticket 派发 Review（${okT}/${ticketIds.length} 项）。`);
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
        if (document.body.contains(batchAuditBtn)) {
          batchAuditBtn.disabled = false;
          batchAuditBtn.textContent = origLabel;
        }
      }
      return;
    }
    const auditTaskBtn = e.target.closest('button[data-audit-task]');
    if (auditTaskBtn) {
      const tid = auditTaskBtn.getAttribute('data-audit-task');
      if (!tid) return;
      auditTaskBtn.disabled = true;
      const origLabel = auditTaskBtn.textContent;
      auditTaskBtn.textContent = '启动审计中...';
      try {
        const res = await apiClient.auditTask(tid);
        const created = res?.task || null;
        if (created?.taskId) {
          pushNavSnapshot();
          if (created.projectId) state.expandedProjIds?.add?.(created.projectId);
          state.viewMode = 'agent';
          state.activePanel = null;
          state.historyScope = null;
          state.selectedTaskId = created.taskId;
          if (created.agentKey) state.agentKey = created.agentKey;
          if (created.projectId) state.projId = created.projectId;
          state.scopeType = (!created.projectId || created.projectId === 'global') ? 'global' : 'workspace';
        }
        await refreshAll();
      } catch (err) {
        auditTaskBtn.disabled = false;
        auditTaskBtn.textContent = origLabel;
        alert(`启动深度审计失败：${err?.message || err}`);
      }
      return;
    }
    const archiveTaskBtn = e.target.closest('button[data-archive-task]');
    if (archiveTaskBtn) {
      archiveTaskBtn.disabled = true;
      await apiClient.archiveTask(archiveTaskBtn.getAttribute('data-archive-task'));
      await refreshAll();
      return;
    }
    const unarchiveTaskBtn = e.target.closest('button[data-unarchive-task]');
    if (unarchiveTaskBtn) {
      unarchiveTaskBtn.disabled = true;
      await apiClient.unarchiveTask(unarchiveTaskBtn.getAttribute('data-unarchive-task'));
      await refreshAll();
      return;
    }
    return next?.(e);
  }

  async function artifacts(e, next) {
    const openPanelBtn = e.target.closest('[data-open-panel]');
    if (openPanelBtn) {
      const panelKind = openPanelBtn.getAttribute('data-open-panel');
      if (panelKind) {
        void openPanel(panelKind);
        return;
      }
    }
    const openDocBtn = e.target.closest('[data-open-doc-path]');
    if (openDocBtn) {
      e.preventDefault();
      e.stopPropagation();
      const docPath = openDocBtn.getAttribute('data-open-doc-path');
      const docCwd = openDocBtn.getAttribute('data-doc-cwd') || '';
      if (docPath) {
        void openPanel('doc', { path: docPath, cwd: docCwd });
      }
      return;
    }
    const copyDocBtn = e.target.closest('[data-copy-doc-preview]');
    if (copyDocBtn) {
      e.preventDefault();
      const srcEl = panelContentEl?.querySelector('.doc-preview-copy-source');
      const text = String(srcEl?.value || '').trim();
      if (text) {
        let copied = false;
        if (navigator.clipboard?.writeText) {
          try { await navigator.clipboard.writeText(text); copied = true; } catch {}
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
        copyDocBtn.textContent = copied ? '已复制' : '复制失败';
        setTimeout(() => { copyDocBtn.textContent = '复制'; }, 1500);
      }
      return;
    }
    const sysOpenDocBtn = e.target.closest('[data-system-open-doc]');
    if (sysOpenDocBtn) {
      e.preventDefault();
      const docPath = sysOpenDocBtn.getAttribute('data-system-open-doc');
      const docCwd = sysOpenDocBtn.getAttribute('data-doc-cwd') || '';
      if (docPath) {
        sysOpenDocBtn.disabled = true;
        const orig = sysOpenDocBtn.textContent;
        sysOpenDocBtn.textContent = '已调用系统打开';
        await apiClient.openFileInSystem(docPath, docCwd).catch(() => null);
        setTimeout(() => {
          sysOpenDocBtn.disabled = false;
          sysOpenDocBtn.textContent = orig;
        }, 1200);
      }
      return;
    }
    return next?.(e);
  }

  async function sessionEnd(e, next) {
    const closeTaskBtn = e.target.closest('button[data-close-task]');
    if (closeTaskBtn) {
      closeTaskBtn.disabled = true;
      await apiClient.closeTask(closeTaskBtn.getAttribute('data-close-task'), state.agentKey || undefined);
      await refreshAll();
      return;
    }
    const stopBtn = e.target.closest('button[data-stop-task]');
    if (stopBtn) {
      await apiClient.stopTask(stopBtn.getAttribute('data-stop-task'));
      await refreshAll();
      return;
    }
    const resumeBtn = e.target.closest('button[data-resume-task]');
    if (resumeBtn) {
      await apiClient.resumeTask(resumeBtn.getAttribute('data-resume-task'));
      await refreshAll();
      return;
    }
    const reopenBtn = e.target.closest('button[data-reopen-task]');
    if (reopenBtn) {
      reopenBtn.disabled = true;
      await apiClient.reopenTask(reopenBtn.getAttribute('data-reopen-task'));
      await refreshAll();
      return;
    }
    const startBtn = e.target.closest('button[data-start-task]');
    if (startBtn) {
      await apiClient.startTask(startBtn.getAttribute('data-start-task'));
      await refreshAll();
      return;
    }
    const inspectStallBtn = e.target.closest('button[data-inspect-stall-task]');
    if (inspectStallBtn) {
      e.preventDefault();
      e.stopPropagation();
      const targetTid = inspectStallBtn.getAttribute('data-inspect-stall-task');
      const targetMode = inspectStallBtn.getAttribute('data-inspect-target') || 'superior';
      if (!targetTid) return;
      const origText = inspectStallBtn.textContent;
      inspectStallBtn.disabled = true;
      inspectStallBtn.textContent = '派发检查中...';
      try {
        const res = await apiClient.inspectStalledTask(targetTid, targetMode);
        if (res?.ok) {
          inspectStallBtn.textContent = `已派发给 ${res.targetAgentKey || targetMode}`;
          await refreshAll();
        } else {
          inspectStallBtn.disabled = false;
          inspectStallBtn.textContent = origText;
          alert(`派发卡滞检查失败：${res?.error || '未知错误'}`);
        }
      } catch (err) {
        inspectStallBtn.disabled = false;
        inspectStallBtn.textContent = origText;
        alert(`派发卡滞检查失败：${err?.message || err}`);
      }
      return;
    }
    const openCallchainBtn = e.target.closest('button[data-open-callchain-task]');
    if (openCallchainBtn) {
      e.preventDefault();
      e.stopPropagation();
      const targetTid = openCallchainBtn.getAttribute('data-open-callchain-task');
      if (targetTid && debugPaneEl) {
        const tk = (state.allTasks || []).find((x) => x.taskId === targetTid)
          || (state.tasks || []).find((x) => x.taskId === targetTid);
        state.debug = true;
        state.debugCollapsed = false;
        state.debugPaneMode = 'callchain';
        state.debugSelectedTaskId = targetTid;
        if (tk?.agentKey) state.debugSelectedAgentKey = tk.agentKey;
        debugPaneEl.classList.remove('hidden');
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, targetTid);
      } else {
        await openPanel('callchain', targetTid);
      }
      return;
    }
    const jumpCallchainTaskBtn = e.target.closest('button[data-jump-callchain-task]');
    if (jumpCallchainTaskBtn) {
      const tid = jumpCallchainTaskBtn.getAttribute('data-jump-callchain-task');
      const tk = state.allTasks.find((x) => x.taskId === tid) || state.tasks.find((x) => x.taskId === tid);
      pushNavSnapshot();
      state.viewMode = 'agent';
      state.historyScope = null;
      if (tk?.agentKey) state.agentKey = tk.agentKey;
      if (tk?.projectId) {
        state.projId = tk.projectId;
        state.expandedProjIds.add(tk.projectId);
      }
      state.selectedTaskId = tid;
      state.openPillTaskId = null;
      state.debugLocked = false;
      closePanel();
      await refreshAll();
      return;
    }
    const jumpCallchainAgentBtn = e.target.closest('button[data-jump-callchain-agent]');
    if (jumpCallchainAgentBtn) {
      const targetKey = jumpCallchainAgentBtn.getAttribute('data-jump-callchain-agent');
      if (targetKey) {
        pushNavSnapshot();
        state.viewMode = 'agent';
        state.historyScope = null;
        state.agentKey = targetKey;
        const pid = targetKey.split(':')[0];
        if (pid && !pid.startsWith('gp-')) {
          state.projId = pid;
          state.expandedProjIds.add(pid);
        }
        state.selectedTaskId = null;
        state.openPillTaskId = null;
        state.debugLocked = false;
        closePanel();
        await refreshAll();
      }
      return;
    }
    const traceBtn = e.target.closest('button[data-trace-task]');
    if (traceBtn) {
      await openPanel('trace', traceBtn.getAttribute('data-trace-task'));
      return;
    }
    const ckptBtn = e.target.closest('button[data-ckpt-task]');
    if (ckptBtn) {
      await openPanel('checkpoints', ckptBtn.getAttribute('data-ckpt-task'));
      return;
    }
    if (e.target.closest('[data-close-changes-modal]')) {
      closeChangesModal();
      return;
    }
    const selectChangeFileBtn = e.target.closest('button[data-select-change-path]');
    if (selectChangeFileBtn) {
      selectChangesModalFile(selectChangeFileBtn.getAttribute('data-select-change-path'));
      return;
    }
    const timingBadgeTrigger = e.target.closest('[data-timing-popover-payload]');
    if (timingBadgeTrigger) {
      e.preventDefault();
      e.stopPropagation();
      const hit = resolveHoverDiffPayload(timingBadgeTrigger);
      if (hit) {
        if (diffPopoverAnchor === hit.anchor && diffPopoverEl && !diffPopoverEl.classList.contains('hidden') && diffPopoverPinned) {
          hideDiffPopover();
        } else {
          showDiffPopover(hit.anchor, hit, { pinned: true });
        }
      }
      return;
    }
    const previewImgTrigger = e.target.closest('.msg-image-btn, .msg-image-link, .msg-image-thumb, .md-body img');
    if (previewImgTrigger) {
      const imgEl = previewImgTrigger.tagName === 'IMG'
        ? previewImgTrigger
        : previewImgTrigger.querySelector('img');
      const src = imgEl?.getAttribute('src') || previewImgTrigger.getAttribute('href') || '';
      if (src) {
        e.preventDefault();
        e.stopPropagation();
        const container = previewImgTrigger.closest('.msg-images');
        const siblingImgs = container
          ? Array.from(container.querySelectorAll('img')).map((im) => ({
              src: im.getAttribute('src') || '',
              name: im.getAttribute('alt') || 'image',
            })).filter((x) => x.src)
          : [{ src, name: imgEl?.getAttribute('alt') || 'image' }];
        const idx = Math.max(0, siblingImgs.findIndex((x) => x.src === src));
        openImageLightbox(src, imgEl?.getAttribute('alt') || 'image', siblingImgs, idx);
        return;
      }
    }
    const closeDiffPopBtn = e.target.closest('button[data-close-diff-popover]');
    if (closeDiffPopBtn) {
      e.stopPropagation();
      hideDiffPopover();
      return;
    }
    const toggleChangesBtn = e.target.closest('button[data-toggle-changes], button[data-open-changes]');
    if (toggleChangesBtn) {
      hideDiffPopover();
      const card = toggleChangesBtn.closest('.edited-files-card');
      const files = parseEditedCardFiles(card);
      if (files.length > 0) {
        openChangesModal(files, files[0]?.path || null);
      }
      return;
    }
    const openChangeRow = e.target.closest('.edited-files-row[data-open-change-path]');
    if (openChangeRow) {
      const card = openChangeRow.closest('.edited-files-card');
      const files = parseEditedCardFiles(card);
      const targetPath = openChangeRow.getAttribute('data-open-change-path');
      const isTouchLike = window.matchMedia?.('(hover: none)')?.matches || e.pointerType === 'touch';
      if (isTouchLike) {
        const fc = files.find((f) => f && f.path === targetPath);
        if (fc && fc.diff) {
          if (diffPopoverAnchor === openChangeRow && diffPopoverEl && !diffPopoverEl.classList.contains('hidden')) {
            hideDiffPopover();
          } else {
            showDiffPopover(openChangeRow, fc, { pinned: true });
          }
          return;
        }
      }
      hideDiffPopover();
      if (files.length > 0) {
        openChangesModal(files, targetPath);
      }
      return;
    }
    const removeCkptBtn = e.target.closest('button[data-remove-ckpt-id]');
    if (removeCkptBtn) {
      const taskId = removeCkptBtn.getAttribute('data-remove-ckpt-task');
      const ckptId = removeCkptBtn.getAttribute('data-remove-ckpt-id');
      if (taskId && ckptId) {
        await apiClient.removeCheckpoint(taskId, ckptId);
        await refreshAll();
      }
      return;
    }
    const removeTaskBtn = e.target.closest('button[data-remove-task]');
    if (removeTaskBtn) {
      const taskId = removeTaskBtn.getAttribute('data-remove-task');
      if (taskId) {
        await apiClient.removeTask(taskId);
        await refreshAll();
      }
      return;
    }
    const detailBtn = e.target.closest('button[data-detail-task]');
    if (detailBtn) {
      const taskId = detailBtn.getAttribute('data-detail-task');
      const detailId = detailBtn.getAttribute('data-detail-id');
      const box = document.querySelector(`[data-detail-box="${CSS.escape(detailId)}"]`);
      if (!box) return;
      if (!box.hidden) {
        box.hidden = true;
        return;
      }
      const res = await apiClient.getTaskDetail(taskId, detailId);
      const d = res?.detail;
      if (!d) {
        box.innerHTML = '<div>未找到该轮详细流水</div>';
      } else {
        const stepsList = Array.isArray(d.steps) && d.steps.length > 0
          ? `<div class="task-steps">${d.steps.map((s) => renderStepItem(s)).join('')}</div>`
          : '';
        box.innerHTML = `${d.detail ? `<div class="md-body">${renderMarkdown(d.detail)}</div>` : ''}${stepsList}`;
      }
      box.hidden = false;
      return;
    }
    const copyBtn = e.target.closest('button[data-copy-seq]');
    if (copyBtn) {
      const seq = Number(copyBtn.getAttribute('data-copy-seq'));
      const msg = state.messages.find((m) => m.seq === seq);
      if (msg?.data?.content && navigator.clipboard) {
        await navigator.clipboard.writeText(String(msg.data.content)).catch(() => {});
        copyBtn.textContent = '已复制';
        setTimeout(() => { copyBtn.textContent = '复制'; }, 1200);
      }
      return;
    }
    const removeBtn = e.target.closest('button[data-remove-seq]');
    if (removeBtn) {
      const seq = Number(removeBtn.getAttribute('data-remove-seq'));
      const { agent } = findCurrentSelection();
      if (agent) {
        await apiClient.removeSessionSeq(agent.key, seq);
        await refreshAll();
      }
      return;
    }
    const forkBtn = e.target.closest('button[data-fork-seq]');
    if (forkBtn) {
      const seq = Number(forkBtn.getAttribute('data-fork-seq'));
      const { agent } = findCurrentSelection();
      if (agent) {
        await apiClient.forkSessionSeq(agent.key, seq);
        await refreshAll();
      }
      return;
    }
    const rerunBtn = e.target.closest('button[data-rerun-seq]');
    if (rerunBtn) {
      const seq = Number(rerunBtn.getAttribute('data-rerun-seq'));
      const msg = state.messages.find((m) => m.seq === seq);
      if (msg?.data?.content) {
        state.rerunFromSeq = seq;
        chatInput.value = String(msg.data.content);
        autoGrowChatInput();
        chatInput.focus();
        const banner = document.getElementById('rerun-banner');
        const bannerText = document.getElementById('rerun-banner-text');
        if (banner && bannerText) {
          bannerText.textContent = `重跑自 #${seq}（可直接发送或编辑后发送）`;
          banner.classList.remove('hidden');
        }
      }
      return;
    }
    if (!e.target.closest('button, a, input, textarea, select, form')) {
      const subtaskHolder = e.target.closest('[data-subtask-id]');
      if (subtaskHolder) {
        const subTid = subtaskHolder.getAttribute('data-subtask-id');
        const subTask = subTid
          ? (state.tasks.find((t) => t.taskId === subTid) || state.allTasks.find((t) => t.taskId === subTid))
          : null;
        if (subTid) {
          pushNavSnapshot();
          state.openPillTaskId = null;
          state.viewMode = 'agent';
          state.historyScope = null;
          state.sessionStickToBottom = true;
          state.selectedTaskId = subTid;
          if (subTask?.agentKey) state.agentKey = subTask.agentKey;
          if (subTask?.projectId) {
            state.projId = subTask.projectId;
            state.scopeType = (state.globalProjects || []).some((gp) => gp.id === subTask.projectId) ? 'global' : 'workspace';
            state.expandedProjIds.add(subTask.projectId);
          }
          state.debugLocked = false;
          const feed = document.getElementById('chat-feed');
          if (feed) feed.dataset.lastHtml = '';
          closePanel();
          void refreshAll();
          return;
        }
      }
      if (e.target.closest('summary')) return;
      const focusHolder = e.target.closest('.task-card[data-task-id], .msg[data-user-seq], .msg[data-msg-seq], .msg[data-task-id]');
      if (focusHolder) {
        const clickedTid = focusHolder.getAttribute('data-subtask-id') || focusHolder.getAttribute('data-task-id') || null;
        const userSeqRaw = focusHolder.getAttribute('data-user-seq');
        const clickedUserSeq = userSeqRaw !== null && userSeqRaw !== '' && !Number.isNaN(Number(userSeqRaw))
          ? Number(userSeqRaw)
          : null;
        const clickedReqId = focusHolder.getAttribute('data-request-id') || null;
        const clickedTask = clickedTid
          ? (state.tasks.find((t) => t.taskId === clickedTid) || state.allTasks.find((t) => t.taskId === clickedTid))
          : null;
        if (
          clickedTid &&
          e.target.closest('.task-head') &&
          clickedTask?.agentKey &&
          isAgentImplicit(clickedTask.agentKey) &&
          state.agentKey !== clickedTask.agentKey
        ) {
          const targetProjId = clickedTask.projectId || state.projId;
          if (targetProjId) state.expandedProjIds.add(targetProjId);
          state.viewMode = 'agent';
          state.historyScope = null;
          state.agentKey = clickedTask.agentKey;
          if (targetProjId) state.projId = targetProjId;
          state.selectedTaskId = clickedTid;
          state.debugLocked = true;
          state.selectedUserSeq = null;
          state.selectedRequestId = null;
          state.debugReqIndex = null;
          void refreshAll();
          return;
        }
        state.debugLocked = true;
        state.selectedTaskId = clickedTid;
        state.selectedUserSeq = clickedUserSeq;
        state.selectedRequestId = clickedReqId;
        state.debugReqIndex = null;
        debugSummaryEl.textContent = clickedUserSeq !== null
          ? `Debug · 已锁定请求 #${clickedUserSeq}${clickedTid ? ` (${clickedTid})` : ''}`
          : (clickedTid ? `Debug · 已锁定任务 ${clickedTid}` : 'Debug · 已锁定当前请求');
        const { agent } = findCurrentSelection();
        renderChat(agent);
        if (state.debug && agent) void renderDebugPane(debugPaneEl, agent, clickedTid);
      }
    }
    return next?.(e);
  }

  document.addEventListener('pointerover', (e) => {
    if (e.pointerType !== 'mouse') return;
    if (diffPopoverEl && diffPopoverEl.contains(e.target)) return;
    const hit = resolveHoverDiffPayload(e.target);
    if (hit) {
      if (diffPopoverAnchor !== hit.anchor || !diffPopoverEl || diffPopoverEl.classList.contains('hidden')) {
        showDiffPopover(hit.anchor, hit, { pinned: false });
      } else if (diffPopoverHideTimer) {
        clearTimeout(diffPopoverHideTimer);
        diffPopoverHideTimer = null;
      }
    }
  });

  document.addEventListener('pointerout', (e) => {
    if (e.pointerType !== 'mouse' || diffPopoverPinned) return;
    if (!diffPopoverAnchor) return;
    const related = e.relatedTarget;
    if (related && (diffPopoverAnchor.contains(related) || diffPopoverEl?.contains(related))) return;
    if (diffPopoverAnchor.contains(e.target)) {
      scheduleHideDiffPopover();
    }
  });

  document.addEventListener('pointerdown', (e) => {
    if (!diffPopoverEl || diffPopoverEl.classList.contains('hidden')) return;
    if (diffPopoverEl.contains(e.target)) return;
    if (diffPopoverAnchor && diffPopoverAnchor.contains(e.target)) return;
    hideDiffPopover();
  });

  document.addEventListener('keydown', (e) => {
    if (imageLightboxEl && !imageLightboxEl.classList.contains('hidden')) {
      if (e.key === 'Escape') {
        closeImageLightbox();
        return;
      }
      if (e.key === 'ArrowLeft' && imageLightboxGallery.length > 1) {
        imageLightboxIndex = (imageLightboxIndex - 1 + imageLightboxGallery.length) % imageLightboxGallery.length;
        imageLightboxZoomed = false;
        renderImageLightboxContent();
        return;
      }
      if (e.key === 'ArrowRight' && imageLightboxGallery.length > 1) {
        imageLightboxIndex = (imageLightboxIndex + 1) % imageLightboxGallery.length;
        imageLightboxZoomed = false;
        renderImageLightboxContent();
        return;
      }
    }
    if (e.key === 'Escape') {
      hideDiffPopover();
      if (state.openPillTaskId) {
        state.openPillTaskId = null;
        renderTaskPills();
      }
      closeChangesModal();
      closeWorkspaceModal();
    }
  });

  return { sessionStart, checkpoints, artifacts, sessionEnd };
}
