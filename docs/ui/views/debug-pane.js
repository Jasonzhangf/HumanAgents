/**
 * Views layer: sole owner of debug registry, trace, timing, and checkpoint inspection markup.
 * Exports renderRegistryTree and renderDebugPane for the debug side panel.
 */

import { apiClient } from '../api/client.js';
import { state, findCurrentSelection, resolveProjectAgentKey } from '../state/store.js';
import { isAuditorRole, isCeoRole, isMemoryRole } from '../operators/agent-identity.js';
import {
  esc,
  formatOwnerLabel,
  formatTimelineTime,
  resolveAgentAddress,
} from '../operators/task-tree.js';
import { captureFoldState, restoreFoldState } from '../operators/fold-state.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { renderAuditWorkbenchHtml, bindAuditWorkbenchEvents } from '../components/audit-workbench.js';
import {
  resolveToolDisplay,
  formatParsedShellPayload,
  renderToolDiffHtml,
  formatModelTimingSummary,
} from '../operators/shell-tool.js';
import { renderCheckpoint3LayerItem } from '../components/win-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderComposerContextIndicator } from './session-view.js';
import {
  isTaskCreated,
  isTaskLive,
  resolveAgentRoleShortLabel,
  resolveDebugStatusClass,
  resolveDebugStatusLabel,
} from '../operators/op-table.js';
import { captureNavGuard, isNavGuardCurrent } from '../operators/ui-route-table.js';
import { UiProjectCenterDataChip } from '../operators/inspector-panel-chips.js';

function renderRegistryTree(key, value, openByDefault = false, depth = 0) {
  if (value === null || value === undefined || typeof value === 'number' || typeof value === 'boolean') {
    return `<div class="reg-row"><span class="reg-key">${esc(key)}</span><span class="reg-sep">:</span><span class="reg-val">${esc(String(value))}</span></div>`;
  }
  if (typeof value === 'string') {
    if (value.length <= 120 && !value.includes('\n')) {
      return `<div class="reg-row"><span class="reg-key">${esc(key)}</span><span class="reg-sep">:</span><span class="reg-val">${esc(value)}</span></div>`;
    }
    const preview = `${value.slice(0, 80).replace(/\s+/g, ' ')}… (${value.length})`;
    return `<details class="reg-node"${openByDefault ? ' open' : ''}><summary><span class="reg-key">${esc(key)}</span><span class="reg-sep">:</span><span class="muted">${esc(preview)}</span></summary><div class="reg-children"><div class="reg-val">${esc(value)}</div></div></details>`;
  }
  if (Array.isArray(value)) {
    const items = value.map((item, idx) => renderRegistryTree(`[${idx}]`, item, false, depth + 1)).join('');
    return `<details class="reg-node"${openByDefault ? ' open' : ''}><summary><span class="reg-key">${esc(key)}</span><span class="muted">(${value.length})</span></summary><div class="reg-children">${items || '<div class="muted">(空)</div>'}</div></details>`;
  }
  const entries = Object.entries(value);
  const children = entries.map(([k, v]) => renderRegistryTree(k, v, false, depth + 1)).join('');
  return `<details class="reg-node"${openByDefault ? ' open' : ''}><summary><span class="reg-key">${esc(key)}</span><span class="muted">(${entries.length})</span></summary><div class="reg-children">${children || '<div class="muted">(空)</div>'}</div></details>`;
}

function fmtTokens(n) {
  const v = Number(n || 0);
  if (v >= 1000) return `${(v / 1000).toFixed(v % 1000 === 0 ? 0 : 1)}K`;
  return String(v);
}

function normalizeProjectAgents(p) {
  const base = Array.isArray(p.agents) ? [...p.agents] : [];
  const hasMem = base.some((a) => isMemoryRole(a));
  if (!hasMem && p.id) {
    const memKey = resolveProjectAgentKey(p.id, 'memory');
    if (memKey) {
      base.push({ key: memKey, name: '记忆', role: 'memory', live: false, runtimeStatus: 'idle' });
    }
  }
  return base;
}

function statusDotClass(status) {
  return resolveDebugStatusClass(status);
}

