/**
 * Views layer: sole owner of chat feed and individual message presentation.
 * Exports renderChat, renderMessageHtml, and internal system message classification.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection } from '../../state/store.js';
import { commitUiStateDelta } from '../../operators/ui-state-dag.js';
import {
  isActiveRunningStatus,
  isDesignMemberTask,
  isMemoryBackgroundTask,
  isHumanApprovalRequired,
  isLiveSessionStatus,
} from '../../operators/status-selector.js';
import { esc, formatOwnerLabel, renderRoleChipHtml } from '../../operators/task-tree.js';
import { formatElapsed, renderMarkdown } from '../../operators/checkpoint-view.js';
import {
  formatLastActivityText,
  renderLastActivityIsoSpanHtml,
  resolveOwnTaskLastActivityAt,
} from '../../operators/task-activity.js';
import { captureFoldState, restoreFoldState } from '../../operators/fold-state.js';
import { captureScrollState, restoreScrollState } from '../../operators/scroll-preserve.js';
import { createStickyScrollController } from '../../operators/chat-scroll.js';
import { deferIfEditing } from '../../operators/render-guard.js';
import {
  isTaskActiveRun,
  isTaskQueued,
  isTaskRuntimeBusy,
  isTaskCreated,
  isTaskSucceeded,
  isDesignRunning,
  isDesignWaitingHuman,
  resolveDesignStatusDisplay,
  resolveJournalStreamState,
  resolveLiveStreamBubbleMeta,
  resolveTaskTimelineBannerMeta,
  SESSION_HISTORY_WINDOW_POLICY,
  sortTimelineItems,
  formatTimelineTimestamp,
  filterTimelineMessages,
} from '../../operators/op-table.js';
import {
  captureNavGuard,
  isNavGuardCurrent,
  resolveImplicitSessionFocus,
  resolveLiveZoneDefaultOpen,
  resolveSessionSurface,
  resolveSessionScrollIntent,
  SESSION_SUMMARY_ANCHOR_SELECTORS,
  SESSION_SUMMARY_ANCHOR_WAIT_MS,
} from '../../operators/ui-route-table.js';

let _sessionScrollCtrl = null;
function getSessionScrollController() {
  if (!_sessionScrollCtrl) {
    _sessionScrollCtrl = createStickyScrollController({
      getTarget: () => document.getElementById('session-scroll'),
      getStick: () => state.sessionStickToBottom,
      setStick: (v) => { state.sessionStickToBottom = v; },
    });
  }
  return _sessionScrollCtrl;
}
import {
  resolveToolDisplay,
  formatParsedShellPayload,
  renderToolDiffHtml,
  renderToolReadPreviewHtml,
  formatModelTimingSummary,
  renderToolTimingBadgesHtml,
} from '../../operators/shell-tool.js';
import { renderTaskCardHtml } from '../../components/task-card.js';
import {
  buildTaskResultCacheKey,
  extractFullTaskResultText,
  hasBackendTruncatedSuffix,
} from '../../operators/task-result-expand-chips.js';
import { renderLiveDelegatedFeedHtml } from '../../components/live-delegated-feed.js';
import { renderNavBreadcrumbBar } from './task-header.js';
import {
  captureWaitingInputFocus,
  restoreWaitingInputFocus,
  renderComposerQueueBar,
  renderComposerTargetRef,
} from './composer-bar.js';
import {
  classifyTaskDispatchSource,
  parseIncomingAgentMessage,
  renderEventCardHtml,
  resolveMessageChannelMeta,
  collectUserFacingScopedTasks,
} from './task-header.js';

const INTERNAL_AGENT_SYSTEM_PREFIXES = [
  '[启动自检',
  '[内置定时器唤醒',
  '[框架巡检',
  '[任务状态异常通知',
  '[子任务回执回收 · 自动唤醒',
  '[下游请示已路由至',
];

export function stripZeroWidth(text) {
  return String(text || '').replace(/[\u200B-\u200D\u2060\uFEFF]/g, '');
}

export function isBlankVisualMessage(m) {
  if (!m || !m.data) return true;
  if (m.data.eventCard && typeof m.data.eventCard === 'object') return false;
  if (Array.isArray(m.data.images) && m.data.images.length > 0) return false;
  const role = m.data.role || 'system';
  if (role === 'assistant' || role === 'user') {
    return !stripZeroWidth(m.data.content).trim();
  }
  return false;
}

export function isInternalAgentSystemMessage(m) {
  if (!m || m.data?.role !== 'system') return false;
  if (m.data?.eventCard) return false;
  if (m.data?.audience === 'agent') return true;
  const content = String(m.data?.content || '').trim();
  return INTERNAL_AGENT_SYSTEM_PREFIXES.some((prefix) => content.startsWith(prefix));
}

const INTAKE_STAGE_META_TABLE = Object.freeze({
  accepted: Object.freeze({ label: '已接收 · 等待处理', cls: 'is-accepted' }),
  routing: Object.freeze({ label: '正在解析并路由', cls: 'is-routing' }),
  retrying: Object.freeze({ label: '请求重试中', cls: 'is-retrying' }),
});

function renderActiveIntakeCardHtml(intake) {
  const stageKey = String(intake?.stage || 'routing').trim().toLowerCase();
  const meta = INTAKE_STAGE_META_TABLE[stageKey] || { label: stageKey || '处理中', cls: 'is-routing' };
  const attempt = Number(intake?.attempt || 0);
  const attemptBadge = attempt > 1 || stageKey === 'retrying'
    ? `<span class="live-intake-attempt">第 ${attempt || 1} 次尝试</span>`
    : '';
  const ts = intake?.createdAt || intake?.updatedAt || '';
  const timerHtml = ts
    ? `<span class="live-timer" data-started-at="${esc(ts)}">${formatElapsed(ts)}</span>`
    : '';
  const rawText = String(intake?.text || '').replace(/\s+/g, ' ').trim();
  const previewText = rawText.length > 120 ? `${rawText.slice(0, 120)}…` : rawText;
  const errHtml = intake?.error
    ? `<div class="live-intake-error">${esc(String(intake.error))}</div>`
    : '';
  const reqId = String(intake?.requestId || '').trim();
  const stopBtnHtml = reqId
    ? `<button type="button" class="btn-danger-sm live-intake-stop-btn" data-stop-intake-id="${esc(reqId)}" title="停止本次接入处理">■ 停止</button>`
    : '';
  return `<div class="live-intake-card ${esc(meta.cls)}" data-intake-id="${esc(reqId)}" data-intake-stage="${esc(stageKey)}">
    <div class="live-intake-head">
      <span class="live-intake-head-left">
        <span class="pulse-dot"></span>
        <span class="live-intake-stage-pill">${esc(meta.label)}</span>
        ${attemptBadge}
      </span>
      <span class="live-intake-head-right">
        ${timerHtml}
        ${stopBtnHtml}
      </span>
    </div>
    ${previewText ? `<div class="live-intake-text">${esc(previewText)}</div>` : ''}
    ${errHtml}
  </div>`;
}

function renderMessageImagesHtml(images) {
  const msgImages = Array.isArray(images) ? images : [];
  if (msgImages.length === 0) return '';
  return `<div class="msg-images">${msgImages.map((img) => `<button type="button" class="msg-image-btn" title="点击查看大图"><img class="msg-image-thumb" src="${esc(img.dataUrl || '')}" alt="${esc(img.name || 'image')}" /></button>`).join('')}</div>`;
}

function buildHistoryDeliveryPreview(content, maxLen = 400) {
  const text = String(content || '').trim();
  if (text.length <= maxLen) return text;
  const slice = text.slice(0, maxLen);
  const breakIdx = Math.max(slice.lastIndexOf('\n'), slice.lastIndexOf('。'), slice.lastIndexOf(' '));
  const cut = breakIdx >= 240 ? slice.slice(0, breakIdx + 1) : slice;
  return `${cut.trimEnd()}…`;
}

const CONCLUSION_OUTCOME_META = Object.freeze({
  succeeded: Object.freeze({ icon: '✓', label: '任务已完成 · 正式结案', footer: '— ✓ 本轮任务已正式结案 —', cls: 'is-succeeded' }),
  failed: Object.freeze({ icon: '✕', label: '任务执行失败 · 已结束', footer: '— ✕ 本轮任务因异常结束 —', cls: 'is-failed' }),
  blocked: Object.freeze({ icon: '⚠', label: '任务受阻 · 等待处理', footer: '— ⚠ 本轮任务当前受阻 —', cls: 'is-blocked' }),
  stopped: Object.freeze({ icon: '■', label: '任务已停止 · 已结束', footer: '— ■ 本轮任务已停止 —', cls: 'is-stopped' }),
});

const DELIVERY_OUTCOME_LABELS = Object.freeze({
  verified_delivered: '已验收交付',
  investigated_only: '只读调研完成',
  plan_proposed: '方案已提交',
  executed_pending_review: '待审查',
  handed_off: '已移交',
  rejected: '已驳回',
});

function renderTaskConclusionCard(m, linkedTask, bodyHtml) {
  const tid = m.data?.taskId || linkedTask?.taskId || '';
  const outcomeRaw = String(
    m.data?.taskOutcome
    || linkedTask?.status
    || 'succeeded',
  ).toLowerCase();
  const outcomeMeta = CONCLUSION_OUTCOME_META[outcomeRaw] || CONCLUSION_OUTCOME_META.succeeded;
  const title = m.data?.taskTitle || linkedTask?.title || '任务结案';
  const deliveryRaw = String(m.data?.deliveryOutcome || linkedTask?.deliveryOutcome || '').trim();
  const deliveryLabel = deliveryRaw ? (DELIVERY_OUTCOME_LABELS[deliveryRaw] || '') : '';
  const summaryRaw = String(m.data?.conclusionSummary || '').trim();
  const contentTrimmed = String(m.data?.content || '').trim();
  const showSummaryStrip = Boolean(summaryRaw) && summaryRaw !== contentTrimmed;
  const steps = Array.isArray(m.data?.delegatedSteps) ? m.data.delegatedSteps : [];
  const lineageHtml = steps.length > 0
    ? `<div class="task-conclusion-lineage">
        <span class="task-conclusion-lineage-label">协作执行</span>
        <div class="task-conclusion-lineage-list">
          ${steps.map((s) => {
            const st = String(s?.outcome || s?.status || '').toLowerCase();
            const icon = st === 'succeeded' || st === 'verified_delivered' ? '✓' : (st === 'failed' || st === 'rejected' ? '✕' : (st === 'stopped' ? '■' : '●'));
            const stCls = st === 'succeeded' || st === 'verified_delivered' ? 'is-ok' : (st === 'failed' || st === 'rejected' ? 'is-fail' : 'is-other');
            const roleLabel = s?.role ? `[${esc(s.role)}] ` : '';
            const stepTitle = s?.title || s?.taskId || '';
            return `<span class="task-conclusion-step-chip ${stCls}" title="${esc(s?.summary || stepTitle)}"><span>${icon}</span><span>${roleLabel}${esc(stepTitle)}</span></span>`;
          }).join('')}
        </div>
      </div>`
    : '';
  const summaryStripHtml = showSummaryStrip
    ? `<div class="task-conclusion-summary-strip"><span class="task-conclusion-summary-label">结论摘要</span><span class="task-conclusion-summary-text">${esc(summaryRaw)}</span></div>`
    : '';
  const detailBtnHtml = tid
    ? `<button type="button" class="subtle-btn task-conclusion-detail-btn" data-open-task-detail="${esc(tid)}">查看任务详情</button>`
    : '';
  return {
    extraClass: ` msg-task-conclusion ${outcomeMeta.cls}`,
    innerHtml: `
      <div class="task-conclusion-banner">
        <div class="task-conclusion-banner-left">
          <span class="task-conclusion-stamp">${outcomeMeta.icon} ${esc(outcomeMeta.label)}</span>
          <span class="task-conclusion-title" title="${esc(title)}">${esc(title)}</span>
          ${deliveryLabel ? `<span class="task-conclusion-delivery-pill">${esc(deliveryLabel)}</span>` : ''}
        </div>
        ${detailBtnHtml}
      </div>
      ${lineageHtml}
      ${summaryStripHtml}
      ${bodyHtml}
      <div class="task-conclusion-footer">${esc(outcomeMeta.footer)}</div>
    `,
  };
}

export function renderMessageHtml(m, { isLatestAssistant = true } = {}) {
  const role = m.data?.role || 'system';
  const content = m.data?.content || '';
  const seq = m.seq;
  const taskAttr = m.data?.taskId ? ` data-task-id="${esc(m.data.taskId)}"` : '';
  const userSeq = role === 'user' && typeof seq === 'number'
    ? seq
    : (typeof m.data?.userMsgSeq === 'number' ? m.data.userMsgSeq : null);
  const seqAttr = typeof seq === 'number' ? ` data-msg-seq="${seq}"` : '';
  const userSeqAttr = userSeq !== null ? ` data-user-seq="${userSeq}"` : '';
  const reqIdAttr = typeof m.data?.requestId === 'string' && m.data.requestId
    ? ` data-request-id="${esc(m.data.requestId)}"`
    : '';
  const isBoundMsg = Boolean(
    state.debugLocked && (
      (state.selectedRequestId && m.data?.requestId === state.selectedRequestId) ||
      (state.selectedUserSeq !== null && userSeq === state.selectedUserSeq) ||
      (state.selectedTaskId && !state.selectedUserSeq && m.data?.taskId === state.selectedTaskId)
    ),
  );
  const focusClass = isBoundMsg ? ' selected-focus' : '';
  if (m.data?.eventCard && typeof m.data.eventCard === 'object') {
    return renderEventCardHtml(m, focusClass, `${taskAttr}${seqAttr}${userSeqAttr}${reqIdAttr}`);
  }
  if (m.data?.isSessionBoundary || m.kind === 'chat.session_new') {
    const label = m.data?.sessionTitle || m.data?.sessionId || '新会话';
    const rawTs = m.ts || '';
    const d = rawTs ? new Date(rawTs) : null;
    const tsStr = (d && !Number.isNaN(d.getTime()))
      ? `${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
      : '';
    return `<div class="msg-session-divider${focusClass}"${seqAttr}><span class="msg-session-divider-line"></span><span class="msg-session-divider-pill">✦ 新会话 · ${esc(label)}${tsStr ? ` · ${esc(tsStr)}` : ''}</span><span class="msg-session-divider-line"></span></div>`;
  }
  if (m.data?.isCompactionSummary || m.kind === 'chat.compact') {
    const compactedCount = Number(m.data?.compactedCount || 0);
    const focus = String(m.data?.focus || '').trim();
    return `<div class="msg assistant msg-compaction-card msg-side-left${focusClass}"${seqAttr}>
      <div class="msg-channel-bar is-left">
        <span class="msg-channel-pill is-self">记忆已压缩 · 已合并 ${compactedCount} 条对话</span>
        ${focus ? `<span class="msg-channel-sub">聚焦：${esc(focus)}</span>` : ''}
      </div>
      <div class="md-body">${renderMarkdown(content)}</div>
    </div>`;
  }
  const incoming = parseIncomingAgentMessage(content);
  if (incoming && incoming.meta) {
    const { meta, subject, body } = incoming;
    const liveCount = meta.projId
      ? (state.allTasks || []).filter((t) => t.projectId === meta.projId && !isDesignMemberTask(t) && isActiveRunningStatus(t.status)).length
      : 0;
    const isRunning = liveCount > 0;
    const targetKey = meta.explicitAgentKey || meta.agentKey || '';
    const jumpAttrs = targetKey
      ? ` data-select-agent="${esc(targetKey)}" data-proj-id="${esc(meta.projId)}" data-scope-type="${esc(meta.scopeType || 'workspace')}" data-nav-push="1"`
      : '';
    const cleanWs = String(meta.wsName || '').replace(/\s*项目$/, '');
    const liveBadgeHtml = isRunning
      ? `<button type="button" class="msg-source-live is-running"${jumpAttrs} title="点击跳转到 ${esc(cleanWs)} 显式 Agent 查看推进进度"><span class="pulse-dot"></span><span>推进中 · ${liveCount} ›</span></button>`
      : `<button type="button" class="msg-source-live is-idle"${jumpAttrs} title="点击跳转到 ${esc(cleanWs)} 显式 Agent"><span>空闲 ›</span></button>`;
    const copyBtnHtml = typeof seq === 'number'
      ? `<button type="button" class="subtle-btn msg-source-copy" data-copy-seq="${seq}">复制</button>`
      : '';
    const progressRail = isRunning ? '<div class="msg-source-progress-rail" aria-hidden="true"><div class="msg-source-progress-bar"></div></div>' : '';
    const rawIncomingTs = m.ts || m.data?.createdAt || '';
    const incDate = rawIncomingTs ? new Date(rawIncomingTs) : null;
    const incTimeHtml = (incDate && !Number.isNaN(incDate.getTime()))
      ? `<span class="msg-channel-time" title="${esc(rawIncomingTs)}">${String(incDate.getMonth() + 1).padStart(2, '0')}-${String(incDate.getDate()).padStart(2, '0')} ${String(incDate.getHours()).padStart(2, '0')}:${String(incDate.getMinutes()).padStart(2, '0')}</span>`
      : '';
    return `<div class="msg ${esc(role)} formal-report from-agent-msg msg-side-right${isRunning ? ' is-source-running' : ''}${focusClass}"${taskAttr}${seqAttr}${userSeqAttr}${reqIdAttr}><div class="msg-source-bar"><div class="msg-source-left"><span class="msg-channel-pill">Agent 通讯</span><button type="button" class="msg-source-origin"${jumpAttrs} title="点击跳转到 ${esc(cleanWs)} 显式 Agent"><span class="msg-source-ws">${esc(cleanWs)}</span><span class="msg-source-sep">/</span><span class="msg-source-agent">${esc(meta.agentName)}</span></button>${subject ? `<span class="msg-source-subject" title="${esc(subject)}">${esc(subject)}</span>` : ''}${incTimeHtml}</div><div class="msg-source-right">${liveBadgeHtml}${copyBtnHtml}</div></div>${progressRail}<div class="msg-source-body md-body">${renderMarkdown(body || content)}</div></div>`;
  }
  const canAct = (role === 'user' || role === 'assistant') && typeof seq === 'number';
  const actionsHtml = canAct
    ? `<div class="msg-actions">
        <button type="button" class="subtle-btn" data-copy-seq="${seq}">复制</button>
        <button type="button" class="subtle-btn" data-fork-seq="${seq}">分叉</button>
        ${role === 'user' ? `<button type="button" class="subtle-btn" data-rerun-seq="${seq}">重跑</button>` : ''}
        <button type="button" class="subtle-btn" data-remove-seq="${seq}">移除</button>
      </div>`
    : '';
  const isTaskConclusion = Boolean(m.data?.isTaskConclusion);
  const conclusionAttr = isTaskConclusion && m.data?.taskId ? ` data-conclusion-task="${esc(m.data.taskId)}"` : '';
  const linkedTask = isTaskConclusion && m.data?.taskId
    ? ((state.tasks || []).find((t) => t.taskId === m.data.taskId) || (state.allTasks || []).find((t) => t.taskId === m.data.taskId) || null)
    : null;
  const conclusionBadge = '';
  const imagesHtml = renderMessageImagesHtml(m.data?.images);
  const isFormalReport = role === 'system' && (
    isTaskConclusion
    || content.startsWith('[跨项目 Ticket 结案回执')
    || content.startsWith('[任务结论')
    || (content.length > 180 && content.includes('\n'))
  );
  const formalClass = isFormalReport ? ' formal-report' : '';
  const chMeta = resolveMessageChannelMeta(m, role);
  const sideClass = chMeta.side === 'right' ? ' msg-side-right' : ' msg-side-left';
  const rawTs = m.ts || m.data?.createdAt || m.data?.timestamp || '';
  const tsDate = rawTs ? new Date(rawTs) : null;
  const formattedTs = (tsDate && !Number.isNaN(tsDate.getTime()))
    ? `${String(tsDate.getMonth() + 1).padStart(2, '0')}-${String(tsDate.getDate()).padStart(2, '0')} ${String(tsDate.getHours()).padStart(2, '0')}:${String(tsDate.getMinutes()).padStart(2, '0')}:${String(tsDate.getSeconds()).padStart(2, '0')}`
    : '';
  const tsPrefix = chMeta.side === 'right' ? '请求' : '响应';
  const tsHtml = formattedTs
    ? `<span class="msg-channel-time" title="${esc(rawTs)}">${tsPrefix} ${esc(formattedTs)}</span>`
    : '';
  const channelHeaderHtml = (role === 'user' || role === 'assistant' || isFormalReport)
    ? `<div class="msg-channel-bar ${chMeta.side === 'right' ? 'is-right' : 'is-left'}">
        <span class="msg-channel-pill${chMeta.side === 'left' ? ' is-self' : ''}${chMeta.isBugCenter ? ' is-bug-center' : ''}">${esc(chMeta.side === 'left' ? chMeta.actor : chMeta.channel)}</span>
        ${chMeta.side === 'left' ? `<span class="msg-channel-sub">${esc(chMeta.channel)}</span>` : ''}
        ${tsHtml}
      </div>`
    : '';
  const isCollapsedHistory = role === 'assistant' && !isLatestAssistant && content.length > 1800;
  const histFoldKey = `histmsg:${typeof seq === 'number' ? seq : `${m.ts || ''}:${content.length}`}`;
  const bodyHtml = isCollapsedHistory
    ? `<div class="msg-history-preview md-body">${renderMarkdown(buildHistoryDeliveryPreview(content, 400))}</div>
       <details class="msg-history-fold" data-fold-key="${esc(histFoldKey)}">
         <summary class="msg-history-toggle">展开完整历史交付（${content.length.toLocaleString()} 字）</summary>
         <div class="msg-history-full md-body">${renderMarkdown(content)}</div>
       </details>`
    : `<div class="md-body">${renderMarkdown(content)}</div>`;
  const conclusionCard = isTaskConclusion ? renderTaskConclusionCard(m, linkedTask, bodyHtml) : null;
  const contentBlockHtml = conclusionCard ? conclusionCard.innerHtml : bodyHtml;
  const conclusionClass = conclusionCard ? conclusionCard.extraClass : '';
  return `<div class="msg ${esc(role)}${formalClass}${conclusionClass}${sideClass}${focusClass}"${taskAttr}${conclusionAttr}${seqAttr}${userSeqAttr}${reqIdAttr}>${channelHeaderHtml}${conclusionBadge}${imagesHtml}${contentBlockHtml}${actionsHtml}</div>`;
}

const fullDirectiveCache = new Map();
const expandedDirectiveTasks = new Set();
const fullResultCache = new Map();
const expandedResultKeys = new Set();
const loadingResultKeys = new Set();
const resultErrorByKey = new Map();
const resultExpandState = {
  fullCache: fullResultCache,
  expandedKeys: expandedResultKeys,
  loadingKeys: loadingResultKeys,
  errorByKey: resultErrorByKey,
};

function bindLiveStreamScroll(listEl, tid) {
  if (!listEl || listEl.dataset.scrollBound === '1') return;
  listEl.dataset.scrollBound = '1';
  if (!state.liveStreamScrollByTask) state.liveStreamScrollByTask = new Map();
  listEl.addEventListener('scroll', () => {
    const nearBot = (listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight) < 36;
    state.liveStreamScrollByTask.set(tid, { top: listEl.scrollTop, nearBottom: nearBot });
  }, { passive: true });
}

export async function refreshFocusedTaskJournalStream(targetTaskIds = null) {
  const container = document.getElementById('focused-task-journal-stream');
  const targetTid = container?.getAttribute('data-journal-task');
  if (!container || !targetTid) return;
  if (Array.isArray(targetTaskIds) && targetTaskIds.length > 0 && !targetTaskIds.includes(targetTid)) {
    return;
  }
  const guard = captureNavGuard(state);
  try {
    const res = await apiClient.getTaskJournal(targetTid);
    if (res?.aborted || !isNavGuardCurrent(state, guard, { checkAgent: true })) return;
    const curContainer = document.getElementById('focused-task-journal-stream');
    if (!curContainer || curContainer.getAttribute('data-journal-task') !== targetTid) return;
    const taskObj = (state.tasks || []).find((t) => t?.taskId === targetTid)
      || (state.allTasks || []).find((t) => t?.taskId === targetTid)
      || { taskId: targetTid };
    const entries = Array.isArray(res?.entries) ? res.entries : [];
    if (!state.liveStreamOpenFolds) state.liveStreamOpenFolds = new Set();
    if (!state.liveStreamScrollByTask) state.liveStreamScrollByTask = new Map();
    if (!state.focusedJournalHtmlByTask) state.focusedJournalHtmlByTask = new Map();
    const openFolds = state.liveStreamOpenFolds;
    const { rowsHtml, metaText, metaHtml, streamState } = buildTaskJournalStreamView(taskObj, entries);
    const existingList = curContainer.querySelector('.live-stream-list');
    const existingMeta = curContainer.querySelector('.live-stream-meta');
    if (
      existingList
      && curContainer.dataset.lastRowsHtml === rowsHtml
      && curContainer.dataset.lastStreamState === streamState.key
    ) {
      if (existingMeta && curContainer.dataset.lastMetaHtml !== metaHtml) {
        existingMeta.innerHTML = metaHtml;
        curContainer.dataset.lastMetaHtml = metaHtml;
      }
      bindLiveStreamScroll(existingList, targetTid);
      return;
    }
    const savedScroll = state.liveStreamScrollByTask.get(targetTid);
    const prevScrollTop = existingList && existingList.scrollTop > 0
      ? existingList.scrollTop
      : (savedScroll ? savedScroll.top : 0);
    const wasNearBottom = existingList && existingList.scrollHeight > existingList.clientHeight
      ? (existingList.scrollHeight - existingList.scrollTop - existingList.clientHeight) < 36
      : (savedScroll ? savedScroll.nearBottom : true);
    const streamTitleHtml = streamState.showPulse
      ? `<span class="pulse-dot"></span><span>${esc(streamState.sessionTitle)}</span>`
      : `<span>${esc(streamState.sessionTitle)}</span>`;
    const nextStreamInner = `
        <summary class="live-stream-head">
          <span class="live-stream-title"><span class="live-fold-chevron" aria-hidden="true"></span>${streamTitleHtml}</span>
          <span class="muted live-stream-meta">${metaHtml}</span>
          <span class="live-stream-fold-hint" aria-hidden="true"></span>
        </summary>
        <div class="live-stream-list">${rowsHtml}</div>
      `;
    state.focusedJournalHtmlByTask.set(targetTid, { streamKey: streamState.key, html: nextStreamInner });
    curContainer.dataset.lastRowsHtml = rowsHtml;
    curContainer.dataset.lastMetaHtml = metaHtml;
    curContainer.dataset.lastStreamState = streamState.key;
    curContainer.setAttribute('data-stream-state', streamState.key);
    const prevStreamFolds = captureFoldState(curContainer);
    curContainer.innerHTML = nextStreamInner;
    restoreFoldState(curContainer, prevStreamFolds);
    const newList = curContainer.querySelector('.live-stream-list');
    if (newList) {
      bindLiveStreamScroll(newList, targetTid);
      newList.querySelectorAll('details[data-fold-key]').forEach((det) => {
        const fk = det.getAttribute('data-fold-key');
        if (!fk) return;
        if (openFolds.has(fk) && !det.open) det.open = true;
        det.addEventListener('toggle', () => {
          if (det.open) openFolds.add(fk);
          else openFolds.delete(fk);
        });
      });
      if (wasNearBottom) {
        newList.scrollTop = newList.scrollHeight;
      } else {
        newList.scrollTop = prevScrollTop;
      }
    }
    document.getElementById('chat-feed')?._settleSessionScroll?.();
  } catch {}
}

async function loadOlderChatMessages(agentKey, { auto = false } = {}) {
  const key = String(agentKey || '').trim();
  if (!key || state.agentKey !== key) return;
  if (!state.chatHistoryMetaByAgent) state.chatHistoryMetaByAgent = new Map();
  const meta = state.chatHistoryMetaByAgent.get(key);
  if (!meta?.hasMoreBefore || !(meta.oldestSeq > 1) || meta.loadingOlder) return;
  meta.loadingOlder = true;
  const chatFeedEl = document.getElementById('chat-feed');
  const existingBtn = chatFeedEl?.querySelector(`button[data-load-older-chat="${CSS?.escape ? CSS.escape(key) : key}"]`);
  if (existingBtn && !auto) {
    existingBtn.disabled = true;
    existingBtn.textContent = '正在向上加载更早消息…';
  }
  try {
    const res = await apiClient.getOlderChatHistory(key, {
      beforeSeq: meta.oldestSeq,
      limit: SESSION_HISTORY_WINDOW_POLICY.chunkSize,
    });
    if (state.agentKey !== key) return;
    meta.hasMoreBefore = Boolean(res?.hasMoreBefore) && Number(res?.addedCount || 0) > 0;
    meta.oldestSeq = Number(res?.oldestSeq || meta.oldestSeq);
    if (auto) meta.autoPrependedBatches = Number(meta.autoPrependedBatches || 0) + 1;
    meta.loadingOlder = false;
    if (Number(res?.addedCount || 0) > 0 && Array.isArray(res?.messages)) {
      const sessionScrollEl = document.getElementById('session-scroll');
      state.pendingPrependScroll = !state.sessionStickyBottom && sessionScrollEl
        ? { prevScrollHeight: sessionScrollEl.scrollHeight, prevScrollTop: sessionScrollEl.scrollTop }
        : null;
      state.messages = res.messages;
      const latest = chatFeedEl?._lastRenderChatArgs;
      if (chatFeedEl && latest?.agent) {
        renderChat(latest.agent, { chatFeedEl, activeTasksEl: latest.activeTasksEl });
      }
    } else if (existingBtn) {
      existingBtn.disabled = false;
      if (!meta.hasMoreBefore) {
        existingBtn.closest('.session-history-top-bar')?.remove();
      } else {
        existingBtn.textContent = '↑ 加载更早消息';
      }
    }
  } catch {
    meta.loadingOlder = false;
    if (existingBtn) {
      existingBtn.disabled = false;
      existingBtn.textContent = '加载失败，点击重试';
    }
  }
}

export function coalesceLiveJournalEntries(entries = []) {
  const out = [];
  for (const e of Array.isArray(entries) ? entries : []) {
    if (!e) continue;
    const isMergeable = e.kind === 'model.text' || e.kind === 'model.reasoning';
    const prev = out[out.length - 1];
    if (isMergeable && prev && prev.kind === e.kind) {
      const prevText = String(prev.data?.text ?? '');
      const nextText = String(e.data?.text ?? '');
      const mergedTiming = e.data?.modelTiming || prev.data?.modelTiming || null;
      out[out.length - 1] = {
        ...prev,
        ts: e.ts || prev.ts,
        data: {
          ...prev.data,
          text: `${prevText}${nextText}`,
          ...(mergedTiming ? { modelTiming: mergedTiming } : {}),
        },
      };
      continue;
    }
    out.push(e);
  }
  return out;
}

export function buildTaskJournalStreamView(focusedTask, entries = [], opts = {}) {
  const readOnly = Boolean(opts.readOnly);
  const normalizedEntries = coalesceLiveJournalEntries(entries);
  const resultByCallId = new Map();
  for (const e of normalizedEntries) {
    if (e.kind === 'tool.result' && e.data?.callId) {
      resultByCallId.set(e.data.callId, e);
    }
  }
  const isProgressEntry = (e) => (
    e.kind === 'model.text'
    || e.kind === 'model.reasoning'
    || e.kind === 'checkpoint'
    || e.kind === 'task.input'
    || (e.kind === 'tool.result' && e.data?.ok !== false)
  );
  let lastProgressTs = null;
  for (let i = normalizedEntries.length - 1; i >= 0; i -= 1) {
    if (isProgressEntry(normalizedEntries[i]) && normalizedEntries[i].ts) {
      lastProgressTs = normalizedEntries[i].ts;
      break;
    }
  }
  const streamState = resolveJournalStreamState(focusedTask);
  const authoritativeIso = resolveOwnTaskLastActivityAt(focusedTask);
  const authMs = authoritativeIso ? Date.parse(authoritativeIso) : NaN;
  const entryMs = lastProgressTs ? Date.parse(lastProgressTs) : NaN;
  const effectiveActivityIso = (Number.isFinite(authMs) && (!Number.isFinite(entryMs) || authMs >= entryMs))
    ? authoritativeIso
    : (Number.isFinite(entryMs) ? lastProgressTs : '');
  const activityLabel = (() => {
    if (!effectiveActivityIso) return '无活动';
    if (streamState.activityMode === 'live') {
      return `最近活动 ${formatLastActivityText(effectiveActivityIso, { prefix: '' })}`;
    }
    const tsLabel = formatTimelineTimestamp(effectiveActivityIso, 'smartToday');
    return tsLabel ? `止于 ${tsLabel}` : '无活动';
  })();
  const compactToolBadge = (resolved, rawName) => {
    if (!resolved?.isShell) return resolved?.displayName || rawName || 'tool';
    const chain = Array.isArray(resolved.parsed?.chain) ? resolved.parsed.chain : [];
    const meaningful = chain.filter((c) => !/^(echo|printf|true|false|for|do|done|if|then|fi|head|tail|wc|sort|uniq|cut|tr|xargs)$/i.test(String(c || '').trim()));
    if (meaningful.length === 0) return chain[0] || 'shell';
    if (meaningful.length === 1) return meaningful[0];
    if (meaningful.length === 2) return `${meaningful[0]} · ${meaningful[1]}`;
    return `${meaningful[0]} · ${meaningful[1]} (+${chain.length - 2})`;
  };
  if (!state.liveStreamOpenFolds) state.liveStreamOpenFolds = new Set();
  const openFolds = state.liveStreamOpenFolds;
  const rows = [];
  for (const e of normalizedEntries) {
    if (e.kind === 'model.reasoning' && stripZeroWidth(e.data?.text).trim()) {
      const reasonText = stripZeroWidth(e.data.text).trim();
      const preview = reasonText.replace(/\s+/g, ' ').slice(0, 76);
      const fKey = `jreason:${String(e.seq)}`;
      rows.push(`<details class="live-stream-reasoning" data-fold-key="${esc(fKey)}"${openFolds.has(fKey) ? ' open' : ''}>
        <summary><span class="live-reasoning-tag">思考</span><span class="live-reasoning-preview">${esc(preview)}${reasonText.length > 76 ? '…' : ''}</span></summary>
        <div class="live-reasoning-body md-body">${renderMarkdown(reasonText)}</div>
      </details>`);
    } else if (e.kind === 'model.text' && stripZeroWidth(e.data?.text).trim()) {
      const mtSummary = formatModelTimingSummary(e.data?.modelTiming);
      const mtHtml = mtSummary ? `<div class="live-stream-text-meta">${esc(mtSummary)}</div>` : '';
      rows.push(`<div class="live-stream-text">${mtHtml}<div class="md-body">${renderMarkdown(stripZeroWidth(e.data.text))}</div></div>`);
    } else if (e.kind === 'tool.call') {
      const cid = e.data?.callId;
      const resEntry = cid ? resultByCallId.get(cid) : null;
      const okFlag = resEntry ? (resEntry.data?.ok !== false) : null;
      const timingHtml = renderToolTimingBadgesHtml(
        resEntry?.data?.durationMs,
        resEntry?.data?.modelTiming || e.data?.modelTiming,
        !resEntry,
      );
      const statusIcon = okFlag === null ? '⋯' : (okFlag ? '✓' : '✗');
      const statusCls = okFlag === null ? 'running' : (okFlag ? 'ok' : 'fail');
      const resolved = resolveToolDisplay(e.data?.name, e.data?.arguments, {
        shellTool: e.data?.shellTool || resEntry?.data?.shellTool || resEntry?.data?.semantic?.shellTool,
        fileChange: resEntry?.data?.fileChange || resEntry?.data?.semantic?.fileChange || e.data?.fileChange,
        readInfo: resEntry?.data?.readInfo || e.data?.readInfo,
        output: resEntry?.data?.output,
      });
      const badgeLabel = compactToolBadge(resolved, e.data?.name);
      const rawPurpose = String(
        e.data?.arguments?.purpose
        || e.data?.arguments?.toolSummary
        || e.data?.arguments?.title
        || e.data?.arguments?.summary
        || '',
      ).trim();
      const primaryTarget = String(resolved.targetLabel || (resolved.argsPreview ? resolved.argsPreview.slice(0, 96) : '') || '').trim();
      const headlineText = rawPurpose || primaryTarget;
      const secondaryTarget = rawPurpose && resolved.filePath
        ? resolved.filePath
        : (rawPurpose && !resolved.isShell && primaryTarget && !rawPurpose.includes(primaryTarget) ? primaryTarget.slice(0, 60) : '');
      const targetHtml = headlineText
        ? `<span class="live-tool-purpose" title="${esc(rawPurpose || primaryTarget)}">${esc(headlineText.slice(0, 96))}${headlineText.length > 96 ? '…' : ''}</span>${secondaryTarget ? `<span class="tool-target-label" title="${esc(secondaryTarget)}">${esc(secondaryTarget)}</span>` : ''}`
        : '';
      const diffStatHtml = resolved.fileChange
        ? `<span class="tool-diff-stats">${resolved.fileChange.added > 0 ? `<span class="diff-stat-add">+${resolved.fileChange.added}</span>` : ''}${resolved.fileChange.removed > 0 ? `<span class="diff-stat-del">-${resolved.fileChange.removed}</span>` : ''}</span>`
        : (resolved.kind === 'read' && resolved.readInfo?.lines > 0
          ? `<span class="muted" style="font-size:11px;">${resolved.readInfo.lines} 行</span>`
          : '');
      let bodyInnerHtml = '';
      if ((resolved.kind === 'edit' || resolved.kind === 'write') && resolved.fileChange?.diff) {
        bodyInnerHtml = renderToolDiffHtml(resolved.fileChange, { readOnly });
        if (okFlag === false && resEntry?.data?.output) {
          bodyInnerHtml += `<pre class="live-tool-out">${esc(String(resEntry.data.output).slice(0, 1200))}</pre>`;
        }
      } else if (resolved.kind === 'read' && okFlag !== false) {
        bodyInnerHtml = renderToolReadPreviewHtml(resolved.filePath, resEntry?.data?.output || '', resolved.readInfo, { readOnly });
      } else {
        const argStr = resolved.isShell
          ? formatParsedShellPayload(resolved.parsed, resolved.rawCommand)
          : JSON.stringify(e.data?.arguments ?? {}, null, 2);
        const outStr = resEntry ? String(resEntry.data?.output ?? '').slice(0, 1200) : '';
        bodyInnerHtml = `<pre>${esc(argStr)}</pre>${outStr ? `<pre class="live-tool-out">${esc(outStr)}</pre>` : ''}`;
      }
      const hoverDiffAttr = resolved.fileChange?.diff
        ? ` data-hover-diff-payload="${esc(encodeURIComponent(JSON.stringify(resolved.fileChange)))}"`
        : '';
      const fKey = `jcall:${String(e.seq)}`;
      rows.push(`<details class="live-stream-tool ${statusCls}" data-fold-key="${esc(fKey)}"${openFolds.has(fKey) ? ' open' : ''}>
        <summary${hoverDiffAttr}><span class="live-tool-dot ${statusCls}">${statusIcon}</span><code class="live-tool-badge" title="${esc(resolved.displayName)}">${esc(badgeLabel)}</code>${targetHtml}${diffStatHtml}${timingHtml}</summary>
        <div class="live-tool-body">${bodyInnerHtml}</div>
      </details>`);
    } else if (e.kind === 'task.waiting' && String(e.data?.question || e.data?.reason || '').trim()) {
      const qText = String(e.data.question || e.data.reason).trim();
      const askTime = formatTimelineTimestamp(e.ts, 'time24');
      const bubbleMeta = resolveLiveStreamBubbleMeta('task.waiting');
      rows.push(`<div class="${bubbleMeta.bubbleCls}"><span class="${bubbleMeta.tagCls}">${esc(bubbleMeta.defaultLabel)}${askTime ? ` · ${esc(askTime)}` : ''}</span><div class="md-body">${renderMarkdown(qText)}</div></div>`);
    } else if (e.kind === 'task.input' && (e.data?.isHumanOrigin || Number(e.seq || 0) > 1)) {
      const rawText = String(e.data?.rawUserText || e.data?.text || e.data?.input || e.data?.directive || '').trim();
      const inputImages = Array.isArray(e.data?.images) ? e.data.images : [];
      if (rawText || inputImages.length > 0) {
        const steerTime = formatTimelineTimestamp(e.ts, 'time24');
        const bubbleMeta = resolveLiveStreamBubbleMeta('task.input', e.data);
        const imgsHtml = renderMessageImagesHtml(inputImages);
        const bodyHtml = rawText ? `<div class="md-body">${renderMarkdown(rawText)}</div>` : '';
        rows.push(`<div class="${bubbleMeta.bubbleCls}"><span class="${bubbleMeta.tagCls}">${esc(e.data.uiTagLabel)}${steerTime ? ` · ${esc(steerTime)}` : ''}</span>${imgsHtml}${bodyHtml}</div>`);
      }
    } else if (e.kind === 'task.retry' || e.kind === 'task.empty_response_retry' || e.kind === 'task.error') {
      const msg = e.data?.message || e.data?.error || e.data?.reason || e.kind;
      rows.push(`<div class="live-stream-alert">${esc(e.kind)}：${esc(String(msg))}</div>`);
    }
  }
  const ls = focusedTask?.liveStats || {};
  const liveModel = String(ls.model || focusedTask?.modelOverride || '').trim();
  const liveProv = String(ls.providerId || focusedTask?.providerId || '').trim();
  const liveCalls = Number(ls.modelCalls || focusedTask?.turnCount || 0);
  const liveInTok = Number(ls.inputTokens || 0);
  const liveCachedTok = Number(ls.cachedInputTokens || 0);
  const liveTok = Number(ls.totalTokens || 0);
  const liveCacheStr = liveInTok > 0
    ? `${Math.min(100, (liveCachedTok / liveInTok) * 100).toFixed(1).replace(/\.0$/, '')}%`
    : '';
  const fmtTok = (n) => (n >= 1_000_000 ? `${(n / 1_000_000).toFixed(2)}M` : (n >= 1_000 ? `${(n / 1_000).toFixed(1)}K` : String(n)));
  const modelHint = liveModel
    ? `模型：${liveModel}${liveProv && liveProv !== 'default' ? ` (${liveProv})` : ''}`
    : (liveProv ? `Provider：${liveProv}` : '');
  const queuedAtLabel = focusedTask?.updatedAt
    ? formatTimelineTimestamp(focusedTask.updatedAt, 'smartToday')
    : '';
  const emptyFallback = isTaskQueued(focusedTask)
    ? `<div class="muted" style="font-size:11.5px;">排队待执行${queuedAtLabel ? `（入队于 ${esc(queuedAtLabel)}）` : ''}${modelHint ? ` · ${esc(modelHint)}` : ''}</div>`
    : (streamState.isStreaming
      ? `<div class="muted" style="font-size:11.5px;">等待模型与工具响应中…${modelHint ? `（${esc(modelHint)} · 调用 ${liveCalls} 次 · Token ${esc(fmtTok(liveTok))}${liveCacheStr ? ` · 缓存 ${esc(liveCacheStr)}` : ''}）` : ''}</div>`
      : '<div class="muted" style="font-size:11.5px;">暂无执行记录</div>');
  const rowsHtml = rows.slice(-60).join('') || emptyFallback;
  const liveActivityHtml = (streamState.activityMode === 'live' && effectiveActivityIso)
    ? renderLastActivityIsoSpanHtml(effectiveActivityIso, {
        taskId: focusedTask?.taskId || '',
        prefix: '最近活动 ',
        showClock: false,
        compact: false,
        waitingOnTimer: Boolean(focusedTask?.waitingOnTimer),
      })
    : esc(activityLabel);
  const stepsPart = `共 ${rows.length} 步`;
  const callsPart = (liveCalls > 0 || liveTok > 0)
    ? `调用 ${liveCalls} 次 · ${fmtTok(liveTok)} tok${liveCacheStr ? ` · 缓存 ${liveCacheStr}` : ''}`
    : '';
  const metaParts = [activityLabel, stepsPart];
  const metaHtmlParts = [liveActivityHtml, esc(stepsPart)];
  if (callsPart) {
    metaParts.push(callsPart);
    metaHtmlParts.push(esc(callsPart));
  }
  if (liveModel) {
    metaParts.push(liveModel);
    metaHtmlParts.push(esc(liveModel));
  }
  return {
    rowsHtml,
    metaText: metaParts.join(' · '),
    metaHtml: metaHtmlParts.join(' · '),
    stepCount: rows.length,
    liveModel,
    liveProv,
    streamState,
  };
}

// An explicitly selected task may be outside both bounded snapshot and history windows.
async function loadFocusedTask(load, agent, elements) {
  const current = () => state.focusedTaskLoad === load && state.selectedTaskId === load.taskId
    && isNavGuardCurrent(state, load.guard, { checkAgent: true, checkProject: true });
  try {
    const response = await apiClient.getTask(load.taskId);
    if (!current()) return;
    if (response?.task?.taskId !== load.taskId) throw new Error('未找到所选任务');
    const fullText = extractFullTaskResultText(response.task);
    if (fullText) {
      const key = buildTaskResultCacheKey(response.task.taskId, response.task.checkpoint?.checkpointId || '');
      fullResultCache.set(key, fullText);
      resultErrorByKey.delete(key);
    }
    commitUiStateDelta(state, 'task_patch', { tasks: [response.task] });
  } catch (err) {
    if (!current()) return;
    load.error = `无法读取所选任务：${err.message}`;
  }
  renderChat(agent, elements);
}

export function renderChat(agent, { chatFeedEl, activeTasksEl }) {
  const scrollCtrl = getSessionScrollController();
  const scrollEl = scrollCtrl.bind();
  const nearBottom = state.sessionStickToBottom;
  const { proj } = findCurrentSelection();
  const isUserFacingAgent = Boolean(agent && (agent.role === 'explicit' || agent.role === 'ceo'));
  const preScoped = !state.selectedTaskId
    ? collectUserFacingScopedTasks(agent, proj)
    : { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
  const isUserFacingSession = Boolean(agent && (agent.role === 'ceo' || agent.role === 'explicit' || agent.role === 'auditor'));
  const isImplicitView = Boolean(agent && agent.role === 'implicit');
  const { implicitTasks, focusedTask, forceOpenJournal } = resolveImplicitSessionFocus(
    agent,
    state.tasks,
    state.allTasks,
    state.selectedTaskId,
  );
  if (state.selectedTaskId && !focusedTask) {
    const load = state.focusedTaskLoad;
    if (load?.taskId !== state.selectedTaskId || !isNavGuardCurrent(state, load.guard)) {
      state.focusedTaskLoad = { taskId: state.selectedTaskId, guard: captureNavGuard(state) };
      void loadFocusedTask(state.focusedTaskLoad, agent, { chatFeedEl, activeTasksEl });
    }
    delete chatFeedEl.dataset.lastHtml;
    chatFeedEl.innerHTML = `${renderNavBreadcrumbBar()}<div class="msg system">${esc(state.focusedTaskLoad.error || '正在读取所选任务…')}</div>`;
    if (activeTasksEl) activeTasksEl.innerHTML = '';
    return;
  }
  state.focusedTaskLoad = null;
  if (isImplicitView && focusedTask && !state.selectedTaskId) {
    state.selectedTaskId = focusedTask.taskId;
  }
  const matchingIntakesAll = (!focusedTask && isUserFacingSession && Array.isArray(state.activeIntakes))
    ? state.activeIntakes.filter((it) => {
        if (!it) return false;
        if (it.agentKey && agent?.key) return it.agentKey === agent.key;
        if (it.projectId && proj?.id) return it.projectId === proj.id;
        return !it.agentKey && !it.projectId;
      })
    : [];
  const historyBoundaryMs = Number(
    Date.parse(state.chatHistoryMetaByAgent?.get?.(agent?.key)?.sessionBoundaryTs || '') || 0,
  );
  let msgBoundaryMs = 0;
  for (const m of state.messages || []) {
    if (
      m?.kind === 'chat.compact'
      || m?.kind === 'chat.session_new'
      || m?.data?.isCompactionSummary
      || m?.data?.isSessionBoundary
    ) {
      const tsMs = Date.parse(m.ts || '') || 0;
      if (tsMs > msgBoundaryMs) msgBoundaryMs = tsMs;
    }
  }
  const sessionBoundaryMs = Math.max(historyBoundaryMs, msgBoundaryMs);
  const boundaryScopedImplicitTasks = (!focusedTask && sessionBoundaryMs > 0)
    ? (implicitTasks || []).filter((t) => {
        if (!t) return false;
        if (isLiveSessionStatus(t.status)) return true;
        const createdMs = Date.parse(t.createdAt || '') || 0;
        return createdMs > sessionBoundaryMs;
      })
    : (implicitTasks || []);

  if (
    state.messages.length === 0
    && boundaryScopedImplicitTasks.length === 0
    && preScoped.relayedApprovals.length === 0
    && preScoped.delegatedLiveTasks.length === 0
    && matchingIntakesAll.length === 0
    && !state.pendingIntakeStartedAt
  ) {
    const emptyMsg = agent && (agent.runtimeStatus === 'offline' || !agent.live)
      ? `${agent.name} 已离线`
      : '就绪';
    chatFeedEl.innerHTML = `${renderNavBreadcrumbBar()}<div class="msg system">${esc(emptyMsg)}</div>`;
    if (activeTasksEl) activeTasksEl.innerHTML = '';
    return;
  }
  const navBarHtml = renderNavBreadcrumbBar();
  const activePendingRerunSeq = (
    !focusedTask
    && state.pendingRerunSeq !== null
    && state.pendingRerunSeq !== undefined
    && (!state.pendingRerunAgentKey || state.pendingRerunAgentKey === agent?.key)
  ) ? Number(state.pendingRerunSeq) : null;
  const targetRerunEntry = activePendingRerunSeq !== null
    ? state.messages.find((m) => Number(m.seq || 0) === activePendingRerunSeq) || null
    : null;
  const rerunCutoffMs = targetRerunEntry?.ts ? (Date.parse(targetRerunEntry.ts) || 0) : 0;
  const nonDesignTasks = boundaryScopedImplicitTasks.filter(
    (t) => !isDesignMemberTask(t)
      && (activePendingRerunSeq === null || rerunCutoffMs <= 0 || (Date.parse(t.createdAt || '') || 0) < rerunCutoffMs),
  );
  const isLiveStatus = isLiveSessionStatus;
  const visibleTasks = focusedTask
    ? [focusedTask]
    : [
        ...nonDesignTasks.filter((t) => isLiveStatus(t.status)),
        ...nonDesignTasks.filter((t) => !isLiveStatus(t.status)).slice(0, 40),
      ];
  const allVisibleMessages = filterTimelineMessages(state.messages, focusedTask, {
    isInternal: isInternalAgentSystemMessage,
    isBlank: isBlankVisualMessage,
  });
  const rolledBackPreviewCount = activePendingRerunSeq !== null
    ? allVisibleMessages.filter((m) => Number(m.seq || 0) >= activePendingRerunSeq).length
    : 0;
  const visibleMessages = activePendingRerunSeq !== null
    ? allVisibleMessages.filter((m) => Number(m.seq || 0) < activePendingRerunSeq)
    : allVisibleMessages;
  const implicitRtBarHtml = isImplicitView
    ? `<div class="implicit-rt-bar">
        <span class="muted">隐式会话任务：</span>
        ${implicitTasks.slice(0, 8).map((rt) => `
          <button type="button" class="subtle-btn ${state.selectedTaskId === rt.taskId ? 'active-rt' : ''}" data-switch-sibling-task="${esc(rt.taskId)}" data-agent-key="${esc(agent.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">
            ${renderRoleChipHtml(rt, { fallbackRole: 'lead' })}
            <span>${esc((rt.title || rt.taskId).slice(0, 14))}${(rt.title || '').length > 14 ? '…' : ''} · ${esc(rt.semanticStage || rt.status)}</span>
          </button>
        `).join('')}
      </div>`
    : '';
  const taskById = new Map(visibleTasks.map((t) => [t.taskId, t]));
  const tasksWithSpokenConclusion = new Set(
    visibleMessages
      .filter((m) => m.data?.role === 'assistant' && m.data?.isTaskConclusion && m.data?.taskId)
      .map((m) => m.data.taskId),
  );
  const visibleIds = new Set(visibleTasks.map((t) => t.taskId));
  const topLevelTasks = focusedTask
    ? visibleTasks
    : visibleTasks.filter((t) => !t.parentTaskId || !visibleIds.has(t.parentTaskId));
  const liveTasks = topLevelTasks.filter((t) => isLiveStatus(t.status));
  const stableTasks = topLevelTasks.filter((t) => !isLiveStatus(t.status));
  let latestStableTaskId = null;
  let latestStableTs = -1;
  for (const tk of stableTasks) {
    const ts = Date.parse(tk.updatedAt || tk.createdAt || '') || 0;
    if (ts >= latestStableTs) {
      latestStableTs = ts;
      latestStableTaskId = tk.taskId;
    }
  }
  const userMessages = visibleMessages.filter((m) => m.data?.role === 'user');
  const buildCallerBubbleHtml = (t) => {
    const directive = String(t.directive || '').trim();
    if (!directive) return '';
    const createdMs = Date.parse(t.createdAt || '') || 0;
    const hasMatchingUserMsg = userMessages.some((m) => {
      if (m.data?.taskId && m.data.taskId === t.taskId) return true;
      const mTs = Date.parse(m.ts || '') || 0;
      const mText = String(m.data?.content || '').trim();
      return Math.abs(createdMs - mTs) <= 90_000 && (mText.includes(directive.slice(0, 32)) || directive.includes(mText.slice(0, 32)));
    });
    if (hasMatchingUserMsg) return '';
    const dispatchSource = classifyTaskDispatchSource(t, isImplicitView);
    const upstreamJump = t.parentTaskId
      ? `<button type="button" class="subtle-btn" data-jump-callchain-task="${esc(t.parentTaskId)}">查看上游任务</button>`
      : `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>`;
    const callerFormattedTs = formatTimelineTimestamp(t.createdAt, 'dateMinute');
    const callerTsHtml = callerFormattedTs
      ? `<span class="msg-channel-time" title="${esc(t.createdAt)}">派发 ${esc(callerFormattedTs)}</span>`
      : '';
    const isTruncated = /(?:\u2026|\.\.\.)\(truncated\)\s*$/.test(directive);
    const cachedFull = fullDirectiveCache.get(t.taskId);
    const isExpanded = expandedDirectiveTasks.has(t.taskId) && Boolean(cachedFull);
    const displayDirective = isExpanded
      ? cachedFull
      : (isTruncated ? directive.replace(/(?:\u2026|\.\.\.)\(truncated\)\s*$/, '…') : directive);
    const toggleBtnHtml = isExpanded
      ? `<div style="margin-top:6px;"><button type="button" class="subtle-btn" data-toggle-full-directive="${esc(t.taskId)}" style="font-size:11.5px;padding:2px 8px;">收起全文 ▴</button></div>`
      : (isTruncated
        ? `<div style="margin-top:6px;"><button type="button" class="subtle-btn" data-toggle-full-directive="${esc(t.taskId)}" style="font-size:11.5px;padding:2px 8px;">展开全文 ▾</button></div>`
        : '');
    return `<div class="msg user caller-input msg-side-right" data-task-id="${esc(t.taskId)}">
      <div class="msg-channel-bar is-right">
        <span class="msg-channel-pill${dispatchSource.isBugCenter ? ' is-bug-center' : ''}">${esc(dispatchSource.label)}</span>
        ${callerTsHtml}
        ${upstreamJump}
      </div>
      <div class="md-body"${isTruncated && !isExpanded ? ` data-expand-directive-body="${esc(t.taskId)}" style="cursor:pointer;" title="点击加载并展开完整全文"` : ''}>${renderMarkdown(displayDirective)}</div>
      ${toggleBtnHtml}
    </div>`;
  };
  const syntheticCallerItems = [];
  for (const t of [...stableTasks, ...liveTasks]) {
    const html = buildCallerBubbleHtml(t);
    if (!html) continue;
    const createdMs = Date.parse(t.createdAt || '') || 0;
    syntheticCallerItems.push({ kind: 'message', sortMs: Math.max(0, createdMs - 2), order: -1, html });
  }
  const latestTimelineMsgMs = visibleMessages.reduce((acc, m) => {
    const ts = Date.parse(m.ts || '') || 0;
    return ts > acc ? ts : acc;
  }, 0);
  const surface = resolveSessionSurface({
    agentRole: agent?.role,
    hasFocusedTask: Boolean(focusedTask),
  });
  const useUnifiedLiveZone = Boolean(isUserFacingAgent && !focusedTask);
  const timelineStableTasks = surface.showTaskCardsInTimeline ? stableTasks : [];
  const timelineLiveTasks = surface.showTaskCardsInTimeline && !useUnifiedLiveZone ? liveTasks : [];
  let latestAssistantMsg = null;
  for (let i = visibleMessages.length - 1; i >= 0; i -= 1) {
    const cand = visibleMessages[i];
    if (cand?.data?.role === 'assistant' && !parseIncomingAgentMessage(cand.data?.content || '')) {
      latestAssistantMsg = cand;
      break;
    }
  }
  const timeline = sortTimelineItems([
    ...visibleMessages.map((m, idx) => {
      const sortMs = Date.parse(m.ts || '') || 0;
      const role = m.data?.role || 'system';
      return {
        kind: 'message',
        role,
        sortMs,
        order: idx,
        html: renderMessageHtml(m, { isLatestAssistant: m === latestAssistantMsg }),
      };
    }),
    ...syntheticCallerItems.map((it) => ({ ...it, role: 'user' })),
    ...timelineStableTasks.map((t, idx) => ({
      kind: 'task',
      role: 'task',
      isLive: false,
      sortMs: Math.max(0, (Date.parse(t.updatedAt || t.createdAt || '') || 0) - 1),
      order: idx,
      html: renderTaskCardHtml(t, tasksWithSpokenConclusion.has(t.taskId), {
        expandLatestSummary: Boolean(focusedTask || t.taskId === latestStableTaskId),
        resultExpandState,
      }),
    })),
    ...timelineLiveTasks.map((t, idx) => {
      const bannerMeta = resolveTaskTimelineBannerMeta(t, isHumanApprovalRequired(t));
      return {
        kind: 'task',
        role: 'task',
        isLive: true,
        sortMs: Math.max(latestTimelineMsgMs + 1, Date.parse(t.updatedAt || t.createdAt || '') || Date.now()),
        order: timelineStableTasks.length + idx,
        html: `<div class="live-timeline-card"><div class="live-zone-head">${bannerMeta.dotHtml}<span>${esc(bannerMeta.label)}</span></div>${renderTaskCardHtml(t, tasksWithSpokenConclusion.has(t.taskId), { expandLatestSummary: true, allowUserAction: isUserFacingAgent, resultExpandState })}</div>`,
      };
    }),
  ]);

  const formatTimeGapLabel = (prevMs, curMs) => {
    if (!curMs || curMs <= 0) return '';
    const d = new Date(curMs);
    const pad = (n) => String(n).padStart(2, '0');
    const stamp = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
    if (!prevMs || prevMs <= 0) return stamp;
    const diffMin = Math.round((curMs - prevMs) / 60000);
    if (diffMin < 10 && new Date(prevMs).toDateString() === d.toDateString()) return '';
    if (diffMin >= 1440) return `${stamp} · 间隔 ${Math.round(diffMin / 1440)} 天`;
    if (diffMin >= 60) return `${stamp} · 间隔 ${Math.round(diffMin / 60)} 小时`;
    return `${stamp} · 间隔 ${Math.max(1, diffMin)} 分钟`;
  };
  const timelineParts = [];
  let lastTimelineMs = 0;
  for (const item of timeline) {
    const gapLabel = formatTimeGapLabel(lastTimelineMs, item.sortMs);
    if (gapLabel) {
      timelineParts.push(`<div class="timeline-divider"><span>${esc(gapLabel)}</span></div>`);
    }
    if (item.sortMs > 0) lastTimelineMs = item.sortMs;
    timelineParts.push(item.html);
  }
  const agentQueuedItems = (!focusedTask && isUserFacingSession)
    ? (state.queuedPrompts || []).filter((q) => !q.agentKey || q.agentKey === agent.key)
    : [];
  const queuedFeedHtml = agentQueuedItems.map((item, idx) => {
    const imgs = Array.isArray(item.images) && item.images.length > 0
      ? `<div class="msg-meta">附带 ${item.images.length} 张图片</div>`
      : '';
    return `<div class="msg user queued-msg" data-queued-msg-id="${esc(item.id)}">
      <div class="msg-meta">待派发 #${idx + 1} · ${esc(fmtTime(item.createdAt || item.updatedAt))} · Agent 忙碌中，空槽后自动发送</div>
      <div>${esc(item.text || '')}</div>
      ${imgs}
    </div>`;
  }).join('');
  const alreadyPersisted = Boolean(
    state.pendingText && (
      state.messages.some(
        (m) => m.data?.role === 'user'
          && String(m.data?.content || '').trim() === state.pendingText.trim()
          && Date.parse(m.ts || '') >= (state.pendingIntakeStartedAt - 5000),
      )
      || agentQueuedItems.some((q) => String(q.text || '').trim() === state.pendingText.trim())
      || matchingIntakesAll.some((it) => String(it.text || '').trim() === state.pendingText.trim())
    ),
  );
  const rerunPreviewHtml = activePendingRerunSeq !== null
    ? `<div class="msg system rerun-pending-banner"><span class="pulse-dot"></span><span>已按 #${activePendingRerunSeq} 截断后续 ${rolledBackPreviewCount} 条历史，正在回退上下文并重新提交…</span></div>`
    : '';
  const pendingHtml = state.pendingIntakeStartedAt
    ? `${rerunPreviewHtml}${state.pendingText && !alreadyPersisted ? `<div class="msg user msg-side-right"><div>${esc(state.pendingText)}</div></div>` : ''}${!useUnifiedLiveZone ? `<div class="msg system" style="display:flex;align-items:center;gap:6px;"><span class="pulse-dot"></span><span>正在解析并路由请求...</span><span class="live-timer" data-started-at="${new Date(state.pendingIntakeStartedAt).toISOString()}">0.0s</span></div>` : ''}`
    : '';
  const isOwnAgentTask = (t) => Boolean(
    t && (!agent?.key || t.agentKey === agent.key || t.currentOwner === agent.key),
  );
  const ownLiveTasks = useUnifiedLiveZone ? liveTasks.filter(isOwnAgentTask) : [];
  const scopedDelegatedLiveTasks = useUnifiedLiveZone
    ? liveTasks.filter((t) => !isOwnAgentTask(t) && !isMemoryBackgroundTask(t))
    : [];
  const liveTaskIds = new Set(liveTasks.map((t) => t.taskId));
  const { relayedApprovals, delegatedLiveTasks, allScopedTasks } = !focusedTask
    ? collectUserFacingScopedTasks(agent, proj, liveTaskIds)
    : { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
  const ownWaitingTasks = useUnifiedLiveZone ? liveTasks.filter((t) => isHumanApprovalRequired(t)) : [];
  const ownRunningTasks = ownLiveTasks.filter((t) => isTaskActiveRun(t) && !isHumanApprovalRequired(t));
  const scopedDelegatedRunning = scopedDelegatedLiveTasks.filter((t) => isTaskActiveRun(t) && !isHumanApprovalRequired(t));
  const unifiedApprovals = [...ownWaitingTasks, ...relayedApprovals];
  const delegatedPoolMap = new Map();
  if (surface.showDelegatedTasksInLiveZone) {
    for (const t of [
      ...scopedDelegatedRunning,
      ...delegatedLiveTasks,
      ...(allScopedTasks || []).filter(
        (x) => x && !isOwnAgentTask(x) && !isMemoryBackgroundTask(x) && !isDesignMemberTask(x)
          && isActiveRunningStatus(x.status) && !isHumanApprovalRequired(x),
      ),
    ]) {
      if (t?.taskId && !delegatedPoolMap.has(t.taskId)) {
        delegatedPoolMap.set(t.taskId, t);
      }
    }
  }
  const delegatedLivePool = Array.from(delegatedPoolMap.values());
  const useCompactDelegatedFeed = Boolean(surface.showDelegatedProgressFeedInLiveZone);
  const rawRunningPool = useCompactDelegatedFeed
    ? [...ownRunningTasks]
    : (surface.showDelegatedTasksInLiveZone
      ? (surface.showOnlyDelegatedInLiveZone
        ? [...scopedDelegatedRunning, ...delegatedLiveTasks]
        : [...ownRunningTasks, ...scopedDelegatedRunning, ...delegatedLiveTasks])
      : [...ownRunningTasks]);
  const seenRunningIds = new Set();
  const rawRunning = rawRunningPool.filter((t) => {
    if (!t?.taskId || seenRunningIds.has(t.taskId)) return false;
    seenRunningIds.add(t.taskId);
    return true;
  });
  const rawRunningIds = new Set(rawRunning.map((t) => t.taskId));
  const unifiedRunning = rawRunning.filter((t) => {
    const pid = t.parentTaskId && t.parentTaskId !== t.taskId ? t.parentTaskId : null;
    const rid = t.rootTaskId && t.rootTaskId !== t.taskId ? t.rootTaskId : null;
    return !(pid && rawRunningIds.has(pid)) && !(rid && rawRunningIds.has(rid));
  });
  const cachedDesigns = state.designsByProject?.get?.(agent?.role === 'ceo' ? 'global' : (proj?.id || state.projId || '')) || [];
  const runningDesigns = (!focusedTask && surface.showDelegatedTasksInLiveZone)
    ? cachedDesigns.filter((d) => d && (isDesignRunning(d) || isDesignWaitingHuman(d)))
    : [];
  const matchingIntakes = matchingIntakesAll.filter((it) => !it.taskId || !seenRunningIds.has(it.taskId));
  const optimisticIntake = (useUnifiedLiveZone && state.pendingIntakeStartedAt && matchingIntakes.length === 0)
    ? {
        requestId: 'pending-local',
        stage: 'routing',
        attempt: 1,
        text: state.pendingText || '',
        createdAt: new Date(state.pendingIntakeStartedAt).toISOString(),
      }
    : null;
  const liveIntakesList = optimisticIntake ? [optimisticIntake, ...matchingIntakes] : matchingIntakes;
  const liveIntakesHtml = liveIntakesList.map(renderActiveIntakeCardHtml).join('');
  const waitingCount = unifiedApprovals.length;
  const intakeCount = liveIntakesList.length;
  const delegatedFeedHtml = useCompactDelegatedFeed
    ? renderLiveDelegatedFeedHtml(delegatedLivePool, state.allTasks || [], { agent, proj })
    : '';
  const delegatedCount = useCompactDelegatedFeed ? delegatedLivePool.length : 0;
  const runningCount = unifiedRunning.length + runningDesigns.length + intakeCount + delegatedCount;
  const relayedBodyHtml = surface.showHumanApprovalCards
    ? unifiedApprovals
        .map((t) => renderTaskCardHtml(t, false, { expandLatestSummary: true, allowUserAction: true, resultExpandState }))
        .join('')
    : '';
  const delegatedBodyHtml = surface.showRunningTaskCardsInLiveZone
    ? unifiedRunning
        .map((t) => renderTaskCardHtml(t, false, { expandLatestSummary: true, allowUserAction: true, resultExpandState }))
        .join('')
    : '';
  const liveDesignsHtml = surface.showRunningTaskCardsInLiveZone
    ? runningDesigns.map((d) => {
        const title = String(d.title || d.goal || d.designId || '未命名设计').replace(/\s+/g, ' ').trim();
        const shortTitle = title.length > 52 ? `${title.slice(0, 52)}…` : title;
        const stLabel = resolveDesignStatusDisplay(d).label;
        return `<div class="session-live-design-row">
      <span class="session-live-design-main"><span class="pulse-dot"></span><span class="board-role-pill">Design</span><strong title="${esc(title)}">${esc(shortTitle)}</strong><span class="muted">${esc(stLabel)}</span></span>
      <button type="button" class="subtle-btn" data-open-design-from-session="${esc(d.designId)}" data-project-id="${esc(d.projectId || '')}">进入 Design →</button>
    </div>`;
      }).join('')
    : '';
  const boardJumpParts = [];
  if (runningCount > 0) boardJumpParts.push(`运行中 ${runningCount}`);
  if (waitingCount > 0) boardJumpParts.push(`待审批 ${waitingCount}`);
  const boardJumpBarHtml = (surface.showBoardJumpBar && boardJumpParts.length > 0)
    ? `<div class="session-board-jump-bar" aria-label="任务看板入口">
        <span class="session-board-jump-main">
          <span class="pulse-dot"></span>
          <span>Board · ${esc(boardJumpParts.join(' · '))}</span>
        </span>
        <button type="button" class="subtle-btn" data-open-panel="board">查看任务看板 →</button>
      </div>`
    : '';
  const liveBodyHtml = liveIntakesHtml + relayedBodyHtml + delegatedBodyHtml + delegatedFeedHtml + liveDesignsHtml;
  const liveJournalTask = focusedTask
    || (surface.showOwnLiveJournalInFirstScreen
      ? (ownRunningTasks.find((t) => isTaskRuntimeBusy(t))
        || ownRunningTasks.find((t) => isTaskActiveRun(t) && !isTaskCreated(t))
        || ownRunningTasks[0]
        || null)
      : null);
  const liveJournalStreamState = liveJournalTask ? resolveJournalStreamState(liveJournalTask) : null;
  const isFocusedStreaming = Boolean(liveJournalStreamState?.isStreaming);
  const hasBusyInLiveZone = Boolean(
    intakeCount > 0
    || unifiedRunning.some((t) => isTaskRuntimeBusy(t))
    || delegatedLivePool.some((t) => isTaskRuntimeBusy(t))
    || runningDesigns.some((d) => isDesignRunning(d))
    || isFocusedStreaming,
  );
  const liveZoneTitle = waitingCount > 0
    ? `待审批 ${waitingCount}`
    : (runningCount > 0
      ? (unifiedRunning.length === 0 && delegatedCount === 0 && runningDesigns.length === 0 && intakeCount > 0
        ? `接入处理中 ${intakeCount}`
        : (hasBusyInLiveZone
          ? `正在运行 ${runningCount}`
          : (delegatedCount > 0 ? `后台推进中 ${delegatedCount}` : `排队待执行 ${runningCount}`)))
      : '执行中');
  const isNarrowViewport = typeof window !== 'undefined' && window.innerWidth <= 759;
  const liveZoneFoldKey = `livezone:${agent?.key || 'session'}`;
  const liveZoneOpen = resolveLiveZoneDefaultOpen({ waitingCount, intakeCount, isNarrow: isNarrowViewport });
  const archiveBarHtml = !focusedTask
    ? `<div class="history-tier-head" style="margin-bottom:6px;">
        <span></span>
        <form class="archive-search-form" data-archive-search-form="session">
          <input type="search" class="archive-search-input" placeholder="搜索已归档会话并恢复..." value="${esc(state.archiveSearchQuery || '')}" />
          <button type="submit" class="subtle-btn">搜归档</button>
        </form>
      </div>
      <div class="archive-search-results" data-archive-results="session"></div>`
    : '';
  if (!state.focusedJournalHtmlByTask) state.focusedJournalHtmlByTask = new Map();
  if (!state.liveStreamScrollByTask) state.liveStreamScrollByTask = new Map();
  if (!state.liveStreamOpenFolds) state.liveStreamOpenFolds = new Set();
  // Use a stable shell signature in itemsHtml so live journal updates never trigger full
  // chatFeedEl.innerHTML replacement (which would reset .live-stream-list scrollTop to 0).
  // When a live task finishes, keep its reflowed journal stream open if the user was viewing it.
  const jstreamKey = liveJournalTask ? `jstream:${liveJournalTask.taskId}` : '';
  const shouldOpenStream = Boolean(forceOpenJournal || isFocusedStreaming || (jstreamKey && state.liveStreamOpenFolds.has(jstreamKey)) || (focusedTask && isTaskSucceeded(focusedTask)));
  const placeholderStreamTitleHtml = liveJournalStreamState?.showPulse
    ? `<span class="pulse-dot"></span><span>${esc(liveJournalStreamState.sessionTitle)}</span>`
    : `<span>${esc(liveJournalStreamState?.sessionTitle || '执行过程（已收拢回流）')}</span>`;
  const focusedJournalPlaceholder = liveJournalTask
    ? `<details class="task-live-stream" id="focused-task-journal-stream" data-journal-task="${esc(liveJournalTask.taskId)}" data-stream-state="${esc(liveJournalStreamState.key)}" data-fold-key="${esc(jstreamKey)}"${shouldOpenStream ? ' open' : ''}><summary class="live-stream-head"><span class="live-stream-title"><span class="live-fold-chevron" aria-hidden="true"></span>${placeholderStreamTitleHtml}</span><span class="muted live-stream-meta">加载中…</span><span class="live-stream-fold-hint" aria-hidden="true"></span></summary><div class="live-stream-list"></div></details>`
    : '';
  const includeJournalInLiveZone = Boolean(useUnifiedLiveZone && focusedJournalPlaceholder && (Boolean(liveBodyHtml.trim()) || Boolean(liveJournalTask)));
  const unifiedLiveBodyHtml = liveBodyHtml + (includeJournalInLiveZone ? focusedJournalPlaceholder : '');
  const hasLiveCardContent = Boolean(unifiedLiveBodyHtml.trim());
  const liveZoneDotHtml = hasBusyInLiveZone
    ? '<span class="pulse-dot"></span>'
    : '<span class="step-dot"></span>';
  const liveZoneHtml = boardJumpBarHtml + (hasLiveCardContent
    ? `<details class="live-zone" data-fold-key="${esc(liveZoneFoldKey)}"${liveZoneOpen ? ' open' : ''} aria-label="会话待处理项">
        <summary class="live-zone-head live-zone-toggle">
          <span class="live-zone-head-left"><span class="live-fold-chevron" aria-hidden="true"></span>${liveZoneDotHtml}<span>${esc(liveZoneTitle)}</span></span>
          <span class="live-zone-fold-hint" aria-hidden="true"></span>
        </summary>
        <div class="live-zone-body">${unifiedLiveBodyHtml}</div>
      </details>`
    : '');
  const trailingJournalHtml = includeJournalInLiveZone ? '' : focusedJournalPlaceholder;
  const historyMeta = !focusedTask && agent?.key ? state.chatHistoryMetaByAgent?.get(agent.key) : null;
  const loadOlderBarHtml = historyMeta?.hasMoreBefore
    ? `<div class="session-history-top-bar"><button type="button" class="subtle-btn session-load-older-btn" data-load-older-chat="${esc(agent.key)}"${historyMeta.loadingOlder ? ' disabled' : ''}>${historyMeta.loadingOlder ? '正在向上加载更早消息…' : '↑ 加载更早消息'}</button></div>`
    : '';
  const itemsHtml = navBarHtml + implicitRtBarHtml + archiveBarHtml + loadOlderBarHtml + timelineParts.join('') + queuedFeedHtml + pendingHtml + liveZoneHtml + trailingJournalHtml;
  const chatFocus = captureWaitingInputFocus(chatFeedEl);
  // Never destroy DOM under an actively focused input/textarea or active Chinese IME composition
  // inside chatFeedEl (prevents SSE re-renders from wiping user keystrokes or aborting IME).
  if (deferIfEditing(chatFeedEl, () => renderChat(agent, { chatFeedEl, activeTasksEl }))) {
    return;
  }
  const sessionScrollEl = document.getElementById('session-scroll');
  const scrollBottomBtn = document.getElementById('session-scroll-bottom-btn');
  const sessionScrollKey = `${agent?.key || ''}:${focusedTask?.taskId || 'main'}`;
  const enteredNewSession = state.lastSessionScrollKey !== sessionScrollKey;
  if (enteredNewSession) {
    state.lastSessionScrollKey = sessionScrollKey;
    state.sessionStickyBottom = true;
    state.sessionStickToBottom = true;
    state.sessionInitialPinUntil = Date.now() + 900;
    state.pendingPrependScroll = null;
    if (sessionScrollEl) sessionScrollEl._userScrolled = false;
    if (historyMeta) historyMeta.autoPrependedBatches = 0;
  } else if (typeof state.sessionStickyBottom !== 'boolean') {
    state.sessionStickyBottom = true;
    state.sessionStickToBottom = true;
  }
  const liveIdsNow = new Set([...liveTasks, ...ownRunningTasks, ...ownWaitingTasks, ...delegatedLiveTasks].map((t) => t.taskId));
  if (!state.liveIdsBySession) state.liveIdsBySession = new Map();
  const prevLiveIds = state.liveIdsBySession.get(sessionScrollKey) || new Set();
  state.liveIdsBySession.set(sessionScrollKey, liveIdsNow);
  const endedLiveIds = enteredNewSession ? [] : [...prevLiveIds].filter((id) => !liveIdsNow.has(id));
  const startedLiveIds = enteredNewSession ? [] : [...liveIdsNow].filter((id) => !prevLiveIds.has(id));
  const scrollIntent = resolveSessionScrollIntent({
    enteredNewSession,
    endedLiveCount: endedLiveIds.length,
    sticky: state.sessionStickyBottom,
  });
  if (scrollIntent.clearAnchor) state.summaryAnchor = null;
  if (scrollIntent.setAnchor) {
    state.summaryAnchor = { taskIds: endedLiveIds, since: Date.now(), baseSeq: null };
  }
  const syncScrollBottomBtn = () => {
    if (!sessionScrollEl || !scrollBottomBtn) return;
    const dist = sessionScrollEl.scrollHeight - sessionScrollEl.scrollTop - sessionScrollEl.clientHeight;
    const canScroll = sessionScrollEl.scrollHeight > sessionScrollEl.clientHeight + 48;
    const show = canScroll && dist > 48 && !state.sessionStickyBottom;
    scrollBottomBtn.classList.toggle('hidden', !show);
  };
  let bottomRafId = null;
  let bottomSettleTimer = null;
  const applyBottomNow = () => {
    if (!sessionScrollEl || !state.sessionStickyBottom || sessionScrollEl._userScrolled) return;
    sessionScrollEl._programmaticUntil = Date.now() + 280;
    sessionScrollEl.scrollTop = sessionScrollEl.scrollHeight;
    syncScrollBottomBtn();
  };
  const scrollSessionToBottom = (smooth = false) => {
    if (!sessionScrollEl) return;
    sessionScrollEl._programmaticUntil = Date.now() + 280;
    sessionScrollEl._userScrolled = false;
    if (smooth && typeof sessionScrollEl.scrollTo === 'function') {
      sessionScrollEl.scrollTo({ top: sessionScrollEl.scrollHeight, behavior: 'smooth' });
      syncScrollBottomBtn();
      return;
    }
    applyBottomNow();
    if (bottomRafId != null && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(bottomRafId);
    if (bottomSettleTimer != null) clearTimeout(bottomSettleTimer);
    if (typeof requestAnimationFrame === 'function') {
      bottomRafId = requestAnimationFrame(() => {
        bottomRafId = null;
        applyBottomNow();
      });
    }
    bottomSettleTimer = setTimeout(() => {
      bottomSettleTimer = null;
      applyBottomNow();
    }, 120);
  };
  const maxMsgSeq = () => [...chatFeedEl.querySelectorAll('.msg[data-msg-seq]')]
    .reduce((acc, el) => Math.max(acc, Number(el.getAttribute('data-msg-seq')) || 0), 0);
  // Anchor phase: put the START of the just-finished summary at the viewport top once.
  // Hold phase: stay there until newer content (SSE) or a new live run arrives, then follow bottom.
  const applySummaryAnchor = () => {
    const a = state.summaryAnchor;
    if (!a || !sessionScrollEl) return false;
    if (a.baseSeq === null) {
      let target = null;
      for (const id of a.taskIds) {
        for (const tpl of SESSION_SUMMARY_ANCHOR_SELECTORS) {
          target = chatFeedEl.querySelector(tpl.replace('{id}', id));
          if (target) break;
        }
        if (target) break;
      }
      if (!target) {
        if (Date.now() - a.since > SESSION_SUMMARY_ANCHOR_WAIT_MS) state.summaryAnchor = null;
        return false;
      }
      const delta = target.getBoundingClientRect().top - sessionScrollEl.getBoundingClientRect().top;
      sessionScrollEl._programmaticUntil = Date.now() + 280;
      sessionScrollEl._userScrolled = false;
      sessionScrollEl.scrollTop += delta - 8;
      a.baseSeq = maxMsgSeq();
      const dist = sessionScrollEl.scrollHeight - sessionScrollEl.scrollTop - sessionScrollEl.clientHeight;
      state.sessionStickyBottom = dist <= 48;
      state.sessionStickToBottom = state.sessionStickyBottom;
      requestAnimationFrame(() => {
        syncScrollBottomBtn();
      });
      return true;
    }
    if (maxMsgSeq() > a.baseSeq || startedLiveIds.length > 0) {
      state.summaryAnchor = null;
      state.sessionStickyBottom = true;
      state.sessionStickToBottom = true;
      return false;
    }
    return true;
  };
  const settleSessionScroll = () => {
    if (state.pendingPrependScroll && sessionScrollEl) {
      const { prevScrollHeight, prevScrollTop } = state.pendingPrependScroll;
      state.pendingPrependScroll = null;
      sessionScrollEl._programmaticUntil = Date.now() + 200;
      sessionScrollEl.scrollTop = prevScrollTop + Math.max(0, sessionScrollEl.scrollHeight - prevScrollHeight);
      syncScrollBottomBtn();
      return;
    }
    if (applySummaryAnchor()) {
      syncScrollBottomBtn();
      return;
    }
    if (state.sessionStickyBottom) scrollSessionToBottom(false);
    else syncScrollBottomBtn();
  };
  chatFeedEl._settleSessionScroll = settleSessionScroll;
  if (typeof ResizeObserver === 'function' && chatFeedEl.dataset.resizeBound !== '1') {
    chatFeedEl.dataset.resizeBound = '1';
    new ResizeObserver(() => {
      if (state.sessionStickyBottom || state.summaryAnchor) chatFeedEl._settleSessionScroll?.();
    }).observe(chatFeedEl);
  }
  if (sessionScrollEl && sessionScrollEl.dataset.stickyBottomBound !== '1') {
    sessionScrollEl.dataset.stickyBottomBound = '1';
    const markUserScroll = () => {
      sessionScrollEl._userScrolled = true;
      state.sessionInitialPinUntil = 0;
    };
    sessionScrollEl.addEventListener('wheel', markUserScroll, { passive: true });
    sessionScrollEl.addEventListener('touchmove', markUserScroll, { passive: true });
    sessionScrollEl.addEventListener('pointerdown', markUserScroll, { passive: true });
    sessionScrollEl.addEventListener('scroll', () => {
      if (Date.now() < Number(sessionScrollEl._programmaticUntil || 0) && !sessionScrollEl._userScrolled) {
        return;
      }
      if (Date.now() < Number(state.sessionInitialPinUntil || 0) && !sessionScrollEl._userScrolled) {
        state.sessionStickyBottom = true;
        state.sessionStickToBottom = true;
        return;
      }
      const dist = sessionScrollEl.scrollHeight - sessionScrollEl.scrollTop - sessionScrollEl.clientHeight;
      state.sessionStickyBottom = dist <= 48;
      state.sessionStickToBottom = state.sessionStickyBottom;
      sessionScrollEl._userScrolled = false;
      syncScrollBottomBtn();
      if (
        !state.sessionStickyBottom
        && !state.selectedTaskId
        && sessionScrollEl.scrollTop <= SESSION_HISTORY_WINDOW_POLICY.scrollTopTriggerPx
        && state.agentKey
      ) {
        void loadOlderChatMessages(state.agentKey, { auto: false });
      }
    }, { passive: true });
  }
  if (scrollBottomBtn && scrollBottomBtn.dataset.jumpBottomBound !== '1') {
    scrollBottomBtn.dataset.jumpBottomBound = '1';
    scrollBottomBtn.addEventListener('click', () => {
      state.sessionStickyBottom = true;
      state.sessionStickToBottom = true;
      state.sessionInitialPinUntil = 0;
      scrollBottomBtn.classList.add('hidden');
      scrollSessionToBottom(true);
      const liveList = document.querySelector('#focused-task-journal-stream .live-stream-list');
      if (liveList) liveList.scrollTop = liveList.scrollHeight;
    });
  }

  if (chatFeedEl.dataset.lastHtml !== itemsHtml) {
    const prevContainer = document.getElementById('focused-task-journal-stream');
    const prevTid = prevContainer?.getAttribute('data-journal-task');
    const prevListEl = prevContainer?.querySelector('.live-stream-list');
    if (prevTid && prevListEl) {
      const nearBot = (prevListEl.scrollHeight - prevListEl.scrollTop - prevListEl.clientHeight) < 36;
      state.liveStreamScrollByTask.set(prevTid, { top: prevListEl.scrollTop, nearBottom: nearBot });
    }
    if (sessionScrollEl) sessionScrollEl._programmaticUntil = Date.now() + 280;
    chatFeedEl.dataset.lastHtml = itemsHtml;
    const chatFolds = captureFoldState(chatFeedEl);
    const shouldPreserveRootTop = !(enteredNewSession || state.sessionStickyBottom || state.pendingPrependScroll);
    const chatScroll = captureScrollState(chatFeedEl);
    chatFeedEl.innerHTML = itemsHtml;
    restoreFoldState(chatFeedEl, chatFolds);
    restoreScrollState(chatFeedEl, chatScroll, { restoreRootTop: shouldPreserveRootTop });
    restoreWaitingInputFocus(chatFeedEl, chatFocus);
    settleSessionScroll();
  } else if (enteredNewSession || state.summaryAnchor || state.pendingPrependScroll) {
    settleSessionScroll();
  } else {
    syncScrollBottomBtn();
  }
  chatFeedEl._lastRenderChatArgs = { agent, activeTasksEl };
  if (
    !focusedTask
    && agent?.key
    && state.messages.length > 0
    && historyMeta?.hasMoreBefore
    && !historyMeta.loadingOlder
    && Number(historyMeta.autoPrependedBatches || 0) < SESSION_HISTORY_WINDOW_POLICY.autoPrependBatches
  ) {
    const targetKey = agent.key;
    setTimeout(() => {
      void loadOlderChatMessages(targetKey, { auto: true });
    }, SESSION_HISTORY_WINDOW_POLICY.autoPrependDelayMs);
  }
  if (chatFeedEl.dataset.fullDirectiveBound !== '1') {
    chatFeedEl.dataset.fullDirectiveBound = '1';
    chatFeedEl.addEventListener('click', async (ev) => {
      const olderBtn = ev.target?.closest?.('button[data-load-older-chat]');
      if (olderBtn) {
        const ak = olderBtn.getAttribute('data-load-older-chat');
        if (ak) void loadOlderChatMessages(ak, { auto: false });
        return;
      }
      const rerender = () => {
        const latest = chatFeedEl._lastRenderChatArgs;
        if (latest?.agent) {
          delete chatFeedEl.dataset.lastHtml;
          renderChat(latest.agent, { chatFeedEl, activeTasksEl: latest.activeTasksEl });
        }
      };
      const resBtn = ev.target?.closest?.('button[data-toggle-full-result]');
      const resBody = !resBtn ? ev.target?.closest?.('[data-result-expandable="1"]') : null;
      if (resBtn || resBody) {
        if (resBody && (ev.target?.closest?.('a, button') || String(window.getSelection?.()?.toString?.() || '').trim())) {
          return;
        }
        const tid = (resBtn || resBody).getAttribute(resBtn ? 'data-toggle-full-result' : 'data-task-id');
        const ckptId = (resBtn || resBody).getAttribute('data-checkpoint-id') || '';
        if (!tid) return;
        const key = buildTaskResultCacheKey(tid, ckptId);
        ev.preventDefault();
        ev.stopPropagation();
        if (resBtn && expandedResultKeys.has(key)) {
          expandedResultKeys.delete(key);
          rerender();
          return;
        }
        const existingTask = state.tasksById?.get?.(tid)
          || state.allTasks?.find?.((item) => item?.taskId === tid)
          || null;
        const existingRaw = String(existingTask?.checkpoint?.compressed?.result || '').trim();
        let cachedFull = fullResultCache.get(key)
          || (!hasBackendTruncatedSuffix(existingRaw) ? extractFullTaskResultText(existingTask) : '');
        if (!cachedFull) {
          loadingResultKeys.add(key);
          resultErrorByKey.delete(key);
          rerender();
          const guard = captureNavGuard(state);
          try {
            const detail = await apiClient.getTask(tid);
            if (detail?.aborted || !isNavGuardCurrent(state, guard)) return;
            const fetchedTask = detail?.task || detail?.snapshot || null;
            if (!fetchedTask || fetchedTask.taskId !== tid) {
              throw new Error('未能获取完整任务内容');
            }
            const fullText = extractFullTaskResultText(fetchedTask);
            if (!fullText) {
              throw new Error('任务检查点暂无完整正文');
            }
            fullResultCache.set(key, fullText);
            const fetchedKey = buildTaskResultCacheKey(tid, fetchedTask.checkpoint?.checkpointId || '');
            fullResultCache.set(fetchedKey, fullText);
            commitUiStateDelta(state, 'task_patch', { tasks: [fetchedTask] });
            expandedResultKeys.add(fetchedKey);
            cachedFull = fullText;
          } catch (err) {
            resultErrorByKey.set(key, `读取完整内容失败：${err?.message || '未知错误'}`);
          } finally {
            loadingResultKeys.delete(key);
          }
          rerender();
          return;
        }
        fullResultCache.set(key, cachedFull);
        expandedResultKeys.add(key);
        resultErrorByKey.delete(key);
        rerender();
        return;
      }
      const btn = ev.target?.closest?.('button[data-toggle-full-directive]');
      const body = !btn ? ev.target?.closest?.('[data-expand-directive-body]') : null;
      const tid = btn?.getAttribute('data-toggle-full-directive') || body?.getAttribute('data-expand-directive-body');
      if (!tid) return;
      ev.preventDefault();
      ev.stopPropagation();
      if (btn && expandedDirectiveTasks.has(tid)) {
        expandedDirectiveTasks.delete(tid);
        rerender();
        return;
      }
      if (!fullDirectiveCache.has(tid)) {
        if (btn) {
          btn.disabled = true;
          btn.textContent = '加载全文中...';
        }
        const guard = captureNavGuard(state);
        try {
          const detail = await apiClient.getTask(tid);
          if (detail?.aborted || !isNavGuardCurrent(state, guard)) return;
          const fullText = String(detail?.task?.directive || detail?.task?.snapshot?.directive || '').trim();
          if (fullText) {
            fullDirectiveCache.set(tid, fullText);
          }
        } catch {
          if (btn) {
            btn.disabled = false;
            btn.textContent = '加载失败，重试';
          }
          return;
        }
      }
      if (fullDirectiveCache.has(tid)) {
        expandedDirectiveTasks.add(tid);
        rerender();
      }
    });
  }
  if (liveJournalTask) {
    const restoredContainer = document.getElementById('focused-task-journal-stream');
    const cached = state.focusedJournalHtmlByTask.get(liveJournalTask.taskId);
    const cachedHtml = typeof cached === 'string' ? cached : cached?.html;
    const cachedState = typeof cached === 'object' ? cached?.streamKey : null;
    const canRestoreCached = Boolean(
      restoredContainer
      && cachedHtml
      && (!cachedState || cachedState === liveJournalStreamState?.key),
    );
    if (canRestoreCached && restoredContainer.innerHTML !== cachedHtml) {
      restoredContainer.innerHTML = cachedHtml;
      if (cachedState) restoredContainer.dataset.lastStreamState = cachedState;
      const listEl = restoredContainer.querySelector('.live-stream-list');
      if (listEl) {
        bindLiveStreamScroll(listEl, liveJournalTask.taskId);
        const saved = state.liveStreamScrollByTask.get(liveJournalTask.taskId);
        if (saved && saved.top > 0) listEl.scrollTop = saved.top;
      }
    }
    void refreshFocusedTaskJournalStream([liveJournalTask.taskId]);
  }
  if (activeTasksEl) activeTasksEl.innerHTML = '';
  renderComposerQueueBar(agent);
  renderComposerTargetRef();
}
