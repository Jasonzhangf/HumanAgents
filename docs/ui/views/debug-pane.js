import { apiClient } from '../api/client.js';
import { state, findCurrentSelection, resolveProjectAgentKey } from '../state/store.js';
import { esc, isTerminalTaskStatus } from '../operators/task-tree.js';
import { captureFoldState, restoreFoldState } from '../operators/fold-state.js';
import { renderCheckpoint3LayerItem } from '../components/win-tree.js';

export function renderRegistryTree(key, value, openByDefault = false, depth = 0) {
  if (value === null || value === undefined || typeof value === 'number' || typeof value === 'boolean') {
    return `<div class="reg-row"><span class="reg-key">${esc(key)}</span><span class="reg-sep">:</span><span class="reg-val">${esc(String(value))}</span></div>`;
  }
  if (typeof value === 'string') {
    if (value.length <= 120 && !value.includes('\n')) {
      return `<div class="reg-row"><span class="reg-key">${esc(key)}</span><span class="reg-sep">:</span><span class="reg-val">${esc(value)}</span></div>`;
    }
    const preview = `${value.slice(0, 80).replace(/\s+/g, ' ')}… (${value.length} 字符)`;
    return `<details class="reg-node"${openByDefault ? ' open' : ''}><summary><span class="reg-key">${esc(key)}</span><span class="reg-sep">:</span><span class="muted">${esc(preview)}</span></summary><div class="reg-children"><div class="reg-val">${esc(value)}</div></div></details>`;
  }
  if (Array.isArray(value)) {
    const items = value.map((item, idx) => renderRegistryTree(`[${idx}]`, item, false, depth + 1)).join('');
    return `<details class="reg-node"${openByDefault ? ' open' : ''}><summary><span class="reg-key">${esc(key)}</span><span class="muted">(${value.length} 项)</span></summary><div class="reg-children">${items || '<div class="muted">(空)</div>'}</div></details>`;
  }
  const entries = Object.entries(value);
  const children = entries.map(([k, v]) => renderRegistryTree(k, v, false, depth + 1)).join('');
  return `<details class="reg-node"${openByDefault ? ' open' : ''}><summary><span class="reg-key">${esc(key)}</span><span class="muted">(${entries.length} 键)</span></summary><div class="reg-children">${children || '<div class="muted">(空)</div>'}</div></details>`;
}

function fmtTokens(n) {
  const v = Number(n || 0);
  if (v >= 1000) return `${(v / 1000).toFixed(v % 1000 === 0 ? 0 : 1)}K`;
  return String(v);
}

function normalizeProjectAgents(p) {
  const base = Array.isArray(p.agents) ? [...p.agents] : [];
  const hasMem = base.some((a) => a.role === 'memory');
  if (!hasMem && p.id) {
    const memKey = resolveProjectAgentKey(p.id, 'memory');
    if (memKey) {
      base.push({ key: memKey, name: '记忆 Agent', role: 'memory', live: false, runtimeStatus: 'idle' });
    }
  }
  return base;
}

function roleLabelForAgent(a) {
  if (a.role === 'ceo') return '显式编排 (CEO)';
  if (a.role === 'explicit') return '显式编排';
  if (a.role === 'implicit') return '隐式编排';
  return '记忆 Agent';
}

function statusDotClass(status) {
  if (status === 'running') return 'running';
  if (status === 'queued' || status === 'created') return 'queued';
  if (status === 'waiting' || status === 'blocked' || status === 'ready_for_review') return 'waiting';
  if (status === 'succeeded') return 'ok';
  if (status === 'failed') return 'fail';
  return 'stopped';
}

function statusShortLabel(status) {
  if (status === 'running') return '运行中';
  if (status === 'queued' || status === 'created') return '排队中';
  if (status === 'waiting') return '待确认';
  if (status === 'blocked') return '待审批';
  if (status === 'ready_for_review') return '待验收';
  if (status === 'succeeded') return '已完成';
  if (status === 'failed') return '失败';
  if (status === 'stopped') return '已停止';
  return status || '';
}

