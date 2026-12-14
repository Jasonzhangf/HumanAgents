/**
 * Components layer: shared Swarm Board & Visual Timeline panel for Project Center Overview & Board.
 * Consumes `center.swarmBoard` projection (`GET /api/projects/{project_id}/swarm-board`) and routes
 * human `@mention` posts through `UI_EFFECT_TABLE['project.swarm_post']`.
 */

import {
  esc,
  formatOwnerLabel,
  formatTimelineTime,
} from '../operators/task-tree.js';
import { runUiEffect } from '../operators/ui-effect-table.js';

const SWARM_STATE_LABEL = Object.freeze({
  working: '执行中',
  waiting: '等待中',
  stopped: '已停止',
  closed: '已结束',
});

export function renderSwarmBoardPanelHtml(swarmBoard, {
  projectId = '',
  foldKey = 'swarm-board',
  showComposer = true,
  open = false,
  forceRender = false,
} = {}) {
  const board = swarmBoard && typeof swarmBoard === 'object' ? swarmBoard : null;
  const rootTaskId = String(board?.rootTaskId || '').trim();
  const messages = Array.isArray(board?.messages) ? board.messages : [];
  const screenshots = Array.isArray(board?.screenshots) ? board.screenshots : [];
  const roster = Array.isArray(board?.roster) ? board.roster : [];

  if (!forceRender && !rootTaskId && messages.length === 0 && roster.length === 0) {
    return '';
  }

  const hasActiveRoster = roster.some((m) => m?.state === 'working' || m?.state === 'waiting');
  const openAttr = (open || hasActiveRoster || screenshots.length > 0) ? ' open' : '';

  const rosterHtml = roster.length > 0
    ? `<div class="swarm-roster-strip" data-swarm-roster="1">${roster.map((m) => {
        const st = String(m?.state || 'stopped');
        const stLabel = SWARM_STATE_LABEL[st] || st;
        const roleLabel = String(m?.role || 'member');
        const title = String(m?.title || m?.taskId || '成员');
        const modelTag = [m?.providerId, m?.model].filter(Boolean).join('/');
        return `<button type="button" class="swarm-roster-chip is-${esc(st)}" data-swarm-open-task="${esc(m?.taskId || '')}" title="${esc(m?.taskId || '')}${m?.parkedOn ? ` · 等待：${esc(m.parkedOn)}` : ''}">
          <span class="swarm-roster-role">${esc(roleLabel)}</span>
          <span class="swarm-roster-title">${esc(title)}</span>
          <span class="swarm-roster-state">${esc(stLabel)}</span>
          ${modelTag ? `<span class="swarm-roster-model">${esc(modelTag)}</span>` : ''}
        </button>`;
      }).join('')}</div>`
    : '';

  const shotsHtml = screenshots.length > 0
    ? `<div class="swarm-screenshot-strip" data-swarm-screenshots="1">
        ${screenshots.map((s) => `
          <div class="swarm-screenshot-card">
            <div class="swarm-screenshot-head">
              <span>#${esc(s.seq)} · ${esc(s.fromName || '成员')}</span>
              ${s.ts ? `<span class="timeline-time-pill">${esc(formatTimelineTime(s.ts))}</span>` : ''}
            </div>
            <div class="swarm-screenshot-path"><code>${esc(s.path || '')}</code></div>
            ${s.caption ? `<div class="swarm-screenshot-caption">${esc(s.caption)}</div>` : ''}
          </div>
        `).join('')}
      </div>`
    : '';

  const recentMessages = messages.slice(-20);
  const messagesHtml = recentMessages.length > 0
    ? `<div class="swarm-board-msgs" data-swarm-messages="1">
        ${recentMessages.map((msg) => {
          const mentions = Array.isArray(msg.mentions) ? msg.mentions : [];
          return `<article class="swarm-board-msg" data-swarm-seq="${esc(msg.seq)}">
            <div class="swarm-board-msg-head">
              <span class="swarm-board-seq">#${esc(msg.seq)}</span>
              <strong>${esc(msg.fromName || msg.fromRole || '成员')}</strong>
              ${msg.kind ? `<span class="board-role-pill">${esc(msg.kind)}</span>` : ''}
              ${mentions.map((mt) => `<span class="swarm-mention-tag">@${esc(formatOwnerLabel(mt))}</span>`).join('')}
              ${msg.ts ? `<span class="timeline-time-pill">${esc(formatTimelineTime(msg.ts))}</span>` : ''}
            </div>
            <div class="swarm-board-msg-body">${esc(msg.text || '')}</div>
          </article>`;
        }).join('')}
      </div>`
    : '<div class="pc-empty">暂无 Swarm 协作板消息。</div>';

  const composerHtml = showComposer && projectId
    ? `<form class="swarm-board-form" data-swarm-board-form="1" data-project-id="${esc(projectId)}" data-root-task-id="${esc(rootTaskId)}">
        <input type="text" class="swarm-board-input" name="text" placeholder="向 Swarm 协作板发送指示（支持 @worker / @reviewer / @leader / @all）..." required />
        <button type="submit" class="send-btn">发布</button>
      </form>
      <div class="swarm-board-form-err muted" data-swarm-board-err="1" style="display:none;color:#fca5a5;font-size:11.5px;"></div>`
    : '';

  return `
    <details class="sub-card swarm-board-panel" data-swarm-board-panel="1" data-fold-key="${esc(foldKey)}"${openAttr}>
      <summary class="swarm-board-summary">
        <span class="pc-section-title">Swarm 协作板与视觉时间线 <span class="pc-section-count">${messages.length}</span></span>
        <span class="muted" style="font-size:11.5px;">成员 ${roster.length} · 截图 ${screenshots.length}${rootTaskId ? ` · 根任务 ${esc(rootTaskId)}` : ''}</span>
      </summary>
      <div class="swarm-board-body">
        ${rosterHtml}
        ${shotsHtml}
        ${messagesHtml}
        ${composerHtml}
      </div>
    </details>
  `;
}

