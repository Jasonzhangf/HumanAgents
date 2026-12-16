/**
 * Views layer: sole owner of Project Center Graph DAG view.
 * Renders semantic decomposition trees + execution dependency SVG/HTML DAG
 * strictly from backend `center.graph` (`nodes`, `edges`, `leaders`, `trees`, `globalSummary`),
 * displaying global tree status, per-node local dependency status, semantic abstraction,
 * Critical Path highlighting, and input/output sockets.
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
import { isTaskSucceeded, isTaskTerminal } from '../operators/op-table.js';

// @table:ui object=GraphEdgeStyle kind=graph_edge_style_meta module=ui
export const GRAPH_EDGE_STYLE_TABLE = Object.freeze({
  decomposition: Object.freeze({
    stroke: '#71717a',
    strokeWidth: 1.5,
    dashArray: '5 4',
    markerEnd: 'url(#pc-arrow-decomp)',
    label: '拆解关系',
    critical: false,
  }),
  decomposition_critical: Object.freeze({
    stroke: '#f97316',
    strokeWidth: 2.6,
    dashArray: '6 3',
    markerEnd: 'url(#pc-arrow-crit-active)',
    label: '关键路径拆解',
    critical: true,
  }),
  dependency_satisfied: Object.freeze({
    stroke: '#22c55e',
    strokeWidth: 2.1,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-dep-ok)',
    label: '执行依赖（已满足）',
    critical: false,
  }),
  dependency_waiting: Object.freeze({
    stroke: '#f59e0b',
    strokeWidth: 2.3,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-dep-wait)',
    label: '执行依赖（等待中）',
    critical: false,
  }),
  dependency_dead: Object.freeze({
    stroke: '#ef4444',
    strokeWidth: 2.6,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-dep-dead)',
    label: '执行依赖（上游已终止）',
    critical: false,
  }),
  critical_active: Object.freeze({
    stroke: '#f97316',
    strokeWidth: 3.1,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-crit-active)',
    label: '关键路径（推进中）',
    critical: true,
  }),
  critical_waiting: Object.freeze({
    stroke: '#fb923c',
    strokeWidth: 3.3,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-crit-wait)',
    label: '关键路径（等待中）',
    critical: true,
  }),
  critical_dead: Object.freeze({
    stroke: '#ef4444',
    strokeWidth: 3.4,
    dashArray: '',
    markerEnd: 'url(#pc-arrow-crit-dead)',
    label: '关键路径（死上游阻断）',
    critical: true,
  }),
});

// @table:ui object=GraphSocketStyle kind=graph_socket_style_meta module=ui
export const GRAPH_SOCKET_STYLE_TABLE = Object.freeze({
  none: Object.freeze({ color: '#52525b', critical: false, label: '无连接' }),
  tree_link: Object.freeze({ color: '#71717a', critical: false, label: '拆解连接' }),
  dep_satisfied: Object.freeze({ color: '#22c55e', critical: false, label: '依赖已就绪' }),
  dep_waiting: Object.freeze({ color: '#f59e0b', critical: false, label: '等待上游产出' }),
  dep_dead: Object.freeze({ color: '#ef4444', critical: false, label: '上游已终止异常' }),
  critical_active: Object.freeze({ color: '#f97316', critical: true, label: '关键路径推进中' }),
  critical_waiting: Object.freeze({ color: '#fb923c', critical: true, label: '关键路径等待中' }),
  critical_dead: Object.freeze({ color: '#ef4444', critical: true, label: '关键瓶颈（死上游）' }),
});

// @table:ui object=GraphGlobalStatusStyle kind=graph_global_status_ui module=ui
export const GRAPH_GLOBAL_STATUS_STYLE_TABLE = Object.freeze({
  critical_blocked: Object.freeze({ label: '死上游阻断', badgeCls: 'pc-biz-failed', cardCls: 'is-critical-blocked' }),
  waiting_dependency: Object.freeze({ label: '等待依赖推进', badgeCls: 'pc-biz-waiting', cardCls: 'is-waiting' }),
  in_review: Object.freeze({ label: '待独立审查', badgeCls: 'pc-biz-review', cardCls: '' }),
  executing: Object.freeze({ label: '正在推进', badgeCls: 'pc-biz-executing', cardCls: '' }),
  completed: Object.freeze({ label: '已闭环完成', badgeCls: 'pc-biz-completed', cardCls: '' }),
  stopped: Object.freeze({ label: '已终止/未完成', badgeCls: 'pc-biz-idle', cardCls: '' }),
});

// @table:ui object=GraphLocalDepStyle kind=graph_local_dep_ui module=ui
export const GRAPH_LOCAL_DEP_STYLE_TABLE = Object.freeze({
  no_dependencies: Object.freeze({ label: '无前置依赖', badgeCls: 'pc-dep-none' }),
  all_satisfied: Object.freeze({ label: '前置已就绪', badgeCls: 'pc-dep-ok' }),
  waiting_upstream: Object.freeze({ label: '等待前置', badgeCls: 'pc-dep-wait' }),
  blocked_dead_upstream: Object.freeze({ label: '上游已终止阻断', badgeCls: 'pc-dep-dead' }),
});

// @table:ui object=GraphCriticalRoleChip kind=graph_critical_role_ui module=ui
export const GRAPH_CRITICAL_ROLE_CHIP_TABLE = Object.freeze({
  bottleneck: Object.freeze({ label: '⚠ 关键瓶颈', cls: 'is-bottleneck' }),
  path: Object.freeze({ label: '★ 关键路径', cls: 'is-critical' }),
  none: Object.freeze({ label: '', cls: '' }),
});

export function resolveGraphEdgeStyle(edge, targetNode = null) {
  const vk = edge?.visualKind;
  if (vk && GRAPH_EDGE_STYLE_TABLE[vk]) {
    return GRAPH_EDGE_STYLE_TABLE[vk];
  }
  if (!edge || edge.kind === 'decomposition') {
    return edge?.onCriticalPath ? GRAPH_EDGE_STYLE_TABLE.decomposition_critical : GRAPH_EDGE_STYLE_TABLE.decomposition;
  }
  if (edge.satisfied === true) {
    return edge.onCriticalPath ? GRAPH_EDGE_STYLE_TABLE.critical_active : GRAPH_EDGE_STYLE_TABLE.dependency_satisfied;
  }
  if (targetNode?.deadProducer) {
    return edge.onCriticalPath ? GRAPH_EDGE_STYLE_TABLE.critical_dead : GRAPH_EDGE_STYLE_TABLE.dependency_dead;
  }
  return edge.onCriticalPath ? GRAPH_EDGE_STYLE_TABLE.critical_waiting : GRAPH_EDGE_STYLE_TABLE.dependency_waiting;
}

export function resolveGraphSocketStyle(key) {
  return GRAPH_SOCKET_STYLE_TABLE[key] || GRAPH_SOCKET_STYLE_TABLE.none;
}

/**
 * Filter a backend graph (`{ nodes, edges, leaders, trees, globalSummary }`)
 * to a specific Leader rootTaskId subgraph.
 */
