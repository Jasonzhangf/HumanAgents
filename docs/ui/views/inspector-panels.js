/**
 * Views layer: sole owner of side panel open/close orchestration and trace semantics.
 * Exports openPanel, closePanel, and parseTraceSemantic for view navigation.
 */

import { apiClient } from '../api/client.js';
import { MAIN_TAB_PANELS, state, findCurrentSelection, enforceExclusiveSpacePanel } from '../state/store.js';
import {
  esc,
  formatOwnerLabel,
  formatTimelineTime,
  sortNewestFirst,
  resolveMachineName,
  formatAgentAddress,
  resolveAgentAddress,
  formatInboxBodyMarkdown,
} from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { commitUiStateDelta } from '../operators/ui-state-dag.js';
import {
  TICKET_KIND_FORM_META,
  isBugClosed,
  isBugDispatchable,
  isBugInProgress,
  isBugPending,
  isTaskActiveRun,
  isTaskLive,
  isTaskSucceeded,
  isTicketDone,
  isTicketFailed,
  renderOpButtons,
  resolveAutoDispatchPhaseMeta,
  resolveTaskCardStatusClass,
  resolveTicketCardClass,
  resolveTicketKindFormMeta,
} from '../operators/op-table.js';
import {
  isShellWrapperTool,
  resolveToolDisplay,
  renderToolDiffHtml,
  formatDurationMs,
  formatModelTimingSummary,
} from '../operators/shell-tool.js';
import { renderCheckpoint3LayerItem } from '../components/win-tree.js';
import { renderTaskCardHtml } from '../components/task-card.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderBoardView } from './board-view.js';
import { renderBrowserView, stopBrowserStreamLoop } from './browser-view.js';
import { renderDesignView, refreshDesignView } from './design-view.js';
import { buildTaskJournalStreamView } from './session/message-list.js';
import { renderRegistryTree } from './debug-pane.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import {
  renderLastActivitySpanHtml,
  renderStallBadgeHtml,
  renderStallDiagnosisBannerHtml,
} from '../operators/task-activity.js';

let activeTracePollTimer = null;
function stopTracePollLoop() {
  if (activeTracePollTimer) {
    clearInterval(activeTracePollTimer);
    activeTracePollTimer = null;
  }
}

let activeAutoDispatchTimer = null;
function stopAutoDispatchCountdownLoop() {
  if (activeAutoDispatchTimer) {
    clearInterval(activeAutoDispatchTimer);
    activeAutoDispatchTimer = null;
  }
}

export function parseTraceSemantic(entry) {
  const d = entry?.data || {};
  const resolved = d.name
    ? resolveToolDisplay(d.name, d.arguments, {
        shellTool: d.shellTool || d.semantic?.shellTool,
        fileChange: d.fileChange || d.semantic?.fileChange,
        readInfo: d.readInfo,
        output: d.output,
      })
    : null;
  if (d.semantic && d.semantic.title) {
    const semTitle = isShellWrapperTool(d.semantic.title) && resolved
      ? resolved.displayName
      : d.semantic.title;
    const semAction = isShellWrapperTool(d.semantic.action) && resolved
      ? resolved.displayCommand
      : (d.semantic.action || (resolved?.targetLabel ? resolved.displayCommand : ''));
    return {
      title: semTitle,
      action: semAction,
      fileChange: resolved?.fileChange || null,
      summary: d.semantic.summary || (typeof d.output === 'string' && d.ok === false ? d.output : undefined),
    };
  }
  if (entry.kind === 'model.request') return { title: '发出模型请求', action: `调用模型 ${d.model || '默认'}（上下文 ${d.messageCount ?? 0} 条消息）` };
  if (entry.kind === 'model.delta') return { title: '接收模型流式输出', action: `增量片段 ${d.bytes ?? 0} 字节` };
  if (entry.kind === 'tool.ask_user') return { title: '向用户发起确认询问', action: d.question || '等待补充信息' };
  if (entry.kind === 'tool.turn_end') return { title: d.shouldRollback ? '记录失败探索并回退重算' : '汇总本轮结论并收口检查点', action: d.outcome ? `结果状态：${d.outcome}` : '提交检查点' };
  if (entry.kind === 'turn.detail') return { title: '保存本轮完整可展开详情', action: d.result || d.purpose || '写入轮次详情记录' };
  if (d.name && resolved) {
    const statSuffix = resolved.fileChange
      ? ` (+${resolved.fileChange.added} -${resolved.fileChange.removed})`
      : (resolved.kind === 'read' && resolved.readInfo?.lines ? ` (${resolved.readInfo.lines} 行)` : '');
    const titleTarget = resolved.targetLabel ? ` · ${resolved.targetLabel}` : '';
    const argsStr = resolved.isShell
      ? resolved.displayCommand
      : (resolved.targetLabel ? resolved.displayCommand : (d.arguments ? JSON.stringify(d.arguments) : ''));
    return {
      title: `${d.ok === false ? '失败：' : ''}${resolved.displayName}${titleTarget}${statSuffix}`,
      action: argsStr || resolved.displayName,
      fileChange: resolved.fileChange || null,
      summary: typeof d.output === 'string' ? d.output.slice(0, 160) : undefined,
    };
  }
  return { title: '运行记录', action: JSON.stringify(d) };
}

function syncHeaderTitleForActivePanel() {
  const headerTitleEl = document.getElementById('header-title');
  if (!headerTitleEl || state.viewMode !== 'agent') return;
  const { ws, proj, agent } = findCurrentSelection();
  if (!agent) return;
  const scopeLabel = state.scopeType === 'global'
    ? (proj?.name || '全局总控处理中心')
    : (ws?.name || String(proj?.name || 'Workspace').replace(/\s*项目$/, ''));
  headerTitleEl.textContent = state.activePanel === 'board'
    ? `${scopeLabel} · Board`
    : `${scopeLabel} / ${agent.name}`;
}

export function closePanel({ sidePanelEl, agentTabPanelEl, agentSessionEl, debugPaneEl, projectOverviewEl }) {
  stopTracePollLoop();
  if (MAIN_TAB_PANELS.has(state.activePanel) && sidePanelEl && !sidePanelEl.classList.contains('hidden')) {
    sidePanelEl.classList.add('hidden');
    return;
  }
  stopAutoDispatchCountdownLoop();
  stopBrowserStreamLoop();
  state.activePanel = null;
  sidePanelEl.classList.add('hidden');
  agentTabPanelEl?.classList.add('hidden');
  if (state.viewMode === 'agent') {
    agentSessionEl.classList.remove('hidden');
    if (state.debugOpen) debugPaneEl?.classList.remove('hidden');
  } else if (state.viewMode === 'project') {
    projectOverviewEl.classList.remove('hidden');
  }
  for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('active', b.dataset.panel === 'session');
  syncHeaderTitleForActivePanel();
}