function collectAllStaticProjects() {
  const out = [];
  for (const p of (state.globalProjects || [])) {
    out.push({ groupLabel: '全局总控', proj: p, isGlobal: true });
  }
  for (const w of (state.workspaces || [])) {
    for (const p of (w.projects || [])) {
      out.push({ groupLabel: w.name || '工作区', proj: p, isGlobal: false });
    }
  }
  return out;
}

function tasksForAgent(agent, projId, isGlobal) {
  const agentKey = agent.key;
  const pool = Array.isArray(state.allTasks) ? state.allTasks : [];
  const matched = pool.filter((t) => {
    if (t.agentKey === agentKey) return true;
    if (!t.agentKey && isGlobal && agent.role === 'ceo' && (!t.projectId || t.projectId === projId)) return true;
    return false;
  });
  const rank = (t) => {
    if (t.status === 'running') return 0;
    if (t.status === 'waiting' || t.status === 'blocked' || t.status === 'ready_for_review') return 1;
    if (t.status === 'queued' || t.status === 'created') return 2;
    return 3;
  };
  return matched.sort((a, b) => {
    const r = rank(a) - rank(b);
    if (r !== 0) return r;
    return Date.parse(b.updatedAt || b.createdAt || '') - Date.parse(a.updatedAt || a.createdAt || '');
  });
}

function buildStaticHierarchyTreeHtml(selectedAgentKey, selectedTaskId) {
  const projects = collectAllStaticProjects();
  if (projects.length === 0) {
    return '<div class="muted" style="font-size:11.5px;">暂无已注册项目</div>';
  }
  return `
    <section class="debug-static-tree reg-tree" aria-label="静态分层上下文树">
      <div class="debug-static-tree-head">
        <span>上下文注册表目录</span>
        <span class="muted">不自动跟随 · 点击展开</span>
      </div>
      ${projects.map(({ groupLabel, proj, isGlobal }) => {
        const agents = normalizeProjectAgents(proj);
        const projHasSel = agents.some((a) => a.key === selectedAgentKey);
        const projLiveCount = agents.reduce((acc, a) => {
          const ts = tasksForAgent(a, proj.id, isGlobal);
          return acc + ts.filter((t) => !isTerminalTaskStatus(t)).length;
        }, 0);
        const projTitle = isGlobal ? (proj.name || '全局 MVP 总控') : `${groupLabel} / ${proj.name || proj.id}`;
        const defaultProjOpen = isGlobal || projHasSel;
        const agentsHtml = agents.map((a) => {
          const aTasks = tasksForAgent(a, proj.id, isGlobal);
          const liveTasks = aTasks.filter((t) => !isTerminalTaskStatus(t));
          const doneTasks = aTasks.filter((t) => isTerminalTaskStatus(t)).slice(0, 30);
          const isAgentOnlySel = selectedAgentKey === a.key && !selectedTaskId;
          const agentHasSel = selectedAgentKey === a.key;
          const renderTaskBtn = (t) => {
            const isSel = selectedTaskId === t.taskId;
            const titleText = String(t.title || t.taskId || '未命名任务');
            const shortTitle = titleText.length > 34 ? `${titleText.slice(0, 33)}…` : titleText;
            return `
              <button type="button" class="debug-tree-task-row${isSel ? ' active' : ''}" data-debug-pick-task="${esc(t.taskId)}" data-debug-pick-agent="${esc(a.key)}" title="${esc(titleText)} (${esc(t.taskId)})">
                <span class="debug-dot ${statusDotClass(t.status)}"></span>
                <span class="debug-tree-task-title">${esc(shortTitle)}</span>
                <span class="debug-tree-task-state">${esc(statusShortLabel(t.status))}</span>
              </button>
            `;
          };
          const allLedgerBtn = `
            <button type="button" class="debug-tree-task-row${isAgentOnlySel ? ' active' : ''}" data-debug-pick-agent="${esc(a.key)}" title="浏览该 Agent 全部底层请求流水（不按单任务过滤）">
              <span class="debug-dot queued"></span>
              <span class="debug-tree-task-title">全部底层请求流水（全历史）</span>
              <span class="debug-tree-task-state">全部</span>
            </button>
          `;
          const tasksListHtml = `
            ${allLedgerBtn}
            ${aTasks.length === 0 ? '<div class="debug-tree-empty">(当前无任务)</div>' : `
              ${liveTasks.map(renderTaskBtn).join('')}
              ${doneTasks.length > 0 ? `
                <details class="reg-node debug-tree-done-fold" data-fold-key="dbg-done:${esc(a.key)}"${doneTasks.some((t) => t.taskId === selectedTaskId) ? ' open' : ''}>
                  <summary>按任务筛选 · 已完结 (${doneTasks.length}${aTasks.length - liveTasks.length > doneTasks.length ? '+' : ''})</summary>
                  <div class="reg-children">${doneTasks.map(renderTaskBtn).join('')}</div>
                </details>
              ` : ''}
            `}
          `;
          return `
            <details class="reg-node" data-fold-key="dbg-ag:${esc(a.key)}"${agentHasSel ? ' open' : ''}>
              <summary class="debug-tree-agent-sum">
                <span class="debug-tree-agent-name">${esc(roleLabelForAgent(a))}</span>
                <span class="debug-tree-agent-meta">
                  ${liveTasks.length > 0 ? `<span class="debug-pill-live">${liveTasks.length} 运行</span>` : ''}
                  <span class="muted">(${aTasks.length})</span>
                  <button type="button" class="debug-tree-inspect-btn${isAgentOnlySel ? ' active' : ''}" data-debug-pick-agent="${esc(a.key)}" title="查看该 Agent 全部请求上下文">看会话</button>
                </span>
              </summary>
              <div class="reg-children">${tasksListHtml}</div>
            </details>
          `;
        }).join('');
        return `
          <details class="reg-node" data-fold-key="dbg-proj:${esc(proj.id)}"${defaultProjOpen ? ' open' : ''}>
            <summary class="debug-tree-proj-sum">
              <span class="debug-tree-proj-title">${esc(projTitle)}</span>
              ${projLiveCount > 0 ? `<span class="debug-pill-live">${projLiveCount} 运行</span>` : '<span class="muted">空闲</span>'}
            </summary>
            <div class="reg-children">${agentsHtml}</div>
          </details>
        `;
      }).join('')}
    </section>
  `;
}

