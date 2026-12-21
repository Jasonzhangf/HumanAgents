/**
 * Views layer: sole owner of the approval inbox rendering path.
 * Renders a single vertical item-by-item stream (title & metadata on top, full content below,
 * direct actions at the bottom) so narrow and desktop viewports scroll cleanly without split panes.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatOwnerLabel } from '../operators/task-tree.js';
import { classifyApprovalItemKind, isTaskRunning, renderReviewAdviceHtml, formatShortClockTime } from '../operators/op-table.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { deferIfEditing } from '../operators/render-guard.js';

let inboxRenderSeq = 0;
let inboxTouchActive = false;
let inboxLastScrollAt = 0;
let inboxDeferredTimer = 0;
const INBOX_SCROLL_SETTLE_MS = 650;

function ensureInboxScrollGuards(containerEl) {
  const target = containerEl?.closest?.('.center-shell') || containerEl;
  if (!target || typeof target.addEventListener !== 'function' || target.dataset?.inboxScrollGuards === '1') {
    return;
  }
  if (target.dataset) target.dataset.inboxScrollGuards = '1';
  target.addEventListener('touchstart', () => { inboxTouchActive = true; }, { passive: true });
  target.addEventListener('touchmove', () => {
    inboxTouchActive = true;
    inboxLastScrollAt = Date.now();
  }, { passive: true });
  const onTouchEnd = () => { inboxTouchActive = false; };
  target.addEventListener('touchend', onTouchEnd, { passive: true });
  target.addEventListener('touchcancel', onTouchEnd, { passive: true });
  target.addEventListener('scroll', () => { inboxLastScrollAt = Date.now(); }, { passive: true });
  target.addEventListener('wheel', () => { inboxLastScrollAt = Date.now(); }, { passive: true });
}

function isInboxActivelyScrolling() {
  return inboxTouchActive || (Date.now() - inboxLastScrollAt < INBOX_SCROLL_SETTLE_MS);
}

function classifyApprovalItem(item) {
  return classifyApprovalItemKind(item);
}

export function computeInboxSignature(data, filterCat, drafts = state.inboxDrafts) {
  const parts = [`cat:${filterCat || 'all'}`];
  for (const t of (data?.tickets || [])) {
    parts.push([
      t.ticketKey || '',
      t.projectId || '',
      t.ticketTitle || '',
      t.requestedBy || '',
      t.issuedBy || '',
      String(t.itemCount || 0),
      ...(t.items || []).map((i) => {
        const d = drafts?.get?.(i.taskId);
        const aa = i.auditAdvice || null;
        return [
          i.taskId || '',
          i.kind || '',
          i.status || '',
          i.title || '',
          i.targetPath || '',
          i.reason || '',
          i.directiveSummary || '',
          Array.isArray(i.options) ? i.options.join('|') : '',
          aa ? `${aa.status || ''}:${aa.verdict || ''}:${aa.updatedAt || ''}:${String(aa.advice || '').length}` : '',
          d ? `${d.decision || ''}:${d.selectedOption || ''}` : '',
        ].join('\u001d');
      }),
    ].join('\u001f'));
  }
  return parts.join('\u001e');
}

function getDraftForItem(taskId, hasOptions = false) {
  if (!state.inboxDrafts) state.inboxDrafts = new Map();
  if (!state.inboxDrafts.has(taskId)) {
    state.inboxDrafts.set(taskId, {
      decision: hasOptions ? 'option' : 'approve',
      selectedOption: '',
      note: '',
    });
  }
  return state.inboxDrafts.get(taskId);
}

function renderInboxItemCardHtml(item, idx, ticket, showIdx) {
  const opts = Array.isArray(item.options) ? item.options.filter((o) => String(o || '').trim()) : [];
  const hasOptions = opts.length > 0;
  const cls = classifyApprovalItem(item);
  const isPerm = cls === 'permission';
  const draft = getDraftForItem(item.taskId, hasOptions);
  const selectedIdx = hasOptions ? opts.indexOf(draft.selectedOption || '') : -1;
  const matchedTask = (state.allTasks || []).find((t) => t.taskId === item.taskId) || null;
  const grantedPath = isPerm
    ? String(item.targetPath || matchedTask?.targetPath || '').trim()
    : '';
  const roleBadge = item.subagentRoleLabel
    ? `<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#93c5fd;">${esc(item.subagentRoleLabel)}</span>`
    : '';

  const scopeBanner = isPerm
    ? `
      <div class="inbox-perm-banner is-perm">
        <div class="inbox-perm-banner-label">本次审批类型：权限申请（仅授权本次工具/路径访问，不代表批准最终代码提交或任务结案）</div>
        ${grantedPath
          ? `<div class="inbox-perm-target">请求访问路径：<code>${esc(grantedPath)}</code></div>`
          : `<div class="inbox-perm-target">请求放行受限工具/命令操作，放行后任务自动恢复执行</div>`}
      </div>
    `
    : `
      <div class="inbox-perm-banner is-task">
        <div class="inbox-perm-banner-label">本次审批类型：${hasOptions ? '方案裁决（请选择执行方案后继续）' : '任务确认 / 决策审批（批准后任务按当前方案继续推进）'}</div>
      </div>
    `;

  const directiveHtml = item.directiveSummary && item.directiveSummary !== item.reason
    ? `<div style="padding:6px 9px;border-radius:6px;background:rgba(255,255,255,0.03);border:1px solid rgba(255,255,255,0.07);font-size:11.5px;color:#94a3b8;">
        <span style="color:#cbd5e1;font-weight:600;">关联任务：</span>${esc(item.directiveSummary)}${item.directiveSummary.length >= 240 ? '…' : ''}
      </div>`
    : '';

  const audit = item.auditAdvice || null;
  const isAuditRunning = isTaskRunning(audit);
  const auditBtnHtml = `<button type="button" class="subtle-btn" data-inbox-audit-task="${esc(item.taskId)}" ${isAuditRunning ? 'disabled' : ''} title="派发项目独立只读 Reviewer 核查事实并给出建议">${isAuditRunning ? '独立审计中...' : '独立审计'}</button>`;
  const canApply = Boolean(audit) && !isAuditRunning && Boolean(String(audit.advice || '').trim());
  const encodedAdvice = canApply ? encodeURIComponent(String(audit.advice || '').trim()) : '';
  const auditCardHtml = renderReviewAdviceHtml(audit, {
    isRunning: isAuditRunning,
    style: 'margin:4px 0;',
    headStyle: 'display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;',
    headActionsHtml: canApply
      ? `<button type="button" class="send-btn" style="padding:3px 10px;font-size:11.5px;" data-inbox-apply-audit="${esc(item.taskId)}" data-audit-advice="${esc(encodedAdvice)}" title="将独立审计建议自动填入「其他」补充说明框以便直接打回">填入「其他」并打回</button>`
      : '',
    bodyHtml: audit?.advice ? renderMarkdown(String(audit.advice)) : '',
    bodyStyle: 'margin-top:6px;',
  });

  const directActionButtons = isPerm
    ? `
      <div class="inbox-card-actions">
        <button type="button" class="send-btn" data-inbox-quick-action="approve" data-task-id="${esc(item.taskId)}">立即授权并继续</button>
        ${grantedPath && ticket.projectId ? `<button type="button" class="subtle-btn" data-inbox-quick-action="approve-remember" data-task-id="${esc(item.taskId)}" data-grant-path="${esc(grantedPath)}" data-grant-project="${esc(ticket.projectId)}">永久授权此目录并继续</button>` : ''}
        ${auditBtnHtml}
        <button type="button" class="subtle-btn danger-btn" data-inbox-quick-action="reject" data-task-id="${esc(item.taskId)}">拒绝权限</button>
      </div>
    `
    : (hasOptions
      ? `
        <div class="inbox-card-actions">
          <button type="button" class="send-btn" data-inbox-quick-action="approve-option" data-task-id="${esc(item.taskId)}">${selectedIdx >= 0 ? `确认方案 ${selectedIdx + 1} 并继续` : '确认所选方案并继续'}</button>
          ${auditBtnHtml}
          <button type="button" class="subtle-btn danger-btn" data-inbox-quick-action="reject" data-task-id="${esc(item.taskId)}">拒绝并关闭任务</button>
        </div>
      `
      : `
        <div class="inbox-card-actions">
          <button type="button" class="send-btn" data-inbox-quick-action="approve" data-task-id="${esc(item.taskId)}">批准任务继续执行</button>
          ${auditBtnHtml}
          <button type="button" class="subtle-btn danger-btn" data-inbox-quick-action="reject" data-task-id="${esc(item.taskId)}">拒绝并关闭任务</button>
        </div>
      `);

  return `
    <div class="inbox-item-card ${isPerm ? 'is-perm-card' : 'is-task-card'}" data-inbox-item-task="${esc(item.taskId)}">
      <div class="inbox-item-head">
        ${showIdx ? `<span class="inbox-item-idx">第 ${idx + 1} 项</span>` : ''}
        <span class="inbox-type-pill ${isPerm ? 'is-perm' : 'is-task'}">${isPerm ? '权限申请' : (hasOptions ? '方案裁决' : '任务确认')}</span>
        ${roleBadge}
        <span class="inbox-item-title">${esc(isPerm && grantedPath ? `访问路径 ${grantedPath}` : (item.title || item.taskId))}</span>
      </div>
      ${scopeBanner}
      ${directiveHtml}
      <div class="inbox-item-reason md-body">${renderMarkdown(item.reason || '请确认')}</div>
      ${auditCardHtml}
      ${hasOptions ? `
        <div class="inbox-opt-list">
          ${opts.map((opt, optIdx) => {
            const isPicked = draft.selectedOption === opt;
            return `<button type="button" class="inbox-opt-card ${isPicked ? 'selected' : ''}" data-inbox-item-opt="${esc(opt)}" data-task-id="${esc(item.taskId)}">
              <span class="inbox-opt-radio">${isPicked ? '✓' : (optIdx + 1)}</span>
              <span class="inbox-opt-text">${esc(opt)}</span>
            </button>`;
          }).join('')}
        </div>
      ` : ''}
      <input type="text" class="inbox-item-note" data-inbox-item-note="${esc(item.taskId)}" placeholder="${isPerm ? '补充说明（可选）' : '补充审批意见或执行要求（可选）'}" value="${esc(draft.note || '')}" />
      ${directActionButtons}
    </div>
  `;
}

function renderInboxTicketCardHtml(tk) {
  const timeText = formatShortClockTime(tk.createdAt);
  const issuedLabel = tk.issuedByLabel || formatOwnerLabel(tk.issuedBy || tk.originInitiator);
  const requestedLabel = tk.requestedByLabel || formatOwnerLabel(tk.requestedBy);
  const items = Array.isArray(tk.items) ? tk.items : [];
  const showIdx = items.length > 1;
  return `
    <article class="inbox-ticket-card" data-inbox-ticket-card="${esc(tk.ticketKey)}">
      <header class="inbox-detail-head">
        <div style="min-width:0;width:100%;">
          <div class="inbox-detail-badges">
            <span class="inbox-proj-tag">项目：${esc(tk.projectName || tk.projectId)}</span>
            <span class="inbox-ticket-badge">来自：${esc(issuedLabel)}</span>
            <span class="task-meta">提出：${esc(requestedLabel)}${timeText ? ` · ${esc(timeText)}` : ''} · ${esc(tk.ticketKey)}</span>
          </div>
          <h4 class="inbox-ticket-title">${esc(tk.ticketTitle || tk.ticketKey)}</h4>
        </div>
      </header>
      <div class="inbox-items-list">
        ${items.map((item, idx) => renderInboxItemCardHtml(item, idx, tk, showIdx)).join('')}
      </div>
      ${items.length > 1 ? `
        <footer class="inbox-submit-bar">
          <span class="task-meta">本单共 ${items.length} 项，可逐条处理或一键批准全部</span>
          <button type="button" class="send-btn" data-inbox-submit-ticket="${esc(tk.ticketKey)}">一键批准本单全部（${items.length} 项）</button>
        </footer>
      ` : ''}
    </article>
  `;
}

export function renderApprovalInboxFromData(containerEl, data, { forceRedraw = false } = {}) {
  const allTickets = Array.isArray(data?.tickets) ? data.tickets : [];
  const allProjects = Array.isArray(data?.projects) ? data.projects : [];
  const filterCat = state.inboxCategoryFilter || 'all'; // 'all' | 'permission' | 'task'

  let permCount = 0;
  let taskCount = 0;
  for (const tk of allTickets) {
    for (const it of (tk.items || [])) {
      if (classifyApprovalItem(it) === 'permission') permCount += 1;
      else taskCount += 1;
    }
  }

  const itemMatchesCat = (it) => {
    if (filterCat === 'all') return true;
    const cls = classifyApprovalItem(it);
    return filterCat === 'permission' ? cls === 'permission' : cls !== 'permission';
  };

  const projects = allProjects
    .map((proj) => {
      const projTickets = (proj.tickets || [])
        .map((tk) => {
          const filteredItems = (tk.items || []).filter(itemMatchesCat);
          return filteredItems.length > 0 ? { ...tk, items: filteredItems, itemCount: filteredItems.length } : null;
        })
        .filter(Boolean);
      const itemCount = projTickets.reduce((acc, t) => acc + t.itemCount, 0);
      return projTickets.length > 0
        ? { ...proj, tickets: projTickets, ticketCount: projTickets.length, itemCount }
        : null;
    })
    .filter(Boolean);

  const fallbackTickets = projects.length === 0
    ? allTickets
      .map((tk) => {
        const filteredItems = (tk.items || []).filter(itemMatchesCat);
        return filteredItems.length > 0 ? { ...tk, items: filteredItems, itemCount: filteredItems.length } : null;
      })
      .filter(Boolean)
    : [];

  ensureInboxScrollGuards(containerEl);
  const alreadyRendered = Boolean(containerEl.querySelector('.approval-inbox-root'));
  const nextSig = computeInboxSignature(data, filterCat, state.inboxDrafts);
  if (!forceRedraw && alreadyRendered && containerEl.dataset.inboxSig === nextSig) {
    return;
  }
  if (!forceRedraw && alreadyRendered && isInboxActivelyScrolling()) {
    state.lastApprovalInboxData = data;
    if (inboxDeferredTimer) clearTimeout(inboxDeferredTimer);
    inboxDeferredTimer = setTimeout(() => {
      inboxDeferredTimer = 0;
      if (state.viewMode !== 'approval-inbox') return;
      renderApprovalInboxFromData(containerEl, state.lastApprovalInboxData || data, { forceRedraw: false });
    }, INBOX_SCROLL_SETTLE_MS);
    return;
  }
  if (!forceRedraw && alreadyRendered && deferIfEditing(containerEl, () => {
    renderApprovalInboxFromData(containerEl, state.lastApprovalInboxData || data, { forceRedraw: false });
  })) {
    return;
  }

  const emptyMessage = filterCat === 'permission'
    ? '当前没有待处理的权限申请'
    : (filterCat === 'task' ? '当前没有待确认的任务审批' : '当前没有待审批项');

  const streamHtml = projects.length > 0
    ? projects.map((proj) => {
        const pid = String(proj.projectId || '').trim();
        const jumpProjBtn = pid && pid !== 'global'
          ? `<button type="button" class="subtle-btn" style="font-size:11px;padding:2px 8px;" data-select-agent="${esc(`${pid}:explicit`)}" data-proj-id="${esc(pid)}" data-scope-type="workspace">前往原项目 ›</button>`
          : '';
        return `
        <section class="inbox-proj-section">
          <div class="inbox-proj-head">
            <span>${esc(proj.projectName || proj.projectId)}</span>
            <span style="display:inline-flex;align-items:center;gap:8px;">
              <span class="task-meta">${proj.ticketCount} 单 · ${proj.itemCount} 项</span>
              ${jumpProjBtn}
            </span>
          </div>
          ${(proj.tickets || []).map((tk) => renderInboxTicketCardHtml(tk)).join('')}
        </section>
      `;
      }).join('')
    : (fallbackTickets.length > 0
      ? fallbackTickets.map((tk) => renderInboxTicketCardHtml(tk)).join('')
      : `<div class="msg system" style="margin:12px;">${emptyMessage}</div>`);

  withPreservedScroll(containerEl, () => {
    containerEl.innerHTML = `
      <div class="approval-inbox-root">
        <div class="history-head">
          <div>
            <h3 style="margin:0;font-size:16px;">审批收件箱</h3>
            <div class="task-meta">权限申请 ${permCount} 项 · 任务确认 ${taskCount} 项 · 逐条审批，点击立即生效</div>
          </div>
          <div class="mem-head-actions">
            <button type="button" class="subtle-btn" data-inbox-refresh="1">刷新</button>
            <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
          </div>
        </div>
        <div class="inbox-cat-tabs" role="tablist" aria-label="审批类型筛选">
          <button type="button" role="tab" aria-selected="${filterCat === 'all'}" class="mem-tab-btn ${filterCat === 'all' ? 'active' : ''}" data-inbox-cat="all">
            全部 <span class="mem-count-pill">${permCount + taskCount}</span>
          </button>
          <button type="button" role="tab" aria-selected="${filterCat === 'permission'}" class="mem-tab-btn ${filterCat === 'permission' ? 'active' : ''}" data-inbox-cat="permission">
            权限申请 <span class="mem-count-pill">${permCount}</span>
          </button>
          <button type="button" role="tab" aria-selected="${filterCat === 'task'}" class="mem-tab-btn ${filterCat === 'task' ? 'active' : ''}" data-inbox-cat="task">
            任务确认 / 方案 <span class="mem-count-pill">${taskCount}</span>
          </button>
        </div>
        <div class="inbox-stream">${streamHtml}</div>
      </div>
    `;
  });
  containerEl.dataset.inboxSig = nextSig;
  state.lastApprovalInboxData = data;
}

export async function renderApprovalInboxView(containerEl, forceRedraw = false) {
  const seq = ++inboxRenderSeq;
  const alreadyRendered = Boolean(containerEl.querySelector('.approval-inbox-root'));
  if (!alreadyRendered) {
    containerEl.innerHTML = '<div class="msg system">加载审批收件箱...</div>';
    delete containerEl.dataset.inboxSig;
  }

  const data = await apiClient.getApprovalInbox();
  if (seq !== inboxRenderSeq || state.viewMode !== 'approval-inbox') {
    return;
  }
  renderApprovalInboxFromData(containerEl, data, { forceRedraw });
}