export function filterGraphByLeader(graph, rootTaskId) {
  const nodes = Array.isArray(graph?.nodes) ? graph.nodes : [];
  const edges = Array.isArray(graph?.edges) ? graph.edges : [];
  const leaders = Array.isArray(graph?.leaders) ? graph.leaders : [];
  const trees = Array.isArray(graph?.trees) ? graph.trees : null;
  const globalSummary = graph?.globalSummary || null;
  const targetRoot = String(rootTaskId || '').trim();
  if (!targetRoot) {
    return { nodes, edges, leaders, trees, globalSummary };
  }
  const nodeIds = new Set(nodes.map((n) => n?.taskId).filter(Boolean));
  if (!nodeIds.has(targetRoot)) {
    return { nodes, edges, leaders, trees: trees ? trees.filter((t) => t?.rootTaskId === targetRoot) : null, globalSummary };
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
    trees: trees ? trees.filter((t) => t && (t.rootTaskId === targetRoot || (Array.isArray(t.nodeIds) && t.nodeIds.some((id) => included.has(id))))) : null,
    globalSummary,
  };
}

function estimateNodeHeight(node) {
  let h = 160;
  if (node?.semanticSummary) h += 24;
  if (node?.localDepStatus || node?.upstreamTotal > 0) h += 20;
  if (node?.waitingReason) h += 38;
  if (node?.deadProducer) h += 44;
  if (node?.deliveryOutcome || node?.reportPath) h += 22;
  return h;
}

/**
 * Pure deterministic left-to-right tree+DAG layered layout (zero external chart libraries).
 * Groups decomposition subtrees vertically in DFS order while preserving topological X columns.
 */