function computePairDiff(prevItem, currItem, currIndex) {
  if (!prevItem || !currItem) return null;
  const pData = prevItem.data || {};
  const cData = currItem.data || {};
  const prevId = pData.requestId || `#${currIndex}`;
  const currId = cData.requestId || `#${currIndex + 1}`;
  const pMsgs = Array.isArray(pData.request?.messages) ? pData.request.messages : [];
  const cMsgs = Array.isArray(cData.request?.messages) ? cData.request.messages : [];
  const requestAdded = [];
  const requestRemoved = [];
  const requestChanged = [];
  if (cMsgs.length > pMsgs.length) {
    for (let i = pMsgs.length; i < cMsgs.length; i += 1) {
      const m = cMsgs[i] || {};
      const preview = String(m.content || (Array.isArray(m.toolCalls) ? m.toolCalls.map((t) => t.name).join(',') : '')).replace(/\s+/g, ' ').slice(0, 80);
      requestAdded.push(`消息 #${i + 1} [${m.role || 'msg'}]: ${preview || '(空)'}`);
    }
  } else if (cMsgs.length < pMsgs.length) {
    requestRemoved.push(`消息数缩减：${pMsgs.length} → ${cMsgs.length}`);
  }
  const pIn = pData.response?.usage?.inputTokens;
  const cIn = cData.response?.usage?.inputTokens;
  if (typeof pIn === 'number' && typeof cIn === 'number' && pIn !== cIn) {
    requestChanged.push(`输入 tokens：${fmtTokens(pIn)} → ${fmtTokens(cIn)} (${cIn > pIn ? '+' : ''}${fmtTokens(cIn - pIn)})`);
  }
  if (pData.model !== cData.model) {
    requestChanged.push(`模型：${pData.model || '—'} → ${cData.model || '—'}`);
  }
  const responseChanged = [];
  const pTools = Array.isArray(pData.response?.toolCalls) ? pData.response.toolCalls.map((t) => t.name) : [];
  const cTools = Array.isArray(cData.response?.toolCalls) ? cData.response.toolCalls.map((t) => t.name) : [];
  if (pTools.join(',') !== cTools.join(',')) {
    responseChanged.push(`工具调用：[${pTools.join(', ') || '无'}] → [${cTools.join(', ') || '无'}]`);
  }
  const pTxtLen = String(pData.response?.text || '').length;
  const cTxtLen = String(cData.response?.text || '').length;
  if (pTxtLen !== cTxtLen) {
    responseChanged.push(`响应文本长度：${pTxtLen} → ${cTxtLen} 字符`);
  }
  const pOut = pData.response?.usage?.outputTokens;
  const cOut = cData.response?.usage?.outputTokens;
  if (typeof pOut === 'number' && typeof cOut === 'number' && pOut !== cOut) {
    responseChanged.push(`输出 tokens：${fmtTokens(pOut)} → ${fmtTokens(cOut)}`);
  }
  return { prevRequestId: prevId, currRequestId: currId, requestAdded, requestRemoved, requestChanged, responseChanged };
}

