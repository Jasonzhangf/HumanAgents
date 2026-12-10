/**
 * Views layer: sole owner of the approval inbox rendering path.
 * Separates permission grants (path/tool access) from task confirmations/decisions,
 * clearly states what is being approved, and supports direct one-click propagation.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatOwnerLabel } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { isTaskRunning } from '../operators/op-table.js';

let inboxRenderSeq = 0;

function extractOutsideWorkspacePath(reason) {
  const txt = String(reason || '');
  const markers = [
    'sandbox: path outside workspace (approval required): ',
    'sandbox: path outside workspace: ',
  ];
  for (const m of markers) {
    const idx = txt.indexOf(m);
    if (idx >= 0) {
      const rest = txt.slice(idx + m.length).trim();
      const firstLine = rest.split(/\r?\n/)[0].trim();
      if (firstLine) return firstLine;
    }
  }
  return '';
}

function classifyApprovalItem(item) {
  const opts = Array.isArray(item.options) ? item.options.filter((o) => String(o || '').trim()) : [];
  if (item.kind === 'permission') return 'permission';
  if (opts.length > 0) return 'decision';
  return 'task';
}

function computeInboxSignature(data, selectedTicketKey, filterCat) {
  const parts = [selectedTicketKey || '', `cat:${filterCat || 'all'}`];
  for (const t of (data?.tickets || [])) {
    parts.push([
      t.ticketKey || '',
      t.projectId || '',
      t.requestedBy || '',
      String(t.itemCount || 0),
      ...(t.items || []).map((i) => `${i.taskId}:${i.kind || ''}:${i.status}:${i.reason || ''}`),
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

  const tickets = allTickets
    .map((tk) => {
      const filteredItems = (tk.items || []).filter(itemMatchesCat);
      return filteredItems.length > 0 ? { ...tk, items: filteredItems, itemCount: filteredItems.length } : null;
    })
    .filter(Boolean);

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

  const totalTickets = tickets.length;
  const totalItems = tickets.reduce((acc, t) => acc + t.itemCount, 0);

  if (
    !state.selectedInboxTicketKey
    || !tickets.some((t) => t.ticketKey === state.selectedInboxTicketKey)
  ) {
    state.selectedInboxTicketKey = tickets.length > 0 ? tickets[0].ticketKey : null;
  }

  const nextSig = computeInboxSignature(data, state.selectedInboxTicketKey, filterCat);
  if (!forceRedraw && alreadyRendered && containerEl.dataset.inboxSig === nextSig) {
    return;
  }
  if (!forceRedraw && alreadyRendered && deferIfEditing(containerEl, () => { void renderApprovalInboxView(containerEl, false); })) {
    return;
  }

  const prevListScroll = containerEl.querySelector('.inbox-list-pane')?.scrollTop || 0;
  const prevDetailScroll = containerEl.querySelector('.inbox-detail-pane')?.scrollTop || 0;

  const selectedTicket = tickets.find((t) => t.ticketKey === state.selectedInboxTicketKey) || null;

  const leftListHtml = totalTickets === 0
    ? `<div class="msg system" style="margin:12px;">${filterCat === 'permission' ? '当前没有待处理的权限申请' : (filterCat === 'task' ? '当前没有待确认的任务审批' : '当前没有待审批项')}</div>`
    : projects.map((proj) => `
        <div class="inbox-proj-group">
          <div class="inbox-proj-head">
            <span>${esc(proj.projectName || proj.projectId)}</span>
            <span class="task-meta">${proj.ticketCount} 单 · ${proj.itemCount} 项</span>
          </div>
          ${(proj.tickets || []).map((tk) => {
            const isSel = selectedTicket && selectedTicket.ticketKey === tk.ticketKey;
            const timeText = tk.createdAt ? new Date(tk.createdAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : '';
            const issuedLabel = tk.issuedByLabel || formatOwnerLabel(tk.issuedBy || tk.originInitiator);
            const hasPerm = (tk.items || []).some((it) => classifyApprovalItem(it) === 'permission');
            const hasTask = (tk.items || []).some((it) => classifyApprovalItem(it) !== 'permission');
            const typeTag = hasPerm && hasTask
              ? '<span class="inbox-type-pill is-perm">权限+任务</span>'
              : (hasPerm ? '<span class="inbox-type-pill is-perm">权限申请</span>' : '<span class="inbox-type-pill is-task">任务确认</span>');
            return `
              <button type="button" class="inbox-ticket-row ${isSel ? 'active' : ''}" data-inbox-select-ticket="${esc(tk.ticketKey)}">
                <div class="inbox-row-top">
                  <span class="inbox-row-title">${esc(tk.ticketTitle || tk.ticketKey)}</span>
                  ${typeTag}
                </div>
                <div class="inbox-row-meta">
                  <span>来自：${esc(issuedLabel)}</span>
                  <span>${esc(timeText)}</span>
                </div>
                <div class="inbox-row-meta">
                  <span>${tk.itemCount} 项待处理</span>
                  <span class="inbox-ticket-id-muted">${esc(tk.ticketKey)}</span>
                </div>
              </button>
            `;
          }).join('')}
        </div>
      `).join('');

  const rightDetailHtml = !selectedTicket
    ? '<div class="msg system" style="margin:16px;">选择左侧条目查看审批详情并直接处理</div>'
    : `
      <div class="inbox-detail-head">
        <div>
          <div class="inbox-detail-badges">
            <span class="inbox-proj-tag">项目：${esc(selectedTicket.projectName || selectedTicket.projectId)}</span>
            <span class="inbox-ticket-badge">来自：${esc(selectedTicket.issuedByLabel || formatOwnerLabel(selectedTicket.issuedBy || selectedTicket.originInitiator))}</span>
            <span class="task-meta">提出：${esc(selectedTicket.requestedByLabel || formatOwnerLabel(selectedTicket.requestedBy))} · ${esc(selectedTicket.ticketKey)}</span>
          </div>
          <h3 style="margin:6px 0 0;font-size:15px;">${esc(selectedTicket.ticketTitle || selectedTicket.ticketKey)}</h3>
        </div>
      </div>
      <div class="inbox-items-list">
        ${(selectedTicket.items || []).map((item, idx) => {
          const opts = Array.isArray(item.options) ? item.options.filter((o) => String(o || '').trim()) : [];
          const hasOptions = opts.length > 0;
          const cls = classifyApprovalItem(item);
          const isPerm = cls === 'permission';
          const draft = getDraftForItem(item.taskId, hasOptions);
          const selectedIdx = hasOptions ? opts.indexOf(draft.selectedOption || '') : -1;
          const grantedPath = isPerm ? extractOutsideWorkspacePath(item.reason) : '';
          const roleBadge = item.subagentRoleLabel ? `<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#93c5fd;">${esc(item.subagentRoleLabel)}</span>` : '';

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
            ? `<div style="margin:6px 0 8px;padding:6px 9px;border-radius:6px;background:rgba(255,255,255,0.03);border:1px solid rgba(255,255,255,0.07);font-size:11.5px;color:#94a3b8;">
                <span style="color:#cbd5e1;font-weight:600;">关联任务：</span>${esc(item.directiveSummary)}${item.directiveSummary.length >= 240 ? '…' : ''}
              </div>`
            : '';

          const audit = item.auditAdvice || null;
          const isAuditRunning = isTaskRunning(audit);
          const auditBtnHtml = `<button type="button" class="subtle-btn" data-inbox-audit-task="${esc(item.taskId)}" ${isAuditRunning ? 'disabled' : ''} title="派发项目独立只读 Reviewer 核查事实并给出建议">${isAuditRunning ? '独立审计中...' : '独立审计'}</button>`;
          const auditCardHtml = audit ? (() => {
            const clsName = isAuditRunning
              ? 'is-running'
              : (audit.verdict === 'reject' ? 'is-reject' : (audit.verdict === 'approve' ? 'is-approve' : 'is-running'));
            const badgeLabel = isAuditRunning
              ? '<span class="mem-review-dot"></span>独立 Reviewer 审计中...'
              : (audit.verdict === 'reject'
                ? '独立审计 · 建议拒绝'
                : (audit.verdict === 'approve' ? '独立审计 · 建议通过' : '独立审计 · 建议修订/打回'));
            const canApply = !isAuditRunning && Boolean(String(audit.advice || '').trim());
            const encodedAdvice = canApply ? encodeURIComponent(String(audit.advice || '').trim()) : '';
            return `
              <div class="mem-review-advice ${clsName}" style="margin:8px 0;">
                <div class="mem-review-head" style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
                  <span class="mem-review-badge">${badgeLabel}</span>
                  ${canApply ? `<button type="button" class="send-btn" style="padding:3px 10px;font-size:11.5px;" data-inbox-apply-audit="${esc(item.taskId)}" data-audit-advice="${esc(encodedAdvice)}" title="将独立审计建议自动填入「其他」补充说明框以便直接打回">填入「其他」并打回</button>` : ''}
                </div>
                ${audit.advice ? `<div class="mem-review-body md-body" style="margin-top:6px;">${renderMarkdown(String(audit.advice))}</div>` : ''}
              </div>
            `;
          })() : '';

          const directActionButtons = isPerm
            ? `
              <div class="inbox-card-actions">
                <button type="button" class="send-btn" data-inbox-quick-action="approve" data-task-id="${esc(item.taskId)}">立即授权并继续</button>
                ${grantedPath && selectedTicket.projectId ? `<button type="button" class="subtle-btn" data-inbox-quick-action="approve-remember" data-task-id="${esc(item.taskId)}" data-grant-path="${esc(grantedPath)}" data-grant-project="${esc(selectedTicket.projectId)}">永久授权此目录并继续</button>` : ''}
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
                <span class="inbox-item-idx">第 ${idx + 1} 项</span>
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
        }).join('')}
      </div>
      ${selectedTicket.itemCount > 1 ? `
        <div class="inbox-submit-bar">
          <span class="task-meta">本单共 ${selectedTicket.itemCount} 项，也可逐条直接点击上方按钮立即生效</span>
          <button type="button" class="send-btn" data-inbox-submit-ticket="${esc(selectedTicket.ticketKey)}">一键批准本单全部（${selectedTicket.itemCount} 项）</button>
        </div>
      ` : ''}
    `;

  withPreservedScroll(containerEl, () => {
    containerEl.innerHTML = `
      <div class="approval-inbox-root">
        <div class="history-head">
          <div>
            <h3 style="margin:0;font-size:16px;">审批收件箱</h3>
            <div class="task-meta">权限申请 ${permCount} 项 · 任务确认 ${taskCount} 项 · 点击卡片按钮立即生效并传导至执行 Agent</div>
          </div>
          <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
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
        <div class="inbox-split">
          <aside class="inbox-list-pane">${leftListHtml}</aside>
          <section class="inbox-detail-pane">${rightDetailHtml}</section>
        </div>
      </div>
    `;
  });
  containerEl.dataset.inboxSig = nextSig;
  state.lastApprovalInboxData = data;
}
