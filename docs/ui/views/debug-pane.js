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
  if (a.role === 'ceo') return 'CEO';
  if (a.role === 'explicit') return '显式';
  if (a.role === 'implicit') return '隐式';
  return '记忆';
}

function statusDotClass(status) {
  if (status === 'running') return 'running';
  if (status === 'queued' || status === 'created') return 'queued';
  if (status === 'waiting' || status === 'blocked' || status === 'ready_for_review') return 'waiting';
  if (status === 'succeeded') return 'ok';
  if (status === 'failed') return 'fail';
  return 'stopped';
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
    if (!t.agentKey && isGlobal && agent.role === 'ceo' && (!t.projectId || t.projectId === projId)) return true;
    return false;
  });
  return matched.sort(
    (a, b) => Date.parse(b.updatedAt || b.createdAt || '') - Date.parse(a.updatedAt || a.createdAt || ''),
  );
}

function buildRegistryDirectoryHtml(selectedAgentKey, selectedTaskId) {
  const projects = collectAllStaticProjects();
  if (projects.length === 0) return '<div class="muted" style="font-size:11px;">暂无项目</div>';
  return `
    <section class="debug-static-tree reg-tree" aria-label="Debug 目录">
      ${projects.map(({ groupLabel, proj, isGlobal }) => {
        const agents = normalizeProjectAgents(proj);
        const projHasSel = agents.some((a) => a.key === selectedAgentKey);
        const projTitle = isGlobal ? (proj.name || '全局总控') : (groupLabel ? `${groupLabel} / ${proj.name || proj.id}` : (proj.name || proj.id));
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
                <span class="debug-tree-agent-name">${esc(roleLabelForAgent(a))}</span>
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
      requestAdded.push(`#${i + 1} [${m.role || 'msg'}]: ${preview || '(空)'}`);
    }
  } else if (cMsgs.length < pMsgs.length) {
    requestRemoved.push(`消息数：${pMsgs.length} → ${cMsgs.length}`);
  }
  const responseChanged = [];
  const pTools = Array.isArray(pData.response?.toolCalls) ? pData.response.toolCalls.map((t) => t.name) : [];
  const cTools = Array.isArray(cData.response?.toolCalls) ? cData.response.toolCalls.map((t) => t.name) : [];
  if (pTools.join(',') !== cTools.join(',')) {
    responseChanged.push(`工具：[${pTools.join(', ') || '无'}] → [${cTools.join(', ') || '无'}]`);
  }
  return { prevRequestId: prevId, currRequestId: currId, requestAdded, requestRemoved, requestChanged, responseChanged };
}

