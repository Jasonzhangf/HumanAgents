import { apiClient } from '../api/client.js';
import { MAIN_TAB_PANELS, state, findCurrentSelection } from '../state/store.js';
import { esc, formatOwnerLabel } from '../operators/task-tree.js';
import { renderCheckpoint3LayerItem } from '../components/win-tree.js';
import { formatTaskTrackingBadge } from '../components/status-badge.js';
import { renderBoardView } from './board-view.js';

export function parseTraceSemantic(entry) {
  const d = entry?.data || {};
  if (d.semantic && d.semantic.title) {
    return {
      title: d.semantic.title,
      action: d.semantic.action || '',
      summary: d.semantic.summary || (typeof d.output === 'string' && d.ok === false ? d.output : undefined),
    };
  }
  if (entry.kind === 'model.request') return { title: '发出模型请求', action: `调用模型 ${d.model || '默认'}（上下文 ${d.messageCount ?? 0} 条消息）` };
  if (entry.kind === 'model.delta') return { title: '接收模型流式输出', action: `增量片段 ${d.bytes ?? 0} 字节` };
  if (entry.kind === 'tool.ask_user') return { title: '向用户发起确认询问', action: d.question || '等待补充信息' };
  if (entry.kind === 'tool.turn_end') return { title: d.shouldRollback ? '记录失败探索并回退重算' : '汇总本轮结论并收口检查点', action: d.outcome ? `结果状态：${d.outcome}` : '提交检查点' };
  if (entry.kind === 'turn.detail') return { title: '保存本轮完整可展开详情', action: d.result || d.purpose || '写入轮次详情记录' };
  if (d.name) {
    const argsStr = d.arguments ? JSON.stringify(d.arguments) : '';
    return {
      title: `${d.ok === false ? '调用失败：' : '调用工具：'}${d.name}`,
      action: argsStr || String(d.name),
      summary: typeof d.output === 'string' ? d.output.slice(0, 160) : undefined,
    };
  }
  return { title: '运行记录', action: JSON.stringify(d) };
}

