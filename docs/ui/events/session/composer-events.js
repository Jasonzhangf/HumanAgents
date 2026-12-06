/**
 * Events layer: sole owner of prompt composer submit, queue, stop, and mode interactions.
 * Exports createComposerEvents, registerTurboControl, and registerRerunControl.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';

import { openImageLightbox } from './task-action-events.js';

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


  return { autoGrowChatInput };
}

export function registerTurboControl({ els: { turboModeBtn }, refreshAll }) {
  turboModeBtn?.addEventListener('click', async () => {
    const next = state.runtimeMode === 'turbo' ? 'manual' : 'turbo';
    await apiClient.setRuntimeMode(next);
    await refreshAll();
  });

}

export function registerRerunControl() {
  document.getElementById('cancel-rerun-btn')?.addEventListener('click', () => {
    state.rerunFromSeq = null;
    document.getElementById('rerun-banner')?.classList.add('hidden');
  });

}
