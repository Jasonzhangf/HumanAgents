import { apiClient } from '../api/client.js';
import { state, findCurrentSelection } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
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

export async function renderDebugPane(debugPaneEl, agent, taskId) {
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
    debugPaneEl.addEventListener('scroll', () => {
      state.debugStickToBottom = (debugPaneEl.scrollHeight - debugPaneEl.scrollTop - debugPaneEl.clientHeight) < 60;
    });
    debugPaneEl.addEventListener('keydown', (ev) => {
      if (ev.key === 'ArrowUp' || ev.key === 'ArrowDown') {
        ev.preventDefault();
        const total = Number(debugPaneEl.dataset.reqTotal || '0');
        if (total <= 0) return;
        const curRaw = Number(debugPaneEl.dataset.reqIdx ?? '-1');
        const cur = curRaw >= 0 ? curRaw : (state.debugReqIndex === null ? total - 1 : Math.min(state.debugReqIndex, total - 1));
        state.debugLocked = true;
        state.debugReqIndex = ev.key === 'ArrowUp' ? Math.max(0, cur - 1) : Math.min(total - 1, cur + 1);
        const sel = findCurrentSelection();
        if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      }
    });
  }
  const prevDebugScroll = debugPaneEl.scrollTop;
  const { ws: activeWs } = findCurrentSelection();
  const activeScopeKey = state.debugScopeOverride
    || (state.scopeType === 'global' ? 'global' : (activeWs?.id || 'global'));
  const scopeProjects = activeScopeKey === 'global'
    ? (state.globalProjects || [])
    : ((state.workspaces || []).find((w) => w.id === activeScopeKey)?.projects || []);

  // Ensure global CEO scope also exposes its 3 canonical agent roles (显式/CEO, 隐式编排, 记忆 Agent)
  const normalizeProjectAgents = (p) => {
    const base = Array.isArray(p.agents) ? [...p.agents] : [];
    const hasMem = base.some((a) => a.role === 'memory' || String(a.key || '').endsWith(':memory'));
    if (!hasMem && p.id) {
      base.push({ key: `${p.id}:memory`, name: '记忆 Agent', role: 'memory', live: false, runtimeStatus: 'idle' });
    }
    return base;
  };
  const scopeAgents = scopeProjects.flatMap((p) => normalizeProjectAgents(p).map((a) => ({ proj: p, agent: a })));
  const effTaskId = state.debugAgentKey ? null : (state.debugLocked ? state.selectedTaskId : taskId);
  const taskObj = effTaskId ? (state.tasks.find((t) => t.taskId === effTaskId) || state.allTasks.find((t) => t.taskId === effTaskId)) : null;
  const defaultScopeAgentKey = scopeAgents.some((x) => x.agent.key === agent.key)
    ? agent.key
    : (scopeAgents[0]?.agent.key || agent.key);
  const ctxAgentKey = state.debugAgentKey
    || ((taskObj?.agentKey && taskObj.agentKey !== 'user' && scopeAgents.some((x) => x.agent.key === taskObj.agentKey)) ? taskObj.agentKey : defaultScopeAgentKey);

  const scopeContexts = new Map();
  await Promise.all(
    scopeAgents.map(async ({ agent: a }) => {
      const tParam = a.key === ctxAgentKey ? effTaskId : null;
      const res = await apiClient.getAgentDebugContext(a.key, tParam).catch(() => null);
      if (res) scopeContexts.set(a.key, res);
    }),
  );
  const data = scopeContexts.get(ctxAgentKey)
    || await apiClient.getAgentDebugContext(ctxAgentKey, effTaskId).catch(() => null);
  if (!data?.view) return;
  const { staticSections, checkpoints, failedAttempts, liveTurn, contextBudget } = data.view;
  const binding = data.binding || null;
  const fmtTokens = (n) => {
    const v = Number(n || 0);
    if (v >= 1000) return `${(v / 1000).toFixed(v % 1000 === 0 ? 0 : 1)}K`;
    return String(v);
  };
  const budget = contextBudget || null;
  const ctxPill = document.getElementById('composer-context-indicator');
  const ctxRing = document.getElementById('composer-ctx-ring');
  const ctxText = document.getElementById('composer-ctx-text');
  if (ctxPill && ctxRing && ctxText) {
    const pct = budget ? Math.min(100, Math.max(0, Number(budget.usedPercent) || 0)) : 0;
    const win = budget?.windowTokens || state.contextWindowTokens || 262144;
    const used = budget?.usedTokens || 0;
    const fmtK = (n) => (n >= 1000 ? `${(n / 1000).toFixed(n >= 100000 ? 0 : 1)}K` : String(n));
    const circumference = 43.98;
    ctxRing.setAttribute('stroke-dashoffset', String((circumference * (1 - pct / 100)).toFixed(2)));
    ctxText.textContent = `${pct}% · ${fmtK(used)}/${fmtK(win)}`;
    ctxPill.classList.toggle('warn', pct >= 70 && pct < 85);
    ctxPill.classList.toggle('danger', pct >= 85);
    ctxPill.title = budget
      ? `上下文占用 ${pct}%（${used} / ${win} tokens）· 系统 ${budget.systemPromptTokens} · 角色 ${budget.rolePromptTokens} · Checkpoints ${budget.checkpointsTotalTokens} · Live ${budget.liveTurnTokens}`
      : `当前上下文窗口 ${fmtK(win)} tokens`;
  }
  const rawReqList = Array.isArray(data.requests) ? data.requests : [];
  // Build Session (taskId / Q&A) filter options from this agent's requests
  const sessionBuckets = new Map();
  for (const r of rawReqList) {
    const sid = r?.data?.taskId || '__qa__';
    if (!sessionBuckets.has(sid)) {
      const tk = sid === '__qa__'
        ? null
        : (state.allTasks.find((t) => t.taskId === sid) || state.tasks.find((t) => t.taskId === sid));
      const label = sid === '__qa__'
        ? '直接问答 / 路由'
        : `${(tk?.title || sid).slice(0, 22)}${(tk?.title || '').length > 22 ? '…' : ''} (${sid})`;
      sessionBuckets.set(sid, { id: sid, label, count: 0 });
    }
    sessionBuckets.get(sid).count += 1;
  }
  const activeSessionFilter = (state.debugSessionFilter && state.debugSessionFilter !== 'all' && sessionBuckets.has(state.debugSessionFilter))
    ? state.debugSessionFilter
    : 'all';
  const reqList = activeSessionFilter === 'all'
    ? rawReqList
    : rawReqList.filter((r) => (r?.data?.taskId || '__qa__') === activeSessionFilter);

  debugPaneEl.dataset.reqTotal = String(reqList.length);
  const defaultIdx = reqList.length > 0 ? reqList.length - 1 : -1;
  const reqIdx = reqList.length > 0
    ? (state.debugReqIndex === null ? defaultIdx : Math.max(0, Math.min(state.debugReqIndex, reqList.length - 1)))
    : -1;
  debugPaneEl.dataset.reqIdx = String(reqIdx);
  const activeReqItem = reqIdx >= 0 ? reqList[reqIdx] : null;
  const prevReqItem = reqIdx > 0 ? reqList[reqIdx - 1] : null;
  const activeReqData = activeReqItem?.data || null;
  const reqIdLabel = activeReqData?.requestId ? `${activeReqData.requestId}` : (activeReqData ? `#${reqIdx + 1}` : '无请求');
  const reqPhase = activeReqData?.phase === 'intake' ? '理解/路由' : (activeReqData?.phase === 'execution' ? '执行轮次' : (activeReqData?.phase || '会话'));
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

  // Always compute accurate Diff against prevReqItem whenever reqIdx > 0 so #N never falsely claims #1!
  const computePairDiff = (prevItem, currItem, currIndex) => {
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
  };

  const diffObj = reqIdx > 0
    ? ((activeSessionFilter === 'all' && activeReqItem?.diffWithPrev) ? activeReqItem.diffWithPrev : computePairDiff(prevReqItem, activeReqItem, reqIdx))
    : null;
  const reqDiffAdded = diffObj?.requestAdded ?? diffObj?.added ?? [];
  const reqDiffRemoved = diffObj?.requestRemoved ?? diffObj?.removed ?? [];
  const reqDiffChanged = diffObj?.requestChanged ?? [];
  const respDiffChanged = diffObj?.responseChanged ?? (diffObj?.changed ?? []).filter((l) => l.startsWith('response'));
  const totalDiffCount = reqDiffAdded.length + reqDiffRemoved.length + reqDiffChanged.length + respDiffChanged.length;
  const diffBadge = diffObj
    ? (totalDiffCount > 0 ? ` (+${reqDiffAdded.length} -${reqDiffRemoved.length} ~${reqDiffChanged.length + respDiffChanged.length})` : ' (无变化)')
    : '';
  const diffHtml = state.debugShowDiff && reqList.length > 0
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
      : `<div class="debug-diff-card"><div class="muted">当前为该列表首条请求（#1），无上一轮可做 Diff 对比</div></div>`)
    : '';

  const sessionFilterHtml = rawReqList.length > 0
    ? `<div class="debug-filter-row">
        <label class="debug-filter-label" for="debug-session-select">Session</label>
        <select id="debug-session-select" class="debug-select">
          <option value="all"${activeSessionFilter === 'all' ? ' selected' : ''}>全部 Session（${rawReqList.length} 条请求）</option>
          ${Array.from(sessionBuckets.values()).map((b) => `<option value="${esc(b.id)}"${activeSessionFilter === b.id ? ' selected' : ''}>${esc(b.label)} · ${b.count} 条</option>`).join('')}
        </select>
      </div>`
    : '';

  const reqSelectHtml = reqList.length > 0
    ? `<select id="debug-req-select" class="debug-select compact" aria-label="按序号选择请求">
        ${reqList.map((r, i) => {
          const rd = r.data || {};
          const ph = rd.phase === 'intake' ? '理解' : '执行';
          const rid = rd.requestId || `#${i + 1}`;
          return `<option value="${i}"${i === reqIdx ? ' selected' : ''}>#${i + 1} / ${reqList.length} · ${esc(rid)} · ${ph}</option>`;
        }).join('')}
      </select>`
    : '';

  const boundSeq = activeReqData?.userMsgSeq ?? binding?.userSeq ?? state.selectedUserSeq;
  const boundPreview = activeReqData?.userPreview ?? binding?.userPreview ?? '';
  const boundTask = activeReqData?.taskId ?? binding?.taskId ?? effTaskId;
  const boundTypeLabel = binding?.boundType === 'qa_request' || (!boundTask && activeReqData?.phase === 'intake')
    ? '直接问答'
    : (boundTask ? `任务 ${boundTask}` : '会话最新');
  const bindBannerHtml = `
    <div class="debug-bind-banner${state.debugLocked ? ' locked' : ''}">
      <div class="debug-bind-info">
        <span class="debug-bind-tag">${state.debugLocked ? '已锁定请求' : '自动跟随'}</span>
        <span>${boundSeq !== null && boundSeq !== undefined ? `#${boundSeq} · ` : ''}${esc(boundTypeLabel)}</span>
        ${boundPreview ? `<span class="debug-bind-preview" title="${esc(boundPreview)}">${esc(boundPreview)}</span>` : ''}
      </div>
      ${state.debugLocked ? '<button type="button" class="subtle-btn" data-debug-follow-latest="1">跟随最新</button>' : ''}
    </div>
  `;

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
    ? checkpoints.map((c, idx) => {
        const isLast = idx === checkpoints.length - 1;
        const tokenPill = `<span class="debug-token-pill">${esc(fmtTokens(c.tokens || 0))} tokens</span>`;
        return renderCheckpoint3LayerItem(effTaskId || '', c, { openLevel2: false, extraMeta: tokenPill });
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

  // Build hierarchical Scope (CEO / Workspace) -> Projects -> Parallel Agents -> Ordered Requests tree
  const scopeTabsHtml = `
    <div class="debug-scope-tabs" role="tablist" aria-label="Debug 作用域切换">
      <button type="button" class="debug-scope-tab ${activeScopeKey === 'global' ? 'active' : ''}" data-debug-scope="global">CEO 全局</button>
      ${(state.workspaces || []).map((w) => `
        <button type="button" class="debug-scope-tab ${activeScopeKey === w.id ? 'active' : ''}" data-debug-scope="${esc(w.id)}">${esc(w.name)}</button>
      `).join('')}
    </div>
  `;
  const sortedScopeProjects = [...scopeProjects].sort((a, b) => {
    const aLive = state.allTasks.filter((t) => ['running', 'queued'].includes(t.status) && t.projectId === a.id).length;
    const bLive = state.allTasks.filter((t) => ['running', 'queued'].includes(t.status) && t.projectId === b.id).length;
    return bLive - aLive;
  });
  const hierarchyTreeHtml = `
    <section class="debug-tree-card" aria-label="分层作用域与 Agent 选择器">
      ${scopeTabsHtml}
      ${sortedScopeProjects.map((p) => {
        const pLive = state.allTasks.filter((t) => ['running', 'queued'].includes(t.status) && (t.projectId === p.id || (activeScopeKey === 'global' && (!t.projectId || t.agentKey?.startsWith(`${p.id}:`))))).length;
        const agentsColsHtml = normalizeProjectAgents(p).map((a) => {
          const aCtx = scopeContexts.get(a.key);
          const aReqs = Array.isArray(aCtx?.requests) ? aCtx.requests : [];
          const aLive = state.allTasks.filter((t) => ['running', 'queued'].includes(t.status) && (t.agentKey === a.key || t.currentOwner === a.key)).length;
          const isCurAgent = a.key === ctxAgentKey;
          const roleLabel = a.role === 'ceo'
            ? '显式编排 (CEO)'
            : (a.role === 'explicit' ? '显式编排' : (a.role === 'implicit' ? '隐式编排' : '记忆 Agent'));
          return `
            <button type="button" class="debug-agent-tab${isCurAgent ? ' active' : ''}${aLive > 0 ? ' busy' : ''}" data-debug-pick-agent="${esc(a.key)}" title="查看 ${esc(roleLabel)} 的 Session 与请求列表">
              <span class="debug-agent-name">${esc(roleLabel)}</span>
              <span class="${aLive > 0 ? 'rt-badge-busy' : 'muted'}" style="font-size:10px;">${aLive > 0 ? `忙碌 ${aLive}` : `${aReqs.length} 条`}</span>
            </button>
          `;
        }).join('');
        return `
          <div class="debug-proj-block${pLive > 0 ? ' busy' : ''}">
            <div class="debug-proj-head">
              <span class="debug-proj-name">${esc(p.name)}</span>
              <span class="${pLive > 0 ? 'rt-badge-busy' : 'muted'}" style="font-size:10.5px;">${pLive > 0 ? `运行 ${pLive}` : '空闲'}</span>
            </div>
            <div class="debug-agents-grid">${agentsColsHtml}</div>
          </div>
        `;
      }).join('') || '<div class="muted" style="font-size:11px;">当前作用域无注册项目</div>'}
    </section>
  `;

  const focusLabel = taskObj ? `${taskObj.title.slice(0, 14)}${taskObj.title.length > 14 ? '…' : ''} (${effTaskId})` : (scopeAgents.find((x) => x.agent.key === ctxAgentKey)?.agent.name || agent.name);
  if (document.activeElement && debugPaneEl.contains(document.activeElement) && document.activeElement.tagName === 'SELECT') {
    return;
  }
  const prevDebugFolds = captureFoldState(debugPaneEl);
  const nextDebugHtml = `
    <div class="debug-pane-head">
      <span class="debug-pane-title">实时上下文（Debug）</span>
      <span class="debug-pane-controls">
        <button type="button" class="subtle-btn" data-debug-collapse="1" title="折叠 Debug 面板">» 折叠</button>
        <button type="button" class="subtle-btn" data-debug-close="1" title="关闭 Debug 面板">× 关闭</button>
      </span>
    </div>
    ${hierarchyTreeHtml}
    ${sessionFilterHtml}
    ${bindBannerHtml}
    ${reqList.length > 0 ? `
      <div class="debug-nav-bar">
        ${reqSelectHtml}
        <span class="debug-nav-actions">
          <button type="button" class="subtle-btn" data-debug-nav="prev" ${reqIdx <= 0 ? 'disabled' : ''}>↑ 上一轮</button>
          <button type="button" class="subtle-btn" data-debug-nav="next" ${reqIdx >= reqList.length - 1 ? 'disabled' : ''}>↓ 下一轮</button>
          <button type="button" class="subtle-btn${state.debugShowDiff ? ' active-toggle' : ''}" data-debug-diff-toggle="1">${state.debugShowDiff ? '隐藏 Diff' : 'Diff'}${esc(diffBadge)}</button>
        </span>
      </div>
    ` : '<div class="muted">当前选定 Agent 暂无模型请求记录</div>'}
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
  if (debugPaneEl.dataset.lastHtml === nextDebugHtml) return;
  debugPaneEl.dataset.lastHtml = nextDebugHtml;
  debugPaneEl.innerHTML = nextDebugHtml;
  restoreFoldState(debugPaneEl, prevDebugFolds);
  document.getElementById('debug-session-select')?.addEventListener('change', (ev) => {
    state.debugSessionFilter = ev.target.value || 'all';
    state.debugReqIndex = null;
    state.debugLocked = true;
    const sel = findCurrentSelection();
    if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
  });
  document.getElementById('debug-req-select')?.addEventListener('change', (ev) => {
    const idx = Number(ev.target.value);
    if (!Number.isNaN(idx) && idx >= 0) {
      state.debugReqIndex = idx;
      state.debugLocked = true;
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
    }
  });
  if (state.debugStickToBottom) {
    debugPaneEl.scrollTop = debugPaneEl.scrollHeight;
  } else {
    debugPaneEl.scrollTop = prevDebugScroll;
  }
}
