/**
 * Views layer: sole owner of side panel open/close orchestration and trace semantics.
 * Driven by declarative TRACE_SEMANTIC_TABLE and INSPECTOR_PANEL_TABLE.
 */

import { apiClient } from '../api/client.js';
import { MAIN_TAB_PANELS, state, findCurrentSelection, enforceExclusiveSpacePanel } from '../state/store.js';
import { isCeoRole } from '../operators/agent-identity.js';
import {
  esc,
  formatOwnerLabel,
  formatTimelineTime,
  resolveMachineName,
  resolveAgentAddress,
  formatInboxBodyMarkdown,
} from '../operators/task-tree.js';
import { classifyDeliverableFileKind, renderMarkdown } from '../operators/checkpoint-view.js';
import { handleHtmlDeliverableActivation, openFileViaPlatformDeepLink } from '../components/deliverable-renderer.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { commitUiStateDelta } from '../operators/ui-state-dag.js';
import { runUiEffect } from '../operators/ui-effect-table.js';
import {
  applyUiNavTransition,
  captureNavGuard,
  getMemberStatusSchemas,
  isNavGuardCurrent,
} from '../operators/ui-route-table.js';
import {
  TICKET_KIND_FORM_META,
  isTaskActiveRun,
  isTicketDone,
  renderOpButtons,
  resolveAutoDispatchPhaseMeta,
  resolveBugStatusLabel,
  resolveDesignQueryScope,
  resolveTaskCardStatusClass,
  resolveTicketCardClass,
  resolveTicketKindFormMeta,
  resolveTicketStatusBadge,
} from '../operators/op-table.js';
import {
  BUG_AUTOMATION_GUIDE_TABLE,
  UiBugsLedgerChip,
  UiPanelOpenTransitionChip,
  UiProjectCenterDataChip,
  UiTicketsLedgerChip,
  buildProjectCenterCacheKey,
  formatPatrolScheduleLabel,
  parseBugAutomationDetailToken,
} from '../operators/inspector-panel-chips.js';
import { renderCheckpoint3LayerItem } from '../components/win-tree.js';
import { renderTaskCardHtml } from '../components/task-card.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderProjectCenterOverview } from './project-overview.js';
import { buildTaskJournalStreamView } from './session/message-list.js';
import {
  syncProjectCenterTabBar,
  syncSplitShellVisibility,
} from './session/task-header.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { createIntervalLoopController } from '../operators/panel-lifecycle.js';
import {
  renderLastActivitySpanHtml,
  renderStallBadgeHtml,
  renderStallDiagnosisBannerHtml,
} from '../operators/task-activity.js';

const tracePollLoop = createIntervalLoopController();
function stopTracePollLoop() { tracePollLoop.stop(); }

const autoDispatchLoop = createIntervalLoopController();
function stopAutoDispatchCountdownLoop() { autoDispatchLoop.stop(); }

const _optionalViewModules = new Map();
async function loadOptionalViewModule(spec) {
  if (!_optionalViewModules.has(spec)) {
    _optionalViewModules.set(
      spec,
      import(spec).catch((err) => {
        _optionalViewModules.delete(spec);
        return { __loadError: err?.message || String(err) };
      }),
    );
  }
  return _optionalViewModules.get(spec);
}

function stopLoadedBrowserStreamLoop() {
  const p = _optionalViewModules.get('./browser-view.js');
  if (!p) return;
  void p.then((m) => m?.stopBrowserStreamLoop?.()).catch(() => {});
}

const PANEL_RENDERED_CACHE_DATASET_KEYS = Object.freeze([
  'lastBoardHtml', 'lastOverviewHtml', 'lastMembersHtml', 'lastGraphHtml',
  'lastTicketsHtml', 'lastBugsSig', 'lastInboxHtml', 'bugAutomationDetail',
]);

export { syncProjectCenterTabBar, syncSplitShellVisibility };

function syncHeaderTitleForActivePanel() {
  const headerTitleEl = document.getElementById('header-title');
  if (!headerTitleEl || state.viewMode !== 'agent') return;
  const { ws, proj, agent } = findCurrentSelection();
  if (!agent) return;
  const scopeLabel = state.scopeType === 'global'
    ? (proj?.name || '全局总控处理中心')
    : (ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, ''));
  headerTitleEl.textContent = `${scopeLabel} / ${agent.name}`;
}

export function closePanel(els) {
  const { sidePanelEl } = els;
  const plan = UiPanelOpenTransitionChip.evaluateClose({
    activePanel: state.activePanel,
    sidePanelVisible: Boolean(sidePanelEl && !sidePanelEl.classList.contains('hidden')),
  });
  if (plan.stopTrace) stopTracePollLoop();
  if (plan.mode === 'hide_side_overlay_only') {
    state.activeDocPreview = null;
    sidePanelEl.classList.add('hidden');
    syncSplitShellVisibility(els);
    return;
  }
  if (plan.stopAutoDispatch) stopAutoDispatchCountdownLoop();
  if (plan.stopBrowser) stopLoadedBrowserStreamLoop();
  state.activePanel = null;
  state.activeDocPreview = null;
  state.projectCenterExpanded = false;
  state.mobileActivePane = 'session';
  state.mobileMoreMenuOpen = false;
  sidePanelEl?.classList.add('hidden');
  syncSplitShellVisibility(els);
  syncHeaderTitleForActivePanel();
}

function bindClickActions(rootEl, rows) {
  for (const [selector, handler] of rows) {
    rootEl.querySelectorAll(selector).forEach((el) => {
      el.addEventListener('click', (ev) => handler(el, ev));
    });
  }
}

function renderAutomationGuideHtml(mode) {
  const spec = BUG_AUTOMATION_GUIDE_TABLE[mode] || BUG_AUTOMATION_GUIDE_TABLE.audit;
  return spec.sections.map(([heading, bullets]) => `
    <div class="sub-card" style="padding:10px 12px;line-height:1.65;font-size:12.5px;">
      <div style="font-weight:600;color:${spec.color};margin-bottom:6px;">${heading}</div>
      <ul style="margin:0;padding-left:18px;color:#cbd5e1;">${bullets.map((b) => `<li>${b}</li>`).join('')}</ul>
    </div>
  `).join('');
}

function bindAutomationRowControls(row, allProjectNodes, targetContentEl, taskId, els, activeMode = null) {
  const pid = row?.getAttribute('data-bug-automation-row');
  if (!pid) return;
  const auditCb = row.querySelector(`[data-proj-auto-audit="${pid}"]`);
  const auditNum = row.querySelector(`[data-proj-auto-audit-threshold="${pid}"]`);
  const dispCb = row.querySelector(`[data-proj-auto-dispatch="${pid}"]`);
  const dispNum = row.querySelector(`[data-proj-auto-dispatch-threshold="${pid}"]`);
  const dispCooldownNum = row.querySelector(`[data-proj-auto-dispatch-cooldown="${pid}"]`);
  const statusEl = row.querySelector(`[data-proj-auto-status="${pid}"]`);
  const saveAutomation = async () => {
    const payload = UiBugsLedgerChip.normalizeAutomation({
      autoAuditEnabled: Boolean(auditCb?.checked),
      autoAuditBugThreshold: auditNum?.value ?? '2',
      autoDispatchBugsEnabled: Boolean(dispCb?.checked),
      autoDispatchIdleThreshold: dispNum?.value ?? '10',
      cooldownMinutes: dispCooldownNum?.value ?? '5',
    });
    if (statusEl) statusEl.textContent = '保存中...';
    try {
      const updated = (await apiClient.updateProject(pid, payload))?.project;
      const found = allProjectNodes.find((item) => item._ref.id === pid)?._ref;
      if (found) {
        found.autoAuditEnabled = Boolean(updated?.autoAuditEnabled ?? payload.autoAuditEnabled);
        found.autoAuditBugThreshold = Number(updated?.autoAuditBugThreshold ?? payload.autoAuditBugThreshold);
        found.autoDispatchBugsEnabled = Boolean(updated?.autoDispatchBugsEnabled ?? payload.autoDispatchBugsEnabled);
        found.autoDispatchIdleThreshold = Number(updated?.autoDispatchIdleThreshold ?? payload.autoDispatchIdleThreshold);
        found.autoDispatchCooldownSecs = Number(updated?.autoDispatchCooldownSecs ?? payload.autoDispatchCooldownSecs);
      }
      if (statusEl) {
        const isOn = activeMode === 'audit'
          ? Boolean(found?.autoAuditEnabled ?? payload.autoAuditEnabled)
          : (activeMode === 'dispatch'
            ? Boolean(found?.autoDispatchBugsEnabled ?? payload.autoDispatchBugsEnabled)
            : (payload.autoAuditEnabled || payload.autoDispatchBugsEnabled));
        statusEl.textContent = isOn ? '已保存 · 正在评估…' : '已保存 · 已关闭';
      }
      window.setTimeout(() => {
        delete targetContentEl.dataset.lastBugsSig;
        void openPanel('bugs', taskId, els);
      }, 600);
    } catch (err) {
      if (statusEl) statusEl.textContent = `保存失败：${err?.message || 'error'}`;
    }
  };
  for (const input of [auditCb, auditNum, dispCb, dispNum, dispCooldownNum]) {
    input?.addEventListener('change', saveAutomation);
  }
}

async function renderDocPanel({ taskId, els: { sidePanelEl, debugPaneEl, panelTitleEl, panelContentEl } }) {
  const incoming = (taskId && typeof taskId === 'object')
    ? taskId
    : (typeof taskId === 'string' && taskId.trim() ? { path: taskId.trim(), cwd: '' } : null);
  const docPath = String(incoming?.path || state.activeDocPreview?.path || '').trim();
  const fallbackCwd = String(findCurrentSelection()?.proj?.cwd || '').trim();
  const docCwd = String(incoming?.cwd || state.activeDocPreview?.cwd || fallbackCwd).trim();
  if (docPath && !incoming?.forceSidePanel) {
    const docKind = classifyDeliverableFileKind(docPath);
    if (docKind === 'html') {
      await handleHtmlDeliverableActivation({ path: docPath, cwd: docCwd });
      return;
    }
    if (docKind === 'native') {
      await openFileViaPlatformDeepLink({ path: docPath, cwd: docCwd, reveal: false });
      return;
    }
  }
  sidePanelEl.classList.remove('hidden');
  debugPaneEl?.classList.add('hidden');
  if (!docPath) {
    panelTitleEl.textContent = '预览 · 文件';
    panelContentEl.innerHTML = '<div class="task-error">未指定文档路径</div>';
    return;
  }
  const docReq = { path: docPath, cwd: docCwd };
  state.activeDocPreview = docReq;
  const { hlStart, hlEnd, panelTitle } = UiPanelOpenTransitionChip.parseDocRange(docPath);
  panelTitleEl.textContent = panelTitle;
  panelContentEl.innerHTML = '<div class="muted">正在读取文件...</div>';
  const docGuard = captureNavGuard(state);
  try {
    const res = await apiClient.readFile(docPath, docCwd);
    if (res?.aborted || !isNavGuardCurrent(state, docGuard) || state.activeDocPreview !== docReq) return;
    if (!res?.ok) {
      panelContentEl.innerHTML = `<div class="task-error">${esc(res?.error || '无法读取文件')}</div>`;
      return;
    }
    const rawContent = String(res.content || '');
    const bodyContent = res.isMarkdown
      ? `<div class="doc-preview-body md-body">${renderMarkdown(rawContent)}</div>`
      : `<div class="doc-preview-code-lines">${rawContent.split('\n').map((line, i) => {
          const ln = i + 1;
          const isHl = hlStart != null && ln >= hlStart && ln <= (hlEnd ?? hlStart);
          return `<div class="doc-code-line${isHl ? ' is-highlight' : ''}" data-doc-line="${ln}"><span class="doc-code-ln">${ln}</span><span class="doc-code-txt">${esc(line)}</span></div>`;
        }).join('')}</div>`;
    panelContentEl.innerHTML = `
      <div class="doc-preview-toolbar">
        <span class="doc-preview-path" title="${esc(res.path || docPath)}">${esc(res.path || docPath)}</span>
        <button type="button" class="subtle-btn" data-copy-doc-preview="true">复制</button>
        <button type="button" class="subtle-btn" data-system-open-doc="${esc(res.path || docPath)}" data-doc-cwd="${esc(docCwd)}">用系统打开</button>
      </div>
      <textarea class="doc-preview-copy-source" hidden readonly aria-hidden="true">${esc(rawContent)}</textarea>
      ${res.truncated ? '<div class="muted" style="font-size:11.5px;margin-bottom:8px;">文件超过 512 KB，仅预览前 512 KB</div>' : ''}
      ${bodyContent}
    `;
  } catch (err) {
    panelContentEl.innerHTML = `<div class="task-error">读取文件失败：${esc(err?.message || String(err))}</div>`;
  }
}