export async function renderDebugPane(debugPaneEl, _agent, _taskId) {
  if (!debugPaneEl || !state.debug) return;
  debugPaneEl.classList.toggle('collapsed', Boolean(state.debugCollapsed));
  if (state.debugCollapsed) {
    debugPaneEl.innerHTML = `
      <div class="debug-collapsed-rail">
        <button type="button" class="subtle-btn debug-expand-btn" data-debug-collapse="1" title="展开实时上下文 Debug">« 展开 Debug</button>
        <button type="button" class="subtle-btn" data-debug-close="1" title="关闭 Debug">×</button>
      </div>
    `;
    return;
  }
  if (!debugPaneEl.dataset.scrollBound) {
    debugPaneEl.dataset.scrollBound = '1';
    debugPaneEl.setAttribute('tabindex', '0');
    debugPaneEl.addEventListener('keydown', (ev) => {
      if (ev.key === 'ArrowUp' || ev.key === 'ArrowDown') {
        const total = Number(debugPaneEl.dataset.reqTotal || '0');
        if (total <= 0) return;
        ev.preventDefault();
        const curRaw = Number(debugPaneEl.dataset.reqIdx ?? '-1');
        const cur = curRaw >= 0 ? curRaw : (state.debugReqIndex === null ? total - 1 : Math.min(state.debugReqIndex, total - 1));
        state.debugReqIndex = ev.key === 'ArrowUp' ? Math.max(0, cur - 1) : Math.min(total - 1, cur + 1);
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, null);
      }
    });
  }

  const prevDebugScroll = debugPaneEl.scrollTop;
  const prevDebugFolds = captureFoldState(debugPaneEl);

  // Strict Static Mode: NEVER auto-follow live tasks or chat selection.
  // Only inspect what the user explicitly clicked in the static hierarchy tree.
  const selectedAgentKey = state.debugSelectedAgentKey || null;
  const selectedTaskId = state.debugSelectedTaskId || null;

  const treeHtml = buildStaticHierarchyTreeHtml(selectedAgentKey, selectedTaskId);

  let detailHtml = `
    <div class="debug-static-empty">
      已固定为静态层级视图（不自动跟随任务切换）。<br/>
      请点击上方目录中的任意 <strong>任务</strong> 或 <strong>看会话</strong> 按钮，查看对应上下文与请求详情。
    </div>
  `;

  if (selectedAgentKey) {
    const data = await apiClient.getAgentDebugContext(selectedAgentKey, selectedTaskId, state.debugReqIndex).catch(() => null);
    if (data?.view) {
      const { staticSections, checkpoints, failedAttempts, liveTurn, contextBudget } = data.view;
      const budget = contextBudget || null;
      const reqIndexList = Array.isArray(data.requestIndex) ? data.requestIndex : [];
      const totalReqs = Number.isInteger(data.totalRequests) ? data.totalRequests : reqIndexList.length;

      debugPaneEl.dataset.reqTotal = String(totalReqs);
      const serverActiveIdx = Number.isInteger(data.activeIndex) ? data.activeIndex : (totalReqs > 0 ? totalReqs - 1 : -1);
      if (totalReqs > 0 && state.debugReqIndex === null) {
        // Pin to the initial index on first open so incoming requests NEVER jump the view.
        state.debugReqIndex = serverActiveIdx;
      }
      const reqIdx = totalReqs > 0 ? serverActiveIdx : -1;
      debugPaneEl.dataset.reqIdx = String(reqIdx);
      const activeReqItem = data.activeRequest || null;
      const prevReqItem = data.prevRequest || null;
      const activeReqData = activeReqItem?.data || null;
      const reqIdLabel = activeReqData?.requestId ? `${activeReqData.requestId}` : (activeReqData ? `#${reqIdx + 1}` : '无请求');
      const reqStruct = activeReqData?.request || null;
      const respStruct = activeReqData?.response || null;
      const respUsage = (respStruct && typeof respStruct === 'object' && respStruct.usage) ? respStruct.usage : null;
      const cacheHitRate = (respStruct && typeof respStruct === 'object' && typeof respStruct.cacheHitRate === 'number')
        ? respStruct.cacheHitRate
        : null;
      const respToolCalls = (respStruct && typeof respStruct === 'object' && Array.isArray(respStruct.toolCalls)) ? respStruct.toolCalls : [];
      const respTextOnly = typeof respStruct === 'string'
        ? respStruct
        : (respStruct?.text || respStruct?.summary || '');
      const reqMessages = (reqStruct && Array.isArray(reqStruct.messages)) ? reqStruct.messages : [];
      const reqMessagesPreview = reqMessages.length > 0
        ? reqMessages.map((m, idx) => `[#${idx + 1} ${m.role || 'msg'}] ${String(m.content || (m.toolCalls ? JSON.stringify(m.toolCalls) : '')).slice(0, 600)}`).join('\n\n')
        : (Array.isArray(activeReqData?.layers)
          ? activeReqData.layers.map((l) => `[${l.layer || l.role}] ${String(l.content || '').slice(0, 600)}`).join('\n\n')
          : '暂无发送给模型的消息记录');

      const diffObj = reqIdx > 0
        ? (activeReqItem?.diffWithPrev || computePairDiff(prevReqItem, activeReqItem, reqIdx))
        : null;
      const reqDiffAdded = diffObj?.requestAdded ?? diffObj?.added ?? [];
      const reqDiffRemoved = diffObj?.requestRemoved ?? diffObj?.removed ?? [];
      const reqDiffChanged = diffObj?.requestChanged ?? [];
      const respDiffChanged = diffObj?.responseChanged ?? (diffObj?.changed ?? []).filter((l) => l.startsWith('response'));
      const totalDiffCount = reqDiffAdded.length + reqDiffRemoved.length + reqDiffChanged.length + respDiffChanged.length;
      const diffBadge = diffObj
        ? (totalDiffCount > 0 ? ` (+${reqDiffAdded.length} -${reqDiffRemoved.length} ~${reqDiffChanged.length + respDiffChanged.length})` : ' (无变化)')
        : '';

      const diffHtml = state.debugShowDiff && totalReqs > 0
        ? (diffObj
          ? `<div class="debug-diff-card">
              <div class="debug-diff-head">
                <span><strong>轮次 Diff</strong> · <code>${esc(diffObj.prevRequestId)}</code> → <code>${esc(diffObj.currRequestId)}</code></span>
                <span class="debug-diff-stats">
                  <span class="diff-pill add">+${reqDiffAdded.length}</span>
                  <span class="diff-pill del">-${reqDiffRemoved.length}</span>
                  <span class="diff-pill chg">~${reqDiffChanged.length + respDiffChanged.length}</span>
                </span>
              </div>
              <div class="debug-diff-group">
                <div class="debug-diff-sub">请求上下文变化（Request Diff）</div>
                <div class="diff-block debug-diff-lines">${[
                  ...reqDiffAdded.map((l) => `<div class="diff-line add"><span class="diff-sig">+</span><span>${esc(l)}</span></div>`),
                  ...reqDiffRemoved.map((l) => `<div class="diff-line del"><span class="diff-sig">-</span><span>${esc(l)}</span></div>`),
                  ...reqDiffChanged.map((l) => `<div class="diff-line chg"><span class="diff-sig">~</span><span>${esc(l)}</span></div>`),
                ].join('') || '<div class="diff-line ctx">请求上下文与上一轮一致</div>'}</div>
              </div>
              <div class="debug-diff-group">
                <div class="debug-diff-sub">模型响应变化（Response Diff）</div>
                <div class="diff-block debug-diff-lines">${[
                  ...respDiffChanged.map((l) => `<div class="diff-line chg"><span class="diff-sig">~</span><span>${esc(l)}</span></div>`),
                ].join('') || '<div class="diff-line ctx">模型响应与上一轮一致</div>'}</div>
              </div>
            </div>`
          : '<div class="debug-diff-card"><div class="muted">当前为首条请求（#1），无上一轮可做 Diff 对比</div></div>')
        : '';

      const reqSelectHtml = totalReqs > 0
        ? `<select id="debug-req-select" class="debug-select compact" aria-label="按序号选择请求">
            ${reqIndexList.map((r, i) => {
              const ph = r.phase === 'intake' ? '理解' : '执行';
              const rid = r.requestId || `#${i + 1}`;
              return `<option value="${i}"${i === reqIdx ? ' selected' : ''}>#${i + 1} / ${totalReqs} · ${esc(rid)} · ${ph}</option>`;
            }).join('')}
          </select>`
        : '';

      const selTaskObj = selectedTaskId
        ? (state.allTasks.find((t) => t.taskId === selectedTaskId) || state.tasks.find((t) => t.taskId === selectedTaskId))
        : null;
      const selTitle = selTaskObj
        ? `${selTaskObj.title || selectedTaskId} (${selectedTaskId})`
        : `${selectedAgentKey}（全部会话请求）`;

      const budgetHtml = budget
        ? `<div class="debug-budget-card">
            <div class="debug-budget-head">
              <span>上下文窗口</span>
              <span><strong>${esc(fmtTokens(budget.usedTokens))}</strong> / ${esc(fmtTokens(budget.windowTokens))} tokens (${esc(String(budget.usedPercent))}%)</span>
            </div>
            <div class="debug-budget-bar"><div class="debug-budget-fill" style="width:${Math.min(100, Math.max(0, Number(budget.usedPercent) || 0))}%"></div></div>
            <div class="debug-budget-breakdown">
              <span>系统 ${esc(fmtTokens(budget.systemPromptTokens))}</span>
              <span>角色 ${esc(fmtTokens(budget.rolePromptTokens))}</span>
              <span>AGENTS ${esc(fmtTokens(budget.agentsMdTokens || 0))}</span>
              <span>Skills ${esc(fmtTokens(budget.skillsTokens || 0))}</span>
              <span>工具 ${esc(fmtTokens(budget.toolsTokens))}</span>
              <span>Checkpoints ${esc(fmtTokens(budget.checkpointsTotalTokens))}</span>
              <span>Live Turn ${esc(fmtTokens(budget.liveTurnTokens))}</span>
            </div>
          </div>`
        : '';
      const reqSummaryHtml = activeReqData
        ? `<div class="debug-req-meta">
            <span>缓存命中率：<strong>${cacheHitRate !== null ? `${esc(String(cacheHitRate))}%` : '—'}</strong></span>
            ${respUsage ? `<span>输入 ${esc(fmtTokens(respUsage.inputTokens))}${respUsage.cachedInputTokens ? `（缓存 ${esc(fmtTokens(respUsage.cachedInputTokens))}）` : ''} · 输出 ${esc(fmtTokens(respUsage.outputTokens))}</span>` : '<span class="muted">等待模型用量回执</span>'}
          </div>`
        : '';
      const toolsText = (staticSections.tools || []).map((t) => `- ${t.name}: ${t.description}`).join('\n');
      const agentsMdList = Array.isArray(staticSections.agentsMd) ? staticSections.agentsMd : [];
      const agentsMdText = agentsMdList.length > 0
        ? agentsMdList.map((d) => `=== [${d.scope}] ${d.path} (${fmtTokens(d.tokens)} tokens) ===\n${d.content}`).join('\n\n')
        : '（未加载 AGENTS.md）';
      const skillsList = Array.isArray(staticSections.skills) ? staticSections.skills : [];
      const skillsText = skillsList.length > 0
        ? skillsList.map((s) => `- ${s.name} [${s.scope}] (${s.path})\n  ${s.description}`).join('\n')
        : '（未发现可用 Skill）';
      const ckptHtml = checkpoints.length > 0
        ? checkpoints.map((c) => {
            const tokenPill = `<span class="debug-token-pill">${esc(fmtTokens(c.tokens || 0))} tokens</span>`;
            return renderCheckpoint3LayerItem(selectedTaskId || '', c, { openLevel2: false, extraMeta: tokenPill });
          }).join('')
        : '<div class="muted">暂无已提交 Checkpoint</div>';
      const failHtml = failedAttempts.map((f) => `
        <div class="debug-entry fail">
          <div><strong>失败分支 ${esc(f.checkpointId)}</strong> · ${esc(f.reason)}</div>
          <div>${esc(f.summary)}</div>
        </div>
      `).join('');
      const toolCallNamesBrief = respToolCalls.slice(0, 4).map((tc) => tc.name || 'tool').join(', ');
      const toolCallsHtml = respToolCalls.length > 0
        ? `<details class="debug-fold" data-fold-key="dbg-resp-tools">
            <summary>工具调用（${respToolCalls.length} 次${toolCallNamesBrief ? `：${esc(toolCallNamesBrief)}${respToolCalls.length > 4 ? '…' : ''}` : ''}）</summary>
            <div class="debug-resp-tools" style="margin-top:6px;">
              ${respToolCalls.map((tc, i) => {
                const argStr = typeof tc.arguments === 'string' ? tc.arguments : JSON.stringify(tc.arguments ?? {}, null, 2);
                return `<details class="debug-fold" data-fold-key="dbg-tc-${i}"><summary><code>${esc(tc.name || 'tool')}</code> <span class="muted">(${argStr.length} 字符)</span></summary><pre>${esc(argStr)}</pre></details>`;
              }).join('')}
            </div>
          </details>`
        : '<div class="muted" style="font-size:11px;">工具调用（0 次）</div>';

      detailHtml = `
        <div class="debug-bind-banner locked">
          <div class="debug-bind-info">
            <span class="debug-bind-tag">静态已选</span>
            <span class="debug-bind-preview" title="${esc(selTitle)}">${esc(selTitle)}</span>
          </div>
          <button type="button" class="subtle-btn" data-debug-clear-selection="1">收起详情</button>
        </div>
        ${totalReqs > 0 ? `
          <div class="debug-nav-row">
            ${reqSelectHtml}
            <span class="debug-nav-btns">
              <button type="button" class="subtle-btn" data-debug-nav="prev"${reqIdx <= 0 ? ' disabled' : ''}>↑ 上一轮</button>
              <button type="button" class="subtle-btn" data-debug-nav="next"${reqIdx >= totalReqs - 1 ? ' disabled' : ''}>↓ 下一轮</button>
              <button type="button" class="subtle-btn${state.debugShowDiff ? ' active-toggle' : ''}" data-debug-diff-toggle="1">${state.debugShowDiff ? '隐藏 Diff' : 'Diff'}${esc(diffBadge)}</button>
            </span>
          </div>
        ` : '<div class="muted" style="font-size:11.5px;">该节点暂无模型请求记录</div>'}
        ${diffHtml}
        <section class="debug-part-card debug-part-req">
          <div class="debug-part-head"><span>第一部分 · 请求统计（Request）</span><span class="muted">${activeReqData?.model ? esc(activeReqData.model) : ''}</span></div>
          ${budgetHtml}
          <details class="debug-fold" data-fold-key="dbg-sys"><summary>系统提示词${budget ? ` · ${esc(fmtTokens(budget.systemPromptTokens))} tokens` : ''}</summary><pre>${esc(reqStruct?.systemPrompt || staticSections.systemPrompt || '')}</pre></details>
          <details class="debug-fold" data-fold-key="dbg-role"><summary>角色提示词${budget ? ` · ${esc(fmtTokens(budget.rolePromptTokens))} tokens` : ''}</summary><pre>${esc(reqStruct?.rolePrompt || staticSections.rolePrompt || '')}</pre></details>
          <details class="debug-fold" data-fold-key="dbg-agents"><summary>AGENTS.md（${agentsMdList.length} 份）${budget ? ` · ${esc(fmtTokens(budget.agentsMdTokens || 0))} tokens` : ''}</summary><pre>${esc(agentsMdText)}</pre></details>
          <details class="debug-fold" data-fold-key="dbg-skills"><summary>Skills（${skillsList.length} 个）${budget ? ` · ${esc(fmtTokens(budget.skillsTokens || 0))} tokens` : ''}</summary><pre>${esc(skillsText)}</pre></details>
          <details class="debug-fold" data-fold-key="dbg-tools"><summary>工具列表（${(reqStruct?.tools?.length ?? staticSections.tools?.length ?? 0)} 个）${budget ? ` · ${esc(fmtTokens(budget.toolsTokens))} tokens` : ''}</summary><pre>${esc(toolsText)}</pre></details>
          <details class="debug-fold" data-fold-key="dbg-ckpts"><summary>Checkpoints（${checkpoints.length} 个）${budget ? ` · ${esc(fmtTokens(budget.checkpointsTotalTokens))} tokens` : ''}</summary><div style="margin-top:6px;display:flex;flex-direction:column;gap:6px;">${ckptHtml}${failHtml}</div></details>
          <details class="debug-fold" data-fold-key="dbg-live-msgs"><summary>Live Turn 请求消息（${reqMessages.length || liveTurn.length} 条${budget ? ` · ${esc(fmtTokens(budget.liveTurnTokens))} tokens` : ''}）</summary><pre class="debug-payload-pre">${esc(reqMessagesPreview)}</pre></details>
          ${activeReqData ? `<div class="reg-tree">${renderRegistryTree(`原始 Request 结构 (${reqIdLabel})`, reqStruct || { layers: activeReqData.layers || [] }, false)}</div>` : ''}
        </section>
        <section class="debug-part-card debug-part-resp">
          <div class="debug-part-head"><span>第二部分 · 响应统计（Response）</span><span class="muted">${activeReqData?.requestId ? esc(activeReqData.requestId) : ''}</span></div>
          ${reqSummaryHtml}
          ${respTextOnly ? `<details class="debug-fold" data-fold-key="dbg-resp-text"><summary>响应文本输出（${respTextOnly.length} 字符）</summary><pre class="debug-payload-pre">${esc(respTextOnly)}</pre></details>` : '<div class="muted" style="font-size:11px;">响应文本输出（0 字符）</div>'}
          ${toolCallsHtml}
          ${respStruct ? `<div class="reg-tree">${renderRegistryTree(`原始 Response 结构 (${reqIdLabel})`, respStruct, false)}</div>` : '<div class="muted" style="font-size:11px;">暂无响应结构记录</div>'}
        </section>
      `;
    }
  } else {
    debugPaneEl.dataset.reqTotal = '0';
    debugPaneEl.dataset.reqIdx = '-1';
  }

  const nextDebugHtml = `
    <div class="debug-pane-head">
      <strong>分层上下文（Debug）</strong>
      <span style="display:flex;gap:4px;align-items:center;">
        <button type="button" class="subtle-btn" data-debug-collapse="1" title="收起 Debug 面板">收起 »</button>
        <button type="button" class="subtle-btn" data-debug-close="1" title="关闭 Debug">×</button>
      </span>
    </div>
    ${treeHtml}
    ${detailHtml}
  `;
  if (debugPaneEl.dataset.lastHtml === nextDebugHtml) return;
  debugPaneEl.dataset.lastHtml = nextDebugHtml;
  debugPaneEl.innerHTML = nextDebugHtml;
  restoreFoldState(debugPaneEl, prevDebugFolds);
  document.getElementById('debug-req-select')?.addEventListener('change', (ev) => {
    const idx = Number(ev.target.value);
    if (!Number.isNaN(idx) && idx >= 0) {
      state.debugReqIndex = idx;
      const sel = findCurrentSelection();
      void renderDebugPane(debugPaneEl, sel.agent, null);
    }
  });
  debugPaneEl.scrollTop = prevDebugScroll;
}
