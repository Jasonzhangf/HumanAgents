/**
 * Views layer: sole owner of composer provider/quota, queue, and focus presentation.
 * Exports composer rendering plus provider synchronization and focus capture helpers.
 */

import { apiClient } from '../../api/client.js';
import { state } from '../../state/store.js';
import { esc } from '../../operators/task-tree.js';
import { deferIfEditing } from '../../operators/render-guard.js';

let lastQuotaPillProviderId = '';
let lastQuotaPillFetchedAt = 0;

function formatCompactQuotaText(q) {
  if (!q || !q.supported) return '';
  const parts = [];
  if (q.planType) parts.push(String(q.planType).toUpperCase());
  const w = q.secondaryWindow && typeof q.secondaryWindow.usedPercent === 'number'
    ? q.secondaryWindow
    : (q.primaryWindow && typeof q.primaryWindow.usedPercent === 'number' ? q.primaryWindow : null);
  if (w) {
    const rem = Math.max(0, Math.min(100, Math.round(100 - w.usedPercent)));
    const lbl = Number(w.windowSeconds) >= 86400 * 6 ? '周剩' : '剩';
    parts.push(`${lbl} ${rem}%`);
  }
  if (q.credits?.unlimited) {
    parts.push('Credits ∞');
  } else if (q.credits?.hasCredits && q.credits?.balance) {
    const num = Number(q.credits.balance);
    if (Number.isFinite(num)) {
      parts.push(num >= 1000 ? `Credits ${(num / 1000).toFixed(1)}K` : `Credits ${num.toFixed(0)}`);
    }
  }
  return parts.join(' · ');
}

export async function refreshComposerQuotaPill(providerId, force = false) {
  const pill = document.getElementById('provider-quota-pill');
  if (!pill) return;
  const prov = (state.providers || []).find((p) => p.id === providerId);
  const isCodex = prov && (prov.kind === 'codex-oauth' || prov.kind === 'codex') && prov.oauthAuthorized;
  const isAgy = prov && prov.kind === 'agy';
  if (!isCodex && !isAgy) {
    pill.classList.add('hidden');
    pill.textContent = '';
    lastQuotaPillProviderId = '';
    return;
  }
  if (!force && lastQuotaPillProviderId === providerId && Date.now() - lastQuotaPillFetchedAt < 45_000 && pill.textContent) {
    pill.classList.remove('hidden');
    return;
  }
  lastQuotaPillProviderId = providerId;
  lastQuotaPillFetchedAt = Date.now();
  pill.classList.remove('hidden');
  if (!pill.textContent || force) pill.textContent = '额度检测中…';
  try {
    const q = await apiClient.getProviderQuota(providerId, force);
    if ((state.selectedProviderId || state.defaultProvider) !== providerId && document.getElementById('provider-select')?.value !== providerId) {
      return;
    }
    const text = formatCompactQuotaText(q);
    if (text) {
      pill.textContent = text;
      pill.style.color = q.limitReached ? '#fca5a5' : '#86efac';
      pill.style.borderColor = q.limitReached ? 'rgba(248,113,113,0.45)' : 'rgba(74,222,128,0.35)';
      pill.classList.remove('hidden');
    } else {
      pill.classList.add('hidden');
    }
  } catch {
    pill.textContent = '额度重试';
    pill.style.color = '#fbbf24';
    pill.classList.remove('hidden');
  }
}

