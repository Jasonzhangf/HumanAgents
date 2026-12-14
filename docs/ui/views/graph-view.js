/**
 * Views layer: sole owner of Project Center Graph DAG view.
 * Renders layered SVG + interactive HTML DAG strictly from backend `center.graph`
 * (`nodes`, `edges`, `leaders`), separating decomposition vs execution dependency edges,
 * highlighting waiting reasons and dead-producer recovery owners, and supporting Leader subgraphs.
 */

import {
  esc,
  formatOwnerLabel,
  formatRoleLabel,
  resolveMemberBusinessStatusMeta,
  resolveDeliveryOutcomeMeta,
  renderDualStatusBadgesHtml,
  ensureProjectCenterViewStyles,
} from '../operators/task-tree.js';
import {
  openTaskDetailDrawer,
  resolveTaskFromCenterOrPool,
} from '../components/task-detail-drawer.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { bindActionTable } from '../operators/dom-action-table.js';

// @table:ui object=GraphEdgeStyle kind=graph_edge_style_meta module=ui
export const GRAPH_EDGE_STYLE_TABLE = Object.freeze({
  decomposition: Object.freeze({
    stroke: '#71717a',
    strokeWidth: 1.5,
    dashArray: '5 4',
    markerEnd: 'url(#pc-arrow-decomp)',
    label: '拆解关系',
  }),
  dependency_satisfied: Object.freeze({
    stroke: '#22c55e',
    strokeWidth: 2.2,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-dep-ok)',
    label: '执行依赖（已满足）',
  }),
  dependency_waiting: Object.freeze({
    stroke: '#f59e0b',
    strokeWidth: 2.4,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-dep-wait)',
    label: '执行依赖（等待中）',
  }),
  dependency_dead: Object.freeze({
    stroke: '#ef4444',
    strokeWidth: 2.6,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-dep-dead)',
    label: '执行依赖（上游已终止）',
  }),
});

export function resolveGraphEdgeStyle(edge, targetNode = null) {
  if (!edge || edge.kind === 'decomposition') {
    return GRAPH_EDGE_STYLE_TABLE.decomposition;
  }
  if (edge.satisfied === true) {
    return GRAPH_EDGE_STYLE_TABLE.dependency_satisfied;
  }
  if (targetNode?.deadProducer) {
    return GRAPH_EDGE_STYLE_TABLE.dependency_dead;
  }
  return GRAPH_EDGE_STYLE_TABLE.dependency_waiting;
}

/**
 * Filter a backend graph (`{ nodes, edges, leaders }`) to a specific Leader rootTaskId subgraph.
 * Includes the root node, all decomposition descendants, and direct dependency peers touching them.
 */
export function filterGraphByLeader(graph, rootTaskId) {
  const nodes = Array.isArray(graph?.nodes) ? graph.nodes : [];
  const edges = Array.isArray(graph?.edges) ? graph.edges : [];
  const leaders = Array.isArray(graph?.leaders) ? graph.leaders : [];
  const targetRoot = String(rootTaskId || '').trim();
  if (!targetRoot) {
    return { nodes, edges, leaders };
  }
  const nodeIds = new Set(nodes.map((n) => n?.taskId).filter(Boolean));
  if (!nodeIds.has(targetRoot)) {
    return { nodes, edges, leaders };
  }

  const included = new Set([targetRoot]);
  const queue = [targetRoot];
  while (queue.length > 0) {
    const curr = queue.shift();
    for (const e of edges) {
      if (!e || !e.from || !e.to) continue;
      if (e.from === curr && nodeIds.has(e.to) && !included.has(e.to)) {
        included.add(e.to);
        queue.push(e.to);
      }
    }
  }
  // Include direct upstream dependency producers so waiting/deadProducer explanations stay complete
  let addedUpstream = true;
  while (addedUpstream) {
    addedUpstream = false;
    for (const e of edges) {
      if (!e || e.kind !== 'dependency') continue;
      if (included.has(e.to) && nodeIds.has(e.from) && !included.has(e.from)) {
        included.add(e.from);
        addedUpstream = true;
      }
    }
  }

  return {
    nodes: nodes.filter((n) => n && included.has(n.taskId)),
    edges: edges.filter((e) => e && included.has(e.from) && included.has(e.to)),
    leaders,
  };
}