export function closePanel({ sidePanelEl, agentTabPanelEl, agentSessionEl, debugPaneEl, projectOverviewEl }) {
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
  state.activePanel = kind;
  if (taskId) state.selectedTaskId = taskId;
  const isMainTab = MAIN_TAB_PANELS.has(kind);
  const targetTitleEl = isMainTab && tabPanelTitleEl ? tabPanelTitleEl : panelTitleEl;
  const targetContentEl = isMainTab && tabPanelContentEl ? tabPanelContentEl : panelContentEl;
  if (isMainTab && agentTabPanelEl) {
    sidePanelEl.classList.add('hidden');
    agentSessionEl.classList.add('hidden');
    projectOverviewEl.classList.add('hidden');
    agentTabPanelEl.classList.remove('hidden');
    if (state.debugOpen && state.viewMode === 'agent') debugPaneEl?.classList.remove('hidden');
    for (const b of document.querySelectorAll('.tool-tab')) b.classList.toggle('active', b.dataset.panel === kind);
  } else {
    sidePanelEl.classList.remove('hidden');
    debugPaneEl?.classList.add('hidden');
  }
  const { agent } = findCurrentSelection();
  const targetTaskId = state.selectedTaskId || state.tasks[0]?.taskId;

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

    const renderChainNode = (tk, opts = {}) => {
      const role = tk.subagentRole || formatOwnerLabel(tk.currentOwner || tk.agentKey || '');
      const isCurrent = Boolean(opts.isCurrent);
      const tag = opts.tag || '';
      const sum = String(tk.checkpoint?.compressed?.summary || tk.checkpoint?.summary || tk.output || tk.directive || '').replace(/\s+/g, ' ').trim();
      return `<div class="callchain-node${isCurrent ? ' current' : ''}">
        <div class="callchain-node-head">
          <span style="display:inline-flex;align-items:center;gap:6px;min-width:0;flex:1;">
            ${tag ? `<span class="board-count-pill">${esc(tag)}</span>` : ''}
            <span class="board-role-pill">${esc(role)}</span>
            <strong style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(tk.title || tk.taskId)}</strong>
          </span>
          ${formatTaskTrackingBadge(tk)}
        </div>
        ${sum ? `<div class="muted" style="font-size:11px;margin-top:4px;">${esc(sum.slice(0, 120))}${sum.length > 120 ? '…' : ''}</div>` : ''}
        <div class="callchain-node-actions">
          <button type="button" class="subtle-btn" data-jump-callchain-task="${esc(tk.taskId)}">${isCurrent ? '定位当前任务会话' : '跳转到该节点 →'}</button>
          ${!isCurrent ? `<button type="button" class="subtle-btn" data-open-callchain-task="${esc(tk.taskId)}">以此为中心</button>` : ''}
        </div>
      </div>`;
    };

    const renderDownTree = (pid, depth = 0, seen = new Set([cur.taskId])) => {
      const kids = directChildren(pid);
      if (kids.length === 0) return '';
      return kids.map((k) => {
        if (seen.has(k.taskId)) return '';
        const nextSeen = new Set(seen);
        nextSeen.add(k.taskId);
        return `<div style="margin-left:${depth * 14}px;">${renderChainNode(k, { tag: '子任务' })}${renderDownTree(k.taskId, depth + 1, nextSeen)}</div>`;
      }).join('');
    };

    const rootOriginAgent = (ancestors[0] || cur).creatorId || '';
    const originCard = rootOriginAgent
      ? `<div class="callchain-node origin">
          <div class="callchain-node-head">
            <span><span class="board-role-pill">发起入口</span> <strong>${esc(formatOwnerLabel(rootOriginAgent))}</strong></span>
            <button type="button" class="subtle-btn" data-jump-callchain-agent="${esc(rootOriginAgent)}">跳回发起会话 →</button>
          </div>
        </div>`
      : '';
    const downTreeHtml = renderDownTree(cur.taskId);
    panelContentEl.innerHTML = `
      <div class="callchain-section">
        <div class="callchain-title">上游调用链（${ancestors.length + (rootOriginAgent ? 1 : 0) + upDeps.length}）</div>
        ${originCard}
        ${ancestors.map((a) => renderChainNode(a, { tag: '上级任务' })).join('')}
        ${upDeps.map((d) => renderChainNode(d, { tag: 'DAG 前置' })).join('')}
        ${!originCard && ancestors.length === 0 && upDeps.length === 0 ? '<div class="muted" style="font-size:11.5px;">当前节点为顶层入口任务</div>' : ''}
      </div>
      <div class="callchain-section">
        <div class="callchain-title">当前节点</div>
        ${renderChainNode(cur, { isCurrent: true, tag: '当前' })}
      </div>
      <div class="callchain-section">
        <div class="callchain-title">下游派发与依赖（${directChildren(cur.taskId).length + downDeps.length}）</div>
        ${downTreeHtml}
        ${downDeps.map((d) => renderChainNode(d, { tag: 'DAG 下游' })).join('')}
        ${!downTreeHtml && downDeps.length === 0 ? '<div class="muted" style="font-size:11.5px;">暂无下游子任务或依赖节点</div>' : ''}
      </div>
    `;
    return;
  }

  if (kind === 'trace') {
    panelTitleEl.textContent = '只读观测';
    if (!targetTaskId) { panelContentEl.innerHTML = '<div class="msg system">暂无任务轨迹</div>'; return; }
    const res = await apiClient.getTaskTrace(targetTaskId);
    const entries = Array.isArray(res.entries) ? res.entries : [];
    panelContentEl.innerHTML = entries.length === 0
      ? '<div class="msg system">暂无步骤轨迹</div>'
      : entries.map((e) => {
          const sem = parseTraceSemantic(e);
          return `<div class="trace-item">
            <div><strong>#${e.seq} ${esc(sem.title)}</strong> · ${esc(sem.action)}</div>
            ${sem.summary ? `<div class="msg system">${esc(sem.summary)}</div>` : ''}
            <details><summary>技术详情</summary><pre>${esc(JSON.stringify(e.data))}</pre></details>
          </div>`;
        }).join('');
    panelContentEl.scrollTop = panelContentEl.scrollHeight;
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
      const nodes = items.map((c, idx) => renderCheckpoint3LayerItem(c.taskId || targetTaskId || '', c, { openLevel2: idx === 0 })).join('');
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
  const agentState = await apiClient.getAgentState(agent.key);
  const sessionHeader = `<div class="sub-card"><strong>Session 单位</strong><span>${esc(agentState.sessionId || agent.key)}</span></div>`;
  if (kind === 'board') {
    renderBoardView({ targetTitleEl, targetContentEl, agent, agentState, sessionHeader, openPanel: (k, t) => openPanel(k, t, els) });
  } else if (kind === 'tickets') {
    targetTitleEl.textContent = `Ticket · ${agent.name}`;
    targetContentEl.innerHTML = [
      sessionHeader,
      `<form class="waiting-form" id="panel-ticket-form"><input type="text" placeholder="新增 Ticket..." required /><button type="submit" class="send-btn">建单</button></form>`,
      ...((agentState.tickets || []).map((t) => `<div class="sub-card">${esc(t)}</div>`)),
    ].join('');
    document.getElementById('panel-ticket-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const ticket = ev.target.querySelector('input').value.trim();
      if (!ticket) return;
      await apiClient.addTicket(agent.key, ticket);
      await openPanel('tickets', taskId, els);
    });
  } else if (kind === 'inbox') {
    targetTitleEl.textContent = `收件箱与通讯投递 · ${agent.name}`;
    const allAgents = [
      ...state.globalProjects.flatMap((p) => p.agents.map((a) => ({ label: `全局 / ${p.name} / ${a.name}`, key: a.key }))),
      ...state.workspaces.flatMap((w) => w.projects.flatMap((p) => p.agents.map((a) => ({ label: `${w.name} / ${p.name} / ${a.name}`, key: a.key })))),
    ].filter((a) => a.key !== agent.key);
    const items = agentState.inbox || [];
    targetContentEl.innerHTML = [
      sessionHeader,
      `<form class="sub-card" id="panel-comm-form">
        <strong>向其他 Agent 投递消息</strong>
        <select id="comm-target" style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;">${allAgents.map((a) => `<option value="${esc(a.key)}">${esc(a.label)}</option>`).join('')}</select>
        <input id="comm-body" type="text" placeholder="输入消息内容..." style="background:var(--surface);color:var(--text);border:none;border-radius:6px;padding:6px;" required />
        <button type="submit" class="send-btn">投递</button>
        <div id="comm-feedback" class="task-meta"></div>
      </form>`,
      ...(items.filter((m) => m.kind !== 'memory.pending_approval').length === 0
        ? ['<div class="msg system">收件箱为空</div>']
        : items.filter((m) => m.kind !== 'memory.pending_approval').map((m) => `<div class="sub-card"><strong>${esc(m.data?.subject || (m.kind === 'patrol.tick' ? '周期巡检回执' : '消息'))}</strong><span>${esc(m.data?.body || m.data?.prompt || '')}</span></div>`)),
    ].join('');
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
    targetTitleEl.textContent = `巡检配置 · ${agent.name}`;
    const p = agentState.agent?.patrol || {};
    targetContentEl.innerHTML = `${sessionHeader}<div class="sub-card"><strong>定时器：每 ${p.intervalMinutes ?? 20} 分钟</strong><span>${esc(p.prompt || '')}</span></div>`;
  } else if (kind === 'comm') {
    panelTitleEl.textContent = '通讯与权限边界';
    const paths = agentState.allowedPaths || [];
    const scopeDesc = agent.role === 'ceo' ? 'CEO 全项目权限（新路径申请一次后持久化）' : `默认限制在当前 cwd（${agentState.project?.cwd || ''}），可追加授权路径`;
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