function collectAllStaticProjects() {
  const out = [];
  for (const p of (state.globalProjects || [])) {
    out.push({ groupLabel: '', proj: p, isGlobal: true });
  }
  for (const w of (state.workspaces || [])) {
    for (const p of (w.projects || [])) {
      out.push({ groupLabel: w.name || '', proj: p, isGlobal: false });
    }
  }
  return out;
}

function tasksForAgent(agent, projId, isGlobal) {
  const agentKey = agent.key;
  const pool = Array.isArray(state.allTasks) ? state.allTasks : [];
  const matched = pool.filter((t) => {
    if (t.agentKey === agentKey) return true;
    if (!t.agentKey && isGlobal && isCeoRole(agent) && (!t.projectId || t.projectId === projId)) return true;
    return false;
  });
  return matched.sort(
    (a, b) => Date.parse(b.updatedAt || b.createdAt || '') - Date.parse(a.updatedAt || a.createdAt || ''),
  );
}

function buildTopFolderTreeHtml(selectedAgentKey, selectedTaskId) {
  const projects = collectAllStaticProjects();
  if (projects.length === 0) return '<div class="muted" style="font-size:11px;">暂无项目</div>';
  return `
    <div class="debug-pane-top reg-tree" aria-label="Session 目录">
      ${projects.map(({ groupLabel, proj, isGlobal }) => {
        const agents = normalizeProjectAgents(proj);
        const projHasSel = agents.some((a) => a.key === selectedAgentKey);
        const projTitle = isGlobal ? (proj.name || '全局总控处理中心') : (groupLabel || (proj.name || proj.id).replace(/\s*项目$/, ''));
        const agentsHtml = agents.map((a) => {
          const aTasks = tasksForAgent(a, proj.id, isGlobal);
          const isAgentOnlySel = selectedAgentKey === a.key && !selectedTaskId;
          const agentHasSel = selectedAgentKey === a.key;
          const renderTaskBtn = (t) => {
            const isSel = selectedTaskId === t.taskId;
            const titleText = String(t.title || t.taskId || '');
            const shortTitle = titleText.length > 34 ? `${titleText.slice(0, 33)}…` : titleText;
            return `
              <button type="button" class="debug-tree-task-row${isSel ? ' active' : ''}" data-debug-pick-task="${esc(t.taskId)}" data-debug-pick-agent="${esc(a.key)}" title="${esc(titleText)}">
                <span class="debug-dot ${statusDotClass(t.status)}"></span>
                <span class="debug-tree-task-title">${esc(shortTitle)}</span>
              </button>
            `;
          };
          const allRow = `
            <button type="button" class="debug-tree-task-row${isAgentOnlySel ? ' active' : ''}" data-debug-pick-agent="${esc(a.key)}">
              <span class="debug-dot queued"></span>
              <span class="debug-tree-task-title">全部请求</span>
            </button>
          `;
          return `
            <details class="reg-node" data-fold-key="dbg-ag:${esc(a.key)}"${agentHasSel ? ' open' : ''}>
              <summary class="debug-tree-agent-sum">
                <span class="debug-tree-agent-name">${esc(resolveAgentRoleShortLabel(a))}</span>
              </summary>
              <div class="reg-children">
                ${allRow}
                ${aTasks.slice(0, 40).map(renderTaskBtn).join('')}
              </div>
            </details>
          `;
        }).join('');
        return `
          <details class="reg-node" data-fold-key="dbg-proj:${esc(proj.id)}"${(isGlobal || projHasSel) ? ' open' : ''}>
            <summary class="debug-tree-proj-sum">
              <span class="debug-tree-proj-title">${esc(projTitle)}</span>
            </summary>
            <div class="reg-children">${agentsHtml}</div>
          </details>
        `;
      }).join('')}
    </div>
  `;
}

function formatProvenanceLabel(agentKeyOrUser) {
  const key = String(agentKeyOrUser || '').trim();
  if (!key) return '系统';
  if (key === 'user') return '用户输入';
  const addr = resolveAgentAddress(key, state);
  const parts = String(addr || '').split('.');
  if (parts.length >= 3) {
    const wsClean = parts[1].replace(/\s*项目$/, '');
    return `${wsClean} · ${parts.slice(2).join('.')}`;
  }
  return formatOwnerLabel(key);
}

