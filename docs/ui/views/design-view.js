/**
 * Views layer: Multi-Model Collaborative Design Mode (`Design` tab).
 * Renders a chronological group-chat feed with clickable per-member reasoning traces,
 * distinct Author/Reviewer icons & live thinking animations, AGY native conversation reuse,
 * pause-time model switching, hard failure-halt protection, and flicker-free diff rendering.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatTimelineTime } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import { createStickyScrollController } from '../operators/chat-scroll.js';

function isLongMarkdown(text, maxChars = 360, maxLines = 7) {
  const s = String(text || '').trim();
  if (!s) return false;
  if (s.length > maxChars) return true;
  return s.split('\n').length > maxLines;
}

function renderClampedMarkdown(clampKey, mdText, expandedKeys, opts = {}) {
  const maxChars = opts.maxChars ?? 360;
  const maxLines = opts.maxLines ?? 7;
  const sizeCls = opts.sizeCls ? ` ${opts.sizeCls}` : '';
  const bodyHtml = renderMarkdown(mdText || '');
  if (!isLongMarkdown(mdText, maxChars, maxLines)) {
    return `<div class="md-body">${bodyHtml}</div>`;
  }
  const isExpanded = expandedKeys?.has?.(clampKey);
  return `
    <div class="design-clamp-wrap${isExpanded ? ' is-expanded' : ''}" data-clamp-key="${esc(clampKey)}">
      <div class="design-clamp-box${sizeCls} md-body">${bodyHtml}</div>
      <div class="design-clamp-bar">
        <button type="button" class="design-clamp-toggle" data-toggle-clamp="${esc(clampKey)}">${isExpanded ? '收起 ▴' : '展开全文 ▾'}</button>
      </div>
    </div>
  `;
}

function renderClampedHtmlBlock(clampKey, innerHtml, approxLength, expandedKeys, opts = {}) {
  const maxChars = opts.maxChars ?? 420;
  const sizeCls = opts.sizeCls ? ` ${opts.sizeCls}` : '';
  if (approxLength <= maxChars) {
    return innerHtml;
  }
  const isExpanded = expandedKeys?.has?.(clampKey);
  return `
    <div class="design-clamp-wrap${isExpanded ? ' is-expanded' : ''}" data-clamp-key="${esc(clampKey)}">
      <div class="design-clamp-box${sizeCls}">${innerHtml}</div>
      <div class="design-clamp-bar">
        <button type="button" class="design-clamp-toggle" data-toggle-clamp="${esc(clampKey)}">${isExpanded ? '收起 ▴' : '展开全文 ▾'}</button>
      </div>
    </div>
  `;
}

const EFFORT_OPTIONS = [
  { value: '', label: '默认思考' },
  { value: 'low', label: 'low' },
  { value: 'medium', label: 'medium' },
  { value: 'high', label: 'high' },
  { value: 'xhigh', label: 'xhigh' },
  { value: 'max', label: 'max' },
];

const STATUS_META = {
  ready: { label: '已建群 · 待启动', cls: 'is-ready' },
  running: { label: '单步推理中', cls: 'is-running' },
  paused_for_human: { label: '等待人类介入', cls: 'is-paused' },
  approved: { label: '全票通过 · 已定稿', cls: 'is-approved' },
  stopped: { label: '已手动停止', cls: 'is-stopped' },
  failed: { label: '失败保护已停机', cls: 'is-failed' },
};

let boundListener = null;
let boundProvidersListener = null;
let activeController = null;
let elapsedTimerId = null;

// Distinct inline SVG role icons: Author (build/write baton) vs Reviewer (inspect/comment)
const ICON_AUTHOR = `<svg class="design-role-svg is-author-svg" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11.5 2.5a1.77 1.77 0 0 1 2.5 2.5L6.2 12.8l-3.4.9.9-3.4L11.5 2.5z"/><path d="M9.8 4.2l2 2"/></svg>`;
const ICON_REVIEWER = `<svg class="design-role-svg is-reviewer-svg" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2.5 3.5h11a1 1 0 0 1 1 1v6.2a1 1 0 0 1-1 1H6.5l-3 2.3v-2.3h-1a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1z"/><path d="M5.5 7.5h5M5.5 9.6h3.2"/></svg>`;
const THINKING_DOTS_HTML = `<span class="design-thinking-dots" aria-hidden="true"><span></span><span></span><span></span></span>`;

function formatElapsedSince(isoStr) {
  if (!isoStr) return '';
  const ts = Date.parse(isoStr);
  if (!Number.isFinite(ts)) return '';
  const secs = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (secs < 60) return `已思考 ${secs}s`;
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `已思考 ${m}m ${s}s`;
}

function syncElapsedTimers(rootEl) {
  if (!rootEl || !rootEl.isConnected) return;
  for (const el of rootEl.querySelectorAll('.design-live-elapsed[data-since]')) {
    el.textContent = formatElapsedSince(el.dataset.since);
  }
}

function extractEnabledProviders(providerCfg) {
  const pool = Array.isArray(providerCfg?.pool) ? providerCfg.pool : [];
  return pool.filter((p) => p && p.enabled !== false);
}

function getProviderModels(provider) {
  if (!provider) return [];
  const list = [];
  if (Array.isArray(provider.models)) {
    for (const m of provider.models) {
      const s = String(m || '').trim();
      if (s && !list.includes(s)) list.push(s);
    }
  }
  const primary = String(provider.model || '').trim();
  if (primary && !list.includes(primary)) list.unshift(primary);
  return list;
}

function buildDefaultParticipants(providers) {
  const presets = [];
  for (const p of providers) {
    const models = getProviderModels(p);
    for (const m of models) {
      presets.push({ providerId: p.id, model: m });
    }
  }
  const fallbackProvider = providers[0]?.id || 'rcc-responses';
  const fallbackModel = getProviderModels(providers[0])[0] || 'deepseek-v4.1-flash';
  const labels = ['架构师 A', '评审官 B', '方案官 C'];
  return labels.map((name, idx) => {
    const pick = presets[idx] || presets[idx % Math.max(1, presets.length)] || {
      providerId: fallbackProvider,
      model: fallbackModel,
    };
    return {
      id: `agent-${idx + 1}`,
      name,
      providerId: pick.providerId,
      model: pick.model,
      effort: '',
    };
  });
}

function renderStatusBadge(status) {
  const meta = STATUS_META[status] || { label: status || '未知', cls: '' };
  return `<span class="design-status-pill ${meta.cls}">${esc(meta.label)}</span>`;
}

function renderParticipantRowsHtml(providers, list, allowRemove = true) {
  const providerOpts = providers.map((p) => (
    `<option value="${esc(p.id)}">${esc(p.label || p.id)} (${esc(p.id)})</option>`
  )).join('');

  return list.map((m, idx) => {
    const prov = providers.find((p) => p.id === m.providerId) || providers[0];
    const models = getProviderModels(prov);
    const modelInList = models.includes(m.model);
    const modelOpts = [
      ...(modelInList ? [] : (m.model ? [`<option value="${esc(m.model)}" selected>${esc(m.model)}</option>`] : [])),
      ...models.map((mod) => `<option value="${esc(mod)}"${mod === m.model ? ' selected' : ''}>${esc(mod)}</option>`),
    ].join('');
    const effortOpts = EFFORT_OPTIONS.map((e) => (
      `<option value="${e.value}"${(m.effort || '') === e.value ? ' selected' : ''}>${e.label}</option>`
    )).join('');

    return `
      <div class="design-member-row" data-member-idx="${idx}" data-member-id="${esc(m.id || `agent-${idx + 1}`)}">
        <span class="design-member-idx">${idx + 1}</span>
        <input type="text" class="design-member-name-input" value="${esc(m.name)}" placeholder="成员名称" />
        <select class="design-member-provider-select" aria-label="选择 Provider">
          ${providers.map((p) => `<option value="${esc(p.id)}"${p.id === m.providerId ? ' selected' : ''}>${esc(p.label || p.id)}</option>`).join('') || providerOpts}
        </select>
        <select class="design-member-model-select" aria-label="选择模型">
          ${modelOpts}
        </select>
        <select class="design-member-effort-select" aria-label="思考档位">
          ${effortOpts}
        </select>
        ${allowRemove
          ? `<button type="button" class="subtle-btn design-remove-member-btn" ${list.length <= 3 ? 'disabled title="至少需要 3 位设计成员"' : ''}>移除</button>`
          : '<span></span>'}
      </div>
    `;
  }).join('');
}

function renderGroupChatFeed(session, expandedKeys) {
  const participants = Array.isArray(session.participants) ? session.participants : [];
  const rounds = Array.isArray(session.rounds) ? session.rounds : [];
  const humanMessages = Array.isArray(session.humanMessages) ? session.humanMessages : [];
  const humanByRound = new Map();
  for (const hm of humanMessages) {
    const r = Number(hm.round || 1);
    if (!humanByRound.has(r)) humanByRound.set(r, []);
    humanByRound.get(r).push(hm);
  }

  const items = [];

  for (const round of rounds) {
    const isLiveRound = session.status === 'running' && round.round === session.currentRound;
    const activeHolder = isLiveRound ? (session.activeTicketHolderId || null) : null;
    const sinceIso = session.updatedAt || round.startedAt;

    items.push(`
      <div class="design-round-divider">
        <span>第 ${round.round} 轮 · 构建权：${esc(round.authorName)}（${esc(round.authorModel)}）</span>
      </div>
    `);

    // 1) Author message bubble (or live authoring thinking bubble)
    const authorTid = round.authorTaskId || (isLiveRound && round.status === 'authoring' ? session.activeTaskId : null);
    const authorSummary = round.revisionSummary || round.draftMarkdown || '';
    if (authorSummary) {
      const diffBadge = (round.diffAdded || round.diffRemoved)
        ? `<span class="design-model-tag" style="color:#86efac;">+${round.diffAdded || 0}</span><span class="design-model-tag" style="color:#fca5a5;">-${round.diffRemoved || 0}</span>`
        : '';
      const diffBlock = round.diffPreview
        ? `<details class="design-goal-box" style="margin-top:8px;">
             <summary>查看本轮补丁 Diff（+${round.diffAdded || 0} / -${round.diffRemoved || 0} 行）${round.diffPath ? ` · <button type="button" class="design-trace-link" data-open-doc="${esc(round.diffPath)}" style="margin-left:6px;">全屏查看 Diff</button>` : ''}</summary>
             <pre class="design-trace-pre">${esc(round.diffPreview)}</pre>
           </details>`
        : '';
      items.push(`
        <div class="design-chat-msg is-author">
          <button type="button" class="design-chat-avatar is-author" ${authorTid ? `data-open-trace="${esc(authorTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}" title="点击查看 ${esc(round.authorName)} 第 ${round.round} 轮标准推理轨迹">
            ${ICON_AUTHOR}
          </button>
          <div class="design-chat-body">
            <div class="design-chat-meta">
              <button type="button" class="design-chat-sender" ${authorTid ? `data-open-trace="${esc(authorTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}">${esc(round.authorName)}</button>
              <span class="design-role-mini is-author">主笔·构建权</span>
              <span class="design-model-tag">${esc(round.authorProviderId)} / ${esc(round.authorModel)}</span>
              ${diffBadge}
              <span class="design-chat-time">${esc(formatTimelineTime(round.startedAt))}</span>
              ${session.docPath ? `<button type="button" class="design-trace-link" data-open-doc="${esc(session.docPath)}">预览共享 design.md</button>` : ''}
              <button type="button" class="design-trace-link" ${authorTid ? `data-open-trace="${esc(authorTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}">查看推理过程 ›</button>
            </div>
            <div class="design-chat-bubble is-author">
              <div class="design-draft-label">${ICON_AUTHOR}<span>v${round.round} 修订摘要</span></div>
              ${renderClampedMarkdown(`author-${session.designId}-r${round.round}`, authorSummary, expandedKeys, { maxChars: 380, maxLines: 8 })}
              ${diffBlock}
            </div>
          </div>
        </div>
      `);
    } else if (round.status === 'authoring' && isLiveRound) {
      items.push(`
        <div class="design-chat-msg is-author">
          <button type="button" class="design-chat-avatar is-author is-thinking-avatar" ${authorTid ? `data-open-trace="${esc(authorTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}" title="点击查看 ${esc(round.authorName)} 实时推理与工具调用过程">${ICON_AUTHOR}</button>
          <div class="design-chat-body">
            <div class="design-chat-meta">
              <button type="button" class="design-chat-sender" ${authorTid ? `data-open-trace="${esc(authorTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}">${esc(round.authorName)}</button>
              <span class="design-role-mini is-author">主笔·构建权</span>
              <span class="design-model-tag">${esc(round.authorProviderId)} / ${esc(round.authorModel)}</span>
              <span class="design-live-elapsed" data-since="${esc(sinceIso)}">${esc(formatElapsedSince(sinceIso))}</span>
              <button type="button" class="design-trace-link" ${authorTid ? `data-open-trace="${esc(authorTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}">查看实时推理过程 ›</button>
            </div>
            <div class="design-thinking-card is-author" ${authorTid ? `data-open-trace="${esc(authorTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}" style="cursor:pointer;">
              <div class="design-thinking-icon-wrap is-author">${ICON_AUTHOR}</div>
              <div class="design-thinking-copy">
                <div class="design-thinking-title">
                  <span>正在思考并编辑共享设计文档 v${round.round}</span>
                  ${THINKING_DOTS_HTML}
                </div>
                <div class="design-thinking-sub">
                  <span>持有本轮构建权（点击直接打开标准推理轨迹与 Checkpoint 视图）</span>
                </div>
              </div>
            </div>
          </div>
        </div>
      `);
    } else if (round.error && !round.draftMarkdown) {
      items.push(`
        <div class="design-chat-msg is-author">
          <button type="button" class="design-chat-avatar is-author" data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}" title="查看错误与推理轨迹">
            ${ICON_AUTHOR}
          </button>
          <div class="design-chat-body">
            <div class="design-chat-meta">
              <button type="button" class="design-chat-sender" data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}">${esc(round.authorName)}</button>
              <span class="design-status-pill is-failed">主笔失败</span>
              <button type="button" class="design-trace-link" data-trace-round="${round.round}" data-trace-pid="${esc(round.authorId)}">查看推理过程 ›</button>
            </div>
            <div class="design-review-error">${esc(round.error)}</div>
          </div>
        </div>
      `);
    }

    // 2) Sequential reviewer message bubbles in exact chronological order
    for (const rev of (round.reviews || [])) {
      const isApprove = rev.verdict === 'approve' && !rev.error;
      const verdictCls = isApprove ? 'design-verdict-approve' : 'design-verdict-revise';
      const verdictLabel = rev.error ? '⚠ 评审失败' : (isApprove ? '✓ 审批通过' : '✗ 需修订');
      const hasStructured = Boolean(
        (rev.pros && rev.pros.trim())
        || (rev.cons && rev.cons.trim())
        || (rev.alternativeProposal && rev.alternativeProposal.trim()),
      );
      let innerHtml = '';
      if (rev.error) {
        innerHtml = `<div class="design-review-error">${esc(rev.error)}</div>`;
      } else if (hasStructured) {
        innerHtml = `
          <div class="design-review-section">
            <div class="design-review-sec-title is-pros">正面意见</div>
            <div class="md-body">${renderMarkdown(rev.pros || '（未填写）')}</div>
          </div>
          <div class="design-review-section">
            <div class="design-review-sec-title is-cons">反面意见与风险</div>
            <div class="md-body">${renderMarkdown(rev.cons || '（无阻塞性风险）')}</div>
          </div>
          <div class="design-review-section">
            <div class="design-review-sec-title is-proposal">我的设计建议</div>
            <div class="md-body">${renderMarkdown(rev.alternativeProposal || '（无额外改动）')}</div>
          </div>
        `;
      } else {
        innerHtml = `<div class="md-body">${renderMarkdown(rev.rawMarkdown || '（空评审）')}</div>`;
      }

      const revLen = String(rev.pros || '').length
        + String(rev.cons || '').length
        + String(rev.alternativeProposal || '').length
        + String(rev.rawMarkdown || '').length;
      const revWrappedHtml = rev.error
        ? innerHtml
        : renderClampedHtmlBlock(`rev-${session.designId}-r${round.round}-${rev.reviewerId}`, innerHtml, revLen, expandedKeys, { maxChars: 420 });

      items.push(`
        <div class="design-chat-msg is-reviewer">
          <button type="button" class="design-chat-avatar is-reviewer" ${rev.taskId ? `data-open-trace="${esc(rev.taskId)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(rev.reviewerId)}" title="点击查看 ${esc(rev.reviewerName)} 第 ${round.round} 轮标准推理轨迹">
            ${ICON_REVIEWER}
          </button>
          <div class="design-chat-body">
            <div class="design-chat-meta">
              <button type="button" class="design-chat-sender" ${rev.taskId ? `data-open-trace="${esc(rev.taskId)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(rev.reviewerId)}">${esc(rev.reviewerName)}</button>
              <span class="design-role-mini is-reviewer">评审</span>
              <span class="design-verdict-pill ${verdictCls}">${verdictLabel}</span>
              <span class="design-model-tag">${esc(rev.providerId)} / ${esc(rev.model)}</span>
              <span class="design-chat-time">${esc(formatTimelineTime(rev.createdAt))}</span>
              <button type="button" class="design-trace-link" ${rev.taskId ? `data-open-trace="${esc(rev.taskId)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(rev.reviewerId)}">查看推理过程 ›</button>
            </div>
            <div class="design-chat-bubble is-reviewer ${verdictCls}">
              ${revWrappedHtml}
            </div>
          </div>
        </div>
      `);
    }

    // 3) Live active reviewer thinking bubble + queued waiting hint
    if (round.status === 'reviewing' && isLiveRound) {
      const reviewedIds = new Set((round.reviews || []).map((r) => r.reviewerId));
      const pendingReviewers = participants.filter((p) => p.id !== round.authorId && !reviewedIds.has(p.id));
      for (const p of pendingReviewers) {
        if (activeHolder === p.id) {
          const liveTid = session.activeTaskId || '';
          items.push(`
            <div class="design-chat-msg is-reviewer">
              <button type="button" class="design-chat-avatar is-reviewer is-thinking-avatar" ${liveTid ? `data-open-trace="${esc(liveTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(p.id)}" title="点击查看 ${esc(p.name)} 实时推理轨迹">${ICON_REVIEWER}</button>
              <div class="design-chat-body">
                <div class="design-chat-meta">
                  <button type="button" class="design-chat-sender" ${liveTid ? `data-open-trace="${esc(liveTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(p.id)}">${esc(p.name)}</button>
                  <span class="design-role-mini is-reviewer">评审</span>
                  <span class="design-model-tag">${esc(p.providerId)} / ${esc(p.model)}</span>
                  <span class="design-live-elapsed" data-since="${esc(sinceIso)}">${esc(formatElapsedSince(sinceIso))}</span>
                  <button type="button" class="design-trace-link" ${liveTid ? `data-open-trace="${esc(liveTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(p.id)}">查看实时推理过程 ›</button>
                </div>
                <div class="design-thinking-card is-reviewer" ${liveTid ? `data-open-trace="${esc(liveTid)}"` : ''} data-trace-round="${round.round}" data-trace-pid="${esc(p.id)}" style="cursor:pointer;">
                  <div class="design-thinking-icon-wrap is-reviewer">${ICON_REVIEWER}</div>
                  <div class="design-thinking-copy">
                    <div class="design-thinking-title">
                      <span>正在思考并审阅共享文档与本轮 Diff</span>
                      ${THINKING_DOTS_HTML}
                    </div>
                    <div class="design-thinking-sub">
                      <span>持有当前评审推理权（点击直接打开标准推理轨迹与 Checkpoint 视图）</span>
                    </div>
                  </div>
                </div>
              </div>
            </div>
          `);
        } else {
          items.push(`
            <div class="design-waiting-card">
              <span class="design-role-icon-pill is-reviewer">${ICON_REVIEWER}<span>待评审</span></span>
              <span class="design-member-name">${esc(p.name)}</span>
              <span class="design-model-tag">${esc(p.model)}</span>
              <span class="design-waiting-note">等待移交推理权…</span>
            </div>
          `);
        }
      }
    }

    // 4) Human messages sent during this round
    for (const hm of (humanByRound.get(round.round) || [])) {
      items.push(`
        <div class="design-human-bubble">
          <div class="design-human-meta">人类指导 · ${esc(formatTimelineTime(hm.createdAt))}</div>
          <div class="md-body">${renderMarkdown(hm.content)}</div>
        </div>
      `);
    }
  }

  // Trailing human messages sent before round 1 or after latest round
  const maxRoundRendered = rounds.reduce((acc, r) => Math.max(acc, r.round), 0);
  for (const hm of humanMessages.filter((m) => Number(m.round || 1) > maxRoundRendered)) {
    items.push(`
      <div class="design-human-bubble">
        <div class="design-human-meta">人类指导（将在下一轮生效）· ${esc(formatTimelineTime(hm.createdAt))}</div>
        <div class="md-body">${renderMarkdown(hm.content)}</div>
      </div>
    `);
  }

  if (items.length === 0) {
    return session.status === 'ready'
      ? '<div class="design-loading-hint">群聊已建好，尚未启动推理。你可以先调整模型或发送指导，确认后点击「开始第 1 轮」。</div>'
      : '<div class="design-loading-hint">正在等待首位成员输出…</div>';
  }
  return items.join('');
}

function renderApprovedResultView(session, expandedKeys) {
  const docPath = session.finalDesignPath || session.docPath || '';
  const docFileName = docPath ? (docPath.split('/').filter(Boolean).pop() || `${session.designId}.md`) : `${session.designId}.md`;
  const finalMd = String(session.finalDesignMarkdown || '').trim();
  const charCount = finalMd.length;
  const roundCount = (session.rounds || []).length;
  const memberCount = (session.participants || []).length;
  const bugKindLabel = session.deliveredBugKind === 'bug' ? 'Bug' : 'Feature 需求';
  const downloadUrl = apiClient.getDesignDocumentUrl(session.designId, true);

  return `
    <section class="design-result-view">
      <div class="design-result-banner">
        <div>
          <div class="design-final-title">会审已定稿 · 交付结果</div>
          <div class="muted" style="font-size:12px;margin-top:3px;">已完成 ${roundCount} 轮会审（${memberCount} 位成员），下方仅聚焦呈现独立方案文档、摘要与建单流转结果。</div>
        </div>
        <span class="design-status-pill is-approved">已定稿</span>
      </div>

      <div class="design-deliver-grid">
        <div class="design-deliver-card">
          <div class="design-deliver-card-head">
            <span class="design-deliver-card-title">Bug / Feature 需求建单（支持自动派单）</span>
            ${session.deliveredBugId
              ? `<span class="design-status-pill is-approved">${esc(bugKindLabel)}：${esc(session.deliveredBugId)}</span>`
              : '<span class="design-model-tag">待转化</span>'}
          </div>
          <div class="muted" style="font-size:12px;line-height:1.5;">
            ${session.deliveredBugId
              ? '已创建并关联上方独立设计文档；后续在下方继续修改并重新定稿时，将自动同步更新此需求记录（也可手动点击右侧按钮立即同步）。'
              : '一键写入 Bug / 需求系统并自动引用独立设计文档，建单后自动派单队列将直接拉起执行。'}
          </div>
          <div class="design-deliver-actions">
            ${session.deliveredBugId
              ? `<button type="button" class="send-btn" data-open-tab="bugs">前往 Bug / 需求面板 →</button>
                 <button type="button" class="subtle-btn" data-deliver-bug-kind="${esc(session.deliveredBugKind || 'feature')}" data-is-update="1">同步更新原 ${esc(bugKindLabel)}</button>`
              : `<button type="button" class="send-btn" data-deliver-bug-kind="feature">一键转为 Feature 需求</button>
                 <button type="button" class="subtle-btn" data-deliver-bug-kind="bug">一键转为 Bug</button>`}
          </div>
        </div>

        <div class="design-deliver-card">
          <div class="design-deliver-card-head">
            <span class="design-deliver-card-title">开发 Ticket 交付</span>
            ${session.deliveredTicketId
              ? `<span class="design-status-pill is-approved">${esc(session.deliveredTicketId)}</span>`
              : '<span class="design-model-tag">可选直发</span>'}
          </div>
          <div class="muted" style="font-size:12px;line-height:1.5;">
            ${session.deliveredTicketId
              ? '已生成结构化开发 Ticket 并附带设计文档路径。'
              : '也可直接派发结构化开发 Ticket 给本项目显式 Agent 执行。'}
          </div>
          <div class="design-deliver-actions">
            ${session.deliveredTicketId
              ? `<button type="button" class="subtle-btn" data-open-tab="tickets">前往 Ticket 面板 →</button>`
              : `<button type="button" class="subtle-btn" id="design-deliver-ticket-btn">一键转为开发 Ticket</button>`}
          </div>
        </div>
      </div>

      <div class="design-file-card">
        <div class="design-file-card-main">
          <div class="design-file-icon" aria-hidden="true">MD</div>
          <div class="design-file-meta">
            <div class="design-file-name">${esc(docFileName)}</div>
            <div class="design-file-sub">
              <span>独立方案文档 · ${charCount > 0 ? `${charCount} 字符` : 'Markdown'}</span>
              ${docPath ? `<span class="design-file-path" title="${esc(docPath)}">${esc(docPath)}</span>` : ''}
            </div>
          </div>
        </div>
        <div class="design-file-actions">
          ${docPath ? `<button type="button" class="send-btn" data-open-doc="${esc(docPath)}">打开独立文档</button>` : ''}
          <a class="subtle-btn" href="${esc(downloadUrl)}" download="${esc(docFileName)}" style="text-decoration:none;">下载 .md</a>
        </div>
      </div>

      ${finalMd ? `
        <div class="design-final-summary-card">
          <div class="design-final-summary-head">
            <strong>最终方案总结</strong>
            <span class="muted" style="font-size:11.5px;">默认截断预览，点击下方按钮可按需展开</span>
          </div>
          ${renderClampedMarkdown(`final-summary-${session.designId}`, finalMd, expandedKeys, { maxChars: 480, maxLines: 10, sizeCls: 'is-summary' })}
        </div>
      ` : ''}

      <details class="design-history-collapse">
        <summary>查看完整群聊会审过程（共 ${roundCount} 轮讨论记录）</summary>
        <div class="design-chat-feed" style="margin-top:12px;">
          ${renderGroupChatFeed(session, expandedKeys)}
        </div>
      </details>
    </section>
  `;
}

function renderSessionDetail(session, providers, editingModels, expandedKeys) {
  const activeHolder = session.activeTicketHolderId || null;
  const hasAnyDraft = (session.rounds || []).some((r) => r.draftMarkdown && r.draftMarkdown.trim());
  const completedRounds = (session.rounds || []).filter((r) => r.status === 'completed').length;
  const canEditModels = session.status !== 'running' && session.status !== 'approved';
  const convMap = session.participantConversations || {};

  const latestRound = (session.rounds || []).length > 0
    ? session.rounds[session.rounds.length - 1]
    : null;
  const currentAuthorId = latestRound
    ? latestRound.authorId
    : (session.participants?.[0]?.id || null);
  const latestReviewsById = new Map();
  if (latestRound && Array.isArray(latestRound.reviews)) {
    for (const r of latestRound.reviews) latestReviewsById.set(r.reviewerId, r);
  }

  const membersHtml = (session.participants || []).map((p) => {
    const isAuthor = p.id === currentAuthorId;
    const isHolding = session.status === 'running' && activeHolder === p.id;
    const revEntry = !isAuthor ? latestReviewsById.get(p.id) : null;
    const roleIcon = isAuthor ? ICON_AUTHOR : ICON_REVIEWER;
    const hasConv = Boolean(convMap[p.id]);

    let chipCls = isAuthor ? ' is-role-author' : ' is-role-reviewer';
    let stateBadge = '';
    if (isHolding && isAuthor) {
      chipCls += ' is-holding-author';
      stateBadge = `<span class="design-token-tag is-author-thinking">构建思考中 ${THINKING_DOTS_HTML}</span>`;
    } else if (isHolding && !isAuthor) {
      chipCls += ' is-holding-reviewer';
      stateBadge = `<span class="design-token-tag is-reviewer-thinking">评审思考中 ${THINKING_DOTS_HTML}</span>`;
    } else if (isAuthor) {
      stateBadge = '<span class="design-role-mini is-author">主笔·构建权</span>';
    } else if (revEntry && !revEntry.error) {
      stateBadge = revEntry.verdict === 'approve'
        ? '<span class="design-role-mini is-approved">已通过 ✓</span>'
        : '<span class="design-role-mini is-revise">需修订 ✗</span>';
    } else {
      stateBadge = '<span class="design-role-mini is-reviewer">评审</span>';
    }

    return `
      <button type="button" class="design-member-chip${chipCls} is-clickable" data-trace-pid="${esc(p.id)}" title="点击查看 ${esc(p.name)} 的全部轮次推理过程${hasConv ? `（已绑定原生会话 ${esc(convMap[p.id].slice(0, 8))}）` : ''}">
        <span class="design-chip-icon">${roleIcon}</span>
        <span>${esc(p.name)}</span>
        <span class="design-model-tag">${esc(p.model)}</span>
        ${stateBadge}
      </button>
    `;
  }).join('');

  const modelEditorHtml = (editingModels && canEditModels)
    ? `
      <div class="design-trace-backdrop" id="design-edit-models-backdrop">
        <form class="design-model-modal" id="design-edit-models-form" role="dialog" aria-modal="true" aria-label="切换成员模型">
          <div class="design-members-head">
            <div>
              <strong>切换成员模型</strong>
              <div class="muted" style="font-size:11px;">保存后下次点击「继续讨论」或「重试当前轮」将立即按新模型推进（已生成的方案草稿会自动保留）</div>
            </div>
            <button type="button" class="subtle-btn" id="design-cancel-edit-models-btn">关闭</button>
          </div>
          <div class="design-members-editor">
            ${renderParticipantRowsHtml(providers, session.participants || [], false)}
          </div>
          <div class="design-creator-error hidden" id="design-edit-models-error"></div>
          <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px;">
            <button type="button" class="subtle-btn" id="design-cancel-edit-models-btn-2">取消</button>
            <button type="submit" class="send-btn">保存模型配置</button>
          </div>
        </form>
      </div>
    `
    : '';

  const isApproved = session.status === 'approved';
  const finalCardHtml = isApproved
    ? renderApprovedResultView(session, expandedKeys)
    : '';

  let controlBarHtml = '';
  if (session.status === 'ready') {
    controlBarHtml = `
      <div class="design-ready-bar">
        <div class="design-pause-info">群聊已建好，当前无成员在推理。确认成员与模型后点击启动，将推理权交给首位成员开始第 1 轮。</div>
        <div class="design-pause-controls">
          <label class="design-inline-field">
            <span>讨论轮数</span>
            <input type="number" id="design-continue-rounds" min="1" max="50" value="${session.roundBudget || 6}" />
          </label>
          <button type="button" class="subtle-btn" id="design-toggle-edit-models-bar-btn">换模型</button>
          <button type="button" class="send-btn" id="design-continue-btn">▶ 开始第 1 轮</button>
        </div>
      </div>
    `;
  } else if (session.status === 'running') {
    controlBarHtml = `
      <div class="design-running-bar">
        <div class="design-pause-info">单步串行执行中：仅当前持有推理权的成员在推理，点击任意成员头像可随时查看其推理过程。</div>
        <div class="design-pause-controls">
          <button type="button" class="design-danger-btn" id="design-stop-bar-btn">⏹ 立即停止会话</button>
        </div>
      </div>
    `;
  } else if (session.status === 'failed') {
    controlBarHtml = `
      <div class="design-failed-bar">
        <div class="design-pause-info">已触发失败保护自动停机（已完成 ${completedRounds} 轮）。可切换模型后重试当前轮，或删除会话。</div>
        <div class="design-pause-controls">
          <button type="button" class="subtle-btn" id="design-toggle-edit-models-bar-btn">换模型</button>
          <button type="button" class="send-btn" id="design-continue-btn">↻ 重试当前轮</button>
          ${hasAnyDraft ? '<button type="button" class="subtle-btn" id="design-finalize-btn">定稿已有方案</button>' : ''}
          <button type="button" class="subtle-btn" id="design-delete-bar-btn">删除会话</button>
        </div>
      </div>
    `;
  } else if (session.status === 'paused_for_human' || session.status === 'stopped') {
    controlBarHtml = `
      <div class="design-pause-bar">
        <div class="design-pause-info">会话已暂停（已完成 ${completedRounds} 轮）。可更换成员模型或补充指导后再继续讨论。</div>
        <div class="design-pause-controls">
          <label class="design-inline-field">
            <span>续跑轮数</span>
            <input type="number" id="design-continue-rounds" min="1" max="50" value="3" />
          </label>
          <button type="button" class="subtle-btn" id="design-toggle-edit-models-bar-btn">换模型</button>
          <button type="button" class="send-btn" id="design-continue-btn">▶ 继续讨论</button>
          ${hasAnyDraft ? '<button type="button" class="subtle-btn" id="design-finalize-btn">直接定稿交付</button>' : ''}
        </div>
      </div>
    `;
  }

  return `
    <div class="design-detail-wrap">
      <div class="design-detail-head">
        <div class="design-detail-title-row">
          <h3 class="design-detail-title">${esc(session.title)}</h3>
          ${renderStatusBadge(session.status)}
          <span class="design-round-counter">第 ${session.currentRound || 1} / ${session.roundBudget || 6} 轮</span>
        </div>
        <div class="design-detail-actions">
          ${session.docPath
            ? `<button type="button" class="subtle-btn" data-open-doc="${esc(session.docPath)}">预览 design.md</button>`
            : ''}
          ${session.status === 'running'
            ? '<button type="button" class="design-danger-btn" id="design-stop-btn">⏹ 停止会话</button>'
            : ''}
          ${canEditModels
            ? `<button type="button" class="subtle-btn" id="design-toggle-edit-models-btn">${editingModels ? '收起换模型' : '⚙ 换模型'}</button>`
            : ''}
          ${session.status !== 'approved' && hasAnyDraft
            ? '<button type="button" class="subtle-btn" id="design-finalize-top-btn">提前定稿</button>'
            : ''}
          <button type="button" class="subtle-btn" id="design-delete-btn" title="停止并删除此设计群聊">删除</button>
        </div>
      </div>
      <div class="design-members-bar">${membersHtml}</div>
      ${modelEditorHtml}
      ${session.statusMessage
        ? `<div class="design-status-banner${session.status === 'failed' ? ' is-error' : ''}">${esc(session.statusMessage)}</div>`
        : ''}
      <details class="design-goal-box"${(session.rounds || []).length === 0 ? ' open' : ''}>
        <summary>原始设计目标</summary>
        ${renderClampedMarkdown(`goal-${session.designId}`, session.goal, expandedKeys, { maxChars: 360, maxLines: 6 })}
      </details>

      ${isApproved
        ? finalCardHtml
        : `
          <div class="design-chat-feed">
            ${renderGroupChatFeed(session, expandedKeys)}
          </div>
          ${controlBarHtml}
        `}

      <form class="design-interject-form" id="design-interject-form">
        <textarea id="design-interject-input" rows="2" placeholder="${isApproved
          ? '对定稿不满意或有新补充？输入修改意见，将立即重新开启新一轮多模型评审并同步更新方案…'
          : '随时在群聊中插话指导：补充约束、否定方向或拍板细节（将在下一轮立即生效）…'}"></textarea>
        <button type="submit" class="send-btn">${isApproved ? '继续修改并评审' : '发送指导'}</button>
      </form>
    </div>
  `;
}

function renderCreatorForm(providers, draftParticipants, selectedSeedDocs = [], refBrowser = {}, projCwd = '') {
  const selectedSet = new Set(selectedSeedDocs);
  const selectedChipsHtml = selectedSeedDocs.length > 0
    ? `<div style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:8px;">
         ${selectedSeedDocs.map((p) => {
           const base = p.split('/').filter(Boolean).pop() || p;
           return `<span class="design-model-tag" style="display:inline-flex;align-items:center;gap:6px;padding:3px 8px;" title="${esc(p)}">
             <span>📄 ${esc(base)}</span>
             <button type="button" class="design-remove-seed-btn" data-seed-path="${esc(p)}" style="background:none;border:none;color:inherit;cursor:pointer;padding:0 2px;font-size:13px;" title="移除">×</button>
           </span>`;
         }).join('')}
       </div>`
    : '<div class="muted" style="font-size:12px;margin-bottom:6px;">尚未选择参考文档（可从项目目录/任意目录点选，或手动输入路径）</div>';

  const browserBodyHtml = refBrowser.open
    ? `<div style="border:1px solid rgba(255,255,255,0.12);border-radius:8px;padding:10px;background:rgba(0,0,0,0.2);margin-top:8px;">
         <div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center;margin-bottom:8px;">
           <input type="text" id="design-ref-dir-input" value="${esc(refBrowser.currentDir || '')}" placeholder="输入目录路径，如项目目录或 ~/.humanagent/designs/seeds" style="flex:1;min-width:220px;" />
           <button type="button" class="subtle-btn" id="design-ref-dir-go-btn">打开目录</button>
           ${refBrowser.parentDir ? `<button type="button" class="subtle-btn" id="design-ref-dir-up-btn" data-dir="${esc(refBrowser.parentDir)}">↑ 上级</button>` : ''}
           ${projCwd ? `<button type="button" class="subtle-btn" id="design-ref-dir-proj-btn" data-dir="${esc(projCwd)}">项目目录</button>` : ''}
           <button type="button" class="subtle-btn" id="design-ref-dir-seeds-btn" data-dir="~/.humanagent/designs/seeds">种子目录</button>
         </div>
         ${refBrowser.loading
           ? '<div class="muted" style="font-size:12px;padding:6px 0;">正在读取目录…</div>'
           : refBrowser.error
             ? `<div style="color:#fca5a5;font-size:12px;padding:4px 0;">${esc(refBrowser.error)}</div>`
             : `<div style="max-height:210px;overflow-y:auto;display:flex;flex-direction:column;gap:4px;">
                  ${(refBrowser.dirs || []).map((d) => `
                    <button type="button" class="subtle-btn design-ref-subdir-btn" data-dir="${esc(d.path)}" style="text-align:left;justify-content:flex-start;padding:4px 8px;font-size:12px;">📁 ${esc(d.name)}/</button>
                  `).join('')}
                  ${(refBrowser.files || []).map((f) => `
                    <label style="display:flex;align-items:center;gap:8px;font-weight:400;color:#e5e7eb;cursor:pointer;padding:3px 6px;border-radius:5px;font-size:12px;">
                      <input type="checkbox" class="design-ref-file-checkbox" value="${esc(f.path)}" ${selectedSet.has(f.path) ? 'checked' : ''} />
                      <span>📄 ${esc(f.name)}</span>
                      <span class="design-model-tag">${Math.max(1, Math.round((f.sizeBytes || 0) / 1024))} KB</span>
                    </label>
                  `).join('')}
                  ${(refBrowser.dirs || []).length === 0 && (refBrowser.files || []).length === 0
                    ? '<div class="muted" style="font-size:12px;padding:6px 0;">该目录为空或无可读文件</div>'
                    : ''}
                </div>`}
       </div>`
    : '';

  const seedPickerHtml = `
    <div class="design-form-row">
      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
        <label>参考文档 / 初始种子文档（可选）</label>
        <div style="display:flex;gap:6px;flex-wrap:wrap;">
          <button type="button" class="subtle-btn" id="design-ref-toggle-browser-btn">${refBrowser.open ? '收起目录浏览' : '📂 从目录选择'}</button>
          ${projCwd ? `<button type="button" class="subtle-btn" id="design-ref-quick-proj-btn" data-dir="${esc(projCwd)}">项目目录选文件</button>` : ''}
        </div>
      </div>
      ${selectedChipsHtml}
      <div style="display:flex;gap:6px;align-items:center;">
        <input type="text" id="design-ref-manual-path" placeholder="也可手动粘贴/输入参考文档路径（支持绝对路径或 ~/...）" style="flex:1;" />
        <button type="button" class="subtle-btn" id="design-ref-add-manual-btn">+ 添加路径</button>
      </div>
      ${browserBodyHtml}
    </div>
  `;
  return `
    <form class="design-creator-form" id="design-creator-form">
      <div class="design-creator-head">
        <h3>新建多模型协同设计群聊</h3>
        <div class="muted">全员共用同一份共享 Markdown 文档（design.md）按补丁演进，复用主内核标准推理与 Checkpoint 机制；可从任意目录或项目路径选择参考文档。</div>
      </div>

      <div class="design-form-row">
        <label>设计主题（可选）</label>
        <input type="text" id="design-create-title" placeholder="例如：分布式任务调度器重构方案" />
      </div>

      <div class="design-form-row">
        <label>设计目标与约束（必填）</label>
        <textarea id="design-create-goal" rows="4" required placeholder="描述你想设计的系统、功能、核心约束与验收标准（所有成员均可只读查阅当前项目源码）…"></textarea>
      </div>

      ${seedPickerHtml}

      <div class="design-form-row design-form-inline-row">
        <label for="design-create-budget">每批自动讨论轮数（达到后暂停交由人类决定继续或定稿）</label>
        <input type="number" id="design-create-budget" min="1" max="50" value="6" />
      </div>

      <div class="design-form-row">
        <div class="design-members-head">
          <label>参与设计成员（当前 ${draftParticipants.length} 位，最少 3 位）</label>
          <button type="button" class="subtle-btn" id="design-add-member-btn">+ 添加成员</button>
        </div>
        <div class="design-members-editor" id="design-members-editor">
          ${renderParticipantRowsHtml(providers, draftParticipants, true)}
        </div>
      </div>

      <div class="design-creator-error hidden" id="design-creator-error"></div>

      <div class="design-creator-footer">
        <button type="submit" class="send-btn" id="design-create-submit-btn">创建设计群聊（先建框不启动）</button>
        <button type="button" class="subtle-btn" id="design-create-and-start-btn">创建并立即启动第 1 轮</button>
      </div>
    </form>
  `;
}

export async function refreshDesignView() {
  if (activeController) {
    await activeController.refreshIfChanged();
  }
}

export async function renderDesignView(container, proj, navHooks = {}) {
  const projectId = proj?.id || state.projId || 'gp-mvp';
  const projectCwd = proj?.cwd || '';
  let showCreator = false;
  let editingModels = false;
  let providers = [];
  let selectedSeedDocs = [];
  let refBrowser = {
    open: false,
    currentDir: projectCwd || '~/.humanagent/designs/seeds',
    parentDir: '',
    dirs: [],
    files: [],
    loading: false,
    error: '',
  };
  let designs = [];
  let draftParticipants = [];
  let lastRenderedSig = '';
  let inFlightRefresh = false;
  let lastRenderedDesignId = null;
  let lastRenderedStatus = null;
  const expandedClampKeys = new Set();
  const designScrollCtrl = createStickyScrollController({
    getTarget: () => container.querySelector('.design-main'),
  });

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
      if (res && res.exists === false) {
        refBrowser.error = `目录不存在：${refBrowser.currentDir}`;
      }
    } catch (err) {
      refBrowser.error = err?.message || '读取目录失败';
    } finally {
      refBrowser.loading = false;
      paint(true);
    }
  }

  async function loadData(includeProviders = false) {
    const tasks = [apiClient.listDesigns(projectId).catch(() => ({ designs: [] }))];
    if (includeProviders || providers.length === 0) {
      tasks.push(apiClient.getProviders().catch(() => ({ pool: [] })));
    }
    const [listRes, provRes] = await Promise.all(tasks);
    if (provRes) {
      providers = extractEnabledProviders(provRes);
    }
    designs = Array.isArray(listRes?.designs) ? listRes.designs : [];
    if (draftParticipants.length < 3) {
      draftParticipants = buildDefaultParticipants(providers);
    }
    if (!state.activeDesignId && designs.length > 0) {
      state.activeDesignId = designs[0].designId;
    }
    if (state.activeDesignId && !designs.some((d) => d.designId === state.activeDesignId)) {
      state.activeDesignId = designs[0]?.designId || null;
    }
    if (designs.length === 0) {
      showCreator = true;
    }
  }

  function computeRenderSig() {
    return JSON.stringify({
      projectId,
      showCreator,
      editingModels,
      activeDesignId: state.activeDesignId,
      expandedClamps: Array.from(expandedClampKeys).sort(),
      designs,
      draftParticipants: showCreator ? draftParticipants : null,
    });
  }

  function readParticipantsFromContainer(rootEl) {
    const rows = rootEl.querySelectorAll('.design-member-row');
    return Array.from(rows).map((row, idx) => ({
      id: row.dataset.memberId || `agent-${idx + 1}`,
      name: row.querySelector('.design-member-name-input')?.value?.trim() || `成员 ${idx + 1}`,
      providerId: row.querySelector('.design-member-provider-select')?.value || '',
      model: row.querySelector('.design-member-model-select')?.value || '',
      effort: row.querySelector('.design-member-effort-select')?.value || '',
    }));
  }

  function paint(force = false) {
    const sig = computeRenderSig();
    if (!force && sig === lastRenderedSig && container.querySelector('.design-shell')) {
      return;
    }
    const activeSession = designs.find((d) => d.designId === state.activeDesignId) || null;
    const prevScrollTarget = designScrollCtrl.bind();
    const prevMainScroll = prevScrollTarget?.scrollTop || 0;
    const prevSideScroll = container.querySelector('.design-sidebar')?.scrollTop || 0;
    const prevDraftInput = container.querySelector('#design-interject-input')?.value || '';
    const prevCreatorTitle = container.querySelector('#design-create-title')?.value || '';
    const prevCreatorGoal = container.querySelector('#design-create-goal')?.value || '';
    const prevCreatorBudget = container.querySelector('#design-create-budget')?.value || '';
    const enteringNewSession = Boolean(activeSession && activeSession.designId !== lastRenderedDesignId);
    const transitionedToApproved = Boolean(
      activeSession
      && activeSession.designId === lastRenderedDesignId
      && lastRenderedStatus !== 'approved'
      && activeSession.status === 'approved',
    );
    lastRenderedDesignId = activeSession?.designId || null;
    lastRenderedStatus = activeSession?.status || null;
    lastRenderedSig = sig;

    const listHtml = designs.map((d) => {
      const isActive = !showCreator && d.designId === state.activeDesignId;
      return `
        <button type="button" class="design-session-item${isActive ? ' active' : ''}" data-design-id="${esc(d.designId)}">
          <div class="design-session-item-title">${esc(d.title)}</div>
          <div class="design-session-item-meta">
            ${renderStatusBadge(d.status)}
            <span>${(d.participants || []).length} 模型 · ${(d.rounds || []).length}/${d.roundBudget || 6} 轮</span>
          </div>
        </button>
      `;
    }).join('');

    container.innerHTML = `
      <div class="design-shell" data-project-id="${esc(projectId)}">
        <aside class="design-sidebar">
          <div class="design-sidebar-head">
            <span>设计群聊 (${designs.length})</span>
            <button type="button" class="send-btn design-new-btn" id="design-new-btn">+ 新建</button>
          </div>
          <div class="design-session-list">
            ${listHtml || '<div class="muted" style="padding:10px;font-size:12px;">暂无设计会话，点击右上角新建</div>'}
          </div>
        </aside>
        <section class="design-main">
          ${showCreator || !activeSession
            ? renderCreatorForm(providers, draftParticipants, selectedSeedDocs, refBrowser, projectCwd)
            : renderSessionDetail(activeSession, providers, editingModels, expandedClampKeys)}
        </section>
      </div>
    `;

    const sideEl = container.querySelector('.design-sidebar');
    if (sideEl && prevSideScroll > 0) sideEl.scrollTop = prevSideScroll;
    const restoredInput = container.querySelector('#design-interject-input');
    if (restoredInput && prevDraftInput) restoredInput.value = prevDraftInput;
    const restoredTitle = container.querySelector('#design-create-title');
    if (restoredTitle && prevCreatorTitle) restoredTitle.value = prevCreatorTitle;
    const restoredGoal = container.querySelector('#design-create-goal');
    if (restoredGoal && prevCreatorGoal) restoredGoal.value = prevCreatorGoal;
    const restoredBudget = container.querySelector('#design-create-budget');
    if (restoredBudget && prevCreatorBudget) restoredBudget.value = prevCreatorBudget;

    wireEvents(activeSession);

    const boundScrollEl = designScrollCtrl.bind();
    if (!showCreator && activeSession) {
      if (activeSession.status === 'approved') {
        if ((enteringNewSession || transitionedToApproved) && boundScrollEl) {
          boundScrollEl.scrollTop = 0;
        } else if (boundScrollEl && prevMainScroll > 0) {
          boundScrollEl.scrollTop = prevMainScroll;
        }
      } else if (enteringNewSession) {
        designScrollCtrl.scrollToBottom({ forceStick: true });
      } else if (designScrollCtrl.isSticking()) {
        designScrollCtrl.scrollToBottom();
      } else if (boundScrollEl && prevMainScroll > 0) {
        boundScrollEl.scrollTop = prevMainScroll;
      }
    }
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
    const seedDocs = [...selectedSeedDocs];
    const participants = readParticipantsFromContainer(creatorForm).map((p) => ({
      id: p.id,
      name: p.name,
      providerId: p.providerId,
      model: p.model,
      effort: p.effort || null,
    }));

    if (!goal) {
      errEl.textContent = '请填写设计目标与约束。';
      errEl.classList.remove('hidden');
      return;
    }
    if (participants.length < 3) {
      errEl.textContent = '至少需要选择 3 个独立模型成员。';
      errEl.classList.remove('hidden');
      return;
    }
    errEl.classList.add('hidden');
    if (submitBtn) submitBtn.disabled = true;
    if (startBtn) startBtn.disabled = true;
    try {
      const res = await apiClient.createDesign({
        projectId,
        title: title || null,
        goal,
        participants,
        roundBudget,
        autoStart,
        seedDocs,
      });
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
        const prov = providers.find((p) => p.id === provSel.value);
        const models = getProviderModels(prov);
        modelSel.innerHTML = models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`).join('');
      });
    }
  }

  function wireEvents(activeSession) {
    container.querySelector('#design-new-btn')?.addEventListener('click', async () => {
      showCreator = true;
      editingModels = false;
      await loadData(true);
      if (draftParticipants.length < 3) {
        draftParticipants = buildDefaultParticipants(providers);
      }
      paint(true);
    });

    for (const btn of container.querySelectorAll('.design-session-item')) {
      btn.addEventListener('click', () => {
        state.activeDesignId = btn.dataset.designId;
        showCreator = false;
        editingModels = false;
        paint(true);
      });
    }

    const creatorForm = container.querySelector('#design-creator-form');
    if (creatorForm) {
      wireProviderModelSelects(creatorForm);
      for (const row of creatorForm.querySelectorAll('.design-member-row')) {
        row.querySelector('.design-remove-member-btn')?.addEventListener('click', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          const idx = Number(row.dataset.memberIdx);
          if (draftParticipants.length > 3) {
            draftParticipants.splice(idx, 1);
            paint(true);
          }
        });
      }

      creatorForm.querySelector('#design-add-member-btn')?.addEventListener('click', () => {
        draftParticipants = readParticipantsFromContainer(creatorForm);
        const nextIdx = draftParticipants.length;
        const prov = providers[nextIdx % Math.max(1, providers.length)] || providers[0];
        const models = getProviderModels(prov);
        const letter = String.fromCharCode(65 + (nextIdx % 26));
        draftParticipants.push({
          id: `agent-${nextIdx + 1}`,
          name: `成员 ${letter}`,
          providerId: prov?.id || 'rcc-responses',
          model: models[0] || '',
          effort: '',
        });
        paint(true);
      });

      creatorForm.querySelector('#design-ref-toggle-browser-btn')?.addEventListener('click', () => {
        draftParticipants = readParticipantsFromContainer(creatorForm);
        if (refBrowser.open) {
          refBrowser.open = false;
          paint(true);
        } else {
          void browseRefDir(refBrowser.currentDir || projectCwd || '~/.humanagent/designs/seeds');
        }
      });

      creatorForm.querySelector('#design-ref-quick-proj-btn')?.addEventListener('click', (ev) => {
        draftParticipants = readParticipantsFromContainer(creatorForm);
        const dir = ev.currentTarget.dataset.dir || projectCwd;
        void browseRefDir(dir);
      });

      creatorForm.querySelector('#design-ref-dir-go-btn')?.addEventListener('click', () => {
        draftParticipants = readParticipantsFromContainer(creatorForm);
        const dir = creatorForm.querySelector('#design-ref-dir-input')?.value?.trim() || '';
        void browseRefDir(dir);
      });

      for (const id of ['#design-ref-dir-up-btn', '#design-ref-dir-proj-btn', '#design-ref-dir-seeds-btn']) {
        creatorForm.querySelector(id)?.addEventListener('click', (ev) => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          void browseRefDir(ev.currentTarget.dataset.dir || '');
        });
      }

      for (const btn of creatorForm.querySelectorAll('.design-ref-subdir-btn')) {
        btn.addEventListener('click', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          void browseRefDir(btn.dataset.dir || '');
        });
      }

      for (const cb of creatorForm.querySelectorAll('.design-ref-file-checkbox')) {
        cb.addEventListener('change', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          const p = cb.value;
          if (cb.checked) {
            if (!selectedSeedDocs.includes(p)) selectedSeedDocs.push(p);
          } else {
            selectedSeedDocs = selectedSeedDocs.filter((x) => x !== p);
          }
          paint(true);
        });
      }

      for (const rmBtn of creatorForm.querySelectorAll('.design-remove-seed-btn')) {
        rmBtn.addEventListener('click', () => {
          draftParticipants = readParticipantsFromContainer(creatorForm);
          const p = rmBtn.dataset.seedPath;
          selectedSeedDocs = selectedSeedDocs.filter((x) => x !== p);
          paint(true);
        });
      }

      creatorForm.querySelector('#design-ref-add-manual-btn')?.addEventListener('click', () => {
        draftParticipants = readParticipantsFromContainer(creatorForm);
        const inp = creatorForm.querySelector('#design-ref-manual-path');
        const val = inp?.value?.trim() || '';
        if (val && !selectedSeedDocs.includes(val)) {
          selectedSeedDocs.push(val);
          if (inp) inp.value = '';
          paint(true);
        }
      });

      creatorForm.addEventListener('submit', (ev) => {
        ev.preventDefault();
        void submitCreate(false);
      });
      creatorForm.querySelector('#design-create-and-start-btn')?.addEventListener('click', () => {
        void submitCreate(true);
      });
    }

    if (activeSession) {
      // Unified delegated handler: reuse standard Agent Trace panel (`openTrace`) & Doc Preview panel (`openDoc`)!
      container.querySelector('.design-detail-wrap')?.addEventListener('click', (ev) => {
        const clampBtn = ev.target?.closest?.('[data-toggle-clamp]');
        if (clampBtn) {
          ev.stopPropagation();
          const key = clampBtn.dataset.toggleClamp;
          if (key) {
            if (expandedClampKeys.has(key)) expandedClampKeys.delete(key);
            else expandedClampKeys.add(key);
            const wrap = clampBtn.closest('.design-clamp-wrap');
            if (wrap) {
              const isExp = expandedClampKeys.has(key);
              wrap.classList.toggle('is-expanded', isExp);
              clampBtn.textContent = isExp ? '收起 ▴' : '展开全文 ▾';
            }
          }
          return;
        }
        const tabTrigger = ev.target?.closest?.('[data-open-tab]');
        if (tabTrigger && typeof navHooks.openTab === 'function') {
          ev.stopPropagation();
          void navHooks.openTab(tabTrigger.dataset.openTab);
          return;
        }
        const docTrigger = ev.target?.closest?.('[data-open-doc]');
        if (docTrigger && typeof navHooks.openDoc === 'function') {
          ev.stopPropagation();
          void navHooks.openDoc(docTrigger.dataset.openDoc);
          return;
        }
        const traceTaskTrigger = ev.target?.closest?.('[data-open-trace]');
        if (traceTaskTrigger && traceTaskTrigger.dataset.openTrace && typeof navHooks.openTrace === 'function') {
          ev.stopPropagation();
          void navHooks.openTrace(traceTaskTrigger.dataset.openTrace);
          return;
        }
        const trigger = ev.target?.closest?.('[data-trace-pid]');
        if (!trigger) return;
        const pid = trigger.dataset.tracePid;
        const round = trigger.dataset.traceRound ? Number(trigger.dataset.traceRound) : null;
        // Prefer standard Kernel Task trace when available for this participant
        const latestTaskId = (() => {
          if (activeSession.status === 'running' && activeSession.activeTicketHolderId === pid && activeSession.activeTaskId) {
            return activeSession.activeTaskId;
          }
          for (const r of (activeSession.rounds || []).slice().reverse()) {
            if (round != null && r.round !== round) continue;
            if (r.authorId === pid && r.authorTaskId) return r.authorTaskId;
            const rev = (r.reviews || []).find((x) => x.reviewerId === pid && x.taskId);
            if (rev?.taskId) return rev.taskId;
          }
          return null;
        })();
        if (latestTaskId && typeof navHooks.openTrace === 'function') {
          void navHooks.openTrace(latestTaskId);
        }
      });

      // Pause-time model switching — always reload live provider pool so newly discovered models appear immediately
      const toggleEditModels = async () => {
        editingModels = !editingModels;
        if (editingModels) {
          await loadData(true);
        }
        paint(true);
      };
      container.querySelector('#design-toggle-edit-models-btn')?.addEventListener('click', toggleEditModels);
      container.querySelector('#design-toggle-edit-models-bar-btn')?.addEventListener('click', toggleEditModels);
      container.querySelector('#design-cancel-edit-models-btn')?.addEventListener('click', () => {
        editingModels = false;
        paint(true);
      });
      container.querySelector('#design-cancel-edit-models-btn-2')?.addEventListener('click', () => {
        editingModels = false;
        paint(true);
      });
      container.querySelector('#design-edit-models-backdrop')?.addEventListener('click', (ev) => {
        if (ev.target.id === 'design-edit-models-backdrop') {
          editingModels = false;
          paint(true);
        }
      });

      const editModelsForm = container.querySelector('#design-edit-models-form');
      if (editModelsForm) {
        wireProviderModelSelects(editModelsForm);
        editModelsForm.addEventListener('submit', async (ev) => {
          ev.preventDefault();
          const errEl = editModelsForm.querySelector('#design-edit-models-error');
          const updated = readParticipantsFromContainer(editModelsForm).map((p) => ({
            id: p.id,
            name: p.name,
            providerId: p.providerId,
            model: p.model,
            effort: p.effort || null,
          }));
          try {
            await apiClient.updateDesignParticipants(activeSession.designId, updated);
            editingModels = false;
            await loadData(false);
            paint(true);
          } catch (err) {
            if (errEl) {
              errEl.textContent = err?.message || '保存模型配置失败';
              errEl.classList.remove('hidden');
            }
          }
        });
      }

      const doStop = async () => {
        await apiClient.stopDesign(activeSession.designId);
        await loadData(false);
        paint(true);
      };
      container.querySelector('#design-stop-btn')?.addEventListener('click', doStop);
      container.querySelector('#design-stop-bar-btn')?.addEventListener('click', doStop);

      const doDelete = async () => {
        await apiClient.deleteDesign(activeSession.designId);
        if (state.activeDesignId === activeSession.designId) {
          state.activeDesignId = null;
        }
        editingModels = false;
        await loadData(false);
        paint(true);
      };
      container.querySelector('#design-delete-btn')?.addEventListener('click', doDelete);
      container.querySelector('#design-delete-bar-btn')?.addEventListener('click', doDelete);

      const doFinalize = async () => {
        await apiClient.finalizeDesign(activeSession.designId);
        await loadData(false);
        paint(true);
      };
      container.querySelector('#design-finalize-btn')?.addEventListener('click', doFinalize);
      container.querySelector('#design-finalize-top-btn')?.addEventListener('click', doFinalize);

      container.querySelector('#design-continue-btn')?.addEventListener('click', async () => {
        const roundsInput = container.querySelector('#design-continue-rounds');
        const extra = roundsInput ? Number(roundsInput.value || 3) : null;
        const inputEl = container.querySelector('#design-interject-input');
        const guidance = inputEl?.value?.trim() || '';
        editingModels = false;
        await apiClient.continueDesign(activeSession.designId, extra, guidance);
        if (inputEl) inputEl.value = '';
        await loadData(false);
        paint(true);
      });

      for (const bugBtn of container.querySelectorAll('[data-deliver-bug-kind]')) {
        bugBtn.addEventListener('click', async (ev) => {
          const btn = ev.currentTarget;
          const kind = btn.dataset.deliverBugKind || 'feature';
          const origText = btn.textContent;
          for (const b of container.querySelectorAll('[data-deliver-bug-kind]')) b.disabled = true;
          const isUpdate = btn.dataset.isUpdate === '1';
          btn.textContent = isUpdate
            ? (kind === 'bug' ? '正在同步更新原 Bug…' : '正在同步更新原 Feature…')
            : (kind === 'bug' ? '正在创建 Bug…' : '正在创建 Feature 需求…');
          try {
            await apiClient.deliverDesignToBug(activeSession.designId, kind);
            await loadData(false);
            paint(true);
          } catch (err) {
            for (const b of container.querySelectorAll('[data-deliver-bug-kind]')) b.disabled = false;
            btn.textContent = origText;
            window.alert(`建单失败：${err?.message || err}`);
          }
        });
      }

      container.querySelector('#design-deliver-ticket-btn')?.addEventListener('click', async (ev) => {
        const btn = ev.currentTarget;
        btn.disabled = true;
        btn.textContent = '正在创建 Ticket…';
        try {
          await apiClient.deliverDesignToTicket(activeSession.designId);
          await loadData(false);
          paint(true);
        } catch (err) {
          btn.disabled = false;
          btn.textContent = `创建失败：${err?.message || '重试'}`;
        }
      });

      container.querySelector('#design-interject-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const inputEl = container.querySelector('#design-interject-input');
        const text = inputEl?.value?.trim() || '';
        if (!text) return;
        if (activeSession.status === 'approved') {
          await apiClient.continueDesign(activeSession.designId, 6, text);
        } else {
          await apiClient.interjectDesign(activeSession.designId, text);
        }
        inputEl.value = '';
        designScrollCtrl.setStick(true);
        await loadData(false);
        paint(true);
      });
    }
  }

  async function refreshIfChanged() {
    if (inFlightRefresh) return;
    if (state.activePanel !== 'design' || !container.isConnected) return;
    if (showCreator || editingModels) return;
    const activeEl = document.activeElement;
    if (activeEl && container.contains(activeEl) && ['TEXTAREA', 'INPUT', 'SELECT'].includes(activeEl.tagName)) {
      return;
    }
    inFlightRefresh = true;
    try {
      await loadData(false);
      paint(false);
    } finally {
      inFlightRefresh = false;
    }
  }

  activeController = { projectId, refreshIfChanged };

  if (boundListener) {
    window.removeEventListener('ha:design-updated', boundListener);
  }
  boundListener = () => {
    void refreshIfChanged();
  };
  window.addEventListener('ha:design-updated', boundListener);

  if (boundProvidersListener) {
    window.removeEventListener('ha:providers-updated', boundProvidersListener);
  }
  boundProvidersListener = async () => {
    await loadData(true);
    if (state.activePanel === 'design' && container.isConnected && (showCreator || editingModels)) {
      paint(true);
    }
  };
  window.addEventListener('ha:providers-updated', boundProvidersListener);

  if (elapsedTimerId) {
    clearInterval(elapsedTimerId);
  }
  elapsedTimerId = setInterval(() => {
    if (state.activePanel !== 'design' || !container.isConnected) return;
    syncElapsedTimers(container);
  }, 1000);

  if (!container.querySelector('.design-shell')) {
    container.innerHTML = '<div class="muted" style="padding:16px;">正在加载 Design 会话…</div>';
  }
  await loadData(true);
  paint(true);
}
