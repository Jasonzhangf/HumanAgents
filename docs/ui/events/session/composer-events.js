/**
 * Events layer: sole owner of prompt composer submit, queue, stop, and mode interactions.
 * Driven by declarative queue-bar, authorized-path, and attachment action tables.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';
import { bindActionTable } from '../../operators/dom-action-table.js';
import { openImageLightbox } from './task-action-events.js';
import { isTaskLive } from '../../operators/op-table.js';
import { runUiEffect } from '../../operators/ui-effect-table.js';
import { clearComposerTargetRef, renderComposerTargetRef } from '../../views/session/composer-bar.js';

const SESSION_SLASH_COMMANDS = Object.freeze([
  Object.freeze({ cmd: '/compact', desc: '手动压缩当前会话记忆与上下文（可附聚焦说明）', acceptsArgs: true }),
  Object.freeze({ cmd: '/clear', desc: '清空当前会话聊天记录与活跃上下文', acceptsArgs: false }),
  Object.freeze({ cmd: '/new', desc: '开启全新会话（归档旧主会话上下文，可附新标题）', acceptsArgs: true }),
]);

export function createComposerEvents(ctx) {
  const { els, renderChat } = ctx;
  const { chatForm, chatInput } = els;
  const slashMenuEl = document.getElementById('composer-slash-menu');
  let slashMatches = [];
  let slashActiveIndex = 0;

  function hideSlashMenu() {
    slashMatches = [];
    slashActiveIndex = 0;
    if (slashMenuEl) {
      slashMenuEl.classList.add('hidden');
      slashMenuEl.innerHTML = '';
    }
  }

  function renderSlashMenu() {
    if (!slashMenuEl || !chatInput) return;
    const raw = String(chatInput.value || '').trimStart();
    if (!raw.startsWith('/') || /\s/.test(raw) || raw.slice(1).includes('/')) {
      hideSlashMenu();
      return;
    }
    const q = raw.toLowerCase();
    slashMatches = SESSION_SLASH_COMMANDS.filter((item) => item.cmd.startsWith(q));
    if (slashMatches.length === 0) {
      hideSlashMenu();
      return;
    }
    if (slashActiveIndex >= slashMatches.length) slashActiveIndex = 0;
    slashMenuEl.innerHTML = slashMatches.map((item, idx) => `
      <button type="button" class="composer-slash-item${idx === slashActiveIndex ? ' is-active' : ''}" role="option" aria-selected="${idx === slashActiveIndex ? 'true' : 'false'}" data-slash-cmd="${esc(item.cmd)}">
        <span class="composer-slash-cmd">${esc(item.cmd)}</span>
        <span class="composer-slash-desc">${esc(item.desc)}</span>
      </button>
    `).join('');
    slashMenuEl.classList.remove('hidden');
  }

  function applySlashSelection(item, submitDirect = false) {
    if (!item || !chatInput) return;
    chatInput.value = item.acceptsArgs && !submitDirect ? `${item.cmd} ` : item.cmd;
    autoGrowChatInput();
    hideSlashMenu();
    chatInput.focus();
    if (!item.acceptsArgs || submitDirect) {
      chatForm?.requestSubmit();
    }
  }

  slashMenuEl?.addEventListener('mousedown', (e) => {
    e.preventDefault();
  });
  slashMenuEl?.addEventListener('click', (e) => {
    const btn = e.target.closest('button[data-slash-cmd]');
    if (!btn) return;
    const cmd = btn.getAttribute('data-slash-cmd');
    const item = SESSION_SLASH_COMMANDS.find((entry) => entry.cmd === cmd);
    if (item) applySlashSelection(item, false);
  });

  function autoGrowChatInput() {
    if (!chatInput) return;
    chatInput.style.height = 'auto';
    const next = Math.min(Math.max(chatInput.scrollHeight, 44), 160);
    chatInput.style.height = `${next}px`;
    chatInput.style.overflowY = chatInput.scrollHeight > 160 ? 'auto' : 'hidden';
  }
  chatInput?.addEventListener('input', () => {
    autoGrowChatInput();
    renderSlashMenu();
  });
  chatInput?.addEventListener('blur', () => {
    setTimeout(hideSlashMenu, 120);
  });
  chatInput?.addEventListener('keydown', (e) => {
    if (slashMatches.length > 0 && slashMenuEl && !slashMenuEl.classList.contains('hidden')) {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        slashActiveIndex = (slashActiveIndex + 1) % slashMatches.length;
        renderSlashMenu();
        return;
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault();
        slashActiveIndex = (slashActiveIndex - 1 + slashMatches.length) % slashMatches.length;
        renderSlashMenu();
        return;
      }
      if (e.key === 'Escape') {
        e.preventDefault();
        hideSlashMenu();
        return;
      }
      if (e.key === 'Tab') {
        e.preventDefault();
        applySlashSelection(slashMatches[slashActiveIndex] || slashMatches[0], false);
        return;
      }
      if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
        const picked = slashMatches[slashActiveIndex] || slashMatches[0];
        if (picked) {
          e.preventDefault();
          applySlashSelection(picked, String(chatInput.value || '').trim().toLowerCase() === picked.cmd);
          return;
        }
      }
    }
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      chatForm?.requestSubmit();
    }
  });

  const composerQueueBar = document.getElementById('composer-queue-bar');
  bindActionTable(composerQueueBar, [
    ['button[data-queue-edit]', (btn) => {
      state.editingQueueId = btn.getAttribute('data-queue-edit');
      renderChat(findCurrentSelection().agent);
    }],
    ['button[data-queue-cancel-edit]', () => {
      state.editingQueueId = null;
      renderChat(findCurrentSelection().agent);
    }],
    ['button[data-queue-delete]', async (btn) => {
      const id = btn.getAttribute('data-queue-delete');
      if (!id) return;
      if (state.editingQueueId === id) state.editingQueueId = null;
      await runUiEffect('chat.queue_delete', { id }, ctx);
    }],
    ['button[data-queue-steer]', async (btn) => {
      const id = btn.getAttribute('data-queue-steer');
      if (!id) return;
      if (state.editingQueueId === id) state.editingQueueId = null;
      await runUiEffect('chat.queue_steer', { id }, ctx);
    }],
    ['button[data-queue-merge]', async (btn) => {
      const agentKey = btn.getAttribute('data-queue-merge');
      if (!agentKey) return;
      const res = await runUiEffect('chat.queue_merge', { agentKey, ids: [] }, ctx);
      if (res?.item?.id) state.editingQueueId = res.item.id;
    }],
  ]);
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
    if (!isUserFacingAgent(agent)) return;
    state.pendingIntakeStartedAt = Date.now();
    state.pendingText = input;
    renderChat(agent);
    try {
      await runUiEffect('chat.send', {
        input,
        mode: 'steer',
        agentKey: agent.key,
        ...(state.selectedTaskId ? { taskId: state.selectedTaskId } : {}),
      }, ctx);
    } catch (err) {
      state.messages.push({ data: { role: 'system', content: `Steer 请求失败：${err?.message || '未知错误'}` } });
      renderChat(agent);
    } finally {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
    }
  });

  const imageFileInput = document.getElementById('image-file-input');
  const attachImageBtn = document.getElementById('attach-image-btn');
  const composerAttachmentsEl = document.getElementById('composer-attachments');
  let pendingImages = [];

  const isImageFileLike = (file) => Boolean(
    file && (String(file.type || '').toLowerCase().startsWith('image/')
      || /\.(png|jpe?g|gif|webp|bmp|svg|avif)$/i.test(String(file.name || ''))),
  );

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
    for (const file of Array.from(fileList || []).filter(isImageFileLike)) {
      if (pendingImages.length >= 8) break;
      if (file.size > 10 * 1024 * 1024) continue;
      const dataUrl = await new Promise((resolve) => {
        const reader = new FileReader();
        reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
        reader.onerror = () => resolve('');
        reader.readAsDataURL(file);
      });
      if (!dataUrl.startsWith('data:image/')) continue;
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
      if (!seen.has(key)) { seen.add(key); collected.push(f); }
    };
    for (const it of Array.from(clipboardData.items || [])) {
      if (it.kind === 'file' || String(it.type || '').startsWith('image/')) pushFile(it.getAsFile?.());
    }
    for (const f of Array.from(clipboardData.files || [])) pushFile(f);
    return collected;
  }

  const plusMenuEl = document.getElementById('composer-plus-menu');
  const pathsBarEl = document.getElementById('composer-paths-bar');
  const pathsModalEl = document.getElementById('project-paths-modal');
  const pathsModalTitleEl = document.getElementById('project-paths-title');
  const pathsListEl = document.getElementById('project-paths-list');
  const pathsAddForm = document.getElementById('project-paths-add-form');
  const pathsInputEl = document.getElementById('project-paths-input');
  const pathsQuickPicksEl = document.getElementById('project-paths-quick-picks');

  let cachedPathsAgentKey = null;
  let cachedPathsData = { primaryPath: null, allowedPaths: [] };

  const shortFolderName = (p) => {
    const clean = String(p || '').replace(/\/+$/, '');
    const parts = clean.split('/').filter(Boolean);
    return parts.length > 0 ? parts[parts.length - 1] : clean;
  };
  const isUserFacingAgent = (agent) => Boolean(agent && (agent.role === 'explicit' || agent.role === 'ceo'));

  function renderPathsBar() {
    if (!pathsBarEl) return;
    const { agent, proj } = findCurrentSelection();
    if (!isUserFacingAgent(agent)) {
      pathsBarEl.classList.add('hidden');
      pathsBarEl.innerHTML = '';
      return;
    }
    const primary = cachedPathsData.primaryPath || proj?.cwd || '';
    const extras = Array.isArray(cachedPathsData.allowedPaths) ? cachedPathsData.allowedPaths : [];
    pathsBarEl.innerHTML = [
      primary ? `<span class="composer-path-chip is-primary" title="${esc(primary)}">📁 ${esc(shortFolderName(primary))} <em>主目录</em></span>` : '',
      ...extras.map((p) => `<span class="composer-path-chip" title="${esc(p)}">📁 ${esc(shortFolderName(p))}<button type="button" class="composer-path-rm" data-quick-remove-path="${esc(p)}" title="移除授权目录">×</button></span>`),
      '<button type="button" class="composer-path-add-btn" data-open-paths-modal="true" title="添加本项目免审批访问目录">+ 授权目录</button>',
    ].filter(Boolean).join('');
    pathsBarEl.classList.remove('hidden');
  }

  function renderPathsModal() {
    if (!pathsListEl) return;
    const { proj } = findCurrentSelection();
    const projName = proj?.name ? String(proj.name).replace(/\s*项目$/, '') : '当前项目';
    if (pathsModalTitleEl) pathsModalTitleEl.textContent = `授权目录 · ${projName}`;
    const primary = cachedPathsData.primaryPath || proj?.cwd || '';
    const extras = Array.isArray(cachedPathsData.allowedPaths) ? cachedPathsData.allowedPaths : [];
    const renderRow = (p, isPrimary) => `
      <div class="project-path-row${isPrimary ? ' is-primary' : ''}">
        <div class="project-path-info">
          <span class="project-path-name">📁 ${esc(shortFolderName(p))}</span>
          <span class="project-path-full">${esc(p)}</span>
        </div>
        ${isPrimary
          ? '<span class="project-path-primary-badge">Primary</span>'
          : `<button type="button" class="subtle-btn project-path-del-btn" data-modal-remove-path="${esc(p)}" title="移除该目录">×</button>`}
      </div>`;
    const rows = [
      ...(primary ? [renderRow(primary, true)] : []),
      ...extras.map((p) => renderRow(p, false)),
    ];
    pathsListEl.innerHTML = rows.length > 0
      ? rows.join('')
      : '<div class="muted" style="font-size:12px;padding:6px 2px;">暂无已配置目录</div>';

    if (pathsQuickPicksEl) {
      const existingSet = new Set([primary, ...extras].filter(Boolean));
      const candidates = (state.workspaces || [])
        .flatMap((w) => w.projects || [])
        .filter((pr) => pr.cwd && !existingSet.has(pr.cwd))
        .map((pr) => ({ name: String(pr.name || shortFolderName(pr.cwd)).replace(/\s*项目$/, ''), cwd: pr.cwd }));
      pathsQuickPicksEl.innerHTML = candidates.length > 0
        ? `<div class="project-paths-quick-label">快速添加已有工作区目录：</div><div class="project-paths-quick-list">${candidates.slice(0, 8).map((c) => `<button type="button" class="subtle-btn" data-quick-add-path="${esc(c.cwd)}" title="${esc(c.cwd)}">+ ${esc(c.name)}</button>`).join('')}</div>`
        : '';
    }
  }

  async function refreshProjectPaths(force = false) {
    const { agent } = findCurrentSelection();
    if (!isUserFacingAgent(agent)) {
      cachedPathsAgentKey = null;
      cachedPathsData = { primaryPath: null, allowedPaths: [] };
      renderPathsBar();
      return;
    }
    if (!force && cachedPathsAgentKey === agent.key) { renderPathsBar(); return; }
    cachedPathsAgentKey = agent.key;
    const res = await apiClient.getAgentPaths(agent.key);
    if (cachedPathsAgentKey !== agent.key) return;
    cachedPathsData = {
      primaryPath: res?.primaryPath || null,
      allowedPaths: Array.isArray(res?.allowedPaths) ? res.allowedPaths : [],
    };
    renderPathsBar();
    if (pathsModalEl && !pathsModalEl.classList.contains('hidden')) renderPathsModal();
  }

  async function openPathsModal() {
    plusMenuEl?.classList.add('hidden');
    await refreshProjectPaths(true);
    renderPathsModal();
    pathsModalEl?.classList.remove('hidden');
    pathsInputEl?.focus();
  }

  const mutateAgentPath = async (effectName, p, redrawModal = false) => {
    const { agent } = findCurrentSelection();
    if (!p || !agent) return;
    await runUiEffect(effectName, { agentKey: agent.key, path: p }, { refreshProjectPaths }).catch(() => {});
    if (redrawModal) renderPathsModal();
  };

  attachImageBtn?.addEventListener('click', (e) => { e.stopPropagation(); plusMenuEl?.classList.toggle('hidden'); });
  document.getElementById('plus-menu-image')?.addEventListener('click', () => { plusMenuEl?.classList.add('hidden'); imageFileInput?.click(); });
  document.getElementById('plus-menu-paths')?.addEventListener('click', () => { void openPathsModal(); });
  document.getElementById('close-project-paths-modal')?.addEventListener('click', () => pathsModalEl?.classList.add('hidden'));
  document.addEventListener('click', (e) => {
    if (plusMenuEl && !plusMenuEl.classList.contains('hidden') && !e.target.closest('#composer-plus-wrap')) {
      plusMenuEl.classList.add('hidden');
    }
  });

  bindActionTable(pathsBarEl, [
    ['[data-open-paths-modal]', () => { void openPathsModal(); }],
    ['[data-quick-remove-path]', (btn) => mutateAgentPath('agent.remove_path', btn.getAttribute('data-quick-remove-path'))],
  ]);

  bindActionTable(pathsModalEl, [
    ['[data-modal-remove-path]', (btn) => mutateAgentPath('agent.remove_path', btn.getAttribute('data-modal-remove-path'), true)],
    ['[data-quick-add-path]', (btn) => mutateAgentPath('agent.add_path', btn.getAttribute('data-quick-add-path'), true)],
  ], {
    onUnmatched: (e) => {
      if (e.target === pathsModalEl) { pathsModalEl.classList.add('hidden'); return true; }
      return false;
    },
  });

  pathsAddForm?.addEventListener('submit', async (e) => {
    e.preventDefault();
    const p = String(pathsInputEl?.value || '').trim();
    if (!p) return;
    pathsInputEl.value = '';
    await mutateAgentPath('agent.add_path', p, true);
  });

  window.addEventListener('ha:agent-changed', () => { void refreshProjectPaths(true); });
  setTimeout(() => void refreshProjectPaths(true), 400);

  imageFileInput?.addEventListener('change', async (e) => {
    if (e.target?.files?.length) {
      await addImageFiles(e.target.files);
      e.target.value = '';
    }
  });

  bindActionTable(composerAttachmentsEl, [
    ['button[data-remove-attachment]', (btn, e) => {
      e.stopPropagation();
      pendingImages = pendingImages.filter((img) => img.id !== btn.getAttribute('data-remove-attachment'));
      renderPendingImages();
    }],
    ['button[data-preview-pending-id]', (btn) => {
      const idx = pendingImages.findIndex((img) => img.id === btn.getAttribute('data-preview-pending-id'));
      if (idx >= 0) {
        const gallery = pendingImages.map((img) => ({ src: img.dataUrl, name: img.name || 'image' }));
        openImageLightbox(gallery[idx].src, gallery[idx].name, gallery, idx);
      }
    }],
  ]);

  chatForm?.addEventListener('paste', async (e) => {
    const imgFiles = extractClipboardImages(e.clipboardData);
    if (imgFiles.length > 0) { e.preventDefault(); await addImageFiles(imgFiles); }
  });
  chatForm?.addEventListener('dragover', (e) => e.preventDefault());
  chatForm?.addEventListener('drop', async (e) => {
    if (e.dataTransfer?.files?.length) { e.preventDefault(); await addImageFiles(e.dataTransfer.files); }
  });

  const composerErrorBannerEl = document.getElementById('composer-error-banner');
  const composerErrorTextEl = document.getElementById('composer-error-text');
  const dismissComposerErrorBtn = document.getElementById('dismiss-composer-error-btn');

  function showComposerError(msg) {
    if (!composerErrorBannerEl || !composerErrorTextEl) return;
    composerErrorTextEl.textContent = String(msg || '请求失败：未知错误');
    composerErrorBannerEl.classList.remove('hidden');
  }

  function hideComposerError() {
    if (composerErrorBannerEl) composerErrorBannerEl.classList.add('hidden');
    if (composerErrorTextEl) composerErrorTextEl.textContent = '';
  }

  dismissComposerErrorBtn?.addEventListener('click', hideComposerError);

  document.getElementById('composer-target-ref')?.addEventListener('click', (e) => {
    const clearBtn = e.target?.closest?.('button[data-clear-composer-ref]');
    if (!clearBtn) return;
    e.preventDefault();
    clearComposerTargetRef();
  });

  chatForm?.addEventListener('submit', async (e) => {
    e.preventDefault();
    const input = chatInput.value.trim();
    const imagesToSend = pendingImages.slice();
    const hasRerunSeq = state.rerunFromSeq !== null && state.rerunFromSeq !== undefined;
    const { agent } = findCurrentSelection();
    if (!isUserFacingAgent(agent)) return;
    const isRerun = Boolean(hasRerunSeq && (!state.rerunAgentKey || state.rerunAgentKey === agent.key));
    const rerunSeq = isRerun ? state.rerunFromSeq : null;
    const rerunImagesSnapshot = isRerun && Array.isArray(state.rerunImages) ? state.rerunImages.slice() : [];
    const effectiveRerunImages = imagesToSend.length > 0 ? imagesToSend : rerunImagesSnapshot;
    if (!input && imagesToSend.length === 0 && effectiveRerunImages.length === 0) return;
    hideComposerError();
    chatInput.value = '';
    hideSlashMenu();
    pendingImages = [];
    renderPendingImages();
    autoGrowChatInput();
    const selectedProvider = agent?.role === 'auditor' ? '' : (state.selectedProviderId || '');
    const isSlashCmd = !isRerun && /^\/(compact|clear|new)(\s|$)/i.test(input);
    const activeTargetRef = !isSlashCmd && state.composerTargetRef?.taskId
      ? { ...state.composerTargetRef }
      : null;
    const outgoingInput = activeTargetRef && input && !input.includes(activeTargetRef.taskId)
      ? `[针对任务 ${activeTargetRef.taskId}${activeTargetRef.ticketId ? ` · Ticket ${activeTargetRef.ticketId}` : ''} · ${activeTargetRef.title}]\n${input}`
      : input;
    if (activeTargetRef) {
      clearComposerTargetRef();
    }
    if (!isSlashCmd) {
      state.pendingIntakeStartedAt = Date.now();
      state.pendingText = outgoingInput || `（已附 ${effectiveRerunImages.length || imagesToSend.length} 张图片）`;
    } else {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
    }
    if (isRerun) {
      state.pendingRerunSeq = rerunSeq;
      state.pendingRerunAgentKey = agent.key;
      const bannerText = document.getElementById('rerun-banner-text');
      if (bannerText) {
        bannerText.textContent = `正在从 #${rerunSeq} 回退上下文并重跑…`;
      }
    } else {
      state.pendingRerunSeq = null;
      state.pendingRerunAgentKey = '';
    }
    renderChat(agent);
    try {
      if (isRerun) {
        await runUiEffect('session.rerun', {
          agentKey: agent.key,
          seq: rerunSeq,
          input: outgoingInput,
          ...(selectedProvider ? { providerId: selectedProvider } : {}),
          ...(effectiveRerunImages.length > 0 ? { images: effectiveRerunImages } : {}),
        }, {
          ...ctx,
          refreshAll: async (...args) => {
            state.rerunFromSeq = null;
            state.rerunAgentKey = '';
            state.rerunImages = [];
            state.pendingRerunSeq = null;
            state.pendingRerunAgentKey = '';
            document.getElementById('rerun-banner')?.classList.add('hidden');
            state.focusedJournalHtmlByTask?.clear?.();
            apiClient.invalidateChatCache?.(agent.key);
            if (typeof ctx?.refreshAll === 'function') await ctx.refreshAll(...args);
          },
        });
        return;
      }
      const focusedLiveTask = state.selectedTaskId
        ? (state.tasks.find((t) => t.taskId === state.selectedTaskId) || state.allTasks.find((t) => t.taskId === state.selectedTaskId))
        : null;
      const isFocusedLive = Boolean(focusedLiveTask && focusedLiveTask.agentKey === agent.key && isTaskLive(focusedLiveTask));
      const sendRes = await runUiEffect('chat.send', {
        input: outgoingInput,
        ...(imagesToSend.length > 0 ? { images: imagesToSend } : {}),
        agentKey: agent.key,
        mode: state.busyInputMode === 'queue' ? 'queue' : 'steer',
        ...(isFocusedLive ? { taskId: focusedLiveTask.taskId } : {}),
        ...(selectedProvider ? { providerId: selectedProvider } : {}),
      }, ctx);
      if (sendRes?.decision?.kind === 'slash_command') {
        apiClient.invalidateChatCache?.(agent.key);
        const cmd = sendRes.decision.command;
        if (cmd === 'clear' || cmd === 'new') {
          state.selectedTaskId = null;
          state.rerunFromSeq = null;
          state.rerunAgentKey = '';
          state.rerunImages = [];
          clearComposerTargetRef();
          document.getElementById('rerun-banner')?.classList.add('hidden');
          state.focusedJournalHtmlByTask?.clear?.();
        }
        if (typeof ctx?.refreshAll === 'function') await ctx.refreshAll();
      }
      if (sendRes?.queuedItem?.id) {
        const list = Array.isArray(state.queuedPrompts) ? state.queuedPrompts.slice() : [];
        if (!list.some((q) => q.id === sendRes.queuedItem.id)) {
          list.push(sendRes.queuedItem);
          state.queuedPrompts = list;
        }
        renderChat(agent);
      }
    } catch (err) {
      if (activeTargetRef) {
        state.composerTargetRef = activeTargetRef;
        renderComposerTargetRef();
      }
      if (!chatInput.value && input) {
        chatInput.value = input;
        autoGrowChatInput();
      }
      if (imagesToSend.length > 0) { pendingImages = imagesToSend; renderPendingImages(); }
      if (isRerun) {
        const bannerText = document.getElementById('rerun-banner-text');
        if (bannerText) {
          bannerText.textContent = `重跑自 #${rerunSeq}（失败已恢复原历史，可重新发送）`;
        }
      }
      const errMsg = `请求发送失败（已保留原输入，可修改后重试）：${err?.message || '未知错误'}`;
      showComposerError(errMsg);
      state.messages.push({ data: { role: 'system', content: errMsg } });
    } finally {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
      state.pendingRerunSeq = null;
      state.pendingRerunAgentKey = '';
      renderChat(agent);
    }
  });

  return { autoGrowChatInput };
}

export function registerTurboControl({ els: { turboModeBtn }, refreshAll }) {
  turboModeBtn?.addEventListener('click', async () => {
    await runUiEffect('runtime.set_mode', { mode: state.runtimeMode === 'turbo' ? 're-auto' : 'turbo' }, { refreshAll });
  });
}

export function registerRerunControl() {
  document.getElementById('cancel-rerun-btn')?.addEventListener('click', () => {
    state.rerunFromSeq = null;
    state.rerunAgentKey = '';
    state.rerunImages = [];
    document.getElementById('rerun-banner')?.classList.add('hidden');
  });
}
