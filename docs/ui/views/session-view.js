import { apiClient } from '../api/client.js';
import { state, findCurrentSelection } from '../state/store.js';
import {
  computeStatusSnapshot,
  isAttentionTaskStatus,
  selectTaskTreeStatus,
} from '../operators/status-selector.js';
import { esc, formatOwnerLabel } from '../operators/task-tree.js';
import { formatElapsed, renderMarkdown } from '../operators/checkpoint-view.js';
import { captureFoldState, restoreFoldState } from '../operators/fold-state.js';
import {
  resolveToolDisplay,
  formatParsedShellPayload,
  renderToolDiffHtml,
  renderToolReadPreviewHtml,
  formatModelTimingSummary,
  renderToolTimingBadgesHtml,
} from '../operators/shell-tool.js';
import { renderTaskCardHtml } from '../components/task-card.js';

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

export function currentNavLabel() {
  if (state.viewMode === 'global-dashboard') return '全局 Dashboard';
  if (state.viewMode === 'approval-inbox') return '审批收件箱';
  if (state.viewMode === 'memory-approvals') return '记忆审批';
  if (state.viewMode === 'history') return '任务历史';
  const { proj, agent } = findCurrentSelection();
  if (state.selectedTaskId) {
    const t = state.tasks.find((x) => x.taskId === state.selectedTaskId)
      || state.allTasks.find((x) => x.taskId === state.selectedTaskId);
    if (t) return `${(t.title || t.taskId).slice(0, 16)}${(t.title || '').length > 16 ? '…' : ''}`;
  }
  if (agent) return `${proj?.name ? `${proj.name} / ` : ''}${agent.name}`;
  if (proj) return proj.name;
  return 'CEO';
}

export function pushNavSnapshot() {
  const snap = {
    label: currentNavLabel(),
    viewMode: state.viewMode,
    scopeType: state.scopeType,
    projId: state.projId,
    agentKey: state.agentKey,
    selectedTaskId: state.selectedTaskId,
    historyScope: state.historyScope,
  };
  const last = state.navStack[state.navStack.length - 1];
  if (
    last
    && last.viewMode === snap.viewMode
    && last.agentKey === snap.agentKey
    && last.selectedTaskId === snap.selectedTaskId
    && last.projId === snap.projId
  ) {
    return;
  }
  state.navStack.push(snap);
  if (state.navStack.length > 24) state.navStack.shift();
}

export function restoreNavSnapshot(targetIndex, { closePanel, refreshAll }) {
  if (state.navStack.length === 0) {
    const { proj, agent } = findCurrentSelection();
    if (state.selectedTaskId) {
      const cur = (state.allTasks || []).find((t) => t.taskId === state.selectedTaskId)
        || (state.tasks || []).find((t) => t.taskId === state.selectedTaskId);
      if (cur?.parentTaskId) {
        const parent = (state.allTasks || []).find((t) => t.taskId === cur.parentTaskId);
        if (parent) {
          state.selectedTaskId = parent.taskId;
          if (parent.agentKey) state.agentKey = parent.agentKey;
          if (parent.projectId) state.projId = parent.projectId;
          closePanel();
          void refreshAll();
          return;
        }
      }
      state.selectedTaskId = null;
      closePanel();
      void refreshAll();
      return;
    }
    if (agent?.role === 'implicit' && proj) {
      const exp = (proj.agents || []).find((a) => a.role === 'explicit' || a.role === 'ceo');
      if (exp) {
        state.agentKey = exp.key;
        state.selectedTaskId = null;
        closePanel();
        void refreshAll();
        return;
      }
    }
    state.selectedTaskId = null;
    void refreshAll();
    return;
  }
  const idx = typeof targetIndex === 'number'
    ? Math.max(0, Math.min(targetIndex, state.navStack.length - 1))
    : state.navStack.length - 1;
  const snap = state.navStack[idx];
  state.navStack = state.navStack.slice(0, idx);
  state.viewMode = snap.viewMode || 'agent';
  state.scopeType = snap.scopeType || 'workspace';
  state.projId = snap.projId;
  state.agentKey = snap.agentKey;
  state.selectedTaskId = snap.selectedTaskId;
  state.historyScope = snap.historyScope || null;
  state.openPillTaskId = null;
  state.debugLocked = false;
  closePanel();
  void refreshAll();
}

export function renderNavBreadcrumbBar() {
  const { proj, agent } = findCurrentSelection();
  const isImplicit = agent?.role === 'implicit';
  if (state.navStack.length === 0 && !state.selectedTaskId && !isImplicit) return '';

  const explicitSibling = proj?.agents?.find((a) => a.role === 'explicit' || a.role === 'ceo') || null;
  const allPool = new Map();
  for (const t of (state.allTasks || [])) if (t?.taskId) allPool.set(t.taskId, t);
  for (const t of (state.tasks || [])) if (t?.taskId) allPool.set(t.taskId, t);

  const curTask = state.selectedTaskId ? allPool.get(state.selectedTaskId) : null;
  const ancestors = [];
  if (curTask) {
    const seen = new Set([curTask.taskId]);
    let walk = curTask;
    while (walk?.parentTaskId && allPool.has(walk.parentTaskId) && !seen.has(walk.parentTaskId)) {
      const p = allPool.get(walk.parentTaskId);
      ancestors.unshift(p);
      seen.add(p.taskId);
      walk = p;
    }
  }

  const prev = state.navStack[state.navStack.length - 1];
  const fallbackParent = ancestors[ancestors.length - 1] || null;
  const backLabel = prev
    ? `← 返回（${prev.label}）`
    : (fallbackParent
      ? `← 返回上级（${(fallbackParent.title || fallbackParent.taskId).slice(0, 14)}${(fallbackParent.title || '').length > 14 ? '…' : ''}）`
      : (state.selectedTaskId
        ? `← 返回 ${agent?.name || '会话列表'}`
        : `← 返回 ${explicitSibling?.name || '显式 Agent'}`));

  let crumbsHtml = '';
  if (state.navStack.length > 0) {
    crumbsHtml = state.navStack.map((item, idx) =>
      `<button type="button" class="nav-crumb" data-nav-index="${idx}">${esc(item.label)}</button><span class="nav-sep">›</span>`,
    ).join('');
  } else {
    const parts = [];
    if (explicitSibling && (isImplicit || state.selectedTaskId)) {
      parts.push(`<button type="button" class="nav-crumb" data-select-agent="${esc(explicitSibling.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">${esc(explicitSibling.name)}</button>`);
    }
    if (agent && state.selectedTaskId && agent.key !== explicitSibling?.key) {
      parts.push(`<button type="button" class="nav-crumb" data-select-agent="${esc(agent.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">${esc(agent.name)}</button>`);
    }
    for (const anc of ancestors) {
      const shortT = (anc.title || anc.taskId).slice(0, 16);
      parts.push(`<button type="button" class="nav-crumb" data-jump-callchain-task="${esc(anc.taskId)}">${esc(shortT)}${(anc.title || '').length > 16 ? '…' : ''}</button>`);
    }
    crumbsHtml = parts.map((p) => `${p}<span class="nav-sep">›</span>`).join('');
  }

  const exitTaskBtn = state.selectedTaskId && explicitSibling
    ? `<button type="button" class="subtle-btn nav-home-btn" data-select-agent="${esc(explicitSibling.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">返回入口</button>`
    : '';

  return `<div class="nav-breadcrumb-bar is-sticky">
    <button type="button" class="nav-back-btn" data-nav-back="1">${esc(backLabel)}</button>
    <div class="nav-crumb-trail">${crumbsHtml}<span class="nav-crumb current">${esc(currentNavLabel())}</span></div>
    ${exitTaskBtn}
  </div>`;
}

