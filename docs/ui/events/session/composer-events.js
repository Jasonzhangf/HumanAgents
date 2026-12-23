/**
 * Events layer: sole owner of prompt composer submit, queue, stop, and mode interactions.
 * Driven by declarative queue-bar, authorized-path, and attachment action tables.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection, isTechMasterModeEnabled, setTechMasterModeEnabled } from '../../state/store.js';
import { resolveSlashCommandsForAgent } from '../../operators/session-role-policy-chips.js';
import { esc } from '../../operators/task-tree.js';
import { bindActionTable } from '../../operators/dom-action-table.js';
import { openImageLightbox } from './task-action-events.js';
import { isTaskLive, isUserFacingAgent } from '../../operators/op-table.js';
import { commitUiStateDelta } from '../../operators/ui-state-dag.js';
import { runUiEffect } from '../../operators/ui-effect-table.js';
import {
  clearComposerTargetRef,
  didLastComposerOverrideSaveFail,
  renderComposerTargetRef,
  waitForComposerOverrideSave,
} from '../../views/session/composer-bar.js';
import {
  COMPOSER_ATTACHMENT_POLICY_TABLE,
  evaluateAttachmentCandidate,
  evaluateFileAttachmentCandidate,
  isImageFileLike,
  planComposerSubmit,
  resolveBusyInputSecondaryAction,
  resolveComposerSubmitErrorPrefix,
  validateImageDataUrl,
} from '../../operators/composer-submit-chips.js';
import { takeNativeInboundItem } from '../../api/bridge.js';
import {
  buildComposerMcpChipsHtml,
  normalizeSelectedMcpNames,
  openComposerMcpPicker,
} from '../../components/composer-mcp-picker.js';

const SKILL_SCOPE_LABELS = {
  project_override: '项目',
  workspace: '项目',
  hot_override: '内置',
  humanagent: '内置',
  global: '全局',
};

let cachedSkillsKey = '';
let cachedSkillItems = [];
let pendingSkillsKey = '';

function resolveCurrentSkillScope() {
  const sel = findCurrentSelection();
  const projectId = String(state.projectId || sel?.project?.id || '').trim();
  const workspaceCwd = String(
    sel?.project?.primaryPath || sel?.project?.cwd || sel?.workspace?.path || '',
  ).trim();
  return { projectId, workspaceCwd, key: `${projectId}::${workspaceCwd}` };
}

function getBuiltinSlashCommandsForCurrentAgent() {
  return resolveSlashCommandsForAgent(state.agentKey);
}

function getDollarSkillCommands() {
  return cachedSkillItems
    .filter((s) => s && s.name && s.userInvocable !== false)
    .map((s) => ({
      cmd: `$${s.name}`,
      desc: `[${SKILL_SCOPE_LABELS[s.scope] || '技能'}] ${s.description || ''}`.trim(),
      acceptsArgs: true,
      isSkill: true,
    }));
}

function detectActiveDollarTrigger(inputEl) {
  if (!inputEl) return null;
  const value = String(inputEl.value || '');
  const caret = typeof inputEl.selectionStart === 'number' ? inputEl.selectionStart : value.length;
  const before = value.slice(0, caret);
  const m = /(^|\s)(\$[^\s/]*)$/.exec(before);
  if (!m) return null;
  const token = m[2];
  return {
    token,
    query: token.slice(1).toLowerCase(),
    replaceStart: caret - token.length,
    replaceEnd: caret,
  };
}

export function createComposerEvents(ctx) {
  const { els, renderChat } = ctx;
  const { chatForm, chatInput } = els;
  const slashMenuEl = document.getElementById('composer-slash-menu');
  let slashMatches = [];
  let slashActiveIndex = 0;

  async function ensureSkillsLoaded() {
    const scope = resolveCurrentSkillScope();
    if (cachedSkillsKey === scope.key || pendingSkillsKey === scope.key) return;
    pendingSkillsKey = scope.key;
    try {
      const params = {};
      if (scope.workspaceCwd) params.workspaceCwd = scope.workspaceCwd;
      if (scope.projectId) params.projectId = scope.projectId;
      const res = await apiClient.listSkills(params);
      if (resolveCurrentSkillScope().key !== scope.key) return;
      if (res?.ok && Array.isArray(res.skills)) {
        cachedSkillsKey = scope.key;
        cachedSkillItems = res.skills;
        if (detectActiveDollarTrigger(chatInput)) renderSlashMenu();
      }
    } finally {
      if (pendingSkillsKey === scope.key) pendingSkillsKey = '';
    }
  }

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
    const dollar = detectActiveDollarTrigger(chatInput);
    if (dollar) {
      void ensureSkillsLoaded();
      const all = getDollarSkillCommands();
      const q = dollar.query;
      const prefix = all.filter((item) => item.cmd.slice(1).toLowerCase().startsWith(q));
      const substr = q.length > 0
        ? all.filter((item) => !item.cmd.slice(1).toLowerCase().startsWith(q) && item.cmd.slice(1).toLowerCase().includes(q))
        : [];
      slashMatches = [...prefix, ...substr].map((item) => ({
        ...item,
        replaceStart: dollar.replaceStart,
        replaceEnd: dollar.replaceEnd,
      }));
    } else if (raw.startsWith('/') && !/\s/.test(raw) && !raw.slice(1).includes('/')) {
      const q = raw.toLowerCase();
      slashMatches = getBuiltinSlashCommandsForCurrentAgent().filter((item) => item.cmd.toLowerCase().startsWith(q));
    } else {
      hideSlashMenu();
      return;
    }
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
    if (item.isSkill && typeof item.replaceStart === 'number' && typeof item.replaceEnd === 'number') {
      const value = String(chatInput.value || '');
      const inserted = `${item.cmd} `;
      chatInput.value = value.slice(0, item.replaceStart) + inserted + value.slice(item.replaceEnd);
      const nextCaret = item.replaceStart + inserted.length;
      if (typeof chatInput.setSelectionRange === 'function') {
        chatInput.setSelectionRange(nextCaret, nextCaret);
      }
      autoGrowChatInput();
      hideSlashMenu();
      chatInput.focus();
      return;
    }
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
    const item = slashMatches.find((entry) => entry.cmd === cmd)
      || getBuiltinSlashCommandsForCurrentAgent().find((entry) => entry.cmd === cmd);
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

  const imageFileInput = document.getElementById('image-file-input');
  const attachImageBtn = document.getElementById('attach-image-btn');
  const composerAttachmentsEl = document.getElementById('composer-attachments');
  const composerMcpChipsEl = document.getElementById('composer-mcp-chips');
  const composerMcpPickerBtn = document.getElementById('composer-mcp-picker-btn');
  const composerMcpPickerLabel = document.getElementById('composer-mcp-picker-label');
  const getSelectedMcpServers = () => normalizeSelectedMcpNames(state.selectedMcpServers);
  function renderSelectedMcpBar() {
    const list = getSelectedMcpServers();
    state.selectedMcpServers = list;
    if (composerMcpChipsEl) {
      if (list.length === 0) {
        composerMcpChipsEl.classList.add('hidden');
        composerMcpChipsEl.innerHTML = '';
      } else {
        composerMcpChipsEl.innerHTML = buildComposerMcpChipsHtml(list);
        composerMcpChipsEl.classList.remove('hidden');
      }
    }
    if (composerMcpPickerBtn) {
      composerMcpPickerBtn.classList.toggle('is-active', list.length > 0);
      composerMcpPickerBtn.setAttribute('aria-pressed', list.length > 0 ? 'true' : 'false');
    }
    if (composerMcpPickerLabel) {
      composerMcpPickerLabel.textContent = list.length > 0 ? `MCP · ${list.length}` : 'MCP';
    }
  }
  composerMcpPickerBtn?.addEventListener('click', () => {
    const { proj } = findCurrentSelection();
    openComposerMcpPicker({
      workspaceCwd: proj?.cwd || '',
      selectedNames: getSelectedMcpServers(),
      onSelectionChange: (next) => {
        state.selectedMcpServers = normalizeSelectedMcpNames(next);
        renderSelectedMcpBar();
      },
      onCatalogUpdated: (catalog) => {
        state.mcpServersCatalog = Array.isArray(catalog) ? catalog : [];
      },
    });
  });
  bindActionTable(composerMcpChipsEl, [
    ['button[data-remove-mcp]', (btn, e) => {
      e.stopPropagation();
      const target = String(btn.getAttribute('data-remove-mcp') || '').trim();
      state.selectedMcpServers = getSelectedMcpServers().filter((name) => name !== target);
      renderSelectedMcpBar();
    }],
  ]);
  renderSelectedMcpBar();
  const getPendingImages = () => (Array.isArray(state.attachments) ? state.attachments : []);
  const getPendingFiles = () => (Array.isArray(state.pendingFiles) ? state.pendingFiles : []);
  const setPendingImages = (list) => {
    state.attachments = Array.isArray(list) ? list : [];
    renderPendingImages();
  };
  const setPendingFiles = (list) => {
    state.pendingFiles = Array.isArray(list) ? list : [];
    renderPendingImages();
  };

  function formatAttachmentSize(sizeBytes) {
    const size = Math.max(0, Number(sizeBytes) || 0);
    if (size >= 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1)} MB`;
    if (size >= 1024) return `${(size / 1024).toFixed(1)} KB`;
    return `${size} B`;
  }

  function renderPendingImages() {
    if (!composerAttachmentsEl) return;
    const pendingImages = getPendingImages();
    const pendingFiles = getPendingFiles();
    if (pendingImages.length === 0 && pendingFiles.length === 0) {
      composerAttachmentsEl.classList.add('hidden');
      composerAttachmentsEl.innerHTML = '';
      return;
    }
    composerAttachmentsEl.classList.remove('hidden');
    const imagesHtml = pendingImages.map((img) => `
      <div class="attachment-thumb-card" title="${esc(img.name || 'image')}（点击查看大图）">
        <button type="button" class="attachment-thumb-btn" data-preview-pending-id="${esc(img.id)}" aria-label="预览图片 ${esc(img.name || 'image')}">
          <img src="${esc(img.dataUrl)}" alt="${esc(img.name || 'image')}" />
        </button>
        <button type="button" class="attachment-remove-badge" data-remove-attachment="${esc(img.id)}" aria-label="移除图片">×</button>
      </div>
    `).join('');
    const filesHtml = pendingFiles.map((f) => `
      <div class="attachment-file-pill" title="${esc(f.hostPath || f.name || 'file')}">
        <span class="attachment-file-name">${esc(f.name || '附件文件')}</span>
        <span class="attachment-file-size">${esc(formatAttachmentSize(f.sizeBytes))}</span>
        <button type="button" class="attachment-file-remove" data-remove-file-attachment="${esc(f.id)}" aria-label="移除文件">×</button>
      </div>
    `).join('');
    composerAttachmentsEl.innerHTML = `${imagesHtml}${filesHtml}`;
  }

  async function uploadInboundFilePayload({ fileName, mimeType, dataBase64, sizeBytes }) {
    const res = await apiClient.uploadInboundFile({
      fileName: String(fileName || 'attachment.bin'),
      mimeType: String(mimeType || 'application/octet-stream'),
      dataBase64: String(dataBase64 || ''),
    });
    if (!res?.ok || !res?.path) {
      throw new Error(res?.error || '服务端未返回已保存路径');
    }
    return {
      id: `file-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      name: String(res.fileName || fileName || 'attachment.bin'),
      mimeType: String(res.mimeType || mimeType || 'application/octet-stream'),
      sizeBytes: Number(res.sizeBytes || sizeBytes || 0),
      hostPath: String(res.path),
    };
  }

  async function addImageFiles(fileList) {
    const rejections = [];
    const nextImages = getPendingImages().slice();
    const nextFiles = getPendingFiles().slice();
    for (const file of Array.from(fileList || [])) {
      if (isImageFileLike(file)) {
        const candidate = evaluateAttachmentCandidate({
          fileName: file?.name,
          mimeType: file?.type,
          sizeBytes: file?.size,
          currentCount: nextImages.length,
        });
        if (!candidate.admitted) {
          rejections.push(candidate.reason);
          continue;
        }
        const dataUrl = await new Promise((resolve) => {
          const reader = new FileReader();
          reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
          reader.onerror = () => resolve('');
          reader.readAsDataURL(file);
        });
        const checked = validateImageDataUrl(dataUrl, file?.name);
        if (!checked.admitted) {
          rejections.push(checked.reason);
          continue;
        }
        nextImages.push({
          id: `img-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
          name: file.name || `${COMPOSER_ATTACHMENT_POLICY_TABLE.defaultNamePrefix}${nextImages.length + 1}.${COMPOSER_ATTACHMENT_POLICY_TABLE.defaultExt}`,
          mimeType: file.type || COMPOSER_ATTACHMENT_POLICY_TABLE.defaultMimeType,
          dataUrl,
          sizeBytes: file.size,
        });
      } else {
        const candidate = evaluateFileAttachmentCandidate({
          fileName: file?.name,
          mimeType: file?.type,
          sizeBytes: file?.size,
          currentCount: nextFiles.length,
        });
        if (!candidate.admitted) {
          rejections.push(candidate.reason);
          continue;
        }
        const dataUrl = await new Promise((resolve) => {
          const reader = new FileReader();
          reader.onload = () => resolve(typeof reader.result === 'string' ? reader.result : '');
          reader.onerror = () => resolve('');
          reader.readAsDataURL(file);
        });
        const commaIdx = dataUrl.indexOf(',');
        const dataBase64 = commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : '';
        if (!dataBase64) {
          rejections.push(`文件「${file?.name || '未命名'}」读取失败`);
          continue;
        }
        try {
          const uploaded = await uploadInboundFilePayload({
            fileName: file?.name,
            mimeType: file?.type || candidate.mimeType,
            dataBase64,
            sizeBytes: file?.size,
          });
          nextFiles.push(uploaded);
        } catch (err) {
          rejections.push(`文件「${file?.name || '未命名'}」上传失败：${err?.message || '未知错误'}`);
        }
      }
    }
    state.attachments = nextImages;
    state.pendingFiles = nextFiles;
    renderPendingImages();
    if (rejections.length > 0) {
      showComposerError(rejections.join('；'));
    }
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
    const totalCount = (primary ? 1 : 0) + extras.length;
    const primaryLabel = primary ? shortFolderName(primary) : '未设主目录';
    const countLabel = totalCount > 1 ? ` · 共 ${totalCount} 个目录` : '';
    const tooltip = [primary, ...extras].filter(Boolean).join('\n');
    pathsBarEl.innerHTML = `<button type="button" class="composer-path-summary-btn" data-open-paths-modal="true" title="${esc(tooltip || '查看与管理本项目授权目录')}">📁 授权目录 · ${esc(primaryLabel)}${countLabel}</button>`;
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
      const removeId = btn.getAttribute('data-remove-attachment');
      setPendingImages(getPendingImages().filter((img) => img.id !== removeId));
    }],
    ['button[data-remove-file-attachment]', (btn, e) => {
      e.stopPropagation();
      const removeId = btn.getAttribute('data-remove-file-attachment');
      setPendingFiles(getPendingFiles().filter((f) => f.id !== removeId));
    }],
    ['button[data-preview-pending-id]', (btn) => {
      const pendingImages = getPendingImages();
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

  async function submitComposer(trigger) {
    await waitForComposerOverrideSave();
    const input = chatInput.value.trim();
    const imagesToSend = getPendingImages().slice();
    const filesToSend = getPendingFiles().slice();
    const { agent } = findCurrentSelection();
    const focusedLiveTask = state.selectedTaskId
      ? (state.tasks.find((t) => t.taskId === state.selectedTaskId) || state.allTasks.find((t) => t.taskId === state.selectedTaskId))
      : null;
    const isFocusedLive = Boolean(focusedLiveTask && focusedLiveTask.agentKey === agent?.key && isTaskLive(focusedLiveTask));
    const useDynamicSessionRouting = Boolean(agent && !didLastComposerOverrideSaveFail());
    const plan = planComposerSubmit({
      trigger,
      rawInput: input,
      images: imagesToSend,
      pendingFiles: filesToSend,
      agent,
      rerunFromSeq: state.rerunFromSeq,
      rerunAgentKey: state.rerunAgentKey,
      rerunImages: state.rerunImages,
      selectedProviderId: useDynamicSessionRouting ? '' : state.selectedProviderId,
      selectedModelId: useDynamicSessionRouting ? '' : state.selectedModelId,
      busyInputMode: state.busyInputMode,
      focusedLiveTaskId: isFocusedLive ? focusedLiveTask.taskId : null,
      selectedTaskId: state.selectedTaskId || null,
      composerTargetRef: state.composerTargetRef,
      selectedMcpServers: getSelectedMcpServers(),
      techMasterMode: Boolean(agent?.key) && isTechMasterModeEnabled(agent.key),
    });
    if (plan.action === 'ignore') return;

    hideComposerError();
    const savedTargetRef = plan.clearTargetRef && state.composerTargetRef?.taskId
      ? { ...state.composerTargetRef }
      : null;
    if (plan.clearTargetRef) {
      clearComposerTargetRef();
    }
    chatInput.value = '';
    hideSlashMenu();
    state.attachments = [];
    state.pendingFiles = [];
    renderPendingImages();
    autoGrowChatInput();

    let optimisticId = null;
    if (plan.pendingText) {
      state.pendingIntakeStartedAt = Date.now();
      state.pendingText = plan.pendingText;
      if (plan.action === 'send' && !plan.isSlash) {
        state.sessionStickyBottom = true;
        state.sessionStickToBottom = true;
        optimisticId = `opt-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
        if (!Array.isArray(state.messages)) state.messages = [];
        state.messages.push({
          ts: new Date().toISOString(),
          _optimistic: true,
          _optimisticId: optimisticId,
          _optimisticAt: Date.now(),
          _optimisticAgentKey: agent.key,
          data: {
            role: 'user',
            content: plan.pendingText,
            ...(imagesToSend.length > 0 ? { images: imagesToSend } : {}),
          },
        });
      }
    } else {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
    }
    if (plan.action === 'send' && state.selectedTaskId && !isFocusedLive) {
      state.selectedTaskId = null;
    }
    if (plan.action === 'rerun') {
      state.pendingRerunSeq = plan.payload.seq;
      state.pendingRerunAgentKey = agent.key;
      const bannerText = document.getElementById('rerun-banner-text');
      if (bannerText) {
        bannerText.textContent = `正在停止当前任务并从 #${plan.payload.seq} 回退重跑…`;
      }
    } else {
      state.pendingRerunSeq = null;
      state.pendingRerunAgentKey = '';
    }
    renderChat(agent);
    try {
      if (plan.action === 'send' && state.selectedTaskId && !isFocusedLive) {
      state.selectedTaskId = null;
    }
    if (plan.action === 'rerun') {
        await runUiEffect(plan.effectId, plan.payload, {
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
      const sendPayload = (plan.action === 'send' && state.activeSessionId)
        ? { ...plan.payload, sessionId: state.activeSessionId }
        : plan.payload;
      const sendRes = await runUiEffect(plan.effectId, sendPayload, ctx);
      const returnedSid = String(sendRes?.decision?.sessionId || sendRes?.sessionId || '').trim();
      if (returnedSid && returnedSid !== (state.activeSessionId || 'main')) {
        state.activeSessionId = returnedSid;
        state.hydratedChatAgentKey = null;
        apiClient.invalidateChatCache?.(agent.key);
        if (ctx?.els?.chatFeedEl) delete ctx.els.chatFeedEl.dataset.lastHtml;
      }
      if (sendRes?.task?.taskId) {
        state.focusedJournalHtmlByTask?.delete?.(sendRes.task.taskId);
        commitUiStateDelta(state, 'task_patch', { tasks: [sendRes.task] });
      }
      if (sendRes?.decision?.kind === 'slash_command') {
        apiClient.invalidateChatCache?.(agent.key);
        const cmd = sendRes.decision.command;
        if (cmd === 'clear' || cmd === 'new' || cmd === 'side') {
          state.selectedTaskId = null;
          state.rerunFromSeq = null;
          state.rerunAgentKey = '';
          state.rerunImages = [];
          state.selectedMcpServers = [];
          renderSelectedMcpBar();
          clearComposerTargetRef();
          document.getElementById('rerun-banner')?.classList.add('hidden');
          state.focusedJournalHtmlByTask?.clear?.();
        }
        if (typeof ctx?.refreshAll === 'function') await ctx.refreshAll();
      }
      if (sendRes?.queuedItem?.id) {
        if (optimisticId && Array.isArray(state.messages)) {
          state.messages = state.messages.filter((m) => m?._optimisticId !== optimisticId);
        }
        const list = Array.isArray(state.queuedPrompts) ? state.queuedPrompts.slice() : [];
        if (!list.some((q) => q.id === sendRes.queuedItem.id)) {
          list.push(sendRes.queuedItem);
          state.queuedPrompts = list;
        }
        renderChat(agent);
      }
    } catch (err) {
      if (optimisticId && Array.isArray(state.messages)) {
        state.messages = state.messages.filter((m) => m?._optimisticId !== optimisticId);
      }
      if (savedTargetRef) {
        state.composerTargetRef = savedTargetRef;
        renderComposerTargetRef();
      }
      if (!chatInput.value && input) {
        chatInput.value = input;
        autoGrowChatInput();
      }
      if (imagesToSend.length > 0) {
        setPendingImages(imagesToSend);
      }
      if (filesToSend.length > 0) {
        setPendingFiles(filesToSend);
      }
      if (plan.action === 'send' && state.selectedTaskId && !isFocusedLive) {
      state.selectedTaskId = null;
    }
    if (plan.action === 'rerun') {
        const bannerText = document.getElementById('rerun-banner-text');
        if (bannerText) {
          bannerText.textContent = `从 #${plan.payload.seq} 重跑失败（已停止旧任务并回退，可修改后重新发送）`;
        }
        apiClient.invalidateChatCache?.(agent.key);
        if (typeof ctx?.refreshAll === 'function') {
          void Promise.resolve(ctx.refreshAll()).catch((refreshErr) => {
            console.warn('[composer] rerun failure refresh failed:', refreshErr);
          });
        }
      }
      const errPrefix = resolveComposerSubmitErrorPrefix(trigger);
      const errMsg = `${errPrefix}（已保留原输入，可修改后重试）：${err?.message || '未知错误'}`;
      showComposerError(errMsg);
      state.messages.push({ data: { role: 'system', content: errMsg } });
    } finally {
      state.pendingIntakeStartedAt = null;
      state.pendingText = null;
      state.pendingRerunSeq = null;
      state.pendingRerunAgentKey = '';
      renderChat(agent);
    }
  }

  document.getElementById('steer-btn')?.addEventListener('click', () => {
    const trigger = resolveBusyInputSecondaryAction(state.busyInputMode).secondaryTrigger;
    void submitComposer(trigger);
  });

  chatForm?.addEventListener('submit', (e) => {
    e.preventDefault();
    void submitComposer('submit');
  });

  document.getElementById('tech-master-mode-checkbox')?.addEventListener('change', (e) => {
    const { agent } = findCurrentSelection();
    if (!agent?.key) return;
    setTechMasterModeEnabled(agent.key, Boolean(e.target?.checked));
  });

  let inboundPollActive = false;
  async function pollNativeInboundQueue() {
    if (inboundPollActive) return;
    inboundPollActive = true;
    let receivedCount = 0;
    const errors = [];
    try {
      const nextImages = getPendingImages().slice();
      const nextFiles = getPendingFiles().slice();
      while (true) {
        const item = takeNativeInboundItem();
        if (!item || typeof item !== 'object') break;
        if (item.kind === 'image') {
          const checked = validateImageDataUrl(item.dataUrl, item.name);
          if (!checked.admitted) {
            errors.push(checked.reason);
            continue;
          }
          if (nextImages.length >= COMPOSER_ATTACHMENT_POLICY_TABLE.maxCount) {
            errors.push(`最多只能附加 ${COMPOSER_ATTACHMENT_POLICY_TABLE.maxCount} 张图片（已跳过「${item.name || '图片'}」）`);
            continue;
          }
          nextImages.push({
            id: `img-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
            name: String(item.name || 'shared-image.png'),
            mimeType: String(item.mimeType || 'image/png'),
            dataUrl: String(item.dataUrl),
            sizeBytes: Number(item.sizeBytes || 0),
          });
          receivedCount += 1;
        } else if (item.kind === 'file') {
          const candidate = evaluateFileAttachmentCandidate({
            fileName: item.name,
            mimeType: item.mimeType,
            sizeBytes: item.sizeBytes,
            currentCount: nextFiles.length,
          });
          if (!candidate.admitted) {
            errors.push(candidate.reason);
            continue;
          }
          try {
            const uploaded = await uploadInboundFilePayload({
              fileName: item.name,
              mimeType: item.mimeType,
              dataBase64: item.dataBase64,
              sizeBytes: item.sizeBytes,
            });
            nextFiles.push(uploaded);
            receivedCount += 1;
          } catch (err) {
            errors.push(`共享文件「${item.name || '未命名'}」上传失败：${err?.message || '未知错误'}`);
          }
        } else if (item.kind === 'text') {
          const pieces = [item.title, item.text, item.url]
            .map((v) => String(v || '').trim())
            .filter(Boolean);
          const merged = Array.from(new Set(pieces)).join('\n');
          if (merged && chatInput) {
            chatInput.value = chatInput.value.trim()
              ? `${chatInput.value.trim()}\n\n${merged}`
              : merged;
            autoGrowChatInput();
            receivedCount += 1;
          }
        }
      }
      if (receivedCount > 0) {
        state.attachments = nextImages;
        state.pendingFiles = nextFiles;
        window.__HA_ENSURE_COMPOSER_SESSION__?.();
        renderPendingImages();
        chatInput?.focus();
        showComposerError(`已接收来自系统分享/中转站的 ${receivedCount} 项内容${errors.length > 0 ? `；${errors.join('；')}` : ''}`);
      } else if (errors.length > 0) {
        showComposerError(errors.join('；'));
      }
    } finally {
      inboundPollActive = false;
    }
  }
  window.__HA_POLL_NATIVE_INBOUND__ = () => {
    void pollNativeInboundQueue();
  };
  void pollNativeInboundQueue();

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
