/**
 * Interactive CEO Floating Ball & Quick Drawer (`ceo-floating-ball.js`).
 *
 * Cross-platform floating orb (Web / macOS / Android / HarmonyOS) driven purely by
 * `evaluateCeoFabState` (`../operators/ceo-fab-chips.js`):
 *   - `problem`: red fast breathing/blinking pulse (human approval/spec confirm or failed task)
 *   - `running`: blue slow smooth breathing (active CEO or `global:implicit` execution)
 *   - `result`:  green steady bright glow (new completed result since last open)
 *   - `idle`:    clean dark glass orb ready for direct CEO interaction
 */

import { evaluateCeoFabState, clampCeoFabPosition } from '../operators/ceo-fab-chips.js';
import { getDaemonBaseUrl, getDaemonToken } from '../api/client.js';
import {
  getClientBootstrap,
  syncNativeCeoFloatingState,
  toggleNativeGlobalFloatingWindow,
} from '../api/bridge.js';
import { renderTaskCardHtml } from './task-card.js';
import { renderPresentationsHtml } from './present-renderer.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import {
  cleanTaskDisplayTitle,
  esc,
  formatTimelineTime,
  renderRoleChipHtml,
} from '../operators/task-tree.js';

const POS_STORAGE_KEY = 'ha.ceoFabPos.v1';
const SEEN_STORAGE_KEY = 'ha.ceoFabSeenTs.v1';
const FAB_SIZE = 44;
const FAB_EDGE_MARGIN = 12;
const DRAG_THRESHOLD_PX = 6;

function readStorage(key) {
  try {
    return typeof localStorage !== 'undefined' ? localStorage.getItem(key) : null;
  } catch (err) {
    console.warn('[ceo-fab] localStorage read failed:', key, err);
    return null;
  }
}

function writeStorage(key, value) {
  try {
    if (typeof localStorage !== 'undefined') localStorage.setItem(key, value);
  } catch (err) {
    console.warn('[ceo-fab] localStorage write failed:', key, err);
  }
}

function loadSavedPos() {
  const raw = readStorage(POS_STORAGE_KEY);
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw);
    if (Number.isFinite(parsed?.x) && Number.isFinite(parsed?.y)) {
      return { x: parsed.x, y: parsed.y };
    }
  } catch (err) {
    console.warn('[ceo-fab] invalid saved position:', err);
  }
  return null;
}

function loadSeenTs() {
  const raw = readStorage(SEEN_STORAGE_KEY);
  const num = Number(raw || 0);
  return Number.isFinite(num) && num > 0 ? num : 0;
}

function resolveGlobalCeoMeta(state) {
  const globals = Array.isArray(state?.globalProjects) ? state.globalProjects : [];
  const globalProj = globals.find((p) => p?.id === 'global') || globals[0] || null;
  const ceoAgent = globalProj?.agents?.find((a) => a?.role === 'ceo') || null;
  return {
    projId: globalProj?.id || 'global',
    agentKey: ceoAgent?.key || 'global:ceo',
  };
}

function isTypingInDrawer(drawerEl) {
  const active = typeof document !== 'undefined' ? document.activeElement : null;
  if (!drawerEl || !active || !drawerEl.contains(active)) return false;
  const tag = String(active.tagName || '').toLowerCase();
  return tag === 'textarea' || tag === 'input';
}

function normalizeRecentMessages(messages) {
  const out = [];
  for (const m of Array.isArray(messages) ? messages : []) {
    if (!m || !m.data) continue;
    const role = String(m.data.role || '').trim();
    if (role !== 'user' && role !== 'assistant') continue;
    const content = String(m.data.content || m.data.conclusionSummary || '').trim();
    const images = Array.isArray(m.data.images) ? m.data.images : [];
    const presentations = Array.isArray(m.data.presentations) ? m.data.presentations : [];
    const hideFallbackContent = Boolean(m.data.hideFallbackContent);
    if (!content && images.length === 0 && presentations.length === 0) continue;
    out.push({
      seq: Number(m.seq || 0),
      ts: m.ts || '',
      role,
      content,
      images,
      presentations,
      hideFallbackContent,
    });
  }
  return out;
}

