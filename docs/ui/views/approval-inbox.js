import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatOwnerLabel } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';

let inboxRenderSeq = 0;

function computeInboxSignature(data, selectedTicketKey) {
  const parts = [selectedTicketKey || ''];
  for (const t of (data?.tickets || [])) {
    parts.push([
      t.ticketKey || '',
      t.projectId || '',
      t.requestedBy || '',
      String(t.itemCount || 0),
      ...(t.items || []).map((i) => `${i.taskId}:${i.status}:${i.reason || ''}`),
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

  const tickets = Array.isArray(data?.tickets) ? data.tickets : [];
  const projects = Array.isArray(data?.projects) ? data.projects : [];
  const totalTickets = Number(data?.totalTickets || tickets.length || 0);
  const totalItems = Number(data?.totalItems || 0);

  if (
    !state.selectedInboxTicketKey
    || !tickets.some((t) => t.ticketKey === state.selectedInboxTicketKey)
  ) {
    state.selectedInboxTicketKey = tickets.length > 0 ? tickets[0].ticketKey : null;
  }

  const nextSig = computeInboxSignature(data, state.selectedInboxTicketKey);
  if (!forceRedraw && alreadyRendered && containerEl.dataset.inboxSig === nextSig) {
    return;
  }

  const prevListScroll = containerEl.querySelector('.inbox-list-pane')?.scrollTop || 0;
  const prevDetailScroll = containerEl.querySelector('.inbox-detail-pane')?.scrollTop || 0;

  const selectedTicket = tickets.find((t) => t.ticketKey === state.selectedInboxTicketKey) || null;

  const leftListHtml = totalTickets === 0
    ? '<div class="msg system" style="margin:12px;">当前没有待审批 Ticket</div>'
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
            const reqLabel = tk.requestedByLabel || formatOwnerLabel(tk.requestedBy);
            return `
              <button type="button" class="inbox-ticket-row ${isSel ? 'active' : ''}" data-inbox-select-ticket="${esc(tk.ticketKey)}">
                <div class="inbox-row-top">
                  <span class="inbox-row-title">${esc(tk.ticketTitle || tk.ticketKey)}</span>
                  <span class="inbox-count-pill">${tk.itemCount} 项</span>
                </div>
                <div class="inbox-row-meta">
                  <span>来自：${esc(issuedLabel)}</span>
                  <span>${esc(timeText)}</span>
                </div>
                <div class="inbox-row-meta">
                  <span>提出审批：${esc(reqLabel)}</span>
                  <span class="inbox-ticket-id-muted">${esc(tk.ticketKey)}</span>
                </div>
              </button>
            `;
          }).join('')}
        </div>
      `).join('');

  const hasBinaryItems = Boolean(
    selectedTicket && (selectedTicket.items || []).some((it) => !Array.isArray(it.options) || it.options.length === 0),
  );

  const rightDetailHtml = !selectedTicket
    ? '<div class="msg system" style="margin:16px;">选择左侧 Ticket 查看并一次性完成审批</div>'
    : `
      <div class="inbox-detail-head">
        <div>
          <div class="inbox-detail-badges">
            <span class="inbox-proj-tag">项目：${esc(selectedTicket.projectName || selectedTicket.projectId)}</span>
            <span class="inbox-ticket-badge">来自：${esc(selectedTicket.issuedByLabel || formatOwnerLabel(selectedTicket.issuedBy || selectedTicket.originInitiator))}</span>
            <span class="task-meta">提出审批：${esc(selectedTicket.requestedByLabel || formatOwnerLabel(selectedTicket.requestedBy))} · ${esc(selectedTicket.ticketKey)}</span>
          </div>
          <h3 style="margin:6px 0 0;font-size:15px;">${esc(selectedTicket.ticketTitle || selectedTicket.ticketKey)}</h3>
        </div>
        ${hasBinaryItems ? `
        <div class="inbox-quick-bar">
          <button type="button" class="subtle-btn" data-inbox-mark-all="approve" data-ticket-key="${esc(selectedTicket.ticketKey)}">全部标记批准</button>
          <button type="button" class="subtle-btn danger-btn" data-inbox-mark-all="reject" data-ticket-key="${esc(selectedTicket.ticketKey)}">全部标记拒绝</button>
        </div>` : ''}
      </div>
      <div class="inbox-items-list">
        ${(selectedTicket.items || []).map((item, idx) => {
          const opts = Array.isArray(item.options) ? item.options.filter((o) => String(o || '').trim()) : [];
          const hasOptions = opts.length > 0;
          const draft = getDraftForItem(item.taskId, hasOptions);
          const selectedIdx = hasOptions ? opts.indexOf(draft.selectedOption || '') : -1;
          const headerControl = hasOptions
            ? `<span class="inbox-choice-badge ${selectedIdx >= 0 ? 'picked' : 'pending'}">${selectedIdx >= 0 ? `已选方案 ${selectedIdx + 1}` : '请选择方案'}</span>`
            : `<div class="inbox-item-toggle">
                <button type="button" class="subtle-btn ${draft.decision === 'approve' ? 'active-approve' : ''}" data-inbox-item-decision="approve" data-task-id="${esc(item.taskId)}">批准</button>
                <button type="button" class="subtle-btn danger-btn ${draft.decision === 'reject' ? 'active-reject' : ''}" data-inbox-item-decision="reject" data-task-id="${esc(item.taskId)}">拒绝</button>
              </div>`;
          const kindLabel = item.kindLabel || (hasOptions ? '方案裁决（多选）' : (item.kind === 'permission' ? '权限审批' : '信息补充 / 确认'));
          const roleBadge = item.subagentRoleLabel ? `<span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#93c5fd;">${esc(item.subagentRoleLabel)}</span>` : '';
          const directiveHtml = item.directiveSummary && item.directiveSummary !== item.reason
            ? `<div style="margin:6px 0 8px;padding:6px 9px;border-radius:6px;background:rgba(255,255,255,0.03);border:1px solid rgba(255,255,255,0.07);font-size:11.5px;color:#94a3b8;">
                <span style="color:#cbd5e1;font-weight:600;">任务背景：</span>${esc(item.directiveSummary)}${item.directiveSummary.length >= 240 ? '…' : ''}
              </div>`
            : '';
          const actionHint = hasOptions
            ? '请从下方选择一个方案，提交后任务将按你的决定继续执行。'
            : (item.kind === 'permission'
              ? '批准：放行上述受限操作并继续执行；拒绝：阻止该操作并通知发起 Agent 调整方案。'
              : '批准/补充意见后将把你的回复回传给发起 Agent 继续推进。');
          return `
            <div class="inbox-item-card" data-inbox-item-task="${esc(item.taskId)}">
              <div class="inbox-item-head">
                <span class="inbox-item-idx">第 ${idx + 1} 项</span>
                <span class="subtle-btn" style="font-size:10.5px;padding:1px 6px;color:#fbbf24;">${esc(kindLabel)}</span>
                ${roleBadge}
                <span class="inbox-item-title">${esc(item.title || item.taskId)}</span>
                ${headerControl}
              </div>
              ${directiveHtml}
              <div class="inbox-item-reason md-body">${renderMarkdown(item.reason || '请确认此项操作')}</div>
              <div class="muted" style="font-size:11px;margin:4px 0 6px;">${esc(actionHint)}</div>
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
              <input type="text" class="inbox-item-note" data-inbox-item-note="${esc(item.taskId)}" placeholder="${hasOptions ? '补充说明（选填；如选择「其他」请在此填写具体指示）...' : '补充意见（可选）...'}" value="${esc(draft.note || '')}" />
            </div>
          `;
        }).join('')}
      </div>
      <div class="inbox-submit-bar">
        <span class="task-meta">共 ${selectedTicket.itemCount} 项（同一 Ticket 一次性提交）</span>
        <button type="button" class="send-btn" data-inbox-submit-ticket="${esc(selectedTicket.ticketKey)}">一次性提交本 Ticket 审批（${selectedTicket.itemCount} 项）</button>
      </div>
    `;

  containerEl.innerHTML = `
    <div class="approval-inbox-root">
      <div class="history-head">
        <div>
          <h3 style="margin:0;font-size:16px;">审批收件箱</h3>
          <div class="task-meta">共 ${totalTickets} 张待审批 Ticket · ${totalItems} 项待处理（按项目分组，同一链条仅允许单一角色发起审批）</div>
        </div>
        <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
      </div>
      <div class="inbox-split">
        <aside class="inbox-list-pane">${leftListHtml}</aside>
        <section class="inbox-detail-pane">${rightDetailHtml}</section>
      </div>
    </div>
  `;
  containerEl.dataset.inboxSig = nextSig;
  state.lastApprovalInboxData = data;

  const listPane = containerEl.querySelector('.inbox-list-pane');
  const detailPane = containerEl.querySelector('.inbox-detail-pane');
  if (listPane) listPane.scrollTop = prevListScroll;
  if (detailPane) detailPane.scrollTop = prevDetailScroll;
}
