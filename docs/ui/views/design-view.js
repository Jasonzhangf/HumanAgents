/**
 * Views layer: thin HTML & DOM-action shell for Multi-Model Collaborative Design Mode (`Design` tab).
 * Pure session control, panelist allocation, round feed projection, and deliverable state circuits
 * live in `../operators/graph-design-chips.js`.
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectName } from '../state/store.js';
import { esc, formatTimelineTime } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import { createStickyScrollController } from '../operators/chat-scroll.js';
import { bindActionTable } from '../operators/dom-action-table.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { captureNavGuard, isNavGuardCurrent } from '../operators/ui-route-table.js';
import {
  isOpEnabled,
  renderOpButtons,
  resolveDesignStatusDisplay,
  isDesignStatus,
  isTaskStatus,
} from '../operators/op-table.js';
import {
  DESIGN_EFFORT_OPTION_TABLE,
  UiDesignRoundFeedAndResultChip,
  UiDesignSessionControlChip,
  canEditDesignModels,
  formatDesignElapsedSince,
  getProviderModels,
  isLongMarkdown,
  resolveDesignMessageSubmitPlan,
} from '../operators/graph-design-chips.js';

export { canEditDesignModels, resolveDesignMessageSubmitPlan };

let boundListener = null;
let boundProvidersListener = null;
let activeController = null;
let elapsedTimerId = null;

const ICON_AUTHOR = '<svg class="design-role-svg is-author-svg" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11.5 2.5a1.77 1.77 0 0 1 2.5 2.5L6.2 12.8l-3.4.9.9-3.4L11.5 2.5z"/><path d="M9.8 4.2l2 2"/></svg>';
const ICON_REVIEWER = '<svg class="design-role-svg is-reviewer-svg" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2.5 3.5h11a1 1 0 0 1 1 1v6.2a1 1 0 0 1-1 1H6.5l-3 2.3v-2.3h-1a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1z"/><path d="M5.5 7.5h5M5.5 9.6h3.2"/></svg>';
const THINKING_DOTS_HTML = '<span class="design-thinking-dots" aria-hidden="true"><span></span><span></span><span></span></span>';

const ROLE_VISUAL_TABLE = {
  author: { cls: 'is-author', icon: ICON_AUTHOR, miniBadge: '<span class="design-role-mini is-author">主笔·构建权</span>' },
  reviewer: { cls: 'is-reviewer', icon: ICON_REVIEWER, miniBadge: '<span class="design-role-mini is-reviewer">评审</span>' },
};

function wrapClampedBlock(clampKey, innerHtml, expandedKeys, sizeCls = '', isMd = false) {
  const isExpanded = expandedKeys?.has?.(clampKey);
  const cls = [sizeCls, isMd ? 'md-body' : ''].filter(Boolean).join(' ');
  return `
    <div class="design-clamp-wrap${isExpanded ? ' is-expanded' : ''}" data-clamp-key="${esc(clampKey)}">
      <div class="design-clamp-box${cls ? ` ${cls}` : ''}">${innerHtml}</div>
      <div class="design-clamp-bar">
        <button type="button" class="design-clamp-toggle" data-toggle-clamp="${esc(clampKey)}">${isExpanded ? '收起 ▴' : '展开全文 ▾'}</button>
      </div>
    </div>`;
}

function renderClampedMarkdown(clampKey, mdText, expandedKeys, opts = {}) {
  const bodyHtml = renderMarkdown(mdText || '');
  if (!isLongMarkdown(mdText, opts.maxChars ?? 360, opts.maxLines ?? 7)) {
    return `<div class="md-body">${bodyHtml}</div>`;
  }
  return wrapClampedBlock(clampKey, bodyHtml, expandedKeys, opts.sizeCls || '', true);
}

function renderClampedHtmlBlock(clampKey, innerHtml, approxLength, expandedKeys, opts = {}) {
  if (approxLength <= (opts.maxChars ?? 420)) return innerHtml;
  return wrapClampedBlock(clampKey, innerHtml, expandedKeys, opts.sizeCls || '', false);
}

function syncElapsedTimers(rootEl) {
  if (!rootEl?.isConnected) return;
  for (const el of rootEl.querySelectorAll('.design-live-elapsed[data-since]')) {
    el.textContent = formatDesignElapsedSince(el.dataset.since);
  }
}

function renderStatusBadge(status) {
  const meta = resolveDesignStatusDisplay(status);
  return `<span class="design-status-pill ${esc(meta.cls || '')}">${esc(meta.label || status || '未知')}</span>`;
}

function renderParticipantRowsHtml(providers, list, allowRemove = true) {
  const providerOpts = providers.map((p) => `<option value="${esc(p.id)}">${esc(p.label || p.id)} (${esc(p.id)})</option>`).join('');
  return list.map((m, idx) => {
    const prov = providers.find((p) => p.id === m.providerId) || providers[0];
    const models = getProviderModels(prov);
    const modelOpts = [
      ...(models.includes(m.model) || !m.model ? [] : [`<option value="${esc(m.model)}" selected>${esc(m.model)}</option>`]),
      ...models.map((mod) => `<option value="${esc(mod)}"${mod === m.model ? ' selected' : ''}>${esc(mod)}</option>`),
    ].join('');
    const effortOpts = DESIGN_EFFORT_OPTION_TABLE
      .map((e) => `<option value="${e.value}"${(m.effort || '') === e.value ? ' selected' : ''}>${e.label}</option>`)
      .join('');
    return `
      <div class="design-member-row" data-member-idx="${idx}" data-member-id="${esc(m.id || `agent-${idx + 1}`)}">
        <span class="design-member-idx">${idx + 1}</span>
        <input type="text" class="design-member-name-input" value="${esc(m.name)}" placeholder="成员名称" />
        <select class="design-member-provider-select" aria-label="选择 Provider">
          ${providers.map((p) => `<option value="${esc(p.id)}"${p.id === m.providerId ? ' selected' : ''}>${esc(p.label || p.id)}</option>`).join('') || providerOpts}
        </select>
        <select class="design-member-model-select" aria-label="选择模型">${modelOpts}</select>
        <select class="design-member-effort-select" aria-label="思考档位">${effortOpts}</select>
        ${allowRemove
          ? `<button type="button" class="subtle-btn design-remove-member-btn" ${list.length <= 3 ? 'disabled title="至少需要 3 位设计成员"' : ''}>移除</button>`
          : '<span></span>'}
      </div>`;
  }).join('');
}

function renderChatTurnCard({
  role,
  taskId = '',
  roundNum,
  participantId,
  senderName,
  avatarTitle,
  isThinking = false,
  metaExtrasHtml = '',
  traceLinkText = '查看推理过程 ›',
  bodyHtml,
}) {
  const rv = ROLE_VISUAL_TABLE[role];
  const traceAttrs = `${taskId ? `data-open-trace="${esc(taskId)}" ` : ''}data-trace-round="${roundNum}" data-trace-pid="${esc(participantId)}"`;
  return `
    <div class="design-chat-msg ${rv.cls}">
      <button type="button" class="design-chat-avatar ${rv.cls}${isThinking ? ' is-thinking-avatar' : ''}" ${traceAttrs} title="${esc(avatarTitle)}">${rv.icon}</button>
      <div class="design-chat-body">
        <div class="design-chat-meta">
          <button type="button" class="design-chat-sender" ${traceAttrs}>${esc(senderName)}</button>
          ${metaExtrasHtml}
          <button type="button" class="design-trace-link" ${traceAttrs}>${traceLinkText}</button>
        </div>
        ${bodyHtml}
      </div>
    </div>`;
}

function renderThinkingBodyHtml(role, traceAttrs, titleText, subText) {
  const rv = ROLE_VISUAL_TABLE[role];
  return `
    <div class="design-thinking-card ${rv.cls}" ${traceAttrs} style="cursor:pointer;">
      <div class="design-thinking-icon-wrap ${rv.cls}">${rv.icon}</div>
      <div class="design-thinking-copy">
        <div class="design-thinking-title"><span>${esc(titleText)}</span>${THINKING_DOTS_HTML}</div>
        <div class="design-thinking-sub"><span>${esc(subText)}</span></div>
      </div>
    </div>`;
}

function renderGroupChatFeed(session, expandedKeys) {
  const feedPlan = UiDesignRoundFeedAndResultChip.evaluate(session);
  if (feedPlan.emptyHint) {
    return `<div class="design-loading-hint">${esc(feedPlan.emptyHint)}</div>`;
  }
  return feedPlan.turns.map((turn) => {
    if (turn.kind === 'round_divider') {
      return `<div class="design-round-divider"><span>第 ${turn.roundNum} 轮 · 构建权：${esc(turn.authorName)}（${esc(turn.authorModel)}）</span></div>`;
    }
    if (turn.kind === 'author_summary') {
      const diffBadge = turn.hasDiffCounts
        ? `<span class="design-model-tag" style="color:#86efac;">+${turn.diffAdded}</span><span class="design-model-tag" style="color:#fca5a5;">-${turn.diffRemoved}</span>`
        : '';
      const diffBlock = turn.diffPreview
        ? `<details class="design-goal-box" style="margin-top:8px;">
             <summary>查看本轮补丁 Diff（+${turn.diffAdded} / -${turn.diffRemoved} 行）${turn.diffPath ? ` · <button type="button" class="design-trace-link" data-open-doc="${esc(turn.diffPath)}" style="margin-left:6px;">全屏查看 Diff</button>` : ''}</summary>
             <pre class="design-trace-pre">${esc(turn.diffPreview)}</pre>
           </details>`
        : '';
      return renderChatTurnCard({
        role: 'author',
        taskId: turn.taskId,
        roundNum: turn.roundNum,
        participantId: turn.authorId,
        senderName: turn.authorName,
        avatarTitle: `点击查看 ${turn.authorName} 第 ${turn.roundNum} 轮标准推理轨迹`,
        metaExtrasHtml: `
          ${ROLE_VISUAL_TABLE.author.miniBadge}
          <span class="design-model-tag">${esc(turn.authorProviderId)} / ${esc(turn.authorModel)}</span>
          ${diffBadge}
          <span class="design-chat-time">${esc(formatTimelineTime(turn.startedAt))}</span>
          ${turn.docPath ? `<button type="button" class="design-trace-link" data-open-doc="${esc(turn.docPath)}">预览共享 design.md</button>` : ''}`,
        bodyHtml: `<div class="design-chat-bubble is-author">
          <div class="design-draft-label">${ICON_AUTHOR}<span>v${turn.roundNum} 修订摘要</span></div>
          ${renderClampedMarkdown(turn.clampKey, turn.summaryMarkdown, expandedKeys, { maxChars: turn.clampMaxChars, maxLines: turn.clampMaxLines })}
          ${diffBlock}
        </div>`,
      });
    }
    if (turn.kind === 'author_thinking') {
      const traceAttrs = `${turn.taskId ? `data-open-trace="${esc(turn.taskId)}" ` : ''}data-trace-round="${turn.roundNum}" data-trace-pid="${esc(turn.authorId)}"`;
      return renderChatTurnCard({
        role: 'author',
        taskId: turn.taskId,
        roundNum: turn.roundNum,
        participantId: turn.authorId,
        senderName: turn.authorName,
        avatarTitle: `点击查看 ${turn.authorName} 实时推理与工具调用过程`,
        isThinking: true,
        traceLinkText: '查看实时推理过程 ›',
        metaExtrasHtml: `
          ${ROLE_VISUAL_TABLE.author.miniBadge}
          <span class="design-model-tag">${esc(turn.authorProviderId)} / ${esc(turn.authorModel)}</span>
          <span class="design-live-elapsed" data-since="${esc(turn.sinceIso)}">${esc(formatDesignElapsedSince(turn.sinceIso))}</span>`,
        bodyHtml: renderThinkingBodyHtml('author', traceAttrs, `正在思考并编辑共享设计文档 v${turn.roundNum}`, '持有本轮构建权（点击直接打开标准推理轨迹与 Checkpoint 视图）'),
      });
    }
    if (turn.kind === 'author_error') {
      return renderChatTurnCard({
        role: 'author',
        roundNum: turn.roundNum,
        participantId: turn.authorId,
        senderName: turn.authorName,
        avatarTitle: '查看错误与推理轨迹',
        metaExtrasHtml: '<span class="design-status-pill is-failed">主笔失败</span>',
        bodyHtml: `<div class="design-review-error">${esc(turn.errorText)}</div>`,
      });
    }
    if (turn.kind === 'review_turn') {
      const innerHtml = turn.errorText
        ? `<div class="design-review-error">${esc(turn.errorText)}</div>`
        : (turn.hasStructured
          ? turn.sections.map((sec) => `<div class="design-review-section"><div class="design-review-sec-title ${sec.cls}">${sec.title}</div><div class="md-body">${renderMarkdown(sec.markdown)}</div></div>`).join('')
          : `<div class="md-body">${renderMarkdown(turn.rawMarkdown)}</div>`);
      const wrapped = turn.errorText
        ? innerHtml
        : renderClampedHtmlBlock(turn.clampKey, innerHtml, turn.approxLength, expandedKeys, { maxChars: turn.clampMaxChars });
      return renderChatTurnCard({
        role: 'reviewer',
        taskId: turn.taskId,
        roundNum: turn.roundNum,
        participantId: turn.reviewerId,
        senderName: turn.reviewerName,
        avatarTitle: `点击查看 ${turn.reviewerName} 第 ${turn.roundNum} 轮标准推理轨迹`,
        metaExtrasHtml: `
          ${ROLE_VISUAL_TABLE.reviewer.miniBadge}
          <span class="design-verdict-pill ${turn.verdictCls}">${turn.verdictLabel}</span>
          <span class="design-model-tag">${esc(turn.providerId)} / ${esc(turn.model)}</span>
          <span class="design-chat-time">${esc(formatTimelineTime(turn.createdAt))}</span>`,
        bodyHtml: `<div class="design-chat-bubble is-reviewer ${turn.verdictCls}">${wrapped}</div>`,
      });
    }
    if (turn.kind === 'reviewer_thinking') {
      const liveAttrs = `${turn.taskId ? `data-open-trace="${esc(turn.taskId)}" ` : ''}data-trace-round="${turn.roundNum}" data-trace-pid="${esc(turn.participantId)}"`;
      return renderChatTurnCard({
        role: 'reviewer',
        taskId: turn.taskId,
        roundNum: turn.roundNum,
        participantId: turn.participantId,
        senderName: turn.participantName,
        avatarTitle: `点击查看 ${turn.participantName} 实时推理轨迹`,
        isThinking: true,
        traceLinkText: '查看实时推理过程 ›',
        metaExtrasHtml: `
          ${ROLE_VISUAL_TABLE.reviewer.miniBadge}
          <span class="design-model-tag">${esc(turn.providerId)} / ${esc(turn.model)}</span>
          <span class="design-live-elapsed" data-since="${esc(turn.sinceIso)}">${esc(formatDesignElapsedSince(turn.sinceIso))}</span>`,
        bodyHtml: renderThinkingBodyHtml('reviewer', liveAttrs, '正在思考并审阅共享文档与本轮 Diff', '持有当前评审推理权（点击直接打开标准推理轨迹与 Checkpoint 视图）'),
      });
    }
    if (turn.kind === 'reviewer_waiting') {
      return `
        <div class="design-waiting-card">
          <span class="design-role-icon-pill is-reviewer">${ICON_REVIEWER}<span>待评审</span></span>
          <span class="design-member-name">${esc(turn.participantName)}</span>
          <span class="design-model-tag">${esc(turn.model)}</span>
          <span class="design-waiting-note">等待移交推理权…</span>
        </div>`;
    }
    const labelPrefix = turn.isPendingNextRound ? '人类指导（将在下一轮生效）' : '人类指导';
    return `<div class="design-human-bubble"><div class="design-human-meta">${labelPrefix} · ${esc(formatTimelineTime(turn.createdAt))}</div><div class="md-body">${renderMarkdown(turn.content)}</div></div>`;
  }).join('');
}

function renderApprovedResultView(session, expandedKeys) {
  const res = UiDesignRoundFeedAndResultChip.evaluateApprovedResult(session);
  const downloadUrl = apiClient.getDesignDocumentUrl(session.designId, true);

  return `
    <section class="design-result-view">
      <div class="design-result-banner">
        <div>
          <div class="design-final-title">会审已定稿 · 交付结果</div>
          <div class="muted" style="font-size:12px;margin-top:3px;">已完成 ${res.roundCount} 轮会审（${res.memberCount} 位成员），下方仅聚焦呈现独立方案文档、摘要与建单流转结果。</div>
        </div>
        <span class="design-status-pill is-approved">已定稿</span>
      </div>
      <div class="design-deliver-grid">
        <div class="design-deliver-card">
          <div class="design-deliver-card-head">
            <span class="design-deliver-card-title">Bug / Feature 需求建单（支持自动派单）</span>
            ${res.deliveredBugId
              ? `<span class="design-status-pill is-approved">${esc(res.bugKindLabel)}：${esc(res.deliveredBugId)}</span>`
              : '<span class="design-model-tag">待转化</span>'}
          </div>
          <div class="muted" style="font-size:12px;line-height:1.5;">
            ${res.deliveredBugId
              ? '已创建并关联上方独立设计文档；后续在下方继续修改并重新定稿时，将自动同步更新此需求记录（也可手动点击右侧按钮立即同步）。'
              : '一键写入 Bug / 需求系统并自动引用独立设计文档，建单后自动派单队列将直接拉起执行。'}
          </div>
          <div class="design-deliver-actions">
            ${res.deliveredBugId
              ? `<button type="button" class="send-btn" data-open-tab="bugs">前往 Bug / 需求面板 →</button>
                 <button type="button" class="subtle-btn" data-deliver-bug-kind="${esc(res.deliveredBugKind)}" data-is-update="1">同步更新原 ${esc(res.bugKindLabel)}</button>`
              : `<button type="button" class="send-btn" data-deliver-bug-kind="feature">一键转为 Feature 需求</button>
                 <button type="button" class="subtle-btn" data-deliver-bug-kind="bug">一键转为 Bug</button>`}
          </div>
        </div>
      </div>
      <div class="design-file-card">
        <div class="design-file-card-main">
          <div class="design-file-icon" aria-hidden="true">MD</div>
          <div class="design-file-meta">
            <div class="design-file-name">${esc(res.docFileName)}</div>
            <div class="design-file-sub">
              <span>独立方案文档 · ${res.finalMd.length > 0 ? `${res.finalMd.length} 字符` : 'Markdown'}</span>
              ${res.docPath ? `<span class="design-file-path" title="${esc(res.docPath)}">${esc(res.docPath)}</span>` : ''}
            </div>
          </div>
        </div>
        <div class="design-file-actions">
          ${res.docPath ? `<button type="button" class="send-btn" data-open-doc-path="${esc(res.docPath)}" data-doc-kind="markdown">当前页渲染 .md</button>` : ''}
          ${res.docPath ? `<button type="button" class="subtle-btn" data-open-doc="${esc(res.docPath)}">打开独立文档</button>` : ''}
          <a class="subtle-btn" href="${esc(downloadUrl)}" download="${esc(res.docFileName)}" style="text-decoration:none;">下载 .md</a>
        </div>
      </div>
      ${res.finalMd ? `
        <div class="design-final-summary-card">
          <div class="design-final-summary-head"><strong>最终方案总结</strong><span class="muted" style="font-size:11.5px;">默认截断预览，点击下方按钮可按需展开</span></div>
          ${renderClampedMarkdown(res.clampKey, res.finalMd, expandedKeys, { maxChars: res.clampMaxChars, maxLines: res.clampMaxLines, sizeCls: 'is-summary' })}
        </div>` : ''}
      <details class="design-history-collapse">
        <summary>查看完整群聊会审过程（共 ${res.roundCount} 轮讨论记录）</summary>
        <div class="design-chat-feed" style="margin-top:12px;">${renderGroupChatFeed(session, expandedKeys)}</div>
      </details>
    </section>`;
}

export function renderDesignControlBarHtml(session, completedRounds = 0) {
  const plan = UiDesignSessionControlChip.evaluate(session, completedRounds);
  if (!plan) return '';
  const controls = [];
  if (plan.roundsVal !== null && plan.roundsLabel) {
    controls.push(`<label class="design-inline-field"><span>${esc(plan.roundsLabel)}</span><input type="number" id="design-continue-rounds" min="1" max="50" value="${esc(plan.roundsVal)}" /></label>`);
  }
  if (plan.showEditModelsBtn) {
    controls.push('<button type="button" class="subtle-btn" id="design-toggle-edit-models-bar-btn">换模型</button>');
  }
  if (plan.continueOp) {
    const btn = renderOpButtons(session, [{ op: plan.continueOp, label: plan.continueLabel, cls: 'send-btn', id: 'design-continue-btn' }]);
    if (btn) controls.push(btn);
  }
  if (plan.showStop) {
    const btn = renderOpButtons(session, [{ op: 'stop', label: '⏹ 立即停止会话', cls: 'design-danger-btn', id: 'design-stop-bar-btn' }]);
    if (btn) controls.push(btn);
  }
  if (plan.showApprove) {
    const btn = renderOpButtons(session, [{ op: 'approve', label: plan.approveLabel, cls: 'subtle-btn', id: 'design-finalize-btn' }]);
    if (btn) controls.push(btn);
  }
  if (plan.showDelete) {
    const btn = renderOpButtons(session, [{ op: 'delete', label: '删除会话', cls: 'subtle-btn', id: 'design-delete-bar-btn' }]);
    if (btn) controls.push(btn);
  }
  if (controls.length === 0) return '';
  return `<div class="${plan.cls}"><div class="design-pause-info">${esc(plan.infoText)}</div><div class="design-pause-controls">${controls.join('')}</div></div>`;
}

function renderSessionDetail(session, providers, editingModels, expandedKeys) {
  const rounds = session.rounds || [];
  const completedRounds = rounds.filter((r) => isTaskStatus(r, 'completed')).length;
  const canEditModels = canEditDesignModels(session);
  const submitPlan = resolveDesignMessageSubmitPlan(session);
  const memberItems = UiDesignRoundFeedAndResultChip.evaluateMemberBar(session);

  const membersHtml = memberItems.map((m) => {
    const p = m.participant;
    let stateBadge = ROLE_VISUAL_TABLE.reviewer.miniBadge;
    if (m.badgeMode === 'author_thinking') {
      stateBadge = `<span class="design-token-tag is-author-thinking">构建思考中 ${THINKING_DOTS_HTML}</span>`;
    } else if (m.badgeMode === 'reviewer_thinking') {
      stateBadge = `<span class="design-token-tag is-reviewer-thinking">评审思考中 ${THINKING_DOTS_HTML}</span>`;
    } else if (m.badgeMode === 'author_idle') {
      stateBadge = ROLE_VISUAL_TABLE.author.miniBadge;
    } else if (m.badgeMode === 'reviewer_verdict' && m.verdictMeta) {
      stateBadge = `<span class="design-role-mini ${m.verdictMeta.memberMiniCls}">${m.verdictMeta.memberMiniLabel}</span>`;
    }
    return `
      <button type="button" class="design-member-chip ${m.chipCls}" data-trace-pid="${esc(p.id)}" title="点击查看 ${esc(p.name)} 的全部轮次推理过程${m.convShortId ? `（已绑定原生会话 ${esc(m.convShortId)}）` : ''}">
        <span class="design-chip-icon">${m.isAuthor ? ICON_AUTHOR : ICON_REVIEWER}</span>
        <span>${esc(p.name)}</span>
        <span class="design-model-tag">${esc(p.model)}</span>
        ${stateBadge}
      </button>`;
  }).join('');

  const modelEditorHtml = (editingModels && canEditModels)
    ? `<div class="design-trace-backdrop" id="design-edit-models-backdrop">
        <form class="design-model-modal" id="design-edit-models-form" role="dialog" aria-modal="true" aria-label="切换成员模型">
          <div class="design-members-head">
            <div>
              <strong>切换成员模型</strong>
              <div class="muted" style="font-size:11px;">保存后下次点击「继续讨论」或「重试当前轮」将立即按新模型推进（已生成的方案草稿会自动保留）</div>
            </div>
            <button type="button" class="subtle-btn" id="design-cancel-edit-models-btn">关闭</button>
          </div>
          <div class="design-members-editor">${renderParticipantRowsHtml(providers, session.participants || [], false)}</div>
          <div class="design-creator-error hidden" id="design-edit-models-error"></div>
          <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px;">
            <button type="button" class="subtle-btn" id="design-cancel-edit-models-btn-2">取消</button>
            <button type="submit" class="send-btn">保存模型配置</button>
          </div>
        </form>
      </div>`
    : '';

  const isApproved = isDesignStatus(session, 'approved');
  return `
    <div class="design-detail-wrap">
      <div class="design-detail-head">
        <div class="design-detail-title-row">
          <h3 class="design-detail-title">${esc(session.title)}</h3>
          ${renderStatusBadge(session.status)}
          <span class="design-round-counter">第 ${session.currentRound || 1} / ${session.roundBudget || 6} 轮</span>
        </div>
        <div class="design-detail-actions">
          ${session.docPath ? `<button type="button" class="subtle-btn" data-open-doc="${esc(session.docPath)}">预览 design.md</button>` : ''}
          ${renderOpButtons(session, [{ op: 'stop', label: '⏹ 停止会话', cls: 'design-danger-btn', id: 'design-stop-btn' }])}
          ${canEditModels ? `<button type="button" class="subtle-btn" id="design-toggle-edit-models-btn">${editingModels ? '收起换模型' : '⚙ 换模型'}</button>` : ''}
          ${renderOpButtons(session, [{ op: 'approve', label: '提前定稿', cls: 'subtle-btn', id: 'design-finalize-top-btn' }])}
          ${renderOpButtons(session, [{ op: 'delete', label: '删除', cls: 'subtle-btn', id: 'design-delete-btn', title: '删除此设计群聊' }])}
        </div>
      </div>
      <div class="design-members-bar">${membersHtml}</div>
      ${modelEditorHtml}
      ${session.statusMessage ? `<div class="design-status-banner${isDesignStatus(session, 'failed') ? ' is-error' : ''}">${esc(session.statusMessage)}</div>` : ''}
      <details class="design-goal-box"${rounds.length === 0 ? ' open' : ''}>
        <summary>原始设计目标</summary>
        ${renderClampedMarkdown(`goal-${session.designId}`, session.goal, expandedKeys, { maxChars: 360, maxLines: 6 })}
      </details>
      ${isApproved
        ? renderApprovedResultView(session, expandedKeys)
        : `<div class="design-chat-feed">${renderGroupChatFeed(session, expandedKeys)}</div>${renderDesignControlBarHtml(session, completedRounds)}`}
      <form class="design-interject-form" id="design-interject-form">
        <textarea id="design-interject-input" rows="2" placeholder="${esc(submitPlan.placeholder)}"${submitPlan.disabled ? ' disabled' : ''}></textarea>
        <button type="submit" class="send-btn"${submitPlan.disabled ? ' disabled' : ''}>${esc(submitPlan.buttonLabel)}</button>
      </form>
    </div>`;
}

function renderCreatorForm(providers, draftParticipants, selectedSeedDocs = [], refBrowser = {}, projCwd = '') {
  const selectedSet = new Set(selectedSeedDocs);
  const selectedChipsHtml = selectedSeedDocs.length > 0
    ? `<div style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:8px;">
         ${selectedSeedDocs.map((p) => `<span class="design-model-tag" style="display:inline-flex;align-items:center;gap:6px;padding:3px 8px;" title="${esc(p)}">
           <span>📄 ${esc(p.split('/').filter(Boolean).pop() || p)}</span>
           <button type="button" class="design-remove-seed-btn" data-seed-path="${esc(p)}" style="background:none;border:none;color:inherit;cursor:pointer;padding:0 2px;font-size:13px;" title="移除">×</button>
         </span>`).join('')}
       </div>`
    : '<div class="muted" style="font-size:12px;margin-bottom:6px;">尚未选择参考文档（可从项目目录/任意目录点选，或手动输入路径）</div>';

  const browserBodyHtml = refBrowser.open
    ? `<div style="border:1px solid rgba(255,255,255,0.12);border-radius:8px;padding:10px;background:rgba(0,0,0,0.2);margin-top:8px;">
         <div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center;margin-bottom:8px;">
           <input type="text" id="design-ref-dir-input" value="${esc(refBrowser.currentDir || '')}" placeholder="输入目录路径，如项目目录或 ~/.humanagent/designs/seeds" style="flex:1;min-width:220px;" />
           <button type="button" class="subtle-btn" id="design-ref-dir-go-btn">打开目录</button>
           ${refBrowser.parentDir ? `<button type="button" class="subtle-btn" data-browse-seed-dir="${esc(refBrowser.parentDir)}">↑ 上级</button>` : ''}
           ${projCwd ? `<button type="button" class="subtle-btn" data-browse-seed-dir="${esc(projCwd)}">项目目录</button>` : ''}
           <button type="button" class="subtle-btn" data-browse-seed-dir="~/.humanagent/designs/seeds">种子目录</button>
         </div>
         ${refBrowser.loading
           ? '<div class="muted" style="font-size:12px;padding:6px 0;">正在读取目录…</div>'
           : refBrowser.error
             ? `<div style="color:#fca5a5;font-size:12px;padding:4px 0;">${esc(refBrowser.error)}</div>`
             : `<div style="max-height:210px;overflow-y:auto;display:flex;flex-direction:column;gap:4px;">
                  ${(refBrowser.dirs || []).map((d) => `<button type="button" class="subtle-btn design-ref-subdir-btn" data-browse-seed-dir="${esc(d.path)}" style="text-align:left;justify-content:flex-start;padding:4px 8px;font-size:12px;">📁 ${esc(d.name)}/</button>`).join('')}
                  ${(refBrowser.files || []).map((f) => `<label style="display:flex;align-items:center;gap:8px;font-weight:400;color:#e5e7eb;cursor:pointer;padding:3px 6px;border-radius:5px;font-size:12px;">
                    <input type="checkbox" class="design-ref-file-checkbox" value="${esc(f.path)}" ${selectedSet.has(f.path) ? 'checked' : ''} />
                    <span>📄 ${esc(f.name)}</span>
                    <span class="design-model-tag">${Math.max(1, Math.round((f.sizeBytes || 0) / 1024))} KB</span>
                  </label>`).join('')}
                  ${(refBrowser.dirs || []).length === 0 && (refBrowser.files || []).length === 0 ? '<div class="muted" style="font-size:12px;padding:6px 0;">该目录为空或无可读文件</div>' : ''}
                </div>`}
       </div>`
    : '';

  return `
    <form class="design-creator-form" id="design-creator-form">
      <div class="design-creator-head">
        <h3>新建多模型协同设计群聊</h3>
        <div class="muted">全员共用同一份共享 Markdown 文档（design.md）按补丁演进，复用主内核标准推理与 Checkpoint 机制；可从任意目录或项目路径选择参考文档。</div>
      </div>
      <div class="design-form-row"><label>设计主题（可选）</label><input type="text" id="design-create-title" placeholder="例如：分布式任务调度器重构方案" /></div>
      <div class="design-form-row"><label>设计目标与约束（必填）</label><textarea id="design-create-goal" rows="4" required placeholder="描述你想设计的系统、功能、核心约束与验收标准（所有成员均可只读查阅当前项目源码）…"></textarea></div>
      <div class="design-form-row">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
          <label>参考文档 / 初始种子文档（可选）</label>
          <div style="display:flex;gap:6px;flex-wrap:wrap;">
            <button type="button" class="subtle-btn" id="design-ref-toggle-browser-btn">${refBrowser.open ? '收起目录浏览' : '📂 从目录选择'}</button>
            ${projCwd ? `<button type="button" class="subtle-btn" data-browse-seed-dir="${esc(projCwd)}">项目目录选文件</button>` : ''}
          </div>
        </div>
        ${selectedChipsHtml}
        <div style="display:flex;gap:6px;align-items:center;">
          <input type="text" id="design-ref-manual-path" placeholder="也可手动粘贴/输入参考文档路径（支持绝对路径或 ~/...）" style="flex:1;" />
          <button type="button" class="subtle-btn" id="design-ref-add-manual-btn">+ 添加路径</button>
        </div>
        ${browserBodyHtml}
      </div>
      <div class="design-form-row design-form-inline-row">
        <label for="design-create-budget">每批自动讨论轮数（达到后暂停交由人类决定继续或定稿）</label>
        <input type="number" id="design-create-budget" min="1" max="50" value="6" />
      </div>
      <div class="design-form-row">
        <div class="design-members-head">
          <label>参与设计成员（当前 ${draftParticipants.length} 位，最少 3 位）</label>
          <button type="button" class="subtle-btn" id="design-add-member-btn">+ 添加成员</button>
        </div>
        <div class="design-members-editor" id="design-members-editor">${renderParticipantRowsHtml(providers, draftParticipants, true)}</div>
      </div>
      <div class="design-creator-error hidden" id="design-creator-error"></div>
      <div class="design-creator-footer">
        <button type="submit" class="send-btn" id="design-create-submit-btn">创建设计群聊（先建框不启动）</button>
        <button type="button" class="subtle-btn" id="design-create-and-start-btn">创建并立即启动第 1 轮</button>
      </div>
    </form>`;
}

export async function refreshDesignView() {
  if (activeController) await activeController.refreshIfChanged();
}

export async function renderDesignView(container, proj, navHooks = {}) {
  const scopeProjectId = proj?.id || state.projId || 'global';
  const projectId = navHooks.listProjectId ?? scopeProjectId;
  const projectKey = projectId || 'global';
  const createProjectId = scopeProjectId;
  const projectCwd = proj?.cwd || '';
  let showCreator = false;
  let editingModels = false;
  let providers = [];
  let selectedSeedDocs = [];
  let refBrowser = { open: false, currentDir: projectCwd || '~/.humanagent/designs/seeds', parentDir: '', dirs: [], files: [], loading: false, error: '' };
  let designs = [];
  let designsError = '';
  let designTargetError = '';
  let pendingDesignId = navHooks.designId || '';
  let statusFilter = navHooks.filter || '';
  let draftParticipants = [];
  let lastRenderedSig = '';
  let inFlightRefresh = false;
  const expandedClampKeys = new Set();
  const designScrollCtrl = createStickyScrollController({ getTarget: () => container.querySelector('.design-main') });

  async function browseRefDir(targetDir) {
    refBrowser.open = true;
    refBrowser.loading = true;
    refBrowser.error = '';
    if (targetDir !== undefined) refBrowser.currentDir = targetDir;
    paint(true);
    try {
      const res = await apiClient.listDirs(refBrowser.currentDir || '', { includeFiles: true });
      refBrowser.currentDir = res?.current || refBrowser.currentDir;
      refBrowser.parentDir = res?.parent || '';
      refBrowser.dirs = Array.isArray(res?.dirs) ? res.dirs : [];
      refBrowser.files = Array.isArray(res?.files) ? res.files : [];
      if (res && res.exists === false) refBrowser.error = `目录不存在：${refBrowser.currentDir}`;
    } catch (err) {
      refBrowser.error = err?.message || '读取目录失败';
    } finally {
      refBrowser.loading = false;
      paint(true);
    }
  }

  const isDesignScopeCurrent = () => (
    container.isConnected
    && state.activePanel === 'design'
    && (state.projId || 'global') === scopeProjectId
  );

  async function loadData(includeProviders = false) {
    const guard = captureNavGuard(state, { activePanel: 'design' });
    let listRes;
    let provRes;
    try {
      [listRes, provRes] = await Promise.all([
        apiClient.listDesigns(projectId),
        (includeProviders || providers.length === 0) ? apiClient.getProviders().catch(() => ({ pool: [] })) : null,
      ]);
    } catch (err) {
      if (!isNavGuardCurrent(state, guard, { checkPanel: true }) || (state.projId || 'global') !== scopeProjectId) return false;
      designsError = err?.message || String(err);
      showCreator = false;
      return true;
    }
    if (provRes && !provRes.aborted) providers = UiDesignSessionControlChip.extractProviders(provRes);
    if (listRes?.aborted || !isNavGuardCurrent(state, guard, { checkPanel: true }) || (state.projId || 'global') !== scopeProjectId) {
      return false;
    }
    designsError = '';
    designs = Array.isArray(listRes?.designs) ? listRes.designs : [];
    if (draftParticipants.length < 3) draftParticipants = UiDesignSessionControlChip.buildDefaultParticipants(providers);
    const sel = UiDesignSessionControlChip.evaluateSelection({
      designs,
      activeDesignId: state.activeDesignId,
      pendingDesignId,
      navProjectId: navHooks.projectId || '',
      navProjectName: navHooks.projectId ? resolveProjectName(navHooks.projectId) : '',
      statusFilter,
      designTargetError,
      showCreator,
    });
    state.activeDesignId = sel.activeDesignId;
    pendingDesignId = sel.pendingDesignId;
    designTargetError = sel.designTargetError;
    showCreator = sel.showCreator;
    return true;
  }

  const computeRenderSig = () => JSON.stringify({
    projectId,
    showCreator,
    editingModels,
    activeDesignId: state.activeDesignId,
    designsError,
    designTargetError,
    statusFilter,
    expandedClamps: Array.from(expandedClampKeys).sort(),
    designs,
    draftParticipants: showCreator ? draftParticipants : null,
  });

  const readParticipantsFromContainer = (rootEl) => Array.from(rootEl.querySelectorAll('.design-member-row')).map((row, idx) => ({
    id: row.dataset.memberId || `agent-${idx + 1}`,
    name: row.querySelector('.design-member-name-input')?.value?.trim() || `成员 ${idx + 1}`,
    providerId: row.querySelector('.design-member-provider-select')?.value || '',
    model: row.querySelector('.design-member-model-select')?.value || '',
    effort: row.querySelector('.design-member-effort-select')?.value || '',
  }));

  function getVisibleDesigns() {
    return UiDesignSessionControlChip.evaluateSelection({ designs, statusFilter }).visibleDesigns;
  }

  function paint(force = false) {
    if (!isDesignScopeCurrent()) return;
    const sig = computeRenderSig();
    if (!force && sig === lastRenderedSig && container.querySelector('.design-shell')) return;
    const activeSession = designs.find((d) => d.designId === state.activeDesignId) || null;
    const prevMainScroll = designScrollCtrl.bind()?.scrollTop || 0;
    const prevSideScroll = container.querySelector('.design-sidebar')?.scrollTop || 0;
    const previousShell = container.querySelector('.design-shell');
    const activeProjectId = activeSession?.projectId || createProjectId;
    const sameScope = previousShell?.dataset.projectId === projectKey
      && previousShell?.dataset.scopeProjectId === scopeProjectId;
    const preserveDetailDraft = sameScope && !showCreator
      && previousShell?.dataset.activeDesignId === (state.activeDesignId || '')
      && previousShell?.dataset.activeProjectId === activeProjectId;
    const preserveCreatorDraft = sameScope && showCreator && previousShell?.dataset.showCreator === 'true';
    const preservedInputs = [
      ...(preserveDetailDraft ? ['#design-interject-input'] : []),
      ...(preserveCreatorDraft ? ['#design-create-title', '#design-create-goal', '#design-create-budget'] : []),
    ].map((sel) => [sel, container.querySelector(sel)?.value || '']);
    lastRenderedSig = sig;

    const visibleDesigns = getVisibleDesigns();
    const listHtml = visibleDesigns.map((d) => `
      <button type="button" class="design-session-item${!showCreator && d.designId === state.activeDesignId ? ' active' : ''}" data-design-id="${esc(d.designId)}" data-project-id="${esc(d.projectId || '')}">
        <div class="design-session-item-title">${esc(d.title)}</div>
        <div class="design-session-item-meta">
          ${projectId === '' && d.projectId ? `<span class="board-count-pill">${esc(resolveProjectName(d.projectId))}</span>` : ''}
          ${renderStatusBadge(d.status)}
          <span>${(d.participants || []).length} 模型 · ${(d.rounds || []).length}/${d.roundBudget || 6} 轮</span>
        </div>
      </button>`).join('');

    container.innerHTML = `
      <div class="design-shell" data-project-id="${esc(projectKey)}" data-scope-project-id="${esc(scopeProjectId)}" data-active-project-id="${esc(activeProjectId)}" data-active-design-id="${esc(state.activeDesignId || '')}" data-show-creator="${showCreator ? 'true' : 'false'}">
        <aside class="design-sidebar">
          <div class="design-sidebar-head">
            <span>设计群聊 (${visibleDesigns.length})</span>
            ${statusFilter ? '<button type="button" class="subtle-btn" data-design-filter-all="1">返回全部</button>' : ''}
            <button type="button" class="send-btn design-new-btn" id="design-new-btn">+ 新建</button>
          </div>
          ${designsError ? `<div class="sub-card" role="alert">读取 Design 失败：${esc(designsError)} <button type="button" class="subtle-btn" data-retry-design-list="1">重试</button></div>` : ''}
          <div class="design-session-list">${listHtml || (designsError ? '' : `<div class="muted" style="padding:10px;font-size:12px;">${statusFilter ? '暂无待介入设计' : '暂无设计会话，点击右上角新建'}</div>`)}</div>
        </aside>
        <section class="design-main">
          ${designsError || designTargetError
            ? `<div class="sub-card" role="alert">${esc(designsError || designTargetError)}</div>`
            : showCreator
            ? renderCreatorForm(providers, draftParticipants, selectedSeedDocs, refBrowser, projectCwd)
            : activeSession ? renderSessionDetail(activeSession, providers, editingModels, expandedClampKeys) : ''}
        </section>
      </div>`;

    const sideEl = container.querySelector('.design-sidebar');
    if (sideEl && prevSideScroll > 0) sideEl.scrollTop = prevSideScroll;
    for (const [sel, val] of preservedInputs) {
      const el = container.querySelector(sel);
      if (el && val) el.value = val;
    }

    wireEvents(activeSession);

    const boundScrollEl = designScrollCtrl.bind();
    if (!showCreator && activeSession && boundScrollEl && prevMainScroll > 0) boundScrollEl.scrollTop = prevMainScroll;
  }

  async function submitCreate(autoStart) {
    const creatorForm = container.querySelector('#design-creator-form');
    if (!creatorForm) return;
    const errEl = creatorForm.querySelector('#design-creator-error');
    const submitBtn = creatorForm.querySelector('#design-create-submit-btn');
    const startBtn = creatorForm.querySelector('#design-create-and-start-btn');
    const title = creatorForm.querySelector('#design-create-title')?.value?.trim() || '';
    const goal = creatorForm.querySelector('#design-create-goal')?.value?.trim() || '';
    const roundBudget = Number(creatorForm.querySelector('#design-create-budget')?.value || 6);
    const participants = readParticipantsFromContainer(creatorForm).map((p) => ({ ...p, effort: p.effort || null }));

    if (!goal || participants.length < 3) {
      errEl.textContent = !goal ? '请填写设计目标与约束。' : '至少需要选择 3 个独立模型成员。';
      errEl.classList.remove('hidden');
      return;
    }
    errEl.classList.add('hidden');
    if (submitBtn) submitBtn.disabled = true;
    if (startBtn) startBtn.disabled = true;
    try {
      const res = await apiClient.createDesign({ projectId: createProjectId, title: title || null, goal, participants, roundBudget, autoStart, seedDocs: [...selectedSeedDocs] });
      if (res?.design) {
        state.activeDesignId = res.design.designId;
        showCreator = false;
        editingModels = false;
        await loadData(false);
        paint(true);
      }
    } catch (err) {
      errEl.textContent = err?.message || '创建失败';
      errEl.classList.remove('hidden');
      if (submitBtn) submitBtn.disabled = false;
      if (startBtn) startBtn.disabled = false;
    }
  }

  function wireProviderModelSelects(rootEl) {
    for (const row of rootEl.querySelectorAll('.design-member-row')) {
      const provSel = row.querySelector('.design-member-provider-select');
      const modelSel = row.querySelector('.design-member-model-select');
      provSel?.addEventListener('change', () => {
        const models = getProviderModels(providers.find((p) => p.id === provSel.value));
        modelSel.innerHTML = models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`).join('');
      });
    }
  }

  function wireEvents(activeSession) {
    bindActionTable(container.querySelector('.design-sidebar'), [
      ['#design-new-btn', async () => {
        statusFilter = '';
        designTargetError = '';
        pendingDesignId = '';
        state.activeDesignId = null;
        showCreator = true;
        editingModels = false;
        await loadData(true);
        if (draftParticipants.length < 3) {
          draftParticipants = UiDesignSessionControlChip.buildDefaultParticipants(providers);
        }
        paint(true);
      }],
      ['.design-session-item', (btn) => {
        state.activeDesignId = btn.dataset.designId;
        designTargetError = '';
        showCreator = false;
        editingModels = false;
        paint(true);
      }],
      ['[data-design-filter-all]', () => {
        statusFilter = '';
        showCreator = false;
        paint(true);
      }],
      ['[data-retry-design-list]', async () => {
        await loadData(false);
        paint(true);
      }],
    ]);

    const creatorForm = container.querySelector('#design-creator-form');
    if (creatorForm) {
      wireProviderModelSelects(creatorForm);
      bindActionTable(creatorForm, [
        ['.design-remove-member-btn', (btn) => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          const idx = Number(btn.closest('.design-member-row')?.dataset.memberIdx);
          if (draftParticipants.length > 3 && Number.isFinite(idx)) {
            draftParticipants.splice(idx, 1);
            paint(true);
          }
        }],
        ['#design-add-member-btn', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          draftParticipants.push(UiDesignSessionControlChip.buildNextParticipant(providers, draftParticipants.length));
          paint(true);
        }],
        ['#design-ref-toggle-browser-btn', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          if (refBrowser.open) { refBrowser.open = false; paint(true); }
          else void browseRefDir(refBrowser.currentDir || projectCwd || '~/.humanagent/designs/seeds');
        }],
        ['#design-ref-dir-go-btn', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          void browseRefDir(creatorForm.querySelector('#design-ref-dir-input')?.value?.trim() || '');
        }],
        ['[data-browse-seed-dir]', (btn) => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          void browseRefDir(btn.dataset.browseSeedDir || '');
        }],
        ['.design-remove-seed-btn', (btn) => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          selectedSeedDocs = selectedSeedDocs.filter((x) => x !== btn.dataset.seedPath);
          paint(true);
        }],
        ['#design-ref-add-manual-btn', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          const inp = creatorForm.querySelector('#design-ref-manual-path');
          const val = inp?.value?.trim() || '';
          if (val && !selectedSeedDocs.includes(val)) {
            selectedSeedDocs.push(val);
            if (inp) inp.value = '';
            paint(true);
          }
        }],
        ['#design-create-and-start-btn', () => { void submitCreate(true); }],
      ]);

      for (const cb of creatorForm.querySelectorAll('.design-ref-file-checkbox')) {
        cb.addEventListener('change', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          const p = cb.value;
          if (cb.checked) { if (!selectedSeedDocs.includes(p)) selectedSeedDocs.push(p); }
          else selectedSeedDocs = selectedSeedDocs.filter((x) => x !== p);
          paint(true);
        });
      }
      creatorForm.addEventListener('submit', (ev) => { ev.preventDefault(); void submitCreate(false); });
    }

    if (!activeSession) return;
    const detailEl = container.querySelector('.design-detail-wrap');
    const reloadAndPaint = async () => { await loadData(false); paint(true); };

    bindActionTable(detailEl, [
      ['[data-toggle-clamp]', (clampBtn, ev) => {
        ev.stopPropagation();
        const key = clampBtn.dataset.toggleClamp;
        if (!key) return;
        expandedClampKeys.has(key) ? expandedClampKeys.delete(key) : expandedClampKeys.add(key);
        const isExp = expandedClampKeys.has(key);
        clampBtn.closest('.design-clamp-wrap')?.classList.toggle('is-expanded', isExp);
        clampBtn.textContent = isExp ? '收起 ▴' : '展开全文 ▾';
      }],
      ['[data-open-tab]', (el, ev) => { ev.stopPropagation(); void navHooks.openTab?.(el.dataset.openTab); }],
      ['[data-open-doc]', (el, ev) => { ev.stopPropagation(); void navHooks.openDoc?.(el.dataset.openDoc, activeSession); }],
      ['[data-open-trace]', (el, ev) => {
        if (!el.dataset.openTrace) return false;
        ev.stopPropagation();
        void navHooks.openTrace?.(el.dataset.openTrace);
      }],
      ['[data-trace-pid]', (trigger) => {
        const pid = trigger.dataset.tracePid;
        const round = trigger.dataset.traceRound ? Number(trigger.dataset.traceRound) : null;
        const latestTaskId = UiDesignSessionControlChip.resolveTraceTaskId(activeSession, pid, round);
        if (latestTaskId) void navHooks.openTrace?.(latestTaskId);
      }],
      ['#design-toggle-edit-models-btn, #design-toggle-edit-models-bar-btn', async () => {
        editingModels = !editingModels;
        if (editingModels) await loadData(true);
        paint(true);
      }],
      ['#design-cancel-edit-models-btn, #design-cancel-edit-models-btn-2', () => { editingModels = false; paint(true); }],
      ['#design-stop-btn, #design-stop-bar-btn', async () => { await apiClient.stopDesign(activeSession.designId); await reloadAndPaint(); }],
      ['#design-delete-btn, #design-delete-bar-btn', async () => {
        await apiClient.deleteDesign(activeSession.designId);
        if (state.activeDesignId === activeSession.designId) state.activeDesignId = null;
        editingModels = false;
        await reloadAndPaint();
      }],
      ['#design-finalize-btn, #design-finalize-top-btn', async () => { await apiClient.finalizeDesign(activeSession.designId); await reloadAndPaint(); }],
      ['#design-continue-btn', async () => {
        if (!isOpEnabled(activeSession, 'start') && !isOpEnabled(activeSession, 'resume')) return;
        const roundsInput = container.querySelector('#design-continue-rounds');
        const inputEl = container.querySelector('#design-interject-input');
        editingModels = false;
        await apiClient.continueDesign(activeSession.designId, roundsInput ? Number(roundsInput.value || 3) : null, inputEl?.value?.trim() || '');
        if (inputEl) inputEl.value = '';
        await reloadAndPaint();
      }],
      ['[data-deliver-bug-kind]', async (btn) => {
        const kind = btn.dataset.deliverBugKind || 'feature';
        const origText = btn.textContent;
        const allBtns = container.querySelectorAll('[data-deliver-bug-kind]');
        for (const b of allBtns) b.disabled = true;
        btn.textContent = btn.dataset.isUpdate === '1'
          ? (kind === 'bug' ? '正在同步更新原 Bug…' : '正在同步更新原 Feature…')
          : (kind === 'bug' ? '正在创建 Bug…' : '正在创建 Feature 需求…');
        try {
          await apiClient.deliverDesignToBug(activeSession.designId, kind);
          await reloadAndPaint();
        } catch (err) {
          for (const b of allBtns) b.disabled = false;
          btn.textContent = origText;
          window.alert(`建单失败：${err?.message || err}`);
        }
      }],
    ], {
      onUnmatched: (ev) => {
        if (ev.target.id === 'design-edit-models-backdrop') { editingModels = false; paint(true); return true; }
        return false;
      },
    });

    const editModelsForm = container.querySelector('#design-edit-models-form');
    if (editModelsForm) {
      wireProviderModelSelects(editModelsForm);
      editModelsForm.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const errEl = editModelsForm.querySelector('#design-edit-models-error');
        const updated = readParticipantsFromContainer(editModelsForm).map((p) => ({ ...p, effort: p.effort || null }));
        try {
          await apiClient.updateDesignParticipants(activeSession.designId, updated);
          editingModels = false;
          await reloadAndPaint();
        } catch (err) {
          if (errEl) { errEl.textContent = err?.message || '保存模型配置失败'; errEl.classList.remove('hidden'); }
        }
      });
    }

    container.querySelector('#design-interject-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const submitPlan = resolveDesignMessageSubmitPlan(activeSession);
      if (submitPlan.disabled || !submitPlan.action) return;
      const inputEl = container.querySelector('#design-interject-input');
      const text = inputEl?.value?.trim() || '';
      if (!text) return;
      if (submitPlan.action === 'revise') await apiClient.continueDesign(activeSession.designId, submitPlan.rounds || 6, text);
      else await apiClient.interjectDesign(activeSession.designId, text);
      inputEl.value = '';
      designScrollCtrl.setStick(true);
      await reloadAndPaint();
    });
  }

  async function refreshIfChanged() {
    if (inFlightRefresh || !isDesignScopeCurrent() || showCreator || editingModels) return;
    if (deferIfEditing(container, () => { void refreshIfChanged(); })) return;
    inFlightRefresh = true;
    try {
      const loaded = await loadData(false);
      if (loaded !== false && isDesignScopeCurrent()) {
        if (!deferIfEditing(container, () => { paint(false); })) {
          paint(false);
        }
      }
    } finally {
      inFlightRefresh = false;
    }
  }

  activeController = { projectId, refreshIfChanged };
  if (boundListener) window.removeEventListener('ha:design-updated', boundListener);
  boundListener = () => { void refreshIfChanged(); };
  window.addEventListener('ha:design-updated', boundListener);

  if (boundProvidersListener) window.removeEventListener('ha:providers-updated', boundProvidersListener);
  boundProvidersListener = async () => {
    const loaded = await loadData(true);
    if (loaded !== false && isDesignScopeCurrent() && (showCreator || editingModels)) paint(true);
  };
  window.addEventListener('ha:providers-updated', boundProvidersListener);

  if (elapsedTimerId) clearInterval(elapsedTimerId);
  elapsedTimerId = setInterval(() => {
    if (isDesignScopeCurrent()) syncElapsedTimers(container);
  }, 1000);

  if (
    navHooks.designId
    || navHooks.filter
    || !container.querySelector('.design-shell')
    || container.querySelector('.design-shell')?.dataset?.projectId !== projectKey
    || container.querySelector('.design-shell')?.dataset?.scopeProjectId !== scopeProjectId
  ) {
    container.innerHTML = '<div class="muted" style="padding:16px;">正在加载 Design 会话…</div>';
  }
  const loaded = await loadData(true);
  if (loaded !== false) paint(true);
}