export function computeDagLayout(nodes, edges) {
  const list = Array.isArray(nodes) ? nodes.filter((n) => n && n.taskId) : [];
  const edgeList = Array.isArray(edges) ? edges.filter((e) => e && e.from && e.to && e.from !== e.to) : [];
  const nodeMap = new Map(list.map((n) => [n.taskId, n]));
  const validEdges = edgeList.filter((e) => nodeMap.has(e.from) && nodeMap.has(e.to));

  const outgoing = new Map();
  const incoming = new Map();
  const decompChildren = new Map();
  const hasDecompParent = new Set();
  const inDegree = new Map();
  for (const n of list) {
    outgoing.set(n.taskId, []);
    incoming.set(n.taskId, []);
    decompChildren.set(n.taskId, []);
    inDegree.set(n.taskId, 0);
  }
  for (const e of validEdges) {
    outgoing.get(e.from).push(e.to);
    incoming.get(e.to).push(e.from);
    inDegree.set(e.to, (inDegree.get(e.to) || 0) + 1);
    if (e.kind === 'decomposition') {
      decompChildren.get(e.from).push(e.to);
      hasDecompParent.add(e.to);
    }
  }

  // DFS decomposition order keeps tree branches grouped vertically together.
  const dfsRank = new Map();
  let dfsSeq = 0;
  const visitDfs = (id) => {
    if (dfsRank.has(id)) return;
    dfsRank.set(id, dfsSeq);
    dfsSeq += 1;
    const kids = (decompChildren.get(id) || []).slice().sort((a, b) => {
      const ca = nodeMap.get(a)?.onCriticalPath ? 0 : 1;
      const cb = nodeMap.get(b)?.onCriticalPath ? 0 : 1;
      if (ca !== cb) return ca - cb;
      return String(a).localeCompare(String(b));
    });
    for (const k of kids) visitDfs(k);
  };
  for (const n of list) {
    if (!hasDecompParent.has(n.taskId)) visitDfs(n.taskId);
  }
  for (const n of list) visitDfs(n.taskId);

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

  for (let l = 0; l <= maxLayer; l += 1) {
    const col = layers.get(l) || [];
    col.sort((a, b) => {
      const da = dfsRank.get(a.taskId) ?? Number.MAX_SAFE_INTEGER;
      const db = dfsRank.get(b.taskId) ?? Number.MAX_SAFE_INTEGER;
      if (da !== db) return da - db;
      return String(a.taskId).localeCompare(String(b.taskId));
    });
  }

  const NODE_W = 276;
  const COL_GAP = 86;
  const ROW_GAP = 22;
  const PAD_X = 24;
  const PAD_Y = 20;

  const positionedNodes = [];
  const posById = new Map();
  let maxHeight = 260;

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
    // Anchor lines cleanly to the right (out) and left (in) Sockets of each card.
    const x1 = fromBox.x + fromBox.width + 6;
    const y1 = fromBox.y + fromBox.height / 2;
    const x2 = toBox.x - 6;
    const y2 = toBox.y + toBox.height / 2;
    const dx = Math.max(40, Math.abs(x2 - x1) * 0.45);
    const pathD = sameLayer
      ? `M ${x1} ${y1} C ${x1 + 48} ${y1}, ${x1 + 48} ${y2}, ${toBox.x + toBox.width + 6} ${y2}`
      : `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
    const style = resolveGraphEdgeStyle(edge, toBox.node);
    return { edge, pathD, style, midX: (x1 + x2) / 2, midY: (y1 + y2) / 2 };
  });

  return {
    width: totalWidth,
    height: Math.max(260, maxHeight),
    nodes: positionedNodes,
    edges: positionedEdges,
  };
}

export function resolveGraphNodeFocusTab(node) {
  if (node?.deadProducer || node?.waitingReason) return 'dependencies';
  if (node?.deliveryOutcome || node?.reportPath) return 'deliverable';
  return 'summary';
}

function buildFallbackTreesFromGraph(filtered) {
  const nodes = Array.isArray(filtered?.nodes) ? filtered.nodes : [];
  const edges = Array.isArray(filtered?.edges) ? filtered.edges : [];
  const leaders = Array.isArray(filtered?.leaders) ? filtered.leaders : [];
  if (nodes.length === 0) return [];

  const nodeMap = new Map(nodes.map((n) => [n.taskId, n]));
  const parentOf = new Map();
  for (const e of edges) {
    if (e?.kind === 'decomposition' && e.from && e.to && nodeMap.has(e.from) && nodeMap.has(e.to)) {
      parentOf.set(e.to, e.from);
    }
  }
  const rootOf = (id) => {
    let cur = id;
    const seen = new Set([cur]);
    while (parentOf.has(cur)) {
      const p = parentOf.get(cur);
      if (seen.has(p)) break;
      seen.add(p);
      cur = p;
    }
    return cur;
  };
  const leaderMap = new Map(leaders.map((l) => [l.rootTaskId, l]));
  const groups = new Map();
  for (const n of nodes) {
    const rid = n.treeRootId || rootOf(n.taskId);
    if (!groups.has(rid)) groups.set(rid, []);
    groups.get(rid).push(n);
  }
  const trees = [];
  for (const [rid, tNodes] of groups.entries()) {
    const rootNode = nodeMap.get(rid) || tNodes[0];
    const leaderInfo = leaderMap.get(rid);
    const deadNodes = tNodes.filter((n) => n.deadProducer === true).length;
    const waitingNodes = tNodes.filter((n) => n.businessStatus === 'waiting_dependency').length;
    const doneNodes = tNodes.filter((n) => n.businessStatus === 'completed' || isTaskSucceeded(n)).length;
    const isActive = leaderInfo?.isActive !== undefined
      ? Boolean(leaderInfo.isActive)
      : tNodes.some((n) => !isTaskTerminal(n));
    const globalStatus = deadNodes > 0
      ? 'critical_blocked'
      : (waitingNodes > 0 ? 'waiting_dependency' : (isActive ? 'executing' : (doneNodes === tNodes.length ? 'completed' : 'stopped')));
    const statusMeta = GRAPH_GLOBAL_STATUS_STYLE_TABLE[globalStatus] || GRAPH_GLOBAL_STATUS_STYLE_TABLE.stopped;
    const bottleneck = tNodes.find((n) => n.deadProducer) || tNodes.find((n) => n.businessStatus === 'waiting_dependency') || null;
    trees.push({
      rootTaskId: rid,
      title: rootNode?.title || rid,
      semanticTitle: rootNode?.semanticTitle || rootNode?.title || rid,
      recordBadges: Array.isArray(rootNode?.recordBadges) ? rootNode.recordBadges : [],
      leader: leaderInfo?.leader || rootNode?.owner || '',
      isActive,
      globalStatus,
      globalStatusLabel: statusMeta.label,
      globalStatusBadgeCls: statusMeta.badgeCls,
      doneNodes,
      totalNodes: tNodes.length,
      waitingNodes,
      deadNodes,
      criticalPathNodeIds: bottleneck ? [rid, bottleneck.taskId] : [rid],
      bottleneckTaskId: bottleneck?.taskId || null,
      bottleneckTitle: bottleneck?.semanticTitle || bottleneck?.title || null,
      nodeIds: tNodes.map((n) => n.taskId),
    });
  }
  return trees;
}

function renderTreeViewportHtml(treeNodes, treeEdges, opts) {
  const layout = computeDagLayout(treeNodes, treeEdges);
  const svgEdgesHtml = layout.edges.map(({ edge, pathD, style }) => `
    <path
      d="${esc(pathD)}"
      fill="none"
      stroke="${esc(style.stroke)}"
      stroke-width="${style.strokeWidth}"
      ${style.dashArray ? `stroke-dasharray="${esc(style.dashArray)}"` : ''}
      marker-end="${esc(style.markerEnd)}"
      data-edge-kind="${esc(edge.kind || 'dependency')}"
      data-edge-visual="${esc(edge.visualKind || '')}"
      data-critical-path="${edge.onCriticalPath || style.critical ? 'true' : 'false'}"
      data-edge-from="${esc(edge.from)}"
      data-edge-to="${esc(edge.to)}"
      data-edge-satisfied="${edge.satisfied ? 'true' : 'false'}"
    >${edge.waitingReason ? `<title>${esc(edge.waitingReason)}</title>` : ''}</path>`).join('');

  const htmlNodes = layout.nodes.map(({ node, x, y, width, height }) => {
    const bizMeta = resolveMemberBusinessStatusMeta(node.businessStatus, opts.memberBusinessStatuses);
    const delivMeta = resolveDeliveryOutcomeMeta(node.deliveryOutcome);
    const roleLabel = node.semanticRoleLabel || formatRoleLabel(node.role, true);
    const ownerLabel = formatOwnerLabel(node.owner);
    const displayTitle = node.semanticTitle || node.title || node.taskId;
    const badges = Array.isArray(node.recordBadges) ? node.recordBadges : [];
    const criticalChip = GRAPH_CRITICAL_ROLE_CHIP_TABLE[node.criticalRole || (node.onCriticalPath ? 'path' : 'none')] || GRAPH_CRITICAL_ROLE_CHIP_TABLE.none;
    const localDepKey = node.localDepStatus || (node.deadProducer ? 'blocked_dead_upstream' : (node.waitingReason ? 'waiting_upstream' : 'no_dependencies'));
    const localDepMeta = GRAPH_LOCAL_DEP_STYLE_TABLE[localDepKey] || GRAPH_LOCAL_DEP_STYLE_TABLE.no_dependencies;
    const localDepText = Number(node.upstreamTotal) > 0
      ? `${node.localDepLabel || localDepMeta.label} (${Number(node.upstreamSatisfied || 0)}/${Number(node.upstreamTotal)})`
      : (node.localDepLabel || localDepMeta.label);

    const inSocketKey = node.inSocket || (node.deadProducer ? 'critical_dead' : (node.waitingReason ? 'dep_waiting' : 'tree_link'));
    const outSocketKey = node.outSocket || (Number(node.downstreamCount) > 0 ? 'dep_satisfied' : 'none');
    const inSockStyle = resolveGraphSocketStyle(inSocketKey);
    const outSockStyle = resolveGraphSocketStyle(outSocketKey);

    const stateCls = [
      node.deadProducer ? 'is-dead-producer' : (node.waitingReason || bizMeta.isBlocked ? 'is-waiting' : (bizMeta.isDone ? 'is-done' : '')),
      node.criticalRole === 'bottleneck' ? 'is-bottleneck' : (node.onCriticalPath ? 'is-critical' : ''),
    ].filter(Boolean).join(' ');
    const focusTab = resolveGraphNodeFocusTab(node);

    const nodeSessionAgent = node.owner || node.agentKey || '';

    return `
      <div
        role="button"
        tabindex="0"
        class="pc-graph-node ${stateCls}"
        style="left:${x}px;top:${y}px;width:${width}px;min-height:${height}px;"
        data-graph-open-node="${esc(node.taskId)}"
        data-graph-focus-tab="${esc(focusTab)}"
        data-dead-producer="${node.deadProducer ? 'true' : 'false'}"
        data-critical-path="${node.onCriticalPath ? 'true' : 'false'}"
        data-node-local-dep="${esc(localDepKey)}"
        ${node.recoveryOwner ? `data-recovery-owner="${esc(node.recoveryOwner)}"` : ''}
        aria-label="节点：${esc(displayTitle)}"
      >
        <span
          class="pc-graph-socket is-in${inSocketKey === 'none' ? ' is-none' : ''}${inSockStyle.critical ? ' is-critical' : ''}"
          style="border-color:${esc(inSockStyle.color)};"
          data-socket-in="${esc(inSocketKey)}"
          data-critical-socket="${inSockStyle.critical ? 'true' : 'false'}"
          title="输入 Socket：${esc(inSockStyle.label)}"
        ></span>
        <span
          class="pc-graph-socket is-out${outSocketKey === 'none' ? ' is-none' : ''}${outSockStyle.critical ? ' is-critical' : ''}"
          style="border-color:${esc(outSockStyle.color)};"
          data-socket-out="${esc(outSocketKey)}"
          data-critical-socket="${outSockStyle.critical ? 'true' : 'false'}"
          title="输出 Socket：${esc(outSockStyle.label)}"
        ></span>
        <div class="pc-kanban-card-meta">
          <span class="board-role-pill">${esc(roleLabel)}</span>
          ${criticalChip.label ? `<span class="pc-graph-critical-chip">${esc(criticalChip.label)}</span>` : ''}
          ${badges.map((b) => `<span class="pc-scope-chip">${esc(b)}</span>`).join('')}
          <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;margin-left:auto;">${esc(ownerLabel)}</span>
        </div>
        <div class="pc-kanban-card-title">${esc(displayTitle)}</div>
        ${node.semanticSummary ? `<div class="pc-graph-summary-line" data-node-semantic-summary="1">${esc(node.semanticSummary)}</div>` : ''}
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          ${renderDualStatusBadgesHtml(node.businessStatus || 'idle', node.runtimeStatus || 'not_started', {
            compact: true,
            businessSchema: opts.memberBusinessStatuses,
            runtimeSchema: opts.memberRuntimeStatuses,
          })}
          <span class="pc-graph-local-dep ${esc(localDepMeta.badgeCls)}">${esc(localDepText)}</span>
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
        <div class="pc-graph-node-foot">
          <button type="button" class="subtle-btn pc-graph-session-btn" data-graph-open-agent-session="${esc(nodeSessionAgent)}" data-graph-session-task="${esc(node.taskId)}" title="查看该节点完整会话与执行过程">查看会话 →</button>
        </div>
      </div>`;
  }).join('');

  return `
    <div class="pc-graph-viewport" data-graph-viewport="1">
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
            <marker id="pc-arrow-crit-active" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse">
              <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#f97316" />
            </marker>
            <marker id="pc-arrow-crit-wait" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse">
              <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#fb923c" />
            </marker>
            <marker id="pc-arrow-crit-dead" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse">
              <path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#ef4444" />
            </marker>
          </defs>
          ${svgEdgesHtml}
        </svg>
        <div class="pc-graph-nodes-layer">${htmlNodes}</div>
      </div>
    </div>`;
}

/**
 * Pure HTML builder for Project Center Graph DAG view (used by browser mount and blackbox tests).
 */
export function renderGraphViewHtml(graphData, opts = {}) {
  const activeRootTaskId = String(opts.rootTaskId || '').trim();
  const filtered = filterGraphByLeader(graphData, activeRootTaskId);
  const leaders = Array.isArray(graphData?.leaders) ? graphData.leaders : [];
  const allTrees = Array.isArray(filtered.trees) && filtered.trees.length > 0
    ? filtered.trees
    : buildFallbackTreesFromGraph(filtered);

  const activeTrees = allTrees.filter((t) => t?.isActive !== false);
  const historicalTrees = allTrees.filter((t) => t?.isActive === false);
  const showHistorical = Boolean(opts.showHistorical) || Boolean(activeRootTaskId) || activeTrees.length === 0;
  const visibleTrees = showHistorical ? allTrees : activeTrees;

  const deadProducerNodes = filtered.nodes.filter((n) => n?.deadProducer === true);
  const deadAudit = graphData?.deadUpstreamAudit || filtered?.deadUpstreamAudit || null;
  const blockedNodes = filtered.nodes.filter((n) => Boolean(n?.waitingReason));
  const decompCount = filtered.edges.filter((e) => e?.kind === 'decomposition').length;
  const depCount = filtered.edges.filter((e) => e?.kind === 'dependency').length;
  const totalNodeCount = Array.isArray(graphData?.nodes) ? graphData.nodes.length : filtered.nodes.length;

  const globalSummary = filtered.globalSummary || (() => {
    const doneNodes = filtered.nodes.filter((n) => n?.businessStatus === 'completed' || isTaskSucceeded(n)).length;
    const statusKey = deadProducerNodes.length > 0
      ? 'critical_blocked'
      : (blockedNodes.length > 0 ? 'waiting_dependency' : (activeTrees.length > 0 ? 'executing' : (doneNodes === filtered.nodes.length && filtered.nodes.length > 0 ? 'completed' : 'stopped')));
    const meta = GRAPH_GLOBAL_STATUS_STYLE_TABLE[statusKey] || GRAPH_GLOBAL_STATUS_STYLE_TABLE.stopped;
    const bn = deadProducerNodes[0] || blockedNodes[0] || null;
    return {
      globalStatus: statusKey,
      globalStatusLabel: meta.label,
      globalStatusBadgeCls: meta.badgeCls,
      activeTrees: activeTrees.length,
      totalTrees: allTrees.length,
      doneNodes,
      totalNodes: filtered.nodes.length,
      waitingNodes: blockedNodes.length,
      deadNodes: deadProducerNodes.length,
      bottleneckTaskId: bn?.taskId || null,
      bottleneckTitle: bn?.semanticTitle || bn?.title || null,
    };
  })();

  const leaderFilterHtml = `
    <div class="pc-graph-toolbar" data-graph-toolbar="1">
      <div class="pc-graph-toolbar-left">
        <button type="button" class="pc-pill-btn${!activeRootTaskId ? ' active' : ''}" data-graph-global-toggle="1">项目全局图 (${totalNodeCount})</button>
        <select class="pc-pill-btn pc-graph-goal-select" data-graph-leader-select="1" aria-label="选择目标子图">
          <option value="">全部目标 (${allTrees.length} 棵树 / ${totalNodeCount} 节点)</option>
          ${leaders.map((l) => `<option value="${esc(l.rootTaskId)}"${activeRootTaskId === l.rootTaskId ? ' selected' : ''}>${l.isActive === false ? '[历史] ' : ''}${esc(l.title || l.rootTaskId)} · ${esc(formatOwnerLabel(l.leader))}</option>`).join('')}
        </select>
        ${!activeRootTaskId && historicalTrees.length > 0 && activeTrees.length > 0
          ? `<button type="button" class="subtle-btn" data-graph-history-toggle="1">${showHistorical ? `隐藏历史任务树 (${historicalTrees.length})` : `显示历史任务树 (${historicalTrees.length})`}</button>`
          : ''}
      </div>
      <div class="pc-graph-toolbar-right">
        ${activeRootTaskId ? `<button type="button" class="subtle-btn" data-graph-open-board="${esc(activeRootTaskId)}">查看对应看板 →</button>` : ''}
      </div>
    </div>`;

  const globalMeta = GRAPH_GLOBAL_STATUS_STYLE_TABLE[globalSummary.globalStatus] || GRAPH_GLOBAL_STATUS_STYLE_TABLE.stopped;
  const globalBarHtml = `
    <div class="pc-graph-global-bar" data-graph-global-status="1" data-global-status="${esc(globalSummary.globalStatus || 'stopped')}">
      <div class="pc-graph-global-metrics">
        <span class="pc-status-badge ${esc(globalSummary.globalStatusBadgeCls || globalMeta.badgeCls)}">全局状态 · ${esc(globalSummary.globalStatusLabel || globalMeta.label)}</span>
        <span>任务树：<strong>${Number(globalSummary.activeTrees || 0)}</strong> 活跃 / ${Number(globalSummary.totalTrees || 0)} 总计</span>
        <span>完成度：<strong>${Number(globalSummary.doneNodes || 0)}/${Number(globalSummary.totalNodes || 0)}</strong></span>
        ${Number(globalSummary.waitingNodes || 0) > 0 ? `<span class="pc-status-badge pc-biz-waiting">等待依赖 ${Number(globalSummary.waitingNodes)}</span>` : ''}
        ${Number(globalSummary.deadNodes || 0) > 0 ? `<span class="pc-status-badge pc-biz-failed">⚠ 死上游 ${Number(globalSummary.deadNodes)}</span>` : ''}
      </div>
      ${globalSummary.bottleneckTaskId
        ? `<div><button type="button" class="subtle-btn" data-graph-open-node="${esc(globalSummary.bottleneckTaskId)}" data-graph-focus-tab="dependencies">关键瓶颈：${esc(globalSummary.bottleneckTitle || globalSummary.bottleneckTaskId)} →</button></div>`
        : ''}
    </div>`;

  const legendHtml = `
    <div class="pc-graph-legend" data-graph-legend="1">
      <span class="pc-legend-item"><span class="pc-legend-line is-decomp"></span>拆解关系 (${decompCount})</span>
      <span class="pc-legend-item"><span class="pc-legend-line is-dep-ok"></span>执行依赖 · 已满足</span>
      <span class="pc-legend-item"><span class="pc-legend-line is-dep-wait"></span>执行依赖 · 等待中 (总依赖 ${depCount})</span>
      <span class="pc-legend-item"><span class="pc-legend-line is-dep-dead"></span>死上游阻断</span>
      <span class="pc-legend-item"><span class="pc-legend-line is-critical"></span>关键路径 (Critical Path)</span>
      <span class="pc-legend-item"><span class="pc-legend-socket"></span>左入 / 右出 Socket</span>
    </div>`;

  const renderDeadAuditStatusHtml = (audit) => {
    if (!audit || !audit.auditTaskId) return '';
    const step1Cls = esc(audit.step1Cls || '');
    const step2Cls = esc(audit.step2Cls || '');
    const liveDot = audit.isLive ? '<span class="pc-live-pulse-dot" aria-hidden="true"></span>' : '';
    return `
      <div class="pc-dead-audit-status-bar" data-graph-dead-audit-status="1" data-audit-phase="${esc(audit.phase || 'idle')}">
        <div class="pc-dead-audit-status-top">
          <div class="pc-dead-audit-status-meta">
            <span class="pc-status-badge ${esc(audit.badgeCls || 'pc-biz-idle')}">${liveDot}${esc(audit.phaseLabel || '已派发')}</span>
            <span class="pc-scope-chip">责任人：${esc(audit.auditOwnerLabel || '深度审计 Auditor')}</span>
            <span class="pc-scope-chip">${esc(audit.auditTaskId)}</span>
          </div>
          <div class="pc-dead-alert-cta-group">
            ${audit.auditAgentKey
              ? `<button type="button" class="pc-dead-node-audit-btn${audit.phase === 'audit_running' || audit.phase === 'audit_queued' ? ' is-live' : ''}" data-graph-open-agent-session="${esc(audit.auditAgentKey)}" data-graph-session-task="${esc(audit.auditTaskId)}">进入深度审计会话 →</button>`
              : ''}
            <button type="button" class="subtle-btn" data-graph-open-node="${esc(audit.auditTaskId)}" style="font-size:11.5px;padding:4px 8px;">查看任务详情</button>
            ${audit.cleanupTaskId && audit.cleanupAgentKey
              ? `<button type="button" class="pc-dead-node-audit-btn${audit.phase === 'cleanup_running' ? ' is-live' : ''}" data-graph-open-agent-session="${esc(audit.cleanupAgentKey)}" data-graph-session-task="${esc(audit.cleanupTaskId)}">查看清理执行 →</button>`
              : ''}
          </div>
        </div>
        <div class="pc-dead-audit-steps">
          <span class="pc-dead-audit-step ${step1Cls}">① 深度审计 Auditor 只读核查</span>
          <span aria-hidden="true">→</span>
          <span class="pc-dead-audit-step ${step2Cls}">② 显式 Agent 执行清理</span>
        </div>
        ${audit.auditSummary ? `<div class="pc-dead-audit-summary">${esc(audit.auditSummary)}</div>` : ''}
      </div>`;
  };

  const uncoveredDeadCount = (() => {
    if (!deadAudit?.isLive) return deadProducerNodes.length;
    const cov = new Set(Array.isArray(deadAudit.coveredTaskIds) ? deadAudit.coveredTaskIds : []);
    return deadProducerNodes.filter((n) => !cov.has(n.taskId)).length;
  })();

  const deadAlertBannerHtml = (deadProducerNodes.length > 0 || Boolean(deadAudit))
    ? `<div class="pc-dead-alert-banner${deadProducerNodes.length === 0 && deadAudit?.phase === 'completed' ? ' is-resolved' : ''}" data-graph-dead-producer-alert="1">
        <div class="pc-dead-alert-head">
          <div class="pc-dead-alert-title-col">
            <div class="pc-dead-alert-title">${deadProducerNodes.length > 0
              ? `⚠ 项目存在 ${deadProducerNodes.length} 个死上游阻塞节点（上游已终止但下游仍在等待）`
              : '✓ 死上游阻塞节点深度审计与清理状态'}</div>
            <div class="pc-dead-alert-sub">点击派发独立「深度审计 Auditor」逐项核查是否过时或已被接替，完成后自动交显式 Agent 执行清理。</div>
          </div>
          <div class="pc-dead-alert-cta-group">
            ${deadAudit?.isLive && deadAudit.auditAgentKey
              ? `<button type="button" class="pc-dead-audit-cta is-live" data-graph-open-agent-session="${esc(deadAudit.phase === 'cleanup_running' && deadAudit.cleanupAgentKey ? deadAudit.cleanupAgentKey : deadAudit.auditAgentKey)}" data-graph-session-task="${esc(deadAudit.phase === 'cleanup_running' && deadAudit.cleanupTaskId ? deadAudit.cleanupTaskId : deadAudit.auditTaskId)}"><span class="pc-live-pulse-dot" aria-hidden="true"></span><span>${esc(deadAudit.ctaLabel || '深度审计进行中 · 查看进度 →')}</span></button>`
              : ''}
            ${deadProducerNodes.length > 0 && (!deadAudit?.isLive || uncoveredDeadCount > 0)
              ? `<button type="button" class="${deadAudit?.isLive ? 'pc-dead-node-audit-btn' : 'pc-dead-audit-cta'}" data-graph-audit-dead-upstream="1">⚡ ${esc(!deadAudit?.isLive ? (deadAudit?.ctaLabel || '一键派发深度审计并清理死上游') : '补充审计全部')} (${deadProducerNodes.length})</button>`
              : ''}
          </div>
        </div>
        <div data-graph-dead-audit-feedback="1" style="display:none;"></div>
        ${renderDeadAuditStatusHtml(deadAudit)}
        ${deadProducerNodes.length > 0
          ? `<div class="pc-dead-node-list">
              ${deadProducerNodes.map((n) => {
                const nodeAudit = n.deadUpstreamAudit || null;
                const nodeBtnHtml = nodeAudit?.isLive && nodeAudit.auditAgentKey
                  ? `<button type="button" class="pc-dead-node-audit-btn is-live" data-graph-open-agent-session="${esc(nodeAudit.auditAgentKey)}" data-graph-session-task="${esc(nodeAudit.auditTaskId)}"><span class="pc-live-pulse-dot" aria-hidden="true"></span><span>${esc(nodeAudit.phaseLabel || '审计中')} · 查看 →</span></button>`
                  : `<button type="button" class="pc-dead-node-audit-btn" data-graph-audit-dead-node="${esc(n.taskId)}">⚡ 派 Auditor 审计</button>`;
                return `
                  <div class="pc-dead-node-row" data-graph-dead-node-row="${esc(n.taskId)}">
                    <div class="pc-dead-node-info">
                      <button type="button" class="subtle-btn danger-btn" data-graph-open-node="${esc(n.taskId)}" data-graph-focus-tab="dependencies" style="font-size:11.5px;padding:3px 9px;">${esc(n.semanticTitle || n.title || n.taskId)}</button>
                      <span>原因：${esc(n.waitingReason || '上游任务异常终止')}</span>
                      <span>· 恢复负责人：<strong>${esc(formatOwnerLabel(n.recoveryOwner || '未指定'))}</strong></span>
                    </div>
                    <div class="pc-dead-node-actions">${nodeBtnHtml}</div>
                  </div>`;
              }).join('')}
            </div>`
          : ''}
      </div>`
    : '';

  const stateBannerHtml = opts.loading
    ? '<div class="muted" style="font-size:12px;">正在同步任务依赖图…</div>'
    : (opts.error ? `<div class="task-error" style="font-size:12px;">加载依赖图失败：${esc(opts.error)}</div>` : '');

  const nodeById = new Map(filtered.nodes.map((n) => [n.taskId, n]));
  const treesHtml = visibleTrees.length > 0
    ? `<div class="pc-graph-trees">
        ${visibleTrees.map((tree, idx) => {
          const memberSet = new Set(Array.isArray(tree.nodeIds) ? tree.nodeIds : []);
          const tNodes = Array.from(memberSet).map((id) => nodeById.get(id)).filter(Boolean);
          const tEdges = filtered.edges.filter((e) => e && memberSet.has(e.from) && memberSet.has(e.to));
          const treeMeta = GRAPH_GLOBAL_STATUS_STYLE_TABLE[tree.globalStatus] || GRAPH_GLOBAL_STATUS_STYLE_TABLE.stopped;
          const isOpen = Boolean(activeRootTaskId) || tree.isActive !== false || (activeTrees.length === 0 && idx < 2);
          const cpCount = Array.isArray(tree.criticalPathNodeIds) ? tree.criticalPathNodeIds.length : 0;
          const badges = Array.isArray(tree.recordBadges) ? tree.recordBadges : [];
          return `
            <details
              class="pc-graph-tree-card ${esc(treeMeta.cardCls)}"
              data-graph-tree="${esc(tree.rootTaskId)}"
              data-tree-global-status="${esc(tree.globalStatus || 'stopped')}"
              ${isOpen ? 'open' : ''}
            >
              <summary class="pc-graph-tree-header">
                <div class="pc-graph-tree-title-row">
                  <span class="pc-status-badge ${esc(tree.globalStatusBadgeCls || treeMeta.badgeCls)}">${esc(tree.globalStatusLabel || treeMeta.label)}</span>
                  <strong>${esc(tree.semanticTitle || tree.title || tree.rootTaskId)}</strong>
                  ${badges.map((b) => `<span class="pc-scope-chip">${esc(b)}</span>`).join('')}
                </div>
                <div class="pc-graph-tree-meta-row">
                  <span>负责人：${esc(formatOwnerLabel(tree.leader))}</span>
                  <span>完成 ${Number(tree.doneNodes || 0)}/${Number(tree.totalNodes || tNodes.length)}</span>
                  ${cpCount > 0 ? `<span class="pc-graph-critical-chip">关键路径 ${cpCount} 节点</span>` : ''}
                  ${tree.bottleneckTitle ? `<span class="pc-status-badge pc-biz-failed">瓶颈：${esc(tree.bottleneckTitle)}</span>` : ''}
                </div>
              </summary>
              <div class="pc-graph-tree-body">
                ${renderTreeViewportHtml(tNodes, tEdges, opts)}
              </div>
            </details>`;
        }).join('')}
      </div>`
    : '<div class="sub-card muted" style="font-size:12.5px;padding:18px;text-align:center;">当前范围内暂无任务依赖图节点。</div>';

  return `
    <div class="pc-view-shell" data-pc-graph-shell="1" data-graph-root-task="${esc(activeRootTaskId)}">
      ${leaderFilterHtml}
      ${globalBarHtml}
      ${legendHtml}
      ${stateBannerHtml}
      ${deadAlertBannerHtml}
      ${treesHtml}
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
  const showHistorical = data.showHistorical !== undefined
    ? Boolean(data.showHistorical)
    : container.dataset.graphShowHistorical === '1';

  if (targetTitleEl) {
    targetTitleEl.textContent = `Graph · ${projectName}`;
  }

  const nextHtml = renderGraphViewHtml(graphData, {
    rootTaskId,
    showHistorical,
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
  const onAuditDeadUpstream = callbacks.onAuditDeadUpstream;

  container._graphCtx = {
    center,
    data,
    callbacks,
    openTaskDetail,
    onSelectLeader,
    openScopedBoard,
    onAuditDeadUpstream,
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
      ['[data-graph-global-toggle]', (_el, ev) => {
        ev.preventDefault();
        applyLeaderFilter(null);
      }],
      ['[data-graph-history-toggle]', (_el, ev) => {
        ev.preventDefault();
        const nextHist = container.dataset.graphShowHistorical !== '1';
        container.dataset.graphShowHistorical = nextHist ? '1' : '0';
        const ctx = container._graphCtx;
        if (ctx) {
          delete container.dataset.lastGraphHtml;
          renderGraphView(container, { ...ctx.data, showHistorical: nextHist }, ctx.callbacks);
        }
      }],
      ['[data-graph-open-board]', (el, ev) => {
        ev.preventDefault();
        const tid = el.getAttribute('data-graph-open-board') || null;
        container._graphCtx?.openScopedBoard?.(tid);
      }],
      ['[data-graph-open-node]', (el, ev) => {
        if (ev.target?.closest?.('[data-graph-open-agent-session]')) return;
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
      ['[data-graph-open-agent-session]', (el, ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        const agentKey = el.getAttribute('data-graph-open-agent-session') || '';
        const sessionTaskId = el.getAttribute('data-graph-session-task') || null;
        const ctx = container._graphCtx;
        if ((!agentKey && !sessionTaskId) || !ctx) return;
        ctx.callbacks?.openAgentSession?.(agentKey, sessionTaskId);
      }],
      ['[data-graph-audit-dead-upstream], [data-graph-audit-dead-node]', async (el, ev) => {
        ev.preventDefault();
        const ctx = container._graphCtx;
        if (!ctx || typeof ctx.onAuditDeadUpstream !== 'function') return;
        const singleTid = el.getAttribute('data-graph-audit-dead-node');
        const allDeadIds = (Array.isArray(ctx.data?.graph?.nodes || ctx.center?.graph?.nodes)
          ? (ctx.data?.graph?.nodes || ctx.center?.graph?.nodes)
          : []).filter((n) => n?.deadProducer === true).map((n) => n.taskId).filter(Boolean);
        const taskIds = singleTid ? [singleTid] : allDeadIds;
        const projectId = ctx.data?.projectId || ctx.center?.projectId || '';
        const feedbackEl = container.querySelector('[data-graph-dead-audit-feedback]');
        const origHtml = el.innerHTML;
        el.disabled = true;
        el.textContent = '派发深度审计中…';
        if (feedbackEl) {
          feedbackEl.style.display = 'block';
          feedbackEl.innerHTML = '<div class="pc-dead-audit-status-bar"><div class="pc-dead-audit-status-top"><span class="pc-status-badge pc-biz-waiting"><span class="pc-live-pulse-dot" aria-hidden="true"></span>正在向「深度审计 Auditor」派发任务…</span></div></div>';
        }
        try {
          const res = await ctx.onAuditDeadUpstream({ projectId, taskIds });
          const auditProj = res?.deadUpstreamAudit || {};
          const auditTid = res?.auditTaskId || auditProj.auditTaskId || res?.task?.snapshot?.taskId || res?.task?.taskId || '';
          const auditAgent = res?.auditAgentKey || auditProj.auditAgentKey || res?.task?.snapshot?.agentKey || '';
          const badgeCls = res?.badgeCls || auditProj.badgeCls || 'pc-biz-waiting';
          const phaseLabel = res?.phaseLabel || auditProj.phaseLabel || (res?.reused ? '深度审计进行中' : '审计已派发');
          const ownerLabel = res?.auditOwnerLabel || auditProj.auditOwnerLabel || '深度审计 Auditor';
          const freshFeedbackEl = container.querySelector('[data-graph-dead-audit-feedback]');
          if (freshFeedbackEl) {
            freshFeedbackEl.style.display = 'block';
            freshFeedbackEl.innerHTML = `
              <div class="pc-dead-audit-status-bar">
                <div class="pc-dead-audit-status-top">
                  <div class="pc-dead-audit-status-meta">
                    <span class="pc-status-badge ${esc(badgeCls)}"><span class="pc-live-pulse-dot" aria-hidden="true"></span>${esc(res?.reused ? `已复用 · ${phaseLabel}` : phaseLabel)}</span>
                    <span class="pc-scope-chip">责任人：${esc(ownerLabel)}</span>
                    <span class="pc-scope-chip">${esc(auditTid || '已创建')}（覆盖 ${Number(res?.auditedCount ?? taskIds.length)} 个节点）</span>
                  </div>
                  <div class="pc-dead-alert-cta-group">
                    ${auditAgent ? `<button type="button" class="pc-dead-node-audit-btn is-live" data-graph-open-agent-session="${esc(auditAgent)}" data-graph-session-task="${esc(auditTid)}">进入深度审计会话 →</button>` : ''}
                    ${auditTid ? `<button type="button" class="subtle-btn" data-graph-open-node="${esc(auditTid)}" style="font-size:11.5px;padding:4px 8px;">查看任务详情</button>` : ''}
                  </div>
                </div>
              </div>`;
          }
        } catch (err) {
          const freshFeedbackEl = container.querySelector('[data-graph-dead-audit-feedback]');
          if (freshFeedbackEl) {
            freshFeedbackEl.style.display = 'block';
            freshFeedbackEl.innerHTML = `<div class="pc-graph-dead-box">死上游深度审计派发失败：${esc(err?.message || String(err))}</div>`;
          }
        } finally {
          el.disabled = false;
          el.innerHTML = origHtml;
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