function buildCallChainPaneHtml(centerTaskId, activeAgentKey) {
  const pool = new Map();
  for (const item of (Array.isArray(state.allTasks) ? state.allTasks : [])) {
    if (item?.taskId) pool.set(item.taskId, item);
  }
  for (const item of (Array.isArray(state.tasks) ? state.tasks : [])) {
    if (item?.taskId) pool.set(item.taskId, item);
  }
  const allList = Array.from(pool.values());
  let cur = centerTaskId ? pool.get(centerTaskId) : null;
  if (!cur && activeAgentKey) {
    const agentTasks = allList
      .filter((t) => t.agentKey === activeAgentKey || t.currentOwner === activeAgentKey)
      .sort((a, b) => Date.parse(b.updatedAt || b.createdAt || '') - Date.parse(a.updatedAt || a.createdAt || ''));
    cur = agentTasks.find((t) => isTaskLive(t) && !isTaskCreated(t)) || agentTasks[0] || null;
  }
  if (!cur) {
    return '<div class="muted" style="font-size:11px;padding:8px 4px;">暂无调用链</div>';
  }

  const graph = UiProjectCenterDataChip.evaluateCallchain({ targetTaskId: cur.taskId, poolMap: pool });
  const graphList = graph.found ? graph.allList : allList;
  const ancestors = graph.found ? graph.ancestors : [];
  const sortChrono = (list) => [...list].sort(
    (a, b) => (Date.parse(a.createdAt || '') || 0) - (Date.parse(b.createdAt || '') || 0),
  );
  const directChildren = (pid) => sortChrono((graph.found && graph.childrenByParent.get(pid)) || graphList.filter((t) => t.parentTaskId === pid));
  const downDeps = (pid) => (pid === cur.taskId && graph.found) ? sortChrono(graph.downDeps) : sortChrono(graphList.filter((t) => Array.isArray(t.dependsOn) && t.dependsOn.includes(pid)));
  const crossSpawns = (tk, seen) => {
    if (!tk?.agentKey) return [];
    const curMs = Date.parse(tk.createdAt || '') || 0;
    return sortChrono(graphList.filter((t) => {
      if (t.taskId === tk.taskId || t.parentTaskId === tk.taskId) return false;
      if (seen.has(t.taskId)) return false;
      if (t.creatorId !== tk.agentKey) return false;
      if (t.projectId && tk.projectId && t.projectId === tk.projectId) return false;
      const tMs = Date.parse(t.createdAt || '') || 0;
      return tMs >= curMs - 5000;
    }));
  };

  const shortStatus = (st) => resolveDebugStatusLabel(st);

  const renderRegTaskRow = (tk, opts = {}) => {
    const isCurrent = Boolean(opts.isCurrent);
    const tag = opts.tag || '';
    const roleText = tk.subagentRole || formatProvenanceLabel(tk.currentOwner || tk.agentKey || '');
    const titleRaw = String(tk.title || tk.taskId || '').trim();
    const titleShort = titleRaw.length > 36 ? `${titleRaw.slice(0, 35)}…` : titleRaw;
    const tsText = formatTimelineTime(tk.createdAt || tk.updatedAt);
    const stText = shortStatus(tk.status);
    return `<span class="reg-chain-row${isCurrent ? ' is-current' : ''}" title="${esc(`${titleRaw}\n状态: ${stText}${tsText ? ` · ${tsText}` : ''}`)}">
      <span class="debug-dot ${statusDotClass(tk.status)}"></span>
      ${tag ? `<span class="reg-chain-tag">${esc(tag)}</span>` : ''}
      <span class="reg-chain-role">${esc(roleText)}</span>
      <span class="reg-chain-title">${esc(titleShort)}</span>
      <span class="reg-chain-meta">${esc(stText)}</span>
      <span class="reg-chain-actions">
        ${!isCurrent ? `<button type="button" class="reg-chain-act" data-open-callchain-task="${esc(tk.taskId)}" title="设为中心">◎</button>` : ''}
        <button type="button" class="reg-chain-act" data-jump-callchain-task="${esc(tk.taskId)}" title="进入会话">→</button>
      </span>
    </span>`;
  };

  const renderSubtree = (tk, depth = 0, seen = new Set()) => {
    if (depth > 5 || seen.has(tk.taskId)) return '';
    const nextSeen = new Set(seen);
    nextSeen.add(tk.taskId);
    const isCurrent = tk.taskId === cur.taskId;
    const kids = directChildren(tk.taskId).filter((k) => !nextSeen.has(k.taskId));
    const deps = isCurrent ? downDeps(tk.taskId).filter((k) => !nextSeen.has(k.taskId) && !kids.some((c) => c.taskId === k.taskId)) : [];
    const crosses = isCurrent ? crossSpawns(tk, nextSeen).filter((k) => !kids.some((c) => c.taskId === k.taskId)) : [];
    const allKids = [
      ...kids.map((k) => ({ task: k, tag: '' })),
      ...crosses.map((k) => ({ task: k, tag: '派发' })),
      ...deps.map((k) => ({ task: k, tag: '下游' })),
    ];
    const rowHtml = renderRegTaskRow(tk, { isCurrent, tag: isCurrent ? '当前' : '' });
    if (allKids.length === 0) {
      return `<div class="reg-row reg-chain-leaf">${rowHtml}</div>`;
    }
    const childrenHtml = allKids.map(({ task: child, tag }) => {
      const childKids = directChildren(child.taskId);
      if (childKids.length > 0 && depth < 4) {
        return renderSubtree(child, depth + 1, nextSeen);
      }
      return `<div class="reg-row reg-chain-leaf">${renderRegTaskRow(child, { tag })}</div>`;
    }).join('');
    return `<details class="reg-node" data-fold-key="rchain:${esc(tk.taskId)}" open>
      <summary>${rowHtml}</summary>
      <div class="reg-children">${childrenHtml}</div>
    </details>`;
  };

  // Nest ancestors from root down to current node (true regedit hierarchy)
  let treeHtml = renderSubtree(cur, 0, new Set(ancestors.map((a) => a.taskId)));
  for (let i = ancestors.length - 1; i >= 0; i -= 1) {
    const anc = ancestors[i];
    treeHtml = `<details class="reg-node" data-fold-key="rchain:${esc(anc.taskId)}" open>
      <summary>${renderRegTaskRow(anc, { tag: '上游' })}</summary>
      <div class="reg-children">${treeHtml}</div>
    </details>`;
  }

  const rootTask = ancestors[0] || cur;
  const originLabel = formatProvenanceLabel(rootTask.creatorId || 'user');
  const originAction = rootTask.creatorId && rootTask.creatorId !== 'user'
    ? `<button type="button" class="reg-chain-act" data-jump-callchain-agent="${esc(rootTask.creatorId)}" title="跳到发起会话">↑</button>`
    : '';
  return `
    <div class="debug-chain-pane reg-tree" aria-label="调用链注册表树">
      <details class="reg-node" data-fold-key="rchain-root" open>
        <summary>
          <span class="reg-chain-row">
            <span class="reg-chain-tag">来源</span>
            <span class="reg-chain-title">${esc(originLabel)}</span>
            <span class="reg-chain-actions">${originAction}</span>
          </span>
        </summary>
        <div class="reg-children">${treeHtml}</div>
      </details>
    </div>
  `;
}