export async function renderDebugPane(debugPaneEl, _agent, _taskId) {
  if (!debugPaneEl || !state.debug) return;
  debugPaneEl.classList.toggle('collapsed', Boolean(state.debugCollapsed));
  if (state.debugCollapsed) {
    debugPaneEl.innerHTML = `
      <div class="debug-collapsed-rail">
        <button type="button" class="subtle-btn debug-expand-btn" data-debug-collapse="1" title="展开 Debug">« Debug</button>
        <button type="button" class="subtle-btn" data-debug-close="1" title="关闭">×</button>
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
  const selectedAgentKey = state.debugSelectedAgentKey || null;
  const selectedTaskId = state.debugSelectedTaskId || null;
  const treeHtml = buildRegistryDirectoryHtml(selectedAgentKey, selectedTaskId);

  let detailHtml = '';
  if (selectedAgentKey) {
    const data = await apiClient.getAgentDebugContext(selectedAgentKey, selectedTaskId, state.debugReqIndex).catch(() => null);
    if (data?.view) {
      const { staticSections, checkpoints, liveTurn, contextBudget } = data.view;
      const budget = contextBudget || null;
      const reqIndexList = Array.isArray(data.requestIndex) ? data.requestIndex : [];
      const totalReqs = Number.isInteger(data.totalRequests) ? data.totalRequests : reqIndexList.length;

      debugPaneEl.dataset.reqTotal = String(totalReqs);
      const serverActiveIdx = Number.isInteger(data.activeIndex) ? data.activeIndex : (totalReqs > 0 ? totalReqs - 1 : -1);
      if (totalReqs > 0 && state.debugReqIndex === null) {
        state.debugReqIndex = serverActiveIdx;
      }
      const reqIdx = totalReqs > 0 ? serverActiveIdx : -1;
      debugPaneEl.dataset.reqIdx = String(reqIdx);
      const activeReqItem = data.activeRequest || null;
      const prevReqItem = data.prevRequest || null;
      const activeReqData = activeReqItem?.data || null;
      const reqIdLabel = activeReqData?.requestId ? `${activeReqData.requestId}` : (activeReqData ? `#${reqIdx + 1}` : '');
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

      const diffObj = reqIdx > 0 ? (activeReqItem?.diffWithPrev || computePairDiff(prevReqItem, activeReqItem, reqIdx)) : null;
      const reqDiffAdded = diffObj?.requestAdded ?? diffObj?.added ?? [];
      const reqDiffRemoved = diffObj?.requestRemoved ?? diffObj?.removed ?? [];
      const respDiffChanged = diffObj?.responseChanged ?? [];

      const diffHtml = state.debugShowDiff && diffObj
        ? `<div class="debug-diff-card">
            <div class="diff-block debug-diff-lines">${[
              ...reqDiffAdded.map((l) => `<div class="diff-line add"><span class="diff-sig">+</span><span>${esc(l)}</span></div>`),
              ...reqDiffRemoved.map((l) => `<div class="diff-line del"><span class="diff-sig">-</span><span>${esc(l)}</span></div>`),
              ...respDiffChanged.map((l) => `<div class="diff-line chg"><span class="diff-sig">~</span><span>${esc(l)}</span></div>`),
            ].join('') || '<div class="diff-line ctx">无变化</div>'}</div>
          </div>`
        : '';

      const reqSelectHtml = totalReqs > 0
        ? `<select id="debug-req-select" class="debug-select compact" aria-label="选择请求">
            ${reqIndexList.map((r, i) => `<option value="${i}"${i === reqIdx ? ' selected' : ''}>#${i + 1} / ${totalReqs} · ${esc(r.requestId || `#${i + 1}`)}</option>`).join('')}
          </select>`
        : '';

      const usageLine = [
        activeReqData?.model || '',
        budget ? `${fmtTokens(budget.usedTokens)} / ${fmtTokens(budget.windowTokens)} (${budget.usedPercent}%)` : '',
        cacheHitRate !== null ? `缓存 ${cacheHitRate}%` : '',
        respUsage ? `入 ${fmtTokens(respUsage.inputTokens)} / 出 ${fmtTokens(respUsage.outputTokens)}` : '',
      ].filter(Boolean).join(' · ');

      const toolsText = (staticSections.tools || []).map((t) => `- ${t.name}: ${t.description}`).join('\n');
      const ckptHtml = checkpoints.length > 0
        ? checkpoints.map((c) => renderCheckpoint3LayerItem(selectedTaskId || '', c, { openLevel2: false })).join('')
        : '<div class="muted">无</div>';

      detailHtml = `
        <div class="debug-nav-row">
          ${reqSelectHtml || '<span class="muted" style="font-size:11px;">暂无请求记录</span>'}
          <span class="debug-nav-btns">
            ${totalReqs > 0 ? `<button type="button" class="subtle-btn" data-debug-nav="prev"${reqIdx <= 0 ? ' disabled' : ''}>↑</button>` : ''}
            ${totalReqs > 0 ? `<button type="button" class="subtle-btn" data-debug-nav="next"${reqIdx >= totalReqs - 1 ? ' disabled' : ''}>↓</button>` : ''}
            ${totalReqs > 1 ? `<button type="button" class="subtle-btn${state.debugShowDiff ? ' active-toggle' : ''}" data-debug-diff-toggle="1">Diff</button>` : ''}
            <button type="button" class="subtle-btn" data-debug-clear-selection="1" title="关闭详情">×</button>
          </span>
        </div>
        ${usageLine ? `<div class="debug-req-meta"><span>${esc(usageLine)}</span></div>` : ''}
        ${diffHtml}
        <div class="reg-tree">
          <details class="reg-node" data-fold-key="dbg-live-msgs"><summary>Request 消息 (${reqMessages.length || liveTurn.length})</summary><div class="reg-children"><pre class="debug-payload-pre">${esc(reqMessagesPreview)}</pre></div></details>
          ${activeReqData ? renderRegistryTree(`Request (${reqIdLabel})`, reqStruct || { layers: activeReqData.layers || [] }, false) : ''}
          ${respTextOnly ? `<details class="reg-node" data-fold-key="dbg-resp-text"><summary>Response 文本 (${respTextOnly.length})</summary><div class="reg-children"><pre class="debug-payload-pre">${esc(respTextOnly)}</pre></div></details>` : ''}
          ${respToolCalls.length > 0 ? `<details class="reg-node" data-fold-key="dbg-resp-tools"><summary>工具调用 (${respToolCalls.length})</summary><div class="reg-children">${respToolCalls.map((tc, i) => `<details class="reg-node" data-fold-key="dbg-tc-${i}"><summary>${esc(tc.name || 'tool')}</summary><div class="reg-children"><pre>${esc(typeof tc.arguments === 'string' ? tc.arguments : JSON.stringify(tc.arguments ?? {}, null, 2))}</pre></div></details>`).join('')}</div></details>` : ''}
          ${respStruct ? renderRegistryTree(`Response (${reqIdLabel})`, respStruct, false) : ''}
          <details class="reg-node" data-fold-key="dbg-prompts"><summary>Prompt / 工具 (${(staticSections.tools || []).length})</summary><div class="reg-children"><pre>${esc(reqStruct?.rolePrompt || staticSections.rolePrompt || '')}</pre><pre>${esc(toolsText)}</pre></div></details>
          <details class="reg-node" data-fold-key="dbg-ckpts"><summary>Checkpoints (${checkpoints.length})</summary><div class="reg-children">${ckptHtml}</div></details>
        </div>
      `;
    }
  } else {
    debugPaneEl.dataset.reqTotal = '0';
    debugPaneEl.dataset.reqIdx = '-1';
  }

  const nextDebugHtml = `
    <div class="debug-pane-head">
      <strong>Debug</strong>
      <span style="display:flex;gap:4px;align-items:center;">
        <button type="button" class="subtle-btn" data-debug-collapse="1" title="收起">»</button>
        <button type="button" class="subtle-btn" data-debug-close="1" title="关闭">×</button>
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