export async function openPanel(kind, taskId, els) {
  const {
    sidePanelEl,
    panelTitleEl,
    panelContentEl,
    agentTabPanelEl,
    tabPanelTitleEl,
    tabPanelContentEl,
    agentSessionEl,
    projectOverviewEl,
    debugPaneEl,
  } = els;
  const prevActivePanel = state.activePanel;
  const isMainTab = MAIN_TAB_PANELS.has(kind);
  const isSideOverlayOnMainTab = !isMainTab && MAIN_TAB_PANELS.has(prevActivePanel);
  const isSameMainTab = isMainTab
    && prevActivePanel === kind
    && Boolean(agentTabPanelEl && !agentTabPanelEl.classList.contains('hidden'));
  if (!isSideOverlayOnMainTab) {
    state.activePanel = kind;
  }
  if (kind !== 'trace' && !isSameMainTab) stopTracePollLoop();
  if (kind !== 'browser' && !isSideOverlayOnMainTab && !isSameMainTab) stopBrowserStreamLoop();
  if (kind !== 'bugs' && !isSideOverlayOnMainTab && !isSameMainTab) stopAutoDispatchCountdownLoop();
  if (kind === 'doc') {
    const docReq = (taskId && typeof taskId === 'object') ? taskId : { path: String(taskId || ''), cwd: '' };
    state.activeDocPreview = docReq;
    sidePanelEl.classList.remove('hidden');
    debugPaneEl?.classList.add('hidden');
    const docPath = docReq.path || state.activeDocPreview?.path || '';
    const docCwd = docReq.cwd || state.activeDocPreview?.cwd || '';
    const lineMatch = docPath.match(/(?::|#L)(\d+)(?:-(?:L)?(\d+))?$/);
    const hlStart = lineMatch ? Number(lineMatch[1]) : null;
    const hlEnd = lineMatch ? Number(lineMatch[2] || lineMatch[1]) : null;
    const displayFile = docPath.replace(/(?::|#L)\d+(?:-(?:L)?\d+)?$/, '');
    const shortName = displayFile.split('/').pop() || displayFile || '文件';
    panelTitleEl.textContent = hlStart ? `预览 · ${shortName}:${hlStart}` : `预览 · ${shortName}`;
    panelContentEl.innerHTML = '<div class="muted">正在读取文件...</div>';
    try {
      const res = await apiClient.readFile(docPath, docCwd);
      if (!res?.ok) {
        panelContentEl.innerHTML = `<div class="task-error">${esc(res?.error || '无法读取文件')}</div>`;
        return;
      }
      const rawContent = String(res.content || '');
      let bodyContent = '';
      if (res.isMarkdown) {
        bodyContent = `<div class="doc-preview-body md-body">${renderMarkdown(rawContent)}</div>`;
      } else {
        const lines = rawContent.split('\n');
        const rowsHtml = lines.map((line, i) => {
          const ln = i + 1;
          const isHl = hlStart != null && ln >= hlStart && ln <= (hlEnd ?? hlStart);
          return `<div class="doc-code-line${isHl ? ' is-highlight' : ''}" data-doc-line="${ln}"><span class="doc-code-ln">${ln}</span><span class="doc-code-txt">${esc(line)}</span></div>`;
        }).join('');
        bodyContent = `<div class="doc-preview-code-lines">${rowsHtml}</div>`;
      }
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
      // Keep user's scroll position untouched on document preview open.
    } catch (err) {
      panelContentEl.innerHTML = `<div class="task-error">读取文件失败：${esc(err?.message || String(err))}</div>`;
    }
    return;
  }
  if (taskId && !isSideOverlayOnMainTab) state.selectedTaskId = taskId;
  const targetTitleEl = isMainTab && tabPanelTitleEl ? tabPanelTitleEl : panelTitleEl;
  const targetContentEl = isMainTab && tabPanelContentEl ? tabPanelContentEl : panelContentEl;
  if (isMainTab && agentTabPanelEl) {
    if (!isSameMainTab) sidePanelEl.classList.add('hidden');
    agentSessionEl.classList.add('hidden');
    projectOverviewEl.classList.add('hidden');
    agentTabPanelEl.classList.remove('hidden');
    if (state.debugOpen && state.viewMode === 'agent' && sidePanelEl.classList.contains('hidden')) {
      debugPaneEl?.classList.remove('hidden');
    }
    for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('active', b.dataset.panel === kind);
    syncHeaderTitleForActivePanel();
  } else {
    enforceExclusiveSpacePanel('sidePanel');
    sidePanelEl.classList.remove('hidden');
    debugPaneEl?.classList.add('hidden');
  }
  const { agent } = findCurrentSelection();
  const targetTaskId = (typeof taskId === 'string' && taskId)
    ? taskId
    : (state.selectedTaskId || state.tasks[0]?.taskId);

  if (kind === 'browser') {
    targetTitleEl.textContent = '浏览器串流与人工接管';
    if (!targetContentEl.querySelector('.browser-stream-shell')) {
      await renderBrowserView(targetContentEl);
    }
    return;
  }

  if (kind === 'design') {
    const { proj } = findCurrentSelection();
    const pid = proj?.id || state.projId || 'global';
    targetTitleEl.textContent = 'Design · 多模型协同设计群聊';
    const existingShell = targetContentEl.querySelector('.design-shell');
    if (existingShell && existingShell.dataset.projectId === pid) {
      await refreshDesignView();
    } else {
      await renderDesignView(targetContentEl, proj, {
        openTrace: (tid) => openPanel('trace', tid, els),
        openDoc: (docPath) => openPanel('doc', { path: docPath, cwd: proj?.cwd || '' }, els),
        openTab: (panelKind) => openPanel(panelKind, null, els),
      });
    }
    return;
  }

  if (kind === 'callchain') {
    panelTitleEl.textContent = '任务调用链（上下游导航）';
    if (!targetTaskId) {
      panelContentEl.innerHTML = '<div class="msg system">未选择任务</div>';
      return;
    }
    const pool = new Map();
    for (const item of (Array.isArray(state.allTasks) ? state.allTasks : [])) pool.set(item.taskId, item);
    for (const item of (Array.isArray(state.tasks) ? state.tasks : [])) pool.set(item.taskId, item);
    if (!pool.has(targetTaskId)) {
      const fetched = await apiClient.getTask(targetTaskId).catch(() => null);
      if (fetched?.task) pool.set(fetched.task.taskId, fetched.task);
    }
    const cur = pool.get(targetTaskId);
    if (!cur) {
      panelContentEl.innerHTML = `<div class="msg system">未找到任务 ${esc(targetTaskId)}</div>`;
      return;
    }
    const ancestors = [];
    const seenUp = new Set([cur.taskId]);
    let walk = cur;
    while (walk?.parentTaskId && pool.has(walk.parentTaskId) && !seenUp.has(walk.parentTaskId)) {
      const p = pool.get(walk.parentTaskId);
      ancestors.unshift(p);
      seenUp.add(p.taskId);
      walk = p;
    }
    const upDeps = (Array.isArray(cur.dependsOn) ? cur.dependsOn : [])
      .map((id) => pool.get(id))
      .filter(Boolean);
    const allList = Array.from(pool.values());
    const directChildren = (pid) => allList.filter((t) => t.parentTaskId === pid);
    const downDeps = allList.filter((t) => Array.isArray(t.dependsOn) && t.dependsOn.includes(cur.taskId));

    const renderFlowBox = (tk, opts = {}) => {
      const role = tk.subagentRole || formatOwnerLabel(tk.currentOwner || tk.agentKey || '');
      const isCurrent = Boolean(opts.isCurrent);
      const tag = opts.tag || '';
      const childCnt = directChildren(tk.taskId).length;
      const ckptCnt = Array.isArray(tk.checkpoints) ? tk.checkpoints.length : (tk.checkpoint ? 1 : 0);
      const statusCls = resolveTaskCardStatusClass(tk);
      const isNodeLive = isTaskActiveRun(tk);
      const nodeLastAct = isNodeLive ? renderLastActivitySpanHtml(tk, allList, { prefix: '最近执行 ', compact: true }) : '';
      const nodeStallBadge = isNodeLive ? renderStallBadgeHtml(tk, allList) : '';
      const nodeStallBanner = isNodeLive ? renderStallDiagnosisBannerHtml(tk, allList, { compact: true }) : '';
      return `<div class="flow-box ${statusCls}${isCurrent ? ' current' : ''}${nodeStallBadge ? ' is-stall-suspected' : ''}">
        <div class="flow-box-head">
          <span class="flow-box-tags">
            ${tag ? `<span class="board-count-pill">${esc(tag)}</span>` : ''}
            <span class="board-role-pill">${esc(role)}</span>
            ${nodeStallBadge}
          </span>
          <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">
            ${nodeLastAct}
            ${formatTaskTrackingBadge(tk)}
          </span>
        </div>
        <div class="flow-box-title" title="${esc(tk.title || tk.taskId)}">${esc(tk.title || tk.taskId)}</div>
        <div class="flow-box-meta">
          <span><code>${esc(tk.taskId)}</code></span>
          <span>子任务 ${childCnt} · Checkpoints ${ckptCnt}</span>
        </div>
        ${nodeStallBanner}
        <div class="flow-box-actions">
          <button type="button" class="subtle-btn" data-jump-callchain-task="${esc(tk.taskId)}">${isCurrent ? '定位会话' : '进入会话 →'}</button>
          ${!isCurrent ? `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(tk.taskId)}">设为中心</button>` : ''}
        </div>
      </div>`;
    };

    const renderArrow = (label = '') => `<div class="flow-arrow"><span class="flow-arrow-line"></span><span class="flow-arrow-head">▼</span>${label ? `<span class="flow-arrow-label">${esc(label)}</span>` : ''}</div>`;

    const renderDownBranch = (pid, depth = 0, seen = new Set([cur.taskId])) => {
      const kids = directChildren(pid).filter((k) => !seen.has(k.taskId));
      if (kids.length === 0) return '';
      return `
        ${renderArrow(depth === 0 ? `派发子任务（${kids.length}）` : `下级派发（${kids.length}）`)}
        <div class="flow-branch-row">
          ${kids.map((k) => {
            const nextSeen = new Set(seen);
            nextSeen.add(k.taskId);
            return `<div class="flow-branch-col">${renderFlowBox(k, { tag: '子任务' })}${renderDownBranch(k.taskId, depth + 1, nextSeen)}</div>`;
          }).join('')}
        </div>
      `;
    };

    const rootOriginAgent = (ancestors[0] || cur).creatorId || '';
    const originBox = rootOriginAgent
      ? `<div class="flow-box origin">
          <div class="flow-box-head">
            <span class="flow-box-tags"><span class="board-role-pill">发起入口</span></span>
            <button type="button" class="subtle-btn" data-jump-callchain-agent="${esc(rootOriginAgent)}">发起会话 →</button>
          </div>
          <div class="flow-box-title">${esc(formatOwnerLabel(rootOriginAgent))}</div>
        </div>`
      : '';
    const ancestorFlowHtml = ancestors.map((a) => `${renderArrow('派发')}${renderFlowBox(a, { tag: '上级任务' })}`).join('');
    const upDepsHtml = upDeps.length > 0
      ? `<div class="flow-deps-group">
          <div class="flow-group-label">DAG 前置依赖（${upDeps.length}）</div>
          <div class="flow-branch-row">${upDeps.map((d) => `<div class="flow-branch-col">${renderFlowBox(d, { tag: '前置' })}</div>`).join('')}</div>
          ${renderArrow('依赖就绪')}
        </div>`
      : '';
    const downTreeHtml = renderDownBranch(cur.taskId);
    const downDepsHtml = downDeps.length > 0
      ? `${renderArrow(`触发下游依赖（${downDeps.length}）`)}
         <div class="flow-branch-row">${downDeps.map((d) => `<div class="flow-branch-col">${renderFlowBox(d, { tag: 'DAG 下游' })}</div>`).join('')}</div>`
      : '';
    panelContentEl.innerHTML = `
      <div class="flow-diagram">
        ${originBox}
        ${ancestorFlowHtml}
        ${upDepsHtml}
        ${(originBox || ancestors.length > 0) && upDeps.length === 0 ? renderArrow('执行流向') : ''}
        ${renderFlowBox(cur, { isCurrent: true, tag: '当前节点' })}
        ${downTreeHtml}
        ${downDepsHtml}
      </div>
    `;
    return;
  }

  if (kind === 'trace') {
    stopTracePollLoop();
    panelTitleEl.textContent = '推理过程';
    if (!targetTaskId) {
      panelContentEl.innerHTML = '<div class="msg system">暂无任务轨迹</div>';
      return;
    }

    const renderRichTrace = async () => {
      if (sidePanelEl.classList.contains('hidden')) {
        stopTracePollLoop();
        return;
      }
      const [taskRes, journalRes] = await Promise.all([
        apiClient.getTask(targetTaskId).catch(() => null),
        apiClient.getTaskJournal(targetTaskId).catch(() => ({ entries: [] })),
      ]);
      const task = taskRes?.task
        || (state.allTasks || []).find((t) => t.taskId === targetTaskId)
        || { taskId: targetTaskId, title: targetTaskId, status: 'running' };
      const entries = Array.isArray(journalRes?.entries) ? journalRes.entries : [];
      const { rowsHtml, metaText, liveModel, liveProv } = buildTaskJournalStreamView(task, entries);
      const isLive = isTaskLive(task);

      panelTitleEl.textContent = task.title ? `${task.title}` : `推理过程 · ${targetTaskId}`;
      const actorBadge = task.title || formatOwnerLabel(task.currentOwner || task.agentKey || '');
      const modelLabel = liveModel
        ? `${liveProv && liveProv !== 'default' ? `${liveProv} / ` : ''}${liveModel}`
        : (task.modelOverride || task.providerId || '');

      const zoneSectionHtml = isLive
        ? `<div class="live-timeline-card">
             <div class="live-zone-head">
               <span class="pulse-dot"></span>
               <span>Live 区 · 正在推理：${esc(actorBadge)}${modelLabel ? ` (${esc(modelLabel)})` : ''}</span>
             </div>
             ${renderTaskCardHtml(task, false, { expandLatestSummary: true, allowUserAction: false })}
           </div>`
        : `<div class="stable-timeline-card">
             <div class="live-zone-head" style="opacity:0.85;">
               <span>Stable 区 · 已收拢：${esc(actorBadge)}${modelLabel ? ` (${esc(modelLabel)})` : ''}</span>
             </div>
             ${renderTaskCardHtml(task, false, { expandLatestSummary: true, allowUserAction: false })}
           </div>`;

      const prevList = panelContentEl.querySelector('.live-stream-list');
      const prevTop = prevList ? prevList.scrollTop : 0;
      const wasNearBot = prevList
        ? (prevList.scrollHeight - prevList.scrollTop - prevList.clientHeight) < 36
        : true;

      if (!state.liveStreamOpenFolds) state.liveStreamOpenFolds = new Set();
      const openFolds = state.liveStreamOpenFolds;

      panelContentEl.innerHTML = `
        <div class="trace-rich-shell" data-trace-task="${esc(targetTaskId)}" style="display:flex;flex-direction:column;gap:10px;">
          ${zoneSectionHtml}
          <details class="task-live-stream" open>
            <summary class="live-stream-head">
              <span>${isLive ? '执行过程（实时）' : '执行过程（已收拢）'}</span>
              <span class="muted live-stream-meta">${esc(metaText)}</span>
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
          det.addEventListener('toggle', () => {
            if (det.open) openFolds.add(fk);
            else openFolds.delete(fk);
          });
        });
        newList.scrollTop = prevTop;
      }

      if (!isLive) {
        stopTracePollLoop();
      }
    };

    await renderRichTrace();
    return;
  }

  if (kind === 'context') {
    panelTitleEl.textContent = '上下文管理 · 请求与分层解析';
    if (!agent) { panelContentEl.innerHTML = '<div class="msg system">当前未选中 Agent</div>'; return; }
    const res = await apiClient.getAgentDebugContext(agent.key, targetTaskId);
    const taskLayers = Array.isArray(res.taskLayers) ? res.taskLayers : [];
    const requests = Array.isArray(res.requests) ? res.requests : [];
    if (taskLayers.length === 0 && requests.length === 0) {
      panelContentEl.innerHTML = '<div class="msg system">当前会话暂无请求或任务上下文</div>';
      return;
    }
    const collapseBar = `<div style="display:flex;justify-content:flex-end;"><button type="button" class="subtle-btn" id="collapse-all-ctx-btn">全部折叠</button></div>`;
    const taskLayersHtml = taskLayers.map((l) => `
      <div class="ctx-layer">
        <div class="ctx-head">
          <strong>#${l.order} ${esc(l.layer)}</strong>
          <span class="task-meta">${esc(l.role)} · ${l.bytes} B</span>
        </div>
        <div class="task-meta">${esc(l.summary)}</div>
        <details><summary>展开下一层内容</summary><pre>${esc(l.content)}</pre></details>
      </div>
    `).join('');
    const reqsHtml = requests.slice().reverse().map((r, idx) => {
      const d = r.data || {};
      const rLayers = Array.isArray(d.layers) ? d.layers : [];
      return `
        <details class="ctx-req-node">
          <summary>#${requests.length - idx} [${esc(d.phase || 'call')}] ${esc(d.model || '')} · ${rLayers.length} 层</summary>
          <div class="ctx-req-body">
            ${rLayers.map((l) => `
              <details class="sub-card">
                <summary>#${l.order} ${esc(l.layer)}（${esc(l.role)}）</summary>
                <pre>${esc(l.content)}</pre>
              </details>
            `).join('')}
            <details class="sub-card">
              <summary>模型响应结果</summary>
              <pre>${esc(d.response || '')}</pre>
            </details>
          </div>
        </details>
      `;
    }).join('');
    panelContentEl.innerHTML = collapseBar + taskLayersHtml + reqsHtml;
    document.getElementById('collapse-all-ctx-btn')?.addEventListener('click', () => {
      for (const d of panelContentEl.querySelectorAll('details')) d.open = false;
    });
    return;
  }

  if (kind === 'checkpoints') {
    panelTitleEl.textContent = 'Checkpoint 与失败记忆（三层管理）';
    const task = targetTaskId ? state.tasks.find((t) => t.taskId === targetTaskId) : null;
    panelContentEl.innerHTML = `
      <form class="ckpt-search-bar" id="panel-ckpt-search-form" style="display:flex;flex-wrap:wrap;gap:6px;margin-bottom:10px;">
        <input type="search" name="q" placeholder="搜索 Checkpoint 关键词..." class="approval-note-input" style="flex:1;min-width:140px;" />
        <input type="date" name="before" title="筛选某天之前" class="approval-note-input" style="width:130px;" />
        <select name="sort" class="approval-note-input" style="width:92px;">
          <option value="desc">最新优先</option>
          <option value="asc">最早优先</option>
        </select>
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
      const ckpts = (task.checkpoints && task.checkpoints.length > 0 ? task.checkpoints : (task.checkpoint ? [task.checkpoint] : []))
        .map((c) => ({ ...c, taskId: task.taskId }));
      renderItems([...ckpts].reverse(), task.failedAttempts || []);
    } else {
      const params = { sort: 'desc' };
      if (agent?.key) params.agentKey = agent.key;
      const res = await apiClient.searchCheckpoints(params);
      renderItems(Array.isArray(res.checkpoints) ? res.checkpoints : []);
    }
    const formEl = document.getElementById('panel-ckpt-search-form');
    formEl?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const fd = new FormData(formEl);
      const params = { sort: String(fd.get('sort') || 'desc') };
      if (agent?.key) params.agentKey = agent.key;
      const q = String(fd.get('q') || '').trim();
      const before = String(fd.get('before') || '').trim();
      if (q) params.q = q;
      if (before) params.before = before;
      const res = await apiClient.searchCheckpoints(params);
      renderItems(Array.isArray(res.checkpoints) ? res.checkpoints : []);
    });
    return;
  }

  if (!agent) return;
  if (targetContentEl.dataset.renderedPanelKind !== kind) {
    delete targetContentEl.dataset.lastBoardHtml;
    delete targetContentEl.dataset.lastTicketsHtml;
    targetContentEl.dataset.renderedPanelKind = kind;
  }
  if (kind === 'tickets') {
    targetTitleEl.textContent = `Ticket 调用链与协作账本 · ${agent.name}`;
    const projId = state.projId;
    const agentState = await apiClient.getAgentState(agent.key);
    if (state.activePanel !== 'tickets') return;
    const ticketTasks = sortNewestFirst(
      (state.allTasks || [])
        .filter((t) => String(t.title || '').startsWith('Ticket [') && (!projId || state.scopeType === 'global' || t.projectId === projId || t.agentKey === agent.key || t.creatorId === agent.key)),
    );
    const structuredTickets = sortNewestFirst(
      Array.isArray(agentState?.tickets) ? agentState.tickets : [],
      (tk) => tk.updatedAt || tk.createdAt,
    );
    const liveTaskByTicketId = new Map();
    for (const tk of ticketTasks) {
      if (tk.ticketId) liveTaskByTicketId.set(tk.ticketId, tk);
    }
    const statusLabelMap = {
      open: ['待处理', 'track-waiting'],
      in_progress: ['进行中', 'track-running'],
      resolved: ['已解决', 'track-done'],
      closed: ['已关闭', 'track-muted'],
      blocked: ['受阻', 'track-blocked'],
    };
    const ticketStatusFilter = targetContentEl.dataset.ticketStatusFilter || 'all';
    const isTicketActive = (st) => !isTicketDone(st) && !isTicketFailed(st);
    const activeTicketCnt = structuredTickets.filter((tk) => isTicketActive(String(tk.status || '').toLowerCase())).length;
    const doneTicketCnt = structuredTickets.filter((tk) => isTicketDone(String(tk.status || '').toLowerCase())).length;
    const failedTicketCnt = structuredTickets.filter((tk) => isTicketFailed(String(tk.status || '').toLowerCase())).length;
    const filteredStructuredTickets = structuredTickets.filter((tk) => {
      const st = String(tk.status || '').toLowerCase();
      if (ticketStatusFilter === 'active') return isTicketActive(st);
      if (ticketStatusFilter === 'done') return isTicketDone(st);
      if (ticketStatusFilter === 'failed') return isTicketFailed(st);
      return true;
    });
    const { proj } = findCurrentSelection();
    const structuredHtml = filteredStructuredTickets.slice(0, 80).map((tk) => {
      const [stText, stCls] = statusLabelMap[String(tk.status || '').toLowerCase()] || [tk.status || '待处理', 'track-muted'];
      const fromLabel = formatOwnerLabel(tk.fromAgentKey || tk.createdBy || 'user');
      const toLabel = formatOwnerLabel(tk.assigneeAgentKey || agent.key || '');
      const timeLabel = formatTimelineTime(tk.updatedAt || tk.createdAt);
      const linkedTaskId = tk.linkedTaskId || tk.taskId || '';
      const linkedTask = linkedTaskId
        ? (state.allTasks || []).find((t) => t.taskId === linkedTaskId)
        : liveTaskByTicketId.get(tk.ticketId);
      const resolution = String(tk.resolution || tk.summary || '').trim();
      const statusCardCls = resolveTicketCardClass(tk);
      const kindLabelMap = {
        simple: '简单任务',
        simple_task: '简单任务',
        fast: '快速任务',
        search: '只读调研',
        discussion: '讨论',
        bug: 'Bug 修复',
        debug: 'Debug 排障',
        feature: '功能需求',
        dev: '代码开发',
        coding: '代码开发',
        work: '工程任务',
        subticket: '子工单',
      };
      const rawKind = String(tk.kind || '').toLowerCase();
      const kindText = kindLabelMap[rawKind] || (tk.kind || '');
      const bugIds = Array.isArray(tk.bugIds) ? tk.bugIds.filter(Boolean) : [];
      const reviewReceipts = Array.isArray(tk.reviewReceipts) ? tk.reviewReceipts : [];
      const metaBadgesHtml = (kindText || bugIds.length > 0)
        ? `<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:6px;align-items:center;">
            ${kindText ? `<span class="timeline-time-pill" style="background:rgba(148,163,184,0.14);color:var(--text);">${esc(kindText)}</span>` : ''}
            ${bugIds.map((bid) => `<span class="timeline-time-pill" style="background:rgba(56,189,248,0.14);border:1px solid rgba(56,189,248,0.35);color:#7dd3fc;">${esc(bid)}</span>`).join('')}
          </div>`
        : '';
      const reviewReceiptsHtml = reviewReceipts.length > 0
        ? `<div style="margin-top:8px;padding:8px 10px;border-radius:8px;background:rgba(15,23,42,0.45);border:1px solid rgba(148,163,184,0.22);display:flex;flex-direction:column;gap:8px;">
            <div style="font-size:11.5px;color:var(--muted);display:flex;align-items:center;justify-content:space-between;">
              <span>独立 Review 留痕（共 ${reviewReceipts.length} 条 · 内核签发）</span>
            </div>
            ${reviewReceipts.map((rec) => {
              const isOk = rec.verdict === 'ok';
              const isRejected = rec.verdict === 'rejected';
              const vText = isOk ? '审查通过' : (isRejected ? '审查打回' : (rec.verdict || '未知'));
              const vStyle = isOk
                ? 'background:rgba(34,197,94,0.15);border:1px solid rgba(34,197,94,0.4);color:#86efac;'
                : (isRejected
                  ? 'background:rgba(239,68,68,0.15);border:1px solid rgba(239,68,68,0.4);color:#fca5a5;'
                  : 'background:rgba(148,163,184,0.14);border:1px solid rgba(148,163,184,0.3);color:var(--text);');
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
                ${recReport ? `<div style="margin-top:6px;display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
                  <button type="button" class="subtle-btn" data-open-review-doc="${esc(recReport)}">查看独立 Review 报告 (.md)</button>
                  <span class="muted" style="font-size:11px;word-break:break-all;">${esc(recReport.split('/').pop() || recReport)}</span>
                </div>` : ''}
              </div>`;
            }).join('')}
          </div>`
        : '';
      return `
        <div class="flow-ticket-card timeline-item ${statusCardCls}">
          <div class="flow-ticket-head">
            <strong title="${esc(tk.title || tk.ticketId)}">[${esc(tk.ticketId)}] ${esc(tk.title || '')}</strong>
            <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">
              ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
              <span class="track-badge ${stCls}">${esc(stText)}</span>
            </span>
          </div>
          ${metaBadgesHtml}
          <div class="flow-ticket-chain">
            <span class="flow-mini-box origin">${esc(fromLabel)}</span>
            <span class="flow-inline-arrow">──▶</span>
            <span class="flow-mini-box current">${esc(toLabel)}</span>
          </div>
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
        </div>
      `;
    }).join('');
    const seenIds = new Set(structuredTickets.map((t) => t.ticketId).filter(Boolean));
    const extraTaskHtml = ticketTasks
      .filter((tk) => !tk.ticketId || !seenIds.has(tk.ticketId))
      .map((tk) => {
        const fromLabel = formatOwnerLabel(tk.creatorId || 'user');
        const toLabel = formatOwnerLabel(tk.currentOwner || tk.agentKey || '');
        const kids = (state.allTasks || []).filter((c) => c.parentTaskId === tk.taskId);
        const statusCls = resolveTaskCardStatusClass(tk);
        const timeLabel = formatTimelineTime(tk.updatedAt || tk.createdAt);
        return `
          <div class="flow-ticket-card timeline-item ${statusCls}">
            <div class="flow-ticket-head">
              <strong title="${esc(tk.title)}">${esc(tk.title)}</strong>
              <span style="display:inline-flex;align-items:center;gap:6px;flex-shrink:0;">
                ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
                ${formatTaskTrackingBadge(tk)}
              </span>
            </div>
            <div class="flow-ticket-chain">
              <span class="flow-mini-box origin">${esc(fromLabel)}</span>
              <span class="flow-inline-arrow">──▶</span>
              <span class="flow-mini-box current">${esc(toLabel)}</span>
              ${kids.length > 0 ? `<span class="flow-inline-arrow">──▶</span><span class="flow-mini-box">子任务 ${kids.length}</span>` : ''}
            </div>
            <div class="flow-box-actions">
              <button type="button" class="subtle-btn" data-open-callchain-task="${esc(tk.taskId)}">查看框图调用链</button>
              <button type="button" class="subtle-btn" data-jump-callchain-task="${esc(tk.taskId)}">进入会话 →</button>
            </div>
          </div>
        `;
      }).join('');
    const ticketAddr = resolveAgentAddress(agent.key, state);
    const combinedHtml = `${extraTaskHtml}${structuredHtml}`;
    const totalTicketCount = structuredTickets.length + ticketTasks.filter((tk) => !tk.ticketId || !seenIds.has(tk.ticketId)).length;
    const ticketFilterBarHtml = `<div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;margin:6px 0;">
      <span class="debug-section-title" style="margin:0;">结构化 Ticket 协作单（共 ${totalTicketCount} 条${filteredStructuredTickets.length > 80 ? ' · 显示最新 80 条' : ''}）</span>
      <span class="dash-seg-toggle" role="tablist" aria-label="Ticket 状态筛选">
        <button type="button" class="dash-seg-btn${ticketStatusFilter === 'all' ? ' is-active' : ''}" data-ticket-status-filter="all">全部 (${structuredTickets.length})</button>
        <button type="button" class="dash-seg-btn${ticketStatusFilter === 'active' ? ' is-active' : ''}" data-ticket-status-filter="active">进行中 (${activeTicketCnt})</button>
        <button type="button" class="dash-seg-btn${ticketStatusFilter === 'done' ? ' is-active' : ''}" data-ticket-status-filter="done">已完成 (${doneTicketCnt})</button>
        <button type="button" class="dash-seg-btn${ticketStatusFilter === 'failed' ? ' is-active' : ''}" data-ticket-status-filter="failed">失败/受阻 (${failedTicketCnt})</button>
      </span>
    </div>`;
    const kindOptionsHtml = Object.values(TICKET_KIND_FORM_META).map((row) => (
      `<option value="${esc(row.kind)}">${esc(row.label)}</option>`
    )).join('');
    const nextTicketsHtml = [
      `<div class="sub-card"><strong>当前寻址</strong><span class="agent-addr-pill">${esc(ticketAddr)}</span></div>`,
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
        ? `${ticketFilterBarHtml}${combinedHtml ? `<div class="timeline-list">${combinedHtml}</div>` : '<div class="muted" style="font-size:12px;">当前筛选下暂无 Ticket</div>'}`
        : '<div class="muted" style="font-size:12px;">当前作用域暂无结构化 Ticket 协作单</div>',
    ].join('');
    if (targetContentEl.dataset.lastTicketsHtml !== nextTicketsHtml) {
      if (deferIfEditing(targetContentEl, () => { void openPanel('tickets', taskId, els); })) return;
      targetContentEl.dataset.lastTicketsHtml = nextTicketsHtml;
      withPreservedScroll(targetContentEl, () => {
        targetContentEl.innerHTML = nextTicketsHtml;
      });
      targetContentEl.querySelectorAll('[data-ticket-status-filter]').forEach((btn) => {
        btn.addEventListener('click', () => {
          targetContentEl.dataset.ticketStatusFilter = btn.getAttribute('data-ticket-status-filter') || 'all';
          delete targetContentEl.dataset.lastTicketsHtml;
          void openPanel('tickets', taskId, els);
        });
      });
      targetContentEl.querySelectorAll('[data-open-review-doc]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const docPath = btn.getAttribute('data-open-review-doc') || '';
          if (docPath) {
            void openPanel('doc', { path: docPath, cwd: proj?.cwd || '' }, els);
          }
        });
      });
      targetContentEl.querySelectorAll('button[data-ticket-triage]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const tid = btn.getAttribute('data-ticket-triage');
          if (!tid) return;
          btn.disabled = true;
          try {
            await apiClient.triageTicket(tid, '人工从 Ticket 账本确认分诊');
          } catch (err) {
            window.alert(`分诊失败：${err?.message || err}`);
          }
          delete targetContentEl.dataset.lastTicketsHtml;
          await openPanel('tickets', taskId, els);
        });
      });
      targetContentEl.querySelectorAll('button[data-ticket-resolve]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const tid = btn.getAttribute('data-ticket-resolve');
          if (!tid) return;
          const resNote = window.prompt('请输入工单结案摘要（必填）：', '人工验收通过，确认结案');
          if (!resNote || !resNote.trim()) return;
          btn.disabled = true;
          try {
            await apiClient.resolveTicket(tid, resNote.trim());
          } catch (err) {
            window.alert(`结案被状态机拦截：${err?.message || err}`);
          }
          delete targetContentEl.dataset.lastTicketsHtml;
          await openPanel('tickets', taskId, els);
        });
      });
      targetContentEl.querySelectorAll('button[data-ticket-reject]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const tid = btn.getAttribute('data-ticket-reject');
          if (!tid) return;
          const reason = window.prompt('请输入驳回/关闭原因（必填）：', '人工从 Ticket 账本驳回关闭');
          if (!reason || !reason.trim()) return;
          btn.disabled = true;
          try {
            await apiClient.rejectTicket(tid, reason.trim());
          } catch (err) {
            window.alert(`驳回失败：${err?.message || err}`);
          }
          delete targetContentEl.dataset.lastTicketsHtml;
          await openPanel('tickets', taskId, els);
        });
      });
      targetContentEl.querySelectorAll('button[data-ticket-audit]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const tid = btn.getAttribute('data-ticket-audit');
          if (!tid) return;
          btn.disabled = true;
          btn.textContent = '启动审计中...';
          try {
            await apiClient.auditTicket(tid);
          } catch (err) {
            window.alert(`启动深度审计失败：${err?.message || err}`);
          }
          delete targetContentEl.dataset.lastTicketsHtml;
          await openPanel('tickets', taskId, els);
        });
      });
      const kindSelectEl = document.getElementById('panel-ticket-kind');
      const bugIdsInputEl = document.getElementById('panel-ticket-bug-ids');
      const syncTicketFormRule = () => {
        const meta = resolveTicketKindFormMeta(kindSelectEl?.value);
        if (bugIdsInputEl) {
          bugIdsInputEl.required = Boolean(meta.requireBugIds);
          bugIdsInputEl.placeholder = meta.requireBugIds
            ? '必填：关联 Bug/Feature 单号（逗号分隔）'
            : '可选：关联 Bug/Feature 单号';
        }
      };
      kindSelectEl?.addEventListener('change', syncTicketFormRule);
      syncTicketFormRule();
      document.getElementById('panel-ticket-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const errEl = document.getElementById('panel-ticket-form-error');
        const kindVal = kindSelectEl?.value || 'simple';
        const titleVal = document.getElementById('panel-ticket-title')?.value?.trim() || '';
        const descVal = document.getElementById('panel-ticket-desc')?.value?.trim() || '';
        const bugIds = String(bugIdsInputEl?.value || '')
          .split(/[,\s]+/)
          .map((s) => s.trim())
          .filter(Boolean);
        if (!titleVal) return;
        try {
          if (errEl) { errEl.style.display = 'none'; errEl.textContent = ''; }
          await apiClient.addTicket(agent.key, {
            kind: kindVal,
            title: titleVal,
            description: descVal || titleVal,
            bugIds,
          });
          targetContentEl.dataset.lastTicketsHtml = '';
          await openPanel('tickets', taskId, els);
        } catch (err) {
          if (errEl) {
            errEl.textContent = err?.message || '建单失败';
            errEl.style.display = 'block';
          }
        }
      });
    }
    return;
  }
  if (kind === 'bugs') {
    const { proj } = findCurrentSelection();
    const isGlobalScope = state.scopeType === 'global';
    const scopeProjId = isGlobalScope ? '' : (proj?.id || state.projId || '');
    targetTitleEl.textContent = `Bug / Feature 账本 · ${isGlobalScope ? '全局' : (proj?.name || '当前项目')}`;

    const qVal = targetContentEl.dataset.bugQuery || '';
    const kindFilter = targetContentEl.dataset.bugKindFilter || '';
    const statusFilter = targetContentEl.dataset.bugStatusFilter || 'open'; // 'open' (未关闭) | 'pending' (仅待处理) | 'all' (全部) | 'closed' (已关闭)
    const res = await apiClient.listBugs({
      projectId: scopeProjId,
      q: qVal,
      kind: kindFilter,
      includeClosed: true,
    });
    const allLedgerBugs = Array.isArray(res.bugs) ? res.bugs : [];
    const autoDispatchStatusMap = (res && typeof res.autoDispatchStatus === 'object' && res.autoDispatchStatus) ? res.autoDispatchStatus : {};
    const renderLiveDispatchBadge = (pid, fallbackEnabled) => {
      const st = autoDispatchStatusMap[pid];
      if (!st || !st.enabled) {
        return `<span class="muted" data-proj-auto-status="${esc(pid)}" style="font-size:11.5px;margin-left:auto;">${fallbackEnabled ? '已开启' : '默认关闭'}</span>`;
      }
      const phase = String(st.phase || '');
      const label = String(st.label || '已开启');
      const nextMs = Number(st.nextEligibleAtMs || 0);
      const inProg = Number(st.inProgressCount || 0);
      const effTarget = Number(st.effectiveThreshold || st.configuredThreshold || 10);
      const c = resolveAutoDispatchPhaseMeta(phase);
      const countdownAttr = phase === 'cooldown' && nextMs > 0 ? String(nextMs) : '';
      return `<span data-proj-auto-status="${esc(pid)}" data-auto-dispatch-live="1" data-next-eligible-ms="${countdownAttr}" data-in-progress="${String(inProg)}" data-effective-target="${String(effTarget)}" style="font-size:11.5px;margin-left:auto;padding:2px 8px;border-radius:999px;background:${c.bg};border:1px solid ${c.border};color:${c.fg};font-variant-numeric:tabular-nums;white-space:nowrap;">${esc(label)}</span>`;
    };
    const ensureAutoDispatchCountdownTicker = () => {
      if (activeAutoDispatchTimer) return;
      activeAutoDispatchTimer = setInterval(() => {
        if (state.activePanel !== 'bugs') {
          stopAutoDispatchCountdownLoop();
          return;
        }
        const nodes = document.querySelectorAll('[data-auto-dispatch-live="1"][data-next-eligible-ms]');
        const now = Date.now();
        nodes.forEach((el) => {
          const nextMs = Number(el.getAttribute('data-next-eligible-ms') || '0');
          if (!nextMs) return;
          const rem = Math.max(0, Math.ceil((nextMs - now) / 1000));
          const inProg = el.getAttribute('data-in-progress') || '0';
          const effTarget = el.getAttribute('data-effective-target') || '10';
          if (rem > 0) {
            const mm = String(Math.floor(rem / 60)).padStart(2, '0');
            const ss = String(rem % 60).padStart(2, '0');
            el.textContent = `处理中 ${inProg}/${effTarget} · 冷却中 ${mm}:${ss}`;
          } else {
            el.textContent = `处理中 ${inProg}/${effTarget} · 即将补齐`;
            el.setAttribute('data-next-eligible-ms', '');
          }
        });
      }, 1000);
    };
    const openCount = allLedgerBugs.filter((b) => !isBugClosed(b)).length;
    const pendingCount = allLedgerBugs.filter((b) => isBugPending(b)).length;
    const closedCount = allLedgerBugs.filter((b) => isBugClosed(b)).length;
    const bugCount = allLedgerBugs.filter((b) => b.kind === 'bug').length;
    const featCount = allLedgerBugs.filter((b) => b.kind === 'feature').length;

    const ledgerBugs = allLedgerBugs.filter((b) => {
      const isClosed = isBugClosed(b);
      if (statusFilter === 'open') return !isClosed;
      if (statusFilter === 'pending') return isBugPending(b);
      if (statusFilter === 'closed') return isClosed;
      return true;
    });

    if (!(state.selectedBugIds instanceof Set)) {
      state.selectedBugIds = new Set();
    }
    const validDispatchableIds = new Set(
      allLedgerBugs.filter((b) => !isBugClosed(b)).map((b) => b.bugId),
    );
    for (const id of Array.from(state.selectedBugIds)) {
      if (!validDispatchableIds.has(id)) state.selectedBugIds.delete(id);
    }

    const allProjectNodes = [
      ...(state.globalProjects || []),
      ...(state.workspaces || []).flatMap((w) => (w.projects || []).map((p) => ({
        ...p,
        _displayName: p.name || w.name || p.id,
        _ref: p,
      }))),
    ].map((p) => (p._ref ? p : { ...p, _displayName: p.name || p.id, _ref: p }));
    const automationTargets = isGlobalScope
      ? allProjectNodes.filter((p) => p.id !== 'global')
      : allProjectNodes.filter((p) => p.id === scopeProjId);

    const activeDetailRaw = String(targetContentEl.dataset.bugAutomationDetail || '').trim();
    if (activeDetailRaw) {
      const sepIdx = activeDetailRaw.indexOf(':');
      const detailMode = sepIdx > 0 ? activeDetailRaw.slice(0, sepIdx) : 'audit';
      const detailProjId = sepIdx > 0 ? activeDetailRaw.slice(sepIdx + 1) : (scopeProjId || automationTargets[0]?._ref?.id || '');
      const detailItem = allProjectNodes.find((item) => item._ref.id === detailProjId) || automationTargets[0];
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
        const detailHtml = `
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
                <label style="display:inline-flex;align-items:center;gap:6px;cursor:pointer;font-size:12.5px;">
                  <input type="checkbox" data-proj-auto-audit="${esc(pid)}"${auditOn ? ' checked' : ''} />
                  <span>开启自动启动项目审计</span>
                </label>
                <label style="display:inline-flex;align-items:center;gap:6px;color:#cbd5e1;font-size:12.5px;">
                  <span>活跃 Bug 阈值 ≤</span>
                  <input type="number" min="0" max="100" value="${esc(String(auditTh))}" data-proj-auto-audit-threshold="${esc(pid)}" style="width:60px;padding:3px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.35);background:rgba(15,23,42,0.75);color:#e2e8f0;font-size:12.5px;" />
                  <span>时自动触发</span>
                </label>
                <input type="checkbox" data-proj-auto-dispatch="${esc(pid)}"${dispOn ? ' checked' : ''} style="display:none;" />
                <input type="number" value="${esc(String(dispTh))}" data-proj-auto-dispatch-threshold="${esc(pid)}" style="display:none;" />
                <input type="number" value="${esc(String(dispCooldownMin))}" data-proj-auto-dispatch-cooldown="${esc(pid)}" style="display:none;" />
              ` : `
                <label style="display:inline-flex;align-items:center;gap:6px;cursor:pointer;font-size:12.5px;">
                  <input type="checkbox" data-proj-auto-dispatch="${esc(pid)}"${dispOn ? ' checked' : ''} />
                  <span>开启 Bug 自动补齐派发</span>
                </label>
                <label style="display:inline-flex;align-items:center;gap:6px;color:#cbd5e1;font-size:12.5px;">
                  <span>处理中 Bug &lt;</span>
                  <input type="number" min="1" max="50" value="${esc(String(dispTh))}" data-proj-auto-dispatch-threshold="${esc(pid)}" style="width:60px;padding:3px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.35);background:rgba(15,23,42,0.75);color:#e2e8f0;font-size:12.5px;" />
                  <span>条时自动补齐</span>
                </label>
                <label style="display:inline-flex;align-items:center;gap:6px;color:#cbd5e1;font-size:12.5px;">
                  <span>冷却间隔</span>
                  <input type="number" min="1" max="60" value="${esc(String(dispCooldownMin))}" data-proj-auto-dispatch-cooldown="${esc(pid)}" style="width:56px;padding:3px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.35);background:rgba(15,23,42,0.75);color:#e2e8f0;font-size:12.5px;" />
                  <span>分钟</span>
                </label>
                <input type="checkbox" data-proj-auto-audit="${esc(pid)}"${auditOn ? ' checked' : ''} style="display:none;" />
                <input type="number" value="${esc(String(auditTh))}" data-proj-auto-audit-threshold="${esc(pid)}" style="display:none;" />
              `}
              ${isAuditDetail
                ? `<span class="muted" data-proj-auto-status="${esc(pid)}" style="font-size:11.5px;margin-left:auto;">${auditOn ? '已开启' : '默认关闭'}</span>`
                : renderLiveDispatchBadge(pid, dispOn)}
            </div>

            ${isAuditDetail ? `
              <div class="sub-card" style="padding:10px 12px;line-height:1.65;font-size:12.5px;">
                <div style="font-weight:600;color:#7dd3fc;margin-bottom:6px;">一、触发条件与防重复保护</div>
                <ul style="margin:0;padding-left:18px;color:#cbd5e1;">
                  <li>开关默认为关闭；仅当显式勾选开启后，后台 30 秒巡检周期才会评估本项目。</li>
                  <li>当前项目未关闭的 Bug 数量 <strong>≤ 设定阈值</strong>（默认 2）时满足触发条件。</li>
                  <li>防抖保护：若本项目已有在途的深度审计任务（Auditor），或距离上次自动审计不足 30 分钟冷却期，系统自动跳过，不会重复拉起。</li>
                </ul>
              </div>
              <div class="sub-card" style="padding:10px 12px;line-height:1.65;font-size:12.5px;">
                <div style="font-weight:600;color:#7dd3fc;margin-bottom:6px;">二、自动深度审计涵盖的检查维度（只读独立 Auditor）</div>
                <ul style="margin:0;padding-left:18px;color:#cbd5e1;">
                  <li><strong>框架架构与规范合规</strong>：核查项目 <code>AGENTS.md</code> 硬红线、唯一 owner 边界、分层单入口/单出口、状态机不变量与控制面/业务面隔离。</li>
                  <li><strong>核心功能与稳定性缺陷</strong>：核查真实业务链路中的逻辑缺陷、并发竞态、静默吞错、异常恢复缺口与边界条件遗漏。</li>
                  <li><strong>资源与运行效率</strong>：排查内存滞留、无上限缓存、全量重复重读、未回收子进程或临时资源。</li>
                </ul>
              </div>
              <div class="sub-card" style="padding:10px 12px;line-height:1.65;font-size:12.5px;">
                <div style="font-weight:600;color:#7dd3fc;margin-bottom:6px;">三、审计产物与入账方式</div>
                <ul style="margin:0;padding-left:18px;color:#cbd5e1;">
                  <li>审计员为严格只读角色，不直接修改业务代码。</li>
                  <li>对每项有源码或日志实证确认的违规与缺陷，审计员直接调用 <code>bug.create</code> 登记到当前项目 Bug 账本（杜绝空报与重复建单），并输出本轮审计结论摘要。</li>
                </ul>
              </div>
            ` : `
              <div class="sub-card" style="padding:10px 12px;line-height:1.65;font-size:12.5px;">
                <div style="font-weight:600;color:#86efac;margin-bottom:6px;">一、派发依据（按处理中 Bug 数，不按运行任务数）</div>
                <ul style="margin:0;padding-left:18px;color:#cbd5e1;">
                  <li>开关默认为关闭；仅当显式勾选开启后，后台巡检周期才会评估本项目。</li>
                  <li>派发只看本项目当前处于 <code>in_progress</code>（正在处理中）的 Bug 条数，不再看全局运行任务数——避免显式 Agent 尚在审计与分发阶段时被误判为空闲。</li>
                  <li>当本项目 <code>in_progress</code> Bug 数 <strong>&lt; 设定阈值</strong>（默认 10 条）时，本轮仅补派差额 <code>slots = 阈值 - 当前处理中 Bug 数</code>。</li>
                </ul>
              </div>
              <div class="sub-card" style="padding:10px 12px;line-height:1.65;font-size:12.5px;">
                <div style="font-weight:600;color:#86efac;margin-bottom:6px;">二、延迟补齐与冷却防抖</div>
                <ul style="margin:0;padding-left:18px;color:#cbd5e1;">
                  <li>每次自动补派完成后，本项目立即进入冷却期（默认 <strong>5 分钟</strong>，可按项目配置 1–60 分钟）。</li>
                  <li>冷却期内即使 <code>in_progress</code> 仍存在缺口，系统也不会重复触发派发，给显式 Agent 留足审计、拆分与分发时间，防止在缺口内循环拉满派发队列。</li>
                  <li>若全局模型池处于故障（Outage）状态则自动暂停；处于降级（Degraded）状态时自动限流至最多维持 1 条处理中。</li>
                </ul>
              </div>
              <div class="sub-card" style="padding:10px 12px;line-height:1.65;font-size:12.5px;">
                <div style="font-weight:600;color:#86efac;margin-bottom:6px;">三、筛选排序与闭环链路</div>
                <ul style="margin:0;padding-left:18px;color:#cbd5e1;">
                  <li>只选取本项目状态为 <code>open</code> 或 <code>reopened</code> 的待处理单据，严格按 <strong>P0 → P1 → P2 → P3</strong> 排序。</li>
                  <li>调用标准 <code>dispatch_bugs_to_explicit</code> 创建结构化 Ticket 并将 Bug 置为 <code>in_progress</code>，唤醒本项目显式负责人 Agent 按架构标准审计分发并推进闭环。</li>
                </ul>
              </div>
            `}
          </div>
        `;
        targetContentEl.innerHTML = detailHtml;
        delete targetContentEl.dataset.lastBugsSig;
        targetContentEl.querySelector('[data-bug-automation-back]')?.addEventListener('click', () => {
          delete targetContentEl.dataset.bugAutomationDetail;
          delete targetContentEl.dataset.lastBugsSig;
          void openPanel('bugs', taskId, els);
        });
        targetContentEl.querySelectorAll('[data-open-automation-detail]').forEach((btn) => {
          btn.addEventListener('click', () => {
            targetContentEl.dataset.bugAutomationDetail = btn.getAttribute('data-open-automation-detail') || '';
            void openPanel('bugs', taskId, els);
          });
        });
        const row = targetContentEl.querySelector('[data-bug-automation-row]');
        if (row) {
          const auditCb = row.querySelector(`[data-proj-auto-audit="${pid}"]`);
          const auditNum = row.querySelector(`[data-proj-auto-audit-threshold="${pid}"]`);
          const dispCb = row.querySelector(`[data-proj-auto-dispatch="${pid}"]`);
          const dispNum = row.querySelector(`[data-proj-auto-dispatch-threshold="${pid}"]`);
          const dispCooldownNum = row.querySelector(`[data-proj-auto-dispatch-cooldown="${pid}"]`);
          const statusEl = row.querySelector(`[data-proj-auto-status="${pid}"]`);
          const saveAutomation = async () => {
            const cooldownMin = Math.max(1, Math.min(60, Number.parseInt(dispCooldownNum?.value || '5', 10) || 5));
            const payload = {
              autoAuditEnabled: Boolean(auditCb?.checked),
              autoAuditBugThreshold: Math.max(0, Math.min(100, Number.parseInt(auditNum?.value || '2', 10) || 0)),
              autoDispatchBugsEnabled: Boolean(dispCb?.checked),
              autoDispatchIdleThreshold: Math.max(1, Math.min(50, Number.parseInt(dispNum?.value || '10', 10) || 10)),
              autoDispatchCooldownSecs: cooldownMin * 60,
            };
            if (statusEl) statusEl.textContent = '保存中...';
            try {
              const r = await apiClient.updateProject(pid, payload);
              const updated = r?.project;
              p.autoAuditEnabled = Boolean(updated?.autoAuditEnabled ?? payload.autoAuditEnabled);
              p.autoAuditBugThreshold = Number(updated?.autoAuditBugThreshold ?? payload.autoAuditBugThreshold);
              p.autoDispatchBugsEnabled = Boolean(updated?.autoDispatchBugsEnabled ?? payload.autoDispatchBugsEnabled);
              p.autoDispatchIdleThreshold = Number(updated?.autoDispatchIdleThreshold ?? payload.autoDispatchIdleThreshold);
              p.autoDispatchCooldownSecs = Number(updated?.autoDispatchCooldownSecs ?? payload.autoDispatchCooldownSecs);
              if (statusEl) {
                statusEl.textContent = (isAuditDetail ? p.autoAuditEnabled : p.autoDispatchBugsEnabled)
                  ? '已保存 · 正在评估…'
                  : '已保存 · 已关闭';
              }
              window.setTimeout(() => {
                delete targetContentEl.dataset.lastBugsSig;
                void openPanel('bugs', taskId, els);
              }, 600);
            } catch (err) {
              if (statusEl) statusEl.textContent = `保存失败：${err?.message || 'error'}`;
            }
          };
          auditCb?.addEventListener('change', saveAutomation);
          auditNum?.addEventListener('change', saveAutomation);
          dispCb?.addEventListener('change', saveAutomation);
          dispNum?.addEventListener('change', saveAutomation);
          dispCooldownNum?.addEventListener('change', saveAutomation);
        }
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
        <span style="display:inline-flex;align-items:center;gap:5px;">
          <input type="checkbox" data-proj-auto-audit="${esc(pid)}"${auditOn ? ' checked' : ''} style="cursor:pointer;" />
          <button type="button" class="subtle-btn" data-open-automation-detail="audit:${esc(pid)}" title="点击查看自动深度审计的触发规则、检查维度与产出说明" style="padding:1px 6px;font-size:12px;">自动启动项目审计 ›</button>
        </span>
        <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;">
          <span>活跃 Bug ≤</span>
          <input type="number" min="0" max="100" value="${esc(String(auditTh))}" data-proj-auto-audit-threshold="${esc(pid)}" style="width:52px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" />
          <span>时触发</span>
        </label>
        <span style="color:rgba(148,163,184,0.35);">|</span>
        <span style="display:inline-flex;align-items:center;gap:5px;">
          <input type="checkbox" data-proj-auto-dispatch="${esc(pid)}"${dispOn ? ' checked' : ''} style="cursor:pointer;" />
          <button type="button" class="subtle-btn" data-open-automation-detail="dispatch:${esc(pid)}" title="点击查看 Bug 自动补齐派发的处理中阈值、冷却间隔与派发链路" style="padding:1px 6px;font-size:12px;">Bug 自动补齐派发 ›</button>
        </span>
        <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;">
          <span>处理中 Bug &lt;</span>
          <input type="number" min="1" max="50" value="${esc(String(dispTh))}" data-proj-auto-dispatch-threshold="${esc(pid)}" style="width:52px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" />
          <span>时补齐</span>
        </label>
        <label style="display:inline-flex;align-items:center;gap:4px;color:#94a3b8;">
          <span>冷却</span>
          <input type="number" min="1" max="60" value="${esc(String(dispCooldownMin))}" data-proj-auto-dispatch-cooldown="${esc(pid)}" style="width:48px;padding:2px 6px;border-radius:6px;border:1px solid rgba(148,163,184,0.3);background:rgba(15,23,42,0.65);color:#e2e8f0;font-size:12px;" />
          <span>分钟</span>
        </label>
        ${renderLiveDispatchBadge(pid, auditOn || dispOn)}
      </div>`;
    };
    const automationPanelHtml = automationTargets.length > 0
      ? `<div class="sub-card" style="margin-bottom:8px;padding:8px 10px;" data-bug-automation-panel="1">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;">
            <strong style="font-size:12.5px;color:#93c5fd;">自动审计与 Bug 自动开发开关（按项目配置 · 默认关闭）</strong>
            <span class="muted" style="font-size:11px;">修改即时保存</span>
          </div>
          ${automationTargets.map(renderAutomationRow).join('')}
        </div>`
      : '';

    const nextBugSig = [
      scopeProjId,
      kindFilter,
      statusFilter,
      qVal,
      ...automationTargets.map((item) => {
        const p = item._ref;
        const st = autoDispatchStatusMap[p.id];
        return `${p.id}:${p.autoAuditEnabled ? 1 : 0}:${p.autoAuditBugThreshold ?? 2}:${p.autoDispatchBugsEnabled ? 1 : 0}:${p.autoDispatchIdleThreshold ?? 10}:${p.autoDispatchCooldownSecs ?? 300}:${st ? `${st.phase}:${st.inProgressCount}:${st.effectiveThreshold}:${Math.floor((st.cooldownRemainingSecs || 0) / 10)}` : ''}`;
      }),
      ...ledgerBugs.map((b) => `${b.bugId}:${b.status}:${(b.linkedTicketIds || []).join(',')}:${b.reopenCount || 0}`),
    ].join('\u001e');
    if (
      targetContentEl.querySelector('.bug-toolbar')
      && targetContentEl.dataset.lastBugsSig === nextBugSig
    ) {
      return;
    }
    const prevBugScrollTop = targetContentEl.scrollTop || 0;

    const toolbarHtml = `
      ${automationPanelHtml}
      <div class="sub-card bug-toolbar">
        <div class="bug-summary-line">
          <span>共 <strong>${allLedgerBugs.length}</strong> 条 · 未关闭 <strong>${openCount}</strong> · 已关闭 ${closedCount} · Bug ${bugCount} · Feature ${featCount}</span>
          <div class="bug-filter-pills">
            <button type="button" class="subtle-btn ${kindFilter === '' ? 'is-active' : ''}" data-bug-filter-kind="">全部类型</button>
            <button type="button" class="subtle-btn ${kindFilter === 'bug' ? 'is-active' : ''}" data-bug-filter-kind="bug">Bug</button>
            <button type="button" class="subtle-btn ${kindFilter === 'feature' ? 'is-active' : ''}" data-bug-filter-kind="feature">Feature</button>
          </div>
        </div>
        <div class="bug-filter-pills" style="margin-top:6px;display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <span class="task-meta">状态筛选：</span>
          <button type="button" class="subtle-btn ${statusFilter === 'open' ? 'is-active' : ''}" data-bug-filter-status="open">未关闭（${openCount}）</button>
          <button type="button" class="subtle-btn ${statusFilter === 'pending' ? 'is-active' : ''}" data-bug-filter-status="pending">仅 Open（${pendingCount}）</button>
          <button type="button" class="subtle-btn ${statusFilter === 'all' ? 'is-active' : ''}" data-bug-filter-status="all">全部（${allLedgerBugs.length}）</button>
          <button type="button" class="subtle-btn ${statusFilter === 'closed' ? 'is-active' : ''}" data-bug-filter-status="closed">已关闭（${closedCount}）</button>
        </div>
        <form class="waiting-form" id="panel-bug-search-form" style="margin-top:6px;">
          <input type="text" id="panel-bug-search-input" value="${esc(qVal)}" placeholder="按关键词、ID 或文件路径查重（含已关闭历史）..." />
          <button type="submit" class="subtle-btn">查询</button>
        </form>
        <form class="bug-create-form" id="panel-bug-create-form">
          <select id="panel-bug-kind" class="bug-select">
            <option value="bug">Bug（缺陷/异常）</option>
            <option value="feature">Feature（新需求）</option>
          </select>
          <select id="panel-bug-severity" class="bug-select" title="重要程度优先级">
            <option value="p0">P0 · 紧急阻断</option>
            <option value="p1">P1 · 重要缺陷</option>
            <option value="p2" selected>P2 · 一般问题</option>
            <option value="p3">P3 · 轻微优化</option>
          </select>
          <input type="text" id="panel-bug-title" placeholder="标题..." required />
          <input type="text" id="panel-bug-desc" placeholder="描述或复现路径（可选）" />
          <button type="submit" class="send-btn">登记</button>
        </form>
      </div>
    `;

    const resolveBugSeverity = (b) => {
      const raw = String(b?.severity || '').trim().toLowerCase();
      if (['p0', 'p1', 'p2', 'p3'].includes(raw)) return raw;
      const upper = String(b?.title || '').toUpperCase();
      for (const lv of ['P0', 'P1', 'P2', 'P3']) {
        if (upper.includes(`[${lv}]`)) return lv.toLowerCase();
      }
      return 'p2';
    };
    const bugSeverityRank = (b) => ({ p0: 0, p1: 1, p2: 2, p3: 3 }[resolveBugSeverity(b)] ?? 4);
    const sortedLedgerBugs = [...ledgerBugs].sort((a, b) => {
      const diff = bugSeverityRank(a) - bugSeverityRank(b);
      if (diff !== 0) return diff;
      return String(b?.updatedAt || '').localeCompare(String(a?.updatedAt || ''));
    });

    const statusLabelMap = {
      open: '待处理',
      in_progress: '处理中',
      reopened: '已重开',
      resolved: '已解决',
      closed: '已关闭',
    };
    const dispatchableBugs = sortedLedgerBugs.filter((b) => isBugDispatchable(b));
    const top5Count = Math.min(5, dispatchableBugs.length);
    const batchBarHtml = dispatchableBugs.length > 0
      ? `
        <div class="bug-batch-bar" style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;padding:8px 10px;margin-bottom:8px;border-radius:8px;background:var(--surface);border:1px solid var(--divider);">
          <div style="display:inline-flex;align-items:center;gap:8px;flex-wrap:wrap;">
            <label style="display:inline-flex;align-items:center;gap:6px;font-size:12px;cursor:pointer;color:var(--text);">
              <input type="checkbox" id="bug-select-all-chk" />
              <span>全选待派发（${dispatchableBugs.length} 项）</span>
            </label>
            <button type="button" class="subtle-btn" id="bug-select-top5-btn" title="跳过处理中与已关闭项，按 P0→P1→P2→P3 自动选中前 ${top5Count} 项待派发 Bug">⚡ 选中前 ${top5Count} 项</button>
          </div>
          <div style="display:inline-flex;align-items:center;gap:8px;">
            <span class="task-meta" id="bug-selected-count">已选 0 项</span>
            <button type="button" class="send-btn" id="bug-batch-dispatch-btn" disabled>批量派发处理</button>
          </div>
        </div>
      `
      : '';
    const listHtml = sortedLedgerBugs.length === 0
      ? '<div class="msg system">当前范围暂无匹配的 Bug / Feature 记录。</div>'
      : `${batchBarHtml}<div class="bug-ledger-list">${sortedLedgerBugs.map((b) => {
          const isClosed = isBugClosed(b);
          const isInProgress = isBugInProgress(b);
          const sev = resolveBugSeverity(b);
          const sevBadge = `<span class="bug-sev-pill is-${esc(sev)}">${esc(sev.toUpperCase())}</span>`;
          const kindBadge = b.kind === 'feature'
            ? '<span class="bug-kind-pill is-feat">FEAT</span>'
            : '<span class="bug-kind-pill is-bug">BUG</span>';
          const stBadge = `<span class="bug-status-pill is-${esc(b.status)}">${esc(statusLabelMap[b.status] || b.status)}</span>`;
          const reopenPill = b.reopenCount > 0 ? `<span class="bug-reopen-pill">重开 ${b.reopenCount} 次</span>` : '';
          const ticketPills = Array.isArray(b.linkedTicketIds) && b.linkedTicketIds.length > 0
            ? `<div class="bug-ticket-links">关联 Ticket：${b.linkedTicketIds.map((tid) => `<span class="bug-tkt-chip">${esc(tid)}</span>`).join('')}</div>`
            : '';
          const lastEvidence = Array.isArray(b.evidence) && b.evidence.length > 0
            ? `<div class="bug-evidence-line card-clamp-2" title="点击展开或收起全文">最近记录：${esc(b.evidence[b.evidence.length - 1])}</div>`
            : '';
          const selectChk = (!isClosed && !isInProgress)
            ? `<input type="checkbox" class="bug-select-chk" data-bug-chk="${esc(b.bugId)}" aria-label="选择 ${esc(b.bugId)}" ${state.selectedBugIds.has(b.bugId) ? 'checked' : ''} style="margin-right:4px;cursor:pointer;" />`
            : '';
          const bugAuditTasks = sortNewestFirst(
            (Array.isArray(state.allTasks) ? state.allTasks : []).filter((t) => {
              if (!t || t.archived || t.subagentRole !== 'auditor') return false;
              const matchId = Array.isArray(t.bugIds) && t.bugIds.includes(b.bugId);
              const matchTitle = String(t.title || '').includes(b.bugId);
              return matchId || matchTitle;
            }),
          );
          const latestAudit = bugAuditTasks[0] || null;
          const auditRunning = latestAudit && isTaskActiveRun(latestAudit);
          const auditDone = Boolean(latestAudit && isTaskSucceeded(latestAudit));
          const auditSummary = String(latestAudit?.checkpoint?.summary || latestAudit?.resultSummary || '').trim();
          const auditPanelHtml = auditRunning
            ? `<div class="muted" style="margin-top:6px;padding:7px 9px;border-radius:7px;border:1px solid rgba(56,189,248,0.35);background:rgba(56,189,248,0.08);font-size:11.5px;display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
                <span>🔍 深度审计进行中（Auditor 模型正在核查真实源码与效果）...</span>
                <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(latestAudit.taskId)}" data-agent-key="${esc(latestAudit.agentKey || '')}" data-proj-id="${esc(b.projectId || '')}">查看进度 →</button>
              </div>`
            : (auditDone
              ? `<div style="margin-top:6px;padding:8px 10px;border-radius:7px;border:1px solid rgba(56,189,248,0.4);background:rgba(56,189,248,0.08);font-size:11.5px;">
                  <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;flex-wrap:wrap;margin-bottom:4px;">
                    <strong style="color:#7dd3fc;">🔍 深度审计报告</strong>
                    <span style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">
                      <button type="button" class="subtle-btn" data-jump-implicit-runtime="${esc(latestAudit.taskId)}" data-agent-key="${esc(latestAudit.agentKey || '')}" data-proj-id="${esc(b.projectId || '')}">查看完整报告 →</button>
                      <button type="button" class="subtle-btn danger-btn" data-bug-audit-rework="${esc(latestAudit.taskId)}" data-bug-id="${esc(b.bugId)}" title="审计未通过时：重开该 Bug 并将深度审计报告直接发给项目显式 Agent 整改；审计通过则无需打回">打回显式 Agent 整改</button>
                    </span>
                  </div>
                  ${auditSummary ? `<div class="card-clamp-2" style="color:var(--text);" title="点击展开或收起全文">${esc(auditSummary)}</div>` : '<div class="muted">审计已完成，点击「查看完整报告」查看详情；如审计通过保持关闭即可。</div>'}
                </div>`
              : '');
          return `
            <article class="bug-ledger-card ${isClosed ? 'is-closed' : ''}">
              <div class="bug-card-head">
                <div class="bug-card-left">
                  ${selectChk}
                  ${sevBadge}
                  ${kindBadge}
                  <code class="bug-id-code">${esc(b.bugId)}</code>
                  ${stBadge}
                  ${reopenPill}
                  <strong class="bug-card-title">${esc(b.title)}</strong>
                </div>
                <div class="bug-card-actions" style="display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;">
                  ${renderOpButtons(b, [
                    {
                      op: 'dispatch_ticket',
                      label: isInProgress ? '再次派发' : '派发处理',
                      cls: isInProgress ? 'subtle-btn' : 'send-btn',
                      attrs: `data-bug-dispatch="${esc(b.bugId)}"`,
                      title: '派发给本项目显式 Agent，并分配独立隐式 Agent 执行修复',
                    },
                    {
                      op: 'close',
                      label: '关闭',
                      cls: 'subtle-btn',
                      attrs: `data-bug-close="${esc(b.bugId)}"`,
                    },
                    {
                      op: 'audit',
                      label: auditRunning ? '深度审计中...' : (auditDone ? '重新深度审计' : '深度审计'),
                      cls: 'subtle-btn',
                      attrs: `data-bug-audit="${esc(b.bugId)}"`,
                      disabled: auditRunning,
                      title: '使用深度审计模型（Auditor）核查该已解决 Bug 的真实修复效果',
                    },
                    {
                      op: 'reopen',
                      label: '重新打开',
                      cls: 'subtle-btn',
                      attrs: `data-bug-reopen="${esc(b.bugId)}"`,
                    },
                  ])}
                </div>
              </div>
              ${b.description && b.description !== b.title ? `<div class="bug-card-desc card-clamp-2" title="点击展开或收起全文">${esc(b.description)}</div>` : ''}
              ${b.resolution ? `<div class="bug-card-res card-clamp-2" title="点击展开或收起全文">结案说明：${esc(b.resolution)}</div>` : ''}
              ${lastEvidence}
              ${ticketPills}
              ${auditPanelHtml}
            </article>
          `;
        }).join('')}</div>`;

    if (deferIfEditing(targetContentEl, () => { void openPanel('bugs', taskId, els); })) return;
    targetContentEl.innerHTML = toolbarHtml + listHtml;
    targetContentEl.dataset.lastBugsSig = nextBugSig;
    targetContentEl.scrollTop = prevBugScrollTop;

    const syncBatchSelectionUi = () => {
      const chks = Array.from(targetContentEl.querySelectorAll('input.bug-select-chk'));
      const checkedIds = [];
      for (const c of chks) {
        const bid = c.getAttribute('data-bug-chk');
        if (!bid) continue;
        if (c.checked) {
          state.selectedBugIds.add(bid);
          checkedIds.push(bid);
        } else {
          state.selectedBugIds.delete(bid);
        }
      }
      const countEl = document.getElementById('bug-selected-count');
      const batchBtn = document.getElementById('bug-batch-dispatch-btn');
      const allChk = document.getElementById('bug-select-all-chk');
      if (countEl) countEl.textContent = `已选 ${checkedIds.length} 项`;
      if (batchBtn) {
        batchBtn.disabled = checkedIds.length === 0;
        batchBtn.textContent = checkedIds.length > 0 ? `批量派发处理（${checkedIds.length} 项）` : '批量派发处理';
      }
      if (allChk) {
        allChk.checked = chks.length > 0 && checkedIds.length === chks.length;
        allChk.indeterminate = checkedIds.length > 0 && checkedIds.length < chks.length;
      }
      return checkedIds;
    };
    syncBatchSelectionUi();

    document.getElementById('bug-select-all-chk')?.addEventListener('change', (ev) => {
      const checked = Boolean(ev.target?.checked);
      targetContentEl.querySelectorAll('input.bug-select-chk').forEach((c) => { c.checked = checked; });
      syncBatchSelectionUi();
    });
    document.getElementById('bug-select-top5-btn')?.addEventListener('click', () => {
      const chks = Array.from(targetContentEl.querySelectorAll('input.bug-select-chk'));
      chks.forEach((c, idx) => { c.checked = idx < 5; });
      syncBatchSelectionUi();
    });
    targetContentEl.querySelectorAll('input.bug-select-chk').forEach((chk) => {
      chk.addEventListener('change', syncBatchSelectionUi);
    });
    document.getElementById('bug-batch-dispatch-btn')?.addEventListener('click', async () => {
      const ids = syncBatchSelectionUi();
      if (ids.length === 0) return;
      const batchBtn = document.getElementById('bug-batch-dispatch-btn');
      if (batchBtn) {
        batchBtn.disabled = true;
        batchBtn.textContent = `派发中（${ids.length} 项）...`;
      }
      try {
        const res = await apiClient.dispatchBugs(ids);
        if (res && res.errorCount > 0 && res.dispatchedCount === 0) {
          window.alert(`派发失败：${(res.errors || []).map((e) => `${e.bugId}: ${e.error}`).join('\n')}`);
        } else {
          for (const id of ids) state.selectedBugIds.delete(id);
        }
      } catch (err) {
        window.alert(`批量派发失败：${err?.message || err}`);
      }
      delete targetContentEl.dataset.lastBugsSig;
      await openPanel('bugs', taskId, els);
    });
    targetContentEl.querySelectorAll('button[data-bug-dispatch]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const bid = btn.getAttribute('data-bug-dispatch');
        if (!bid) return;
        const orig = btn.textContent;
        btn.disabled = true;
        btn.textContent = '派发中...';
        try {
          const res = await apiClient.dispatchBugOp(bid);
          if (res && res.errorCount > 0 && res.dispatchedCount === 0) {
            const firstErr = res.errors?.[0]?.error || '派发失败';
            window.alert(`派发失败：${firstErr}`);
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
      });
    });

    targetContentEl.querySelectorAll('button[data-bug-filter-kind]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        targetContentEl.dataset.bugKindFilter = btn.getAttribute('data-bug-filter-kind') || '';
        await openPanel('bugs', taskId, els);
      });
    });
    targetContentEl.querySelectorAll('button[data-bug-filter-status]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        targetContentEl.dataset.bugStatusFilter = btn.getAttribute('data-bug-filter-status') || 'open';
        await openPanel('bugs', taskId, els);
      });
    });
    document.getElementById('panel-bug-search-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      targetContentEl.dataset.bugQuery = document.getElementById('panel-bug-search-input')?.value.trim() || '';
      await openPanel('bugs', taskId, els);
    });
    document.getElementById('panel-bug-create-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const kindVal = document.getElementById('panel-bug-kind')?.value || 'bug';
      const sevVal = document.getElementById('panel-bug-severity')?.value || 'p2';
      const titleVal = document.getElementById('panel-bug-title')?.value.trim() || '';
      const descVal = document.getElementById('panel-bug-desc')?.value.trim() || '';
      if (!titleVal) return;
      await apiClient.createBug({
        projectId: scopeProjId || undefined,
        kind: kindVal,
        severity: sevVal,
        title: titleVal,
        description: descVal || titleVal,
        source: 'user',
      });
      await openPanel('bugs', taskId, els);
    });
    targetContentEl.querySelectorAll('button[data-bug-audit]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const bid = btn.getAttribute('data-bug-audit');
        if (!bid) return;
        btn.disabled = true;
        btn.textContent = '启动深度审计中...';
        try {
          const res = await apiClient.auditBug(bid);
          const rtTask = res?.task?.snapshot || res?.task;
          if (rtTask?.taskId) {
            btn.textContent = '深度审计中...';
            if (typeof refreshAll === 'function') await refreshAll();
            await openPanel('bugs', taskId, els);
          } else {
            btn.disabled = false;
            btn.textContent = '深度审计';
          }
        } catch {
          btn.disabled = false;
          btn.textContent = '深度审计';
        }
      });
    });
    targetContentEl.querySelectorAll('button[data-bug-audit-rework]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const auditTaskId = btn.getAttribute('data-bug-audit-rework');
        const bid = btn.getAttribute('data-bug-id');
        if (!auditTaskId) return;
        btn.disabled = true;
        btn.textContent = '打回显式 Agent 中...';
        try {
          if (bid) {
            await apiClient.reopenBug(bid, `深度审计未通过（${auditTaskId}），已打回项目显式 Agent 整改`).catch(() => {});
          }
          await apiClient.reworkFromAudit(auditTaskId, `来自 Bug ${bid || ''} 深度审计打回整改`);
          if (typeof refreshAll === 'function') await refreshAll();
          await openPanel('bugs', taskId, els);
        } catch {
          btn.disabled = false;
          btn.textContent = '打回显式 Agent 整改';
        }
      });
    });
    targetContentEl.querySelectorAll('button[data-bug-reopen]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const bid = btn.getAttribute('data-bug-reopen');
        if (!bid) return;
        btn.disabled = true;
        await apiClient.reopenBug(bid, '人工从 Bug 账本重新打开');
        await openPanel('bugs', taskId, els);
      });
    });
    targetContentEl.querySelectorAll('button[data-bug-close]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const bid = btn.getAttribute('data-bug-close');
        if (!bid) return;
        btn.disabled = true;
        await apiClient.updateBug(bid, { status: 'closed', resolution: '人工确认关闭' });
        await openPanel('bugs', taskId, els);
      });
    });
    targetContentEl.querySelectorAll('[data-open-automation-detail]').forEach((btn) => {
      btn.addEventListener('click', (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        targetContentEl.dataset.bugAutomationDetail = btn.getAttribute('data-open-automation-detail') || '';
        delete targetContentEl.dataset.lastBugsSig;
        void openPanel('bugs', taskId, els);
      });
    });
    targetContentEl.querySelectorAll('[data-bug-automation-row]').forEach((row) => {
      const pid = row.getAttribute('data-bug-automation-row');
      if (!pid) return;
      const auditCb = row.querySelector(`[data-proj-auto-audit="${pid}"]`);
      const auditNum = row.querySelector(`[data-proj-auto-audit-threshold="${pid}"]`);
      const dispCb = row.querySelector(`[data-proj-auto-dispatch="${pid}"]`);
      const dispNum = row.querySelector(`[data-proj-auto-dispatch-threshold="${pid}"]`);
      const dispCooldownNum = row.querySelector(`[data-proj-auto-dispatch-cooldown="${pid}"]`);
      const statusEl = row.querySelector(`[data-proj-auto-status="${pid}"]`);
      const saveAutomation = async () => {
        const cooldownMin = Math.max(1, Math.min(60, Number.parseInt(dispCooldownNum?.value || '5', 10) || 5));
        const payload = {
          autoAuditEnabled: Boolean(auditCb?.checked),
          autoAuditBugThreshold: Math.max(0, Math.min(100, Number.parseInt(auditNum?.value || '2', 10) || 0)),
          autoDispatchBugsEnabled: Boolean(dispCb?.checked),
          autoDispatchIdleThreshold: Math.max(1, Math.min(50, Number.parseInt(dispNum?.value || '10', 10) || 10)),
          autoDispatchCooldownSecs: cooldownMin * 60,
        };
        if (statusEl) statusEl.textContent = '保存中...';
        try {
          const r = await apiClient.updateProject(pid, payload);
          const updated = r?.project;
          const found = allProjectNodes.find((item) => item._ref.id === pid)?._ref;
          if (found) {
            found.autoAuditEnabled = Boolean(updated?.autoAuditEnabled ?? payload.autoAuditEnabled);
            found.autoAuditBugThreshold = Number(updated?.autoAuditBugThreshold ?? payload.autoAuditBugThreshold);
            found.autoDispatchBugsEnabled = Boolean(updated?.autoDispatchBugsEnabled ?? payload.autoDispatchBugsEnabled);
            found.autoDispatchIdleThreshold = Number(updated?.autoDispatchIdleThreshold ?? payload.autoDispatchIdleThreshold);
            found.autoDispatchCooldownSecs = Number(updated?.autoDispatchCooldownSecs ?? payload.autoDispatchCooldownSecs);
          }
          if (statusEl) {
            statusEl.textContent = (payload.autoAuditEnabled || payload.autoDispatchBugsEnabled)
              ? '已保存 · 正在评估…'
              : '已保存 · 已关闭';
          }
          window.setTimeout(() => {
            delete targetContentEl.dataset.lastBugsSig;
            void openPanel('bugs', taskId, els);
          }, 600);
        } catch (err) {
          if (statusEl) statusEl.textContent = `保存失败：${err?.message || 'error'}`;
        }
      };
      auditCb?.addEventListener('change', saveAutomation);
      auditNum?.addEventListener('change', saveAutomation);
      dispCb?.addEventListener('change', saveAutomation);
      dispNum?.addEventListener('change', saveAutomation);
      dispCooldownNum?.addEventListener('change', saveAutomation);
    });
    ensureAutoDispatchCountdownTicker();
    return;
  }

  const { proj } = findCurrentSelection();
  const isBoardKind = kind === 'board';
  const designQueryProjId = agent.role === 'ceo' ? '' : (proj?.id || state.projId || '');
  const [agentState, designsRes, ceoCompletedSlice] = await Promise.all([
    apiClient.getAgentState(agent.key, isBoardKind ? { completedLimit: 30 } : {}),
    isBoardKind
      ? apiClient.listDesigns(designQueryProjId).catch(() => ({ designs: [] }))
      : Promise.resolve(null),
    isBoardKind && agent.role === 'ceo'
      ? apiClient.getTasks({ statusGroup: 'completed', limit: 30, offset: 0 }).catch(() => null)
      : Promise.resolve(null),
  ]);
  if (isBoardKind) {
    const extraTasks = [
      ...(Array.isArray(agentState?.tasks) ? agentState.tasks : []),
      ...(Array.isArray(ceoCompletedSlice?.tasks) ? ceoCompletedSlice.tasks : []),
    ];
    if (extraTasks.length > 0) {
      commitUiStateDelta(state, 'task_patch', { tasks: extraTasks });
    }
  }
  const currentAddr = resolveAgentAddress(agent.key, state);
  const sessionHeader = `<div class="sub-card"><strong>当前寻址</strong><span class="agent-addr-pill">${esc(currentAddr)}</span></div>`;
  if (isBoardKind) {
    const designs = Array.isArray(designsRes?.designs) ? designsRes.designs : [];
    if (!state.designsByProject) state.designsByProject = new Map();
    state.designsByProject.set(designQueryProjId || 'global', designs);
    const completedSliceMeta = agent.role === 'ceo'
      ? {
          total: Number(ceoCompletedSlice?.total || 0),
          hasMore: Boolean(ceoCompletedSlice?.hasMore),
          projectId: '',
        }
      : {
          total: Number(agentState?.completedTotal || 0),
          hasMore: Boolean(agentState?.hasMoreCompleted),
          projectId: designQueryProjId,
        };
    renderBoardView({
      targetTitleEl,
      targetContentEl,
      agent,
      agentState,
      sessionHeader,
      currentAddr,
      designs,
      proj,
      completedSliceMeta,
      openPanel: (k, t) => openPanel(k, t, els),
      closePanel: () => closePanel(els),
    });
  } else if (kind === 'inbox') {
    targetTitleEl.textContent = `收件箱与通讯投递 · ${agent.name}`;
    const machine = resolveMachineName(state);
    const allAgents = [
      ...state.globalProjects.flatMap((p) => p.agents.map((a) => ({
        label: formatAgentAddress({ machine, projectName: p.name || p.id, agentName: a.name }),
        key: a.key,
      }))),
      ...state.workspaces.flatMap((w) => w.projects.flatMap((p) => p.agents.map((a) => ({
        label: formatAgentAddress({ machine, projectName: p.name || w.name || p.id, agentName: a.name }),
        key: a.key,
      })))),
    ].filter((a) => a.key !== agent.key);
    const items = sortNewestFirst(
      (agentState.inbox || []).filter((m) => m.kind !== 'memory.pending_approval'),
      (m) => m.ts || m.data?.createdAt || m.data?.ts,
      (m) => m.seq || 0,
    );
    const inboxListHtml = items.length === 0
      ? '<div class="msg system">收件箱为空</div>'
      : `<div class="timeline-list">${items.map((m) => {
          const subject = m.data?.subject || (m.kind === 'patrol.tick' ? '周期巡检回执' : '消息');
          const rawBody = m.data?.body || m.data?.prompt || '';
          const timeLabel = formatTimelineTime(m.ts || m.data?.createdAt || m.data?.ts);
          const fromKey = m.data?.from || m.data?.fromAgentKey || '';
          const fromAddr = fromKey ? resolveAgentAddress(fromKey, state) : '';
          return `<div class="sub-card timeline-item inbox-msg-card">
            <div class="inbox-msg-head">
              <strong>${esc(subject)}</strong>
              <span class="inbox-msg-meta">
                ${fromAddr ? `<span class="board-role-pill">${esc(fromAddr)}</span>` : ''}
                ${timeLabel ? `<span class="timeline-time-pill">${esc(timeLabel)}</span>` : ''}
              </span>
            </div>
            <div class="md-body inbox-msg-body card-clamp-2" title="点击展开或收起全文">${renderMarkdown(formatInboxBodyMarkdown(rawBody))}</div>
          </div>`;
        }).join('')}</div>`;
    const nextInboxHtml = [
      sessionHeader,
      `<form class="sub-card" id="panel-comm-form">
        <strong>向其他 Agent 投递消息（寻址格式：machine.项目.名字）</strong>
        <select id="comm-target" style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;">${allAgents.map((a) => `<option value="${esc(a.key)}">${esc(a.label)}</option>`).join('')}</select>
        <input id="comm-body" type="text" placeholder="输入消息内容..." style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;" required />
        <button type="submit" class="send-btn">投递</button>
        <div id="comm-feedback" class="task-meta"></div>
      </form>`,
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
  } else if (kind === 'patrol') {
    const globalProj = (state.globalProjects || [])[0] || null;
    const globalProjId = globalProj?.id || '';
    const ceoAgentKey = globalProj?.agents?.find((a) => a.role === 'ceo')?.key || globalProj?.agents?.[0]?.key || '';
    const projectId = proj?.id || globalProjId;
    const isGlobalProj = !projectId || (globalProjId && projectId === globalProjId);
    const projExplicitKey = proj?.agents?.find((a) => a.role === 'explicit' || a.role === 'ceo')?.key || agent?.key || ceoAgentKey;
    const defaultDeliverTarget = isGlobalProj ? ceoAgentKey : projExplicitKey;
    targetTitleEl.textContent = `巡检任务 · ${proj?.name || agent.name}`;
    const patrolRes = await apiClient.listPatrolJobs(projectId).catch(() => ({ jobs: [] }));
    const jobs = Array.isArray(patrolRes?.jobs) ? patrolRes.jobs : [];
    const browserTz = (() => {
      try { return Intl.DateTimeFormat().resolvedOptions().timeZone || 'Asia/Shanghai'; } catch { return 'Asia/Shanghai'; }
    })();
    const tzChoices = Array.from(new Set([
      browserTz,
      'Asia/Shanghai',
      'America/Los_Angeles',
      'America/New_York',
      'Europe/London',
      'Asia/Tokyo',
      'UTC',
    ]));
    const deliverOptions = [];
    if (defaultDeliverTarget) {
      deliverOptions.push({
        key: defaultDeliverTarget,
        label: isGlobalProj
          ? `默认：全局 CEO (${defaultDeliverTarget})`
          : `默认：当前项目显式 Agent (${defaultDeliverTarget})`,
      });
    }
    if (ceoAgentKey && defaultDeliverTarget !== ceoAgentKey) {
      deliverOptions.push({ key: ceoAgentKey, label: `全局 CEO (${ceoAgentKey})` });
    }
    for (const ws of (state.workspaces || [])) {
      for (const wp of (ws.projects || [])) {
        const expKey = wp.agents?.find((a) => a.role === 'explicit')?.key || '';
        if (expKey && !deliverOptions.some((o) => o.key === expKey)) {
          deliverOptions.push({ key: expKey, label: `${ws.name} / ${wp.name} 显式 Agent (${expKey})` });
        }
      }
    }

    const fmtSchedule = (sched) => {
      if (!sched) return '未配置';
      if (sched.kind === 'daily') {
        const days = Array.isArray(sched.weekdays) && sched.weekdays.length > 0
          ? `每周${sched.weekdays.map((d) => ['','一','二','三','四','五','六','日'][d] || d).join('、')}`
          : '每天';
        return `${days} ${sched.timeOfDay || '09:00'} (${sched.timezone || 'Asia/Shanghai'})`;
      }
      const mins = Number(sched.intervalMinutes || 30);
      return mins >= 60 && mins % 60 === 0 ? `每 ${mins / 60} 小时` : `每 ${mins} 分钟`;
    };
    const fmtTime = (iso) => {
      if (!iso) return '—';
      try { return new Date(iso).toLocaleString(); } catch { return iso; }
    };

    const jobsHtml = jobs.length === 0
      ? '<div class="sub-card"><span class="muted">当前项目暂无定时巡检任务。点击上方「通过显式 Agent 对话创建」可由显式 Agent 协助梳理需求、周期、时区与问题投递目标，确认后自动生效；或直接配置。</span></div>'
      : jobs.map((j) => `
          <div class="sub-card" style="display:flex;flex-direction:column;gap:6px;">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
              <strong>${esc(j.title)}</strong>
              <span class="subtle-btn" style="font-size:10.5px;padding:1px 7px;color:${j.enabled ? '#4ade80' : 'var(--muted)'};">${j.enabled ? '● 运行中' : '○ 已暂停'}</span>
            </div>
            <div class="muted card-clamp-2" style="font-size:12px;" title="点击展开或收起全文">${esc(j.description || j.checkPrompt || '')}</div>
            <div style="display:flex;flex-wrap:wrap;gap:10px;font-size:11.5px;color:var(--muted);">
              <span>周期：${esc(fmtSchedule(j.schedule))}</span>
              <span>问题投递：<code>${esc(j.deliverToAgentKey)}</code></span>
              <span>下次触发：${esc(fmtTime(j.nextRunAt))}</span>
              <span>已运行：${Number(j.runCount || 0)} 次</span>
            </div>
            ${j.lastSummary ? `<div style="font-size:11.5px;color:var(--text);">最近状态：${esc(j.lastSummary)}（${esc(fmtTime(j.lastRunAt))}）</div>` : ''}
            <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:2px;">
              ${renderOpButtons(j, [
                { op: 'trigger', label: '立即巡检', cls: 'subtle-btn', attrs: `data-patrol-trigger="${esc(j.id)}"`, showDisabled: true },
                { op: 'disable', label: '暂停', cls: 'subtle-btn', attrs: `data-patrol-toggle="${esc(j.id)}" data-enabled="1"` },
                { op: 'enable', label: '启用', cls: 'subtle-btn', attrs: `data-patrol-toggle="${esc(j.id)}" data-enabled="0"` },
                { op: 'delete', label: '删除', cls: 'subtle-btn', attrs: `data-patrol-delete="${esc(j.id)}" style="color:#f87171;"` },
              ])}
            </div>
          </div>
        `).join('');

    if (deferIfEditing(targetContentEl, () => { void openPanel('patrol', taskId, els); })) return;
    targetContentEl.innerHTML = [
      sessionHeader,
      `<div style="display:flex;gap:8px;flex-wrap:wrap;margin-bottom:8px;">
        <button type="button" class="send-btn" id="patrol-chat-create-btn">通过显式 Agent 对话创建</button>
        <button type="button" class="subtle-btn" id="patrol-form-toggle-btn">+ 直接配置巡检</button>
      </div>`,
      `<form id="patrol-create-form" class="sub-card hidden" style="display:flex;flex-direction:column;gap:8px;margin-bottom:10px;">
        <strong>新建定时巡检任务</strong>
        <input type="text" id="patrol-title" class="ws-modal-input" placeholder="巡检名称（如：每日接口健康与报错巡检）" required />
        <textarea id="patrol-check" class="ws-modal-input" rows="3" placeholder="具体巡检内容与异常判定标准（发现异常时将自动把问题投递给下方指定负责人）" required></textarea>
        <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
          <select id="patrol-kind" class="ws-modal-input" style="max-width:160px;">
            <option value="interval">按间隔触发</option>
            <option value="daily">每日固定时间</option>
          </select>
          <input type="number" id="patrol-interval-mins" class="ws-modal-input" value="60" min="1" max="43200" style="max-width:120px;" placeholder="间隔(分钟)" />
          <input type="time" id="patrol-time-of-day" class="ws-modal-input hidden" value="09:00" style="max-width:130px;" />
          <select id="patrol-tz" class="ws-modal-input" style="max-width:200px;">
            ${tzChoices.map((tz) => `<option value="${esc(tz)}">${esc(tz)}</option>`).join('')}
          </select>
        </div>
        <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
          <span class="muted" style="font-size:12px;">发现问题投递给：</span>
          <select id="patrol-deliver-to" class="ws-modal-input">
            ${deliverOptions.map((o) => `<option value="${esc(o.key)}">${esc(o.label)}</option>`).join('')}
          </select>
        </div>
        <div id="patrol-form-feedback" class="muted" style="font-size:11.5px;color:#f87171;"></div>
        <div style="display:flex;gap:8px;justify-content:flex-end;">
          <button type="button" class="subtle-btn" id="patrol-form-cancel-btn">取消</button>
          <button type="submit" class="send-btn">创建并启用</button>
        </div>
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
    document.getElementById('patrol-form-toggle-btn')?.addEventListener('click', () => {
      formEl?.classList.toggle('hidden');
      syncScheduleInputs();
    });
    document.getElementById('patrol-form-cancel-btn')?.addEventListener('click', () => {
      formEl?.classList.add('hidden');
    });
    document.getElementById('patrol-chat-create-btn')?.addEventListener('click', () => {
      closePanel(els);
      if (els.chatInput) {
        els.chatInput.value = '请帮我创建一个定时巡检任务（先帮我梳理语义目标、确认周期与时区，默认发现问题投递给当前项目显式 Agent）：';
        els.chatInput.focus();
      }
    });
    formEl?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const fb = document.getElementById('patrol-form-feedback');
      const title = document.getElementById('patrol-title')?.value?.trim() || '';
      const checkPrompt = document.getElementById('patrol-check')?.value?.trim() || '';
      const scheduleKind = kindEl?.value || 'interval';
      const intervalMinutes = Number(intervalEl?.value || 60);
      const timeOfDay = todEl?.value || '09:00';
      const timezone = document.getElementById('patrol-tz')?.value || browserTz;
      const deliverToAgentKey = document.getElementById('patrol-deliver-to')?.value || defaultDeliverTarget;
      try {
        await apiClient.createPatrolJob({
          projectId,
          title,
          description: checkPrompt,
          checkPrompt,
          scheduleKind,
          intervalMinutes: scheduleKind === 'interval' ? intervalMinutes : undefined,
          timeOfDay: scheduleKind === 'daily' ? timeOfDay : undefined,
          timezone,
          deliverToAgentKey,
          enabled: true,
        });
        await openPanel('patrol', taskId, els);
      } catch (err) {
        if (fb) fb.textContent = err?.message || '创建失败';
      }
    });
    for (const btn of targetContentEl.querySelectorAll('[data-patrol-trigger]')) {
      btn.addEventListener('click', async () => {
        btn.disabled = true;
        await apiClient.triggerPatrolJob(btn.getAttribute('data-patrol-trigger')).catch(() => null);
        await openPanel('patrol', taskId, els);
      });
    }
    for (const btn of targetContentEl.querySelectorAll('[data-patrol-toggle]')) {
      btn.addEventListener('click', async () => {
        const jid = btn.getAttribute('data-patrol-toggle');
        const nextEnabled = btn.getAttribute('data-enabled') !== '1';
        await apiClient.updatePatrolJob(jid, { enabled: nextEnabled }).catch(() => null);
        await openPanel('patrol', taskId, els);
      });
    }
    for (const btn of targetContentEl.querySelectorAll('[data-patrol-delete]')) {
      btn.addEventListener('click', async () => {
        const jid = btn.getAttribute('data-patrol-delete');
        await apiClient.deletePatrolJob(jid).catch(() => null);
        await openPanel('patrol', taskId, els);
      });
    }
  } else if (kind === 'comm') {
    panelTitleEl.textContent = '通讯与权限边界';
    const paths = agentState.allowedPaths || [];
    const scopeDesc = agent.role === 'ceo' ? 'CEO 全项目权限（新路径申请一次后持久化）' : `默认限制在当前 cwd（${agentState.project?.cwd || ''}），可追加授权路径`;
    if (deferIfEditing(panelContentEl, () => { void openPanel('comm', taskId, els); })) return;
    panelContentEl.innerHTML = [
      sessionHeader,
      `<div class="sub-card"><strong>报告渠道</strong><span>${esc(agent.reportChannel)}</span></div>`,
      `<div class="sub-card"><strong>允许工具</strong><span>${esc((agent.allowedTools || []).join(' · '))}</span></div>`,
      `<div class="sub-card"><strong>沙箱路径策略</strong><span>${esc(scopeDesc)}</span></div>`,
      `<form class="waiting-form" id="panel-path-form"><input type="text" placeholder="+ 添加授权路径（如 /Volumes/...）" required /><button type="submit" class="send-btn">+ 路径</button></form>`,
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
}
