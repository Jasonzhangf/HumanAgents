/**
 * Operators layer: declarative MECE tables for three-state message bubble interaction
 * (Idle / Selected / Inline Edit) in V1, matching the monochrome dark reference spec.
 */

// @table:ui object=MessageActionIcon kind=message_action_icon module=message_interaction_table
export const MESSAGE_ACTION_ICON_TABLE = {
  copy: {
    label: '复制',
    svg: '<svg width="15" height="15" viewBox="0 0 20 20" fill="none" aria-hidden="true"><rect x="6.8" y="6.8" width="9.8" height="9.8" rx="2.1" stroke="currentColor" stroke-width="1.55"/><path d="M13.2 6.6V4.8a1.9 1.9 0 0 0-1.9-1.9H4.8a1.9 1.9 0 0 0-1.9 1.9v6.5a1.9 1.9 0 0 0 1.9 1.9h1.8" stroke="currentColor" stroke-width="1.45" stroke-linecap="round"/></svg>',
  },
  check: {
    label: '已复制',
    svg: '<svg width="15" height="15" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M4.5 10.4l3.7 3.7 7.3-8.1" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  },
  fork: {
    label: '分叉',
    svg: '<svg width="15" height="15" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M11.6 5.2L16.4 9.5l-4.8 4.3" stroke="currentColor" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/><path d="M16.1 9.5H8.6a4.8 4.8 0 0 0-4.8 4.8v1" stroke="currentColor" stroke-width="1.55" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  },
  edit: {
    label: '修改',
    svg: '<svg width="15" height="15" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M13.4 3.6l3 3-9.1 9.1-3.6.7.7-3.6 9-9.2z" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"/><path d="M11.8 5.2l3 3" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>',
  },
  more: {
    label: '更多',
    svg: '<svg width="15" height="15" viewBox="0 0 20 20" fill="none" aria-hidden="true"><circle cx="4.8" cy="10" r="1.4" fill="currentColor"/><circle cx="10" cy="10" r="1.4" fill="currentColor"/><circle cx="15.2" cy="10" r="1.4" fill="currentColor"/></svg>',
  },
  rerun: {
    label: '回填重跑',
    svg: '<svg width="14" height="14" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M4.6 9.8a5.6 5.6 0 1 1 1.6 4.1M4.4 6.3v3.7h3.7" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  },
  remove: {
    label: '移除',
    svg: '<svg width="14" height="14" viewBox="0 0 20 20" fill="none" aria-hidden="true"><path d="M5.5 6h9M8 6V4.5h4V6m-5.5 0l.7 9.5h5.6L13.5 6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  },
};

function matchOpt(ruleVal, actual) {
  return ruleVal === null || ruleVal === undefined || ruleVal === actual;
}

// @table:ui object=MessageInteractionState kind=message_interaction_state module=message_interaction_table
export const MESSAGE_INTERACTION_STATE_TABLE = [
  // Editing state (16 states): only user messages with canAct show the inline edit card
  { isEditing: true, isSelected: null, isUserMessage: true, canAct: true, moreMenuOpen: null, state: 'editing', showActionBar: false, showEditCard: true, showEditButton: false, showMoreMenu: false, containerClass: ' is-msg-editing' },
  { isEditing: true, isSelected: null, isUserMessage: true, canAct: false, moreMenuOpen: null, state: 'idle', showActionBar: false, showEditCard: false, showEditButton: false, showMoreMenu: false, containerClass: '' },
  { isEditing: true, isSelected: null, isUserMessage: false, canAct: true, moreMenuOpen: true, state: 'selected', showActionBar: true, showEditCard: false, showEditButton: false, showMoreMenu: true, containerClass: ' is-msg-selected' },
  { isEditing: true, isSelected: true, isUserMessage: false, canAct: true, moreMenuOpen: false, state: 'selected', showActionBar: true, showEditCard: false, showEditButton: false, showMoreMenu: false, containerClass: ' is-msg-selected' },
  { isEditing: true, isSelected: false, isUserMessage: false, canAct: true, moreMenuOpen: false, state: 'idle', showActionBar: false, showEditCard: false, showEditButton: false, showMoreMenu: false, containerClass: '' },
  { isEditing: true, isSelected: null, isUserMessage: false, canAct: false, moreMenuOpen: null, state: 'idle', showActionBar: false, showEditCard: false, showEditButton: false, showMoreMenu: false, containerClass: '' },
  // Non-editing state (16 states)
  { isEditing: false, isSelected: null, isUserMessage: null, canAct: false, moreMenuOpen: null, state: 'idle', showActionBar: false, showEditCard: false, showEditButton: false, showMoreMenu: false, containerClass: '' },
  { isEditing: false, isSelected: null, isUserMessage: true, canAct: true, moreMenuOpen: true, state: 'selected', showActionBar: true, showEditCard: false, showEditButton: true, showMoreMenu: true, containerClass: ' is-msg-selected' },
  { isEditing: false, isSelected: true, isUserMessage: true, canAct: true, moreMenuOpen: false, state: 'selected', showActionBar: true, showEditCard: false, showEditButton: true, showMoreMenu: false, containerClass: ' is-msg-selected' },
  { isEditing: false, isSelected: false, isUserMessage: true, canAct: true, moreMenuOpen: false, state: 'idle', showActionBar: false, showEditCard: false, showEditButton: true, showMoreMenu: false, containerClass: '' },
  { isEditing: false, isSelected: null, isUserMessage: false, canAct: true, moreMenuOpen: true, state: 'selected', showActionBar: true, showEditCard: false, showEditButton: false, showMoreMenu: true, containerClass: ' is-msg-selected' },
  { isEditing: false, isSelected: true, isUserMessage: false, canAct: true, moreMenuOpen: false, state: 'selected', showActionBar: true, showEditCard: false, showEditButton: false, showMoreMenu: false, containerClass: ' is-msg-selected' },
  { isEditing: false, isSelected: false, isUserMessage: false, canAct: true, moreMenuOpen: false, state: 'idle', showActionBar: false, showEditCard: false, showEditButton: false, showMoreMenu: false, containerClass: '' },
];

export function resolveMessageInteractionState({
  isEditing = false,
  isSelected = false,
  isUserMessage = false,
  canAct = false,
  moreMenuOpen = false,
} = {}) {
  const matched = MESSAGE_INTERACTION_STATE_TABLE.filter((r) => (
    matchOpt(r.isEditing, Boolean(isEditing))
    && matchOpt(r.isSelected, Boolean(isSelected))
    && matchOpt(r.isUserMessage, Boolean(isUserMessage))
    && matchOpt(r.canAct, Boolean(canAct))
    && matchOpt(r.moreMenuOpen, Boolean(moreMenuOpen))
  ));
  if (matched.length !== 1) {
    throw new Error(`MESSAGE_INTERACTION_STATE_TABLE partition violation (${matched.length})`);
  }
  return matched[0];
}

// @table:ui object=MessageInteractionTransition kind=message_interaction_transition module=message_interaction_table
export const MESSAGE_INTERACTION_TRANSITION_TABLE = [
  // select_toggle
  { currentState: 'idle', event: 'select_toggle', sameSeq: null, nextState: 'selected', openMore: false },
  { currentState: 'selected', event: 'select_toggle', sameSeq: true, nextState: 'idle', openMore: false },
  { currentState: 'selected', event: 'select_toggle', sameSeq: false, nextState: 'selected', openMore: false },
  { currentState: 'editing', event: 'select_toggle', sameSeq: true, nextState: 'editing', openMore: false },
  { currentState: 'editing', event: 'select_toggle', sameSeq: false, nextState: 'selected', openMore: false },
  // enter_edit
  { currentState: null, event: 'enter_edit', sameSeq: null, nextState: 'editing', openMore: false },
  // cancel_edit
  { currentState: null, event: 'cancel_edit', sameSeq: null, nextState: 'idle', openMore: false },
  // submit_edit
  { currentState: null, event: 'submit_edit', sameSeq: null, nextState: 'idle', openMore: false },
  // toggle_more
  { currentState: 'selected', event: 'toggle_more', sameSeq: true, nextState: 'selected', openMore: 'toggle' },
  { currentState: 'selected', event: 'toggle_more', sameSeq: false, nextState: 'selected', openMore: true },
  { currentState: 'idle', event: 'toggle_more', sameSeq: null, nextState: 'selected', openMore: true },
  { currentState: 'editing', event: 'toggle_more', sameSeq: null, nextState: 'selected', openMore: true },
  // clear
  { currentState: null, event: 'clear', sameSeq: null, nextState: 'idle', openMore: false },
];

export function applyMessageInteractionTransition(cur = {}, { event, seq = null } = {}) {
  const prevSel = cur.selectedMsgSeq ?? null;
  const prevEdit = cur.editingMsgSeq ?? null;
  const prevMore = cur.moreMenuMsgSeq ?? null;
  const currentState = prevEdit !== null ? 'editing' : (prevSel !== null || prevMore !== null ? 'selected' : 'idle');
  const activeSeq = prevEdit ?? prevSel ?? prevMore;
  const sameSeq = activeSeq !== null && seq !== null && Number(activeSeq) === Number(seq);

  const matched = MESSAGE_INTERACTION_TRANSITION_TABLE.filter((r) => (
    matchOpt(r.currentState, currentState)
    && r.event === event
    && matchOpt(r.sameSeq, sameSeq)
  ));
  if (matched.length !== 1) {
    throw new Error(`MESSAGE_INTERACTION_TRANSITION_TABLE partition violation (${matched.length}) for ${currentState}/${event}/${sameSeq}`);
  }
  const rule = matched[0];
  if (rule.nextState === 'idle') {
    return { selectedMsgSeq: null, editingMsgSeq: null, moreMenuMsgSeq: null };
  }
  if (rule.nextState === 'editing') {
    return { selectedMsgSeq: null, editingMsgSeq: seq, moreMenuMsgSeq: null };
  }
  const nextMore = rule.openMore === 'toggle'
    ? (Number(prevMore) === Number(seq) ? null : seq)
    : (rule.openMore ? seq : null);
  return { selectedMsgSeq: seq, editingMsgSeq: null, moreMenuMsgSeq: nextMore };
}

export function formatMessageActionTime(rawTs, fallbackFormatted = '') {
  if (rawTs) {
    const dt = new Date(rawTs);
    if (!Number.isNaN(dt.getTime())) {
      const now = new Date();
      const pad = (n) => String(n).padStart(2, '0');
      const hm = `${pad(dt.getHours())}:${pad(dt.getMinutes())}`;
      const sameDay = dt.getFullYear() === now.getFullYear()
        && dt.getMonth() === now.getMonth()
        && dt.getDate() === now.getDate();
      if (sameDay) return `今天 ${hm}`;
      return `${pad(dt.getMonth() + 1)}-${pad(dt.getDate())} ${hm}`;
    }
  }
  return String(fallbackFormatted || '').trim();
}

export function renderMessageActionBarHtml({
  seq,
  role = 'user',
  formattedTime = '',
  rawTs = '',
  canAct = false,
  canEdit = false,
  isVisible = false,
  showMoreMenu = false,
  esc,
}) {
  if (!canAct && !formattedTime) return '';
  const sideCls = role === 'user' ? 'is-user' : 'is-assistant';
  const visCls = isVisible ? ' is-visible' : '';
  const timeText = formatMessageActionTime(rawTs, formattedTime);
  const timeHtml = timeText
    ? `<span class="msg-action-time" title="${esc(rawTs || timeText)}">${esc(timeText)}</span>`
    : '';
  if (!canAct) {
    return `<div class="msg-action-bar ${sideCls}${visCls}">${timeHtml}</div>`;
  }
  const copyIcon = MESSAGE_ACTION_ICON_TABLE.copy;
  const checkIcon = MESSAGE_ACTION_ICON_TABLE.check;
  const forkIcon = MESSAGE_ACTION_ICON_TABLE.fork;
  const editIcon = MESSAGE_ACTION_ICON_TABLE.edit;
  const moreIcon = MESSAGE_ACTION_ICON_TABLE.more;
  const rerunIcon = MESSAGE_ACTION_ICON_TABLE.rerun;
  const removeIcon = MESSAGE_ACTION_ICON_TABLE.remove;

  const copyBtn = `<button type="button" class="msg-icon-btn" data-copy-seq="${seq}" data-tooltip="复制" aria-label="复制"><span class="msg-icon-default">${copyIcon.svg}</span><span class="msg-icon-copied">${checkIcon.svg}</span></button>`;
  const forkBtn = `<button type="button" class="msg-icon-btn" data-fork-seq="${seq}" data-tooltip="分叉" aria-label="分叉">${forkIcon.svg}</button>`;
  const editBtn = canEdit
    ? `<button type="button" class="msg-icon-btn" data-edit-seq="${seq}" data-tooltip="修改" aria-label="修改">${editIcon.svg}</button>`
    : '';
  const morePopover = showMoreMenu
    ? `<div class="msg-more-popover" role="menu">
        ${canEdit ? `<button type="button" class="msg-more-item" role="menuitem" data-rerun-seq="${seq}">${rerunIcon.svg}<span>回填重跑</span></button>` : ''}
        <button type="button" class="msg-more-item is-danger" role="menuitem" data-remove-seq="${seq}">${removeIcon.svg}<span>移除</span></button>
      </div>`
    : '';
  const moreWrap = `<div class="msg-more-wrap"><button type="button" class="msg-icon-btn${showMoreMenu ? ' is-active' : ''}" data-msg-more-seq="${seq}" data-tooltip="更多" aria-label="更多" aria-expanded="${showMoreMenu}">${moreIcon.svg}</button>${morePopover}</div>`;

  return `<div class="msg-action-bar ${sideCls}${visCls}">${timeHtml}${copyBtn}${forkBtn}${editBtn}${moreWrap}</div>`;
}

export function renderInlineEditCardHtml({ seq, draftText = '', esc }) {
  const isEmpty = String(draftText || '').trim().length === 0;
  return `<div class="msg-inline-edit-card" data-edit-card-seq="${seq}">
    <textarea class="msg-inline-edit-input" data-edit-input-seq="${seq}" rows="2" aria-label="修改消息">${esc(draftText)}</textarea>
    <div class="msg-inline-edit-actions">
      <button type="button" class="msg-edit-cancel-btn" data-edit-cancel-seq="${seq}">取消</button>
      <button type="button" class="msg-edit-send-btn" data-edit-send-seq="${seq}"${isEmpty ? ' disabled' : ''}>发送</button>
    </div>
  </div>`;
}
