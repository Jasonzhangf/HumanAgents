/**
 * Views layer: thin DOM/HTML shell for chat feed, live journal stream, and session scroll settling.
 * Pure stream coalescing, timeline boundary, and Live Zone decision circuits live in
 * `../../operators/session-stream-chips.js`.
 */

import { apiClient } from '../../api/client.js';
import { state, findCurrentSelection } from '../../state/store.js';
import { isCeoRole } from '../../operators/agent-identity.js';
import { commitUiStateDelta } from '../../operators/ui-state-dag.js';
import { isHumanApprovalRequired } from '../../operators/status-selector.js';
import { esc, renderRoleChipHtml } from '../../operators/task-tree.js';
import {
  MESSAGE_ACTION_ICON_TABLE,
  renderInlineEditCardHtml,
  renderMessageActionBarHtml,
  resolveMessageInteractionState,
} from '../../operators/message-interaction-table.js';
import { formatElapsed, formatElapsedChinese, renderMarkdown } from '../../operators/checkpoint-view.js';
import { rehydrateInlineMarkdownDeliverables } from '../../components/deliverable-renderer.js';
import { renderPresentationsHtml } from '../../components/present-renderer.js';
import {
  formatLastActivityText,
  renderLastActivityIsoSpanHtml,
} from '../../operators/task-activity.js';
import { captureFoldState, restoreFoldState } from '../../operators/fold-state.js';
import { captureScrollState, restoreScrollState } from '../../operators/scroll-preserve.js';
import { createStickyScrollController } from '../../operators/chat-scroll.js';
import { deferIfEditing } from '../../operators/render-guard.js';
import {
  canRerunSessionMessage,
  isTaskActiveRun,
  isTaskRunning,
  isTaskSucceeded,
  resolveTaskStatusMeta,
  resolveTaskTimelineBannerMeta,
  SESSION_HISTORY_WINDOW_POLICY,
  sortTimelineItems,
  formatTimelineTimestamp,
} from '../../operators/op-table.js';
import {
  captureNavGuard,
  isNavGuardCurrent,
  resolveSessionScrollIntent,
  SESSION_SUMMARY_ANCHOR_SELECTORS,
  SESSION_SUMMARY_ANCHOR_WAIT_MS,
} from '../../operators/ui-route-table.js';
import {
  renderToolDiffHtml,
  renderToolReadPreviewHtml,
  formatModelTimingSummary,
  renderToolTimingBadgesHtml,
} from '../../operators/shell-tool.js';
import { renderTaskCardHtml } from '../../components/task-card.js';
import { renderTaskExecutionStatsBarHtml } from '../../operators/task-stats-format.js';
import {
  buildTaskResultCacheKey,
  extractFullTaskResultText,
  hasBackendTruncatedSuffix,
} from '../../operators/task-result-expand-chips.js';
import { renderCompactSessionTaskCardsHtml } from '../../components/live-delegated-feed.js';
import { renderEventCardHtml, renderNavBreadcrumbBar } from './task-header.js';
import {
  captureWaitingInputFocus,
  restoreWaitingInputFocus,
  renderComposerContextIndicator,
  renderComposerQueueBar,
  renderComposerTargetRef,
} from './composer-bar.js';
import {
  UiJournalStreamFoldChip,
  UiSessionChannelAndDispatchChip,
  UiSessionLiveZoneAndTimelineChip,
  coalesceLiveJournalEntries,
  isBlankVisualMessage,
  isInternalAgentSystemMessage,
  resolveSessionCompactDockVisibility,
  stripZeroWidth,
} from '../../operators/session-stream-chips.js';

export {
  coalesceLiveJournalEntries,
  isBlankVisualMessage,
  isInternalAgentSystemMessage,
  stripZeroWidth,
};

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

const LIVE_STEP_ICON_SVGS = {
  terminal: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2" y="3" width="12" height="10" rx="2"/><path d="M5 6.5L7 8.5L5 10.5"/><path d="M8.5 10.5H11"/></svg>',
  'file-read': '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 2.5h5.5L12.5 5.5V13a.8.8 0 0 1-.8.8H4.3a.8.8 0 0 1-.8-.8V3.3a.8.8 0 0 1 .5-.8z"/><path d="M9 2.5V6h3.5"/><path d="M5.8 8.5h4.4M5.8 11h3"/></svg>',
  'file-edit': '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10.8 2.8a1.5 1.5 0 0 1 2.1 2.1L6.2 11.6 3.2 12.4l.8-3 6.8-6.6z"/></svg>',
  search: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="7" cy="7" r="4.2"/><path d="M10.3 10.3L13.5 13.5"/></svg>',
  thinking: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="8" r="5.5"/><path d="M8 5.2v3l2 1.2"/></svg>',
  message: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 4.2A1.2 1.2 0 0 1 4.2 3h7.6A1.2 1.2 0 0 1 13 4.2v5.6a1.2 1.2 0 0 1-1.2 1.2H6.5L3.8 13v-2H4.2A1.2 1.2 0 0 1 3 9.8V4.2z"/></svg>',
  retry: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M13 7.5A5 5 0 0 0 4.3 4.7"/><path d="M3 3.2v2.4h2.4"/><path d="M3 8.5a5 5 0 0 0 8.7 2.8"/><path d="M13 12.8v-2.4h-2.4"/></svg>',
  error: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="8" r="5.5"/><path d="M8 5v3.5"/><circle cx="8" cy="11" r=".5" fill="currentColor"/></svg>',
  comment: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 5.5h8M4 8.5h5.5"/><rect x="2.2" y="2.8" width="11.6" height="9.2" rx="1.8"/></svg>',
  spinner: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M8 2.5a5.5 5.5 0 1 1-4.6 2.5"/></svg>',
  check: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3.5 8.3l3 3 6-6.2"/></svg>',
  tool: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9.8 3.2a3.2 3.2 0 0 0-3.9 4L2.8 10.3a1.2 1.2 0 0 0 1.7 1.7l3.1-3.1a3.2 3.2 0 0 0 4-3.9L9.8 6.8 8.2 5.2l1.6-2z"/></svg>',
  copy: '<svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="5.5" y="5.5" width="7.5" height="8" rx="1.3"/><path d="M3.5 10.5H3.2A1.2 1.2 0 0 1 2 9.3V3.2A1.2 1.2 0 0 1 3.2 2h6.1a1.2 1.2 0 0 1 1.2 1.2v.3"/></svg>',
};

function renderLiveStepIconSvg(iconKey, { spinning = false } = {}) {
  const svg = LIVE_STEP_ICON_SVGS[iconKey] || LIVE_STEP_ICON_SVGS.tool;
  return `<span class="live-step-svg${spinning ? ' is-spinning' : ''}">${svg}</span>`;
}