function estimateNodeHeight(node) {
  let h = 112;
  if (node?.waitingReason) h += 38;
  if (node?.deadProducer) h += 46;
  if (node?.deliveryOutcome || node?.reportPath) h += 22;
  return h;
}

/**
 * Pure deterministic left-to-right layered DAG layout (zero external chart libraries).
 */
export function computeDagLayout(nodes, edges) {
  const list = Array.isArray(nodes) ? nodes.filter((n) => n && n.taskId) : [];
  const edgeList = Array.isArray(edges) ? edges.filter((e) => e && e.from && e.to && e.from !== e.to) : [];
  const nodeMap = new Map(list.map((n) => [n.taskId, n]));
  const validEdges = edgeList.filter((e) => nodeMap.has(e.from) && nodeMap.has(e.to));

  const outgoing = new Map();
  const incoming = new Map();
  const inDegree = new Map();
  for (const n of list) {
    outgoing.set(n.taskId, []);
    incoming.set(n.taskId, []);
    inDegree.set(n.taskId, 0);
  }
  for (const e of validEdges) {
    outgoing.get(e.from).push(e.to);
    incoming.get(e.to).push(e.from);
    inDegree.set(e.to, (inDegree.get(e.to) || 0) + 1);
  }

  // Topological longest-path layering with cycle-safe fallback
  const layerById = new Map();
  const queue = [];
  for (const n of list) {
    if ((inDegree.get(n.taskId) || 0) === 0) {
      layerById.set(n.taskId, 0);
      queue.push(n.taskId);
    }
  }
  const processed = new Set();
  while (queue.length > 0) {
    const u = queue.shift();
    if (processed.has(u)) continue;
    processed.add(u);
    const uLayer = layerById.get(u) || 0;
    for (const v of outgoing.get(u) || []) {
      const nextLayer = Math.max(layerById.get(v) || 0, uLayer + 1);
      layerById.set(v, nextLayer);
      const deg = (inDegree.get(v) || 1) - 1;
      inDegree.set(v, deg);
      if (deg <= 0 && !processed.has(v)) {
        queue.push(v);
      }
    }
  }
  // Place any cyclic/unreached nodes safely
  for (const n of list) {
    if (!layerById.has(n.taskId)) {
      const preds = (incoming.get(n.taskId) || []).map((p) => layerById.get(p)).filter((x) => Number.isFinite(x));
      layerById.set(n.taskId, preds.length > 0 ? Math.max(...preds) + 1 : 0);
    }
  }

  const layers = new Map();
  let maxLayer = 0;
  for (const n of list) {
    const l = layerById.get(n.taskId) || 0;
    if (l > maxLayer) maxLayer = l;
    if (!layers.has(l)) layers.set(l, []);
    layers.get(l).push(n);
  }

  // Barycenter ordering within each layer to reduce edge crossings
  const rankInLayer = new Map();
  for (let l = 0; l <= maxLayer; l += 1) {
    const col = layers.get(l) || [];
    if (l > 0) {
      col.sort((a, b) => {
        const avgPred = (id) => {
          const preds = (incoming.get(id) || []).filter((p) => rankInLayer.has(p));
          if (preds.length === 0) return Number.MAX_SAFE_INTEGER;
          return preds.reduce((sum, p) => sum + rankInLayer.get(p), 0) / preds.length;
        };
        const diff = avgPred(a.taskId) - avgPred(b.taskId);
        if (diff !== 0) return diff;
        return String(a.taskId).localeCompare(String(b.taskId));
      });
    }
    col.forEach((n, idx) => rankInLayer.set(n.taskId, idx));
  }

  const NODE_W = 252;
  const COL_GAP = 84;
  const ROW_GAP = 20;
  const PAD_X = 20;
  const PAD_Y = 20;

  const positionedNodes = [];
  const posById = new Map();
  let maxHeight = 280;

  for (let l = 0; l <= maxLayer; l += 1) {
    const col = layers.get(l) || [];
    const x = PAD_X + l * (NODE_W + COL_GAP);
    let y = PAD_Y;
    for (const n of col) {
      const h = estimateNodeHeight(n);
      const box = { node: n, x, y, width: NODE_W, height: h, layer: l };
      positionedNodes.push(box);
      posById.set(n.taskId, box);
      y += h + ROW_GAP;
    }
    if (y + PAD_Y > maxHeight) maxHeight = y + PAD_Y;
  }

  const totalWidth = Math.max(640, PAD_X * 2 + (maxLayer + 1) * NODE_W + maxLayer * COL_GAP);
  const positionedEdges = validEdges.map((edge) => {
    const fromBox = posById.get(edge.from);
    const toBox = posById.get(edge.to);
    const sameLayer = fromBox.layer === toBox.layer;
    const x1 = fromBox.x + fromBox.width;
    const y1 = fromBox.y + fromBox.height / 2;
    const x2 = toBox.x;
    const y2 = toBox.y + toBox.height / 2;
    const dx = Math.max(42, Math.abs(x2 - x1) * 0.45);
    const pathD = sameLayer
      ? `M ${x1} ${y1} C ${x1 + 48} ${y1}, ${x1 + 48} ${y2}, ${x2 + toBox.width} ${y2}`
      : `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
    const style = resolveGraphEdgeStyle(edge, toBox.node);
    return { edge, pathD, style, midX: (x1 + x2) / 2, midY: (y1 + y2) / 2 };
  });

  return {
    width: totalWidth,
    height: Math.max(320, maxHeight),
    nodes: positionedNodes,
    edges: positionedEdges,
  };
}

export function resolveGraphNodeFocusTab(node) {
  if (node?.deadProducer || node?.waitingReason) return 'dependencies';
  if (node?.deliveryOutcome || node?.reportPath) return 'deliverable';
  return 'summary';
}

/**
 * Pure HTML builder for Project Center Graph DAG view (used by browser mount and blackbox tests).
 */
export function renderGraphViewHtml(graphData, opts = {}) {
  const activeRootTaskId = String(opts.rootTaskId || '').trim();
  const filtered = filterGraphByLeader(graphData, activeRootTaskId);
  const leaders = Array.isArray(graphData?.leaders) ? graphData.leaders : [];
  const layout = computeDagLayout(filtered.nodes, filtered.edges);

  const deadProducerNodes = filtered.nodes.filter((n) => n?.deadProducer === true);
  const blockedNodes = filtered.nodes.filter((n) => Boolean(n?.waitingReason));
  const decompCount = filtered.edges.filter((e) => e?.kind === 'decomposition').length;
  const depCount = filtered.edges.filter((e) => e?.kind === 'dependency').length;

  const leaderFilterHtml = `
    <div class="pc-graph-toolbar" data-graph-toolbar="1">
      <div class="pc-filter-pills" role="group" aria-label="Leader 子图筛选">
        <button type="button" class="pc-pill-btn${!activeRootTaskId ? ' active' : ''}" data-graph-leader-pill="">项目全局图</button>
        ${leaders.map((l) => `
          <button type="button" class="pc-pill-btn${activeRootTaskId === l.rootTaskId ? ' active' : ''}" data-graph-leader-pill="${esc(l.rootTaskId)}" title="Leader：${esc(formatOwnerLabel(l.leader))}">
            ${esc(l.title || l.rootTaskId)}
          </button>`).join('')}
      </div>
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
        ${leaders.length > 0
          ? `<select class="pc-pill-btn" data-graph-leader-select="1" aria-label="选择 Leader 子图">
              <option value="">项目全局图 (${filtered.nodes.length})</option>
              ${leaders.map((l) => `<option value="${esc(l.rootTaskId)}"${activeRootTaskId === l.rootTaskId ? ' selected' : ''}>${esc(l.title || l.rootTaskId)} · ${esc(formatOwnerLabel(l.leader))}</option>`).join('')}
            </select>`
          : ''}
        ${activeRootTaskId ? `<button type="button" class="subtle-btn" data-graph-open-board="${esc(activeRootTaskId)}">查看对应看板 →</button>` : ''}
      </div>
    </div>`;

  const legendHtml = `
    <div class="pc-graph-legend" data-graph-legend="1">
      <span class="pc-legend-item"><span class="pc-legend-line is-decomp"></span>拆解关系 (${decompCount})</span>
      <span class="pc-legend-item"><span class="pc-legend-line is-dep-ok"></span>执行依赖 · 已满足</span>
      <span class="pc-legend-item"><span class="pc-legend-line is-dep-wait"></span>执行依赖 · 等待中 (总依赖 ${depCount})</span>
      ${blockedNodes.length > 0 ? `<span class="pc-status-badge pc-biz-waiting">等待依赖节点 ${blockedNodes.length}</span>` : ''}
      ${deadProducerNodes.length > 0 ? `<span class="pc-status-badge pc-biz-failed">⚠ 死上游告警 ${deadProducerNodes.length}</span>` : ''}
    </div>`;

  const deadAlertBannerHtml = deadProducerNodes.length > 0
    ? `<div class="pc-graph-dead-box" data-graph-dead-producer-alert="1" style="padding:10px 12px;">
        <div>⚠ 项目存在 ${deadProducerNodes.length} 个死上游阻塞节点（上游已终止但下游仍在等待）：</div>
        <div style="display:flex;flex-direction:column;gap:4px;margin-top:6px;font-weight:400;">
          ${deadProducerNodes.map((n) => `
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
              <button type="button" class="subtle-btn danger-btn" data-graph-open-node="${esc(n.taskId)}" data-graph-focus-tab="dependencies" style="font-size:11.5px;padding:2px 8px;">${esc(n.title || n.taskId)}</button>
              <span>原因：${esc(n.waitingReason || '上游任务异常终止')}</span>
              <span>· 恢复负责人：<strong>${esc(formatOwnerLabel(n.recoveryOwner || '未指定'))}</strong></span>
            </div>`).join('')}
        </div>
      </div>`
    : '';

  const stateBannerHtml = opts.loading
    ? '<div class="muted" style="font-size:12px;">正在同步任务依赖图…</div>'
    : (opts.error ? `<div class="task-error" style="font-size:12px;">加载依赖图失败：${esc(opts.error)}</div>` : '');

  const svgEdgesHtml = layout.edges.map(({ edge, pathD, style }) => `
    <path
      d="${esc(pathD)}"
      fill="none"
      stroke="${esc(style.stroke)}"
      stroke-width="${style.strokeWidth}"
      ${style.dashArray ? `stroke-dasharray="${esc(style.dashArray)}"` : ''}
      marker-end="${esc(style.markerEnd)}"
      data-edge-kind="${esc(edge.kind || 'dependency')}"
      data-edge-from="${esc(edge.from)}"
      data-edge-to="${esc(edge.to)}"
      data-edge-satisfied="${edge.satisfied ? 'true' : 'false'}"
    >${edge.waitingReason ? `<title>${esc(edge.waitingReason)}</title>` : ''}</path>`).join('');

  const htmlNodes = layout.nodes.map(({ node, x, y, width, height }) => {
    const bizMeta = resolveMemberBusinessStatusMeta(node.businessStatus, opts.memberBusinessStatuses);
    const delivMeta = resolveDeliveryOutcomeMeta(node.deliveryOutcome);
    const roleLabel = formatRoleLabel(node.role, true);
    const ownerLabel = formatOwnerLabel(node.owner);
    const stateCls = node.deadProducer
      ? ' is-dead-producer'
      : (node.waitingReason || bizMeta.isBlocked ? ' is-waiting' : (bizMeta.isDone ? ' is-done' : ''));
    const focusTab = resolveGraphNodeFocusTab(node);

    return `
      <button
        type="button"
        class="pc-graph-node${stateCls}"
        style="left:${x}px;top:${y}px;width:${width}px;min-height:${height}px;"
        data-graph-open-node="${esc(node.taskId)}"
        data-graph-focus-tab="${esc(focusTab)}"
        data-dead-producer="${node.deadProducer ? 'true' : 'false'}"
        ${node.recoveryOwner ? `data-recovery-owner="${esc(node.recoveryOwner)}"` : ''}
        aria-label="节点：${esc(node.title || node.taskId)}"
      >
        <div class="pc-kanban-card-meta">
          <span class="board-role-pill">${esc(roleLabel)}</span>
          <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(ownerLabel)}</span>
        </div>
        <div class="pc-kanban-card-title">${esc(node.title || node.taskId)}</div>
        <div>
          ${renderDualStatusBadgesHtml(node.businessStatus || 'idle', node.runtimeStatus || 'not_started', {
            compact: true,
            businessSchema: opts.memberBusinessStatuses,
            runtimeSchema: opts.memberRuntimeStatuses,
          })}
        </div>
        ${node.deadProducer
          ? `<div class="pc-graph-dead-box" data-node-dead-alert="1">⚠ 上游已终止 · 恢复人：${esc(formatOwnerLabel(node.recoveryOwner || '未指定'))}</div>`
          : ''}
        ${node.waitingReason
          ? `<div class="pc-graph-wait-box" data-node-waiting-reason="1">⏳ ${esc(node.waitingReason)}</div>`
          : ''}
        ${delivMeta || node.reportPath
          ? `<div class="pc-kanban-card-meta">${delivMeta ? `<span class="pc-status-badge ${esc(delivMeta.badgeCls)}">${esc(delivMeta.label)}</span>` : ''}${node.reportPath ? '<span class="pc-scope-chip">📄 交付</span>' : ''}</div>`
          : ''}
      </button>`;
  }).join('');

  const canvasHtml = layout.nodes.length > 0
    ? `<div class="pc-graph-viewport" data-graph-viewport="1">
        <div class="pc-graph-canvas" style="width:${layout.width}px;height:${layout.height}px;">
          <svg class="pc-graph-svg" width="${layout.width}" height="${layout.height}" viewBox="0 0 ${layout.width} ${layout.height}" aria-hidden="true">
            <defs>
              <marker id="pc-arrow-decomp" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                <path d="M 0 2 L 8 5 L 0 8 z" fill="#71717a" />
              </marker>
              <marker id="pc-arrow-dep-ok" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#22c55e" />
              </marker>
              <marker id="pc-arrow-dep-wait" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#f59e0b" />
              </marker>
              <marker id="pc-arrow-dep-dead" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#ef4444" />
              </marker>
            </defs>
            ${svgEdgesHtml}
          </svg>
          <div class="pc-graph-nodes-layer">${htmlNodes}</div>
        </div>
      </div>`
    : '<div class="sub-card muted" style="font-size:12.5px;padding:18px;text-align:center;">当前范围内暂无任务依赖图节点。</div>';

  return `
    <div class="pc-view-shell" data-pc-graph-shell="1" data-graph-root-task="${esc(activeRootTaskId)}">
      ${leaderFilterHtml}
      ${legendHtml}
      ${stateBannerHtml}
      ${deadAlertBannerHtml}
      ${canvasHtml}
    </div>`;
}

/**
 * Mount Project Center Graph view (`#32` contract):
 * `renderGraphView(container, data, callbacks)`
 */
export function renderGraphView(containerOrArgs, maybeData = {}, maybeCallbacks = {}) {
  const isElement = containerOrArgs && typeof containerOrArgs === 'object'
    && ('innerHTML' in containerOrArgs || typeof containerOrArgs.querySelector === 'function');
  const container = isElement ? containerOrArgs : containerOrArgs?.targetContentEl;
  const targetTitleEl = isElement ? maybeData?.targetTitleEl : containerOrArgs?.targetTitleEl;
  const data = isElement ? (maybeData || {}) : (containerOrArgs || {});
  const callbacks = isElement ? (maybeCallbacks || {}) : (containerOrArgs || {});

  if (!container) return;
  ensureProjectCenterViewStyles();

  const center = data.center || null;
  const graphData = data.graph || center?.graph || { nodes: [], edges: [], leaders: [] };
  const projectName = data.projectName || center?.projectName || '依赖图';
  const rootTaskId = data.rootTaskId !== undefined
    ? (data.rootTaskId || '')
    : (container.dataset.graphSelectedRoot ?? center?.rootTaskId ?? '');

  if (targetTitleEl) {
    targetTitleEl.textContent = `Graph · ${projectName}`;
  }

  const nextHtml = renderGraphViewHtml(graphData, {
    rootTaskId,
    loading: Boolean(data.loading),
    error: data.error || '',
    memberBusinessStatuses: data.memberBusinessStatuses || null,
    memberRuntimeStatuses: data.memberRuntimeStatuses || null,
  });

  if (container.dataset.renderedPanelKind === 'graph' && container.dataset.lastGraphHtml === nextHtml) {
    return;
  }

  withPreservedScroll(container, () => {
    container.innerHTML = nextHtml;
    container.dataset.renderedPanelKind = 'graph';
    container.dataset.lastGraphHtml = nextHtml;
  });

  const openTaskDetail = callbacks.openTaskDetail || callbacks.onSelectTask;
  const onSelectLeader = callbacks.onSelectLeader || callbacks.onScopeChange || callbacks.onChangeScope;
  const openScopedBoard = callbacks.openScopedBoard || callbacks.onOpenBoard;

  container._graphCtx = {
    center,
    data,
    callbacks,
    openTaskDetail,
    onSelectLeader,
    openScopedBoard,
  };

  const applyLeaderFilter = (nextRoot) => {
    const cleanRoot = nextRoot || null;
    container.dataset.graphSelectedRoot = cleanRoot || '';
    const ctx = container._graphCtx;
    if (typeof ctx?.onSelectLeader === 'function') {
      ctx.onSelectLeader(cleanRoot);
      return;
    }
    delete container.dataset.lastGraphHtml;
    renderGraphView(container, { ...ctx.data, rootTaskId: cleanRoot }, ctx.callbacks);
  };

  if (container.dataset.graphBound !== '1') {
    container.dataset.graphBound = '1';
    bindActionTable(container, [
      ['[data-graph-leader-pill]', (el, ev) => {
        ev.preventDefault();
        applyLeaderFilter(el.getAttribute('data-graph-leader-pill') || null);
      }],
      ['[data-graph-open-board]', (el, ev) => {
        ev.preventDefault();
        const tid = el.getAttribute('data-graph-open-board') || null;
        container._graphCtx?.openScopedBoard?.(tid);
      }],
      ['[data-graph-open-node]', (el, ev) => {
        ev.preventDefault();
        const tid = el.getAttribute('data-graph-open-node');
        const focusTab = el.getAttribute('data-graph-focus-tab') || 'summary';
        const ctx = container._graphCtx;
        if (!tid || !ctx) return;
        const taskObj = resolveTaskFromCenterOrPool(tid, ctx.center);
        if (typeof ctx.openTaskDetail === 'function') {
          ctx.openTaskDetail(tid, { ...(taskObj || { taskId: tid }), focusTab });
        } else {
          openTaskDetailDrawer(taskObj || tid, {
            center: ctx.center,
            projectId: ctx.data?.projectId || ctx.center?.projectId || '',
            focusTab,
            openScopedBoard: ctx.openScopedBoard,
            openScopedGraph: (nextId) => applyLeaderFilter(nextId),
            refreshCenter: ctx.callbacks?.refreshCenter,
          });
        }
      }],
    ]);

    container.addEventListener('change', (ev) => {
      const sel = ev.target?.closest?.('[data-graph-leader-select]');
      if (!sel) return;
      applyLeaderFilter(sel.value || null);
    });
  }
}
