/**
 * Events layer: sole owner of prompt composer submit, queue, stop, and mode interactions.
 * Exports createComposerEvents, registerTurboControl, and registerRerunControl.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';

import { openImageLightbox } from './task-action-events.js';
import { isTaskLive } from '../../operators/op-table.js';
import { runUiEffect } from '../../operators/ui-effect-table.js';

export function createComposerEvents(ctx) {
  const { els, refreshAll, renderView, renderChat, renderTaskPills, openPanel, closePanel } = ctx;
  const { toggleRuntimeBtn, debugToggleBtn, debugSummaryEl, debugPaneEl, chatForm, chatInput, turboModeBtn } = els;
  function autoGrowChatInput() {
    if (!chatInput) return;
    chatInput.style.height = 'auto';
    const next = Math.min(Math.max(chatInput.scrollHeight, 44), 160);
    chatInput.style.height = `${next}px`;
    chatInput.style.overflowY = chatInput.scrollHeight > 160 ? 'auto' : 'hidden';
  }
  chatInput?.addEventListener('input', autoGrowChatInput);
  chatInput?.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      chatForm?.requestSubmit();
    }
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
        await runUiEffect('chat.queue_delete', { id }, ctx);
      }
      return;
    }
    const steerItemBtn = e.target.closest('button[data-queue-steer]');
    if (steerItemBtn) {
      const id = steerItemBtn.getAttribute('data-queue-steer');
      if (id) {
        if (state.editingQueueId === id) state.editingQueueId = null;
        await runUiEffect('chat.queue_steer', { id }, ctx);
      }
      return;
    }
    const mergeBtn = e.target.closest('button[data-queue-merge]');
    if (mergeBtn) {
      const agentKey = mergeBtn.getAttribute('data-queue-merge');
      if (agentKey) {
        const res = await runUiEffect('chat.queue_merge', { agentKey, ids: [] }, ctx);
        if (res?.item?.id) state.editingQueueId = res.item.id;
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
    state.editingQueueId = null;
    await runUiEffect('chat.queue_edit', { id, text }, ctx);
  });

  document.getElementById('steer-btn')?.addEventListener('click', async () => {
    const input = chatInput.value.trim();
    if (!input) return;
    chatInput.value = '';
    autoGrowChatInput();
    const { agent } = findCurrentSelection();
    await runUiEffect('chat.send', {
      input,
      mode: 'steer',
      ...(agent ? { agentKey: agent.key } : {}),
      ...(state.selectedTaskId ? { taskId: state.selectedTaskId } : {}),
    }, ctx);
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

  const plusMenuEl = document.getElementById('composer-plus-menu');
  const plusMenuImageBtn = document.getElementById('plus-menu-image');
  const plusMenuPathsBtn = document.getElementById('plus-menu-paths');
  const pathsBarEl = document.getElementById('composer-paths-bar');
  const pathsModalEl = document.getElementById('project-paths-modal');
  const pathsModalTitleEl = document.getElementById('project-paths-title');
  const pathsListEl = document.getElementById('project-paths-list');
  const pathsAddForm = document.getElementById('project-paths-add-form');
  const pathsInputEl = document.getElementById('project-paths-input');
  const pathsQuickPicksEl = document.getElementById('project-paths-quick-picks');
  const closePathsModalBtn = document.getElementById('close-project-paths-modal');

  let cachedPathsAgentKey = null;
  let cachedPathsData = { primaryPath: null, allowedPaths: [] };

  function shortFolderName(p) {
    const clean = String(p || '').replace(/\/+$/, '');
    const parts = clean.split('/').filter(Boolean);
    return parts.length > 0 ? parts[parts.length - 1] : clean;
  }

  function renderPathsBar() {
    if (!pathsBarEl) return;
    const { agent, proj } = findCurrentSelection();
    if (!agent || (agent.role !== 'explicit' && agent.role !== 'ceo')) {
      pathsBarEl.classList.add('hidden');
      pathsBarEl.innerHTML = '';
      return;
    }
    const primary = cachedPathsData.primaryPath || proj?.cwd || '';
    const extras = Array.isArray(cachedPathsData.allowedPaths) ? cachedPathsData.allowedPaths : [];
    const chips = [];
    if (primary) {
      chips.push(`<span class="composer-path-chip is-primary" title="${esc(primary)}">📁 ${esc(shortFolderName(primary))} <em>主目录</em></span>`);
    }
    for (const p of extras) {
      chips.push(`<span class="composer-path-chip" title="${esc(p)}">📁 ${esc(shortFolderName(p))}<button type="button" class="composer-path-rm" data-quick-remove-path="${esc(p)}" title="移除授权目录">×</button></span>`);
    }
    chips.push('<button type="button" class="composer-path-add-btn" data-open-paths-modal="true" title="添加本项目免审批访问目录">+ 授权目录</button>');
    pathsBarEl.innerHTML = chips.join('');
    pathsBarEl.classList.remove('hidden');
  }

  function renderPathsModal() {
    if (!pathsListEl) return;
    const { proj } = findCurrentSelection();
    const projName = proj?.name ? String(proj.name).replace(/\s*项目$/, '') : '当前项目';
    if (pathsModalTitleEl) pathsModalTitleEl.textContent = `授权目录 · ${projName}`;
    const primary = cachedPathsData.primaryPath || proj?.cwd || '';
    const extras = Array.isArray(cachedPathsData.allowedPaths) ? cachedPathsData.allowedPaths : [];
    const rows = [];
    if (primary) {
      rows.push(`
        <div class="project-path-row is-primary">
          <div class="project-path-info">
            <span class="project-path-name">📁 ${esc(shortFolderName(primary))}</span>
            <span class="project-path-full">${esc(primary)}</span>
          </div>
          <span class="project-path-primary-badge">Primary</span>
        </div>
      `);
    }
    for (const p of extras) {
      rows.push(`
        <div class="project-path-row">
          <div class="project-path-info">
            <span class="project-path-name">📁 ${esc(shortFolderName(p))}</span>
            <span class="project-path-full">${esc(p)}</span>
          </div>
          <button type="button" class="subtle-btn project-path-del-btn" data-modal-remove-path="${esc(p)}" title="移除该目录">×</button>
        </div>
      `);
    }
    if (rows.length === 0) {
      rows.push('<div class="muted" style="font-size:12px;padding:6px 2px;">暂无已配置目录</div>');
    }
    pathsListEl.innerHTML = rows.join('');

    if (pathsQuickPicksEl) {
      const existingSet = new Set([primary, ...extras].filter(Boolean));
      const candidates = [];
      for (const w of (state.workspaces || [])) {
        for (const pr of (w.projects || [])) {
          if (pr.cwd && !existingSet.has(pr.cwd)) {
            candidates.push({ name: String(pr.name || shortFolderName(pr.cwd)).replace(/\s*项目$/, ''), cwd: pr.cwd });
          }
        }
      }
      pathsQuickPicksEl.innerHTML = candidates.length > 0
        ? `<div class="project-paths-quick-label">快速添加已有工作区目录：</div><div class="project-paths-quick-list">${candidates.slice(0, 8).map((c) => `<button type="button" class="subtle-btn" data-quick-add-path="${esc(c.cwd)}" title="${esc(c.cwd)}">+ ${esc(c.name)}</button>`).join('')}</div>`
        : '';
    }
  }

  async function refreshProjectPaths(force = false) {
    const { agent } = findCurrentSelection();
    if (!agent || (agent.role !== 'explicit' && agent.role !== 'ceo')) {
      cachedPathsAgentKey = null;
      cachedPathsData = { primaryPath: null, allowedPaths: [] };
      renderPathsBar();
      return;
    }
    if (!force && cachedPathsAgentKey === agent.key) {
      renderPathsBar();
      return;
    }
    cachedPathsAgentKey = agent.key;
    const res = await apiClient.getAgentPaths(agent.key);
    if (cachedPathsAgentKey !== agent.key) return;
    cachedPathsData = {
      primaryPath: res?.primaryPath || null,
      allowedPaths: Array.isArray(res?.allowedPaths) ? res.allowedPaths : [],
    };
    renderPathsBar();
    if (pathsModalEl && !pathsModalEl.classList.contains('hidden')) {
      renderPathsModal();
    }
  }

  async function openPathsModal() {
    plusMenuEl?.classList.add('hidden');
    await refreshProjectPaths(true);
    renderPathsModal();
    pathsModalEl?.classList.remove('hidden');
    pathsInputEl?.focus();
  }

  attachImageBtn?.addEventListener('click', (e) => {
    e.stopPropagation();
    plusMenuEl?.classList.toggle('hidden');
  });
  plusMenuImageBtn?.addEventListener('click', () => {
    plusMenuEl?.classList.add('hidden');
    imageFileInput?.click();
  });
  plusMenuPathsBtn?.addEventListener('click', () => {
    void openPathsModal();
  });
  document.addEventListener('click', (e) => {
    if (plusMenuEl && !plusMenuEl.classList.contains('hidden') && !e.target.closest('#composer-plus-wrap')) {
      plusMenuEl.classList.add('hidden');
    }
  });
  pathsBarEl?.addEventListener('click', async (e) => {
    if (e.target.closest('[data-open-paths-modal]')) {
      void openPathsModal();
      return;
    }
    const rmBtn = e.target.closest('[data-quick-remove-path]');
    if (rmBtn) {
      const p = rmBtn.getAttribute('data-quick-remove-path');
      const { agent } = findCurrentSelection();
      if (p && agent) {
        await runUiEffect('agent.remove_path', { agentKey: agent.key, path: p }, { refreshProjectPaths }).catch(() => {});
      }
    }
  });
  closePathsModalBtn?.addEventListener('click', () => pathsModalEl?.classList.add('hidden'));
  pathsModalEl?.addEventListener('click', async (e) => {
    if (e.target === pathsModalEl) {
      pathsModalEl.classList.add('hidden');
      return;
    }
    const rmBtn = e.target.closest('[data-modal-remove-path]');
    if (rmBtn) {
      const p = rmBtn.getAttribute('data-modal-remove-path');
      const { agent } = findCurrentSelection();
      if (p && agent) {
        await runUiEffect('agent.remove_path', { agentKey: agent.key, path: p }, { refreshProjectPaths }).catch(() => {});
        renderPathsModal();
      }
      return;
    }
    const addPickBtn = e.target.closest('[data-quick-add-path]');
    if (addPickBtn) {
      const p = addPickBtn.getAttribute('data-quick-add-path');
      const { agent } = findCurrentSelection();
      if (p && agent) {
        await runUiEffect('agent.add_path', { agentKey: agent.key, path: p }, { refreshProjectPaths }).catch(() => {});
        renderPathsModal();
      }
    }
  });
  pathsAddForm?.addEventListener('submit', async (e) => {
    e.preventDefault();
    const p = String(pathsInputEl?.value || '').trim();
    const { agent } = findCurrentSelection();
    if (!p || !agent) return;
    pathsInputEl.value = '';
    await runUiEffect('agent.add_path', { agentKey: agent.key, path: p }, { refreshProjectPaths }).catch(() => {});
    renderPathsModal();
  });
  window.addEventListener('ha:agent-changed', () => {
    void refreshProjectPaths(true);
  });
  setTimeout(() => void refreshProjectPaths(true), 400);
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
        await runUiEffect('session.rerun', { agentKey: agent.key, seq, input }, ctx);
        return;
      }
      const isAuditorAgent = agent?.role === 'auditor';
      const selectedProvider = isAuditorAgent ? '' : (state.selectedProviderId || '');
      const focusedLiveTask = state.selectedTaskId
        ? (state.tasks.find((t) => t.taskId === state.selectedTaskId) || state.allTasks.find((t) => t.taskId === state.selectedTaskId))
        : null;
      const isFocusedLive = Boolean(
        focusedLiveTask
        && focusedLiveTask.agentKey === agent.key
        && isTaskLive(focusedLiveTask),
      );
      const effectiveMode = 'queue';
      await runUiEffect('chat.send', {
        input,
        ...(imagesToSend.length > 0 ? { images: imagesToSend } : {}),
        agentKey: agent.key,
        mode: effectiveMode,
        ...(isFocusedLive ? { taskId: focusedLiveTask.taskId } : {}),
        ...(selectedProvider ? { providerId: selectedProvider } : {}),
      }, ctx);
    } catch (err) {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
      if (imagesToSend.length > 0) {
        pendingImages = imagesToSend;
        renderPendingImages();
      }
      state.messages.push({ data: { role: 'system', content: `请求失败：${err?.message || '未知错误'}` } });
      renderChat(agent);
    } finally {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
    }
  });


  return { autoGrowChatInput };
}

export function registerTurboControl({ els: { turboModeBtn }, refreshAll }) {
  turboModeBtn?.addEventListener('click', async () => {
    const next = state.runtimeMode === 'turbo' ? 're-auto' : 'turbo';
    await runUiEffect('runtime.set_mode', { mode: next }, { refreshAll });
  });

}

export function registerRerunControl() {
  document.getElementById('cancel-rerun-btn')?.addEventListener('click', () => {
    state.rerunFromSeq = null;
    document.getElementById('rerun-banner')?.classList.add('hidden');
  });

}