function renderConciseLiveSummaryHtml(liveSummary, metaHtml) {
  const summary = liveSummary || {};
  let elapsedHtml = '';
  if (summary.isActive && summary.startedAt) {
    elapsedHtml = `<span class="live-timer live-concise-elapsed" data-started-at="${esc(summary.startedAt)}" data-timer-format="zh">${esc(formatElapsedChinese(summary.startedAt))}</span>`;
  } else if (summary.isQueued) {
    elapsedHtml = '<span class="live-concise-elapsed">排队待执行</span>';
  } else if (summary.startedAt) {
    elapsedHtml = `<span class="live-concise-elapsed">${esc(formatElapsedChinese(summary.startedAt, summary.endedAt))}</span>`;
  } else {
    elapsedHtml = '<span class="live-concise-elapsed">执行状态</span>';
  }
  const spinning = Boolean(summary.isActive && (summary.iconKey === 'spinner' || summary.iconKey === 'retry'));
  const iconHtml = `<span class="live-concise-icon">${renderLiveStepIconSvg(summary.iconKey || 'tool', { spinning })}</span>`;
  const titleCls = summary.isActive ? 'live-stream-title is-shimmer' : 'live-stream-title';
  return `<summary class="live-stream-head live-concise-head">
    <div class="live-concise-elapsed-row">
      ${elapsedHtml}
      <span class="muted live-stream-meta">${metaHtml}</span>
    </div>
    <div class="live-concise-status-row">
      ${iconHtml}
      <span class="${titleCls}" title="${esc(summary.headline || '')}">${esc(summary.headline || '继续处理任务中')}</span>
      <span class="live-concise-chevron" aria-hidden="true"></span>
    </div>
  </summary>`;
}

function bindFocusedStreamToggle(container, jstreamKey) {
  if (!container || !jstreamKey || container.dataset.focusedToggleBound === jstreamKey) return;
  container.dataset.focusedToggleBound = jstreamKey;
  container.addEventListener('toggle', () => {
    if (!state.liveStreamOpenFolds) state.liveStreamOpenFolds = new Set();
    if (container.open) state.liveStreamOpenFolds.add(jstreamKey);
    else state.liveStreamOpenFolds.delete(jstreamKey);
  });
}

function renderActiveIntakeCardHtml(intake) {
  const plan = UiSessionChannelAndDispatchChip.evaluateIntake(intake);
  const attemptBadge = plan.showAttemptBadge
    ? `<span class="live-intake-attempt">第 ${plan.attemptNumber} 次尝试</span>`
    : '';
  const timerHtml = plan.startedAt
    ? `<span class="live-timer" data-started-at="${esc(plan.startedAt)}">${formatElapsed(plan.startedAt)}</span>`
    : '';
  const errHtml = plan.errorText
    ? `<div class="live-intake-error">${esc(plan.errorText)}</div>`
    : '';
  const stopBtnHtml = plan.requestId
    ? `<button type="button" class="btn-danger-sm live-intake-stop-btn" data-stop-intake-id="${esc(plan.requestId)}" title="停止本次接入处理">■ 停止</button>`
    : '';
  return `<div class="live-intake-card ${esc(plan.stageMeta.cls)}" data-intake-id="${esc(plan.requestId)}" data-intake-stage="${esc(plan.stageKey)}">
    <div class="live-intake-head">
      <span class="live-intake-head-left">
        <span class="pulse-dot"></span>
        <span class="live-intake-stage-pill">${esc(plan.stageMeta.label)}</span>
        ${attemptBadge}
      </span>
      <span class="live-intake-head-right">
        ${timerHtml}
        ${stopBtnHtml}
      </span>
    </div>
    ${plan.previewText ? `<div class="live-intake-text">${esc(plan.previewText)}</div>` : ''}
    ${errHtml}
  </div>`;
}

function renderMessageImagesHtml(images) {
  const msgImages = Array.isArray(images) ? images : [];
  if (msgImages.length === 0) return '';
  return `<div class="msg-images">${msgImages.map((img) => {
    const src = img.localPath ? apiClient.getRawFileUrl(img.localPath) : (img.url || img.dataUrl || '');
    return `<button type="button" class="msg-image-btn" title="点击查看大图"><img class="msg-image-thumb" src="${esc(src)}" alt="${esc(img.name || 'image')}" loading="lazy" /></button>`;
  }).join('')}</div>`;
}

function renderTaskConclusionCardHtml(cp, bodyHtml) {
  const milestoneRows = cp.steps.filter((s) => s.summary);
  const lineageHtml = cp.steps.length > 0
    ? `<div class="task-conclusion-lineage">
        <span class="task-conclusion-lineage-label">协作执行</span>
        <div class="task-conclusion-lineage-list">
          ${cp.steps.map((s) => `<span class="task-conclusion-step-chip ${s.stCls}" title="${esc(s.tooltip)}"><span>${s.icon}</span><span>${s.role ? `[${esc(s.role)}] ` : ''}${esc(s.title)}</span></span>`).join('')}
        </div>
      </div>`
    : '';
  const milestoneListHtml = milestoneRows.length > 0
    ? `<div class="task-conclusion-milestone-list">
        ${milestoneRows.map((s) => `<div class="task-conclusion-milestone-item ${s.stCls}"><span class="task-conclusion-milestone-head">${s.icon} ${s.role ? `[${esc(s.role)}] ` : ''}${esc(s.title)}</span><span class="task-conclusion-milestone-text">${esc(s.summary)}</span></div>`).join('')}
      </div>`
    : '';
  const summaryStripHtml = cp.showSummaryStrip
    ? `<div class="task-conclusion-summary-strip"><span class="task-conclusion-summary-label">结论摘要</span><span class="task-conclusion-summary-text">${esc(cp.summaryRaw)}</span></div>`
    : '';
  const detailBtnHtml = cp.taskId
    ? `<span class="task-conclusion-banner-actions" style="display:inline-flex;align-items:center;gap:6px;">
        <button type="button" class="subtle-btn task-conclusion-trace-btn" data-trace-task="${esc(cp.taskId)}">查看轨迹</button>
        <button type="button" class="subtle-btn task-conclusion-detail-btn" data-open-task-detail="${esc(cp.taskId)}">查看任务详情</button>
      </span>`
    : '';
  return {
    extraClass: ` msg-task-conclusion ${cp.outcomeMeta.cls}`,
    innerHtml: `
      <div class="task-conclusion-banner">
        <div class="task-conclusion-banner-left">
          <span class="task-conclusion-stamp">${cp.outcomeMeta.icon} ${esc(cp.outcomeMeta.label)}</span>
          <span class="task-conclusion-title" title="${esc(cp.title)}">${esc(cp.title)}</span>
          ${cp.deliveryLabel ? `<span class="task-conclusion-delivery-pill">${esc(cp.deliveryLabel)}</span>` : ''}
        </div>
        ${detailBtnHtml}
      </div>
      ${lineageHtml}
      ${milestoneListHtml}
      ${summaryStripHtml}
      ${bodyHtml}
      <div class="task-conclusion-footer">${esc(cp.outcomeMeta.footer)}</div>
    `,
  };
}