export function bindSwarmBoardHandlers(containerEl, {
  projectId = '',
  rootTaskId = '',
  refreshFn = null,
  onSelectTask = null,
} = {}) {
  if (!containerEl) return;

  containerEl.querySelectorAll('[data-swarm-open-task]').forEach((btn) => {
    if (btn.dataset.swarmTaskBound === '1') return;
    btn.dataset.swarmTaskBound = '1';
    btn.addEventListener('click', (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      const tid = btn.getAttribute('data-swarm-open-task');
      if (tid && typeof onSelectTask === 'function') {
        onSelectTask(tid);
      }
    });
  });

  const form = containerEl.querySelector('[data-swarm-board-form="1"]');
  if (form && form.dataset.swarmBoardBound !== '1') {
    form.dataset.swarmBoardBound = '1';
    form.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const input = form.querySelector('input[name="text"]');
      const errEl = containerEl.querySelector('[data-swarm-board-err="1"]');
      const text = String(input?.value || '').trim();
      const pid = form.getAttribute('data-project-id') || projectId;
      const rid = form.getAttribute('data-root-task-id') || rootTaskId || '';
      if (!text || !pid) return;
      if (errEl) {
        errEl.style.display = 'none';
        errEl.textContent = '';
      }
      const btn = form.querySelector('button[type="submit"]');
      if (btn) btn.disabled = true;
      try {
        await runUiEffect(
          'project.swarm_post',
          {
            projectId: pid,
            ...(rid ? { rootTaskId: rid } : {}),
            text,
          },
          { refreshAll: refreshFn },
        );
        if (input) input.value = '';
      } catch (err) {
        if (errEl) {
          errEl.textContent = `发送失败：${err?.message || String(err)}`;
          errEl.style.display = 'block';
        }
      } finally {
        if (btn) btn.disabled = false;
      }
    });
  }
}
