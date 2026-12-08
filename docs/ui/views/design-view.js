/**
 * Views layer: Multi-Model Collaborative Design Mode (`Design` tab).
 * Enforces dialog-first creation, strict single-inference-token sequential execution,
 * hard failure-halt protection, always-available stop/delete controls, and flicker-free diff rendering.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatTimelineTime } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';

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

function renderReviewCard(rev) {
  const isApprove = rev.verdict === 'approve' && !rev.error;
  const verdictCls = isApprove ? 'design-verdict-approve' : 'design-verdict-revise';
  const verdictLabel = rev.error
    ? '⚠ 评审失败'
    : (isApprove ? '✓ 审批通过' : '✗ 需修订');

  const hasStructured = Boolean(
    (rev.pros && rev.pros.trim())
    || (rev.cons && rev.cons.trim())
    || (rev.alternativeProposal && rev.alternativeProposal.trim()),
  );

  let bodyHtml = '';
  if (rev.error) {
    bodyHtml = `<div class="design-review-error">${esc(rev.error)}</div>`;
  } else if (hasStructured) {
    bodyHtml = `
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
    bodyHtml = `<div class="md-body">${renderMarkdown(rev.rawMarkdown || '（空评审）')}</div>`;
  }

  return `
    <div class="design-review-card ${verdictCls}">
      <div class="design-review-head">
        <div class="design-review-author-line">
          <span class="design-role-icon-pill is-reviewer" title="评审 / 审批角色">${ICON_REVIEWER}<span>评审</span></span>
          <span class="design-member-name">${esc(rev.reviewerName)}</span>
          <span class="design-model-tag">${esc(rev.providerId)} / ${esc(rev.model)}</span>
        </div>
        <span class="design-verdict-pill ${verdictCls}">${verdictLabel}</span>
      </div>
      <div class="design-review-body">${bodyHtml}</div>
    </div>
  `;
}

function renderRoundCard(round, session) {
  const participants = Array.isArray(session.participants) ? session.participants : [];
  const totalParticipants = participants.length;
  const expectedReviewers = Math.max(0, totalParticipants - 1);
  const doneReviewers = Array.isArray(round.reviews) ? round.reviews.length : 0;
  const isLiveRound = session.status === 'running' && round.round === session.currentRound;
  const activeHolder = isLiveRound ? (session.activeTicketHolderId || null) : null;
  const sinceIso = session.updatedAt || round.startedAt;

  const roundStatusLabel = round.status === 'authoring'
    ? '主笔思考与构建中…'
    : round.status === 'reviewing'
      ? `依次单步评审中（${doneReviewers}/${expectedReviewers}）…`
      : round.status === 'failed'
        ? '本轮失败（已自动停机）'
        : round.unanimousApproved
          ? '全票通过'
          : '未全票，构建权移交下一位主笔';

  const roundStatusCls = round.unanimousApproved
    ? 'is-approved'
    : round.status === 'failed'
      ? 'is-failed'
      : (round.status === 'authoring' || round.status === 'reviewing')
        ? 'is-running'
        : 'is-revise';

  const authorThinkingHtml = (!round.draftMarkdown && round.status === 'authoring')
    ? `
      <div class="design-thinking-card is-author">
        <div class="design-thinking-icon-wrap is-author">${ICON_AUTHOR}</div>
        <div class="design-thinking-copy">
          <div class="design-thinking-title">
            <span>主笔 ${esc(round.authorName)}（${esc(round.authorModel)}）正在思考并构建方案 v${round.round}</span>
            ${THINKING_DOTS_HTML}
          </div>
          <div class="design-thinking-sub">
            <span>持有本轮构建权（只读查阅项目代码并起草完整方案，其余成员静默等待）</span>
            <span class="design-live-elapsed" data-since="${esc(sinceIso)}">${esc(formatElapsedSince(sinceIso))}</span>
          </div>
        </div>
      </div>
    `
    : '';

  const reviewedIds = new Set((round.reviews || []).map((r) => r.reviewerId));
  const pendingReviewers = (round.status === 'reviewing' && isLiveRound)
    ? participants.filter((p) => p.id !== round.authorId && !reviewedIds.has(p.id))
    : [];

  const pendingCardsHtml = pendingReviewers.map((p) => {
    const isThinkingNow = activeHolder === p.id;
    if (isThinkingNow) {
      return `
        <div class="design-thinking-card is-reviewer">
          <div class="design-thinking-icon-wrap is-reviewer">${ICON_REVIEWER}</div>
          <div class="design-thinking-copy">
            <div class="design-thinking-title">
              <span>评审 ${esc(p.name)}（${esc(p.model)}）正在思考并撰写正反面意见</span>
              ${THINKING_DOTS_HTML}
            </div>
            <div class="design-thinking-sub">
              <span>持有当前评审推理权（阅读代码与方案 v${round.round}）</span>
              <span class="design-live-elapsed" data-since="${esc(sinceIso)}">${esc(formatElapsedSince(sinceIso))}</span>
            </div>
          </div>
        </div>
      `;
    }
    return `
      <div class="design-waiting-card">
        <span class="design-role-icon-pill is-reviewer">${ICON_REVIEWER}<span>待评审</span></span>
        <span class="design-member-name">${esc(p.name)}</span>
        <span class="design-model-tag">${esc(p.model)}</span>
        <span class="design-waiting-note">等待移交推理权…</span>
      </div>
    `;
  }).join('');

  const reviewsHtml = (doneReviewers > 0 || pendingCardsHtml)
    ? `<div class="design-reviews-grid">${(round.reviews || []).map(renderReviewCard).join('')}${pendingCardsHtml}</div>`
    : '';

  return `
    <article class="design-round-card">
      <div class="design-round-head">
        <div class="design-round-title">
          <span class="design-round-num">第 ${round.round} 轮</span>
          <span class="design-author-badge">${ICON_AUTHOR}<span>主笔 · 构建权：${esc(round.authorName)}</span></span>
          <span class="design-model-tag">${esc(round.authorProviderId)} / ${esc(round.authorModel)}</span>
        </div>
        <span class="design-status-pill ${roundStatusCls}">${esc(roundStatusLabel)}</span>
      </div>
      ${round.error ? `<div class="design-review-error">${esc(round.error)}</div>` : ''}
      ${round.draftMarkdown
        ? `<div class="design-draft-box">
             <div class="design-draft-label">${ICON_AUTHOR}<span>设计方案 v${round.round}</span></div>
             <div class="md-body">${renderMarkdown(round.draftMarkdown)}</div>
           </div>`
        : authorThinkingHtml}
      ${reviewsHtml}
    </article>
  `;
}

function renderSessionDetail(session) {
  const activeHolder = session.activeTicketHolderId || null;
  const hasAnyDraft = (session.rounds || []).some((r) => r.draftMarkdown && r.draftMarkdown.trim());
  const completedRounds = (session.rounds || []).filter((r) => r.status === 'completed').length;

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
      <span class="design-member-chip${chipCls}" title="${esc(`${isAuthor ? '本轮主笔（构建权）' : '本轮评审角色'} · ${p.providerId}/${p.model}${p.effort ? ` (${p.effort})` : ''}`)}">
        <span class="design-chip-icon">${roleIcon}</span>
        <span>${esc(p.name)}</span>
        <span class="design-model-tag">${esc(p.model)}</span>
        ${stateBadge}
      </span>
    `;
  }).join('');

  const humanByRound = new Map();
  for (const hm of (session.humanMessages || [])) {
    const r = Number(hm.round || 1);
    if (!humanByRound.has(r)) humanByRound.set(r, []);
    humanByRound.get(r).push(hm);
  }

  const roundsHtml = (session.rounds || []).map((r) => {
    const hms = humanByRound.get(r.round) || [];
    const hmHtml = hms.map((m) => `
      <div class="design-human-bubble">
        <div class="design-human-meta">人类插话 · ${esc(formatTimelineTime(m.createdAt))}</div>
        <div class="md-body">${renderMarkdown(m.content)}</div>
      </div>
    `).join('');
    return renderRoundCard(r, session) + hmHtml;
  }).join('');

  const maxRoundRendered = (session.rounds || []).reduce((acc, r) => Math.max(acc, r.round), 0);
  const trailingHms = (session.humanMessages || [])
    .filter((m) => Number(m.round || 1) > maxRoundRendered)
    .map((m) => `
      <div class="design-human-bubble">
        <div class="design-human-meta">人类插话（将在下一轮生效）· ${esc(formatTimelineTime(m.createdAt))}</div>
        <div class="md-body">${renderMarkdown(m.content)}</div>
      </div>
    `).join('');

  const finalCardHtml = session.status === 'approved' && session.finalDesignMarkdown
    ? `
      <section class="design-final-card">
        <div class="design-final-head">
          <div>
            <div class="design-final-title">最终设计交付案</div>
            ${session.finalDesignPath ? `<div class="design-final-path">已保存：${esc(session.finalDesignPath)}</div>` : ''}
          </div>
          <div class="design-final-actions">
            ${session.deliveredTicketId
              ? `<span class="design-status-pill is-approved">已转 Ticket：${esc(session.deliveredTicketId)}</span>`
              : `<button type="button" class="send-btn" id="design-deliver-ticket-btn">一键转为开发 Ticket</button>`}
          </div>
        </div>
        <div class="md-body design-final-body">${renderMarkdown(session.finalDesignMarkdown)}</div>
      </section>
    `
    : '';

  let controlBarHtml = '';
  if (session.status === 'ready') {
    controlBarHtml = `
      <div class="design-ready-bar">
        <div class="design-pause-info">群聊已建好，当前没有任何成员在推理。确认目标与成员后点击启动，将推理权交给首位成员开始第 1 轮。</div>
        <div class="design-pause-controls">
          <label class="design-inline-field">
            <span>讨论轮数</span>
            <input type="number" id="design-continue-rounds" min="1" max="50" value="${session.roundBudget || 6}" />
          </label>
          <button type="button" class="send-btn" id="design-continue-btn">▶ 开始第 1 轮</button>
        </div>
      </div>
    `;
  } else if (session.status === 'running') {
    controlBarHtml = `
      <div class="design-running-bar">
        <div class="design-pause-info">单步串行执行中：仅当前持有推理权的成员在推理，其余成员静默等待。</div>
        <div class="design-pause-controls">
          <button type="button" class="design-danger-btn" id="design-stop-bar-btn">⏹ 立即停止会话</button>
        </div>
      </div>
    `;
  } else if (session.status === 'failed') {
    controlBarHtml = `
      <div class="design-failed-bar">
        <div class="design-pause-info">已触发失败保护自动停机（已完成 ${completedRounds} 轮），系统不会自动继续消耗 Token。排查原因后可重试当前轮或删除会话。</div>
        <div class="design-pause-controls">
          <button type="button" class="send-btn" id="design-continue-btn">↻ 重试当前轮</button>
          ${hasAnyDraft ? '<button type="button" class="subtle-btn" id="design-finalize-btn">定稿已有方案</button>' : ''}
          <button type="button" class="subtle-btn" id="design-delete-bar-btn">删除会话</button>
        </div>
      </div>
    `;
  } else if (session.status === 'paused_for_human' || session.status === 'stopped') {
    controlBarHtml = `
      <div class="design-pause-bar">
        <div class="design-pause-info">会话已暂停（已完成 ${completedRounds} 轮），当前无任何成员在推理。</div>
        <div class="design-pause-controls">
          <label class="design-inline-field">
            <span>续跑轮数</span>
            <input type="number" id="design-continue-rounds" min="1" max="50" value="3" />
          </label>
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
          ${session.status === 'running'
            ? '<button type="button" class="design-danger-btn" id="design-stop-btn">⏹ 停止会话</button>'
            : ''}
          ${session.status !== 'approved' && hasAnyDraft
            ? '<button type="button" class="subtle-btn" id="design-finalize-top-btn">提前定稿</button>'
            : ''}
          <button type="button" class="subtle-btn" id="design-delete-btn" title="停止并删除此设计群聊">删除</button>
        </div>
      </div>
      <div class="design-members-bar">${membersHtml}</div>
      ${session.statusMessage
        ? `<div class="design-status-banner${session.status === 'failed' ? ' is-error' : ''}">${esc(session.statusMessage)}</div>`
        : ''}
      <details class="design-goal-box" open>
        <summary>原始设计目标</summary>
        <div class="md-body">${renderMarkdown(session.goal)}</div>
      </details>

      <div class="design-timeline">
        ${roundsHtml || (session.status === 'ready'
          ? '<div class="design-loading-hint">尚未启动推理。你可以先在下方补充约束，或直接点击「开始第 1 轮」。</div>'
          : '<div class="design-loading-hint">正在等待当前持有推理权的成员输出…</div>')}
        ${trailingHms}
      </div>

      ${finalCardHtml}
      ${controlBarHtml}

      ${session.status !== 'approved' ? `
        <form class="design-interject-form" id="design-interject-form">
          <textarea id="design-interject-input" rows="2" placeholder="随时插话指导：补充约束、否定方向或拍板细节（将在下一轮立即生效）…"></textarea>
          <button type="submit" class="send-btn">发送指导</button>
        </form>
      ` : ''}
    </div>
  `;
}

function renderCreatorForm(providers, draftParticipants) {
  const providerOpts = providers.map((p) => (
    `<option value="${esc(p.id)}">${esc(p.label || p.id)} (${esc(p.id)})</option>`
  )).join('');

  const rowsHtml = draftParticipants.map((m, idx) => {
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
      <div class="design-member-row" data-member-idx="${idx}">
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
        <button type="button" class="subtle-btn design-remove-member-btn" ${draftParticipants.length <= 3 ? 'disabled title="至少需要 3 位设计成员"' : ''}>移除</button>
      </div>
    `;
  }).join('');

  return `
    <form class="design-creator-form" id="design-creator-form">
      <div class="design-creator-head">
        <h3>新建多模型协同设计群聊</h3>
        <div class="muted">先创建群聊对话框，确认至少 3 位模型成员与目标后再手动启动。运行时严格单步移交推理权（同时只有 1 位成员推理），遇错立即停机保护。</div>
      </div>

      <div class="design-form-row">
        <label>设计主题（可选）</label>
        <input type="text" id="design-create-title" placeholder="例如：分布式任务调度器重构方案" />
      </div>

      <div class="design-form-row">
        <label>设计目标与约束（必填）</label>
        <textarea id="design-create-goal" rows="4" required placeholder="描述你想设计的系统、功能、核心约束与验收标准（所有成员均可只读查阅当前项目源码）…"></textarea>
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
        <div class="design-members-editor" id="design-members-editor">
          ${rowsHtml}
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

export async function renderDesignView(container, proj) {
  const projectId = proj?.id || state.projId || 'gp-mvp';
  let showCreator = false;
  let providers = [];
  let designs = [];
  let draftParticipants = [];
  let lastRenderedSig = '';
  let inFlightRefresh = false;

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
      activeDesignId: state.activeDesignId,
      designs,
      draftParticipants: showCreator ? draftParticipants : null,
    });
  }

  function readDraftParticipantsFromDom() {
    const rows = container.querySelectorAll('.design-member-row');
    if (!rows.length) return draftParticipants;
    return Array.from(rows).map((row, idx) => ({
      id: `agent-${idx + 1}`,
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
    const prevMainScroll = container.querySelector('.design-main')?.scrollTop || 0;
    const prevSideScroll = container.querySelector('.design-sidebar')?.scrollTop || 0;
    const prevDraftInput = container.querySelector('#design-interject-input')?.value || '';
    lastRenderedSig = sig;

    const activeSession = designs.find((d) => d.designId === state.activeDesignId) || null;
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
            ? renderCreatorForm(providers, draftParticipants)
            : renderSessionDetail(activeSession)}
        </section>
      </div>
    `;

    const mainEl = container.querySelector('.design-main');
    const sideEl = container.querySelector('.design-sidebar');
    if (mainEl && prevMainScroll > 0) mainEl.scrollTop = prevMainScroll;
    if (sideEl && prevSideScroll > 0) sideEl.scrollTop = prevSideScroll;
    const restoredInput = container.querySelector('#design-interject-input');
    if (restoredInput && prevDraftInput) restoredInput.value = prevDraftInput;

    wireEvents(activeSession);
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
    const participants = readDraftParticipantsFromDom().map((p) => ({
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
      });
      if (res?.design) {
        state.activeDesignId = res.design.designId;
        showCreator = false;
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

  function wireEvents(activeSession) {
    container.querySelector('#design-new-btn')?.addEventListener('click', () => {
      showCreator = true;
      if (draftParticipants.length < 3) {
        draftParticipants = buildDefaultParticipants(providers);
      }
      paint(true);
    });

    for (const btn of container.querySelectorAll('.design-session-item')) {
      btn.addEventListener('click', () => {
        state.activeDesignId = btn.dataset.designId;
        showCreator = false;
        paint(true);
      });
    }

    const creatorForm = container.querySelector('#design-creator-form');
    if (creatorForm) {
      for (const row of creatorForm.querySelectorAll('.design-member-row')) {
        const provSel = row.querySelector('.design-member-provider-select');
        const modelSel = row.querySelector('.design-member-model-select');
        provSel?.addEventListener('change', () => {
          const prov = providers.find((p) => p.id === provSel.value);
          const models = getProviderModels(prov);
          modelSel.innerHTML = models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`).join('');
        });
        row.querySelector('.design-remove-member-btn')?.addEventListener('click', () => {
          draftParticipants = readDraftParticipantsFromDom();
          const idx = Number(row.dataset.memberIdx);
          if (draftParticipants.length > 3) {
            draftParticipants.splice(idx, 1);
            paint(true);
          }
        });
      }

      creatorForm.querySelector('#design-add-member-btn')?.addEventListener('click', () => {
        draftParticipants = readDraftParticipantsFromDom();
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

      creatorForm.addEventListener('submit', (ev) => {
        ev.preventDefault();
        void submitCreate(false);
      });
      creatorForm.querySelector('#design-create-and-start-btn')?.addEventListener('click', () => {
        void submitCreate(true);
      });
    }

    if (activeSession) {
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
        await apiClient.continueDesign(activeSession.designId, extra, guidance);
        if (inputEl) inputEl.value = '';
        await loadData(false);
        paint(true);
      });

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
        await apiClient.interjectDesign(activeSession.designId, text);
        inputEl.value = '';
        await loadData(false);
        paint(true);
      });
    }
  }

  async function refreshIfChanged() {
    if (inFlightRefresh) return;
    if (state.activePanel !== 'design' || !container.isConnected) return;
    if (showCreator) return;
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
