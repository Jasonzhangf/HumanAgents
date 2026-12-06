import { apiClient, setDaemonBaseUrl, setActiveRouteBaseUrl } from './api/client.js';
import { state, findCurrentSelection, resolveProjectAgentKey } from './state/store.js';
import { esc } from './operators/task-tree.js';
import { renderMarkdown } from './operators/checkpoint-view.js';
import { renderToolDiffHtml, renderTimingDetailPopoverHtml } from './operators/shell-tool.js';
import { openChangesModal, selectChangesModalFile, closeChangesModal } from './components/changes-modal.js';
import { openWorkspaceModal, closeWorkspaceModal } from './components/workspace-modal.js';
import { openSettingsModal } from './components/settings-modal.js';
import { renderStepItem } from './components/task-card.js';
import { renderDebugPane } from './views/debug-pane.js';
import { renderMemoryApprovalsView } from './views/memory-approvals.js';
import { renderApprovalInboxView } from './views/approval-inbox.js';
import { pushNavSnapshot, restoreNavSnapshot, refreshComposerQuotaPill } from './views/session-view.js';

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

function openImageLightbox(src, name = 'image', gallery = null, startIndex = 0) {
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

function findWorkspaceById(wsId) {
  return state.workspaces.find((w) => w.id === wsId) || null;
}

function findProjectById(projId) {
  for (const p of state.globalProjects) {
    if (p.id === projId) return p;
  }
  for (const ws of state.workspaces) {
    const p = ws.projects.find((x) => x.id === projId);
    if (p) return p;
  }
  return null;
}

export function registerDomEvents(ctx) {
  const {
    els,
    nodePool,
    refreshAll,
    refreshRemoteNodeSnapshot,
    renderView,
    renderSidebar,
    renderChat,
    renderTaskPills,
    openPanel,
    closePanel,
  } = ctx;
  const {
    sidebarEl,
    toggleRuntimeBtn,
    debugToggleBtn,
    debugSummaryEl,
    debugPaneEl,
    projectOverviewEl,
    chatForm,
    chatInput,
    turboModeBtn,
  } = els;

  const sidebarBackdrop = document.getElementById('sidebar-backdrop');
  const isPhoneViewport = () => window.innerWidth <= 640 && (window.innerWidth / Math.max(window.innerHeight, 1)) <= (10 / 16);
  const setSidebarOpen = (open) => {
    if (!isPhoneViewport()) {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
      return;
    }
    sidebarEl?.classList.remove('collapsed');
    sidebarEl?.classList.toggle('open', open);
    sidebarBackdrop?.classList.toggle('hidden', !open);
  };
  document.getElementById('toggle-sidebar-btn')?.addEventListener('click', () => {
    if (isPhoneViewport()) {
      setSidebarOpen(!sidebarEl?.classList.contains('open'));
    } else {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
      sidebarEl?.classList.toggle('collapsed');
    }
  });
  sidebarBackdrop?.addEventListener('click', () => setSidebarOpen(false));
  window.addEventListener('resize', () => {
    if (isPhoneViewport()) {
      sidebarEl?.classList.remove('collapsed');
    } else {
      sidebarEl?.classList.remove('open');
      sidebarBackdrop?.classList.add('hidden');
    }
  });
  sidebarEl?.addEventListener('click', (ev) => {
    if (isPhoneViewport() && ev.target.closest('button[data-select-agent], button[data-select-remote-agent], button[data-open-approval-inbox], button[data-open-global-dashboard], button[data-open-usage-stats], button[data-open-remote-monitor], button[data-open-history], button[data-open-memory-approvals]')) {
      setSidebarOpen(false);
    }
  });
  sidebarEl?.addEventListener('click', async (ev) => {
    const resetBtn = ev.target.closest('button[data-reset-daemon-node]');
    if (resetBtn) {
      state.activeNodeId = null;
      setActiveRouteBaseUrl('');
      setDaemonBaseUrl('');
      state.agentKey = null;
      state.projId = null;
      await refreshAll();
      return;
    }

    const toggleNodeBtn = ev.target.closest('button[data-toggle-remote-node]');
    if (toggleNodeBtn && nodePool) {
      const nodeId = toggleNodeBtn.getAttribute('data-toggle-remote-node');
      if (!nodeId) return;
      if (!state.collapsedRemoteNodes) state.collapsedRemoteNodes = new Set();
      if (state.expandedRemoteNodes.has(nodeId)) {
        state.expandedRemoteNodes.delete(nodeId);
        state.collapsedRemoteNodes.add(nodeId);
        renderSidebar();
        return;
      }
      state.collapsedRemoteNodes.delete(nodeId);
      state.expandedRemoteNodes.add(nodeId);
      if (typeof refreshRemoteNodeSnapshot === 'function') {
        await refreshRemoteNodeSnapshot(nodeId);
      } else {
        state.remoteNodeSnapshots[nodeId] = { loading: true };
        renderSidebar();
        try {
          const wsRes = await nodePool.requestNode(nodeId, '/api/workspaces');
          state.remoteNodeSnapshots[nodeId] = {
            globalProjects: wsRes.globalProjects || [],
            workspaces: wsRes.workspaces || [],
            updatedAt: Date.now(),
          };
        } catch (err) {
          state.remoteNodeSnapshots[nodeId] = { error: err?.message || '远端不可达' };
        }
        renderSidebar();
      }
      return;
    }

    const editNickBtn = ev.target.closest('button[data-edit-node-nickname]');
    if (editNickBtn) {
      const nodeId = editNickBtn.getAttribute('data-edit-node-nickname');
      const cur = editNickBtn.getAttribute('data-current-nickname') || '';
      const next = window.prompt(`为机器 ${nodeId} 设置别名（用于 machine.workspace 寻址，留空则恢复默认名）：`, cur);
      if (next === null) return;
      await apiClient.updateNodeNickname(nodeId, next.trim()).catch((e) => window.alert(`保存别名失败：${e?.message || e}`));
      await refreshAll();
      return;
    }

    const addRemoteWsBtn = ev.target.closest('button[data-add-remote-ws]');
    if (addRemoteWsBtn && nodePool) {
      const nodeId = addRemoteWsBtn.getAttribute('data-add-remote-ws');
      if (!nodeId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      state.expandedRemoteNodes.add(nodeId);
      setActiveRouteBaseUrl(transport.baseUrl);
      openWorkspaceModal({
        mode: 'create-ws',
        onSaved: async () => {
          await refreshAll();
          if (typeof refreshRemoteNodeSnapshot === 'function') await refreshRemoteNodeSnapshot(nodeId);
        },
      });
      return;
    }

    const addRemoteProjBtn = ev.target.closest('button[data-add-remote-proj]');
    if (addRemoteProjBtn && nodePool) {
      const nodeId = addRemoteProjBtn.getAttribute('data-remote-node-id');
      const wsId = addRemoteProjBtn.getAttribute('data-add-remote-proj');
      if (!nodeId || !wsId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      setActiveRouteBaseUrl(transport.baseUrl);
      openWorkspaceModal({
        mode: 'create-proj',
        wsId,
        onSaved: async () => {
          await refreshAll();
          if (typeof refreshRemoteNodeSnapshot === 'function') await refreshRemoteNodeSnapshot(nodeId);
        },
      });
      return;
    }

    const toggleRemoteAgentBtn = ev.target.closest('button[data-toggle-remote-agent]');
    if (toggleRemoteAgentBtn) {
      const toggleKey = toggleRemoteAgentBtn.getAttribute('data-toggle-remote-agent');
      if (!toggleKey) return;
      if (!state.collapsedRemoteAgents) state.collapsedRemoteAgents = new Set();
      if (state.collapsedRemoteAgents.has(toggleKey)) state.collapsedRemoteAgents.delete(toggleKey);
      else state.collapsedRemoteAgents.add(toggleKey);
      renderSidebar();
      return;
    }

    const jumpRemoteTaskBtn = ev.target.closest('button[data-jump-remote-task]');
    if (jumpRemoteTaskBtn && nodePool) {
      const taskId = jumpRemoteTaskBtn.getAttribute('data-jump-remote-task');
      const nodeId = jumpRemoteTaskBtn.getAttribute('data-remote-node-id');
      const agentKey = jumpRemoteTaskBtn.getAttribute('data-agent-key') || null;
      const projId = jumpRemoteTaskBtn.getAttribute('data-remote-proj-id') || null;
      const scopeType = jumpRemoteTaskBtn.getAttribute('data-scope-type') || 'workspace';
      if (!nodeId || !taskId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      state.expandedRemoteNodes.add(nodeId);
      setActiveRouteBaseUrl(transport.baseUrl);
      state.viewMode = 'agent';
      state.scopeType = scopeType;
      state.projId = projId;
      state.agentKey = agentKey;
      state.selectedTaskId = taskId;
      await refreshAll();
      return;
    }

    const remoteAgentBtn = ev.target.closest('button[data-select-remote-agent]');
    if (remoteAgentBtn && nodePool) {
      const nodeId = remoteAgentBtn.getAttribute('data-remote-node-id');
      const agentKey = remoteAgentBtn.getAttribute('data-select-remote-agent') || null;
      const projId = remoteAgentBtn.getAttribute('data-remote-proj-id') || null;
      const scopeType = remoteAgentBtn.getAttribute('data-scope-type') || 'workspace';
      if (!nodeId) return;
      const transport = nodePool.resolveNodeTransport(nodeId);
      state.activeNodeId = nodeId;
      state.expandedRemoteNodes.add(nodeId);
      setActiveRouteBaseUrl(transport.baseUrl);
      state.viewMode = 'agent';
      state.scopeType = scopeType;
      state.projId = projId;
      state.agentKey = agentKey;
      state.selectedTaskId = null;
      await refreshAll();
      return;
    }

    // Clicking any local agent/project switches focus seamlessly back to local Daemon
    const localSelect = ev.target.closest('[data-select-agent], [data-select-proj], [data-add-proj]');
    if (localSelect && !localSelect.hasAttribute('data-remote-node-id') && state.activeNodeId) {
      state.activeNodeId = null;
      setActiveRouteBaseUrl('');
    }
  });
  document.getElementById('close-panel-btn')?.addEventListener('click', closePanel);
  document.getElementById('back-to-session-tab-btn')?.addEventListener('click', closePanel);
  document.getElementById('open-context-btn')?.addEventListener('click', () => void openPanel('context'));
  document.getElementById('corner-ckpt-btn')?.addEventListener('click', () => void openPanel('checkpoints'));
  document.getElementById('corner-trace-btn')?.addEventListener('click', () => void openPanel('trace'));
  document.getElementById('corner-comm-btn')?.addEventListener('click', () => void openPanel('comm'));

  turboModeBtn?.addEventListener('click', async () => {
    const next = state.runtimeMode === 'turbo' ? 'manual' : 'turbo';
    await apiClient.setRuntimeMode(next);
    await refreshAll();
  });

  debugToggleBtn?.addEventListener('click', () => {
    state.debug = !state.debug;
    if (state.debug) state.debugCollapsed = false;
    debugToggleBtn.textContent = state.debug ? 'Debug：开' : '打开 Debug';
    renderView();
  });

  document.getElementById('add-global-proj-btn')?.addEventListener('click', () => {
    openWorkspaceModal({
      mode: 'create-proj',
      wsId: 'global',
      onSaved: async () => { await refreshAll(); },
    });
  });

  document.getElementById('cancel-rerun-btn')?.addEventListener('click', () => {
    state.rerunFromSeq = null;
    document.getElementById('rerun-banner')?.classList.add('hidden');
  });

  document.getElementById('add-ws-btn')?.addEventListener('click', () => {
    openWorkspaceModal({
      mode: 'create-ws',
      onSaved: async (data) => {
        for (const p of (data?.workspace?.projects || [])) state.expandedProjIds.add(p.id);
        await refreshAll();
      },
    });
  });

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

  function autoGrowChatInput() {
    if (!chatInput) return;
    chatInput.style.height = 'auto';
    const next = Math.min(Math.max(chatInput.scrollHeight, 44), 160);
    chatInput.style.height = `${next}px`;
    chatInput.style.overflowY = chatInput.scrollHeight > 160 ? 'auto' : 'hidden';
  }
  chatInput?.addEventListener('input', autoGrowChatInput);

  document.getElementById('busy-input-mode-btn')?.addEventListener('click', async () => {
    const nextMode = state.busyInputMode === 'steer' ? 'queue' : 'steer';
    const res = await apiClient.setBusyInputMode(nextMode);
    if (res?.busyInputMode) state.busyInputMode = res.busyInputMode;
    else state.busyInputMode = nextMode;
    renderView();
  });

  const composerQueueBar = document.getElementById('composer-queue-bar');
  composerQueueBar?.addEventListener('click', async (e) => {
    const editBtn = e.target.closest('button[data-queue-edit]');
    if (editBtn) {
      state.editingQueueId = editBtn.getAttribute('data-queue-edit');
      const { agent } = findCurrentSelection();
      renderChat(agent);
      return;
    }
    if (e.target.closest('button[data-queue-cancel-edit]')) {
      state.editingQueueId = null;
      const { agent } = findCurrentSelection();
      renderChat(agent);
      return;
    }
    const delBtn = e.target.closest('button[data-queue-delete]');
    if (delBtn) {
      const id = delBtn.getAttribute('data-queue-delete');
      if (id) {
        if (state.editingQueueId === id) state.editingQueueId = null;
        await apiClient.deleteChatQueueItem(id);
        await refreshAll();
      }
      return;
    }
    const steerItemBtn = e.target.closest('button[data-queue-steer]');
    if (steerItemBtn) {
      const id = steerItemBtn.getAttribute('data-queue-steer');
      if (id) {
        if (state.editingQueueId === id) state.editingQueueId = null;
        await apiClient.steerChatQueueItem(id);
        await refreshAll();
      }
      return;
    }
    const mergeBtn = e.target.closest('button[data-queue-merge]');
    if (mergeBtn) {
      const agentKey = mergeBtn.getAttribute('data-queue-merge');
      if (agentKey) {
        const res = await apiClient.mergeChatQueueItems(agentKey, []);
        if (res?.item?.id) state.editingQueueId = res.item.id;
        await refreshAll();
      }
    }
  });
  composerQueueBar?.addEventListener('submit', async (e) => {
    const form = e.target.closest('form[data-queue-edit-form]');
    if (!form) return;
    e.preventDefault();
    const id = form.getAttribute('data-queue-edit-form');
    const text = String(form.querySelector('textarea[name="text"]')?.value || '').trim();
    if (!id || !text) return;
    await apiClient.editChatQueueItem(id, text);
    state.editingQueueId = null;
    await refreshAll();
  });

  document.getElementById('steer-btn')?.addEventListener('click', async () => {
    const input = chatInput.value.trim();
    if (!input) return;
    chatInput.value = '';
    autoGrowChatInput();
    const { agent } = findCurrentSelection();
    await apiClient.sendChat({
      input,
      mode: 'steer',
      ...(agent ? { agentKey: agent.key } : {}),
      ...(state.selectedTaskId ? { taskId: state.selectedTaskId } : {}),
    });
    await refreshAll();
  });

  const imageFileInput = document.getElementById('image-file-input');
  const attachImageBtn = document.getElementById('attach-image-btn');
  const composerAttachmentsEl = document.getElementById('composer-attachments');
  let pendingImages = [];

  function isImageFileLike(file) {
    if (!file) return false;
    const t = String(file.type || '').toLowerCase();
    if (t.startsWith('image/')) return true;
    const n = String(file.name || '').toLowerCase();
    return /\.(png|jpe?g|gif|webp|bmp|svg|avif)$/.test(n);
  }

  function renderPendingImages() {
    if (!composerAttachmentsEl) return;
    if (pendingImages.length === 0) {
      composerAttachmentsEl.classList.add('hidden');
      composerAttachmentsEl.innerHTML = '';
      return;
    }
    composerAttachmentsEl.classList.remove('hidden');
    composerAttachmentsEl.innerHTML = pendingImages.map((img) => `
      <div class="attachment-thumb-card" title="${esc(img.name || 'image')}（点击查看大图）">
        <button type="button" class="attachment-thumb-btn" data-preview-pending-id="${esc(img.id)}" aria-label="预览图片 ${esc(img.name || 'image')}">
          <img src="${esc(img.dataUrl)}" alt="${esc(img.name || 'image')}" />
        </button>
        <button type="button" class="attachment-remove-badge" data-remove-attachment="${esc(img.id)}" aria-label="移除图片">×</button>
      </div>
    `).join('');
  }

  async function addImageFiles(fileList) {
    const files = Array.from(fileList || []).filter(isImageFileLike);
    for (const file of files) {
      if (pendingImages.length >= 8) break;
      if (file.size > 10 * 1024 * 1024) continue;
      const dataUrl = await new Promise((resolve) => {
        const reader = new FileReader();
        reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
        reader.onerror = () => resolve('');
        reader.readAsDataURL(file);
      });
      if (!dataUrl || !dataUrl.startsWith('data:image/')) continue;
      pendingImages.push({
        id: `img-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
        name: file.name || `pasted-${pendingImages.length + 1}.png`,
        mimeType: file.type || 'image/png',
        dataUrl,
        sizeBytes: file.size,
      });
    }
    renderPendingImages();
  }

  function extractClipboardImages(clipboardData) {
    if (!clipboardData) return [];
    const collected = [];
    const seen = new Set();
    const pushFile = (f) => {
      if (!isImageFileLike(f)) return;
      const key = `${f.name || ''}:${f.size || 0}:${f.type || ''}:${f.lastModified || 0}`;
      if (seen.has(key)) return;
      seen.add(key);
      collected.push(f);
    };
    for (const it of Array.from(clipboardData.items || [])) {
      if (it.kind === 'file' || String(it.type || '').startsWith('image/')) {
        const f = it.getAsFile?.();
        if (f) pushFile(f);
      }
    }
    for (const f of Array.from(clipboardData.files || [])) {
      pushFile(f);
    }
    return collected;
  }

  attachImageBtn?.addEventListener('click', () => imageFileInput?.click());
  imageFileInput?.addEventListener('change', async (e) => {
    const target = e.target;
    if (target?.files?.length) {
      await addImageFiles(target.files);
      target.value = '';
    }
  });
  composerAttachmentsEl?.addEventListener('click', (e) => {
    const removeBtn = e.target.closest('button[data-remove-attachment]');
    if (removeBtn) {
      e.stopPropagation();
      const id = removeBtn.getAttribute('data-remove-attachment');
      pendingImages = pendingImages.filter((img) => img.id !== id);
      renderPendingImages();
      return;
    }
    const previewBtn = e.target.closest('button[data-preview-pending-id]');
    if (previewBtn) {
      const id = previewBtn.getAttribute('data-preview-pending-id');
      const idx = pendingImages.findIndex((img) => img.id === id);
      if (idx >= 0) {
        const gallery = pendingImages.map((img) => ({ src: img.dataUrl, name: img.name || 'image' }));
        openImageLightbox(gallery[idx].src, gallery[idx].name, gallery, idx);
      }
    }
  });
  chatForm?.addEventListener('paste', async (e) => {
    const imgFiles = extractClipboardImages(e.clipboardData);
    if (imgFiles.length > 0) {
      e.preventDefault();
      await addImageFiles(imgFiles);
    }
  });
  chatForm?.addEventListener('dragover', (e) => e.preventDefault());
  chatForm?.addEventListener('drop', async (e) => {
    const files = e.dataTransfer?.files;
    if (files && files.length > 0) {
      e.preventDefault();
      await addImageFiles(files);
    }
  });

  const providerSelect = document.getElementById('provider-select');
  providerSelect?.addEventListener('change', () => {
    state.selectedProviderId = providerSelect.value || '';
    void refreshComposerQuotaPill(state.selectedProviderId || state.defaultProvider, false);
  });
  document.getElementById('provider-quota-pill')?.addEventListener('click', () => {
    const pid = state.selectedProviderId || providerSelect?.value || state.defaultProvider || '';
    if (pid) void refreshComposerQuotaPill(pid, true);
  });

  chatForm?.addEventListener('submit', async (e) => {
    e.preventDefault();
    const input = chatInput.value.trim();
    const imagesToSend = pendingImages.slice();
    if (!input && imagesToSend.length === 0) return;
    chatInput.value = '';
    pendingImages = [];
    renderPendingImages();
    autoGrowChatInput();
    const { agent } = findCurrentSelection();
    if (!agent || (agent.role !== 'ceo' && agent.role !== 'explicit')) {
      return;
    }
    state.pendingIntakeStartedAt = Date.now();
    state.pendingText = input || `（已附 ${imagesToSend.length} 张图片）`;
    renderChat(agent);
    try {
      if (state.rerunFromSeq !== null && agent) {
        const seq = state.rerunFromSeq;
        state.rerunFromSeq = null;
        document.getElementById('rerun-banner')?.classList.add('hidden');
        await apiClient.rerunSession(agent.key, seq, input);
        await refreshAll();
        return;
      }
      const selectedProvider = state.selectedProviderId || document.getElementById('provider-select')?.value || '';
      const focusedLiveTask = state.selectedTaskId
        ? (state.tasks.find((t) => t.taskId === state.selectedTaskId) || state.allTasks.find((t) => t.taskId === state.selectedTaskId))
        : null;
      const isFocusedLive = Boolean(
        focusedLiveTask
        && focusedLiveTask.agentKey === agent.key
        && ['created', 'queued', 'running', 'waiting', 'blocked'].includes(focusedLiveTask.status),
      );
      const effectiveMode = state.busyInputMode === 'steer' ? 'steer' : 'queue';
      await apiClient.sendChat({
        input,
        ...(imagesToSend.length > 0 ? { images: imagesToSend } : {}),
        agentKey: agent.key,
        mode: effectiveMode,
        ...(isFocusedLive ? { taskId: focusedLiveTask.taskId } : {}),
        ...(selectedProvider ? { providerId: selectedProvider } : {}),
      });
      await refreshAll();
    } catch (err) {
      state.messages.push({ data: { role: 'system', content: `请求失败：${err?.message || '未知错误'}` } });
      renderChat(agent);
    } finally {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
    }
  });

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
      curSel.agent?.key,
      targetTask?.proxyAgent,
      targetTask?.pendingAsk?.askedBy,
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

  document.addEventListener('submit', async (e) => {
    const waitingForm = e.target.closest('form[data-waiting-task]');
    if (waitingForm) {
      e.preventDefault();
      const taskId = waitingForm.getAttribute('data-waiting-task');
      const input = waitingForm.querySelector('input')?.value?.trim();
      await submitWaitingAnswer(taskId, input);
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

  document.addEventListener('click', async (e) => {
    if (e.target.closest('button[data-debug-collapse]')) {
      state.debugCollapsed = !state.debugCollapsed;
      debugPaneEl?.classList.toggle('collapsed', state.debugCollapsed);
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    if (e.target.closest('button[data-debug-close]')) {
      state.debug = false;
      state.debugCollapsed = false;
      if (debugToggleBtn) debugToggleBtn.textContent = '打开 Debug';
      renderView();
      return;
    }
    const debugScopeBtn = e.target.closest('button[data-debug-scope]');
    if (debugScopeBtn) {
      state.debugScopeOverride = debugScopeBtn.getAttribute('data-debug-scope');
      state.debugAgentKey = null;
      state.debugSessionFilter = 'all';
      state.debugReqIndex = null;
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    const debugModeBtn = e.target.closest('button[data-debug-mode]');
    if (debugModeBtn) {
      e.preventDefault();
      e.stopPropagation();
      const mode = debugModeBtn.getAttribute('data-debug-mode');
      state.debugPaneMode = mode === 'context' ? 'context' : 'callchain';
      const sel = findCurrentSelection();
      void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    const debugPickReqBtn = e.target.closest('button[data-debug-pick-req]');
    if (debugPickReqBtn) {
      const idx = Number(debugPickReqBtn.getAttribute('data-debug-pick-req'));
      const isNewest = debugPickReqBtn.getAttribute('data-debug-is-newest') === '1';
      if (!Number.isNaN(idx) && idx >= 0) {
        state.debugPaneMode = 'context';
        state.debugFollowLatest = isNewest;
        state.debugReqIndex = isNewest ? null : idx;
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, null);
      }
      return;
    }
    const debugPickTaskBtn = e.target.closest('button[data-debug-pick-task]');
    if (debugPickTaskBtn) {
      e.preventDefault();
      e.stopPropagation();
      const tid = debugPickTaskBtn.getAttribute('data-debug-pick-task');
      const akey = debugPickTaskBtn.getAttribute('data-debug-pick-agent');
      if (tid && akey) {
        state.debugSelectedAgentKey = akey;
        state.debugSelectedTaskId = tid;
        state.debugAgentKey = akey;
        state.debugFollowLatest = true;
        state.debugReqIndex = null;
        state.debugLocked = true;
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, null);
      }
      return;
    }
    const debugPickAgentBtn = e.target.closest('button[data-debug-pick-agent]');
    if (debugPickAgentBtn) {
      e.preventDefault();
      e.stopPropagation();
      const akey = debugPickAgentBtn.getAttribute('data-debug-pick-agent');
      if (akey) {
        state.debugSelectedAgentKey = akey;
        state.debugSelectedTaskId = null;
        state.debugAgentKey = akey;
        state.debugFollowLatest = true;
        state.debugSessionFilter = 'all';
        state.debugLocked = true;
        state.debugReqIndex = null;
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, null);
      }
      return;
    }
    if (e.target.closest('button[data-debug-clear-selection]')) {
      state.debugSelectedAgentKey = null;
      state.debugSelectedTaskId = null;
      state.debugAgentKey = null;
      state.debugReqIndex = null;
      const sel = findCurrentSelection();
      void renderDebugPane(debugPaneEl, sel.agent, null);
      return;
    }
    const debugNavBtn = e.target.closest('button[data-debug-nav]');
    if (debugNavBtn) {
      const dir = debugNavBtn.getAttribute('data-debug-nav');
      const total = Number(debugPaneEl?.dataset.reqTotal || '0');
      if (total > 0) {
        const curRaw = Number(debugPaneEl?.dataset.reqIdx ?? '-1');
        const cur = curRaw >= 0 ? curRaw : (state.debugReqIndex === null ? total - 1 : Math.min(state.debugReqIndex, total - 1));
        state.debugLocked = true;
        state.debugReqIndex = dir === 'prev' ? Math.max(0, cur - 1) : Math.min(total - 1, cur + 1);
        const sel = findCurrentSelection();
        if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      }
      return;
    }
    const debugTurnBtn = e.target.closest('button[data-debug-turn-idx]');
    if (debugTurnBtn) {
      const idx = Number(debugTurnBtn.getAttribute('data-debug-turn-idx'));
      if (!Number.isNaN(idx) && idx >= 0) {
        state.debugLocked = true;
        state.debugReqIndex = idx;
        const sel = findCurrentSelection();
        if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      }
      return;
    }
    if (e.target.closest('button[data-debug-follow-latest]')) {
      state.debugLocked = false;
      state.debugAgentKey = null;
      state.debugScopeOverride = null;
      state.debugSessionFilter = 'all';
      state.selectedUserSeq = null;
      state.selectedRequestId = null;
      state.selectedTaskId = null;
      state.debugReqIndex = null;
      const sel = findCurrentSelection();
      renderChat(sel.agent);
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, null);
      return;
    }
    if (e.target.closest('button[data-debug-diff-toggle]')) {
      state.debugShowDiff = !state.debugShowDiff;
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    const askOptBtn = e.target.closest('button[data-ask-opt][data-ask-task]');
    if (askOptBtn) {
      const tid = askOptBtn.getAttribute('data-ask-task');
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
    if (e.target.closest('[data-open-approval-inbox]')) {
      state.viewMode = 'approval-inbox';
      state.selectedTaskId = null;
      sidebarEl.classList.remove('open');
      closePanel();
      renderSidebar();
      renderView();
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
    if (e.target.closest('[data-promote-cluster-ceo]')) {
      const btn = e.target.closest('[data-promote-cluster-ceo]');
      if (!window.confirm('确认将本机切换为全局主节点？原主节点将自动降级为本地节点。')) return;
      btn.disabled = true;
      try {
        await apiClient.promoteClusterCeo();
        await refreshAll();
      } catch (err) {
        window.alert(`切换主节点失败：${err?.message || err}`);
      } finally {
        btn.disabled = false;
      }
      return;
    }
    if (e.target.closest('[data-open-global-dashboard]')) {
      state.viewMode = 'global-dashboard';
      state.selectedTaskId = null;
      sidebarEl.classList.remove('open');
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    if (e.target.closest('[data-open-usage-stats]')) {
      state.viewMode = 'usage-stats';
      state.selectedTaskId = null;
      sidebarEl.classList.remove('open');
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    if (e.target.closest('[data-open-remote-monitor]')) {
      state.viewMode = 'remote-monitor';
      state.selectedTaskId = null;
      sidebarEl.classList.remove('open');
      closePanel();
      renderSidebar();
      renderView();
      return;
    }
    const openMemBtn = e.target.closest('[data-open-memory-approvals]');
    if (openMemBtn) {
      const scope = openMemBtn.getAttribute('data-open-memory-approvals');
      state.viewMode = 'memory-approvals';
      state.memoryApprovalProjId = scope === 'global' ? null : scope;
      if (scope && scope !== 'global') state.projId = scope;
      sidebarEl.classList.remove('open');
      renderSidebar();
      renderView();
      return;
    }
    const openHistoryBtn = e.target.closest('[data-open-history]');
    if (openHistoryBtn) {
      const kind = openHistoryBtn.getAttribute('data-open-history');
      const projId = openHistoryBtn.getAttribute('data-proj-id');
      state.viewMode = 'history';
      state.historyScope = { kind: kind === 'ceo' ? 'ceo' : 'project', projId };
      if (projId) state.projId = projId;
      sidebarEl.classList.remove('open');
      renderSidebar();
      renderView();
      return;
    }
    if (e.target.closest('[data-back-to-session]')) {
      state.viewMode = 'agent';
      state.historyScope = null;
      renderSidebar();
      renderView();
      return;
    }
    const editWsBtn = e.target.closest('[data-edit-ws]');
    if (editWsBtn) {
      e.stopPropagation();
      const ws = findWorkspaceById(editWsBtn.getAttribute('data-edit-ws'));
      if (ws) openWorkspaceModal({ mode: 'edit-ws', ws, onSaved: async () => { await refreshAll(); } });
      return;
    }
    const deleteWsBtn = e.target.closest('[data-delete-ws]');
    if (deleteWsBtn) {
      e.stopPropagation();
      const wsId = deleteWsBtn.getAttribute('data-delete-ws');
      const ws = findWorkspaceById(wsId);
      if (ws && window.confirm(`确定移除 Workspace「${ws.name}」及其下项目列表吗？（不会删除磁盘文件）`)) {
        await apiClient.deleteWorkspace(wsId);
        if (ws.projects.some((p) => p.id === state.projId)) {
          state.projId = null;
          state.agentKey = null;
        }
        await refreshAll();
      }
      return;
    }
    const editProjBtn = e.target.closest('[data-edit-proj]');
    if (editProjBtn) {
      e.stopPropagation();
      const proj = findProjectById(editProjBtn.getAttribute('data-edit-proj'));
      if (proj) openWorkspaceModal({ mode: 'edit-proj', proj, onSaved: async () => { await refreshAll(); } });
      return;
    }
    const deleteProjBtn = e.target.closest('[data-delete-proj]');
    if (deleteProjBtn) {
      e.stopPropagation();
      const projId = deleteProjBtn.getAttribute('data-delete-proj');
      const proj = findProjectById(projId);
      if (proj && window.confirm(`确定移除项目「${proj.name}」吗？（不会删除磁盘文件）`)) {
        await apiClient.deleteProject(projId);
        if (state.projId === projId) {
          state.projId = null;
          state.agentKey = null;
        }
        await refreshAll();
      }
      return;
    }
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
    if (e.target.closest('button[data-open-permissions-modal]')) {
      e.preventDefault();
      e.stopPropagation();
      void openSettingsModal({ tab: 'permissions', onChanged: refreshAll });
      return;
    }
    if (e.target.closest('button[data-open-account-modal]')) {
      e.preventDefault();
      e.stopPropagation();
      void openSettingsModal({ tab: 'account', onChanged: refreshAll });
      return;
    }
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
    const projBtn = e.target.closest('[data-select-proj]');
    if (projBtn && !e.target.closest('[data-edit-proj], [data-delete-proj]')) {
      const pid = projBtn.getAttribute('data-select-proj');
      const scope = projBtn.getAttribute('data-scope-type') || 'workspace';
      if (scope !== 'global') {
        if (!state.collapsedProjIds) state.collapsedProjIds = new Set();
        const currentlyExpanded = projBtn.getAttribute('data-is-expanded') === '1';
        if (currentlyExpanded) {
          state.expandedProjIds.delete(pid);
          state.collapsedProjIds.add(pid);
          renderSidebar();
          return;
        }
        state.collapsedProjIds.delete(pid);
        state.expandedProjIds.add(pid);
      }
      state.viewMode = 'project';
      state.projId = pid;
      state.scopeType = scope;
      sidebarEl.classList.remove('open');
      renderSidebar();
      renderView();
      return;
    }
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
    if (e.target.closest('button[data-nav-back]')) {
      restoreNavSnapshot(undefined, { closePanel, refreshAll });
      return;
    }
    const navCrumbBtn = e.target.closest('button[data-nav-index]');
    if (navCrumbBtn) {
      restoreNavSnapshot(Number(navCrumbBtn.getAttribute('data-nav-index')), { closePanel, refreshAll });
      return;
    }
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
    const enterTaskBtn = e.target.closest('[data-enter-task]');
    if (enterTaskBtn && !e.target.closest('button:not([data-enter-task])')) {
      const targetTaskId = enterTaskBtn.getAttribute('data-enter-task');
      const targetAgentKey = enterTaskBtn.getAttribute('data-agent-key') || state.agentKey;
      const targetProjId = enterTaskBtn.getAttribute('data-proj-id') || state.projId;
      pushNavSnapshot();
      state.viewMode = 'agent';
      state.historyScope = null;
      state.sessionStickToBottom = true;
      state.debugStickToBottom = true;
      if (targetAgentKey) state.agentKey = targetAgentKey;
      if (targetProjId) {
        state.projId = targetProjId;
        state.expandedProjIds.add(targetProjId);
      }
      state.selectedTaskId = targetTaskId;
      state.openPillTaskId = null;
      state.debugLocked = false;
      closePanel();
      void refreshAll();
      return;
    }
    const jumpImplicitBtn = e.target.closest('[data-jump-implicit-runtime]');
    if (jumpImplicitBtn) {
      pushNavSnapshot();
      const targetTaskId = jumpImplicitBtn.getAttribute('data-jump-implicit-runtime');
      const targetAgentKey = jumpImplicitBtn.getAttribute('data-agent-key');
      let targetProjId = jumpImplicitBtn.getAttribute('data-proj-id') || '';
      let targetScope = jumpImplicitBtn.getAttribute('data-scope-type') || 'workspace';
      if (!targetProjId && targetAgentKey) {
        for (const p of state.globalProjects) {
          if (p.agents.some((a) => a.key === targetAgentKey)) {
            targetProjId = p.id;
            targetScope = 'global';
          }
        }
        for (const ws of state.workspaces) {
          for (const p of ws.projects) {
            if (p.agents.some((a) => a.key === targetAgentKey)) {
              targetProjId = p.id;
              targetScope = 'workspace';
            }
          }
        }
      }
      if (targetProjId) state.expandedProjIds.add(targetProjId);
      state.viewMode = 'agent';
      state.historyScope = null;
      state.sessionStickToBottom = true;
      state.debugStickToBottom = true;
      if (targetAgentKey) state.agentKey = targetAgentKey;
      if (targetProjId) state.projId = targetProjId;
      state.scopeType = targetScope;
      state.selectedTaskId = targetTaskId;
      state.debugLocked = false;
      state.selectedUserSeq = null;
      state.selectedRequestId = null;
      state.debugReqIndex = null;
      sidebarEl.classList.remove('open');
      closePanel();
      void refreshAll();
      return;
    }
    const agentBtn = e.target.closest('[data-select-agent]');
    if (agentBtn) {
      const fromSidebar = Boolean(agentBtn.closest('#sidebar'));
      const nextAgentKey = agentBtn.getAttribute('data-select-agent');
      const wantsNavPush = agentBtn.hasAttribute('data-nav-push');
      if (!fromSidebar && (wantsNavPush || state.viewMode !== 'agent' || state.agentKey !== nextAgentKey)) {
        pushNavSnapshot();
      } else if (fromSidebar) {
        state.navStack = [];
      }
      state.viewMode = 'agent';
      state.historyScope = null;
      state.sessionStickToBottom = true;
      state.debugStickToBottom = true;
      state.agentKey = nextAgentKey;
      state.projId = agentBtn.getAttribute('data-proj-id');
      state.scopeType = agentBtn.getAttribute('data-scope-type') || 'workspace';
      if (state.projId) state.expandedProjIds.add(state.projId);
      state.selectedTaskId = null;
      state.debugSelectedAgentKey = nextAgentKey;
      state.debugSelectedTaskId = null;
      state.debugPaneMode = 'callchain';
      state.debugLocked = false;
      state.selectedUserSeq = null;
      state.selectedRequestId = null;
      state.debugReqIndex = null;
      sidebarEl.classList.remove('open');
      void refreshAll();
      return;
    }
    const addProjBtn = e.target.closest('[data-add-proj]');
    if (addProjBtn) {
      const wsId = addProjBtn.getAttribute('data-add-proj');
      openWorkspaceModal({
        mode: 'create-proj',
        wsId,
        onSaved: async (data) => {
          if (data?.id) state.expandedProjIds.add(data.id);
          await refreshAll();
        },
      });
      return;
    }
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
    const startBtn = e.target.closest('button[data-start-task]');
    if (startBtn) {
      await apiClient.startTask(startBtn.getAttribute('data-start-task'));
      await refreshAll();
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
  });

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
}