export async function renderDebugPane(debugPaneEl, _agent, _taskId) {
  if (!debugPaneEl || !state.debug) return;
  debugPaneEl.classList.toggle('collapsed', Boolean(state.debugCollapsed));
  if (state.debugCollapsed) {
    debugPaneEl.innerHTML = `
      <div class="debug-collapsed-rail">
        <button type="button" class="subtle-btn debug-expand-btn" data-debug-collapse="1" title="展开调用链 / Debug">« 调用链</button>
        <button type="button" class="subtle-btn" data-debug-close="1" title="关闭">×</button>
      </div>
    `;
    return;
  }

  const prevTopScroll = debugPaneEl.querySelector('.debug-pane-top')?.scrollTop || 0;
  const prevListScroll = debugPaneEl.querySelector('.debug-req-list')?.scrollTop || 0;
  const prevDetailScroll = debugPaneEl.querySelector('.debug-detail-body')?.scrollTop || 0;
  const prevChainScroll = debugPaneEl.querySelector('.debug-chain-pane')?.scrollTop || 0;
  const prevDebugFolds = captureFoldState(debugPaneEl);

  const isAuditorAgent = isAuditorRole(_agent);
  let paneMode;
  if (isAuditorAgent) {
    if (state.debugPaneModeForAgentKey === _agent.key && (state.debugPaneMode === 'callchain' || state.debugPaneMode === 'context' || state.debugPaneMode === 'audit')) {
      paneMode = state.debugPaneMode;
    } else {
      paneMode = 'audit';
      state.debugPaneMode = 'audit';
      state.debugPaneModeForAgentKey = _agent.key;
    }
  } else {
    paneMode = state.debugPaneMode === 'context' ? 'context' : 'callchain';
  }
  const selectedAgentKey = state.debugSelectedAgentKey || state.agentKey || null;
  const selectedTaskId = state.debugSelectedTaskId || state.selectedTaskId || null;
  const followLatest = state.debugFollowLatest !== false;
  const topTreeHtml = buildTopFolderTreeHtml(selectedAgentKey, selectedTaskId);

  let bottomHtml = '';
  const guard = captureNavGuard(state, { agentKey: selectedAgentKey });
  const data = (paneMode !== 'audit' && selectedAgentKey)
    ? await apiClient.getAgentDebugContext(selectedAgentKey, selectedTaskId, followLatest ? null : state.debugReqIndex).catch(() => null)
    : null;
  if (
    data?.aborted
    || !isNavGuardCurrent(state, guard, { checkProject: true })
    || (state.debugSelectedAgentKey || state.agentKey || null) !== selectedAgentKey
  ) {
    return;
  }
  const reqIndexList = Array.isArray(data?.requestIndex) ? data.requestIndex : [];
  const totalReqs = Number.isInteger(data?.totalRequests) ? data.totalRequests : reqIndexList.length;
  const activeIdx = Number.isInteger(data?.activeIndex) ? data.activeIndex : (totalReqs > 0 ? totalReqs - 1 : -1);
  debugPaneEl.dataset.reqTotal = String(totalReqs);
  debugPaneEl.dataset.reqIdx = String(activeIdx);

  const reversedListHtml = totalReqs > 0
    ? `<div class="debug-req-list" aria-label="请求列表（点击查看该请求上下文）">
        ${[...reqIndexList].reverse().map((r) => {
          const i = Number(r.index);
          const isSelected = paneMode === 'context' && i === activeIdx;
          const isNewest = i === totalReqs - 1;
          const tsShort = r.ts ? String(r.ts).slice(11, 19) : '';
          return `
            <button type="button" class="debug-req-row${isSelected ? ' active' : ''}" data-debug-pick-req="${i}" data-debug-is-newest="${isNewest ? '1' : '0'}" title="点击查看此请求/响应上下文">
              <span class="debug-req-num">#${i + 1}</span>
              <span class="debug-req-id">${esc(r.requestId || `#${i + 1}`)}</span>
              ${isNewest && followLatest ? '<span class="debug-req-latest-tag">最新</span>' : ''}
              ${tsShort ? `<span class="debug-req-ts">${esc(tsShort)}</span>` : ''}
            </button>
          `;
        }).join('')}
      </div>`
    : '<div class="muted" style="font-size:11px;padding:6px 2px;">暂无模型请求记录</div>';

  if (paneMode === 'audit' && isAuditorAgent) {
    const sel = findCurrentSelection();
    const projectId = sel.proj?.id || 'global';
    const projectName = sel.ws?.name || String(sel.proj?.name || '当前项目').replace(/\s*项目$/, '');
    const projectCwd = sel.ws?.cwd || sel.proj?.cwd || '';
    bottomHtml = renderAuditWorkbenchHtml({ projectId, projectName, projectCwd });
  } else if (paneMode === 'callchain') {
    const chainHtml = buildCallChainPaneHtml(selectedTaskId, selectedAgentKey);
    const reqDrawerHtml = `
      <details class="debug-req-drawer" data-fold-key="dbg-req-drawer">
        <summary>请求与响应（${totalReqs}）· 点击某条查看上下文</summary>
        ${reversedListHtml}
      </details>
    `;
    bottomHtml = `<div class="debug-pane-bottom">${chainHtml}${reqDrawerHtml}</div>`;
  } else if (data?.view) {
    const { staticSections, checkpoints, liveTurn, contextBudget } = data.view;
    const budget = contextBudget || null;
    if (budget && selectedAgentKey) {
      if (!(state.contextBudgetByAgent instanceof Map)) state.contextBudgetByAgent = new Map();
      state.contextBudgetByAgent.set(selectedAgentKey, budget);
      if (selectedAgentKey === state.agentKey) {
        renderComposerContextIndicator({ key: selectedAgentKey });
      }
    }
    const activeReqData = data.activeRequest?.data || null;
    const reqIdLabel = activeReqData?.requestId ? `${activeReqData.requestId}` : (activeReqData ? `#${activeIdx + 1}` : '');
    const reqStruct = activeReqData?.request || null;
    const respStruct = activeReqData?.response || null;
    const respUsage = (respStruct && typeof respStruct === 'object' && respStruct.usage) ? respStruct.usage : null;
    const cacheHitRate = (respStruct && typeof respStruct === 'object' && typeof respStruct.cacheHitRate === 'number') ? respStruct.cacheHitRate : null;
    const respToolCalls = (respStruct && typeof respStruct === 'object' && Array.isArray(respStruct.toolCalls)) ? respStruct.toolCalls : [];
    const respTextOnly = typeof respStruct === 'string' ? respStruct : (respStruct?.text || respStruct?.summary || '');
    const reqMessages = (reqStruct && Array.isArray(reqStruct.messages)) ? reqStruct.messages : [];
    const reqMessagesPreview = reqMessages.length > 0
      ? reqMessages.map((m, idx) => `[#${idx + 1} ${m.role || 'msg'}] ${String(m.content || (m.toolCalls ? JSON.stringify(m.toolCalls) : '')).slice(0, 600)}`).join('\n\n')
      : '（无消息）';

    const timingText = formatModelTimingSummary(respStruct?.timing);
    const usageLine = [
      activeReqData?.model || '',
      timingText,
      budget ? `${fmtTokens(budget.usedTokens)} / ${fmtTokens(budget.windowTokens)} (${budget.usedPercent}%)${budget.isEstimated ? ' · 估算' : ''}` : '',
      cacheHitRate !== null ? `缓存 ${cacheHitRate}%` : '',
      respUsage ? `入 ${fmtTokens(respUsage.inputTokens)} / 出 ${fmtTokens(respUsage.outputTokens)}` : '',
    ].filter(Boolean).join(' · ');

    const toolsText = (staticSections.tools || []).map((t) => `- ${t.name}: ${t.description}`).join('\n');
    const ckptHtml = checkpoints.length > 0
      ? checkpoints.map((c) => renderCheckpoint3LayerItem(selectedTaskId || '', c, { openLevel2: false })).join('')
      : '<div class="muted">无</div>';

    bottomHtml = `
      <div class="debug-pane-bottom">
        <div class="debug-context-backbar">
          <button type="button" class="subtle-btn" data-debug-mode="callchain">← 返回调用链</button>
          <span class="muted" style="font-size:11px;">请求上下文 ${esc(reqIdLabel || '')}</span>
        </div>
        ${reversedListHtml}
        <div class="debug-detail-body">
          ${usageLine ? `<div class="debug-req-meta"><span>${esc(usageLine)}</span></div>` : ''}
          <div class="reg-tree">
            <details class="reg-node" data-fold-key="dbg-live-msgs"><summary>Request 消息 (${reqMessages.length || liveTurn.length})</summary><div class="reg-children"><pre class="debug-payload-pre">${esc(reqMessagesPreview)}</pre></div></details>
            ${activeReqData ? renderRegistryTree(`Request (${reqIdLabel})`, reqStruct || { layers: activeReqData.layers || [] }, false) : ''}
            ${respTextOnly ? `<details class="reg-node" data-fold-key="dbg-resp-text"><summary>Response 文本 (${respTextOnly.length})</summary><div class="reg-children"><pre class="debug-payload-pre">${esc(respTextOnly)}</pre></div></details>` : ''}
            ${respToolCalls.length > 0 ? `<details class="reg-node" data-fold-key="dbg-resp-tools"><summary>工具调用 (${respToolCalls.length})</summary><div class="reg-children">${respToolCalls.map((tc, i) => {
              const resolved = resolveToolDisplay(tc.name, tc.arguments);
              const label = resolved.targetLabel
                ? `${resolved.displayName} · ${resolved.targetLabel.slice(0, 64)}`
                : resolved.displayName;
              const diffHtml = resolved.fileChange?.diff ? renderToolDiffHtml(resolved.fileChange) : '';
              const payload = resolved.isShell
                ? formatParsedShellPayload(resolved.parsed, resolved.rawCommand)
                : (typeof tc.arguments === 'string' ? tc.arguments : JSON.stringify(tc.arguments ?? {}, null, 2));
              return `<details class="reg-node" data-fold-key="dbg-tc-${i}"><summary>${esc(label)}</summary><div class="reg-children">${diffHtml || `<pre>${esc(payload)}</pre>`}</div></details>`;
            }).join('')}</div></details>` : ''}
            ${respStruct ? renderRegistryTree(`Response (${reqIdLabel})`, respStruct, false) : ''}
            <details class="reg-node" data-fold-key="dbg-prompts"><summary>Prompt / 工具 (${(staticSections.tools || []).length})</summary><div class="reg-children"><pre>${esc(reqStruct?.rolePrompt || staticSections.rolePrompt || '')}</pre><pre>${esc(toolsText)}</pre></div></details>
            <details class="reg-node" data-fold-key="dbg-ckpts"><summary>Checkpoints (${checkpoints.length})</summary><div class="reg-children">${ckptHtml}</div></details>
          </div>
        </div>
      </div>
    `;
  } else {
    bottomHtml = `
      <div class="debug-pane-bottom">
        <div class="debug-context-backbar">
          <button type="button" class="subtle-btn" data-debug-mode="callchain">← 返回调用链</button>
          <span class="muted" style="font-size:11px;">暂无请求上下文</span>
        </div>
      </div>
    `;
  }

  const nextDebugHtml = `
    <div class="debug-pane-head">
      <span class="debug-mode-tabs">
        ${isAuditorAgent ? `<button type="button" class="debug-mode-tab${paneMode === 'audit' ? ' active' : ''}" data-debug-mode="audit">审计模板</button>` : ''}
        <button type="button" class="debug-mode-tab${paneMode === 'callchain' ? ' active' : ''}" data-debug-mode="callchain">调用链</button>
        <button type="button" class="debug-mode-tab${paneMode === 'context' ? ' active' : ''}" data-debug-mode="context">上下文</button>
      </span>
      <span style="display:flex;gap:4px;align-items:center;">
        <button type="button" class="subtle-btn" data-debug-collapse="1" title="收起">»</button>
        <button type="button" class="subtle-btn" data-debug-close="1" title="关闭">×</button>
      </span>
    </div>
    ${paneMode === 'audit' ? '' : `<details class="debug-folder-drawer" data-fold-key="dbg-folder-tree">
      <summary>全部项目与任务目录</summary>
      ${topTreeHtml}
    </details>`}
    ${bottomHtml}
  `;
  if (debugPaneEl.dataset.lastHtml === nextDebugHtml) return;
  if (deferIfEditing(debugPaneEl, () => { void renderDebugPane(debugPaneEl, _agent, _taskId); })) return;
  debugPaneEl.dataset.lastHtml = nextDebugHtml;
  withPreservedScroll(debugPaneEl, () => {
    debugPaneEl.innerHTML = nextDebugHtml;
    restoreFoldState(debugPaneEl, prevDebugFolds);
  });
  if (isAuditorAgent) {
    bindAuditWorkbenchEvents(debugPaneEl, () => {
      delete debugPaneEl.dataset.lastHtml;
      void renderDebugPane(debugPaneEl, _agent, _taskId);
    });
  }
}
