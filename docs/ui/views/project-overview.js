/**
 * Views layer: sole owner of project overview summary presentation.
 * Exports renderProjectOverview for project navigation and inspector views.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatOwnerLabel, buildTaskHierarchy, computeProjectStats } from '../operators/task-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';

function cleanOneLine(raw, maxLen = 110) {
  const firstLine = String(raw || '')
    .replace(/\r/g, '')
    .split('\n')
    .map((l) => l.trim())
    .find(Boolean) || '';
  const compact = firstLine.replace(/\s+/g, ' ');
  return compact.length > maxLen ? `${compact.slice(0, maxLen)}…` : compact;
}

function classifyBugSeverity(text, status = '') {
  const s = String(text || '');
  if (/\bP0\b|严重|致命|阻断|crash|panic|死锁|阻塞/i.test(s) || status === 'blocked') return 'P0';
  if (/\bP1\b|失败|异常|error|bug|回归/i.test(s) || status === 'failed') return 'P1';
  return 'P2';
}

const ACTIVE_TASK_STATUSES = new Set(['running', 'queued', 'created', 'waiting', 'blocked', 'ready_for_review']);
const FAILED_TASK_STATUSES = new Set(['failed', 'stopped']);

function parseTaskTimeMs(iso) {
  const ms = Date.parse(String(iso || ''));
  return Number.isFinite(ms) ? ms : 0;
}

function formatWindowTime(iso, isToday) {
  const ms = parseTaskTimeMs(iso);
  if (!ms) return '--:--';
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  if (isToday) return `${hh}:${mm}`;
  const mo = String(d.getMonth() + 1).padStart(2, '0');
  const da = String(d.getDate()).padStart(2, '0');
  return `${mo}-${da} ${hh}:${mm}`;
}

function filterTasksByWindow(tasks, windowKey) {
  const now = new Date();
  const cutoffMs = windowKey === '7d'
    ? now.getTime() - (7 * 24 * 60 * 60 * 1000)
    : new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  return tasks
    .filter((tk) => {
      const createdMs = parseTaskTimeMs(tk.createdAt);
      const updatedMs = parseTaskTimeMs(tk.updatedAt);
      if (createdMs >= cutoffMs || updatedMs >= cutoffMs) return true;
      return windowKey === 'today' && !tk.archived && ACTIVE_TASK_STATUSES.has(tk.status);
    })
    .sort((a, b) => {
      const ta = Math.max(parseTaskTimeMs(a.updatedAt), parseTaskTimeMs(a.createdAt));
      const tb = Math.max(parseTaskTimeMs(b.updatedAt), parseTaskTimeMs(b.createdAt));
      return tb - ta;
    });
}

let projOverviewSeq = 0;

export async function renderProjectOverview(containerEl, proj) {
  const seq = ++projOverviewSeq;
  const sameProjMounted = Boolean(containerEl.querySelector('.dash-shell'))
    && containerEl.dataset.overviewProjId === proj.id;
  if (!sameProjMounted) {
    containerEl.innerHTML = '<div class="msg system">加载项目总览...</div>';
    containerEl.dataset.overviewProjId = proj.id;
    delete containerEl.dataset.lastOverviewHtml;
  }
  const prevScrollTop = sameProjMounted ? (containerEl.scrollTop || 0) : 0;
  const [ov, bugsRes] = await Promise.all([
    apiClient.getProjectOverview(proj.id).catch(() => ({})),
    apiClient.listBugs({ projectId: proj.id, includeClosed: false }),
  ]);
  if (seq !== projOverviewSeq || state.viewMode !== 'project' || state.projId !== proj.id) {
    return;
  }
  const tasks = Array.isArray(ov.tasks) ? ov.tasks : [];
  const s = computeProjectStats(tasks, ov.stats || {});
  const { roots: rootTrackingTasks, childrenByParent } = buildTaskHierarchy(tasks);

  const defaultExplicitKey = proj.agents?.find((a) => a.role === 'explicit' || a.role === 'ceo')?.key
    || proj.agents?.[0]?.key
    || '';

  const resolveTaskEntryAgent = (tk) => {
    if (tk.status === 'waiting' || tk.status === 'blocked') {
      return tk.pendingApproval?.originInitiator || tk.proxyAgent || defaultExplicitKey || tk.agentKey || '';
    }
    return tk.agentKey || defaultExplicitKey || '';
  };

  const overviewWindow = containerEl.dataset.overviewWindow === '7d' ? '7d' : 'today';
  const windowLabel = overviewWindow === '7d' ? '近 7 天' : '今日';
  const windowTasks = filterTasksByWindow(tasks, overviewWindow);
  const workingTasks = windowTasks.filter((tk) => ACTIVE_TASK_STATUSES.has(tk.status));
  const doneTasks = windowTasks.filter((tk) => tk.status === 'succeeded');
  const failedTasks = windowTasks.filter((tk) => FAILED_TASK_STATUSES.has(tk.status));

  const renderWindowTaskRow = (tk) => {
    const targetAgent = resolveTaskEntryAgent(tk);
    const isWait = tk.status === 'waiting' || tk.status === 'blocked';
    const isFail = FAILED_TASK_STATUSES.has(tk.status);
    const timeText = formatWindowTime(tk.updatedAt || tk.createdAt, overviewWindow === 'today');
    const detailLine = cleanOneLine(
      (isWait ? (tk.pendingApproval?.reason || tk.waitingQuestion || tk.blockerDiagnosis?.diagnosis) : '')
        || (isFail ? (tk.error?.message || tk.blockerDiagnosis?.diagnosis) : '')
        || tk.summary
        || tk.semanticStage
        || '',
      100,
    );
    return `
      <div class="dash-task-row${isWait ? ' is-attention' : ''}${isFail ? ' is-failed' : ''}" data-enter-task="${esc(tk.taskId)}" data-agent-key="${esc(targetAgent)}" data-proj-id="${esc(proj.id)}" title="点击进入任务详情与会话">
        <div class="dash-task-main">
          <div class="dash-task-title-line">
            <span class="dash-time-tag">${esc(timeText)}</span>
            <span class="dash-task-title">${esc(cleanOneLine(tk.title, 96))}</span>
          </div>
          <div class="dash-task-meta">
            <span>${esc(formatOwnerLabel(tk.currentOwner || tk.agentKey, tk.ownerDisplayName))}</span>
            ${detailLine ? `<span>·</span><span class="${isWait ? 'dash-task-blocker' : (isFail ? 'dash-task-err' : 'dash-task-summary')}">${esc(detailLine)}</span>` : ''}
          </div>
        </div>
        <div class="dash-task-right">
          ${formatTaskTrackingBadge(tk)}
          <span class="dash-row-go">${isWait ? '审批 →' : '会话 →'}</span>
        </div>
      </div>
    `;
  };

  const renderWindowBucket = (title, dotClass, list, limit = 16) => {
    if (list.length === 0) return '';
    return `
      <div class="dash-window-bucket">
        <div class="dash-bucket-head">
          <span class="dash-dot ${dotClass}"></span>
          <span class="dash-bucket-title">${esc(title)}</span>
          <span class="dash-bucket-count">${list.length}</span>
        </div>
        <div class="dash-task-list">
          ${list.slice(0, limit).map((tk) => renderWindowTaskRow(tk)).join('')}
        </div>
      </div>
    `;
  };

  const windowOverviewHtml = `
    <div class="dash-window-summary">
      <span class="dash-summary-pill">部署 ${windowTasks.length}</span>
      <span class="dash-summary-pill is-working">进行中 ${workingTasks.length}</span>
      <span class="dash-summary-pill is-done">已完成 ${doneTasks.length}</span>
      <span class="dash-summary-pill${failedTasks.length > 0 ? ' is-failed' : ''}">失败 / 停止 ${failedTasks.length}</span>
    </div>
    ${windowTasks.length === 0
      ? `<div class="dash-empty">${overviewWindow === '7d' ? '近 7 天暂无任务记录' : '今日暂无部署或活跃任务'}</div>`
      : `
        <div class="dash-window-buckets">
          ${renderWindowBucket('进行中 · Working', 'working', workingTasks, 16)}
          ${renderWindowBucket('已完成 · Done', 'done', doneTasks, overviewWindow === '7d' ? 20 : 14)}
          ${renderWindowBucket('失败 / 已停止 · Failed', 'fail', failedTasks, 12)}
        </div>
      `}
  `;

  // Waiting / Blocked tasks that genuinely require human approval or input
  const attentionTasks = tasks
    .filter((t) => {
      if (t.archived || (t.status !== 'waiting' && t.status !== 'blocked')) return false;
      const ap = t.pendingApproval;
      if (ap && ap.requiresHuman === false && ap.currentApprover && ap.currentApprover !== 'human') {
        return false;
      }
      return true;
    })
    .sort((a, b) => String(b.updatedAt || '').localeCompare(String(a.updatedAt || '')));
  const firstAttention = attentionTasks[0] || null;
  const firstRunning = tasks.find((t) => !t.archived && (t.status === 'running' || t.status === 'queued')) || null;

  const attentionBannerHtml = attentionTasks.length > 0
    ? `
      <section class="dash-attention-strip">
        <div class="dash-strip-head">
          <div class="dash-strip-title">
            <span class="dash-dot warn"></span>
            <strong>待审批 / 等待输入（${attentionTasks.length}）</strong>
            <span class="muted">点击任意条目直接进入审批</span>
          </div>
        </div>
        <div class="dash-attention-list">
          ${attentionTasks.slice(0, 6).map((tk) => {
            const targetAgent = resolveTaskEntryAgent(tk);
            const reason = cleanOneLine(
              tk.pendingApproval?.reason || tk.waitingQuestion || tk.blockerDiagnosis?.diagnosis || tk.semanticStage || '等待你的确认或输入',
              110,
            );
            return `
              <div class="dash-attention-row" data-enter-task="${esc(tk.taskId)}" data-agent-key="${esc(targetAgent)}" data-proj-id="${esc(proj.id)}" title="点击立即进入审批">
                <div class="dash-attention-main">
                  <span class="dash-row-title">${esc(cleanOneLine(tk.title, 96))}</span>
                  <span class="dash-row-sub">${esc(reason)}</span>
                </div>
                <div class="dash-attention-actions">
                  ${formatTaskTrackingBadge(tk)}
                  <button type="button" class="dash-cta-btn" data-enter-task="${esc(tk.taskId)}" data-agent-key="${esc(targetAgent)}" data-proj-id="${esc(proj.id)}">去审批 →</button>
                </div>
              </div>
            `;
          }).join('')}
        </div>
      </section>
    `
    : '';

  const renderTrackingItem = (tk, depth = 0, seen = new Set()) => {
    if (seen.has(tk.taskId)) return '';
    const nextSeen = new Set(seen);
    nextSeen.add(tk.taskId);
    const kids = childrenByParent.get(tk.taskId) || [];
    const targetAgent = resolveTaskEntryAgent(tk);
    const isWait = tk.status === 'waiting' || tk.status === 'blocked';
    const blockerText = isWait || tk.status === 'failed'
      ? cleanOneLine(tk.pendingApproval?.reason || tk.blockerDiagnosis?.diagnosis || tk.error?.message || tk.waitingQuestion || '', 120)
      : '';
    const indentPx = Math.min(depth, 3) * 18;
    const rowHtml = `
      <div class="dash-task-row${isWait ? ' is-attention' : ''}" style="margin-left:${indentPx}px;" data-enter-task="${esc(tk.taskId)}" data-agent-key="${esc(targetAgent)}" data-proj-id="${esc(proj.id)}" title="${isWait ? '点击直接进入审批' : '点击进入任务会话'}">
        <div class="dash-task-main">
          <div class="dash-task-title-line">
            ${depth > 0 ? '<span class="dash-child-arrow">↳</span>' : ''}
            <span class="dash-task-title">${esc(cleanOneLine(tk.title, 100))}</span>
            ${kids.length > 0 ? `<span class="board-count-pill">${kids.length} 子任务</span>` : ''}
          </div>
          <div class="dash-task-meta">
            <span>负责人：${esc(formatOwnerLabel(tk.currentOwner || tk.agentKey, tk.ownerDisplayName))}</span>
            <span>·</span>
            <span>${esc(tk.semanticStage || tk.status)}</span>
            ${blockerText ? `<span>·</span><span class="dash-task-blocker">${esc(blockerText)}</span>` : ''}
          </div>
        </div>
        <div class="dash-task-right">
          ${formatTaskTrackingBadge(tk)}
          <span class="dash-row-go">${isWait ? '审批 →' : '进入 →'}</span>
        </div>
      </div>
    `;
    const childrenHtml = kids.slice(0, 6).map((c) => renderTrackingItem(c, depth + 1, nextSeen)).join('');
    return rowHtml + childrenHtml;
  };

  const trackingHtml = rootTrackingTasks.length === 0
    ? '<div class="dash-empty">暂无任务记录</div>'
    : `<div class="dash-task-list">${rootTrackingTasks.slice(0, 12).map((tk) => renderTrackingItem(tk, 0)).join('')}</div>`;

  // Active Bugs / Features from canonical `/api/bugs` ledger (single source of truth)
  const ledgerBugs = Array.isArray(bugsRes?.bugs) ? bugsRes.bugs : [];
  const allBugs = ledgerBugs.map((b) => ({
    bugId: b.bugId,
    kind: b.kind || 'bug',
    severity: String(b.severity || (b.kind === 'feature' ? 'FEAT' : 'P1')).toUpperCase(),
    title: b.title || b.bugId,
    status: b.status || 'open',
  }));
  const p0Bugs = allBugs.filter((b) => b.severity === 'P0');
  const displayBugs = p0Bugs.length > 0 ? p0Bugs.slice(0, 6) : allBugs.slice(0, 5);
  const bugsHtml = displayBugs.length === 0
    ? '<div class="dash-empty">当前无活跃 Bug / 需求（点击右上角进入 Bug / 需求账本）</div>'
    : `<div class="dash-compact-list">${displayBugs.map((b) => `
          <div class="dash-bug-row" data-open-panel="bugs" title="点击进入 Bug / 需求账本">
            <span class="dash-sev-pill sev-${esc(b.severity.toLowerCase())}">${esc(b.severity)}</span>
            <span class="dash-bug-title">${esc(b.bugId ? `[${b.bugId}] ${b.title}` : b.title)}</span>
            <span class="dash-row-go">查看 →</span>
          </div>
        `).join('')}</div>`;

  // Compact Tickets preview (single-line summaries, clickable to Tickets tool)
  const rawTickets = (Array.isArray(proj.tickets) ? proj.tickets : [])
    .map((t) => cleanOneLine(t, 110))
    .filter((t) => t && t !== '已从历史会话目录恢复');
  const ticketsHtml = rawTickets.length === 0
    ? '<div class="dash-empty">暂无 Ticket，点击右上角进入 Ticket 工具</div>'
    : `<div class="dash-compact-list">${rawTickets.slice(0, 6).map((t) => `
        <div class="dash-ticket-row" data-open-panel="tickets" title="点击打开 Tickets 面板">
          <span class="dash-ticket-text">${esc(t)}</span>
          <span class="dash-row-go">打开 →</span>
        </div>
      `).join('')}</div>`;

  // Concurrency & DAG
  const res = ov.resources || {};
  const dag = ov.dagSummary || {};
  const highConcurrency = res.highConcurrency !== false;
  const maxConcurrency = Number(res.projectMaxConcurrency || proj.maxConcurrency || 8);
  const globalMax = Number(res.globalMaxConcurrency || 32);
  const availableSlots = Number(res.availableSlots ?? 0);
  const bottlenecks = Array.isArray(dag.bottlenecks) ? dag.bottlenecks : [];
  const blockedByFailure = Array.isArray(dag.blockedByFailure) ? dag.blockedByFailure : [];
  const dagStatusHtml = `
    <div class="dash-concurrency-bar" style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
      <span class="dash-inline-label" style="font-size:12px;color:var(--muted);">全局共享并发池 · 单项目不单独限流（最高可用全局上限 ${globalMax}）</span>
      <span class="dash-slot-pill">全局可用槽位 ${availableSlots} / ${globalMax}</span>
    </div>
    ${bottlenecks.length > 0
      ? `<div class="dash-compact-list">${bottlenecks.slice(0, 3).map((b) => `
          <div class="dash-info-row"${b.taskId ? ` data-enter-task="${esc(b.taskId)}" data-agent-key="${esc(defaultExplicitKey)}" data-proj-id="${esc(proj.id)}"` : ''}>
            <span class="dash-info-text">瓶颈：${esc(cleanOneLine(b.title, 80))}（阻塞 ${b.downstreamCount} 个下游）</span>
            ${b.taskId ? '<span class="dash-row-go">定位 →</span>' : ''}
          </div>
        `).join('')}</div>`
      : '<div class="dash-empty">当前无 DAG 瓶颈</div>'}
    ${blockedByFailure.length > 0 ? `<div class="dash-info-row is-danger">上游失败阻塞：${blockedByFailure.map((b) => esc(cleanOneLine(b.title, 50))).join('、')}</div>` : ''}
  `;

  const todos = (Array.isArray(proj.todos) ? proj.todos : []).map((d) => cleanOneLine(d, 100)).filter(Boolean);
  const worktrees = Array.isArray(ov.worktrees) ? ov.worktrees : [];

  const nextHtml = `
    <div class="dash-shell">
      <div class="dash-kpi-grid">
        <div class="dash-kpi-card${s.blocked > 0 ? ' is-warn' : ''}" ${firstAttention ? `data-enter-task="${esc(firstAttention.taskId)}" data-agent-key="${esc(resolveTaskEntryAgent(firstAttention))}" data-proj-id="${esc(proj.id)}"` : 'data-open-panel="board"'} title="${firstAttention ? '点击立即进入审批' : '查看任务看板'}">
          <div class="dash-kpi-top"><span class="dash-kpi-label">受阻 / 待反馈</span><span class="dash-kpi-link">${firstAttention ? '去审批 →' : '看板 →'}</span></div>
          <span class="dash-kpi-num">${s.blocked}</span>
        </div>
        <div class="dash-kpi-card" ${firstRunning ? `data-enter-task="${esc(firstRunning.taskId)}" data-agent-key="${esc(resolveTaskEntryAgent(firstRunning))}" data-proj-id="${esc(proj.id)}"` : 'data-open-panel="board"'} title="查看运行中任务">
          <div class="dash-kpi-top"><span class="dash-kpi-label">在线执行</span><span class="dash-kpi-link">${firstRunning ? '查看 →' : '看板 →'}</span></div>
          <span class="dash-kpi-num">${s.activeAgents}</span>
        </div>
        <div class="dash-kpi-card${s.failed > 0 ? ' is-fail' : ''}" data-open-panel="bugs" title="打开 Bug 与失败工具">
          <div class="dash-kpi-top"><span class="dash-kpi-label">P0 / 执行失败</span><span class="dash-kpi-link">Bug 工具 →</span></div>
          <span class="dash-kpi-num">${p0Bugs.length > 0 ? `${p0Bugs.length} P0 · ${s.failed}` : s.failed}</span>
        </div>
        <div class="dash-kpi-card" data-open-panel="board" title="打开项目看板">
          <div class="dash-kpi-top"><span class="dash-kpi-label">总任务数</span><span class="dash-kpi-link">Board →</span></div>
          <span class="dash-kpi-num">${s.total}</span>
        </div>
        <div class="dash-kpi-card" data-open-panel="tickets" title="打开 Tickets 面板">
          <div class="dash-kpi-top"><span class="dash-kpi-label">已完成</span><span class="dash-kpi-link">Tickets →</span></div>
          <span class="dash-kpi-num">${s.succeeded}</span>
        </div>
      </div>

      ${attentionBannerHtml}

      <div class="dash-main-grid">
        <div class="dash-col-primary">
          <section class="dash-card">
            <div class="dash-card-head">
              <h3>${windowLabel}任务进展</h3>
              <div class="dash-card-actions">
                <div class="dash-seg-toggle" role="tablist" aria-label="任务时间范围">
                  <button type="button" class="dash-seg-btn${overviewWindow === 'today' ? ' is-active' : ''}" data-overview-window="today">今日</button>
                  <button type="button" class="dash-seg-btn${overviewWindow === '7d' ? ' is-active' : ''}" data-overview-window="7d">近 7 天</button>
                </div>
              </div>
            </div>
            ${windowOverviewHtml}
          </section>

          <section class="dash-card">
            <div class="dash-card-head">
              <h3>任务跟踪</h3>
              <div class="dash-card-actions">
                <button type="button" class="subtle-btn" data-open-panel="board">任务看板 →</button>
                <button type="button" class="subtle-btn" data-open-panel="tickets">Tickets →</button>
              </div>
            </div>
            ${trackingHtml}
          </section>

          <section class="dash-card">
            <div class="dash-card-head">
              <h3>Tickets 入口</h3>
              <button type="button" class="subtle-btn" data-open-panel="tickets">全部 Tickets →</button>
            </div>
            ${ticketsHtml}
          </section>
        </div>

        <div class="dash-col-secondary">
          <section class="dash-card">
            <div class="dash-card-head">
              <h3>Bug 列表（优先 P0）</h3>
              <button type="button" class="subtle-btn" data-open-panel="bugs">进入 Bug 工具 (${allBugs.length}) →</button>
            </div>
            ${bugsHtml}
          </section>

          <section class="dash-card">
            <div class="dash-card-head">
              <h3>并发调度与 DAG 瓶颈</h3>
            </div>
            ${dagStatusHtml}
          </section>

          <section class="dash-card">
            <div class="dash-card-head">
              <h3>项目路径与待办</h3>
            </div>
            <div class="dash-path-box" title="${esc(proj.cwd)}">${esc(proj.cwd || '未设置路径')}</div>
            ${worktrees.length > 0 ? `<div class="dash-compact-list">${worktrees.slice(0, 4).map((w) => `<div class="dash-path-box">${esc(w)}</div>`).join('')}</div>` : ''}
            ${todos.length > 0 ? `<div class="dash-compact-list">${todos.slice(0, 4).map((d) => `<div class="dash-info-row"><span class="dash-info-text">${esc(d)}</span></div>`).join('')}</div>` : ''}
          </section>
        </div>
      </div>
    </div>
  `;

  if (
    containerEl.querySelector('.dash-shell')
    && containerEl.dataset.overviewProjId === proj.id
    && containerEl.dataset.lastOverviewHtml === nextHtml
  ) {
    return;
  }
  containerEl.innerHTML = nextHtml;
  containerEl.dataset.overviewProjId = proj.id;
  containerEl.dataset.lastOverviewHtml = nextHtml;
  if (sameProjMounted) {
    containerEl.scrollTop = prevScrollTop;
  }

  containerEl.querySelectorAll('[data-overview-window]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const nextWin = btn.getAttribute('data-overview-window') === '7d' ? '7d' : 'today';
      if (containerEl.dataset.overviewWindow === nextWin) return;
      containerEl.dataset.overviewWindow = nextWin;
      delete containerEl.dataset.lastOverviewHtml;
      await renderProjectOverview(containerEl, proj);
    });
  });

  document.getElementById('proj-concurrency-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const hc = Boolean(document.getElementById('proj-high-concurrency')?.checked);
    const mc = Number(document.getElementById('proj-max-concurrency')?.value || maxConcurrency);
    await apiClient.setProjectConcurrency(proj.id, { highConcurrency: hc, maxConcurrency: mc });
    delete containerEl.dataset.lastOverviewHtml;
    await renderProjectOverview(containerEl, proj);
  });
}