async function renderCallchainPanel({ targetTaskId, isPanelCurrent, els: { panelTitleEl, panelContentEl } }) {
  panelTitleEl.textContent = '任务调用链（上下游导航）';
  if (!targetTaskId) { panelContentEl.innerHTML = '<div class="msg system">未选择任务</div>'; return; }
  const pool = new Map();
  for (const item of (Array.isArray(state.allTasks) ? state.allTasks : [])) pool.set(item.taskId, item);
  for (const item of (Array.isArray(state.tasks) ? state.tasks : [])) pool.set(item.taskId, item);
  if (!pool.has(targetTaskId)) {
    const fetched = await apiClient.getTask(targetTaskId).catch(() => null);
    if (fetched?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
    if (fetched?.task) pool.set(fetched.task.taskId, fetched.task);
  }
  const graphPlan = UiProjectCenterDataChip.evaluateCallchain({ targetTaskId, poolMap: pool });
  if (!graphPlan.found) { panelContentEl.innerHTML = `<div class="msg system">未找到任务 ${esc(targetTaskId)}</div>`; return; }
  const { cur, allList, ancestors, upDeps, downDeps, childrenByParent, rootOriginAgent } = graphPlan;
  const directChildren = (pid) => childrenByParent.get(pid) || [];
  const renderArrow = (label = '') => `<div class="flow-arrow"><span class="flow-arrow-line"></span><span class="flow-arrow-head">▼</span>${label ? `<span class="flow-arrow-label">${esc(label)}</span>` : ''}</div>`;

  const renderFlowBox = (tk, { isCurrent = false, tag = '' } = {}) => {
    const role = tk.subagentRole || formatOwnerLabel(tk.currentOwner || tk.agentKey || '');
    const childCnt = directChildren(tk.taskId).length;
    const ckptCnt = Array.isArray(tk.checkpoints) ? tk.checkpoints.length : (tk.checkpoint ? 1 : 0);
    const isNodeLive = isTaskActiveRun(tk);
    const nodeLastAct = isNodeLive ? renderLastActivitySpanHtml(tk, allList, { prefix: '最近执行 ', compact: true }) : '';
    const nodeStallBadge = isNodeLive ? renderStallBadgeHtml(tk, allList) : '';
    const nodeStallBanner = isNodeLive ? renderStallDiagnosisBannerHtml(tk, allList, { compact: true }) : '';
    return `<div class="flow-box ${resolveTaskCardStatusClass(tk)}${isCurrent ? ' current' : ''}${nodeStallBadge ? ' is-stall-suspected' : ''}">
      <div class="flow-box-head">
        <span class="flow-box-tags">${tag ? `<span class="board-count-pill">${esc(tag)}</span>` : ''}<span class="board-role-pill">${esc(role)}</span>${nodeStallBadge}</span>
        <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">${nodeLastAct}${formatTaskTrackingBadge(tk)}</span>
      </div>
      <div class="flow-box-title" title="${esc(tk.title || tk.taskId)}">${esc(tk.title || tk.taskId)}</div>
      <div class="flow-box-meta"><span><code>${esc(tk.taskId)}</code></span><span>子任务 ${childCnt} · Checkpoints ${ckptCnt}</span></div>
      ${nodeStallBanner}
      <div class="flow-box-actions">
        <button type="button" class="subtle-btn" data-jump-callchain-task="${esc(tk.taskId)}">${isCurrent ? '定位会话' : '进入会话 →'}</button>
        ${!isCurrent ? `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(tk.taskId)}">设为中心</button>` : ''}
      </div>
    </div>`;
  };

  const renderDownBranch = (pid, depth = 0, seen = new Set([cur.taskId])) => {
    const kids = directChildren(pid).filter((k) => !seen.has(k.taskId));
    if (kids.length === 0) return '';
    return `${renderArrow(depth === 0 ? `派发子任务（${kids.length}）` : `下级派发（${kids.length}）`)}<div class="flow-branch-row">${kids.map((k) => {
      const nextSeen = new Set(seen);
      nextSeen.add(k.taskId);
      return `<div class="flow-branch-col">${renderFlowBox(k, { tag: '子任务' })}${renderDownBranch(k.taskId, depth + 1, nextSeen)}</div>`;
    }).join('')}</div>`;
  };

  const originBox = rootOriginAgent
    ? `<div class="flow-box origin"><div class="flow-box-head"><span class="flow-box-tags"><span class="board-role-pill">发起入口</span></span><button type="button" class="subtle-btn" data-jump-callchain-agent="${esc(rootOriginAgent)}">发起会话 →</button></div><div class="flow-box-title">${esc(formatOwnerLabel(rootOriginAgent))}</div></div>`
    : '';
  panelContentEl.innerHTML = `<div class="flow-diagram">
    ${originBox}
    ${ancestors.map((a) => `${renderArrow('派发')}${renderFlowBox(a, { tag: '上级任务' })}`).join('')}
    ${upDeps.length > 0 ? `<div class="flow-deps-group"><div class="flow-group-label">DAG 前置依赖（${upDeps.length}）</div><div class="flow-branch-row">${upDeps.map((d) => `<div class="flow-branch-col">${renderFlowBox(d, { tag: '前置' })}</div>`).join('')}</div>${renderArrow('依赖就绪')}</div>` : ''}
    ${(originBox || ancestors.length > 0) && upDeps.length === 0 ? renderArrow('执行流向') : ''}
    ${renderFlowBox(cur, { isCurrent: true, tag: '当前节点' })}
    ${renderDownBranch(cur.taskId)}
    ${downDeps.length > 0 ? `${renderArrow(`触发下游依赖（${downDeps.length}）`)}<div class="flow-branch-row">${downDeps.map((d) => `<div class="flow-branch-col">${renderFlowBox(d, { tag: 'DAG 下游' })}</div>`).join('')}</div>` : ''}
  </div>`;
}

async function renderTracePanel({ targetTaskId, isPanelCurrent, els: { sidePanelEl, panelTitleEl, panelContentEl } }) {
  stopTracePollLoop();
  panelTitleEl.textContent = '推理过程';
  if (!targetTaskId) { panelContentEl.innerHTML = '<div class="msg system">暂无任务轨迹</div>'; return; }
  if (sidePanelEl.classList.contains('hidden')) return;
  const [taskRes, journalRes] = await Promise.all([
    apiClient.getTask(targetTaskId).catch(() => null),
    apiClient.getTaskJournal(targetTaskId).catch(() => ({ entries: [] })),
  ]);
  if (taskRes?.aborted || journalRes?.aborted || (isPanelCurrent && !isPanelCurrent()) || sidePanelEl.classList.contains('hidden')) return;
  const task = taskRes?.task || (state.allTasks || []).find((t) => t.taskId === targetTaskId) || { taskId: targetTaskId, title: targetTaskId, status: 'running' };
  const entries = Array.isArray(journalRes?.entries) ? journalRes.entries : [];
  const { rowsHtml, metaText, metaHtml, liveModel, liveProv, streamState } = buildTaskJournalStreamView(task, entries, { readOnly: true });
  const isLive = streamState.isStreaming;
  panelTitleEl.textContent = task.title ? `${task.title}` : `推理过程 · ${targetTaskId}`;
  const actorBadge = task.title || formatOwnerLabel(task.currentOwner || task.agentKey || '');
  const modelLabel = liveModel
    ? `${liveProv && liveProv !== 'default' ? `${liveProv} / ` : ''}${liveModel}`
    : (task.modelOverride || task.providerId || '');
  const zoneSectionHtml = `<div class="${isLive ? 'live-timeline-card' : 'stable-timeline-card'}">
    <div class="live-zone-head"${isLive ? '' : ' style="opacity:0.85;"'}>
      ${streamState.showPulse ? '<span class="pulse-dot"></span>' : ''}
      <span>${esc(streamState.traceZoneLabel)}：${esc(actorBadge)}${modelLabel ? ` (${esc(modelLabel)})` : ''}</span>
    </div>
    ${renderTaskCardHtml(task, false, { expandLatestSummary: true, allowUserAction: false })}
  </div>`;
  const prevTop = panelContentEl.querySelector('.live-stream-list')?.scrollTop || 0;
  if (!state.liveStreamOpenFolds) state.liveStreamOpenFolds = new Set();
  const openFolds = state.liveStreamOpenFolds;
  panelContentEl.innerHTML = `
    <div class="trace-rich-shell" data-trace-task="${esc(targetTaskId)}" data-stream-state="${esc(streamState.key)}" style="display:flex;flex-direction:column;gap:10px;">
      ${zoneSectionHtml}
      <details class="task-live-stream" open>
        <summary class="live-stream-head">
          <span class="live-stream-title">${streamState.showPulse ? '<span class="pulse-dot"></span>' : ''}<span>${esc(streamState.traceTitle)}</span></span>
          <span class="muted live-stream-meta">${metaHtml || esc(metaText)}</span>
          <span class="live-stream-fold-hint" aria-hidden="true"></span>
        </summary>
        <div class="live-stream-list">${rowsHtml}</div>
      </details>
    </div>
  `;
  const newList = panelContentEl.querySelector('.live-stream-list');
  if (newList) {
    newList.querySelectorAll('details[data-fold-key]').forEach((det) => {
      const fk = det.getAttribute('data-fold-key');
      if (!fk) return;
      if (openFolds.has(fk) && !det.open) det.open = true;
      det.addEventListener('toggle', () => (det.open ? openFolds.add(fk) : openFolds.delete(fk)));
    });
    newList.scrollTop = prevTop;
  }
  if (!isLive) stopTracePollLoop();
}

async function renderContextPanel({ agent, targetTaskId, isPanelCurrent, els: { panelTitleEl, panelContentEl } }) {
  panelTitleEl.textContent = '上下文管理 · 请求与分层解析';
  if (!agent) { panelContentEl.innerHTML = '<div class="msg system">当前未选中 Agent</div>'; return; }
  const res = await apiClient.getAgentDebugContext(agent.key, targetTaskId);
  if (res?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
  const taskLayers = Array.isArray(res.taskLayers) ? res.taskLayers : [];
  const requests = Array.isArray(res.requests) ? res.requests : [];
  if (taskLayers.length === 0 && requests.length === 0) {
    panelContentEl.innerHTML = '<div class="msg system">当前会话暂无请求或任务上下文</div>';
    return;
  }
  const taskLayersHtml = taskLayers.map((l) => `<div class="ctx-layer"><div class="ctx-head"><strong>#${l.order} ${esc(l.layer)}</strong><span class="task-meta">${esc(l.role)} · ${l.bytes} B</span></div><div class="task-meta">${esc(l.summary)}</div><details><summary>展开下一层内容</summary><pre>${esc(l.content)}</pre></details></div>`).join('');
  const reqsHtml = requests.slice().reverse().map((r, idx) => {
    const d = r.data || {};
    const rLayers = Array.isArray(d.layers) ? d.layers : [];
    return `<details class="ctx-req-node"><summary>#${requests.length - idx} [${esc(d.phase || 'call')}] ${esc(d.model || '')} · ${rLayers.length} 层</summary><div class="ctx-req-body">${rLayers.map((l) => `<details class="sub-card"><summary>#${l.order} ${esc(l.layer)}（${esc(l.role)}）</summary><pre>${esc(l.content)}</pre></details>`).join('')}<details class="sub-card"><summary>模型响应结果</summary><pre>${esc(d.response || '')}</pre></details></div></details>`;
  }).join('');
  panelContentEl.innerHTML = `<div style="display:flex;justify-content:flex-end;"><button type="button" class="subtle-btn" id="collapse-all-ctx-btn">全部折叠</button></div>${taskLayersHtml}${reqsHtml}`;
  document.getElementById('collapse-all-ctx-btn')?.addEventListener('click', () => {
    for (const d of panelContentEl.querySelectorAll('details')) d.open = false;
  });
}

async function renderCheckpointsPanel({ agent, targetTaskId, isPanelCurrent, els: { panelTitleEl, panelContentEl } }) {
  panelTitleEl.textContent = 'Checkpoint 与失败记忆（三层管理）';
  const task = targetTaskId ? state.tasks.find((t) => t.taskId === targetTaskId) : null;
  panelContentEl.innerHTML = `
    <form class="ckpt-search-bar" id="panel-ckpt-search-form" style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:10px;">
      <input type="search" name="q" placeholder="搜索 Checkpoint 关键词..." class="approval-note-input" style="flex:1;min-width:140px;" />
      <input type="date" name="before" title="筛选某天之前" class="approval-note-input" style="width:130px;" />
      <select name="sort" class="approval-note-input" style="width:92px;"><option value="desc">最新优先</option><option value="asc">最早优先</option></select>
      <button type="submit" class="send-btn">搜索</button>
    </form>
    <div id="panel-ckpt-list"></div>
  `;
  const listEl = document.getElementById('panel-ckpt-list');
  const renderItems = (items, fails = []) => {
    if (!listEl) return;
    const failHtml = fails.map((f) => `<div class="sub-card"><strong>失败尝试记忆（${esc(f.reason)}）</strong><span>${esc(f.summary)}</span></div>`).join('');
    const nodes = items.map((c) => renderCheckpoint3LayerItem(c.taskId || targetTaskId || '', c, { openLevel2: false })).join('');
    listEl.innerHTML = (failHtml + nodes) || '<div class="msg system">暂无匹配 Checkpoint</div>';
  };
  if (task) {
    const allCkpts = (task.checkpoints?.length > 0 ? task.checkpoints : (task.checkpoint ? [task.checkpoint] : [])).map((c) => ({ ...c, taskId: task.taskId }));
    const activeCkpts = allCkpts.filter((c) => c.branchStatus !== 'abandoned' && c.outcome !== 'rollback');
    const abandonedCkpts = allCkpts
      .filter((c) => c.branchStatus === 'abandoned' || c.outcome === 'rollback')
      .map((c) => ({
        checkpointId: c.checkpointId,
        reason: c.abandonedReason || c.detail || '分支回退',
        summary: c.abandonedLesson || c.summary || '',
      }));
    const fails = abandonedCkpts.length > 0 ? abandonedCkpts : (task.failedAttempts || []);
    renderItems([...activeCkpts].reverse(), fails);
  } else {
    const res = await apiClient.searchCheckpoints({ sort: 'desc', ...(agent?.key ? { agentKey: agent.key } : {}) });
    if (res?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
    renderItems(Array.isArray(res.checkpoints) ? res.checkpoints : []);
  }
  const formEl = document.getElementById('panel-ckpt-search-form');
  formEl?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const fd = new FormData(formEl);
    const params = { sort: String(fd.get('sort') || 'desc'), ...(agent?.key ? { agentKey: agent.key } : {}) };
    const q = String(fd.get('q') || '').trim();
    const before = String(fd.get('before') || '').trim();
    if (q) params.q = q;
    if (before) params.before = before;
    const res = await apiClient.searchCheckpoints(params);
    if (res?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
    renderItems(Array.isArray(res.checkpoints) ? res.checkpoints : []);
  });
}

async function renderTicketsPanel({ agent, proj, taskId, isPanelCurrent, targetTitleEl, targetContentEl, els }) {
  targetTitleEl.textContent = `Ticket 调用链与协作账本 · ${agent.name}`;
  const projId = state.projId;
  const reqObj = taskId && typeof taskId === 'object' ? taskId : {};
  const isLoadMore = Boolean(reqObj.appendTickets);
  const prePlan = UiTicketsLedgerChip.evaluate({
    isLoadMore,
    activeNodeId: state.activeNodeId,
    agentKey: agent.key,
    prevSlice: targetContentEl._ticketsSlice,
    hasFetchedAgentState: false,
  });
  const agentState = await apiClient.getAgentState(agent.key, {
    completedLimit: 0,
    includeInbox: false,
    includeTickets: true,
    ticketsLimit: prePlan.pageLimit,
    ticketsOffset: prePlan.reqOffset,
  });
  if (agentState?.aborted || (isPanelCurrent && !isPanelCurrent()) || state.activePanel !== 'tickets') return;

  const tktPlan = UiTicketsLedgerChip.evaluate({
    isLoadMore,
    activeNodeId: state.activeNodeId,
    agentKey: agent.key,
    projId,
    scopeType: state.scopeType,
    prevSlice: targetContentEl._ticketsSlice,
    hasFetchedAgentState: true,
    incomingTickets: agentState?.tickets,
    closedTicketsTotal: agentState?.closedTicketsTotal,
    ticketsHasMore: agentState?.ticketsHasMore,
    ticketsTotal: agentState?.ticketsTotal,
    allTasks: state.allTasks,
    ticketStatusFilter: targetContentEl.dataset.ticketStatusFilter || 'all',
  });
  const {
    slice,
    ticketStatusFilter,
    counts: { active: activeTicketCnt, done: doneTicketCnt, failed: failedTicketCnt, totalTicketCount },
    structuredTickets,
    filteredStructuredTickets,
    unlinkedTicketTasks,
    liveTaskByTicketId,
    resolveKindLabel,
    resolveVerdictBadge,
  } = tktPlan;
  targetContentEl._ticketsSlice = slice;

  const structuredHtml = filteredStructuredTickets.map((tk) => {
    const [stText, stCls] = resolveTicketStatusBadge(tk);
    const fromLabel = formatOwnerLabel(tk.fromAgentKey || tk.createdBy || 'user');
    const toLabel = formatOwnerLabel(tk.assigneeAgentKey || agent.key || '');
    const timeLabel = formatTimelineTime(tk.updatedAt || tk.createdAt);
    const linkedTaskId = tk.linkedTaskId || tk.taskId || '';
    const linkedTask = linkedTaskId ? (state.allTasks || []).find((t) => t.taskId === linkedTaskId) : liveTaskByTicketId.get(tk.ticketId);
    const resolution = String(tk.resolution || tk.summary || '').trim();
    const kindText = resolveKindLabel(tk.kind);
    const bugIds = Array.isArray(tk.bugIds) ? tk.bugIds.filter(Boolean) : [];
    const reviewReceipts = Array.isArray(tk.reviewReceipts) ? tk.reviewReceipts : [];
    const metaBadgesHtml = (kindText || bugIds.length > 0)
      ? `<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:6px;align-items:center;">${kindText ? `<span class="timeline-time-pill" style="background:rgba(148,163,184,0.14);color:var(--text);">${esc(kindText)}</span>` : ''}${bugIds.map((bid) => `<span class="timeline-time-pill" style="background:rgba(56,189,248,0.14);border:1px solid rgba(56,189,248,0.35);color:#7dd3fc;">${esc(bid)}</span>`).join('')}</div>`
      : '';
    const reviewReceiptsHtml = reviewReceipts.length > 0
      ? `<div style="margin-top:8px;padding:8px 10px;border-radius:8px;background:rgba(15,23,42,0.45);border:1px solid rgba(148,163,184,0.22);display:flex;flex-direction:column;gap:8px;">
          <div style="font-size:11.5px;color:var(--muted);">独立 Review 留痕（共 ${reviewReceipts.length} 条 · 内核签发）</div>
          ${reviewReceipts.map((rec) => {
            const { label: vText, style: vStyle } = resolveVerdictBadge(rec.verdict);
            const reviewTicketLabel = rec.reviewTicketId || rec.reviewerTaskId || '';
            const modelLabel = [rec.reviewerProvider, rec.reviewerModel].filter(Boolean).join(' / ');
            const recTime = formatTimelineTime(rec.issuedAt);
            const recSummary = String(rec.summary || '').trim();
            const recReport = String(rec.reportPath || '').trim();
            return `<div style="padding:7px 9px;border-radius:6px;background:rgba(30,41,59,0.5);border:1px solid rgba(148,163,184,0.16);font-size:12px;">
              <div style="display:flex;flex-wrap:wrap;align-items:center;gap:6px;justify-content:space-between;">
                <span style="display:inline-flex;flex-wrap:wrap;align-items:center;gap:6px;">
                  <span style="padding:1px 7px;border-radius:999px;font-size:11px;${vStyle}">${esc(vText)}</span>
                  ${reviewTicketLabel ? `<span class="timeline-time-pill">Review 单：${esc(reviewTicketLabel)}</span>` : ''}
                  ${modelLabel ? `<span class="muted" style="font-size:11px;">${esc(modelLabel)}</span>` : ''}
                </span>
                ${recTime ? `<span class="muted" style="font-size:11px;">${esc(recTime)}</span>` : ''}
              </div>
              ${recSummary ? `<div style="margin-top:5px;white-space:pre-wrap;line-height:1.45;color:var(--text);">${esc(recSummary)}</div>` : ''}
              ${recReport ? `<div style="margin-top:6px;display:flex;align-items:center;gap:8px;flex-wrap:wrap;"><button type="button" class="subtle-btn" data-open-review-doc="${esc(recReport)}">查看独立 Review 报告 (.md)</button><span class="muted" style="font-size:11px;word-break:break-all;">${esc(recReport.split('/').pop() || recReport)}</span></div>` : ''}
            </div>`;
          }).join('')}
        </div>`
      : '';
    return `<div class="flow-ticket-card timeline-item ${resolveTicketCardClass(tk)}">
      <div class="flow-ticket-head">
        <strong title="${esc(tk.title || tk.ticketId)}">[${esc(tk.ticketId)}] ${esc(tk.title || '')}</strong>
        <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}<span class="track-badge ${stCls}">${esc(stText)}</span></span>
      </div>
      ${metaBadgesHtml}
      <div class="flow-ticket-chain"><span class="flow-mini-box origin">${esc(fromLabel)}</span><span class="flow-inline-arrow">──▶</span><span class="flow-mini-box current">${esc(toLabel)}</span></div>
      ${reviewReceiptsHtml}
      ${resolution ? `<details style="margin-top:6px;font-size:12px;"><summary style="cursor:pointer;color:var(--muted);">查看结案 / 处理摘要</summary><div style="white-space:pre-wrap;margin-top:4px;color:var(--text);line-height:1.5;">${esc(resolution)}</div></details>` : ''}
      <div class="flow-box-actions" style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
        ${linkedTask ? `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(linkedTask.taskId)}">查看框图调用链</button><button type="button" class="subtle-btn" data-jump-callchain-task="${esc(linkedTask.taskId)}">进入会话 →</button>` : ''}
        ${renderOpButtons(tk, [
          { op: 'triage', label: '分诊接单', cls: 'subtle-btn', attrs: `data-ticket-triage="${esc(tk.ticketId)}"` },
          { op: 'resolve', label: '标记解决', cls: 'subtle-btn', attrs: `data-ticket-resolve="${esc(tk.ticketId)}"`, showDisabled: !isTicketDone(tk) },
          { op: 'reject', label: '驳回关闭', cls: 'subtle-btn danger-btn', attrs: `data-ticket-reject="${esc(tk.ticketId)}"` },
          { op: 'audit', label: '深度审计', cls: 'subtle-btn', attrs: `data-ticket-audit="${esc(tk.ticketId)}"` },
        ])}
      </div>
    </div>`;
  }).join('');


  const extraTaskHtml = unlinkedTicketTasks.map((tk) => {
    const kids = (state.allTasks || []).filter((c) => c.parentTaskId === tk.taskId);
    const timeLabel = formatTimelineTime(tk.updatedAt || tk.createdAt);
    return `<div class="flow-ticket-card timeline-item ${resolveTaskCardStatusClass(tk)}">
      <div class="flow-ticket-head"><strong title="${esc(tk.title)}">${esc(tk.title)}</strong><span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}${formatTaskTrackingBadge(tk)}</span></div>
      <div class="flow-ticket-chain"><span class="flow-mini-box origin">${esc(formatOwnerLabel(tk.creatorId || 'user'))}</span><span class="flow-inline-arrow">──▶</span><span class="flow-mini-box current">${esc(formatOwnerLabel(tk.currentOwner || tk.agentKey || ''))}</span>${kids.length > 0 ? `<span class="flow-inline-arrow">──▶</span><span class="flow-mini-box">子任务 ${kids.length}</span>` : ''}</div>
      <div class="flow-box-actions"><button type="button" class="subtle-btn" data-open-callchain-task="${esc(tk.taskId)}">查看框图调用链</button><button type="button" class="subtle-btn" data-jump-callchain-task="${esc(tk.taskId)}">进入会话 →</button></div>
    </div>`;
  }).join('');


  const combinedHtml = `${extraTaskHtml}${structuredHtml}`;
  const loadMoreTicketsHtml = slice.ticketsHasMore
    ? `<div style="margin-top:8px;display:flex;justify-content:center;"><button type="button" class="subtle-btn" data-ticket-load-more="1">加载更多历史 Ticket（已加载 ${slice.closedLoaded} / 共 ${slice.closedTicketsTotal} 条已关闭）</button></div>`
    : '';
  const filterButtonsHtml = [
    ['all', `全部 (${structuredTickets.length})`],
    ['active', `进行中 (${activeTicketCnt})`],
    ['done', `已完成 (${doneTicketCnt})`],
    ['failed', `失败/受阻 (${failedTicketCnt})`],
  ].map(([k, lbl]) => `<button type="button" class="dash-seg-btn${ticketStatusFilter === k ? ' is-active' : ''}" data-ticket-status-filter="${k}">${lbl}</button>`).join('');
  const ticketFilterBarHtml = `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;margin:6px 0;">
    <span class="debug-section-title" style="margin:0;">结构化 Ticket 协作单（共 ${totalTicketCount} 条${structuredTickets.length < Number(agentState?.ticketsTotal || 0) ? ` · 已加载 ${structuredTickets.length}` : ''}）</span>
    <span class="dash-seg-toggle" role="tablist" aria-label="Ticket 状态筛选">${filterButtonsHtml}</span>
  </div>`;
  const kindOptionsHtml = Object.values(TICKET_KIND_FORM_META).map((row) => `<option value="${esc(row.kind)}">${esc(row.label)}</option>`).join('');
  const nextTicketsHtml = [
    `<div class="sub-card"><strong>当前寻址</strong><span class="agent-addr-pill">${esc(resolveAgentAddress(agent.key, state))}</span></div>`,
    `<form class="sub-card" id="panel-ticket-form" style="display:flex;flex-direction:column;gap:8px;">
      <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
        <select id="panel-ticket-kind" class="bug-select" aria-label="工单分类">${kindOptionsHtml}</select>
        <input type="text" id="panel-ticket-title" placeholder="工单标题..." style="flex:1;min-width:180px;" required />
        <input type="text" id="panel-ticket-bug-ids" placeholder="关联 Bug/Feature 单号（逗号分隔，工程类必填）" style="min-width:220px;" />
      </div>
      <div style="display:flex;gap:8px;align-items:center;">
        <input type="text" id="panel-ticket-desc" placeholder="补充说明 / 验收约束（可选）" style="flex:1;" />
        <button type="submit" class="send-btn">表单建单</button>
      </div>
      <div id="panel-ticket-form-error" class="muted" style="font-size:11.5px;color:#fca5a5;display:none;"></div>
    </form>`,
    totalTicketCount > 0
      ? `${ticketFilterBarHtml}${combinedHtml ? `<div class="timeline-list">${combinedHtml}</div>${loadMoreTicketsHtml}` : '<div class="muted" style="font-size:12px;">当前筛选下暂无 Ticket</div>'}`
      : '<div class="muted" style="font-size:12px;">当前作用域暂无结构化 Ticket 协作单</div>',
  ].join('');

  if (targetContentEl.dataset.lastTicketsHtml === nextTicketsHtml) return;
  if (deferIfEditing(targetContentEl, () => { void openPanel('tickets', taskId, els); })) return;
  targetContentEl.dataset.lastTicketsHtml = nextTicketsHtml;
  withPreservedScroll(targetContentEl, () => { targetContentEl.innerHTML = nextTicketsHtml; });

  const refreshTickets = async () => { delete targetContentEl.dataset.lastTicketsHtml; await openPanel('tickets', taskId, els); };
  const runTicketBtnOp = async (btn, attr, errPrefix, apiCall) => {
    const tid = btn.getAttribute(attr);
    if (!tid) return;
    btn.disabled = true;
    try { await apiCall(tid); } catch (err) { window.alert(`${errPrefix}：${err?.message || err}`); }
    await refreshTickets();
  };

  bindClickActions(targetContentEl, [
    ['[data-ticket-status-filter]', (btn) => { targetContentEl.dataset.ticketStatusFilter = btn.getAttribute('data-ticket-status-filter') || 'all'; void refreshTickets(); }],
    ['[data-ticket-load-more]', (btn) => { btn.disabled = true; btn.textContent = '加载中…'; delete targetContentEl.dataset.lastTicketsHtml; void openPanel('tickets', { appendTickets: true }, els); }],
    ['[data-open-review-doc]', (btn) => { const p = btn.getAttribute('data-open-review-doc'); if (p) void openPanel('doc', { path: p, cwd: proj?.cwd || '' }, els); }],
    ['button[data-ticket-triage]', (btn) => runTicketBtnOp(btn, 'data-ticket-triage', '分诊失败', (tid) => apiClient.triageTicket(tid, '人工从 Ticket 账本确认分诊'))],
    ['button[data-ticket-resolve]', (btn) => {
      const note = window.prompt('请输入工单结案摘要（必填）：', '人工验收通过，确认结案');
      if (note?.trim()) void runTicketBtnOp(btn, 'data-ticket-resolve', '结案被状态机拦截', (tid) => apiClient.resolveTicket(tid, note.trim()));
    }],
    ['button[data-ticket-reject]', (btn) => {
      const reason = window.prompt('请输入驳回/关闭原因（必填）：', '人工从 Ticket 账本驳回关闭');
      if (reason?.trim()) void runTicketBtnOp(btn, 'data-ticket-reject', '驳回失败', (tid) => apiClient.rejectTicket(tid, reason.trim()));
    }],
    ['button[data-ticket-audit]', (btn) => { btn.textContent = '启动审计中...'; void runTicketBtnOp(btn, 'data-ticket-audit', '启动深度审计失败', (tid) => apiClient.auditTicket(tid)); }],
  ]);

  const kindSelectEl = document.getElementById('panel-ticket-kind');
  const bugIdsInputEl = document.getElementById('panel-ticket-bug-ids');
  const syncTicketFormRule = () => {
    const meta = resolveTicketKindFormMeta(kindSelectEl?.value);
    if (bugIdsInputEl) {
      bugIdsInputEl.required = Boolean(meta.requireBugIds);
      bugIdsInputEl.placeholder = meta.requireBugIds ? '必填：关联 Bug/Feature 单号（逗号分隔）' : '可选：关联 Bug/Feature 单号';
    }
  };
  kindSelectEl?.addEventListener('change', syncTicketFormRule);
  syncTicketFormRule();
  document.getElementById('panel-ticket-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const errEl = document.getElementById('panel-ticket-form-error');
    const titleVal = document.getElementById('panel-ticket-title')?.value?.trim() || '';
    const descVal = document.getElementById('panel-ticket-desc')?.value?.trim() || '';
    const bugIds = String(bugIdsInputEl?.value || '').split(/[,\s]+/).map((s) => s.trim()).filter(Boolean);
    if (!titleVal) return;
    try {
      if (errEl) { errEl.style.display = 'none'; errEl.textContent = ''; }
      await apiClient.addTicket(agent.key, { kind: kindSelectEl?.value || 'simple', title: titleVal, description: descVal || titleVal, bugIds });
      targetContentEl.dataset.lastTicketsHtml = '';
      await openPanel('tickets', taskId, els);
    } catch (err) {
      if (errEl) { errEl.textContent = err?.message || '建单失败'; errEl.style.display = 'block'; }
    }
  });
}

async function renderBugsPanel({ proj, taskId, isPanelCurrent, targetTitleEl, targetContentEl, els }) {
  const isGlobalScope = state.scopeType === 'global';
  const scopeProjId = isGlobalScope ? '' : (proj?.id || state.projId || '');
  targetTitleEl.textContent = `Bug / Feature 账本 · ${isGlobalScope ? '全局' : (proj?.name || '当前项目')}`;

  const qVal = targetContentEl.dataset.bugQuery || '';
  const kindFilter = targetContentEl.dataset.bugKindFilter || '';
  const statusFilter = targetContentEl.dataset.bugStatusFilter || 'open';
  const res = await apiClient.listBugs({ projectId: scopeProjId, q: qVal, kind: kindFilter, includeClosed: true });
  if (res?.aborted || (isPanelCurrent && !isPanelCurrent()) || state.activePanel !== 'bugs') return;
  const allLedgerBugs = Array.isArray(res.bugs) ? res.bugs : [];
  const autoDispatchStatusMap = (res && typeof res.autoDispatchStatus === 'object' && res.autoDispatchStatus) ? res.autoDispatchStatus : {};

  const renderLiveDispatchBadge = (pid, fallbackEnabled) => {
    const st = autoDispatchStatusMap[pid];
    if (!st?.enabled) {
      return `<span class="muted" data-proj-auto-status="${esc(pid)}" style="font-size:11.5px;margin-left:auto;">${fallbackEnabled ? '已开启' : '默认关闭'}</span>`;
    }
    const phase = String(st.phase || '');
    const nextMs = Number(st.nextEligibleAtMs || 0);
    const inProg = Number(st.inProgressCount || 0);
    const effTarget = Number(st.effectiveThreshold || st.configuredThreshold || 10);
    const c = resolveAutoDispatchPhaseMeta(phase);
    const countdownAttr = phase === 'cooldown' && nextMs > 0 ? String(nextMs) : '';
    return `<span data-proj-auto-status="${esc(pid)}" data-auto-dispatch-live="1" data-next-eligible-ms="${countdownAttr}" data-in-progress="${String(inProg)}" data-effective-target="${String(effTarget)}" style="font-size:11.5px;margin-left:auto;padding:2px 8px;border-radius:999px;background:${c.bg};border:1px solid ${c.border};color:${c.fg};font-variant-numeric:tabular-nums;white-space:nowrap;">${esc(String(st.label || '已开启'))}</span>`;
  };

  const ensureAutoDispatchCountdownTicker = () => {
    if (autoDispatchLoop.isRunning()) return;
    autoDispatchLoop.start(() => {
      if (state.activePanel !== 'bugs') { stopAutoDispatchCountdownLoop(); return; }
      const now = Date.now();
      document.querySelectorAll('[data-auto-dispatch-live="1"][data-next-eligible-ms]').forEach((el) => {
        const nextMs = Number(el.getAttribute('data-next-eligible-ms') || '0');
        if (!nextMs) return;
        const cd = UiBugsLedgerChip.formatCountdown({
          nextEligibleMs: nextMs,
          nowMs: now,
          inProgress: el.getAttribute('data-in-progress') || '0',
          effectiveTarget: el.getAttribute('data-effective-target') || '10',
        });
        el.textContent = cd.text;
        if (cd.expired) el.setAttribute('data-next-eligible-ms', '');
      });
    }, 1000);
  };

  const allProjectNodes = [
    ...(state.globalProjects || []),
    ...(state.workspaces || []).flatMap((w) => (w.projects || []).map((p) => ({ ...p, _displayName: p.name || w.name || p.id, _ref: p }))),
  ].map((p) => (p._ref ? p : { ...p, _displayName: p.name || p.id, _ref: p }));
  const automationTargets = isGlobalScope
    ? allProjectNodes.filter((p) => p.id !== 'global')
    : allProjectNodes.filter((p) => p.id === scopeProjId);

  const bugPlan = UiBugsLedgerChip.evaluate({
    allLedgerBugs,
    allTasks: state.allTasks,
    statusFilter,
    kindFilter,
    qVal,
    scopeProjId,
    autoDispatchStatusMap,
    automationTargets,
    selectedBugIds: state.selectedBugIds,
  });
  state.selectedBugIds = new Set(bugPlan.prunedSelectedBugIds);
  const {
    counts: { open: openCount, pending: pendingCount, closed: closedCount, bug: bugCount, feature: featCount },
    dispatchableBugs,
    topSelectCount: top5Count,
    items: bugItems,
    nextBugSig,
  } = bugPlan;

  const parsedDetail = parseBugAutomationDetailToken(
    targetContentEl.dataset.bugAutomationDetail,
    scopeProjId || automationTargets[0]?._ref?.id || '',
  );
  if (parsedDetail) {
    const detailMode = parsedDetail.mode;
    const detailItem = allProjectNodes.find((item) => item._ref.id === parsedDetail.projectId) || automationTargets[0];
    if (detailItem) {
      const p = detailItem._ref;
      const pid = p.id;
      const auditOn = Boolean(p.autoAuditEnabled);
      const auditTh = Number.isFinite(Number(p.autoAuditBugThreshold)) ? Number(p.autoAuditBugThreshold) : 2;
      const dispOn = Boolean(p.autoDispatchBugsEnabled);
      const dispTh = Number.isFinite(Number(p.autoDispatchIdleThreshold)) ? Number(p.autoDispatchIdleThreshold) : 10;
      const dispCooldownMin = Math.max(1, Math.min(60, Math.round((Number(p.autoDispatchCooldownSecs) || 300) / 60)));
      const isAuditDetail = detailMode !== 'dispatch';
      targetTitleEl.textContent = `${isAuditDetail ? '自动启动项目审计' : 'Bug 空闲自动开发'} · ${detailItem._displayName}`;
      targetContentEl.innerHTML = `
        <div class="sub-card" style="padding:12px 14px;display:flex;flex-direction:column;gap:12px;" data-bug-automation-detail-view="${esc(pid)}">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;padding-bottom:8px;border-bottom:1px solid rgba(148,163,184,0.18);">
            <button type="button" class="subtle-btn" data-bug-automation-back="1" style="font-size:12px;">← 返回 Bug 账本</button>
            <div style="display:flex;gap:6px;">
              <button type="button" class="subtle-btn ${isAuditDetail ? 'is-active' : ''}" data-open-automation-detail="audit:${esc(pid)}" style="font-size:12px;">自动启动项目审计</button>
              <button type="button" class="subtle-btn ${!isAuditDetail ? 'is-active' : ''}" data-open-automation-detail="dispatch:${esc(pid)}" style="font-size:12px;">Bug 空闲自动开发</button>
            </div>
          </div>
          <div style="display:flex;align-items:center;gap:12px;flex-wrap:wrap;padding:10px 12px;border-radius:8px;background:rgba(56,189,248,0.08);border:1px solid rgba(56,189,248,0.28);" data-bug-automation-row="${esc(pid)}">
            <strong style="color:#e2e8f0;font-size:13px;">当前项目：${esc(detailItem._displayName)}</strong>
            ${isAuditDetail ? `
              <label style="display:inline-flex;align-items:center;gap:6px;cursor:pointer;font-size:12.5px;"><input type="checkbox" data-proj-auto-audit="${esc(pid)}"${auditOn ? ' checked' : ''} /><span>开启自动启动项目审计</span></label>
              <label style="display:inline-flex;align-items:center;gap:6px;color:#cbd5e1;font-size:12.5px;"><span>活跃 Bug 阈值 ≤</span><input type="number" min="0" max="100" value="${esc(String(auditTh))}" data-proj-auto-audit-threshold="${esc(pid)}" style="width:60px;padding:3px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.35);background:rgba(15,23,42,0.75);color:#e2e8f0;font-size:12.5px;" /><span>时自动触发</span></label>
              <input type="checkbox" data-proj-auto-dispatch="${esc(pid)}"${dispOn ? ' checked' : ''} style="display:none;" />
              <input type="number" value="${esc(String(dispTh))}" data-proj-auto-dispatch-threshold="${esc(pid)}" style="display:none;" />
              <input type="number" value="${esc(String(dispCooldownMin))}" data-proj-auto-dispatch-cooldown="${esc(pid)}" style="display:none;" />
            ` : `
              <label style="display:inline-flex;align-items:center;gap:6px;cursor:pointer;font-size:12.5px;"><input type="checkbox" data-proj-auto-dispatch="${esc(pid)}"${dispOn ? ' checked' : ''} /><span>开启 Bug 自动补齐派发</span></label>
              <label style="display:inline-flex;align-items:center;gap:6px;color:#cbd5e1;font-size:12.5px;"><span>处理中 Bug &lt;</span><input type="number" min="1" max="50" value="${esc(String(dispTh))}" data-proj-auto-dispatch-threshold="${esc(pid)}" style="width:60px;padding:3px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.35);background:rgba(15,23,42,0.75);color:#e2e8f0;font-size:12.5px;" /><span>条时自动补齐</span></label>
              <label style="display:inline-flex;align-items:center;gap:6px;color:#cbd5e1;font-size:12.5px;"><span>冷却间隔</span><input type="number" min="1" max="60" value="${esc(String(dispCooldownMin))}" data-proj-auto-dispatch-cooldown="${esc(pid)}" style="width:56px;padding:3px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.35);background:rgba(15,23,42,0.75);color:#e2e8f0;font-size:12.5px;" /><span>分钟</span></label>
              <input type="checkbox" data-proj-auto-audit="${esc(pid)}"${auditOn ? ' checked' : ''} style="display:none;" />
              <input type="number" value="${esc(String(auditTh))}" data-proj-auto-audit-threshold="${esc(pid)}" style="display:none;" />
            `}
            ${isAuditDetail ? `<span class="muted" data-proj-auto-status="${esc(pid)}" style="font-size:11.5px;margin-left:auto;">${auditOn ? '已开启' : '默认关闭'}</span>` : renderLiveDispatchBadge(pid, dispOn)}
          </div>
          ${renderAutomationGuideHtml(isAuditDetail ? 'audit' : 'dispatch')}
        </div>
      `;
      delete targetContentEl.dataset.lastBugsSig;
      bindClickActions(targetContentEl, [
        ['[data-bug-automation-back]', () => { delete targetContentEl.dataset.bugAutomationDetail; delete targetContentEl.dataset.lastBugsSig; void openPanel('bugs', taskId, els); }],
        ['[data-open-automation-detail]', (btn) => { targetContentEl.dataset.bugAutomationDetail = btn.getAttribute('data-open-automation-detail') || ''; void openPanel('bugs', taskId, els); }],
      ]);
      bindAutomationRowControls(targetContentEl.querySelector('[data-bug-automation-row]'), allProjectNodes, targetContentEl, taskId, els, isAuditDetail ? 'audit' : 'dispatch');
      ensureAutoDispatchCountdownTicker();
      return;
    }
  }

  const renderAutomationRow = (item) => {
    const p = item._ref;
    const pid = p.id;
    const auditOn = Boolean(p.autoAuditEnabled);
    const auditTh = Number.isFinite(Number(p.autoAuditBugThreshold)) ? Number(p.autoAuditBugThreshold) : 2;
    const dispOn = Boolean(p.autoDispatchBugsEnabled);
    const dispTh = Number.isFinite(Number(p.autoDispatchIdleThreshold)) ? Number(p.autoDispatchIdleThreshold) : 10;
    const dispCooldownMin = Math.max(1, Math.min(60, Math.round((Number(p.autoDispatchCooldownSecs) || 300) / 60)));
    return `<div style="display:flex;align-items:center;gap:10px;flex-wrap:wrap;padding:6px 0;border-top:1px solid rgba(148,163,184,0.14);font-size:12px;" data-bug-automation-row="${esc(pid)}">
      ${isGlobalScope ? `<strong style="min-width:120px;color:#e2e8f0;">${esc(item._displayName)}</strong>` : ''}
      <span style="display:inline-flex;align-items:center;gap:5px;"><input type="checkbox" data-proj-auto-audit="${esc(pid)}"${auditOn ? ' checked' : ''} style="cursor:pointer;" /><button type="button" class="subtle-btn" data-open-automation-detail="audit:${esc(pid)}" title="点击查看自动深度审计的触发规则、检查维度与产出说明" style="padding:1px 6px;font-size:12px;">自动启动项目审计 ›</button></span>
      <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;"><span>活跃 Bug ≤</span><input type="number" min="0" max="100" value="${esc(String(auditTh))}" data-proj-auto-audit-threshold="${esc(pid)}" style="width:52px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" /><span>时触发</span></label>
      <span style="color:rgba(148,163,184,0.35);">|</span>
      <span style="display:inline-flex;align-items:center;gap:5px;"><input type="checkbox" data-proj-auto-dispatch="${esc(pid)}"${dispOn ? ' checked' : ''} style="cursor:pointer;" /><button type="button" class="subtle-btn" data-open-automation-detail="dispatch:${esc(pid)}" title="点击查看 Bug 自动补齐派发的处理中阈值、冷却间隔与派发链路" style="padding:1px 6px;font-size:12px;">Bug 自动补齐派发 ›</button></span>
      <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;"><span>处理中 Bug &lt;</span><input type="number" min="1" max="50" value="${esc(String(dispTh))}" data-proj-auto-dispatch-threshold="${esc(pid)}" style="width:52px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" /><span>时补齐</span></label>
      <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;"><span>冷却</span><input type="number" min="1" max="60" value="${esc(String(dispCooldownMin))}" data-proj-auto-dispatch-cooldown="${esc(pid)}" style="width:48px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" /><span>分钟</span></label>
      ${renderLiveDispatchBadge(pid, auditOn || dispOn)}
    </div>`;
  };

  const automationPanelHtml = automationTargets.length > 0
    ? `<div class="sub-card" style="margin-bottom:8px;padding:8px 10px;" data-bug-automation-panel="1">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;"><strong style="font-size:12.5px;color:#93c5fd;">自动审计与 Bug 自动开发开关（按项目配置 · 默认关闭）</strong><span class="muted" style="font-size:11px;">修改即时保存</span></div>
        ${automationTargets.map(renderAutomationRow).join('')}
      </div>`
    : '';

  if (targetContentEl.querySelector('.bug-toolbar') && targetContentEl.dataset.lastBugsSig === nextBugSig) return;
  const prevBugScrollTop = targetContentEl.scrollTop || 0;

  const kindFilterBtnsHtml = [['', '全部类型'], ['bug', 'Bug'], ['feature', 'Feature']]
    .map(([v, lbl]) => `<button type="button" class="subtle-btn ${kindFilter === v ? 'is-active' : ''}" data-bug-filter-kind="${v}">${lbl}</button>`).join('');
  const statusFilterBtnsHtml = [
    ['open', `未关闭（${openCount}）`],
    ['pending', `仅 Open（${pendingCount}）`],
    ['all', `全部（${allLedgerBugs.length}）`],
    ['closed', `已关闭（${closedCount}）`],
  ].map(([v, lbl]) => `<button type="button" class="subtle-btn ${statusFilter === v ? 'is-active' : ''}" data-bug-filter-status="${v}">${lbl}</button>`).join('');

  const toolbarHtml = `
    ${automationPanelHtml}
    <div class="sub-card bug-toolbar">
      <div class="bug-summary-line">
        <span>共 <strong>${allLedgerBugs.length}</strong> 条 · 未关闭 <strong>${openCount}</strong> · 已关闭 ${closedCount} · Bug ${bugCount} · Feature ${featCount}</span>
        <div class="bug-filter-pills">${kindFilterBtnsHtml}</div>
      </div>
      <div class="bug-filter-pills" style="margin-top:6px;display:flex;align-items:center;gap:6px;flex-wrap:wrap;"><span class="task-meta">状态筛选：</span>${statusFilterBtnsHtml}</div>
      <form class="waiting-form" id="panel-bug-search-form" style="margin-top:6px;">
        <input type="text" id="panel-bug-search-input" value="${esc(qVal)}" placeholder="按关键词、ID 或文件路径查重（含已关闭历史）..." />
        <button type="submit" class="subtle-btn">查询</button>
      </form>
      <form class="bug-create-form" id="panel-bug-create-form">
        <select id="panel-bug-kind" class="bug-select"><option value="bug">Bug（缺陷/异常）</option><option value="feature">Feature（新需求）</option></select>
        <select id="panel-bug-severity" class="bug-select" title="重要程度优先级"><option value="p0">P0 · 紧急阻断</option><option value="p1">P1 · 重要缺陷</option><option value="p2" selected>P2 · 一般问题</option><option value="p3">P3 · 轻微优化</option></select>
        <input type="text" id="panel-bug-title" placeholder="标题..." required />
        <input type="text" id="panel-bug-desc" placeholder="描述或复现路径（可选）" />
        <button type="submit" class="send-btn">登记</button>
      </form>
    </div>
  `;

  const batchBarHtml = dispatchableBugs.length > 0
    ? `<div class="bug-batch-bar" style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;padding:8px 10px;margin-bottom:8px;border-radius:8px;background:var(--surface);border:1px solid var(--divider);">
        <div style="display:inline-flex;align-items:center;gap:8px;flex-wrap:wrap;">
          <label style="display:inline-flex;align-items:center;gap:6px;font-size:12px;cursor:pointer;color:var(--text);"><input type="checkbox" id="bug-select-all-chk" /><span>全选待派发（${dispatchableBugs.length} 项）</span></label>
          <button type="button" class="subtle-btn" id="bug-select-top5-btn" title="跳过处理中与已关闭项，按 P0→P1→P2→P3 自动选中前 ${top5Count} 项待派发 Bug">⚡ 选中前 ${top5Count} 项</button>
        </div>
        <div style="display:inline-flex;align-items:center;gap:8px;"><span class="task-meta" id="bug-selected-count">已选 0 项</span><button type="button" class="send-btn" id="bug-batch-dispatch-btn" disabled>批量派发处理</button></div>
      </div>`
    : '';

  const listHtml = bugItems.length === 0
    ? '<div class="msg system">当前范围暂无匹配的 Bug / Feature 记录。</div>'
    : `${batchBarHtml}<div class="bug-ledger-list">${bugItems.map(({ bug: b, isClosed, isInProgress, selectable, severity: sev, latestAudit, auditRunning, auditDone, auditSummary }) => {
        const selectChk = selectable
          ? `<input type="checkbox" class="bug-select-chk" data-bug-chk="${esc(b.bugId)}" aria-label="选择 ${esc(b.bugId)}" ${state.selectedBugIds.has(b.bugId) ? 'checked' : ''} style="margin-right:4px;cursor:pointer;" />`
          : '';
        const auditPanelHtml = auditRunning
          ? `<div class="muted" style="margin-top:6px;padding:7px 9px;border-radius:7px;border:1px solid rgba(56,189,248,0.35);background:rgba(56,189,248,0.08);font-size:11.5px;display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;"><span>🔍 深度审计进行中（Auditor 模型正在核查真实源码与效果）...</span><button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(latestAudit.taskId)}" data-agent-key="${esc(latestAudit.agentKey || '')}" data-proj-id="${esc(b.projectId || '')}">查看进度 →</button></div>`
          : (auditDone
            ? `<div style="margin-top:6px;padding:8px 10px;border-radius:7px;border:1px solid rgba(56,189,248,0.4);background:rgba(56,189,248,0.08);font-size:11.5px;">
                <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;flex-wrap:wrap;margin-bottom:4px;">
                  <strong style="color:#fcd34d;">🔍 深度审计报告</strong>
                  <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">
                    <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(latestAudit.taskId)}" data-agent-key="${esc(latestAudit.agentKey || '')}" data-proj-id="${esc(b.projectId || '')}">查看完整报告 →</button>
                    <button type="button" class="subtle-btn danger-btn" data-bug-audit-rework="${esc(latestAudit.taskId)}" data-bug-id="${esc(b.bugId)}" title="审计未通过时：重开该 Bug 并将深度审计报告直接发给项目交互 Agent 整改；审计通过则无需打回">打回交互 Agent 整改</button>
                  </span>
                </div>
                ${auditSummary ? `<div class="card-clamp-2" style="color:var(--text);" title="点击展开或收起全文">${esc(auditSummary)}</div>` : '<div class="muted">审计已完成，点击「查看完整报告」查看详情；如审计通过保持关闭即可。</div>'}
              </div>`
            : '');
        return `<article class="bug-ledger-card ${isClosed ? 'is-closed' : ''}">
          <div class="bug-card-head">
            <div class="bug-card-left">
              ${selectChk}
              <span class="bug-sev-pill is-${esc(sev)}">${esc(sev.toUpperCase())}</span>
              ${b.kind === 'feature' ? '<span class="bug-kind-pill is-feat">FEAT</span>' : '<span class="bug-kind-pill is-bug">BUG</span>'}
              <code class="bug-id-code">${esc(b.bugId)}</code>
              <span class="bug-status-pill is-${esc(b.status)}">${esc(resolveBugStatusLabel(b))}</span>
              ${b.reopenCount > 0 ? `<span class="bug-reopen-pill">重开 ${b.reopenCount} 次</span>` : ''}
              <strong class="bug-card-title">${esc(b.title)}</strong>
            </div>
            <div class="bug-card-actions" style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">
              ${renderOpButtons(b, [
                { op: 'dispatch_ticket', label: isInProgress ? '再次派发' : '派发处理', cls: isInProgress ? 'subtle-btn' : 'send-btn', attrs: `data-bug-dispatch="${esc(b.bugId)}"`, title: '派发给本项目交互 Agent，并分配独立隐式 Agent 执行修复' },
                { op: 'close', label: '关闭', cls: 'subtle-btn', attrs: `data-bug-close="${esc(b.bugId)}"` },
                { op: 'audit', label: auditRunning ? '深度审计中...' : (auditDone ? '重新深度审计' : '深度审计'), cls: 'subtle-btn', attrs: `data-bug-audit="${esc(b.bugId)}"`, disabled: auditRunning, title: '使用深度审计模型（Auditor）核查该已解决 Bug 的真实修复效果' },
                { op: 'reopen', label: '重新打开', cls: 'subtle-btn', attrs: `data-bug-reopen="${esc(b.bugId)}"` },
              ])}
            </div>
          </div>
          ${b.description && b.description !== b.title ? `<div class="bug-card-desc card-clamp-2" title="点击展开或收起全文">${esc(b.description)}</div>` : ''}
          ${b.resolution ? `<div class="bug-card-res card-clamp-2" title="点击展开或收起全文">结案说明：${esc(b.resolution)}</div>` : ''}
          ${Array.isArray(b.evidence) && b.evidence.length > 0 ? `<div class="bug-evidence-line card-clamp-2" title="点击展开或收起全文">最近记录：${esc(b.evidence[b.evidence.length - 1])}</div>` : ''}
          ${Array.isArray(b.linkedTicketIds) && b.linkedTicketIds.length > 0 ? `<div class="bug-ticket-links">关联 Ticket：${b.linkedTicketIds.map((tid) => `<span class="bug-tkt-chip">${esc(tid)}</span>`).join('')}</div>` : ''}
          ${auditPanelHtml}
        </article>`;
      }).join('')}</div>`;

  if (deferIfEditing(targetContentEl, () => { void openPanel('bugs', taskId, els); })) return;
  targetContentEl.innerHTML = toolbarHtml + listHtml;
  targetContentEl.dataset.lastBugsSig = nextBugSig;
  targetContentEl.scrollTop = prevBugScrollTop;

  const syncBatchSelectionUi = () => {
    const chks = Array.from(targetContentEl.querySelectorAll('input.bug-select-chk'));
    const selPlan = UiBugsLedgerChip.evaluateBatchSelection({
      checkboxEntries: chks.map((c) => ({ bugId: c.getAttribute('data-bug-chk') || '', checked: Boolean(c.checked) })),
      prevSelectedIds: Array.from(state.selectedBugIds || []),
    });
    state.selectedBugIds = new Set(selPlan.nextSelectedIds);
    const countEl = document.getElementById('bug-selected-count');
    const batchBtn = document.getElementById('bug-batch-dispatch-btn');
    const allChk = document.getElementById('bug-select-all-chk');
    if (countEl) countEl.textContent = selPlan.countText;
    if (batchBtn) {
      batchBtn.disabled = selPlan.batchButtonDisabled;
      batchBtn.textContent = selPlan.batchButtonText;
    }
    if (allChk) {
      allChk.checked = selPlan.selectAllChecked;
      allChk.indeterminate = selPlan.selectAllIndeterminate;
    }
    return [...selPlan.checkedIds];
  };
  syncBatchSelectionUi();

  document.getElementById('bug-select-all-chk')?.addEventListener('change', (ev) => {
    const checked = Boolean(ev.target?.checked);
    targetContentEl.querySelectorAll('input.bug-select-chk').forEach((c) => { c.checked = checked; });
    syncBatchSelectionUi();
  });
  document.getElementById('bug-select-top5-btn')?.addEventListener('click', () => {
    targetContentEl.querySelectorAll('input.bug-select-chk').forEach((c, idx) => { c.checked = idx < top5Count; });
    syncBatchSelectionUi();
  });
  targetContentEl.querySelectorAll('input.bug-select-chk').forEach((chk) => chk.addEventListener('change', syncBatchSelectionUi));

  document.getElementById('bug-batch-dispatch-btn')?.addEventListener('click', async () => {
    const ids = syncBatchSelectionUi();
    if (ids.length === 0) return;
    const batchBtn = document.getElementById('bug-batch-dispatch-btn');
    if (batchBtn) { batchBtn.disabled = true; batchBtn.textContent = `派发中（${ids.length} 项）...`; }
    try {
      const r = await apiClient.dispatchBugs(ids);
      for (const item of r.dispatched) state.selectedBugIds.delete(item.bugId);
      if (r.errorCount > 0) window.alert(`以下项目派发失败，已保留选择以便重试：${r.errors.map((e) => `${e.bugId}: ${e.error}`).join('\n')}`);
    } catch (err) {
      window.alert(`批量派发失败：${err?.message || err}`);
    }
    delete targetContentEl.dataset.lastBugsSig;
    await openPanel('bugs', taskId, els);
  });

  bindClickActions(targetContentEl, [
    ['button[data-bug-dispatch]', async (btn) => {
      const bid = btn.getAttribute('data-bug-dispatch');
      if (!bid) return;
      const orig = btn.textContent;
      btn.disabled = true;
      btn.textContent = '派发中...';
      try {
        const r = await apiClient.dispatchBugOp(bid);
        if (r && r.errorCount > 0 && r.dispatchedCount === 0) {
          window.alert(`派发失败：${r.errors?.[0]?.error || '派发失败'}`);
          btn.disabled = false;
          btn.textContent = orig;
          return;
        }
      } catch (err) {
        window.alert(`派发失败：${err?.message || err}`);
        btn.disabled = false;
        btn.textContent = orig;
        return;
      }
      await openPanel('bugs', taskId, els);
    }],
    ['button[data-bug-filter-kind]', (btn) => { targetContentEl.dataset.bugKindFilter = btn.getAttribute('data-bug-filter-kind') || ''; void openPanel('bugs', taskId, els); }],
    ['button[data-bug-filter-status]', (btn) => { targetContentEl.dataset.bugStatusFilter = btn.getAttribute('data-bug-filter-status') || 'open'; void openPanel('bugs', taskId, els); }],
    ['button[data-bug-audit]', async (btn) => {
      const bid = btn.getAttribute('data-bug-audit');
      if (!bid) return;
      btn.disabled = true;
      btn.textContent = '启动深度审计中...';
      try {
        const r = await apiClient.auditBug(bid);
        if ((r?.task?.snapshot || r?.task)?.taskId) {
          btn.textContent = '深度审计中...';
          await openPanel('bugs', taskId, els);
          return;
        }
      } catch {}
      btn.disabled = false;
      btn.textContent = '深度审计';
    }],
    ['button[data-bug-audit-rework]', async (btn) => {
      const auditTaskId = btn.getAttribute('data-bug-audit-rework');
      const bid = btn.getAttribute('data-bug-id');
      if (!auditTaskId) return;
      btn.disabled = true;
      btn.textContent = '打回交互 Agent 中...';
      try {
        if (bid) await apiClient.reopenBug(bid, `深度审计未通过（${auditTaskId}），已打回项目交互 Agent 整改`).catch(() => {});
        await apiClient.reworkFromAudit(auditTaskId, `来自 Bug ${bid || ''} 深度审计打回整改`);
        await openPanel('bugs', taskId, els);
      } catch {
        btn.disabled = false;
        btn.textContent = '打回交互 Agent 整改';
      }
    }],
    ['button[data-bug-reopen]', async (btn) => { const bid = btn.getAttribute('data-bug-reopen'); if (bid) { btn.disabled = true; await apiClient.reopenBug(bid, '人工从 Bug 账本重新打开'); await openPanel('bugs', taskId, els); } }],
    ['button[data-bug-close]', async (btn) => { const bid = btn.getAttribute('data-bug-close'); if (bid) { btn.disabled = true; await apiClient.updateBug(bid, { status: 'closed', resolution: '人工确认关闭' }); await openPanel('bugs', taskId, els); } }],
    ['[data-open-automation-detail]', (btn, ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      targetContentEl.dataset.bugAutomationDetail = btn.getAttribute('data-open-automation-detail') || '';
      delete targetContentEl.dataset.lastBugsSig;
      void openPanel('bugs', taskId, els);
    }],
  ]);

  document.getElementById('panel-bug-search-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    targetContentEl.dataset.bugQuery = document.getElementById('panel-bug-search-input')?.value.trim() || '';
    await openPanel('bugs', taskId, els);
  });
  document.getElementById('panel-bug-create-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const titleVal = document.getElementById('panel-bug-title')?.value.trim() || '';
    if (!titleVal) return;
    const descVal = document.getElementById('panel-bug-desc')?.value.trim() || '';
    await apiClient.createBug({
      projectId: scopeProjId || undefined,
      kind: document.getElementById('panel-bug-kind')?.value || 'bug',
      severity: document.getElementById('panel-bug-severity')?.value || 'p2',
      title: titleVal,
      description: descVal || titleVal,
      source: 'user',
    });
    await openPanel('bugs', taskId, els);
  });
  targetContentEl.querySelectorAll('[data-bug-automation-row]').forEach((row) => bindAutomationRowControls(row, allProjectNodes, targetContentEl, taskId, els));
  ensureAutoDispatchCountdownTicker();
}

async function renderInboxPanel({ agent, agentState, sessionHeader, taskId, targetTitleEl, targetContentEl, els }) {
  targetTitleEl.textContent = `收件箱与通讯投递 · ${agent.name}`;
  const { recipientAgents: allAgents, items } = UiProjectCenterDataChip.evaluateInbox({
    agentKey: agent.key,
    machine: resolveMachineName(state),
    globalProjects: state.globalProjects,
    workspaces: state.workspaces,
    rawInbox: agentState.inbox,
  });
  const inboxListHtml = items.length === 0
    ? '<div class="msg system">收件箱为空</div>'
    : `<div class="timeline-list">${items.map(({ subject, timeLabel, fromKey, rawBody }) => {
        const fromAddr = fromKey ? resolveAgentAddress(fromKey, state) : '';
        return `<div class="sub-card timeline-item inbox-msg-card"><div class="inbox-msg-head"><strong>${esc(subject)}</strong><span class="inbox-msg-meta">${fromAddr ? `<span class="board-role-pill">${esc(fromAddr)}</span>` : ''}${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}</span></div><div class="md-body inbox-msg-body card-clamp-2" title="点击展开或收起全文">${renderMarkdown(formatInboxBodyMarkdown(rawBody))}</div></div>`;
      }).join('')}</div>`;
  const nextInboxHtml = [
    sessionHeader,
    `<form class="sub-card" id="panel-comm-form"><strong>向其他 Agent 投递消息（寻址格式：machine.项目.名字）</strong><select id="comm-target" style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;">${allAgents.map((a) => `<option value="${esc(a.key)}">${esc(a.label)}</option>`).join('')}</select><input id="comm-body" type="text" placeholder="输入消息内容..." style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;" required /><button type="submit" class="send-btn">投递</button><div id="comm-feedback" class="task-meta"></div></form>`,
    `<div class="debug-section-title" style="margin-top:8px;">消息时间线（最新在上 → 历史在下 · ${items.length}）</div>`,
    inboxListHtml,
  ].join('');
  if (targetContentEl.dataset.renderedPanelKind === 'inbox' && targetContentEl.dataset.lastInboxHtml === nextInboxHtml) return;
  if (deferIfEditing(targetContentEl, () => { void openPanel('inbox', taskId, els); })) return;
  targetContentEl.dataset.renderedPanelKind = 'inbox';
  targetContentEl.dataset.lastInboxHtml = nextInboxHtml;
  targetContentEl.innerHTML = nextInboxHtml;
  document.getElementById('panel-comm-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const toAgentKey = document.getElementById('comm-target')?.value;
    const body = document.getElementById('comm-body')?.value?.trim();
    const fb = document.getElementById('comm-feedback');
    if (!toAgentKey || !body) return;
    try {
      await apiClient.sendComm(agent.key, toAgentKey, '控制台投递', body);
      await openPanel('inbox', taskId, els);
    } catch (err) {
      if (fb) fb.textContent = `权限拒绝：${err?.message || '未知错误'}`;
    }
  });
}

async function renderPatrolPanel({ agent, proj, sessionHeader, taskId, isPanelCurrent, targetTitleEl, targetContentEl, els }) {
  const patrolHeader = sessionHeader || `<div class="sub-card"><strong>当前寻址</strong><span class="agent-addr-pill">${esc(resolveAgentAddress(agent.key, state))}</span></div>`;
  const browserTz = (() => { try { return Intl.DateTimeFormat().resolvedOptions().timeZone || 'Asia/Shanghai'; } catch { return 'Asia/Shanghai'; } })();
  const { projectId, defaultDeliverTarget, tzChoices, deliverOptions } = UiProjectCenterDataChip.evaluatePatrol({
    proj,
    agent,
    globalProjects: state.globalProjects,
    workspaces: state.workspaces,
    browserTz,
  });
  targetTitleEl.textContent = `巡检任务 · ${proj?.name || agent.name}`;
  const patrolRes = await apiClient.listPatrolJobs(projectId).catch(() => ({ jobs: [] }));
  if (patrolRes?.aborted || (isPanelCurrent && !isPanelCurrent()) || state.activePanel !== 'patrol') return;
  const jobs = Array.isArray(patrolRes?.jobs) ? patrolRes.jobs : [];
  const fmtSchedule = formatPatrolScheduleLabel;
  const fmtTime = (iso) => { if (!iso) return '—'; try { return new Date(iso).toLocaleString(); } catch { return iso; } };
  const jobsHtml = jobs.length === 0
    ? '<div class="sub-card"><span class="muted">当前项目暂无定时巡检任务。点击上方「通过交互 Agent 对话创建」可由交互 Agent 按标准 4 段模板协助梳理目标、周期、软升级规则与自更新清单；或直接配置。</span></div>'
    : jobs.map((j) => {
        const isLive = Boolean(j.isLiveRunning);
        const stateText = j.runtimeLabel || (j.enabled ? '空闲待下次' : '已暂停');
        const stateColor = isLive
          ? '#4ade80'
          : (j.tone === 'danger' ? '#fca5a5' : (j.tone === 'warn' ? '#fcd34d' : (j.enabled ? '#6ee7b7' : 'var(--muted)')));
        const deltaText = j.lastDelta || j.checkState?.lastDelta || j.lastSummary || '';
        const openActions = Array.isArray(j.actionItems)
          ? j.actionItems.filter((a) => String(a?.status || '').toLowerCase() !== 'verified_closed')
          : [];
        const deltaLog = Array.isArray(j.deltaLog) ? j.deltaLog.slice(-4).reverse() : [];
        return `<div class="sub-card" style="display:flex;flex-direction:column;gap:6px;">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
            <strong>${esc(j.title)}</strong>
            <span style="display:inline-flex;gap:6px;align-items:center;">
              <span class="subtle-btn" style="font-size:10.5px;padding:1px 7px;color:${stateColor};">${isLive ? '<span class="pulse-dot"></span> ' : '● '}${esc(stateText)}</span>
              <span class="subtle-btn" style="font-size:10.5px;padding:1px 7px;color:var(--muted);">${j.enabled ? '调度启用' : '调度暂停'}</span>
            </span>
          </div>
          <div class="muted card-clamp-2" style="font-size:12px;" title="${esc(j.description || j.checkPrompt || '')}">${esc(j.description || j.checkPrompt || '')}</div>
          <div style="display:flex;flex-wrap:wrap;gap:10px;font-size:11.5px;color:var(--muted);">
            <span>周期：${esc(j.scheduleHuman || fmtSchedule(j.schedule))}</span>
            <span>升级至：<code>${esc(j.deliverToAgentKey)}</code></span>
            <span>下次触发：${esc(fmtTime(j.nextRunAt))}</span>
            <span>上次检查：${esc(fmtTime(j.lastRunAt))}</span>
            <span>上次变更：${esc(j.lastChangedAt ? fmtTime(j.lastChangedAt) : '暂无')}</span>
            <span>累计：${Number(j.runCount || 0)} 次</span>
          </div>
          ${deltaText ? `<div style="font-size:11.5px;color:var(--text);">最新增量：${esc(deltaText)}</div>` : ''}
          ${openActions.length > 0 ? `<div style="font-size:11.5px;color:#fcd34d;">待跟进 Action Item（${openActions.length}）：${esc(openActions[0].issueFound || '')}</div>` : ''}
          ${deltaLog.length > 0 ? `<details style="font-size:11px;color:var(--muted);"><summary>增量记录（最近 ${deltaLog.length} 次）</summary>${deltaLog.map((d) => `<div style="margin-top:3px;">${d.changed ? '[变更]' : '[无变化]'}${d.memoryWritten ? '[已写记忆]' : ''} ${esc(fmtTime(d.checkedAt))} · ${esc(d.deltaSummary || d.outcome || '')}</div>`).join('')}</details>` : ''}
          <details style="font-size:11px;">
            <summary class="muted">软性规则与技巧 Playbook（可编辑）</summary>
            <textarea class="ws-modal-input" rows="5" data-patrol-playbook-input="${esc(j.id)}" style="margin-top:6px;width:100%;box-sizing:border-box;font-size:11.5px;">${esc(j.playbookContent || '')}</textarea>
            <div style="display:flex;justify-content:flex-end;margin-top:4px;"><button type="button" class="subtle-btn" data-patrol-playbook-save="${esc(j.id)}">保存 Playbook</button></div>
          </details>
          <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:2px;">${renderOpButtons(j, [
            { op: 'trigger', label: '立即巡检', cls: 'subtle-btn', attrs: `data-patrol-trigger="${esc(j.id)}"`, showDisabled: true },
            { op: 'disable', label: '暂停', cls: 'subtle-btn', attrs: `data-patrol-toggle="${esc(j.id)}" data-enabled="1"` },
            { op: 'enable', label: '启用', cls: 'subtle-btn', attrs: `data-patrol-toggle="${esc(j.id)}" data-enabled="0"` },
            { op: 'delete', label: '删除', cls: 'subtle-btn', attrs: `data-patrol-delete="${esc(j.id)}" style="color:#f87171;"` },
          ])}</div>
        </div>`;
      }).join('');

  if (deferIfEditing(targetContentEl, () => { void openPanel('patrol', taskId, els); })) return;
  targetContentEl.innerHTML = [
    patrolHeader,
    '<div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:8px;"><button type="button" class="send-btn" id="patrol-chat-create-btn">通过交互 Agent 对话创建</button><button type="button" class="subtle-btn" id="patrol-form-toggle-btn">+ 直接配置巡检</button></div>',
    `<form id="patrol-create-form" class="sub-card hidden" style="display:flex;flex-direction:column;gap:8px;margin-bottom:10px;">
      <strong>新建定时巡检任务</strong>
      <input type="text" id="patrol-title" class="ws-modal-input" placeholder="巡检名称（如：每日接口健康与报错巡检）" required />
      <textarea id="patrol-check" class="ws-modal-input" rows="3" placeholder="具体巡检内容与异常判定标准（发现异常时将自动把问题投递给下方指定负责人）" required></textarea>
      <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
        <select id="patrol-kind" class="ws-modal-input" style="max-width:160px;"><option value="interval">按间隔触发</option><option value="daily">每日固定时间</option></select>
        <input type="number" id="patrol-interval-mins" class="ws-modal-input" value="60" min="1" max="43200" style="max-width:120px;" placeholder="间隔(分钟)" />
        <input type="time" id="patrol-time-of-day" class="ws-modal-input hidden" value="09:00" style="max-width:130px;" />
        <select id="patrol-tz" class="ws-modal-input" style="max-width:200px;">${tzChoices.map((tz) => `<option value="${esc(tz)}">${esc(tz)}</option>`).join('')}</select>
      </div>
      <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;"><span class="muted" style="font-size:12px;">发现问题投递给：</span><select id="patrol-deliver-to" class="ws-modal-input">${deliverOptions.map((o) => `<option value="${esc(o.key)}">${esc(o.label)}</option>`).join('')}</select></div>
      <div id="patrol-form-feedback" class="muted" style="font-size:11.5px;color:#f87171;"></div>
      <div style="display:flex;gap:8px;justify-content:flex-end;"><button type="button" class="subtle-btn" id="patrol-form-cancel-btn">取消</button><button type="submit" class="send-btn">创建并启用</button></div>
    </form>`,
    jobsHtml,
  ].join('');

  const formEl = document.getElementById('patrol-create-form');
  const kindEl = document.getElementById('patrol-kind');
  const intervalEl = document.getElementById('patrol-interval-mins');
  const todEl = document.getElementById('patrol-time-of-day');
  const syncScheduleInputs = () => {
    const isDaily = kindEl?.value === 'daily';
    intervalEl?.classList.toggle('hidden', isDaily);
    todEl?.classList.toggle('hidden', !isDaily);
  };
  kindEl?.addEventListener('change', syncScheduleInputs);
  document.getElementById('patrol-form-toggle-btn')?.addEventListener('click', () => { formEl?.classList.toggle('hidden'); syncScheduleInputs(); });
  document.getElementById('patrol-form-cancel-btn')?.addEventListener('click', () => formEl?.classList.add('hidden'));
  document.getElementById('patrol-chat-create-btn')?.addEventListener('click', () => {
    closePanel(els);
    if (els.chatInput) {
      els.chatInput.value = '请帮我创建一个定时巡检任务（先帮我梳理语义目标、确认周期与时区，默认发现问题投递给当前项目交互 Agent）：';
      els.chatInput.focus();
    }
  });
  formEl?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const fb = document.getElementById('patrol-form-feedback');
    const title = document.getElementById('patrol-title')?.value?.trim() || '';
    const checkPrompt = document.getElementById('patrol-check')?.value?.trim() || '';
    const scheduleKind = kindEl?.value || 'interval';
    try {
      await apiClient.createPatrolJob({
        projectId,
        title,
        description: checkPrompt,
        checkPrompt,
        scheduleKind,
        intervalMinutes: scheduleKind === 'interval' ? Number(intervalEl?.value || 60) : undefined,
        timeOfDay: scheduleKind === 'daily' ? (todEl?.value || '09:00') : undefined,
        timezone: document.getElementById('patrol-tz')?.value || browserTz,
        deliverToAgentKey: document.getElementById('patrol-deliver-to')?.value || defaultDeliverTarget,
        enabled: true,
      });
      await openPanel('patrol', taskId, els);
    } catch (err) {
      if (fb) fb.textContent = err?.message || '创建失败';
    }
  });
  bindClickActions(targetContentEl, [
    ['[data-patrol-trigger]', async (btn) => { btn.disabled = true; await apiClient.triggerPatrolJob(btn.getAttribute('data-patrol-trigger')).catch(() => null); await openPanel('patrol', taskId, els); }],
    ['[data-patrol-toggle]', async (btn) => { await apiClient.updatePatrolJob(btn.getAttribute('data-patrol-toggle'), { enabled: btn.getAttribute('data-enabled') !== '1' }).catch(() => null); await openPanel('patrol', taskId, els); }],
    ['[data-patrol-playbook-save]', async (btn) => {
      const jid = btn.getAttribute('data-patrol-playbook-save');
      const inputEl = targetContentEl.querySelector(`[data-patrol-playbook-input="${jid}"]`);
      const playbookContent = String(inputEl?.value || '').trim();
      if (!jid || !playbookContent) return;
      btn.disabled = true;
      await apiClient.updatePatrolJob(jid, { playbookContent }).catch(() => null);
      await openPanel('patrol', taskId, els);
    }],
    ['[data-patrol-delete]', async (btn) => { await apiClient.deletePatrolJob(btn.getAttribute('data-patrol-delete')).catch(() => null); await openPanel('patrol', taskId, els); }],
  ]);
}

async function renderCommPanel({ agent, agentState, sessionHeader, taskId, els }) {
  const { panelTitleEl, panelContentEl } = els;
  panelTitleEl.textContent = '通讯与权限边界';
  const paths = agentState.allowedPaths || [];
  const scopeDesc = isCeoRole(agent)
    ? 'CEO 全项目权限（新路径申请一次后持久化）'
    : `默认限制在当前 cwd（${agentState.project?.cwd || ''}），可追加授权路径`;
  if (deferIfEditing(panelContentEl, () => { void openPanel('comm', taskId, els); })) return;
  panelContentEl.innerHTML = [
    sessionHeader,
    `<div class="sub-card"><strong>报告渠道</strong><span>${esc(agent.reportChannel)}</span></div>`,
    `<div class="sub-card"><strong>允许工具</strong><span>${esc((agent.allowedTools || []).join(' · '))}</span></div>`,
    `<div class="sub-card"><strong>沙箱路径策略</strong><span>${esc(scopeDesc)}</span></div>`,
    '<form class="waiting-form" id="panel-path-form"><input type="text" placeholder="+ 添加授权路径（如 /Volumes/...）" required /><button type="submit" class="send-btn">+ 路径</button></form>',
    ...paths.map((p) => `<div class="sub-card"><span>${esc(p)}</span></div>`),
  ].join('');
  document.getElementById('panel-path-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const pathVal = ev.target.querySelector('input').value.trim();
    if (!pathVal) return;
    await apiClient.addAllowedPath(agent.key, pathVal);
    await openPanel('comm', taskId, els);
  });
}

function projectCenterCacheKey(projectId, section = 'all', rootTaskId = null, viewerAgentKey = '') {
  return buildProjectCenterCacheKey({
    activeNodeId: state.activeNodeId,
    projectId,
    section,
    rootTaskId,
    viewerAgentKey,
  });
}

async function fetchProjectCenterData({
  projectId,
  section = 'all',
  rootTaskId = null,
  viewerAgentKey = '',
  forceRefresh = false,
  historyLimit,
  historyOffset = 0,
  doneLimit,
  doneOffset = 0,
  deliverablesLimit,
}) {
  const pid = projectId || 'global';
  const cacheKeyProbe = projectCenterCacheKey(pid, section || 'all', rootTaskId, viewerAgentKey);
  const cached = state.projectCenterCache instanceof Map ? state.projectCenterCache.get(cacheKeyProbe) : null;
  const plan = UiProjectCenterDataChip.evaluate({
    activeNodeId: state.activeNodeId,
    projectId: pid,
    section,
    rootTaskId,
    viewerAgentKey,
    forceRefresh,
    isDirty: Boolean(state.dirtyProjectCenterIds instanceof Set && state.dirtyProjectCenterIds.has(pid)),
    cachedData: cached?.data || null,
    historyLimit,
    historyOffset,
    doneLimit,
    doneOffset,
    deliverablesLimit,
  });
  if (plan.serveFromCache) {
    return { center: cached.data, error: '', fromCache: true, unchanged: true };
  }
  try {
    const res = await apiClient.getProjectCenter(plan.projectId, plan.queryOpts);
    if (res?.aborted) return { center: cached?.data || null, error: '', aborted: true };
    if (res?.unchanged && cached?.data) {
      state.dirtyProjectCenterIds?.delete?.(plan.projectId);
      commitUiStateDelta(state, 'project_center_sync', {
        cacheKey: plan.cacheKey,
        entry: { data: cached.data, fetchedAt: Date.now() },
      });
      return { center: cached.data, error: '', fromCache: true, unchanged: true };
    }
    if (plan.commitCacheOnSuccess) {
      state.dirtyProjectCenterIds?.delete?.(plan.projectId);
      commitUiStateDelta(state, 'project_center_sync', {
        cacheKey: plan.cacheKey,
        entry: { data: res, fetchedAt: Date.now() },
      });
    }
    return { center: res, error: '', fromCache: false, unchanged: false };
  } catch (err) {
    return {
      center: cached?.data || null,
      error: err?.message || String(err),
      fromCache: Boolean(cached?.data),
      unchanged: false,
    };
  }
}

function invalidateProjectCenterCache(projectId = null) {
  if (!(state.projectCenterCache instanceof Map)) return;
  if (!projectId) {
    state.projectCenterCache.clear();
    return;
  }
  if (!(state.dirtyProjectCenterIds instanceof Set)) {
    state.dirtyProjectCenterIds = new Set();
  }
  state.dirtyProjectCenterIds.add(projectId);
  for (const k of Array.from(state.projectCenterCache.keys())) {
    if (k.includes(`::${projectId}::`)) state.projectCenterCache.delete(k);
  }
}

function buildProjectCenterCallbacks({ proj, agent, center, els }) {
  const projectId = center?.projectId || proj?.id || state.projId || 'global';
  const projectCwd = proj?.cwd || '';

  const openTaskDetail = (taskIdOrObj, opts = {}) => {
    const isObj = Boolean(taskIdOrObj && typeof taskIdOrObj === 'object');
    const tid = isObj ? (taskIdOrObj.taskId || taskIdOrObj.id || '') : String(taskIdOrObj || '');
    const taskObj = isObj
      ? taskIdOrObj
      : (opts && typeof opts === 'object' && (opts.taskId || opts.title || opts.status)
        ? opts
        : (opts?.task || null));
    if (!tid && !taskObj) return;
    void openPanel('task_detail', {
      taskId: tid || taskObj?.taskId || '',
      task: taskObj,
      center,
      focusTab: opts?.focusTab || opts?.initialTab || 'summary',
    }, els);
  };

  const switchTabZeroReload = (panelKind, extra = {}) => {
    applyUiNavTransition(state, 'switch_center_tab', {
      panelKind,
      ...(extra.rootTaskId !== undefined ? { rootTaskId: extra.rootTaskId } : {}),
      mobilePane: 'center',
    });
    void openPanel(panelKind, extra.taskArg ?? null, els);
  };

  const openScopedBoard = (rootTaskId = null) => {
    switchTabZeroReload('board', { rootTaskId: rootTaskId || null });
  };

  const openScopedGraph = (rootTaskId = null) => {
    switchTabZeroReload('graph', { rootTaskId: rootTaskId || null });
  };

  const onChangeScope = (rootTaskIdOrNull = null) => {
    state.projectCenterRootTaskId = rootTaskIdOrNull || null;
    const currentTab = state.activePanel === 'graph' ? 'graph' : 'board';
    switchTabZeroReload(currentTab, { rootTaskId: state.projectCenterRootTaskId });
  };

  const openDoc = (docPath, cwd = '') => {
    if (!docPath) return;
    void openPanel('doc', { path: docPath, cwd: cwd || projectCwd }, els);
  };

  const openAgentSession = (agentKey, taskId = null) => {
    const nextAgentKey = agentKey || agent?.key || state.agentKey;
    const nextTaskId = taskId || null;
    if (!nextAgentKey) return;
    document.getElementById('ha-standalone-task-detail-drawer')?.remove();
    els.sidePanelEl?.classList.add('hidden');
    applyUiNavTransition(state, nextTaskId ? 'enter_implicit_session' : 'drill_agent_session', {
      agentKey: nextAgentKey,
      projId: projectId,
      taskId: nextTaskId,
      keepRemoteNode: Boolean(state.activeNodeId),
      mobilePane: 'session',
    });
    const chatFeedEl = document.getElementById('chat-feed');
    if (chatFeedEl) delete chatFeedEl.dataset.lastHtml;
    window.dispatchEvent(new CustomEvent('ha:request-session-refresh', { detail: { agentKey: nextAgentKey, taskId: nextTaskId } }));
    syncSplitShellVisibility(els);
  };

  const openApprovalInbox = () => {
    document.querySelector('[data-open-approval-inbox]')?.click();
  };

  const refreshCenter = () => {
    invalidateProjectCenterCache(projectId);
    const active = state.activePanel || 'overview';
    if (MAIN_TAB_PANELS.has(active)) {
      void openPanel(active, { forceRefresh: true }, els);
    }
  };

  const closeDrawer = () => {
    els.sidePanelEl?.classList.add('hidden');
    syncSplitShellVisibility(els);
  };

  const onAuditDeadUpstream = async ({ projectId: reqProjId, taskIds = [], focus = '' } = {}) => {
    const pid = reqProjId || projectId;
    return runUiEffect('project.audit_dead_upstream', { projectId: pid, taskIds, focus }, {
      refreshAll: () => {
        refreshCenter();
        window.dispatchEvent(new CustomEvent('ha:request-session-refresh', {
          detail: { agentKey: state.agentKey, taskId: state.selectedTaskId },
        }));
      },
    });
  };

  const openProjectScope = (targetProjId, opts = {}) => {
    const scopePlan = UiProjectCenterDataChip.evaluateProjectScope({
      targetProjId,
      panelKind: opts?.panelKind || 'overview',
      explicitAgentOverride: opts?.agentKey || '',
      globalProjects: state.globalProjects,
      workspaces: state.workspaces,
    });
    if (!scopePlan.admitted) return;
    if (els.tabPanelContentEl) {
      for (const k of ['lastBoardHtml', 'lastOverviewHtml', 'lastMembersHtml', 'lastGraphHtml', 'renderedPanelKind', 'renderedScopeKey']) {
        delete els.tabPanelContentEl.dataset[k];
      }
    }
    applyUiNavTransition(state, 'select_project', scopePlan.navPayload);
    window.dispatchEvent(new CustomEvent('ha:request-session-refresh', { detail: { agentKey: state.agentKey, taskId: null } }));
    void openPanel(scopePlan.targetTab, { forceRefresh: true }, els);
  };

  return {
    // Primary #32 callback contract
    openTaskDetail,
    openScopedBoard,
    openScopedGraph,
    openProjectScope,
    openAgentSession,
    onChangeScope,
    onSelectLeader: onChangeScope,
    openPanel: (kind, arg) => switchTabZeroReload(kind, { taskArg: arg }),
    openDoc,
    openApprovalInbox,
    refreshCenter,
    closeDrawer,
    onAuditDeadUpstream,
    // #31 compatibility aliases
    onSelectTask: openTaskDetail,
    onOpenBoard: openScopedBoard,
    onOpenGraph: openScopedGraph,
    onOpenProject: openProjectScope,
    onScopeChange: onChangeScope,
    onOpenView: (tabId, opts) => switchTabZeroReload(tabId, { taskArg: opts, rootTaskId: opts?.rootTaskId }),
    onOpenDoc: openDoc,
    onEnterSession: (taskId, agentKey) => openAgentSession(agentKey, taskId),
    onClose: closeDrawer,
  };
}

async function renderTaskDetailPanel({ taskId, els }) {
  const { sidePanelEl, panelTitleEl, panelContentEl } = els;
  const req = taskId && typeof taskId === 'object' ? taskId : { taskId: String(taskId || '') };
  const targetTaskId = req.taskId || req.task?.taskId || '';
  const { agent, proj } = findCurrentSelection();
  sidePanelEl?.classList.remove('hidden');
  syncSplitShellVisibility(els);
  if (panelTitleEl) {
    panelTitleEl.textContent = req.task?.title ? `任务详情 · ${req.task.title}` : `任务详情 · ${targetTaskId}`;
  }
  const mod = await loadOptionalViewModule('../components/task-detail-drawer.js');
  const callbacks = buildProjectCenterCallbacks({ proj, agent, center: req.center || null, els });
  const taskObj = req.task
    || (state.allTasks || []).find((t) => t.taskId === targetTaskId)
    || (state.tasks || []).find((t) => t.taskId === targetTaskId)
    || null;
  if (typeof mod?.renderTaskDetailDrawer === 'function') {
    mod.renderTaskDetailDrawer(panelContentEl, {
      taskId: targetTaskId,
      task: taskObj,
      center: req.center || null,
      projectId: proj?.id || state.projId || 'global',
      cwd: proj?.cwd || '',
      focusTab: req.focusTab || 'summary',
      ...getMemberStatusSchemas(),
    }, callbacks);
    return;
  }
  if (typeof mod?.openTaskDetailDrawer === 'function') {
    mod.openTaskDetailDrawer(taskObj || targetTaskId, {
      center: req.center || null,
      allTasks: state.allTasks || [],
      initialTab: req.focusTab || 'summary',
      ...getMemberStatusSchemas(),
      ...callbacks,
    });
    return;
  }
  panelContentEl.innerHTML = `<div class="sub-card"><strong>${esc(taskObj?.title || targetTaskId || '任务详情')}</strong><div class="muted" style="margin-top:6px;">${esc(taskObj?.checkpoint?.summary || taskObj?.summary || '任务详情视图尚未加载')}</div></div>`;
}

async function renderOverviewPanel({ proj, agent, taskId, isPanelCurrent, targetTitleEl, targetContentEl, els }) {
  const projectId = proj?.id || state.projId || 'global';
  const projLabel = String(proj?.name || projectId).replace(/\s*项目$/, '');
  const forceRefresh = Boolean(taskId && typeof taskId === 'object' && taskId.forceRefresh);
  targetTitleEl.textContent = `Overview · ${projLabel}`;
  const cacheKey = projectCenterCacheKey(projectId, 'overview', null, agent?.key || '');
  const cached = state.projectCenterCache instanceof Map ? state.projectCenterCache.get(cacheKey) : null;
  const loadMoreHistoricalGoals = async () => {
    const curEntry = state.projectCenterCache instanceof Map ? state.projectCenterCache.get(cacheKey) : null;
    const curCenter = curEntry?.data || cached?.data;
    const curHist = Array.isArray(curCenter?.overview?.historicalGoals) ? curCenter.overview.historicalGoals : [];
    const nextRes = await fetchProjectCenterData({
      projectId,
      section: 'overview',
      rootTaskId: null,
      viewerAgentKey: agent?.key || '',
      historyLimit: 12,
      historyOffset: curHist.length,
      deliverablesLimit: 6,
      forceRefresh: true,
    });
    if (nextRes?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
    const mergedCenter = UiProjectCenterDataChip.mergeHistoricalGoals(curCenter, nextRes?.center);
    commitUiStateDelta(state, 'project_center_sync', {
      cacheKey,
      entry: { data: mergedCenter, fetchedAt: Date.now() },
    });
    delete targetContentEl.dataset.lastOverviewHtml;
    const cbs = buildProjectCenterCallbacks({ proj, agent, center: mergedCenter, els });
    renderProjectCenterOverview(targetContentEl, {
      center: mergedCenter,
      proj,
      loading: false,
      error: nextRes.error || '',
    }, { ...cbs, loadMoreHistoricalGoals });
  };

  if (cached?.data && targetContentEl.dataset.overviewProjId !== projectId) {
    const initialCallbacks = buildProjectCenterCallbacks({ proj, agent, center: cached.data, els });
    renderProjectCenterOverview(targetContentEl, {
      center: cached.data,
      proj,
      loading: false,
      error: '',
    }, { ...initialCallbacks, loadMoreHistoricalGoals });
  } else if (!cached?.data) {
    const initialCallbacks = buildProjectCenterCallbacks({ proj, agent, center: null, els });
    renderProjectCenterOverview(targetContentEl, {
      center: null,
      proj,
      loading: true,
      error: '',
    }, { ...initialCallbacks, loadMoreHistoricalGoals });
  }
  const res = await fetchProjectCenterData({
    projectId,
    section: 'overview',
    rootTaskId: null,
    viewerAgentKey: agent?.key || '',
    forceRefresh,
    historyLimit: 6,
    deliverablesLimit: 6,
  });
  if (res?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
  if (res?.unchanged && targetContentEl.dataset.overviewProjId === projectId && targetContentEl.dataset.lastOverviewHtml) {
    return;
  }
  const callbacks = buildProjectCenterCallbacks({ proj, agent, center: res.center, els });
  renderProjectCenterOverview(targetContentEl, {
    center: res.center,
    proj,
    loading: false,
    error: res.error || '',
  }, { ...callbacks, loadMoreHistoricalGoals });
}

async function renderMembersPanel({ proj, agent, taskId, isPanelCurrent, targetTitleEl, targetContentEl, els }) {
  const projectId = proj?.id || state.projId || 'global';
  const projLabel = String(proj?.name || projectId).replace(/\s*项目$/, '');
  const forceRefresh = Boolean(taskId && typeof taskId === 'object' && taskId.forceRefresh);
  targetTitleEl.textContent = `Members · ${projLabel}`;
  const [mod, res] = await Promise.all([
    loadOptionalViewModule('./members-view.js'),
    fetchProjectCenterData({
      projectId,
      section: 'members',
      rootTaskId: state.projectCenterRootTaskId || null,
      viewerAgentKey: agent?.key || '',
      forceRefresh,
    }),
  ]);
  if (res?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
  if (res?.unchanged && targetContentEl.dataset.lastMembersHtml && targetContentEl.dataset.renderedPanelKind === 'members') {
    return;
  }
  const callbacks = buildProjectCenterCallbacks({ proj, agent, center: res.center, els });
  if (typeof mod?.renderMembersView === 'function') {
    mod.renderMembersView(targetContentEl, {
      center: res.center,
      members: res.center?.members || null,
      projectId,
      projectName: res.center?.projectName || projLabel,
      rootTaskId: state.projectCenterRootTaskId || null,
      viewerAgentKey: agent?.key || '',
      ...getMemberStatusSchemas(),
      loading: false,
      error: res.error || '',
    }, callbacks);
    return;
  }
  targetContentEl.innerHTML = `<div class="pc-loading-box"><strong>Members 视图就绪中</strong><span>${esc(mod?.__loadError || '等待 Members 视图模块加载')}</span></div>`;
}

async function renderGraphPanel({ proj, agent, taskId, isPanelCurrent, targetTitleEl, targetContentEl, els }) {
  const projectId = proj?.id || state.projId || 'global';
  const projLabel = String(proj?.name || projectId).replace(/\s*项目$/, '');
  const forceRefresh = Boolean(taskId && typeof taskId === 'object' && taskId.forceRefresh);
  const rootTaskId = (taskId && typeof taskId === 'object' && taskId.rootTaskId !== undefined)
    ? (taskId.rootTaskId || null)
    : (state.projectCenterRootTaskId || null);
  state.projectCenterRootTaskId = rootTaskId;
  targetTitleEl.textContent = `Graph · ${projLabel}`;
  const [mod, res] = await Promise.all([
    loadOptionalViewModule('./graph-view.js'),
    fetchProjectCenterData({
      projectId,
      section: 'graph',
      rootTaskId,
      viewerAgentKey: agent?.key || '',
      forceRefresh,
    }),
  ]);
  if (res?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
  if (res?.unchanged && targetContentEl.dataset.lastGraphHtml && targetContentEl.dataset.renderedPanelKind === 'graph') {
    return;
  }
  const callbacks = buildProjectCenterCallbacks({ proj, agent, center: res.center, els });
  if (typeof mod?.renderGraphView === 'function') {
    mod.renderGraphView(targetContentEl, {
      center: res.center,
      graph: res.center?.graph || null,
      projectId,
      projectName: res.center?.projectName || projLabel,
      rootTaskId,
      ...getMemberStatusSchemas(),
      loading: false,
      error: res.error || '',
    }, callbacks);
    return;
  }
  targetContentEl.innerHTML = `<div class="pc-loading-box"><strong>Graph 视图就绪中</strong><span>${esc(mod?.__loadError || '等待 Graph 视图模块加载')}</span></div>`;
}

const INSPECTOR_PANEL_TABLE = {
  doc: { standaloneOverlay: true, render: renderDocPanel },
  task_detail: { standaloneOverlay: true, render: renderTaskDetailPanel },
  overview: { render: renderOverviewPanel },
  members: { render: renderMembersPanel },
  graph: { render: renderGraphPanel },
  browser: {
    render: async ({ isPanelCurrent, targetTitleEl, targetContentEl }) => {
      targetTitleEl.textContent = '浏览器串流与人工接管';
      if (!targetContentEl.querySelector('.browser-stream-shell')) {
        const mod = await loadOptionalViewModule('./browser-view.js');
        if (isPanelCurrent && !isPanelCurrent()) return;
        if (typeof mod?.renderBrowserView === 'function') await mod.renderBrowserView(targetContentEl);
      }
    },
  },
  design: {
    render: async ({ proj, agent, taskId, isPanelCurrent, isSameMainTab, targetTitleEl, targetContentEl, els }) => {
      const target = taskId && typeof taskId === 'object' ? taskId : {};
      const pid = proj?.id || state.projId || 'global';
      const listProjectId = resolveDesignQueryScope(agent, pid);
      targetTitleEl.textContent = 'Design · 多模型协同设计群聊';
      const mod = await loadOptionalViewModule('./design-view.js');
      if (isPanelCurrent && !isPanelCurrent()) return;
      const existingShell = targetContentEl.querySelector('.design-shell');
      const projectKey = listProjectId || 'global';
      if (
        isSameMainTab
        && existingShell?.dataset.projectId === projectKey
        && existingShell?.dataset.scopeProjectId === pid
        && !target.designId
        && !target.filter
      ) {
        await mod?.refreshDesignView?.();
        return;
      }
      if (typeof mod?.renderDesignView === 'function') {
        await mod.renderDesignView(targetContentEl, proj, {
          listProjectId,
          filter: target.filter || '',
          designId: target.designId || '',
          projectId: target.projectId || '',
          openTrace: (tid) => openPanel('trace', tid, els),
          openDoc: (docPath, session) => {
            const ownerProjectId = session?.projectId || pid;
            const ownerProject = [
              ...(state.globalProjects || []),
              ...(state.workspaces || []).flatMap((w) => w.projects || []),
            ].find((p) => p.id === ownerProjectId);
            const cwd = ownerProject?.cwd || (session?.projectId ? '' : proj?.cwd || '');
            return openPanel('doc', { path: docPath, cwd }, els);
          },
          openTab: (panelKind) => openPanel(panelKind, null, els),
        });
      }
    },
  },
  callchain: { render: renderCallchainPanel },
  trace: { render: renderTracePanel },
  context: { render: renderContextPanel },
  checkpoints: { render: renderCheckpointsPanel },
  tickets: { requiresAgent: true, render: renderTicketsPanel },
  bugs: { requiresAgent: true, render: renderBugsPanel },
  board: {
    requiresAgent: true,
    prefetchAgentState: true,
    isBoard: true,
    render: async ({ agent, proj, agentState, centerRes, sessionHeader, currentAddr, isPanelCurrent, targetTitleEl, targetContentEl, els }) => {
      const mod = await loadOptionalViewModule('./board-view.js');
      if (isPanelCurrent && !isPanelCurrent()) return;
      const center = centerRes?.center || null;
      const boardProjId = proj?.id || center?.projectId || state.projId || 'global';
      const boardRootTaskId = state.projectCenterRootTaskId || null;
      const boardCacheKey = projectCenterCacheKey(boardProjId, 'board', boardRootTaskId, agent?.key || '');
      const loadMoreDoneBoardTasks = async () => {
        const curEntry = state.projectCenterCache instanceof Map ? state.projectCenterCache.get(boardCacheKey) : null;
        const curCenter = curEntry?.data || center;
        const curDone = Array.isArray(curCenter?.board?.columns?.done) ? curCenter.board.columns.done : [];
        const nextRes = await fetchProjectCenterData({
          projectId: boardProjId,
          section: 'board',
          rootTaskId: boardRootTaskId,
          viewerAgentKey: agent?.key || '',
          doneLimit: 20,
          doneOffset: curDone.length,
          forceRefresh: true,
        });
        if (nextRes?.aborted || (isPanelCurrent && !isPanelCurrent())) return;
        const mergedCenter = UiProjectCenterDataChip.mergeDoneBoardTasks(curCenter, nextRes?.center);
        commitUiStateDelta(state, 'project_center_sync', {
          cacheKey: boardCacheKey,
          entry: { data: mergedCenter, fetchedAt: Date.now() },
        });
        delete targetContentEl.dataset.lastBoardHtml;
        const nextCallbacks = buildProjectCenterCallbacks({ proj, agent, center: mergedCenter, els });
        mod?.renderBoardView?.({
          targetTitleEl, targetContentEl, agent, agentState, sessionHeader, currentAddr,
          proj,
          center: mergedCenter,
          boardData: mergedCenter?.board || null,
          rootTaskId: boardRootTaskId,
          viewerAgentKey: agent?.key || '',
          ...getMemberStatusSchemas(),
          ...nextCallbacks,
          loadMoreDoneBoardTasks,
          openPanel: (k, t) => openPanel(k, t, els),
          closePanel: () => closePanel(els),
        });
      };
      const callbacks = buildProjectCenterCallbacks({ proj, agent, center, els });
      if (typeof mod?.renderBoardView === 'function') {
        mod.renderBoardView({
          targetTitleEl, targetContentEl, agent, agentState, sessionHeader, currentAddr,
          proj,
          center,
          boardData: center?.board || null,
          rootTaskId: boardRootTaskId,
          viewerAgentKey: agent?.key || '',
          ...getMemberStatusSchemas(),
          ...callbacks,
          loadMoreDoneBoardTasks,
          openPanel: (k, t) => openPanel(k, t, els),
          closePanel: () => closePanel(els),
        });
      }
    },
  },
  inbox: { requiresAgent: true, prefetchAgentState: true, render: renderInboxPanel },
  patrol: { requiresAgent: true, render: renderPatrolPanel },
  comm: { requiresAgent: true, prefetchAgentState: true, render: renderCommPanel },
};

export async function openPanel(kind, taskId, els) {
  const spec = INSPECTOR_PANEL_TABLE[kind];
  if (!spec) return;
  const {
    sidePanelEl, panelTitleEl, panelContentEl,
    agentTabPanelEl, tabPanelTitleEl, tabPanelContentEl,
    debugPaneEl,
  } = els;
  const { agent, proj } = findCurrentSelection();
  const targetProbeEl = MAIN_TAB_PANELS.has(kind) && tabPanelContentEl ? tabPanelContentEl : panelContentEl;
  const fallbackAgentTaskId = agent?.key
    ? (state.allTasks || [])
        .filter((t) => t && !t.archived && (t.agentKey === agent.key || t.currentOwner === agent.key))
        .sort((a, b) => (Date.parse(b.updatedAt || b.createdAt || '') || 0) - (Date.parse(a.updatedAt || a.createdAt || '') || 0))[0]?.taskId || ''
    : '';
  const openPlan = UiPanelOpenTransitionChip.evaluate({
    kind,
    taskId,
    prevActivePanel: state.activePanel,
    mainTabVisible: Boolean(agentTabPanelEl && !agentTabPanelEl.classList.contains('hidden')),
    agentKey: agent?.key || '',
    projectId: proj?.id || state.projId || '',
    activeNodeId: state.activeNodeId || 'local',
    projectCenterRootTaskId: state.projectCenterRootTaskId || '',
    selectedTaskId: state.selectedTaskId || '',
    firstTaskId: state.tasks[0]?.taskId || fallbackAgentTaskId,
    renderedScopeKey: targetProbeEl?.dataset?.renderedScopeKey || '',
    renderedPanelKind: targetProbeEl?.dataset?.renderedPanelKind || '',
  });

  if (openPlan.updateActivePanel) {
    state.activePanel = openPlan.nextActivePanel;
    state.mobileMoreMenuOpen = false;
  }
  if (openPlan.stopLoops?.trace) stopTracePollLoop();
  if (openPlan.stopLoops?.browser) stopLoadedBrowserStreamLoop();
  if (openPlan.stopLoops?.autoDispatch) stopAutoDispatchCountdownLoop();

  if (openPlan.standaloneOverlay) {
    await spec.render({ kind, taskId, els });
    return;
  }
  if (openPlan.shouldWriteSelectedTaskId) state.selectedTaskId = openPlan.nextSelectedTaskId;
  const targetTitleEl = openPlan.isMainTab && tabPanelTitleEl ? tabPanelTitleEl : panelTitleEl;
  const targetContentEl = openPlan.isMainTab && tabPanelContentEl ? tabPanelContentEl : panelContentEl;
  if (openPlan.isMainTab && agentTabPanelEl) {
    if (!openPlan.isSameMainTab) sidePanelEl?.classList.add('hidden');
    syncSplitShellVisibility(els);
    syncHeaderTitleForActivePanel();
  } else {
    enforceExclusiveSpacePanel('sidePanel');
    sidePanelEl?.classList.remove('hidden');
    debugPaneEl?.classList.add('hidden');
  }

  if (!openPlan.admitted) return;

  if (openPlan.invalidateRenderedCache) {
    for (const key of PANEL_RENDERED_CACHE_DATASET_KEYS) {
      delete targetContentEl.dataset[key];
    }
    targetContentEl.dataset.renderedPanelKind = kind;
    targetContentEl.dataset.renderedScopeKey = openPlan.scopeKey;
    if (openPlan.showLoadingPlaceholder) {
      targetContentEl.innerHTML = '<div class="muted" style="padding:14px;">正在同步当前项目数据…</div>';
    }
  }

  const guard = captureNavGuard(state, openPlan.navGuardSpec);
  const isPanelCurrent = () => isNavGuardCurrent(state, guard, openPlan.navGuardCheckSpec);

  let agentState = null;
  let centerRes = null;
  let currentAddr = '';
  let sessionHeader = '';
  if (openPlan.prefetchPlan.enabled && agent) {
    const pf = openPlan.prefetchPlan;
    if (pf.isBoard) void loadOptionalViewModule('./board-view.js');
    [agentState, centerRes] = await Promise.all([
      apiClient.getAgentState(agent.key, pf.agentStateOpts),
      pf.isBoard
        ? fetchProjectCenterData({
            projectId: pf.boardProjectId,
            section: 'board',
            rootTaskId: state.projectCenterRootTaskId || null,
            viewerAgentKey: agent.key,
            doneLimit: pf.boardDoneLimit,
            forceRefresh: pf.forceRefresh,
          })
        : Promise.resolve(null),
    ]);
    if (agentState?.aborted || centerRes?.aborted || !isPanelCurrent()) {
      return;
    }
    if (pf.isBoard) {
      const extraTasks = Array.isArray(agentState?.tasks) ? agentState.tasks : [];
      if (extraTasks.length > 0) commitUiStateDelta(state, 'task_patch', { tasks: extraTasks });
    }
    currentAddr = resolveAgentAddress(agent.key, state);
    sessionHeader = `<div class="sub-card"><strong>当前寻址</strong><span class="agent-addr-pill">${esc(currentAddr)}</span></div>`;
  }

  await spec.render({
    kind,
    taskId,
    targetTaskId: openPlan.targetTaskId,
    agent,
    proj,
    agentState,
    centerRes,
    currentAddr,
    sessionHeader,
    isPanelCurrent,
    isSameMainTab: openPlan.isSameMainTab,
    targetTitleEl,
    targetContentEl,
    els,
  });
}
