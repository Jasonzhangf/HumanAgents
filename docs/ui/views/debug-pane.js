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
  const effTaskId = state.debugLocked ? state.selectedTaskId : taskId;
  const taskObj = effTaskId ? state.tasks.find((t) => t.taskId === effTaskId) : null;
  const ctxAgentKey = (taskObj?.agentKey && taskObj.agentKey !== 'user') ? taskObj.agentKey : agent.key;
  const data = await apiClient.getAgentDebugContext(ctxAgentKey, effTaskId).catch(() => null);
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
  const reqList = Array.isArray(data.requests) ? data.requests : [];
  debugPaneEl.dataset.reqTotal = String(reqList.length);
  const serverSelectedIdx = typeof data.selectedIndex === 'number' && data.selectedIndex >= 0
    ? Math.min(data.selectedIndex, Math.max(0, reqList.length - 1))
    : reqList.length - 1;
  const reqIdx = reqList.length > 0
    ? (state.debugReqIndex === null ? serverSelectedIdx : Math.max(0, Math.min(state.debugReqIndex, reqList.length - 1)))
    : -1;
  debugPaneEl.dataset.reqIdx = String(reqIdx);
  const activeReqItem = reqIdx >= 0 ? reqList[reqIdx] : null;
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

  const diffObj = activeReqItem?.diffWithPrev || null;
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
      : `<div class="debug-diff-card"><div class="muted">当前为会话首轮（#1），无上一轮可做 Diff 对比</div></div>`)
    : '';

  const turnStripHtml = reqList.length > 0
    ? `<div class="debug-turn-strip" role="tablist" aria-label="会话轮次切换">${reqList.map((r, i) => {
        const rd = r.data || {};
        const ph = rd.phase === 'intake' ? '理解' : '执行';
        const dPrev = r.diffWithPrev;
        const hasDiff = Boolean(dPrev && ((dPrev.added?.length || 0) + (dPrev.removed?.length || 0) + (dPrev.changed?.length || 0) > 0));
        const tip = [rd.requestId || `#${i + 1}`, rd.taskId ? `任务 ${rd.taskId}` : 'Q&A', rd.userPreview || ''].filter(Boolean).join(' · ');
        return `<button type="button" class="debug-turn-pill${i === reqIdx ? ' active' : ''}" data-debug-turn-idx="${i}" title="${esc(tip)}">#${i + 1} ${ph}${hasDiff ? '<span class="diff-dot"></span>' : ''}</button>`;
      }).join('')}</div>`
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
        return renderCheckpoint3LayerItem(effTaskId || '', c, { openLevel2: isLast, extraMeta: tokenPill });
      }).join('')
    : '<div class="muted">暂无已提交 Checkpoint</div>';
  const failHtml = failedAttempts.map((f) => `
    <div class="debug-entry fail">
      <div><strong>失败分支 ${esc(f.checkpointId)}</strong> · ${esc(f.reason)}</div>
      <div>${esc(f.summary)}</div>
    </div>
  `).join('');
  const toolCallsHtml = respToolCalls.length > 0
    ? `<div class="debug-resp-tools">
        <div class="debug-sub-label">工具调用（${respToolCalls.length}）</div>
        ${respToolCalls.map((tc) => `<div class="debug-tool-call-item"><code>${esc(tc.name || 'tool')}</code><pre>${esc(typeof tc.arguments === 'string' ? tc.arguments : JSON.stringify(tc.arguments ?? {}, null, 2))}</pre></div>`).join('')}
      </div>`
    : '';
  const focusLabel = taskObj ? `${taskObj.title.slice(0, 14)}${taskObj.title.length > 14 ? '…' : ''} (${effTaskId})` : agent.name;
  const prevDebugFolds = captureFoldState(debugPaneEl);
  debugPaneEl.innerHTML = `
    <div class="debug-pane-head"><span>实时上下文（Debug）</span><span class="muted" title="${esc(effTaskId || '')}">${esc(focusLabel)}</span></div>
    ${bindBannerHtml}
    ${reqList.length > 0 ? `
      <div class="debug-nav-bar">
        <span>轮次 <strong>${reqIdx + 1}/${reqList.length}</strong> · <code>${esc(reqIdLabel)}</code> · ${esc(reqPhase)}</span>
        <span class="debug-nav-actions">
          <button type="button" class="subtle-btn" data-debug-nav="prev" ${reqIdx <= 0 ? 'disabled' : ''}>↑ 上一轮</button>
          <button type="button" class="subtle-btn" data-debug-nav="next" ${reqIdx >= reqList.length - 1 ? 'disabled' : ''}>↓ 下一轮</button>
          <button type="button" class="subtle-btn${state.debugShowDiff ? ' active-toggle' : ''}" data-debug-diff-toggle="1">${state.debugShowDiff ? '隐藏 Diff' : 'Diff'}${esc(diffBadge)}</button>
        </span>
      </div>
      ${turnStripHtml}
    ` : '<div class="muted">当前会话暂无模型请求记录（发送消息或点击左侧请求后显示）</div>'}
    ${diffHtml}
    <section class="debug-part-card debug-part-req">
      <div class="debug-part-head"><span>第一部分 · 请求与上下文（Request）</span><span class="muted">${activeReqData?.model ? esc(activeReqData.model) : ''}</span></div>
      ${budgetHtml}
      <details class="debug-fold" data-fold-key="dbg-sys"><summary>系统提示词${budget ? ` · ${esc(fmtTokens(budget.systemPromptTokens))} tokens` : ''}</summary><pre>${esc(reqStruct?.systemPrompt || staticSections.systemPrompt || '')}</pre></details>
      <details class="debug-fold" data-fold-key="dbg-role"><summary>角色提示词${budget ? ` · ${esc(fmtTokens(budget.rolePromptTokens))} tokens` : ''}</summary><pre>${esc(reqStruct?.rolePrompt || staticSections.rolePrompt || '')}</pre></details>
      <details class="debug-fold" data-fold-key="dbg-agents"><summary>AGENTS.md（${agentsMdList.length} 份）${budget ? ` · ${esc(fmtTokens(budget.agentsMdTokens || 0))} tokens` : ''}</summary><pre>${esc(agentsMdText)}</pre></details>
      <details class="debug-fold" data-fold-key="dbg-skills"><summary>Skills（${skillsList.length} 个）${budget ? ` · ${esc(fmtTokens(budget.skillsTokens || 0))} tokens` : ''}</summary><pre>${esc(skillsText)}</pre></details>
      <details class="debug-fold" data-fold-key="dbg-tools"><summary>工具列表（${(reqStruct?.tools?.length ?? staticSections.tools?.length ?? 0)}）${budget ? ` · ${esc(fmtTokens(budget.toolsTokens))} tokens` : ''}</summary><pre>${esc(toolsText)}</pre></details>
      <details class="debug-fold" data-fold-key="dbg-ckpts"><summary>Checkpoints（${checkpoints.length}）${budget ? ` · ${esc(fmtTokens(budget.checkpointsTotalTokens))} tokens` : ''}</summary><div style="margin-top:6px;display:flex;flex-direction:column;gap:6px;">${ckptHtml}${failHtml}</div></details>
      <div class="debug-sub-label">Lifetime / Live Turn · 发送给模型的请求消息（${reqMessages.length || liveTurn.length} 条）</div>
      <pre class="debug-payload-pre">${esc(reqMessagesPreview)}</pre>
      ${activeReqData ? `<div class="reg-tree">${renderRegistryTree(`原始 Request 结构 (${reqIdLabel})`, reqStruct || { layers: activeReqData.layers || [] }, false)}</div>` : ''}
    </section>
    <section class="debug-part-card debug-part-resp">
      <div class="debug-part-head"><span>第二部分 · 模型响应（Response）</span><span class="muted">${activeReqData?.requestId ? esc(activeReqData.requestId) : ''}</span></div>
      ${reqSummaryHtml}
      ${respTextOnly ? `<div class="debug-sub-label">响应文本输出</div><pre class="debug-payload-pre">${esc(respTextOnly)}</pre>` : '<div class="muted">（无文本输出，见下方工具调用）</div>'}
      ${toolCallsHtml}
      ${respStruct ? `<div class="reg-tree">${renderRegistryTree(`原始 Response 结构 (${reqIdLabel})`, respStruct, false)}</div>` : '<div class="muted">暂无响应结构记录</div>'}
    </section>
  `;
  restoreFoldState(debugPaneEl, prevDebugFolds);
  if (state.debugStickToBottom) {
    debugPaneEl.scrollTop = debugPaneEl.scrollHeight;
  } else {
    debugPaneEl.scrollTop = prevDebugScroll;
  }
}