export function renderMessageHtml(m, { isLatestAssistant = true } = {}) {
  const plan = UiSessionChannelAndDispatchChip.evaluate({
    message: m,
    isLatestAssistant,
    selection: findCurrentSelection(),
    topology: { globalProjects: state.globalProjects || [], workspaces: state.workspaces || [] },
    allTasks: state.allTasks || [],
    tasks: state.tasks || [],
    debugState: {
      debugLocked: state.debugLocked,
      selectedRequestId: state.selectedRequestId,
      selectedUserSeq: state.selectedUserSeq,
      selectedTaskId: state.debugSelectedTaskId || state.selectedTaskId,
    },
    fallbackProjectId: state.projId || '',
  });
  const taskAttr = m.data?.taskId ? ` data-task-id="${esc(m.data.taskId)}"` : '';
  const seqAttr = typeof plan.seq === 'number' ? ` data-msg-seq="${plan.seq}"` : '';
  const userSeqAttr = plan.userSeq !== null ? ` data-user-seq="${plan.userSeq}"` : '';
  const reqIdAttr = plan.requestId ? ` data-request-id="${esc(plan.requestId)}"` : '';
  const focusClass = plan.isBoundMsg ? ' selected-focus' : '';
  const commonAttrs = `${taskAttr}${seqAttr}${userSeqAttr}${reqIdAttr}`;

  if (plan.kind === 'event_card') {
    return renderEventCardHtml(m, focusClass, commonAttrs);
  }
  if (plan.kind === 'session_boundary') {
    return `<div class="msg-session-divider${focusClass}"${seqAttr}><span class="msg-session-divider-line"></span><span class="msg-session-divider-pill">✦ 新会话 · ${esc(plan.label)}${plan.tsStr ? ` · ${esc(plan.tsStr)}` : ''}</span><span class="msg-session-divider-line"></span></div>`;
  }
  if (plan.kind === 'compaction') {
    return `<div class="msg assistant msg-compaction-card msg-side-left${focusClass}"${seqAttr}>
      <div class="msg-channel-bar is-left">
        <span class="msg-channel-pill is-self">记忆已压缩 · 已合并 ${plan.compactedCount} 条对话</span>
        ${plan.focus ? `<span class="msg-channel-sub">聚焦：${esc(plan.focus)}</span>` : ''}
      </div>
      <div class="md-body">${renderMarkdown(plan.content)}</div>
    </div>`;
  }
  if (plan.kind === 'incoming_agent') {
    const inc = plan.incoming;
    const jumpAttrs = inc.targetKey
      ? ` data-select-agent="${esc(inc.targetKey)}" data-proj-id="${esc(inc.meta.projId)}" data-scope-type="${esc(inc.meta.scopeType || 'workspace')}" data-nav-push="1"`
      : '';
    const copyBtnHtml = typeof plan.seq === 'number'
      ? `<div class="msg-action-bar is-user"><button type="button" class="msg-icon-btn" data-copy-seq="${plan.seq}" data-tooltip="复制" aria-label="复制"><span class="msg-icon-default">${MESSAGE_ACTION_ICON_TABLE.copy.svg}</span><span class="msg-icon-copied">${MESSAGE_ACTION_ICON_TABLE.check.svg}</span></button></div>`
      : '';
    const sourceDotHtml = inc.isRunning ? '<span class="pulse-dot"></span>' : '';
    const sourceTitle = `点击跳转到 ${esc(inc.cleanWs || inc.meta.agentName)} 交互 Agent${inc.isRunning ? `（推进中 · ${inc.liveCount}）` : ''}`;
    const sourceBtnHtml = `<button type="button" class="msg-user-source-quiet is-external msg-source-origin-quiet${inc.isRunning ? ' is-running' : ''}"${jumpAttrs} title="${sourceTitle}">${sourceDotHtml}<span>${esc(inc.sourceLabel || `外部派发 · ${inc.meta.agentName}`)}</span></button>`;
    const incTimeHtml = inc.formattedTime
      ? `<span class="msg-quiet-time" title="${esc(inc.rawIncomingTs)}">${esc(inc.formattedTime)}</span>`
      : '';
    const subjectHtml = inc.subject
      ? `<div class="msg-user-subject-line">${esc(inc.subject)}</div>`
      : '';
    return `<div class="msg user is-user-clean from-agent-msg msg-side-right${inc.isRunning ? ' is-source-running' : ''}${focusClass}"${commonAttrs}><div class="msg-user-top">${sourceBtnHtml}${incTimeHtml}</div><div class="msg-user-bubble">${subjectHtml}<div class="md-body">${renderMarkdown(inc.body)}</div></div>${copyBtnHtml}</div>`;
  }

  const isUserMsg = plan.role === 'user';
  const msgUi = resolveMessageInteractionState({
    isEditing: typeof plan.seq === 'number' && state.editingMsgSeq !== null && Number(state.editingMsgSeq) === Number(plan.seq),
    isSelected: typeof plan.seq === 'number' && state.selectedMsgSeq !== null && Number(state.selectedMsgSeq) === Number(plan.seq),
    isUserMessage: isUserMsg,
    canAct: Boolean(plan.canAct),
    moreMenuOpen: typeof plan.seq === 'number' && state.moreMenuMsgSeq !== null && Number(state.moreMenuMsgSeq) === Number(plan.seq),
  });
  const canEditMsg = isUserMsg && canRerunSessionMessage(plan);
  const actionBarHtml = renderMessageActionBarHtml({
    seq: plan.seq,
    role: isUserMsg ? 'user' : 'assistant',
    formattedTime: plan.formattedTs || '',
    rawTs: plan.rawTs || '',
    canAct: Boolean(plan.canAct),
    canEdit: canEditMsg,
    isVisible: msgUi.showActionBar,
    showMoreMenu: msgUi.showMoreMenu,
    esc,
  });
  const conclusionAttr = plan.isTaskConclusion && m.data?.taskId ? ` data-conclusion-task="${esc(m.data.taskId)}"` : '';
  const imagesHtml = renderMessageImagesHtml(m.data?.images);
  const presentationsHtml = renderPresentationsHtml(m.data?.presentations);
  const hideFallback = Boolean(m.data?.hideFallbackContent && presentationsHtml);
  const formalClass = plan.isFormalReport ? ' formal-report' : '';
  const plainClass = plan.isPlainAssistant ? ' is-plain-assistant' : (plan.isPlainWebUser ? ' is-plain-user' : '');
  const chMeta = plan.channelMeta;
  const sideClass = chMeta.side === 'right' ? ' msg-side-right' : ' msg-side-left';
  const tsHtml = plan.formattedTs
    ? `<span class="msg-channel-time" title="${esc(plan.rawTs)}">${plan.tsPrefix} ${esc(plan.formattedTs)}</span>`
    : '';
  const channelHeaderHtml = plan.showChannelHeader
    ? `<div class="msg-channel-bar ${chMeta.side === 'right' ? 'is-right' : 'is-left'}">
        <span class="msg-channel-pill${chMeta.side === 'left' ? ' is-self' : ''}${chMeta.isBugCenter ? ' is-bug-center' : ''}">${esc(chMeta.side === 'left' ? chMeta.actor : chMeta.channel)}</span>
        ${chMeta.side === 'left' ? `<span class="msg-channel-sub">${esc(chMeta.channel)}</span>` : ''}
        ${tsHtml}
      </div>`
    : '';
  const bodyHtml = plan.isCollapsedHistory
    ? `<div class="msg-history-preview md-body">${renderMarkdown(plan.historyPreview)}</div>
       <details class="msg-history-fold" data-fold-key="${esc(plan.histFoldKey)}">
         <summary class="msg-history-toggle">展开完整历史交付（${plan.content.length.toLocaleString()} 字）</summary>
         <div class="msg-history-full md-body">${renderMarkdown(plan.content)}</div>
       </details>`
    : `<div class="md-body">${renderMarkdown(plan.content)}</div>`;
  const conclusionCard = plan.conclusionPlan ? renderTaskConclusionCardHtml(plan.conclusionPlan, bodyHtml) : null;
  const contentBlockHtml = conclusionCard ? conclusionCard.innerHtml : bodyHtml;
  const conclusionClass = conclusionCard ? conclusionCard.extraClass : '';
  const effectiveBodyHtml = hideFallback ? '' : contentBlockHtml;
  if (isUserMsg) {
    const showExternalTop = Boolean(plan.isExternalDispatch || chMeta.isBugCenter);
    const sourceLabel = plan.userSourceLabel || chMeta.channel;
    const sourceQuietHtml = (showExternalTop && sourceLabel)
      ? `<span class="msg-user-source-quiet${chMeta.isBugCenter ? ' is-bug-center' : ''}${plan.isExternalDispatch ? ' is-external' : ''}">${esc(sourceLabel)}</span>`
      : '';
    const userTopHtml = (showExternalTop && sourceQuietHtml)
      ? `<div class="msg-user-top">${sourceQuietHtml}</div>`
      : '';
    if (msgUi.showEditCard) {
      return `<div class="msg ${esc(plan.role)} is-user-clean${formalClass}${plainClass}${conclusionClass}${sideClass}${focusClass}${msgUi.containerClass}"${taskAttr}${conclusionAttr}${seqAttr}${userSeqAttr}${reqIdAttr}>${renderInlineEditCardHtml({ seq: plan.seq, draftText: state.editingMsgDraft, esc })}</div>`;
    }
    return `<div class="msg ${esc(plan.role)} is-user-clean${formalClass}${plainClass}${conclusionClass}${sideClass}${focusClass}${msgUi.containerClass}"${taskAttr}${conclusionAttr}${seqAttr}${userSeqAttr}${reqIdAttr}>${userTopHtml}<div class="msg-user-bubble">${imagesHtml}${effectiveBodyHtml}${presentationsHtml}</div>${actionBarHtml}</div>`;
  }
  return `<div class="msg ${esc(plan.role)}${formalClass}${plainClass}${conclusionClass}${sideClass}${focusClass}${msgUi.containerClass}"${taskAttr}${conclusionAttr}${seqAttr}${userSeqAttr}${reqIdAttr}>${channelHeaderHtml}${imagesHtml}${effectiveBodyHtml}${presentationsHtml}${actionBarHtml}</div>`;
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
    const { rowsHtml, metaHtml, streamState, liveSummary } = buildTaskJournalStreamView(taskObj, entries);
    const jstreamKey = curContainer.getAttribute('data-fold-key') || `jstream:${targetTid}`;
    bindFocusedStreamToggle(curContainer, jstreamKey);
    const existingList = curContainer.querySelector('.live-stream-list');
    const existingMeta = curContainer.querySelector('.live-stream-meta');
    const liveStatsStripHtml = renderTaskExecutionStatsBarHtml(taskObj, {
      compact: true,
      showLiveTimer: true,
      extraClass: 'live-stream-stats-strip',
    });
    if (
      existingList
      && curContainer.dataset.lastRowsHtml === rowsHtml
      && curContainer.dataset.lastStreamState === streamState.key
      && curContainer.dataset.lastLiveHeadline === (liveSummary?.headline || '')
      && curContainer.dataset.lastStatsStripHtml === liveStatsStripHtml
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
    const nextStreamInner = `
        ${renderConciseLiveSummaryHtml(liveSummary, metaHtml)}
        ${liveStatsStripHtml}
        <div class="live-stream-list">${rowsHtml}</div>
      `;
    state.focusedJournalHtmlByTask.set(targetTid, { streamKey: streamState.key, html: nextStreamInner });
    curContainer.dataset.lastRowsHtml = rowsHtml;
    curContainer.dataset.lastMetaHtml = metaHtml;
    curContainer.dataset.lastStatsStripHtml = liveStatsStripHtml;
    curContainer.dataset.lastStreamState = streamState.key;
    curContainer.dataset.lastLiveHeadline = liveSummary?.headline || '';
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
      newList.scrollTop = wasNearBottom ? newList.scrollHeight : prevScrollTop;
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

export function buildTaskJournalStreamView(focusedTask, entries = [], opts = {}) {
  const plan = UiJournalStreamFoldChip.evaluate(focusedTask, entries, opts);
  const { streamState, effectiveActivityIso, readOnly } = plan;
  const activityLabel = (() => {
    if (!effectiveActivityIso) return '无活动';
    if (streamState.activityMode === 'live') {
      return `最近活动 ${formatLastActivityText(effectiveActivityIso, { prefix: '' })}`;
    }
    const tsLabel = formatTimelineTimestamp(effectiveActivityIso, 'smartToday');
    return tsLabel ? `止于 ${tsLabel}` : '无活动';
  })();

  if (!state.liveStreamOpenFolds) state.liveStreamOpenFolds = new Set();
  const openFolds = state.liveStreamOpenFolds;
  const renderStepCardHtml = ({
    foldKey = '',
    rowCls = 'is-tool',
    iconKey = 'tool',
    spinning = false,
    conciseTitle = '',
    conciseTitleHtml = '',
    metaSideHtml = '',
    kindLabel = 'step',
    secondaryTarget = '',
    bodyInnerHtml = '',
    timingHtml = '',
    statusCls = 'ok',
    statusLabel = '成功',
  }) => `<details class="live-step-item ${rowCls} is-${esc(statusCls)}" data-fold-key="${esc(foldKey)}"${openFolds.has(foldKey) ? ' open' : ''}>
    <summary class="live-step-row">
      <span class="live-step-icon">${renderLiveStepIconSvg(iconKey, { spinning })}</span>
      <span class="live-step-title" title="${esc(conciseTitle)}">${conciseTitleHtml || esc(conciseTitle)}</span>
      ${metaSideHtml}
      <span class="live-step-chevron" aria-hidden="true"></span>
    </summary>
    <div class="live-step-detail-card">
      <div class="live-step-card-head">
        <span class="live-step-card-kind">${esc(kindLabel)}</span>
        ${secondaryTarget ? `<span class="live-step-card-path" title="${esc(secondaryTarget)}">${esc(secondaryTarget)}</span>` : ''}
        ${readOnly ? '' : `<button type="button" class="live-step-copy-btn" data-copy-step-detail="${esc(foldKey)}" title="复制详情" aria-label="复制详情">${renderLiveStepIconSvg('copy')}</button>`}
      </div>
      <div class="live-step-card-body">${bodyInnerHtml}</div>
      <div class="live-step-card-foot">
        <span class="live-step-card-timing">${timingHtml}</span>
        <span class="live-step-card-status is-${esc(statusCls)}">${esc(statusLabel)}</span>
      </div>
    </div>
  </details>`;

  const renderRowHtml = (r) => {
    if (r.rowKind === 'reasoning') {
      return renderStepCardHtml({
        foldKey: r.foldKey,
        rowCls: 'is-reasoning',
        iconKey: r.iconKey || 'thinking',
        conciseTitle: r.conciseTitle || r.preview || '思考中',
        conciseTitleHtml: r.conciseTitleHtml || r.previewHtml || '',
        kindLabel: r.kindLabel || 'thinking',
        bodyInnerHtml: `<div class="live-reasoning-body md-body">${renderMarkdown(r.reasonText)}</div>`,
        statusCls: 'ok',
        statusLabel: r.statusLabel || '思考',
      });
    }
    if (r.rowKind === 'text') {
      const mtSummary = formatModelTimingSummary(r.modelTiming);
      const mtHtml = mtSummary ? `<div class="live-stream-text-meta">${esc(mtSummary)}</div>` : '';
      return `<div class="live-stream-text">${mtHtml}<div class="md-body">${renderMarkdown(r.text)}</div></div>`;
    }
    if (r.rowKind === 'tool') {
      const { resolved } = r;
      const timingHtml = renderToolTimingBadgesHtml(r.durationMs, r.modelTiming, r.isPending);
      const diffStatHtml = resolved.fileChange
        ? `<span class="tool-diff-stats">${resolved.fileChange.added > 0 ? `<span class="diff-stat-add">+${resolved.fileChange.added}</span>` : ''}${resolved.fileChange.removed > 0 ? `<span class="diff-stat-del">-${resolved.fileChange.removed}</span>` : ''}</span>`
        : (resolved.kind === 'read' && resolved.readInfo?.lines > 0
          ? `<span class="live-step-side-chip">${resolved.readInfo.lines} 行</span>`
          : '');
      let bodyInnerHtml = '';
      if ((resolved.kind === 'edit' || resolved.kind === 'write') && resolved.fileChange?.diff) {
        bodyInnerHtml = renderToolDiffHtml(resolved.fileChange, { readOnly });
        if (r.okFlag === false && r.outStr) {
          bodyInnerHtml += `<pre class="live-tool-out">${esc(r.outStr)}</pre>`;
        }
      } else if (resolved.kind === 'read' && r.okFlag !== false) {
        bodyInnerHtml = renderToolReadPreviewHtml(resolved.filePath, r.rawOutput, resolved.readInfo, { readOnly });
      } else {
        bodyInnerHtml = `<pre class="live-step-code">${esc(r.argStr)}</pre>${r.outStr ? `<pre class="live-tool-out">${esc(r.outStr)}</pre>` : ''}`;
      }
      return renderStepCardHtml({
        foldKey: r.foldKey,
        rowCls: `is-tool`,
        iconKey: r.iconKey || 'tool',
        spinning: Boolean(r.isPending),
        conciseTitle: r.conciseTitle || r.headlineText || r.badgeLabel,
        metaSideHtml: diffStatHtml,
        kindLabel: r.kindLabel || r.badgeLabel,
        secondaryTarget: r.secondaryTarget || '',
        bodyInnerHtml,
        timingHtml,
        statusCls: r.statusCls || 'ok',
        statusLabel: r.statusLabel || '成功',
      });
    }
    if (r.rowKind === 'waiting') {
      return `<div class="${r.bubbleMeta.bubbleCls}"><span class="${r.bubbleMeta.tagCls}">${esc(r.bubbleMeta.defaultLabel)}${r.askTime ? ` · ${esc(r.askTime)}` : ''}</span><div class="md-body">${renderMarkdown(r.questionText)}</div></div>`;
    }
    if (r.rowKind === 'input') {
      const inputImages = r.inputImages;
      const imgsHtml = renderMessageImagesHtml(inputImages);
      const bodyHtml = r.rawText ? `<div class="md-body">${renderMarkdown(r.rawText)}</div>` : '';
      return `<div class="${r.bubbleMeta.bubbleCls}"><span class="${r.bubbleMeta.tagCls}">${esc(r.uiTagLabel)}${r.steerTime ? ` · ${esc(r.steerTime)}` : ''}</span>${imgsHtml}${bodyHtml}</div>`;
    }
    const detailsText = Array.isArray(r.details) ? r.details.filter(Boolean).join('\n') : '';
    const detailHtml = detailsText ? `<pre class="live-step-code">${esc(detailsText)}</pre>` : '<div class="muted" style="font-size:11.5px;">无额外详情</div>';
    const alertCls = r.variant === 'retry-recovered' ? 'ok' : (r.variant === 'error' ? 'fail' : 'running');
    return renderStepCardHtml({
      foldKey: r.foldKey || '',
      rowCls: `is-alert`,
      iconKey: r.iconKey || 'retry',
      spinning: r.variant === 'retry-active',
      conciseTitle: r.conciseTitle || r.headline || r.kind,
      metaSideHtml: r.metaText ? `<span class="live-step-side-chip">${esc(r.metaText)}</span>` : '',
      kindLabel: r.kindLabel || 'alert',
      bodyInnerHtml: detailHtml,
      timingHtml: r.metaText ? esc(r.metaText) : '',
      statusCls: alertCls,
      statusLabel: r.statusLabel || '重试中',
    });
  };

  const emptyFallback = plan.emptyMode === 'queued'
    ? `<div class="muted" style="font-size:11.5px;">排队待执行${plan.queuedAtLabel ? `（入队于 ${esc(plan.queuedAtLabel)}）` : ''}${plan.modelHint ? ` · ${esc(plan.modelHint)}` : ''}</div>`
    : (plan.emptyMode === 'streaming'
      ? `<div class="muted" style="font-size:11.5px;">等待模型与工具响应中…${plan.modelHint ? `（${esc(plan.modelHint)} · 调用 ${plan.liveCalls} 次 · Token ${esc(plan.liveTokFormatted)}${plan.liveCacheStr ? ` · 缓存 ${esc(plan.liveCacheStr)}` : ''}）` : ''}</div>`
      : '<div class="muted" style="font-size:11.5px;">暂无执行记录</div>');
  const rowsHtml = plan.visibleRowPlans.map(renderRowHtml).join('') || emptyFallback;
  const liveActivityHtml = (streamState.activityMode === 'live' && effectiveActivityIso)
    ? renderLastActivityIsoSpanHtml(effectiveActivityIso, {
        taskId: focusedTask?.taskId || '',
        mode: 'executing',
        prefix: '最近活动 ',
        showClock: false,
        compact: false,
        waitingOnTimer: Boolean(focusedTask?.waitingOnTimer || focusedTask?.waitingOnManagedExec),
      })
    : esc(activityLabel);

  const metaParts = [activityLabel, plan.stepsPart];
  const metaHtmlParts = [liveActivityHtml, esc(plan.stepsPart)];
  if (plan.callsPart) {
    metaParts.push(plan.callsPart);
    metaHtmlParts.push(esc(plan.callsPart));
  }
  if (plan.liveModel) {
    metaParts.push(plan.liveModel);
    metaHtmlParts.push(esc(plan.liveModel));
  }
  return {
    rowsHtml,
    metaText: metaParts.join(' · '),
    metaHtml: metaHtmlParts.join(' · '),
    stepCount: plan.stepCount,
    liveModel: plan.liveModel,
    liveProv: plan.liveProv,
    liveSummary: plan.liveSummary,
    streamState,
  };
}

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
  scrollCtrl.bind();
  const { proj } = findCurrentSelection();
  const historyMeta = agent?.key ? state.chatHistoryMetaByAgent?.get?.(agent.key) : null;
  const cachedDesigns = state.designsByProject?.get?.(isCeoRole(agent) ? 'global' : (proj?.id || state.projId || '')) || [];
  const isNarrowViewport = typeof window !== 'undefined' && window.innerWidth <= 759;

  const plan = UiSessionLiveZoneAndTimelineChip.evaluate({
    agent,
    proj,
    messages: state.messages || [],
    tasks: state.tasks || [],
    allTasks: state.allTasks || [],
    globalProjects: state.globalProjects || [],
    workspaces: state.workspaces || [],
    authoritativeProjection: state.authoritativeProjection,
    selectedTaskId: state.selectedTaskId,
    activeIntakes: state.activeIntakes || [],
    chatHistoryMeta: historyMeta,
    pendingRerunSeq: state.pendingRerunSeq,
    pendingRerunAgentKey: state.pendingRerunAgentKey,
    pendingIntakeStartedAt: state.pendingIntakeStartedAt,
    pendingText: state.pendingText || '',
    queuedPrompts: state.queuedPrompts || [],
    cachedDesigns,
    isNarrowViewport,
  });

  if (plan.missingFocusedTask) {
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
  if (plan.isImplicitView && plan.focusedTask && !state.selectedTaskId) {
    state.selectedTaskId = plan.focusedTask.taskId;
  }
  if (plan.isGroupOverview && !plan.focusedTask) {
    const groupList = Array.isArray(plan.groupInstances) ? plan.groupInstances : [];
    const liveCount = groupList.filter((t) => isTaskRunning(t) || isTaskActiveRun(t)).length;
    const cardsHtml = groupList.length > 0
      ? groupList.map((t) => {
          const isLive = isTaskRunning(t) || isTaskActiveRun(t);
          const statusMeta = resolveTaskStatusMeta(t);
          const brief = String(t.checkpoint?.summary || t.directive || '').replace(/\s+/g, ' ').trim();
          const shortBrief = brief.length > 140 ? `${brief.slice(0, 140)}…` : brief;
          const tsLabel = formatTimelineTimestamp(t.updatedAt || t.createdAt, 'dateMinute');
          return `<div class="live-timeline-card" style="padding:12px 14px;display:flex;flex-direction:column;gap:8px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
              <div style="display:flex;align-items:center;gap:8px;min-width:0;">
                <span class="${isLive ? 'pulse-dot' : 'step-dot'}"></span>
                ${renderRoleChipHtml(t, { fallbackRole: agent?.role || 'lead' })}
                <strong style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" title="${esc(t.title || t.taskId)}">${esc(t.title || t.taskId)}</strong>
              </div>
              <span class="muted" style="font-size:12px;white-space:nowrap;">${esc(t.semanticStage || statusMeta?.label || t.status || '')}${tsLabel ? ` · ${esc(tsLabel)}` : ''}</span>
            </div>
            ${shortBrief ? `<div class="muted" style="font-size:12.5px;line-height:1.5;">${esc(shortBrief)}</div>` : ''}
            <div style="display:flex;justify-content:flex-end;">
              <button type="button" class="subtle-btn" data-switch-sibling-task="${esc(t.taskId)}" data-agent-key="${esc(agent.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">进入实例会话 →</button>
            </div>
          </div>`;
        }).join('')
      : `<div class="msg system">当前分组暂无活跃实例，新任务派发后将在此列出。</div>`;
    const groupOverviewHtml = `${renderNavBreadcrumbBar()}
      <section class="session-group-overview" aria-label="分组实例目录" style="display:flex;flex-direction:column;gap:12px;padding:12px 4px;">
        <div class="session-board-jump-bar" style="margin:0;">
          <span class="session-board-jump-main">
            <span class="${liveCount > 0 ? 'pulse-dot' : 'step-dot'}"></span>
            <span>${esc(agent?.name || '分组')} · ${liveCount > 0 ? `运行中 ${liveCount} / ` : ''}共 ${groupList.length} 个实例</span>
          </span>
          <button type="button" class="subtle-btn" data-open-panel="board">查看任务看板 →</button>
        </div>
        ${cardsHtml}
      </section>`;
    delete chatFeedEl.dataset.lastHtml;
    chatFeedEl.innerHTML = groupOverviewHtml;
    if (activeTasksEl) activeTasksEl.innerHTML = '';
    return;
  }
  if (plan.isEmptySession) {
    delete chatFeedEl.dataset.lastHtml;
    chatFeedEl.innerHTML = `${renderNavBreadcrumbBar()}<div class="msg system">${esc(plan.emptyMsg)}</div>`;
    if (activeTasksEl) activeTasksEl.innerHTML = '';
    return;
  }

  const navBarHtml = renderNavBreadcrumbBar();
  const implicitRtBarHtml = plan.isImplicitView
    ? `<div class="implicit-rt-bar">
        <span class="muted">后台编排任务：</span>
        ${plan.implicitSwitchTasks.map((rt) => `
          <button type="button" class="subtle-btn ${state.selectedTaskId === rt.taskId ? 'active-rt' : ''}" data-switch-sibling-task="${esc(rt.taskId)}" data-agent-key="${esc(agent.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">
            ${renderRoleChipHtml(rt, { fallbackRole: 'lead' })}
            <span>${esc((rt.title || rt.taskId).slice(0, plan.implicitSwitchTitleChars))}${(rt.title || '').length > plan.implicitSwitchTitleChars ? '…' : ''} · ${esc(rt.semanticStage || rt.status)}</span>
          </button>
        `).join('')}
      </div>`
    : '';

  const syntheticCallerItems = plan.callerBubblePlans.map((cb) => {
    const t = cb.task;
    const upstreamJump = t.parentTaskId
      ? `<button type="button" class="subtle-btn" data-jump-callchain-task="${esc(t.parentTaskId)}">查看上游任务</button>`
      : `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>`;
    const callerTsHtml = cb.callerFormattedTs
      ? `<span class="msg-quiet-time" title="${esc(t.createdAt)}">${esc(cb.callerFormattedTs)}</span>`
      : '';
    const cachedFull = fullDirectiveCache.get(t.taskId);
    const isExpanded = expandedDirectiveTasks.has(t.taskId) && Boolean(cachedFull);
    const displayDirective = isExpanded ? cachedFull : cb.trimmedDirective;
    const toggleBtnHtml = isExpanded
      ? `<div style="margin-top:6px;"><button type="button" class="subtle-btn" data-toggle-full-directive="${esc(t.taskId)}" style="font-size:11.5px;padding:2px 8px;">收起全文 ▴</button></div>`
      : (cb.isTruncated
        ? `<div style="margin-top:6px;"><button type="button" class="subtle-btn" data-toggle-full-directive="${esc(t.taskId)}" style="font-size:11.5px;padding:2px 8px;">展开全文 ▾</button></div>`
        : '');
    const sourceBadgeHtml = `<span class="msg-user-source-quiet${cb.dispatchSource.isBugCenter ? ' is-bug-center' : ''} is-external">${esc(cb.dispatchSource.label)}</span>`;
    const html = `<div class="msg user caller-input is-user-clean msg-side-right" data-task-id="${esc(t.taskId)}">
      <div class="msg-user-top">
        <div class="msg-actions">${upstreamJump}</div>
        ${sourceBadgeHtml}
        ${callerTsHtml}
      </div>
      <div class="msg-user-bubble">
        <div class="md-body"${cb.isTruncated && !isExpanded ? ` data-expand-directive-body="${esc(t.taskId)}" style="cursor:pointer;" title="点击加载并展开完整全文"` : ''}>${renderMarkdown(displayDirective)}</div>
        ${toggleBtnHtml}
      </div>
    </div>`;
    return { kind: 'message', role: 'user', sortMs: cb.sortMs, order: -1, html };
  });

  const settledProseItems = (plan.settledProseUpdates || []).map((pu, idx) => ({
    kind: 'message',
    role: 'assistant',
    sortMs: pu.sortMs,
    order: idx,
    html: `<div class="msg assistant msg-side-left stable-prose-update is-plain-assistant" data-task-id="${esc(pu.taskId)}" data-prose-seq="${pu.seq}">
      <div class="md-body">${renderMarkdown(pu.text)}</div>
      ${pu.formattedTs ? `<div class="msg-footer-bar"><span class="msg-quiet-time" title="${esc(pu.ts)}">${esc(pu.formattedTs)}</span></div>` : ''}
    </div>`,
  }));

  const timeline = sortTimelineItems([
    ...plan.visibleMessages.map((m, idx) => ({
      kind: 'message',
      role: m.data?.role || 'system',
      sortMs: Date.parse(m.ts || '') || 0,
      order: idx,
      html: renderMessageHtml(m, { isLatestAssistant: m === plan.latestAssistantMsg }),
    })),
    ...settledProseItems,
    ...syntheticCallerItems,
    ...plan.timelineStableTasks.map((t, idx) => ({
      kind: 'task',
      role: 'task',
      isLive: false,
      sortMs: Math.max(0, (Date.parse(t.updatedAt || t.createdAt || '') || 0) - 1),
      order: idx,
      html: renderTaskCardHtml(t, plan.tasksWithSpokenConclusion.has(t.taskId), {
        expandLatestSummary: Boolean(plan.focusedTask || t.taskId === plan.latestStableTaskId),
        resultExpandState,
      }),
    })),
    ...plan.timelineLiveTasks
      .filter((t) => !(plan.liveJournalTask && t.taskId === plan.liveJournalTask.taskId && !isHumanApprovalRequired(t)))
      .map((t, idx) => {
        const bannerMeta = resolveTaskTimelineBannerMeta(t, isHumanApprovalRequired(t));
        return {
          kind: 'task',
          role: 'task',
          isLive: true,
          sortMs: Math.max(plan.latestTimelineMsgMs + 1, Date.parse(t.updatedAt || t.createdAt || '') || Date.now()),
          order: plan.timelineStableTasks.length + idx,
          html: `<div class="live-timeline-card"><div class="live-zone-head">${bannerMeta.dotHtml}<span>${esc(bannerMeta.label)}</span></div>${renderTaskCardHtml(t, plan.tasksWithSpokenConclusion.has(t.taskId), { expandLatestSummary: true, allowUserAction: plan.isUserFacingAgent, resultExpandState })}</div>`,
        };
      }),
  ]);

  const timelineParts = [];
  let lastTimelineMs = 0;
  for (const item of timeline) {
    const gapLabel = UiSessionChannelAndDispatchChip.formatTimeGap(lastTimelineMs, item.sortMs);
    if (gapLabel) {
      timelineParts.push(`<div class="timeline-divider"><span>${esc(gapLabel)}</span></div>`);
    }
    if (item.sortMs > 0) lastTimelineMs = item.sortMs;
    timelineParts.push(item.html);
  }

  const queuedFeedHtml = plan.agentQueuedItems.map((item, idx) => {
    const imgs = Array.isArray(item.images) && item.images.length > 0
      ? `<div class="msg-meta">附带 ${item.images.length} 张图片</div>`
      : '';
    return `<div class="msg user queued-msg" data-queued-msg-id="${esc(item.id)}">
      <div class="msg-meta">待派发 #${idx + 1} · ${esc(formatTimelineTimestamp(item.createdAt || item.updatedAt, 'time24'))} · Agent 忙碌中，空槽后自动发送</div>
      <div>${esc(item.text || '')}</div>
      ${imgs}
    </div>`;
  }).join('');

  const rerunPreviewHtml = plan.activePendingRerunSeq !== null
    ? `<div class="msg system rerun-pending-banner"><span class="pulse-dot"></span><span>已按 #${plan.activePendingRerunSeq} 截断后续 ${plan.rolledBackPreviewCount} 条历史，正在回退上下文并重新提交…</span></div>`
    : '';
  const pendingHtml = state.pendingIntakeStartedAt
    ? `${rerunPreviewHtml}${state.pendingText && !plan.alreadyPersisted ? `<div class="msg user is-user-clean is-plain-user msg-side-right"><div class="msg-user-top"><span class="msg-user-source-quiet">用户发送</span><span class="msg-quiet-time">${esc(formatTimelineTimestamp(new Date(state.pendingIntakeStartedAt), 'time24'))}</span></div><div class="msg-user-bubble"><div class="md-body">${esc(state.pendingText)}</div></div></div>` : ''}${!plan.useUnifiedLiveZone ? `<div class="msg system" style="display:flex;align-items:center;gap:6px;"><span class="pulse-dot"></span><span>正在解析并路由请求...</span><span class="live-timer" data-started-at="${new Date(state.pendingIntakeStartedAt).toISOString()}">0.0s</span></div>` : ''}`
    : '';

  const liveIntakesHtml = plan.liveIntakesList.map(renderActiveIntakeCardHtml).join('');
  const compactTaskPool = [
    ...(plan.useCompactDelegatedFeed ? (plan.delegatedLivePool || []) : []),
    ...(plan.surface.showRunningTaskCardsInLiveZone ? (plan.unifiedRunning || []) : []),
  ];
  const compactTaskCardsHtml = renderCompactSessionTaskCardsHtml(compactTaskPool, state.allTasks || [], { agent, proj });
  const relayedBodyHtml = plan.surface.showHumanApprovalCards
    ? plan.unifiedApprovals
        .map((t) => renderTaskCardHtml(t, false, { expandLatestSummary: true, allowUserAction: true, resultExpandState }))
        .join('')
    : '';
  const liveDesignsHtml = plan.surface.showRunningTaskCardsInLiveZone
    ? plan.runningDesignPlans.map((d) => `<div class="session-live-design-row">
      <span class="session-live-design-main"><span class="pulse-dot"></span><span class="board-role-pill">Design</span><strong title="${esc(d.title)}">${esc(d.shortTitle)}</strong><span class="muted">${esc(d.statusLabel)}</span></span>
      <button type="button" class="subtle-btn" data-open-design-from-session="${esc(d.designId)}" data-project-id="${esc(d.projectId)}">进入 Design →</button>
    </div>`).join('')
    : '';

  const dockVisibility = resolveSessionCompactDockVisibility({
    hasCompactCards: Boolean(compactTaskCardsHtml),
    showBoardJumpBar: Boolean(plan.surface.showBoardJumpBar),
    hasBoardJumpParts: plan.boardJumpParts.length > 0,
  });
  const boardJumpBarHtml = dockVisibility.renderBoardJumpBar
    ? `<div class="session-board-jump-bar" aria-label="任务看板入口">
        <span class="session-board-jump-main">
          <span class="pulse-dot"></span>
          <span>Board · ${esc(plan.boardJumpParts.join(' · '))}</span>
        </span>
        <button type="button" class="subtle-btn" data-open-panel="board">查看任务看板 →</button>
      </div>`
    : '';
  const liveBodyHtml = liveIntakesHtml + relayedBodyHtml + liveDesignsHtml;
  const compactTaskDockHtml = dockVisibility.renderCompactDock
    ? `<section class="session-compact-tasks-dock" data-compact-session-tasks-dock="1" aria-label="进行中任务入口">${compactTaskCardsHtml}</section>`
    : '';

  const archiveBarHtml = !plan.focusedTask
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

  const { liveJournalTask, liveJournalStreamState } = plan;
  const jstreamKey = liveJournalTask ? `jstream:${liveJournalTask.taskId}` : '';
  const shouldOpenStream = Boolean(jstreamKey && state.liveStreamOpenFolds.has(jstreamKey));
  const placeholderSummary = liveJournalTask
    ? UiJournalStreamFoldChip.deriveLiveSummary([], liveJournalStreamState, liveJournalTask)
    : null;
  const placeholderStatsStrip = liveJournalTask
    ? renderTaskExecutionStatsBarHtml(liveJournalTask, { compact: true, showLiveTimer: true, extraClass: 'live-stream-stats-strip' })
    : '';
  const focusedJournalPlaceholder = liveJournalTask
    ? `<details class="task-live-stream is-concise" id="focused-task-journal-stream" data-journal-task="${esc(liveJournalTask.taskId)}" data-stream-state="${esc(liveJournalStreamState.key)}" data-fold-key="${esc(jstreamKey)}"${shouldOpenStream ? ' open' : ''}>${renderConciseLiveSummaryHtml(placeholderSummary, '加载中…')}${placeholderStatsStrip}<div class="live-stream-list"></div></details>`
    : '';
  const includeJournalInLiveZone = Boolean(
    plan.useUnifiedLiveZone && focusedJournalPlaceholder && (Boolean(liveBodyHtml.trim()) || Boolean(liveJournalTask)),
  );
  const unifiedLiveBodyHtml = liveBodyHtml + (includeJournalInLiveZone ? focusedJournalPlaceholder : '');
  const hasLiveCardContent = Boolean(unifiedLiveBodyHtml.trim());
  const liveZoneDotHtml = plan.hasBusyInLiveZone ? '<span class="pulse-dot"></span>' : '<span class="step-dot"></span>';
  const liveZoneFoldKey = `livezone:${agent?.key || 'session'}`;
  const liveZoneHtml = boardJumpBarHtml + (hasLiveCardContent
    ? `<details class="live-zone" data-fold-key="${esc(liveZoneFoldKey)}"${plan.liveZoneOpen ? ' open' : ''} aria-label="会话待处理项">
        <summary class="live-zone-head live-zone-toggle">
          <span class="live-zone-head-left"><span class="live-fold-chevron" aria-hidden="true"></span>${liveZoneDotHtml}<span>${esc(plan.liveZoneTitle)}</span></span>
          <span class="live-zone-fold-hint" aria-hidden="true"></span>
        </summary>
        <div class="live-zone-body">${unifiedLiveBodyHtml}</div>
      </details>`
    : '');
  const trailingJournalHtml = includeJournalInLiveZone ? '' : focusedJournalPlaceholder;
  const activeHistoryMeta = !plan.focusedTask && agent?.key ? historyMeta : null;
  const loadOlderBarHtml = activeHistoryMeta?.hasMoreBefore
    ? `<div class="session-history-top-bar"><button type="button" class="subtle-btn session-load-older-btn" data-load-older-chat="${esc(agent.key)}"${activeHistoryMeta.loadingOlder ? ' disabled' : ''}>${activeHistoryMeta.loadingOlder ? '正在向上加载更早消息…' : '↑ 加载更早消息'}</button></div>`
    : '';
  const itemsHtml = navBarHtml + implicitRtBarHtml + archiveBarHtml + loadOlderBarHtml + timelineParts.join('') + queuedFeedHtml + pendingHtml + liveZoneHtml + trailingJournalHtml + compactTaskDockHtml;
  const chatFocus = captureWaitingInputFocus(chatFeedEl);
  if (deferIfEditing(chatFeedEl, () => renderChat(agent, { chatFeedEl, activeTasksEl }))) {
    return;
  }

  const sessionScrollEl = document.getElementById('session-scroll');
  const scrollBottomBtn = document.getElementById('session-scroll-bottom-btn');
  const sessionScrollKey = `${agent?.key || ''}:${plan.focusedTask?.taskId || 'main'}`;
  const enteredNewSession = state.lastSessionScrollKey !== sessionScrollKey;
  if (enteredNewSession) {
    state.lastSessionScrollKey = sessionScrollKey;
    state.sessionStickyBottom = true;
    state.sessionStickToBottom = true;
    state.sessionInitialPinUntil = Date.now() + 900;
    state.pendingPrependScroll = null;
    if (sessionScrollEl) sessionScrollEl._userScrolled = false;
    if (activeHistoryMeta) activeHistoryMeta.autoPrependedBatches = 0;
  } else if (typeof state.sessionStickyBottom !== 'boolean') {
    state.sessionStickyBottom = true;
    state.sessionStickToBottom = true;
  }
  const { liveIdsNow } = plan;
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
      requestAnimationFrame(() => { syncScrollBottomBtn(); });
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
      if (Date.now() < Number(sessionScrollEl._programmaticUntil || 0) && !sessionScrollEl._userScrolled) return;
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
        state.sessionStickyBottom
        && !state.selectedTaskId
        && state.agentKey
        && Array.isArray(state.messages)
        && state.messages.length > SESSION_HISTORY_WINDOW_POLICY.maxPinnedWindowMessages
      ) {
        const trimmed = state.messages.slice(-SESSION_HISTORY_WINDOW_POLICY.maxPinnedWindowMessages);
        state.messages = trimmed;
        const meta = state.chatHistoryMetaByAgent?.get?.(state.agentKey);
        if (meta) {
          meta.hasMoreBefore = true;
          const firstSeq = Number(trimmed[0]?.seq || 0);
          if (firstSeq > 0) meta.oldestSeq = firstSeq;
        }
      }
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
    rehydrateInlineMarkdownDeliverables(chatFeedEl);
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
    !plan.focusedTask
    && agent?.key
    && state.messages.length > 0
    && activeHistoryMeta?.hasMoreBefore
    && !activeHistoryMeta.loadingOlder
    && Number(activeHistoryMeta.autoPrependedBatches || 0) < SESSION_HISTORY_WINDOW_POLICY.autoPrependBatches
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
      const copyStepBtn = ev.target?.closest?.('button[data-copy-step-detail]');
      if (copyStepBtn) {
        ev.preventDefault();
        ev.stopPropagation();
        const card = copyStepBtn.closest('.live-step-detail-card');
        const textToCopy = String(
          card?.querySelector('.live-step-card-body')?.textContent
          || card?.textContent
          || '',
        ).trim();
        const prevTitle = copyStepBtn.getAttribute('title') || '复制详情';
        if (textToCopy && navigator?.clipboard?.writeText) {
          try {
            await navigator.clipboard.writeText(textToCopy);
            copyStepBtn.classList.add('is-copied');
            copyStepBtn.setAttribute('title', '已复制');
          } catch (err) {
            console.warn('[message-list] clipboard write failed:', err);
            copyStepBtn.setAttribute('title', '复制失败');
          }
          setTimeout(() => {
            copyStepBtn.classList.remove('is-copied');
            copyStepBtn.setAttribute('title', prevTitle);
          }, 1200);
        }
        return;
      }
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
            if (!fetchedTask || fetchedTask.taskId !== tid) throw new Error('未能获取完整任务内容');
            const fullText = extractFullTaskResultText(fetchedTask);
            if (!fullText) throw new Error('任务检查点暂无完整正文');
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
          if (fullText) fullDirectiveCache.set(tid, fullText);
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
    if (restoredContainer) {
      bindFocusedStreamToggle(restoredContainer, jstreamKey);
    }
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
  renderComposerContextIndicator(agent);
  renderComposerTargetRef();
}