const INTERNAL_AGENT_SYSTEM_PREFIXES = [
  '[启动自检',
  '[内置定时器唤醒',
  '[框架巡检',
  '[任务状态异常通知',
  '[子任务回执回收 · 自动唤醒',
  '[下游请示已路由至',
];

function isInternalAgentSystemMessage(m) {
  if (!m || m.data?.role !== 'system') return false;
  if (m.data?.eventCard) return false;
  if (m.data?.audience === 'agent') return true;
  const content = String(m.data?.content || '').trim();
  return INTERNAL_AGENT_SYSTEM_PREFIXES.some((prefix) => content.startsWith(prefix));
}

function renderEventCardHtml(m, focusClass, attrs) {
  const card = m.data.eventCard || {};
  const status = String(card.status || 'succeeded').toLowerCase();
  const statusMeta = status === 'failed'
    ? { cls: 'is-failed', label: '失败' }
    : (status === 'stopped'
      ? { cls: 'is-stopped', label: '已停止' }
      : (status === 'waiting'
        ? { cls: 'is-waiting', label: '待处理' }
        : { cls: 'is-succeeded', label: '已完成' }));
  const sourceLabel = card.sourceAgent ? formatOwnerLabel(card.sourceAgent) : '';
  const taskId = card.taskId || m.data?.taskId || '';
  const taskTitle = card.taskTitle || taskId;
  const projId = card.projectId || state.projId || '';
  const liveInProj = projId
    ? (state.allTasks || []).filter((t) => t.projectId === projId && ['running', 'queued', 'created'].includes(t.status)).length
    : 0;
  const projectDone = Boolean(card.projectDone) && liveInProj === 0;
  const projectPill = liveInProj > 0
    ? `<span class="event-card-proj-pill is-running"><span class="pulse-dot"></span>推进中 · ${liveInProj} 个任务</span>`
    : `<span class="event-card-proj-pill ${projectDone ? 'is-done' : 'is-open'}">${projectDone ? '项目已收口' : '项目进行中'}</span>`;
  const taskLinkHtml = taskId
    ? `<button type="button" class="event-card-task-link" data-enter-task="${esc(taskId)}" data-proj-id="${esc(projId)}">${esc(taskTitle)} ›</button>`
    : (taskTitle ? `<span class="event-card-task-title">${esc(taskTitle)}</span>` : '');
  const items = Array.isArray(card.items) ? card.items : [];
  const bodyHtml = items.length > 0
    ? `<div class="event-card-items">${items.map((it) => {
        const itFail = String(it.status || '').toLowerCase() !== 'succeeded';
        const itOwner = it.agentKey ? formatOwnerLabel(it.agentKey) : '';
        return `<div class="event-card-item">
          <div class="event-card-item-head">
            <span class="event-card-dot ${itFail ? 'is-failed' : 'is-succeeded'}"></span>
            <button type="button" class="event-card-task-link" data-enter-task="${esc(it.taskId || '')}" data-agent-key="${esc(it.agentKey || '')}" data-proj-id="${esc(projId)}">${esc(it.title || it.taskId || '子任务')} ›</button>
            ${itOwner ? `<span class="event-card-meta">${esc(itOwner)}</span>` : ''}
          </div>
          ${it.summary ? `<div class="event-card-item-summary md-body">${renderMarkdown(String(it.summary))}</div>` : ''}
        </div>`;
      }).join('')}</div>`
    : `<div class="event-card-summary md-body">${renderMarkdown(String(card.summary || m.data?.content || ''))}</div>`;
  return `<div class="msg event-card-msg ${statusMeta.cls}${focusClass}"${attrs}>
    <div class="event-card-head">
      <div class="event-card-head-left">
        <span class="event-card-status ${statusMeta.cls}">${statusMeta.label}</span>
        ${sourceLabel ? `<span class="event-card-meta">来自 ${esc(sourceLabel)}</span>` : ''}
        ${taskLinkHtml}
      </div>
      ${projectPill}
    </div>
    ${bodyHtml}
  </div>`;
}

function resolveSourceMeta(rawSender) {
  const key = String(rawSender || '').trim();
  if (!key) return null;
  for (const gp of (state.globalProjects || [])) {
    const a = (gp.agents || []).find((x) => x.key === key);
    if (a) {
      const explicitAgent = (gp.agents || []).find((x) => x.role === 'ceo' || x.role === 'explicit') || a;
      return {
        wsName: gp.name || '全局总控处理中心',
        projId: gp.id,
        scopeType: 'global',
        agentKey: a.key,
        explicitAgentKey: explicitAgent.key,
        agentName: a.name || formatOwnerLabel(a.key),
      };
    }
  }
  for (const ws of (state.workspaces || [])) {
    for (const p of (ws.projects || [])) {
      const explicitAgent = (p.agents || []).find((x) => x.role === 'explicit' || x.role === 'ceo');
      const a = (p.agents || []).find((x) => x.key === key);
      if (a) {
        return {
          wsName: ws.name || p.name || p.id,
          projId: p.id,
          scopeType: 'workspace',
          agentKey: a.key,
          explicitAgentKey: explicitAgent?.key || a.key,
          agentName: a.name || formatOwnerLabel(a.key),
        };
      }
      if (key.startsWith(`${p.id}:`)) {
        return {
          wsName: ws.name || p.name || p.id,
          projId: p.id,
          scopeType: 'workspace',
          agentKey: key,
          explicitAgentKey: explicitAgent?.key || key,
          agentName: formatOwnerLabel(key),
        };
      }
    }
  }
  return {
    wsName: key.split(':')[0] || key,
    projId: key.includes(':') ? key.split(':')[0] : '',
    scopeType: 'workspace',
    agentKey: '',
    explicitAgentKey: '',
    agentName: formatOwnerLabel(key),
  };
}

function parseIncomingAgentMessage(rawContent) {
  const src = String(rawContent || '').trimStart();
  if (!src.startsWith('[来自 ')) return null;
  const closeIdx = src.indexOf(']');
  if (closeIdx <= 4) return null;
  const headerInner = src.slice('[来自 '.length, closeIdx).trim();
  const body = src.slice(closeIdx + 1).trimStart();
  let rawSender = '';
  let subject = '';
  if (headerInner.includes(' · ')) {
    const [left, ...rest] = headerInner.split(' · ');
    rawSender = left.trim();
    subject = rest.join(' · ').trim();
  } else {
    const parts = headerInner.split(/\s+/);
    rawSender = (parts[0] || '').trim();
    subject = parts.slice(1).join(' ').trim();
  }
  if (!rawSender) return null;
  const meta = resolveSourceMeta(rawSender);
  return { meta, subject, body };
}

function resolveMessageChannelMeta(m, role) {
  const { proj, agent } = findCurrentSelection();
  const wsName = proj?.name ? String(proj.name).replace(/\s*项目$/, '') : '';
  const selfName = agent?.name || (agent?.role === 'ceo' ? 'CEO' : '当前 Agent');
  const selfLabel = wsName && agent?.role !== 'ceo' ? `${wsName} · ${selfName}` : selfName;
  const rawChannel = String(m.data?.channel || m.data?.sourceChannel || m.data?.source || '').trim().toLowerCase();
  const content = String(m.data?.content || '');

  if (role === 'assistant') {
    return {
      side: 'left',
      channel: m.data?.isTaskConclusion ? '任务总结' : '回复',
      actor: selfLabel,
    };
  }
  if (role === 'user') {
    let channelLabel = '人类 · 控制台';
    if (rawChannel.includes('qq') || content.startsWith('[QQ')) {
      channelLabel = '人类 · QQ 通道';
    } else if (rawChannel.includes('remote') || rawChannel.includes('cluster')) {
      channelLabel = '人类 · 远端节点';
    } else if (rawChannel.includes('cli') || rawChannel.includes('api')) {
      channelLabel = '人类 · CLI / API';
    } else if (rawChannel.includes('patrol') || rawChannel.includes('timer')) {
      channelLabel = '定时巡检触发';
    }
    return {
      side: 'right',
      channel: channelLabel,
      actor: '外部输入',
    };
  }
  if (content.startsWith('[跨项目 Ticket')) {
    return { side: 'right', channel: '跨项目 Ticket', actor: '外部回执' };
  }
  return { side: 'left', channel: '系统', actor: selfLabel };
}