export function syncProviderSelector(rtStatusRes) {
  if (!rtStatusRes || !Array.isArray(rtStatusRes.providers)) return;
  state.providers = rtStatusRes.providers;
  state.defaultProvider = rtStatusRes.defaultProvider || '';
  state.contextWindowTokens = rtStatusRes.contextWindowTokens || 262144;
  const selEl = document.getElementById('provider-select');
  if (!selEl) return;
  // Never mutate `<select>` options while the user has the native dropdown or mobile sheet open.
  if (document.activeElement === selEl || document.querySelector('.ha-select-sheet-overlay')) {
    return;
  }
  const currentVal = state.selectedProviderId || selEl.value || '';
  const optsHtml = rtStatusRes.providers.map((p) => {
    const kindPrefix = (p.kind === 'codex-oauth' || p.kind === 'codex') ? '[Codex] ' : (p.kind === 'agy' ? '[AGY] ' : '');
    const title = p.label || p.id;
    const label = p.model ? `${kindPrefix}${title} · ${p.model}` : `${kindPrefix}${title}`;
    return `<option value="${esc(p.id)}">${esc(label)}${p.isDefault ? ' (默认)' : ''}</option>`;
  }).join('');
  if (selEl.innerHTML !== optsHtml) {
    selEl.innerHTML = optsHtml || '<option value="">默认 Provider</option>';
  }
  if (currentVal && rtStatusRes.providers.some((p) => p.id === currentVal)) {
    selEl.value = currentVal;
  } else if (state.defaultProvider) {
    selEl.value = state.defaultProvider;
  }
  void refreshComposerQuotaPill(selEl.value || state.defaultProvider, false);
}
export function renderComposerQueueBar(agent) {
  const bar = document.getElementById('composer-queue-bar');
  if (!bar) return;
  if (deferIfEditing(bar, () => renderComposerQueueBar(agent))) return;
  const isUserFacing = Boolean(agent && (agent.role === 'ceo' || agent.role === 'explicit' || agent.role === 'auditor'));
  const items = isUserFacing
    ? (state.queuedPrompts || []).filter((q) => !q.agentKey || q.agentKey === agent.key)
    : [];
  if (items.length === 0) {
    bar.classList.add('hidden');
    bar.innerHTML = '';
    return;
  }
  bar.classList.remove('hidden');
  const mergeBtnHtml = items.length >= 2
    ? `<span class="queue-merge-hint">空槽时将自动合并发送</span><button type="button" class="subtle-btn" data-queue-merge="${esc(agent.key)}">合并为一条编辑</button>`
    : '';
  const rowsHtml = items.map((item, idx) => {
    if (state.editingQueueId === item.id) {
      return `<form class="queue-edit-form" data-queue-edit-form="${esc(item.id)}">
        <textarea class="queue-edit-input" name="text" rows="2">${esc(item.text)}</textarea>
        <div class="queue-item-actions">
          <button type="submit" class="subtle-btn primary-mini">保存</button>
          <button type="button" class="subtle-btn" data-queue-cancel-edit="1">取消</button>
        </div>
      </form>`;
    }
    return `<div class="queue-item-row" data-queue-id="${esc(item.id)}">
      <span class="queue-item-idx">#${idx + 1}</span>
      <span class="queue-item-text" title="${esc(item.text)}">${esc(item.text)}</span>
      <div class="queue-item-actions">
        <button type="button" class="subtle-btn" data-queue-edit="${esc(item.id)}">编辑</button>
        <button type="button" class="subtle-btn steer-mini" data-queue-steer="${esc(item.id)}" title="立即转为 Steer 抢占当前任务">立即 Steer</button>
        <button type="button" class="subtle-btn danger-mini" data-queue-delete="${esc(item.id)}">取消</button>
      </div>
    </div>`;
  }).join('');
  bar.innerHTML = `<div class="queue-bar-head"><span>待派发队列（${items.length}）</span><div class="queue-bar-head-actions">${mergeBtnHtml}</div></div><div class="queue-bar-list">${rowsHtml}</div>`;
}

export function captureWaitingInputFocus(container) {
  if (!container) return null;
  const active = document.activeElement;
  if (!active || (active.tagName !== 'INPUT' && active.tagName !== 'TEXTAREA') || !container.contains(active)) return null;
  const form = active.closest('form[data-waiting-task]');
  const taskId = form?.getAttribute('data-waiting-task') || null;
  const approvalCard = active.closest('.task-approval-card[data-approval-task]');
  const approvalTaskId = approvalCard?.getAttribute('data-approval-task') || null;
  if (taskId && typeof active.value === 'string') {
    state.waitingDrafts.set(taskId, active.value);
  }
  return {
    el: active,
    taskId,
    approvalTaskId,
    value: typeof active.value === 'string' ? active.value : '',
    selectionStart: typeof active.selectionStart === 'number' ? active.selectionStart : (active.value?.length || 0),
    selectionEnd: typeof active.selectionEnd === 'number' ? active.selectionEnd : (active.value?.length || 0),
  };
}

export function restoreWaitingInputFocus(container, focusInfo) {
  if (!container || !focusInfo) return;
  const target = focusInfo.taskId
    ? container.querySelector(`form[data-waiting-task="${CSS.escape(focusInfo.taskId)}"] input`)
    : (focusInfo.approvalTaskId
      ? container.querySelector(`.task-approval-card[data-approval-task="${CSS.escape(focusInfo.approvalTaskId)}"] .approval-note-input`)
      : null);
  if (!target) return;
  if (typeof focusInfo.value === 'string' && target.value !== focusInfo.value) {
    target.value = focusInfo.value;
  }
  target.focus({ preventScroll: true });
  try {
    target.setSelectionRange(focusInfo.selectionStart, focusInfo.selectionEnd);
  } catch {
    // ignore selection error on non-selectable input
  }
}