function buildPendingImageAttachment(file, dataUrl) {
  const mimeType = String(file?.type || '').split(';')[0].trim() || 'image/jpeg';
  const ext = mimeType.split('/')[1] || 'jpg';
  const name = String(file?.name || `ceo-image-${Date.now()}.${ext}`).trim();
  const id = `img-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
  const sizeBytes = Number.isFinite(Number(file?.size)) && Number(file.size) > 0
    ? Number(file.size)
    : undefined;
  return {
    id,
    name,
    mimeType,
    dataUrl,
    ...(sizeBytes != null ? { sizeBytes } : {}),
  };
}

export function initCeoFloatingBall({
  rootEl,
  state,
  apiClient,
  onJumpToCeoSession,
  refreshAll,
}) {
  if (!rootEl) {
    return { sync() {}, open() {}, close() {}, isOpen: () => false };
  }

  let drawerOpen = false;
  let seenResultTs = loadSeenTs();
  let savedPos = loadSavedPos();
  let recentMessages = [];
  let hasMoreBefore = false;
  let oldestSeq = 0;
  let loadingOlder = false;
  let historyLoading = false;
  let historyError = '';
  let lastHistoryFetchAt = 0;
  let sendBusy = false;
  let sendError = '';
  let optimisticUserText = '';
  let optimisticUserImages = [];
  let draftText = '';
  let pendingImages = [];
  let lastRenderedDrawerKey = '';
  let lastPlan = null;
  let lastNativeSyncKey = '';

  // Build persistent shell once so orb animations and drag listeners stay smooth.
  rootEl.innerHTML = `
    <div id="ha-ceo-fab-drawer" class="ceo-fab-drawer hidden" role="dialog" aria-modal="false" aria-label="CEO 快捷交互"></div>
    <button type="button" id="ha-ceo-fab" class="ceo-fab-btn" data-ceo-state="idle" data-ceo-motion="steady" aria-expanded="false" aria-controls="ha-ceo-fab-drawer" title="CEO 就绪">
      <span class="ceo-fab-ring" aria-hidden="true"></span>
      <span class="ceo-fab-core">
        <span class="ceo-fab-dot" aria-hidden="true"></span>
        <span class="ceo-fab-label">CEO</span>
      </span>
      <span class="ceo-fab-badge hidden" aria-hidden="true"></span>
    </button>
  `;

  const fabBtn = rootEl.querySelector('#ha-ceo-fab');
  const drawerEl = rootEl.querySelector('#ha-ceo-fab-drawer');
  const badgeEl = rootEl.querySelector('.ceo-fab-badge');

  function applyPosition(pos) {
    const vw = typeof window !== 'undefined' ? window.innerWidth : 1280;
    const vh = typeof window !== 'undefined' ? window.innerHeight : 800;
    const raw = pos || { x: vw - FAB_SIZE - 20, y: vh - FAB_SIZE - 76 };
    const clamped = clampCeoFabPosition({
      x: raw.x,
      y: raw.y,
      viewportWidth: vw,
      viewportHeight: vh,
      fabSize: FAB_SIZE,
      margin: 12,
      topInset: 56,
      bottomInset: 56,
    });
    fabBtn.style.left = `${clamped.x}px`;
    fabBtn.style.top = `${clamped.y}px`;
    fabBtn.style.right = 'auto';
    fabBtn.style.bottom = 'auto';

    // Anchor desktop drawer cleanly above-left or below-right based on orb quadrant.
    if (vw > 768) {
      const openRight = clamped.x + FAB_SIZE / 2 < vw / 2;
      const openDown = clamped.y + FAB_SIZE / 2 < vh / 2;
      drawerEl.style.left = openRight ? `${clamped.x}px` : 'auto';
      drawerEl.style.right = openRight ? 'auto' : `${Math.max(12, vw - (clamped.x + FAB_SIZE))}px`;
      drawerEl.style.top = openDown ? `${clamped.y + FAB_SIZE + 10}px` : 'auto';
      drawerEl.style.bottom = openDown ? 'auto' : `${Math.max(12, vh - clamped.y + 10)}px`;
    } else {
      drawerEl.style.left = '';
      drawerEl.style.right = '';
      drawerEl.style.top = '';
      drawerEl.style.bottom = '';
    }
    return clamped;
  }

  function markSeen(msCandidate) {
    const targetMs = Math.max(Date.now(), Number(msCandidate || 0));
    if (targetMs > seenResultTs) {
      seenResultTs = targetMs;
      writeStorage(SEEN_STORAGE_KEY, String(seenResultTs));
    }
  }

  function renderInlineCeoImages(images) {
    const list = Array.isArray(images) ? images : [];
    if (list.length === 0) return '';
    return `<div class="ceo-fab-msg-images">${list.map((img) => {
      const src = img?.localPath && apiClient?.getRawFileUrl
        ? apiClient.getRawFileUrl(img.localPath)
        : (img?.url || img?.dataUrl || '');
      if (!src) return '';
      return `<button type="button" class="msg-image-btn" title="点击查看大图"><img class="msg-image-thumb ceo-fab-msg-thumb" src="${esc(src)}" alt="${esc(img?.name || 'image')}" loading="lazy" /></button>`;
    }).join('')}</div>`;
  }

  function buildMessagesHtml() {
    const loadMoreHtml = (hasMoreBefore && oldestSeq > 0)
      ? `<div class="ceo-fab-load-more-wrap"><button type="button" class="subtle-btn ceo-fab-load-more" data-ceo-fab-load-older="1"${loadingOlder ? ' disabled' : ''}>${loadingOlder ? '加载中…' : '加载更早记录'}</button></div>`
      : '';
    const messagesInnerHtml = recentMessages.map((m) => {
      const tsLabel = m.ts ? formatTimelineTime(m.ts) : '';
      const cls = m.role === 'user' ? 'ceo-fab-msg is-user' : 'ceo-fab-msg is-assistant';
      const imgsHtml = renderInlineCeoImages(m.images);
      const presentationsHtml = renderPresentationsHtml(m.presentations);
      const hideBody = Boolean(m.hideFallbackContent && presentationsHtml);
      const bodyHtml = (!hideBody && m.content)
        ? `<div class="ceo-fab-msg-body md-body">${renderMarkdown(m.content)}</div>`
        : '';
      return `<div class="${cls}">
        ${tsLabel ? `<div class="ceo-fab-msg-time">${esc(tsLabel)}</div>` : ''}
        ${imgsHtml}${bodyHtml}${presentationsHtml}
      </div>`;
    }).join('');
    const optimisticHtml = (optimisticUserText || optimisticUserImages.length > 0)
      ? `<div class="ceo-fab-msg is-user is-pending"><div class="ceo-fab-msg-time">发送中…</div>${renderInlineCeoImages(optimisticUserImages)}${optimisticUserText ? `<div class="ceo-fab-msg-body md-body">${renderMarkdown(optimisticUserText)}</div>` : ''}</div>`
      : '';
    const messagesFallback = historyLoading && recentMessages.length === 0
      ? '<div class="muted ceo-fab-empty">加载 CEO 对话中…</div>'
      : (historyError
        ? `<div class="ceo-fab-inline-error">${esc(historyError)}</div>`
        : (!optimisticHtml ? '<div class="muted ceo-fab-empty">暂无最近消息，直接输入即可与 CEO 沟通。</div>' : ''));
    return `${loadMoreHtml}${messagesInnerHtml || messagesFallback}${optimisticHtml}`;
  }

  function updateMessagesDom({ preserveScrollBottom = false } = {}) {
    if (!drawerOpen) return;
    const msgContainer = drawerEl.querySelector('.ceo-fab-messages');
    if (!msgContainer) {
      renderDrawer({ allowWhenTyping: false });
      return;
    }
    const prevHeight = msgContainer.scrollHeight;
    const prevTop = msgContainer.scrollTop;
    msgContainer.innerHTML = buildMessagesHtml();
    if (preserveScrollBottom) {
      msgContainer.scrollTop = Math.max(0, msgContainer.scrollHeight - prevHeight + prevTop);
    } else {
      msgContainer.scrollTop = msgContainer.scrollHeight;
    }
  }

  function mergeMessagesBySeq(olderList, currentList) {
    const map = new Map();
    for (const item of [...olderList, ...currentList]) {
      const key = item.seq > 0 ? `s:${item.seq}` : `t:${item.ts}:${item.role}:${item.content.slice(0, 32)}`;
      map.set(key, item);
    }
    return Array.from(map.values()).sort((a, b) => Number(a.seq || 0) - Number(b.seq || 0));
  }

  async function fetchRecentHistory({ force = false } = {}) {
    if (!apiClient?.getChatHistory) return;
    const now = Date.now();
    if (historyLoading) return;
    if (!force && now - lastHistoryFetchAt < 1800) return;
    historyLoading = true;
    historyError = '';
    const { agentKey } = resolveGlobalCeoMeta(state);
    try {
      const res = await apiClient.getChatHistory(agentKey, { limit: 25 });
      const normalized = normalizeRecentMessages(res?.messages || []);
      recentMessages = recentMessages.length > normalized.length
        ? mergeMessagesBySeq(recentMessages, normalized)
        : normalized;
      if (oldestSeq === 0 || recentMessages.length <= normalized.length) {
        hasMoreBefore = Boolean(res?.hasMoreBefore);
        oldestSeq = Number(res?.oldestSeq || recentMessages[0]?.seq || 0);
      }
      lastHistoryFetchAt = Date.now();
      if (optimisticUserText && normalized.some((m) => m.role === 'user' && m.content === optimisticUserText)) {
        optimisticUserText = '';
        optimisticUserImages = [];
      }
    } catch (err) {
      historyError = `读取 CEO 对话失败：${String(err?.message || err)}`;
    } finally {
      historyLoading = false;
      updateMessagesDom();
    }
  }

  async function fetchOlderHistory() {
    if (!apiClient?.getChatHistory || loadingOlder || !hasMoreBefore || oldestSeq <= 0) return;
    loadingOlder = true;
    updateMessagesDom({ preserveScrollBottom: true });
    const { agentKey } = resolveGlobalCeoMeta(state);
    try {
      const res = await apiClient.getChatHistory(agentKey, { limit: 25, beforeSeq: oldestSeq });
      const older = normalizeRecentMessages(res?.messages || []);
      recentMessages = mergeMessagesBySeq(older, recentMessages);
      hasMoreBefore = Boolean(res?.hasMoreBefore);
      oldestSeq = Number(res?.oldestSeq || recentMessages[0]?.seq || oldestSeq);
    } catch (err) {
      historyError = `加载更早对话失败：${String(err?.message || err)}`;
    } finally {
      loadingOlder = false;
      updateMessagesDom({ preserveScrollBottom: true });
    }
  }

  function renderDrawer({ allowWhenTyping = false } = {}) {
    if (!drawerOpen) {
      drawerEl.classList.add('hidden');
      return;
    }
    drawerEl.classList.remove('hidden');
    if (!allowWhenTyping && isTypingInDrawer(drawerEl)) return;

    const plan = lastPlan || evaluateCeoFabState({
      allTasks: state?.allTasks || [],
      globalProjects: state?.globalProjects || [],
      workspaces: state?.workspaces || [],
      authoritativeProjection: state?.authoritativeProjection || null,
      activeIntakes: state?.activeIntakes || [],
      currentViewMode: state?.viewMode || '',
      currentAgentKey: state?.agentKey || '',
      currentActivePanel: state?.activePanel || '',
      drawerOpen,
      seenResultTs,
    });

    const waitingKey = plan.waitingApprovals.map((t) => `${t.taskId}:${t.updatedAt || ''}`).join(',');
    const runningKey = plan.runningTasks.map((t) => `${t.taskId}:${t.status}:${t.updatedAt || ''}`).join(',');
    const failedKey = plan.failedTasks.map((t) => `${t.taskId}:${t.updatedAt || ''}`).join(',');
    const msgKey = recentMessages.map((m) => `${m.seq}:${m.content.length}:${m.images.length}:${m.presentations.length}`).join(',');
    const imgKey = pendingImages.map((im) => `${im.name}:${im.dataUrl.length}`).join(',');
    const renderKey = `${plan.stateId}|${plan.statusText}|${waitingKey}|${runningKey}|${failedKey}|${msgKey}|${hasMoreBefore}|${loadingOlder}|${imgKey}|${historyLoading}|${historyError}|${sendBusy}|${sendError}|${optimisticUserText}|${optimisticUserImages.length}`;
    if (renderKey === lastRenderedDrawerKey && drawerEl.children.length > 0) return;
    lastRenderedDrawerKey = renderKey;

    const approvalsHtml = plan.waitingApprovals.length > 0
      ? `<section class="ceo-fab-section ceo-fab-approvals" aria-label="待你确认事项">
          <div class="ceo-fab-section-title">待你确认 (${plan.waitingApprovals.length})</div>
          <div class="ceo-fab-approval-list">
            ${plan.waitingApprovals.map((t) => renderTaskCardHtml(t, false, { expandLatestSummary: true, allowUserAction: true })).join('')}
          </div>
        </section>`
      : '';

    const runningHtml = plan.runningTasks.length > 0
      ? `<section class="ceo-fab-section ceo-fab-running" aria-label="执行中任务">
          <div class="ceo-fab-section-title">执行中 (${plan.runningTasks.length})</div>
          <div class="ceo-fab-run-list">
            ${plan.runningTasks.map((t) => {
              const title = cleanTaskDisplayTitle(t);
              const stageLabel = t.semanticStage || t.status || '执行中';
              return `<div class="ceo-fab-run-row">
                <span class="ceo-fab-run-main">
                  ${renderRoleChipHtml(t, { fallbackRole: 'lead' })}
                  <span class="ceo-fab-run-title" title="${esc(title)}">${esc(title)}</span>
                  <span class="muted ceo-fab-run-stage">${esc(stageLabel)}</span>
                </span>
                <button type="button" class="rt-stop-btn" data-stop-task="${esc(t.taskId)}" title="停止该任务">停止</button>
              </div>`;
            }).join('')}
          </div>
        </section>`
      : '';

    const failedHtml = (plan.failedTasks.length > 0 && plan.waitingApprovals.length === 0)
      ? `<section class="ceo-fab-section ceo-fab-failed" aria-label="异常任务">
          <div class="ceo-fab-section-title">异常提醒 (${plan.failedTasks.length})</div>
          <div class="ceo-fab-run-list">
            ${plan.failedTasks.slice(0, 3).map((t) => `<div class="ceo-fab-run-row is-error">
              <span class="ceo-fab-run-main">
                ${renderRoleChipHtml(t, { fallbackRole: 'lead' })}
                <span class="ceo-fab-run-title" title="${esc(cleanTaskDisplayTitle(t))}">${esc(cleanTaskDisplayTitle(t))}</span>
              </span>
              <span class="muted ceo-fab-run-stage">${esc(t.semanticStage || '失败')}</span>
            </div>`).join('')}
          </div>
        </section>`
      : '';

    const messagesBodyHtml = buildMessagesHtml();

    const nativeFloatBtn = getClientBootstrap().capabilities.supportsGlobalFloatingWindow
      ? '<button type="button" class="subtle-btn ceo-fab-jump-btn" data-ceo-fab-native-float="1" title="打开系统全局浮窗">全局浮窗</button>'
      : '';

    drawerEl.innerHTML = `
      <div class="ceo-fab-drawer-head" data-ceo-state="${esc(plan.stateId)}">
        <span class="ceo-fab-drawer-status">
          <span class="ceo-fab-dot" aria-hidden="true"></span>
          <strong>CEO</strong>
          <span class="ceo-fab-drawer-status-text">${esc(plan.statusText)}</span>
        </span>
        <span class="ceo-fab-drawer-actions">
          ${nativeFloatBtn}
          <button type="button" class="subtle-btn ceo-fab-jump-btn" data-ceo-fab-jump="1" title="打开完整 CEO 会话">完整会话 ↗</button>
          <button type="button" class="subtle-btn ceo-fab-close-btn" data-ceo-fab-close="1" aria-label="关闭 CEO 悬浮窗">×</button>
        </span>
      </div>
      <div class="ceo-fab-drawer-body">
        ${approvalsHtml}
        ${runningHtml}
        ${failedHtml}
        <section class="ceo-fab-section ceo-fab-messages-section" aria-label="最近 CEO 对话">
          <div class="ceo-fab-section-title">最近对话</div>
          <div class="ceo-fab-messages">${messagesBodyHtml}</div>
        </section>
      </div>
      <form class="ceo-fab-composer" id="ha-ceo-fab-form">
        ${sendError ? `<div class="ceo-fab-inline-error">${esc(sendError)}</div>` : ''}
        ${pendingImages.length > 0 ? `<div class="ceo-fab-attachments" aria-label="待发送图片">${pendingImages.map((im, idx) => `<span class="ceo-fab-attach-chip"><img src="${esc(im.dataUrl)}" alt="${esc(im.name || 'image')}" /><button type="button" class="ceo-fab-attach-del" data-ceo-fab-del-img="${idx}" aria-label="移除图片">×</button></span>`).join('')}</div>` : ''}
        <input type="file" id="ha-ceo-fab-file-input" accept="image/*" multiple hidden />
        <div class="ceo-fab-composer-row">
          <button type="button" class="subtle-btn ceo-fab-attach-btn" id="ha-ceo-fab-attach-btn" title="添加图片发给 CEO" aria-label="添加图片"${sendBusy ? ' disabled' : ''}>+</button>
          <textarea id="ha-ceo-fab-input" class="ceo-fab-input" rows="2" placeholder="直接和 CEO 对话或发图...（Enter 发送）"${sendBusy ? ' disabled' : ''}>${esc(draftText)}</textarea>
          <button type="submit" class="send-btn ceo-fab-send-btn"${sendBusy ? ' disabled' : ''}>${sendBusy ? '发送中' : '发送'}</button>
        </div>
      </form>
    `;

    const msgScroll = drawerEl.querySelector('.ceo-fab-messages');
    if (msgScroll) msgScroll.scrollTop = msgScroll.scrollHeight;
  }

  function sync() {
    const plan = evaluateCeoFabState({
      allTasks: state?.allTasks || [],
      globalProjects: state?.globalProjects || [],
      workspaces: state?.workspaces || [],
      authoritativeProjection: state?.authoritativeProjection || null,
      activeIntakes: state?.activeIntakes || [],
      currentViewMode: state?.viewMode || '',
      currentAgentKey: state?.agentKey || '',
      currentActivePanel: state?.activePanel || '',
      drawerOpen,
      seenResultTs,
    });
    lastPlan = plan;

    // When the user is already inside the full CEO session view, treat results as seen automatically.
    const viewingFullCeo = state?.viewMode === 'agent' && state?.agentKey === 'global:ceo' && !state?.activePanel;
    if (viewingFullCeo && plan.latestResultMs > seenResultTs) {
      markSeen(plan.latestResultMs);
    }

    rootEl.classList.toggle('is-hidden', plan.shouldHideFab);
    fabBtn.setAttribute('data-ceo-state', plan.stateId);
    fabBtn.setAttribute('data-ceo-motion', plan.visualState.motion);
    fabBtn.setAttribute('aria-expanded', drawerOpen ? 'true' : 'false');
    const titleParts = [plan.statusText];
    if (plan.latestHeadline) titleParts.push(plan.latestHeadline);
    const ariaTitle = titleParts.join(' · ');
    fabBtn.setAttribute('title', ariaTitle);
    fabBtn.setAttribute('aria-label', ariaTitle);

    if (badgeEl) {
      if (plan.badgeCount > 0) {
        badgeEl.textContent = plan.badgeCount > 9 ? '9+' : String(plan.badgeCount);
        badgeEl.classList.remove('hidden');
      } else {
        badgeEl.textContent = '';
        badgeEl.classList.add('hidden');
      }
    }

    applyPosition(savedPos);
    if (getClientBootstrap().capabilities.supportsGlobalFloatingWindow) {
      const endpoint = getDaemonBaseUrl();
      const authToken = getDaemonToken() || '';
      const syncKey = `${plan.stateId}|${plan.badgeCount}|${plan.statusText}|${plan.latestHeadline}|${endpoint}|${authToken ? '1' : '0'}`;
      if (syncKey !== lastNativeSyncKey) {
        lastNativeSyncKey = syncKey;
        syncNativeCeoFloatingState({
          stateId: plan.stateId,
          motion: plan.visualState.motion,
          colorToken: plan.visualState.colorToken,
          badgeCount: plan.badgeCount,
          statusText: plan.statusText,
          headline: plan.latestHeadline,
          endpoint,
          authToken,
        });
      }
    }
    if (drawerOpen) {
      renderDrawer({ allowWhenTyping: false });
      void fetchRecentHistory({ force: false });
    }
  }

  function open() {
    drawerOpen = true;
    markSeen(lastPlan?.latestResultMs || 0);
    lastRenderedDrawerKey = '';
    sync();
    renderDrawer({ allowWhenTyping: true });
    void fetchRecentHistory({ force: true });
    const ta = drawerEl.querySelector('#ha-ceo-fab-input');
    if (ta) ta.focus();
  }

  function close() {
    if (!drawerOpen) return;
    drawerOpen = false;
    lastRenderedDrawerKey = '';
    drawerEl.classList.add('hidden');
    sync();
  }

  // Pointer drag vs tap discrimination (supports both mouse and touch).
  let dragState = null;
  fabBtn.addEventListener('pointerdown', (e) => {
    if (e.button !== undefined && e.button !== 0 && e.pointerType === 'mouse') return;
    const rect = fabBtn.getBoundingClientRect();
    dragState = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      originX: rect.left,
      originY: rect.top,
      moved: false,
    };
    fabBtn.setPointerCapture?.(e.pointerId);
  });

  fabBtn.addEventListener('pointermove', (e) => {
    if (!dragState || e.pointerId !== dragState.pointerId) return;
    const dx = e.clientX - dragState.startX;
    const dy = e.clientY - dragState.startY;
    if (!dragState.moved && Math.hypot(dx, dy) > DRAG_THRESHOLD_PX) {
      dragState.moved = true;
      fabBtn.classList.add('is-dragging');
    }
    if (dragState.moved) {
      savedPos = applyPosition({ x: dragState.originX + dx, y: dragState.originY + dy });
    }
  });

  const endDrag = (e) => {
    if (!dragState || e.pointerId !== dragState.pointerId) return;
    const wasMoved = dragState.moved;
    dragState = null;
    fabBtn.classList.remove('is-dragging');
    if (wasMoved && savedPos) {
      const vw = typeof window !== 'undefined' ? window.innerWidth : 1280;
      const snapLeft = (savedPos.x + FAB_SIZE / 2) < vw / 2;
      const snappedX = snapLeft ? FAB_EDGE_MARGIN : Math.max(FAB_EDGE_MARGIN, vw - FAB_SIZE - FAB_EDGE_MARGIN);
      savedPos = applyPosition({ x: snappedX, y: savedPos.y });
      writeStorage(POS_STORAGE_KEY, JSON.stringify(savedPos));
    } else if (!wasMoved) {
      if (drawerOpen) close();
      else open();
    }
  };
  fabBtn.addEventListener('pointerup', endDrag);
  fabBtn.addEventListener('pointercancel', endDrag);
  fabBtn.addEventListener('click', (e) => {
    if (e.detail === 0) {
      if (drawerOpen) close();
      else open();
    }
  });

  drawerEl.addEventListener('click', (e) => {
    if (e.target.closest('[data-ceo-fab-close]')) {
      close();
      return;
    }
    const delImgBtn = e.target.closest('[data-ceo-fab-del-img]');
    if (delImgBtn) {
      const idx = Number(delImgBtn.getAttribute('data-ceo-fab-del-img'));
      if (Number.isInteger(idx) && idx >= 0 && idx < pendingImages.length) {
        pendingImages = pendingImages.filter((_, i) => i !== idx);
        lastRenderedDrawerKey = '';
        renderDrawer({ allowWhenTyping: true });
      }
      return;
    }
    if (e.target.closest('[data-ceo-fab-load-older]')) {
      void fetchOlderHistory();
      return;
    }
    if (e.target.closest('#ha-ceo-fab-attach-btn')) {
      drawerEl.querySelector('#ha-ceo-fab-file-input')?.click?.();
      return;
    }
    if (e.target.closest('[data-ceo-fab-native-float]')) {
      toggleNativeGlobalFloatingWindow(true);
      return;
    }
    if (e.target.closest('[data-ceo-fab-jump]')) {
      close();
      if (typeof onJumpToCeoSession === 'function') onJumpToCeoSession();
    }
  });

  function enqueueImageFiles(fileList) {
    const files = Array.from(fileList || []).slice(0, 4);
    for (const file of files) {
      if (!file?.type || !file.type.startsWith('image/')) continue;
      const reader = new FileReader();
      reader.onload = () => {
        const dataUrl = typeof reader.result === 'string' ? reader.result : '';
        if (!dataUrl) return;
        const att = buildPendingImageAttachment(file, dataUrl);
        pendingImages = [...pendingImages.slice(-3), att];
        lastRenderedDrawerKey = '';
        if (drawerOpen) renderDrawer({ allowWhenTyping: true });
      };
      reader.readAsDataURL(file);
    }
  }

  drawerEl.addEventListener('change', (e) => {
    const fileInput = e.target?.closest?.('#ha-ceo-fab-file-input');
    if (!fileInput || !fileInput.files?.length) return;
    enqueueImageFiles(fileInput.files);
    fileInput.value = '';
  });

  drawerEl.addEventListener('paste', (e) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    const files = [];
    for (const item of Array.from(items)) {
      if (item.kind === 'file' && item.type.startsWith('image/')) {
        const f = item.getAsFile?.();
        if (f) files.push(f);
      }
    }
    if (files.length > 0) {
      enqueueImageFiles(files);
    }
  });

  drawerEl.addEventListener('input', (e) => {
    if (e.target?.id === 'ha-ceo-fab-input') {
      draftText = e.target.value;
    }
  });

  drawerEl.addEventListener('keydown', (e) => {
    if (e.target?.id === 'ha-ceo-fab-input' && e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      drawerEl.querySelector('#ha-ceo-fab-form')?.requestSubmit?.();
    }
  });

  drawerEl.addEventListener('submit', async (e) => {
    const form = e.target?.closest?.('#ha-ceo-fab-form');
    if (!form) return;
    e.preventDefault();
    const inputEl = form.querySelector('#ha-ceo-fab-input');
    const text = String(inputEl?.value || '').trim();
    const imagesToSend = pendingImages.filter((im) => im && typeof im.dataUrl === 'string' && im.dataUrl.length > 0);
    if ((!text && imagesToSend.length === 0) || sendBusy) return;
    const effectiveInput = text || (imagesToSend.length === 1 ? '请查看我发送的图片。' : `请查看我发送的 ${imagesToSend.length} 张图片。`);
    const prevImages = pendingImages;
    sendBusy = true;
    sendError = '';
    optimisticUserText = effectiveInput;
    optimisticUserImages = imagesToSend;
    draftText = '';
    pendingImages = [];
    lastRenderedDrawerKey = '';
    renderDrawer({ allowWhenTyping: true });
    const { agentKey } = resolveGlobalCeoMeta(state);
    try {
      await apiClient.sendChat({ input: effectiveInput, agentKey, mode: 'queue', images: imagesToSend });
      sendBusy = false;
      lastRenderedDrawerKey = '';
      renderDrawer({ allowWhenTyping: true });
      if (typeof refreshAll === 'function') await refreshAll({ includeBackgroundShards: false });
      await fetchRecentHistory({ force: true });
    } catch (err) {
      sendBusy = false;
      optimisticUserText = '';
      optimisticUserImages = [];
      draftText = text;
      pendingImages = prevImages;
      sendError = `发送失败：${String(err?.message || err)}`;
      lastRenderedDrawerKey = '';
      renderDrawer({ allowWhenTyping: true });
    }
  });

  if (typeof window !== 'undefined') {
    window.addEventListener('resize', () => {
      applyPosition(savedPos);
    }, { passive: true });
    window.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && drawerOpen) {
        close();
      }
    });
  }

  sync();
  return {
    sync,
    open,
    close,
    isOpen: () => drawerOpen,
  };
}