export function renderMessageHtml(m) {
  const role = m.data?.role || 'system';
  const content = m.data?.content || '';
  const seq = m.seq;
  const taskAttr = m.data?.taskId ? ` data-task-id="${esc(m.data.taskId)}"` : '';
  const userSeq = role === 'user' && typeof seq === 'number'
    ? seq
    : (typeof m.data?.userMsgSeq === 'number' ? m.data.userMsgSeq : null);
  const seqAttr = typeof seq === 'number' ? ` data-msg-seq="${seq}"` : '';
  const userSeqAttr = userSeq !== null ? ` data-user-seq="${userSeq}"` : '';
  const reqIdAttr = typeof m.data?.requestId === 'string' && m.data.requestId
    ? ` data-request-id="${esc(m.data.requestId)}"`
    : '';
  const isBoundMsg = Boolean(
    state.debugLocked && (
      (state.selectedRequestId && m.data?.requestId === state.selectedRequestId) ||
      (state.selectedUserSeq !== null && userSeq === state.selectedUserSeq) ||
      (state.selectedTaskId && !state.selectedUserSeq && m.data?.taskId === state.selectedTaskId)
    ),
  );
  const focusClass = isBoundMsg ? ' selected-focus' : '';
  if (m.data?.eventCard && typeof m.data.eventCard === 'object') {
    return renderEventCardHtml(m, focusClass, `${taskAttr}${seqAttr}${userSeqAttr}${reqIdAttr}`);
  }
  const incoming = parseIncomingAgentMessage(content);
  if (incoming && incoming.meta) {
    const { meta, subject, body } = incoming;
    const liveCount = meta.projId
      ? (state.allTasks || []).filter((t) => t.projectId === meta.projId && ['running', 'queued', 'created'].includes(t.status)).length
      : 0;
    const isRunning = liveCount > 0;
    const targetKey = meta.explicitAgentKey || meta.agentKey || '';
    const jumpAttrs = targetKey
      ? ` data-select-agent="${esc(targetKey)}" data-proj-id="${esc(meta.projId)}" data-scope-type="${esc(meta.scopeType || 'workspace')}" data-nav-push="1"`
      : '';
    const cleanWs = String(meta.wsName || '').replace(/\s*项目$/, '');
    const liveBadgeHtml = isRunning
      ? `<button type="button" class="msg-source-live is-running"${jumpAttrs} title="点击跳转到 ${esc(cleanWs)} 显式 Agent 查看推进进度"><span class="pulse-dot"></span><span>推进中 · ${liveCount} ›</span></button>`
      : `<button type="button" class="msg-source-live is-idle"${jumpAttrs} title="点击跳转到 ${esc(cleanWs)} 显式 Agent"><span>空闲 ›</span></button>`;
    const copyBtnHtml = typeof seq === 'number'
      ? `<button type="button" class="subtle-btn msg-source-copy" data-copy-seq="${seq}">复制</button>`
      : '';
    const progressRail = isRunning ? '<div class="msg-source-progress-rail" aria-hidden="true"><div class="msg-source-progress-bar"></div></div>' : '';
    return `<div class="msg ${esc(role)} formal-report from-agent-msg msg-side-right${isRunning ? ' is-source-running' : ''}${focusClass}"${taskAttr}${seqAttr}${userSeqAttr}${reqIdAttr}><div class="msg-source-bar"><div class="msg-source-left"><span class="msg-channel-pill">Agent 通讯</span><button type="button" class="msg-source-origin"${jumpAttrs} title="点击跳转到 ${esc(cleanWs)} 显式 Agent"><span class="msg-source-ws">${esc(cleanWs)}</span><span class="msg-source-sep">/</span><span class="msg-source-agent">${esc(meta.agentName)}</span></button>${subject ? `<span class="msg-source-subject" title="${esc(subject)}">${esc(subject)}</span>` : ''}</div><div class="msg-source-right">${liveBadgeHtml}${copyBtnHtml}</div></div>${progressRail}<div class="msg-source-body md-body">${renderMarkdown(body || content)}</div></div>`;
  }
  const canAct = (role === 'user' || role === 'assistant') && typeof seq === 'number';
  const actionsHtml = canAct
    ? `<div class="msg-actions">
        <button type="button" class="subtle-btn" data-copy-seq="${seq}">复制</button>
        <button type="button" class="subtle-btn" data-fork-seq="${seq}">分叉</button>
        ${role === 'user' ? `<button type="button" class="subtle-btn" data-rerun-seq="${seq}">重跑</button>` : ''}
        <button type="button" class="subtle-btn" data-remove-seq="${seq}">移除</button>
      </div>`
    : '';
  const linkedTask = m.data?.isTaskConclusion && m.data?.taskId ? state.tasks.find((t) => t.taskId === m.data.taskId) : null;
  const conclusionBadge = linkedTask
    ? `<div class="task-meta" style="margin-bottom:4px;">任务结论 · ${esc(linkedTask.title)}</div>`
    : '';
  const msgImages = Array.isArray(m.data?.images) ? m.data.images : [];
  const imagesHtml = msgImages.length > 0
    ? `<div class="msg-images">${msgImages.map((img) => `<button type="button" class="msg-image-btn" title="点击查看大图"><img class="msg-image-thumb" src="${esc(img.dataUrl || '')}" alt="${esc(img.name || 'image')}" /></button>`).join('')}</div>`
    : '';
  const isFormalReport = role === 'system' && (
    Boolean(m.data?.isTaskConclusion)
    || content.startsWith('[跨项目 Ticket 结案回执')
    || content.startsWith('[任务结论')
    || (content.length > 180 && content.includes('\n'))
  );
  const formalClass = isFormalReport ? ' formal-report' : '';
  const chMeta = resolveMessageChannelMeta(m, role);
  const sideClass = chMeta.side === 'right' ? ' msg-side-right' : ' msg-side-left';
  const channelHeaderHtml = (role === 'user' || role === 'assistant' || isFormalReport)
    ? `<div class="msg-channel-bar ${chMeta.side === 'right' ? 'is-right' : 'is-left'}">
        <span class="msg-channel-pill${chMeta.side === 'left' ? ' is-self' : ''}">${esc(chMeta.side === 'left' ? chMeta.actor : chMeta.channel)}</span>
        ${chMeta.side === 'left' ? `<span class="msg-channel-sub">${esc(chMeta.channel)}</span>` : ''}
      </div>`
    : '';
  return `<div class="msg ${esc(role)}${formalClass}${sideClass}${focusClass}"${taskAttr}${seqAttr}${userSeqAttr}${reqIdAttr}>${channelHeaderHtml}${conclusionBadge}${imagesHtml}<div class="md-body">${renderMarkdown(content)}</div>${actionsHtml}</div>`;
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

const LIVE_SESSION_STATUSES = ['created', 'queued', 'running', 'waiting', 'blocked'];

function isLiveSessionTaskStatus(status) {
  return LIVE_SESSION_STATUSES.includes(status);
}

function isMemoryAgentTask(t) {
  if (!t) return false;
  if (t.creatorId === 'framework-memory-auditor' || t.agentRole === 'memory') return true;
  const key = t.agentKey;
  if (!key) return false;
  for (const p of (state.globalProjects || [])) {
    if ((p.agents || []).some((a) => a.key === key && a.role === 'memory')) return true;
  }
  for (const w of (state.workspaces || [])) {
    for (const p of (w.projects || [])) {
      if ((p.agents || []).some((a) => a.key === key && a.role === 'memory')) return true;
    }
  }
  return false;
}

function isHumanAttentionTask(t) {
  if (!t || !isAttentionTaskStatus(t.status)) return false;
  if (t.error && !t.pendingApproval && !t.waitingQuestion && !t.pendingAsk) return false;
  if (isMemoryAgentTask(t)) return false;
  return t?.pendingApproval?.requiresHuman !== false;
}

function collectUserFacingScopedTasks(agent, proj, excludeIds = new Set()) {
  const isUserFacing = Boolean(agent && (agent.role === 'explicit' || agent.role === 'ceo'));
  if (!isUserFacing) {
    return { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
  }
  const snap = computeStatusSnapshot(state.allTasks, state.globalProjects, state.workspaces);
  const agentActive = snap.agentActiveTasks.get(agent.key) || [];
  const projectScoped = proj?.id ? (snap.projectTasks.get(proj.id) || []) : [];

  const relayedApprovals = [];
  const relayedIds = new Set();
  for (const t of agentActive) {
    if (!t || t.archived || excludeIds.has(t.taskId) || relayedIds.has(t.taskId)) continue;
    if (!isHumanAttentionTask(t)) continue;
    relayedIds.add(t.taskId);
    relayedApprovals.push(t);
  }

  const delegatedCandidates = [];
  const seenDelegated = new Set();
  const pushDelegated = (t) => {
    if (!t || t.archived) return;
    if (excludeIds.has(t.taskId) || relayedIds.has(t.taskId) || seenDelegated.has(t.taskId)) return;
    if (!['created', 'queued', 'running'].includes(t.status)) return;
    seenDelegated.add(t.taskId);
    delegatedCandidates.push(t);
  };
  for (const t of projectScoped) pushDelegated(t);
  for (const t of state.allTasks || []) {
    if (t && !t.archived && t.creatorId === agent.key && isLiveSessionTaskStatus(t.status)) {
      pushDelegated(t);
    }
  }

  const renderedLiveIds = new Set([...excludeIds, ...relayedIds, ...seenDelegated]);
  const delegatedLiveTasks = delegatedCandidates.filter(
    (t) => !t.parentTaskId || !renderedLiveIds.has(t.parentTaskId),
  );

  const allScopedMap = new Map();
  for (const t of projectScoped) if (t?.taskId) allScopedMap.set(t.taskId, t);
  for (const t of agentActive) if (t?.taskId) allScopedMap.set(t.taskId, t);
  for (const t of delegatedCandidates) if (t?.taskId) allScopedMap.set(t.taskId, t);

  return {
    relayedApprovals,
    delegatedLiveTasks,
    allScopedTasks: Array.from(allScopedMap.values()),
  };
}

export function renderChat(agent, { chatFeedEl, activeTasksEl }) {
  const scrollEl = document.getElementById('session-scroll');
  if (scrollEl && !scrollEl.dataset.scrollBound) {
    scrollEl.dataset.scrollBound = '1';
    scrollEl.addEventListener('scroll', () => {
      state.sessionStickToBottom = (scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight) < 80;
    });
  }
  const nearBottom = state.sessionStickToBottom;
  const { proj } = findCurrentSelection();
  const isUserFacingAgent = Boolean(agent && (agent.role === 'explicit' || agent.role === 'ceo'));
  const preScoped = !state.selectedTaskId
    ? collectUserFacingScopedTasks(agent, proj)
    : { relayedApprovals: [], delegatedLiveTasks: [], allScopedTasks: [] };
  if (
    state.messages.length === 0
    && state.tasks.length === 0
    && preScoped.relayedApprovals.length === 0
    && preScoped.delegatedLiveTasks.length === 0
    && !state.pendingIntakeStartedAt
  ) {
    const emptyMsg = agent && (agent.runtimeStatus === 'offline' || !agent.live)
      ? `${agent.name} 已离线`
      : '就绪';
    chatFeedEl.innerHTML = `${renderNavBreadcrumbBar()}<div class="msg system">${esc(emptyMsg)}</div>`;
    if (activeTasksEl) activeTasksEl.innerHTML = '';
    return;
  }
  const isImplicitView = Boolean(agent && agent.role === 'implicit');
  if (isImplicitView && !state.selectedTaskId && state.tasks.length > 0) {
    state.selectedTaskId = state.tasks[0].taskId;
  }
  const focusedTask = state.selectedTaskId
    ? (state.tasks.find((t) => t.taskId === state.selectedTaskId)
      || state.allTasks.find((t) => t.taskId === state.selectedTaskId)
      || null)
    : null;
  const navBarHtml = renderNavBreadcrumbBar();
  const visibleTasks = focusedTask ? [focusedTask] : state.tasks.slice(0, 12);
  const baseMessages = state.messages.filter((m) => !isInternalAgentSystemMessage(m));
  const visibleMessages = focusedTask
    ? baseMessages.filter((m) => !m.data?.taskId || m.data.taskId === focusedTask.taskId)
    : baseMessages;
  const explicitSibling = proj?.agents?.find((a) => a.role === 'explicit');
  const implicitRtBarHtml = isImplicitView
    ? `<div class="implicit-rt-bar">
        <span class="muted">任务：</span>
        ${state.tasks.slice(0, 8).map((rt) => `
          <button type="button" class="subtle-btn ${state.selectedTaskId === rt.taskId ? 'active-rt' : ''}" data-jump-implicit-runtime="${esc(rt.taskId)}" data-agent-key="${esc(agent.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">
            ${esc((rt.title || rt.taskId).slice(0, 14))}${(rt.title || '').length > 14 ? '…' : ''} · ${esc(rt.semanticStage || rt.status)}
          </button>
        `).join('')}
        ${explicitSibling ? `<button type="button" class="subtle-btn" data-select-agent="${esc(explicitSibling.key)}" data-proj-id="${esc(state.projId || '')}" data-scope-type="${esc(state.scopeType || 'workspace')}">← 返回显式 Agent</button>` : ''}
      </div>`
    : '';
  const taskById = new Map(visibleTasks.map((t) => [t.taskId, t]));
  const tasksWithSpokenConclusion = new Set(
    visibleMessages
      .filter((m) => m.data?.role === 'assistant' && m.data?.isTaskConclusion && m.data?.taskId)
      .map((m) => m.data.taskId),
  );
  const isLiveStatus = (s) => ['created', 'queued', 'running', 'waiting', 'blocked'].includes(s);
  const visibleIds = new Set(visibleTasks.map((t) => t.taskId));
  const topLevelTasks = focusedTask
    ? visibleTasks
    : visibleTasks.filter((t) => !t.parentTaskId || !visibleIds.has(t.parentTaskId));
  const liveTasks = topLevelTasks.filter((t) => isLiveStatus(t.status));
  const stableTasks = topLevelTasks.filter((t) => !isLiveStatus(t.status));
  let latestStableTaskId = null;
  let latestStableTs = -1;
  for (const tk of stableTasks) {
    const ts = Date.parse(tk.updatedAt || tk.createdAt || '') || 0;
    if (ts >= latestStableTs) {
      latestStableTs = ts;
      latestStableTaskId = tk.taskId;
    }
  }
  const userMessages = visibleMessages.filter((m) => m.data?.role === 'user');
  const buildCallerBubbleHtml = (t) => {
    const directive = String(t.directive || '').trim();
    if (!directive) return '';
    const createdMs = Date.parse(t.createdAt || '') || 0;
    const hasMatchingUserMsg = userMessages.some((m) => {
      if (m.data?.taskId && m.data.taskId === t.taskId) return true;
      const mTs = Date.parse(m.ts || '') || 0;
      const mText = String(m.data?.content || '').trim();
      return Math.abs(createdMs - mTs) <= 90_000 && (mText.includes(directive.slice(0, 32)) || directive.includes(mText.slice(0, 32)));
    });
    if (hasMatchingUserMsg) return '';
    const callerLabel = t.parentTaskId
      ? `上级任务 ${t.parentTaskId}`
      : (t.creatorId ? formatOwnerLabel(t.creatorId) : (isImplicitView ? '显式 Agent' : '用户输入'));
    const upstreamJump = t.parentTaskId
      ? `<button type="button" class="subtle-btn" data-jump-callchain-task="${esc(t.parentTaskId)}">查看上游任务</button>`
      : `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(t.taskId)}">调用链</button>`;
    return `<div class="msg user caller-input msg-side-right" data-task-id="${esc(t.taskId)}">
      <div class="msg-channel-bar is-right">
        <span class="msg-channel-pill">${isImplicitView ? `派发输入 · ${esc(callerLabel)}` : `外部输入 · ${esc(callerLabel)}`}</span>
        ${upstreamJump}
      </div>
      <div class="md-body">${renderMarkdown(directive)}</div>
    </div>`;
  };
  const syntheticCallerItems = [];
  for (const t of [...stableTasks, ...liveTasks]) {
    const html = buildCallerBubbleHtml(t);
    if (!html) continue;
    const createdMs = Date.parse(t.createdAt || '') || 0;
    syntheticCallerItems.push({ kind: 'message', sortMs: Math.max(0, createdMs - 2), order: -1, html });
  }
  const roleRank = (item) => {
    if (item.kind === 'task') return 1;
    if (item.role === 'user') return 0;
    if (item.role === 'system') return 2;
    return 3;
  };
  const timeline = [
    ...visibleMessages.map((m, idx) => {
      const sortMs = Date.parse(m.ts || '') || 0;
      const role = m.data?.role || 'system';
      return { kind: 'message', role, sortMs, order: idx, html: renderMessageHtml(m) };
    }),
    ...syntheticCallerItems.map((it) => ({ ...it, role: 'user' })),
    ...stableTasks.map((t, idx) => ({
      kind: 'task',
      role: 'task',
      // Place completed task cards chronologically at creation (above their final conclusion messages),
      // never sinking below the final reply at the bottom of the session.
      sortMs: Date.parse(t.createdAt || t.updatedAt || '') || 0,
      order: idx,
      html: renderTaskCardHtml(t, tasksWithSpokenConclusion.has(t.taskId), {
        expandLatestSummary: Boolean(focusedTask || t.taskId === latestStableTaskId),
      }),
    })),
    ...liveTasks.map((t, idx) => ({
      kind: 'task',
      role: 'task',
      // Keep live tasks chronologically anchored at creation time so mid-turn user steer inputs
      // render in real time order relative to when the task started (never sinking live cards below later turns).
      sortMs: Date.parse(t.createdAt || t.updatedAt || '') || 0,
      order: stableTasks.length + idx,
      html: `<div class="live-timeline-card"><div class="live-zone-head"><span class="pulse-dot"></span><span>${esc(isAttentionTaskStatus(t.status) ? '待审批' : '进行中')}</span></div>${renderTaskCardHtml(t, tasksWithSpokenConclusion.has(t.taskId), { expandLatestSummary: true, allowUserAction: isUserFacingAgent })}</div>`,
    })),
  ].sort((a, b) => {
    if (a.sortMs !== b.sortMs) return a.sortMs - b.sortMs;
    const ra = roleRank(a);
    const rb = roleRank(b);
    if (ra !== rb) return ra - rb;
    return a.order - b.order;
  });

  const formatTimeGapLabel = (prevMs, curMs) => {
    if (!curMs || curMs <= 0) return '';
    const d = new Date(curMs);
    const pad = (n) => String(n).padStart(2, '0');
    const stamp = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
    if (!prevMs || prevMs <= 0) return stamp;
    const diffMin = Math.round((curMs - prevMs) / 60000);
    if (diffMin < 10 && new Date(prevMs).toDateString() === d.toDateString()) return '';
    if (diffMin >= 1440) return `${stamp} · 间隔 ${Math.round(diffMin / 1440)} 天`;
    if (diffMin >= 60) return `${stamp} · 间隔 ${Math.round(diffMin / 60)} 小时`;
    return `${stamp} · 间隔 ${Math.max(1, diffMin)} 分钟`;
  };
  const timelineParts = [];
  let lastTimelineMs = 0;
  for (const item of timeline) {
    const gapLabel = formatTimeGapLabel(lastTimelineMs, item.sortMs);
    if (gapLabel) {
      timelineParts.push(`<div class="timeline-divider"><span>${esc(gapLabel)}</span></div>`);
    }
    if (item.sortMs > 0) lastTimelineMs = item.sortMs;
    timelineParts.push(item.html);
  }
  const alreadyPersisted = Boolean(
    state.pendingText && state.messages.some(
      (m) => m.data?.role === 'user'
        && String(m.data?.content || '').trim() === state.pendingText.trim()
        && Date.parse(m.ts || '') >= (state.pendingIntakeStartedAt - 5000),
    ),
  );
  const pendingHtml = state.pendingIntakeStartedAt
    ? `${state.pendingText && !alreadyPersisted ? `<div class="msg user"><div>${esc(state.pendingText)}</div></div>` : ''}
       <div class="msg system" style="display:flex;align-items:center;gap:6px;"><span class="pulse-dot"></span><span>正在解析并路由请求...</span><span class="live-timer" data-started-at="${new Date(state.pendingIntakeStartedAt).toISOString()}">0.0s</span></div>`
    : '';
  const liveTaskIds = new Set(liveTasks.map((t) => t.taskId));
  const { relayedApprovals, delegatedLiveTasks } = !focusedTask
    ? collectUserFacingScopedTasks(agent, proj, liveTaskIds)
    : { relayedApprovals: [], delegatedLiveTasks: [] };
  const hasLiveWork = relayedApprovals.length > 0 || delegatedLiveTasks.length > 0 || Boolean(pendingHtml);
  const relayedBodyHtml = relayedApprovals
    .map((t) => renderTaskCardHtml(t, false, { expandLatestSummary: true, allowUserAction: true }))
    .join('');
  const delegatedBodyHtml = delegatedLiveTasks
    .map((t) => renderTaskCardHtml(t, false, { expandLatestSummary: true, allowUserAction: true }))
    .join('');
  const liveBodyHtml = relayedBodyHtml + delegatedBodyHtml + pendingHtml;
  const waitingCount = relayedApprovals.length;
  const runningCount = delegatedLiveTasks.length;
  const liveZoneTitle = waitingCount > 0 && runningCount > 0
    ? `待审批 ${waitingCount} · 进行中 ${runningCount}`
    : (waitingCount > 0
      ? `待审批 ${waitingCount}`
      : (runningCount > 0 ? `进行中 ${runningCount}` : '执行中'));
  const liveZoneHtml = hasLiveWork
    ? `<section class="live-zone" aria-label="进行中">
        <div class="live-zone-head"><span class="pulse-dot"></span><span>${esc(liveZoneTitle)}</span></div>
        ${liveBodyHtml}
      </section>`
    : '';
  const archiveBarHtml = !focusedTask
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
  const isFocusedRunning = Boolean(focusedTask && ['running', 'queued'].includes(focusedTask.status));
  if (!state.liveStreamScrollByTask) state.liveStreamScrollByTask = new Map();
  // Use a stable shell signature in itemsHtml so live journal updates never trigger full
  // chatFeedEl.innerHTML replacement (which would reset .live-stream-list scrollTop to 0).
  const focusedJournalPlaceholder = focusedTask
    ? `<details class="task-live-stream" id="focused-task-journal-stream" data-journal-task="${esc(focusedTask.taskId)}" data-fold-key="jstream:${esc(focusedTask.taskId)}"${isFocusedRunning ? ' open' : ''}><summary class="live-stream-head"><span>执行过程</span><span class="muted live-stream-meta">加载中…</span></summary><div class="live-stream-list"></div></details>`
    : '';
  const itemsHtml = navBarHtml + implicitRtBarHtml + archiveBarHtml + timelineParts.join('') + liveZoneHtml + focusedJournalPlaceholder;
  const chatFocus = captureWaitingInputFocus(chatFeedEl);
  // Never destroy DOM under an actively focused input/textarea inside chatFeedEl (prevents SSE
  // re-renders from wiping user keystrokes or breaking Chinese IME composition).
  if (chatFocus && chatFocus.el && document.activeElement === chatFocus.el) {
    if (!chatFocus.el.dataset.deferBlurBound) {
      chatFocus.el.dataset.deferBlurBound = '1';
      chatFocus.el.addEventListener('blur', () => {
        setTimeout(() => {
          const stillInside = document.activeElement && chatFeedEl.contains(document.activeElement)
            && (document.activeElement.tagName === 'INPUT' || document.activeElement.tagName === 'TEXTAREA');
          if (!stillInside) {
            renderChat(agent, { chatFeedEl, activeTasksEl });
          }
        }, 60);
      }, { once: true });
    }
    return;
  }
  const bindStreamScroll = (listEl, tid) => {
    if (!listEl || listEl.dataset.scrollBound === '1') return;
    listEl.dataset.scrollBound = '1';
    listEl.addEventListener('scroll', () => {
      const nearBot = (listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight) < 36;
      state.liveStreamScrollByTask.set(tid, { top: listEl.scrollTop, nearBottom: nearBot });
    }, { passive: true });
  };
  if (chatFeedEl.dataset.lastHtml !== itemsHtml) {
    const prevContainer = document.getElementById('focused-task-journal-stream');
    const prevTid = prevContainer?.getAttribute('data-journal-task');
    const prevListEl = prevContainer?.querySelector('.live-stream-list');
    if (prevTid && prevListEl) {
      const nearBot = (prevListEl.scrollHeight - prevListEl.scrollTop - prevListEl.clientHeight) < 36;
      state.liveStreamScrollByTask.set(prevTid, { top: prevListEl.scrollTop, nearBottom: nearBot });
    }
    chatFeedEl.dataset.lastHtml = itemsHtml;
    const chatFolds = captureFoldState(chatFeedEl);
    chatFeedEl.innerHTML = itemsHtml;
    restoreFoldState(chatFeedEl, chatFolds);
    restoreWaitingInputFocus(chatFeedEl, chatFocus);
    if (focusedTask) {
      const restoredContainer = document.getElementById('focused-task-journal-stream');
      const cached = state.focusedJournalHtmlByTask.get(focusedTask.taskId);
      if (restoredContainer && cached) {
        restoredContainer.innerHTML = cached;
        const listEl = restoredContainer.querySelector('.live-stream-list');
        if (listEl) {
          bindStreamScroll(listEl, focusedTask.taskId);
          const saved = state.liveStreamScrollByTask.get(focusedTask.taskId);
          listEl.scrollTop = saved ? (saved.nearBottom ? listEl.scrollHeight : saved.top) : listEl.scrollHeight;
        }
      }
    }
  }
  if (focusedTask) {
    const targetTid = focusedTask.taskId;
    void apiClient.getTaskJournal(targetTid).then((res) => {
      const container = document.getElementById('focused-task-journal-stream');
      if (!container || container.getAttribute('data-journal-task') !== targetTid) return;
      const entries = Array.isArray(res?.entries) ? res.entries : [];
      const resultByCallId = new Map();
      for (const e of entries) {
        if (e.kind === 'tool.result' && e.data?.callId) {
          resultByCallId.set(e.data.callId, e);
        }
      }
      const lastTs = entries.length > 0 ? entries[entries.length - 1].ts : null;
      const lastAgoSec = lastTs ? Math.max(0, Math.round((Date.now() - Date.parse(lastTs)) / 1000)) : null;
      const agoLabel = lastAgoSec === null ? '无活动' : (lastAgoSec < 60 ? `${lastAgoSec}s 前` : `${Math.round(lastAgoSec / 60)}m 前`);
      const rows = [];
      for (const e of entries) {
        if (e.kind === 'model.text' && String(e.data?.text || '').trim()) {
          const mtSummary = formatModelTimingSummary(e.data?.modelTiming);
          const mtHtml = mtSummary ? `<div class="live-stream-text-meta">${esc(mtSummary)}</div>` : '';
          rows.push(`<div class="live-stream-text">${mtHtml}<div class="md-body">${renderMarkdown(String(e.data.text))}</div></div>`);
        } else if (e.kind === 'tool.call') {
          const cid = e.data?.callId;
          const resEntry = cid ? resultByCallId.get(cid) : null;
          const okFlag = resEntry ? (resEntry.data?.ok !== false) : null;
          const timingHtml = renderToolTimingBadgesHtml(
            resEntry?.data?.durationMs,
            resEntry?.data?.modelTiming || e.data?.modelTiming,
            !resEntry,
          );
          const statusIcon = okFlag === null ? '⋯' : (okFlag ? '✓' : '✗');
          const statusCls = okFlag === null ? 'running' : (okFlag ? 'ok' : 'fail');
          const resolved = resolveToolDisplay(e.data?.name, e.data?.arguments, {
            shellTool: e.data?.shellTool || resEntry?.data?.shellTool || resEntry?.data?.semantic?.shellTool,
            fileChange: resEntry?.data?.fileChange || resEntry?.data?.semantic?.fileChange || e.data?.fileChange,
            readInfo: resEntry?.data?.readInfo || e.data?.readInfo,
            output: resEntry?.data?.output,
          });
          const argsHint = resolved.argsPreview ? resolved.argsPreview.slice(0, 120) : '';
          const purposeText = e.data?.arguments?.purpose ? String(e.data.arguments.purpose).slice(0, 48) : '';
          const targetParts = [];
          const primaryTarget = resolved.targetLabel || argsHint;
          if (primaryTarget) targetParts.push(primaryTarget);
          if (purposeText && !primaryTarget.includes(purposeText)) targetParts.push(purposeText);
          const targetText = targetParts.join(' · ');
          const targetHtml = targetText
            ? `<span class="tool-target-label" title="${esc(resolved.filePath || targetText)}">${esc(targetText.slice(0, 110))}</span>`
            : '';
          const diffStatHtml = resolved.fileChange
            ? `<span class="tool-diff-stats">${resolved.fileChange.added > 0 ? `<span class="diff-stat-add">+${resolved.fileChange.added}</span>` : ''}${resolved.fileChange.removed > 0 ? `<span class="diff-stat-del">-${resolved.fileChange.removed}</span>` : ''}</span>`
            : (resolved.kind === 'read' && resolved.readInfo?.lines > 0
              ? `<span class="muted" style="font-size:11px;">${resolved.readInfo.lines} 行</span>`
              : '');
          let bodyInnerHtml = '';
          if ((resolved.kind === 'edit' || resolved.kind === 'write') && resolved.fileChange?.diff) {
            bodyInnerHtml = renderToolDiffHtml(resolved.fileChange);
            if (okFlag === false && resEntry?.data?.output) {
              bodyInnerHtml += `<pre class="live-tool-out">${esc(String(resEntry.data.output).slice(0, 1200))}</pre>`;
            }
          } else if (resolved.kind === 'read' && okFlag !== false) {
            bodyInnerHtml = renderToolReadPreviewHtml(resolved.filePath, resEntry?.data?.output || '', resolved.readInfo);
          } else {
            const argStr = resolved.isShell
              ? formatParsedShellPayload(resolved.parsed, resolved.rawCommand)
              : JSON.stringify(e.data?.arguments ?? {}, null, 2);
            const outStr = resEntry ? String(resEntry.data?.output ?? '').slice(0, 1200) : '';
            bodyInnerHtml = `<pre>${esc(argStr)}</pre>${outStr ? `<pre class="live-tool-out">${esc(outStr)}</pre>` : ''}`;
          }
          const hoverDiffAttr = resolved.fileChange?.diff
            ? ` data-hover-diff-payload="${esc(encodeURIComponent(JSON.stringify(resolved.fileChange)))}"`
            : '';
          rows.push(`<details class="live-stream-tool ${statusCls}" data-fold-key="jcall:${esc(String(e.seq))}">
            <summary${hoverDiffAttr}><span class="live-tool-dot ${statusCls}">${statusIcon}</span><code>${esc(resolved.displayName)}</code>${targetHtml}${diffStatHtml}${timingHtml}</summary>
            <div class="live-tool-body">${bodyInnerHtml}</div>
          </details>`);
        } else if (e.kind === 'task.input' && (e.data?.isSteer || Number(e.seq || 0) > 2)) {
          const rawText = String(e.data?.rawUserText || e.data?.text || '').trim();
          if (rawText) {
            const steerTime = e.ts ? new Date(e.ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' }) : '';
            rows.push(`<div class="live-stream-steer"><span class="live-stream-steer-tag">${e.data?.isSteer ? '用户 Steer 转向' : '中途补充输入'}${steerTime ? ` · ${esc(steerTime)}` : ''}</span><div class="md-body">${renderMarkdown(rawText)}</div></div>`);
          }
        } else if (e.kind === 'task.retry' || e.kind === 'task.empty_response_retry' || e.kind === 'task.error') {
          const msg = e.data?.message || e.data?.error || e.data?.reason || e.kind;
          rows.push(`<div class="live-stream-alert">${esc(e.kind)}：${esc(String(msg))}</div>`);
        }
      }
      const emptyFallback = focusedTask?.status === 'queued'
        ? `<div class="muted" style="font-size:11.5px;">排队待执行${focusedTask.updatedAt ? `（已等待 ${esc(formatElapsed(focusedTask.updatedAt))}）` : ''}</div>`
        : (focusedTask?.status === 'running'
          ? '<div class="muted" style="font-size:11.5px;">等待模型与工具响应中…</div>'
          : '<div class="muted" style="font-size:11.5px;">暂无执行记录</div>');
      const rowsHtml = rows.slice(-40).join('') || emptyFallback;
      const metaText = `共 ${rows.length} 步 · 最近活动 ${agoLabel}`;
      const existingList = container.querySelector('.live-stream-list');
      const existingMeta = container.querySelector('.live-stream-meta');
      if (existingList && container.dataset.lastRowsHtml === rowsHtml) {
        if (existingMeta) existingMeta.textContent = metaText;
        bindStreamScroll(existingList, targetTid);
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
        <summary class="live-stream-head">
          <span>执行过程</span>
          <span class="muted live-stream-meta">${esc(metaText)}</span>
        </summary>
        <div class="live-stream-list">${rowsHtml}</div>
      `;
      state.focusedJournalHtmlByTask.set(targetTid, nextStreamInner);
      container.dataset.lastRowsHtml = rowsHtml;
      const prevStreamFolds = captureFoldState(container);
      container.innerHTML = nextStreamInner;
      restoreFoldState(container, prevStreamFolds);
      const newList = container.querySelector('.live-stream-list');
      if (newList) {
        bindStreamScroll(newList, targetTid);
        newList.scrollTop = wasNearBottom ? newList.scrollHeight : prevScrollTop;
      }
    }).catch(() => {});
  }
  if (activeTasksEl) activeTasksEl.innerHTML = '';
  renderComposerQueueBar(agent);
  if (scrollEl && !chatFocus && (nearBottom || state.pendingIntakeStartedAt)) {
    scrollEl.scrollTop = scrollEl.scrollHeight;
  }
}

export function renderComposerQueueBar(agent) {
  const bar = document.getElementById('composer-queue-bar');
  if (!bar) return;
  const isUserFacing = Boolean(agent && (agent.role === 'ceo' || agent.role === 'explicit'));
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

export function renderTaskPills(taskPillBarEl) {
  if (!taskPillBarEl) return;
  const { proj, agent } = findCurrentSelection();
  const isImplicitView = Boolean(agent && agent.role === 'implicit');
  const isUserFacingAgent = Boolean(agent && (agent.role === 'explicit' || agent.role === 'ceo'));
  const isLiveStatus = (s) => ['created', 'queued', 'running', 'waiting', 'blocked'].includes(s);
  const allById = new Map();
  for (const t of state.allTasks || []) allById.set(t.taskId, t);
  for (const t of state.tasks || []) allById.set(t.taskId, t);

  let scopedTasks = state.tasks || [];
  const isTaskFocused = Boolean(state.viewMode === 'agent' && isImplicitView && state.selectedTaskId);
  if (isTaskFocused) {
    const focusSet = new Set([state.selectedTaskId]);
    let grew = true;
    while (grew) {
      grew = false;
      for (const t of allById.values()) {
        if (t.parentTaskId && focusSet.has(t.parentTaskId) && !focusSet.has(t.taskId)) {
          focusSet.add(t.taskId);
          grew = true;
        }
      }
    }
    scopedTasks = Array.from(focusSet).map((id) => allById.get(id)).filter(Boolean);
  } else if (isUserFacingAgent && proj) {
    const { allScopedTasks } = collectUserFacingScopedTasks(agent, proj);
    const mergedMap = new Map();
    for (const t of scopedTasks) if (t?.taskId) mergedMap.set(t.taskId, t);
    for (const t of allScopedTasks) if (t?.taskId && !mergedMap.has(t.taskId)) mergedMap.set(t.taskId, t);
    scopedTasks = Array.from(mergedMap.values());
  }

  const scopedById = new Map(scopedTasks.map((t) => [t.taskId, t]));
  const childrenByParent = new Map();
  for (const t of allById.values()) {
    if (!t.parentTaskId) continue;
    if (isTaskFocused && !scopedById.has(t.taskId)) continue;
    if (!childrenByParent.has(t.parentTaskId)) childrenByParent.set(t.parentTaskId, []);
    childrenByParent.get(t.parentTaskId).push(t);
  }

  const findRootTask = (task) => {
    let cur = task;
    const seen = new Set([cur.taskId]);
    while (cur.parentTaskId && !seen.has(cur.parentTaskId)) {
      const parent = scopedById.get(cur.parentTaskId) || (!isTaskFocused ? allById.get(cur.parentTaskId) : null);
      if (!parent) break;
      seen.add(parent.taskId);
      cur = parent;
    }
    return cur;
  };

  const collectDescendants = (parentId, depth = 0, out = [], seen = new Set([parentId])) => {
    const kids = (childrenByParent.get(parentId) || []).slice().sort((a, b) => {
      const aLive = isLiveStatus(a.status) ? 0 : 1;
      const bLive = isLiveStatus(b.status) ? 0 : 1;
      if (aLive !== bLive) return aLive - bLive;
      return String(a.createdAt || '').localeCompare(String(b.createdAt || ''));
    });
    for (const child of kids) {
      if (seen.has(child.taskId)) continue;
      seen.add(child.taskId);
      out.push({ task: child, depth });
      collectDescendants(child.taskId, depth + 1, out, seen);
    }
    return out;
  };

  const liveTasks = scopedTasks.filter((t) => isLiveStatus(t.status));
  const rootOrder = [];
  const rootSeen = new Set();
  for (const t of liveTasks) {
    const root = findRootTask(t);
    if (!rootSeen.has(root.taskId)) {
      rootSeen.add(root.taskId);
      rootOrder.push(root);
    }
  }
  const visibleRoots = rootOrder.slice(0, 6);
  if (visibleRoots.length === 0) {
    taskPillBarEl.innerHTML = '';
    return;
  }

  const allTaskList = Array.from(allById.values());
  const pillsHtml = visibleRoots.map((root) => {
    const descendants = collectDescendants(root.taskId);
    const liveDescendants = descendants.filter((d) => isLiveStatus(d.task.status));
    const treeStatus = selectTaskTreeStatus(root, allTaskList);
    const hasRunning = treeStatus.isLive;
    const hasBlocked = treeStatus.effectiveStatus === 'blocked';
    const dot = hasRunning
      ? '<span class="pulse-dot"></span>'
      : (hasBlocked ? '<span class="step-dot fail"></span>' : '<span class="step-dot"></span>');
    const activeTimerAnchor = root.status === 'running'
      ? root.createdAt
      : (liveDescendants[0]?.task?.updatedAt || liveDescendants[0]?.task?.createdAt || root.updatedAt || root.createdAt);
    const timer = hasRunning
      ? `<span class="live-timer" data-started-at="${esc(activeTimerAnchor)}">${formatElapsed(activeTimerAnchor)}</span>`
      : '';
    const ownerLabel = formatOwnerLabel(root.currentOwner || root.agentKey);
    const roleTag = root.subagentRole ? `[${root.subagentRole}] ` : `[${ownerLabel}] `;
    const shortTitle = root.title.length > 16 ? `${root.title.slice(0, 16)}…` : root.title;
    const isOpen = state.openPillTaskId === root.taskId;
    const childBadge = descendants.length > 0
      ? `<span class="task-pill-badge">${liveDescendants.length > 0 && liveDescendants.length < descendants.length ? `${liveDescendants.length}/${descendants.length}` : descendants.length} 子任务</span>`
      : '';
    const caret = `<span class="task-pill-caret">${isOpen ? '▴' : '▾'}</span>`;
    const hasRunningDescendant = liveDescendants.some((d) => d.task.status === 'running');
    const pillStageText = hasRunning
      ? (root.status === 'queued' && !hasRunningDescendant ? '排队待执行' : '执行中')
      : (treeStatus.effectiveStatus === 'blocked'
        ? '受阻待协调'
        : (treeStatus.effectiveStatus === 'waiting' ? '等待补充信息' : (root.semanticStage || root.status)));
    return `<button type="button" class="task-pill ${esc(treeStatus.effectiveStatus)}${isOpen ? ' is-open' : ''}" data-pill-task="${esc(root.taskId)}">${dot}<span>${esc(roleTag)}${esc(shortTitle)}</span>${childBadge}<span class="muted">${esc(pillStageText)}</span>${timer}${caret}</button>`;
  }).join('');

  const openTask = state.openPillTaskId
    ? (visibleRoots.find((t) => t.taskId === state.openPillTaskId) || allById.get(state.openPillTaskId) || null)
    : null;
  const prevPopover = taskPillBarEl.querySelector('.task-pill-popover');
  const isSameOpen = Boolean(openTask && prevPopover && prevPopover.getAttribute('data-popover-task') === openTask.taskId);
  const prevScrollTop = prevPopover ? prevPopover.scrollTop : 0;
  if (!isSameOpen) state.pillStickToBottom = true;

  let popoverHtml = '';
  if (openTask) {
    const descendants = collectDescendants(openTask.taskId);
    const renderStatusDot = (t) => (t.status === 'running'
      ? '<span class="pulse-dot"></span>'
      : (t.status === 'completed'
        ? '<span class="step-dot done"></span>'
        : ((t.status === 'blocked' || t.status === 'failed')
          ? '<span class="step-dot fail"></span>'
          : '<span class="step-dot"></span>')));
    const parentOwner = formatOwnerLabel(openTask.currentOwner || openTask.agentKey);
    const parentRole = openTask.subagentRole || parentOwner;
    const parentRowHtml = `
      <button type="button" class="pill-task-row pill-parent-row" data-open-drawer-task="${esc(openTask.taskId)}">
        <span class="pill-row-main">
          ${renderStatusDot(openTask)}
          <span class="pill-role-tag">${esc(parentRole)}</span>
          <span class="pill-row-title">${esc(openTask.title)}</span>
        </span>
        <span class="pill-row-meta">
          <span class="muted">${esc(openTask.semanticStage || openTask.status)}</span>
          <span class="pill-row-enter">进入会话 ›</span>
        </span>
      </button>`;
    const childrenListHtml = descendants.length > 0
      ? `<div class="pill-children-section">
          <div class="pill-children-head">子任务（${descendants.length}）· 点击进入对应会话</div>
          <div class="pill-children-list">
            ${descendants.map(({ task: child, depth }) => {
              const cOwner = formatOwnerLabel(child.currentOwner || child.agentKey);
              const cRole = child.subagentRole || cOwner;
              const cTimer = child.status === 'running'
                ? `<span class="live-timer" data-started-at="${esc(child.createdAt)}">${formatElapsed(child.createdAt)}</span>`
                : '';
              const indentStyle = depth > 0 ? ` style="margin-left:${Math.min(depth, 3) * 14}px"` : '';
              return `<button type="button" class="pill-task-row pill-child-row status-${esc(child.status)}" data-open-drawer-task="${esc(child.taskId)}"${indentStyle}>
                <span class="pill-row-main">
                  ${renderStatusDot(child)}
                  <span class="pill-role-tag">${esc(cRole)}</span>
                  <span class="pill-row-title">${esc(child.title)}</span>
                </span>
                <span class="pill-row-meta">
                  <span class="muted">${esc(child.semanticStage || child.status)}</span>
                  ${cTimer}
                  <span class="pill-row-enter">会话 ›</span>
                </span>
              </button>`;
            }).join('')}
          </div>
        </div>`
      : `<div class="pill-empty-children muted">当前无子任务，点击上方父任务进入会话</div>`;
    popoverHtml = `<div class="task-pill-popover" data-popover-task="${esc(openTask.taskId)}">
      <div class="pill-popover-label">父任务</div>
      ${parentRowHtml}
      ${childrenListHtml}
    </div>`;
  }

  const pillFocus = captureWaitingInputFocus(taskPillBarEl);
  const pillFolds = captureFoldState(taskPillBarEl);
  taskPillBarEl.innerHTML = pillsHtml + popoverHtml;
  restoreFoldState(taskPillBarEl, pillFolds);
  restoreWaitingInputFocus(taskPillBarEl, pillFocus);
  const newPopover = taskPillBarEl.querySelector('.task-pill-popover');
  if (newPopover) {
    if (isSameOpen || pillFocus) {
      newPopover.scrollTop = prevScrollTop;
    } else {
      newPopover.scrollTop = 0;
    }
    newPopover.addEventListener('scroll', () => {
      state.pillStickToBottom = (newPopover.scrollHeight - newPopover.scrollTop - newPopover.clientHeight) < 40;
    });
  }
}
