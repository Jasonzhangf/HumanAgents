/**
 * AppSDK Four-Slot Pure Decision Circuit for Project Graph DAG & Multi-Model Design Mode (`graph-design-chips.js`).
 *
 * Separates 100% pure, zero-DOM, zero-network, zero-global-store graph layout and multi-model
 * collaborative design state projections from `views/graph-view.js` and `views/design-view.js`:
 *   1. `UiGraphSubgraphAndTreeChip`: leader root-task subgraph BFS + upstream producer closure,
 *      fallback decomposition tree synthesizer, global status summary, and dead-upstream audit coverage metrics.
 *   2. `UiGraphDagLayoutAndStyleChip`: deterministic DFS + topological longest-path layered DAG
 *      coordinates, Bezier socket routing, edge/socket visual resolution, and node card projection.
 *   3. `UiDesignSessionControlChip`: provider model deduplication, default 3+ panelist assignment,
 *      session selection reconciliation, control-bar mode arbitration, message submit routing, and trace task lookup.
 *   4. `UiDesignRoundFeedAndResultChip`: round-by-round author/reviewer/ticket-holder/human-guidance
 *      turn projection, member bar state projection, and finalized deliverable/bug-conversion view plan.
 */

import {
  isDesignRunning,
  isDesignStatus,
  isDesignWaitingHuman,
  isOpEnabled,
  isTaskStatus,
  isTaskSucceeded,
  isTaskTerminal,
} from './op-table.js';
import {
  resolveDeliveryOutcomeMeta,
  resolveMemberBusinessStatusMeta,
} from './task-tree.js';

// @table:ui object=GraphEdgeStyle kind=graph_edge_style_meta module=graph_design_chips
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

// @table:ui object=GraphSocketStyle kind=graph_socket_style_meta module=graph_design_chips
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

// @table:ui object=GraphGlobalStatusStyle kind=graph_global_status_ui module=graph_design_chips
export const GRAPH_GLOBAL_STATUS_STYLE_TABLE = Object.freeze({
  critical_blocked: Object.freeze({ label: '死上游阻断', badgeCls: 'pc-biz-failed', cardCls: 'is-critical-blocked' }),
  waiting_dependency: Object.freeze({ label: '等待依赖推进', badgeCls: 'pc-biz-waiting', cardCls: 'is-waiting' }),
  in_review: Object.freeze({ label: '待独立审查', badgeCls: 'pc-biz-review', cardCls: '' }),
  executing: Object.freeze({ label: '正在推进', badgeCls: 'pc-biz-executing', cardCls: '' }),
  completed: Object.freeze({ label: '已闭环完成', badgeCls: 'pc-biz-completed', cardCls: '' }),
  stopped: Object.freeze({ label: '已终止/未完成', badgeCls: 'pc-biz-idle', cardCls: '' }),
});

// @table:ui object=GraphLocalDepStyle kind=graph_local_dep_ui module=graph_design_chips
export const GRAPH_LOCAL_DEP_STYLE_TABLE = Object.freeze({
  no_dependencies: Object.freeze({ label: '无前置依赖', badgeCls: 'pc-dep-none' }),
  all_satisfied: Object.freeze({ label: '前置已就绪', badgeCls: 'pc-dep-ok' }),
  waiting_upstream: Object.freeze({ label: '等待前置', badgeCls: 'pc-dep-wait' }),
  blocked_dead_upstream: Object.freeze({ label: '上游已终止阻断', badgeCls: 'pc-dep-dead' }),
});

// @table:ui object=GraphCriticalRoleChip kind=graph_critical_role_ui module=graph_design_chips
export const GRAPH_CRITICAL_ROLE_CHIP_TABLE = Object.freeze({
  bottleneck: Object.freeze({ label: '⚠ 关键瓶颈', cls: 'is-bottleneck' }),
  path: Object.freeze({ label: '★ 关键路径', cls: 'is-critical' }),
  none: Object.freeze({ label: '', cls: '' }),
});

// @table:ui object=UiGraphNodeFocusTab kind=ui_graph_node_focus_tab module=graph_design_chips
export const UI_GRAPH_NODE_FOCUS_TAB_TABLE = Object.freeze({
  blockingTab: 'dependencies',
  deliverableTab: 'deliverable',
  defaultTab: 'summary',
});

// @table:ui object=UiGraphViewPolicy kind=ui_graph_view_policy module=graph_design_chips
export const UI_GRAPH_VIEW_POLICY_TABLE = Object.freeze({
  fallbackOpenHistoricalCount: 2,
  defaultMinCanvasWidth: 640,
  defaultMinCanvasHeight: 260,
  nodeWidth: 276,
  colGap: 86,
  rowGap: 22,
  padX: 24,
  padY: 20,
  baseNodeHeight: 160,
  semanticSummaryAddH: 24,
  localDepAddH: 20,
  waitingReasonAddH: 38,
  deadProducerAddH: 44,
  deliverableAddH: 22,
  sameLayerCurveDx: 48,
  crossLayerMinDx: 40,
  crossLayerDxRatio: 0.45,
  socketOffsetPx: 6,
});

// @table:ui object=DesignEffortOption kind=design_effort_option module=graph_design_chips
export const DESIGN_EFFORT_OPTION_TABLE = Object.freeze([
  Object.freeze({ value: '', label: '默认思考' }),
  Object.freeze({ value: 'low', label: 'low' }),
  Object.freeze({ value: 'medium', label: 'medium' }),
  Object.freeze({ value: 'high', label: 'high' }),
  Object.freeze({ value: 'xhigh', label: 'xhigh' }),
  Object.freeze({ value: 'max', label: 'max' }),
]);

// @table:ui object=DesignControlBarMeta kind=design_control_bar_meta module=graph_design_chips
export const DESIGN_CONTROL_BAR_META_TABLE = Object.freeze({
  ready: Object.freeze({
    cls: 'design-ready-bar',
    infoTemplate: '群聊已建好，当前无成员在推理。确认成员与模型后点击启动，将推理权交给首位成员开始第 1 轮。',
    roundsLabel: '讨论轮数',
    fallbackRounds: 6,
    useSessionRoundBudget: true,
    continueOp: 'start',
    continueLabel: '▶ 开始第 1 轮',
    approveLabel: '',
    showEditModels: true,
    showApprove: false,
    showDelete: false,
    showStop: false,
  }),
  running: Object.freeze({
    cls: 'design-running-bar',
    infoTemplate: '单步串行执行中：仅当前持有推理权的成员在推理，点击任意成员头像可随时查看其推理过程。',
    roundsLabel: '',
    fallbackRounds: null,
    useSessionRoundBudget: false,
    continueOp: null,
    continueLabel: '',
    approveLabel: '',
    showEditModels: false,
    showApprove: false,
    showDelete: false,
    showStop: true,
  }),
  failed: Object.freeze({
    cls: 'design-failed-bar',
    infoTemplate: '已触发失败保护自动停机（已完成 {completedRounds} 轮）。可切换模型后重试当前轮，或删除会话。',
    roundsLabel: '',
    fallbackRounds: null,
    useSessionRoundBudget: false,
    continueOp: 'resume',
    continueLabel: '↻ 重试当前轮',
    approveLabel: '定稿已有方案',
    showEditModels: true,
    showApprove: true,
    showDelete: true,
    showStop: false,
  }),
  paused: Object.freeze({
    cls: 'design-pause-bar',
    infoTemplate: '会话已暂停（已完成 {completedRounds} 轮）。可更换成员模型或补充指导后再继续讨论。',
    roundsLabel: '续跑轮数',
    fallbackRounds: 3,
    useSessionRoundBudget: false,
    continueOp: 'resume',
    continueLabel: '▶ 继续讨论',
    approveLabel: '直接定稿交付',
    showEditModels: true,
    showApprove: true,
    showDelete: false,
    showStop: false,
  }),
});

// @table:ui object=DesignMessageSubmitMeta kind=design_message_submit_meta module=graph_design_chips
export const DESIGN_MESSAGE_SUBMIT_META_TABLE = Object.freeze({
  revise: Object.freeze({
    action: 'revise',
    disabled: false,
    placeholder: '对定稿不满意或有新补充？输入修改意见，将立即重新开启新一轮多模型评审并同步更新方案…',
    buttonLabel: '继续修改并评审',
  }),
  interject: Object.freeze({
    action: 'interject',
    disabled: false,
    placeholder: '随时在群聊中插话指导：补充约束、否定方向或拍板细节（将在下一轮立即生效）…',
    buttonLabel: '发送指导',
  }),
  unavailable: Object.freeze({
    action: null,
    disabled: true,
    placeholder: '当前会话暂无可用的后端提交操作…',
    buttonLabel: '不可用',
  }),
});

// @table:ui object=DesignReviewSection kind=design_review_section module=graph_design_chips
export const DESIGN_REVIEW_SECTION_TABLE = Object.freeze([
  Object.freeze({ field: 'pros', cls: 'is-pros', title: '正面意见', emptyFallback: '（未填写）' }),
  Object.freeze({ field: 'cons', cls: 'is-cons', title: '反面意见与风险', emptyFallback: '（无阻塞性风险）' }),
  Object.freeze({ field: 'alternativeProposal', cls: 'is-proposal', title: '我的设计建议', emptyFallback: '（无额外改动）' }),
]);

// @table:ui object=DesignVerdictMeta kind=design_verdict_meta module=graph_design_chips
export const DESIGN_VERDICT_META_TABLE = Object.freeze({
  approve: Object.freeze({ cls: 'design-verdict-approve', label: '✓ 审批通过', memberMiniCls: 'is-approved', memberMiniLabel: '已通过 ✓' }),
  revise: Object.freeze({ cls: 'design-verdict-revise', label: '✗ 需修订', memberMiniCls: 'is-revise', memberMiniLabel: '需修订 ✗' }),
  error: Object.freeze({ cls: 'design-verdict-revise', label: '⚠ 评审失败', memberMiniCls: 'is-revise', memberMiniLabel: '评审失败' }),
});

// @table:ui object=UiDesignViewPolicy kind=ui_design_view_policy module=graph_design_chips
export const UI_DESIGN_VIEW_POLICY_TABLE = Object.freeze({
  minParticipants: 3,
  defaultRoundBudget: 6,
  defaultReviseRounds: 6,
  defaultParticipantNames: Object.freeze(['架构师 A', '评审官 B', '方案官 C']),
  fallbackProviderId: 'rcc-responses',
  fallbackModel: 'deepseek-v4.1-flash',
  defaultClampMaxChars: 360,
  defaultClampMaxLines: 7,
  authorClampMaxChars: 380,
  authorClampMaxLines: 8,
  reviewClampMaxChars: 420,
  finalSummaryClampMaxChars: 480,
  finalSummaryClampMaxLines: 10,
  goalClampMaxChars: 360,
  goalClampMaxLines: 6,
});

export function resolveGraphEdgeStyle(edge, targetNode = null, edgeTableOverride = null) {
  const table = edgeTableOverride || GRAPH_EDGE_STYLE_TABLE;
  const vk = edge?.visualKind;
  if (vk && table[vk]) return table[vk];
  if (!edge || edge.kind === 'decomposition') {
    return edge?.onCriticalPath ? table.decomposition_critical : table.decomposition;
  }
  if (edge.satisfied === true) {
    return edge.onCriticalPath ? table.critical_active : table.dependency_satisfied;
  }
  if (targetNode?.deadProducer) {
    return edge.onCriticalPath ? table.critical_dead : table.dependency_dead;
  }
  return edge.onCriticalPath ? table.critical_waiting : table.dependency_waiting;
}

export function resolveGraphSocketStyle(key, socketTableOverride = null) {
  const table = socketTableOverride || GRAPH_SOCKET_STYLE_TABLE;
  return table[key] || table.none;
}

export function resolveGraphNodeFocusTab(node, focusTableOverride = null) {
  const table = focusTableOverride || UI_GRAPH_NODE_FOCUS_TAB_TABLE;
  if (node?.deadProducer || node?.waitingReason) return table.blockingTab;
  if (node?.deliveryOutcome || node?.reportPath) return table.deliverableTab;
  return table.defaultTab;
}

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

export function estimateGraphNodeHeight(node, policyOverride = null) {
  const p = policyOverride || UI_GRAPH_VIEW_POLICY_TABLE;
  let h = p.baseNodeHeight ?? 160;
  if (node?.semanticSummary) h += (p.semanticSummaryAddH ?? 24);
  if (node?.localDepStatus || node?.upstreamTotal > 0) h += (p.localDepAddH ?? 20);
  if (node?.waitingReason) h += (p.waitingReasonAddH ?? 38);
  if (node?.deadProducer) h += (p.deadProducerAddH ?? 44);
  if (node?.deliveryOutcome || node?.reportPath) h += (p.deliverableAddH ?? 22);
  return h;
}

export function computeDagLayout(nodes, edges, tablesOverride = null) {
  const p = tablesOverride?.UI_GRAPH_VIEW_POLICY_TABLE || UI_GRAPH_VIEW_POLICY_TABLE;
  const edgeStyles = tablesOverride?.GRAPH_EDGE_STYLE_TABLE || GRAPH_EDGE_STYLE_TABLE;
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
      const preds = (incoming.get(n.taskId) || []).map((pred) => layerById.get(pred)).filter((x) => Number.isFinite(x));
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

  const NODE_W = p.nodeWidth ?? 276;
  const COL_GAP = p.colGap ?? 86;
  const ROW_GAP = p.rowGap ?? 22;
  const PAD_X = p.padX ?? 24;
  const PAD_Y = p.padY ?? 20;
  const minW = p.defaultMinCanvasWidth ?? 640;
  const minH = p.defaultMinCanvasHeight ?? 260;
  const sockOff = p.socketOffsetPx ?? 6;
  const sameCurve = p.sameLayerCurveDx ?? 48;
  const minDx = p.crossLayerMinDx ?? 40;
  const dxRatio = p.crossLayerDxRatio ?? 0.45;

  const positionedNodes = [];
  const posById = new Map();
  let maxHeight = minH;

  for (let l = 0; l <= maxLayer; l += 1) {
    const col = layers.get(l) || [];
    const x = PAD_X + l * (NODE_W + COL_GAP);
    let y = PAD_Y;
    for (const n of col) {
      const h = estimateGraphNodeHeight(n, p);
      const box = { node: n, x, y, width: NODE_W, height: h, layer: l };
      positionedNodes.push(box);
      posById.set(n.taskId, box);
      y += h + ROW_GAP;
    }
    if (y + PAD_Y > maxHeight) maxHeight = y + PAD_Y;
  }

  const totalWidth = Math.max(minW, PAD_X * 2 + (maxLayer + 1) * NODE_W + maxLayer * COL_GAP);
  const positionedEdges = validEdges.map((edge) => {
    const fromBox = posById.get(edge.from);
    const toBox = posById.get(edge.to);
    const sameLayer = fromBox.layer === toBox.layer;
    const x1 = fromBox.x + fromBox.width + sockOff;
    const y1 = fromBox.y + fromBox.height / 2;
    const x2 = toBox.x - sockOff;
    const y2 = toBox.y + toBox.height / 2;
    const dx = Math.max(minDx, Math.abs(x2 - x1) * dxRatio);
    const pathD = sameLayer
      ? `M ${x1} ${y1} C ${x1 + sameCurve} ${y1}, ${x1 + sameCurve} ${y2}, ${toBox.x + toBox.width + sockOff} ${y2}`
      : `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
    const style = resolveGraphEdgeStyle(edge, toBox.node, edgeStyles);
    return { edge, pathD, style, midX: (x1 + x2) / 2, midY: (y1 + y2) / 2 };
  });

  return {
    width: totalWidth,
    height: Math.max(minH, maxHeight),
    nodes: positionedNodes,
    edges: positionedEdges,
  };
}

export function evaluateGraphNodeCardPlan(box, opts = {}, tablesOverride = null) {
  const { node, x, y, width, height } = box;
  const critTable = tablesOverride?.GRAPH_CRITICAL_ROLE_CHIP_TABLE || GRAPH_CRITICAL_ROLE_CHIP_TABLE;
  const depTable = tablesOverride?.GRAPH_LOCAL_DEP_STYLE_TABLE || GRAPH_LOCAL_DEP_STYLE_TABLE;
  const sockTable = tablesOverride?.GRAPH_SOCKET_STYLE_TABLE || GRAPH_SOCKET_STYLE_TABLE;
  const focusTable = tablesOverride?.UI_GRAPH_NODE_FOCUS_TAB_TABLE || UI_GRAPH_NODE_FOCUS_TAB_TABLE;

  const bizMeta = resolveMemberBusinessStatusMeta(node.businessStatus, opts.memberBusinessStatuses);
  const delivMeta = resolveDeliveryOutcomeMeta(node.deliveryOutcome);
  const displayTitle = node.semanticTitle || node.title || node.taskId;
  const badges = Array.isArray(node.recordBadges) ? node.recordBadges : [];
  const criticalChip = critTable[node.criticalRole || (node.onCriticalPath ? 'path' : 'none')] || critTable.none;
  const localDepKey = node.localDepStatus
    || (node.deadProducer ? 'blocked_dead_upstream' : (node.waitingReason ? 'waiting_upstream' : 'no_dependencies'));
  const localDepMeta = depTable[localDepKey] || depTable.no_dependencies;
  const localDepText = Number(node.upstreamTotal) > 0
    ? `${node.localDepLabel || localDepMeta.label} (${Number(node.upstreamSatisfied || 0)}/${Number(node.upstreamTotal)})`
    : (node.localDepLabel || localDepMeta.label);

  const inSocketKey = node.inSocket
    || (node.deadProducer ? 'critical_dead' : (node.waitingReason ? 'dep_waiting' : 'tree_link'));
  const outSocketKey = node.outSocket || (Number(node.downstreamCount) > 0 ? 'dep_satisfied' : 'none');
  const inSockStyle = resolveGraphSocketStyle(inSocketKey, sockTable);
  const outSockStyle = resolveGraphSocketStyle(outSocketKey, sockTable);

  const stateCls = [
    node.deadProducer ? 'is-dead-producer' : (node.waitingReason || bizMeta.isBlocked ? 'is-waiting' : (bizMeta.isDone ? 'is-done' : '')),
    node.criticalRole === 'bottleneck' ? 'is-bottleneck' : (node.onCriticalPath ? 'is-critical' : ''),
  ].filter(Boolean).join(' ');
  const focusTab = resolveGraphNodeFocusTab(node, focusTable);
  const nodeSessionAgent = node.owner || node.agentKey || '';

  return {
    node,
    x,
    y,
    width,
    height,
    bizMeta,
    delivMeta,
    displayTitle,
    badges,
    criticalChip,
    localDepKey,
    localDepMeta,
    localDepText,
    inSocketKey,
    outSocketKey,
    inSockStyle,
    outSockStyle,
    stateCls,
    focusTab,
    nodeSessionAgent,
  };
}

export function buildFallbackTreesFromGraph(filtered, statusTableOverride = null) {
  const statusTable = statusTableOverride || GRAPH_GLOBAL_STATUS_STYLE_TABLE;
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
    const statusMeta = statusTable[globalStatus] || statusTable.stopped;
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

export function evaluateGraphOverviewPlan(graphData, opts = {}, tablesOverride = null) {
  const statusTable = tablesOverride?.GRAPH_GLOBAL_STATUS_STYLE_TABLE || GRAPH_GLOBAL_STATUS_STYLE_TABLE;
  const policy = tablesOverride?.UI_GRAPH_VIEW_POLICY_TABLE || UI_GRAPH_VIEW_POLICY_TABLE;
  const activeRootTaskId = String(opts.rootTaskId || '').trim();
  const filtered = filterGraphByLeader(graphData, activeRootTaskId);
  const leaders = Array.isArray(graphData?.leaders) ? graphData.leaders : [];
  const allTrees = Array.isArray(filtered.trees) && filtered.trees.length > 0
    ? filtered.trees
    : buildFallbackTreesFromGraph(filtered, statusTable);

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
      : (blockedNodes.length > 0
        ? 'waiting_dependency'
        : (activeTrees.length > 0
          ? 'executing'
          : (doneNodes === filtered.nodes.length && filtered.nodes.length > 0 ? 'completed' : 'stopped')));
    const meta = statusTable[statusKey] || statusTable.stopped;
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

  const uncoveredDeadCount = (() => {
    if (!deadAudit?.isLive) return deadProducerNodes.length;
    const cov = new Set(Array.isArray(deadAudit.coveredTaskIds) ? deadAudit.coveredTaskIds : []);
    return deadProducerNodes.filter((n) => !cov.has(n.taskId)).length;
  })();

  const globalMeta = statusTable[globalSummary.globalStatus] || statusTable.stopped;
  const nodeById = new Map(filtered.nodes.map((n) => [n.taskId, n]));
  const openHistLimit = policy.fallbackOpenHistoricalCount ?? 2;
  const treePlans = visibleTrees.map((tree, idx) => {
    const memberSet = new Set(Array.isArray(tree.nodeIds) ? tree.nodeIds : []);
    const tNodes = Array.from(memberSet).map((id) => nodeById.get(id)).filter(Boolean);
    const tEdges = filtered.edges.filter((e) => e && memberSet.has(e.from) && memberSet.has(e.to));
    const treeMeta = statusTable[tree.globalStatus] || statusTable.stopped;
    const isOpen = Boolean(activeRootTaskId) || tree.isActive !== false || (activeTrees.length === 0 && idx < openHistLimit);
    const cpCount = Array.isArray(tree.criticalPathNodeIds) ? tree.criticalPathNodeIds.length : 0;
    const badges = Array.isArray(tree.recordBadges) ? tree.recordBadges : [];
    return {
      tree,
      tNodes,
      tEdges,
      treeMeta,
      isOpen,
      cpCount,
      badges,
    };
  });

  return {
    activeRootTaskId,
    filtered,
    leaders,
    allTrees,
    activeTrees,
    historicalTrees,
    showHistorical,
    visibleTrees,
    deadProducerNodes,
    deadAudit,
    uncoveredDeadCount,
    blockedNodes,
    decompCount,
    depCount,
    totalNodeCount,
    globalSummary,
    globalMeta,
    treePlans,
  };
}

export function extractEnabledProviders(cfg) {
  return (Array.isArray(cfg?.pool) ? cfg.pool : []).filter((p) => p && p.enabled !== false);
}

export function getProviderModels(provider) {
  if (!provider) return [];
  const list = [];
  for (const m of (Array.isArray(provider.models) ? provider.models : [])) {
    const s = String(m || '').trim();
    if (s && !list.includes(s)) list.push(s);
  }
  const primary = String(provider.model || '').trim();
  if (primary && !list.includes(primary)) list.unshift(primary);
  return list;
}

export function buildDefaultParticipants(providers = [], policyOverride = null) {
  const policy = policyOverride || UI_DESIGN_VIEW_POLICY_TABLE;
  const names = policy.defaultParticipantNames || ['架构师 A', '评审官 B', '方案官 C'];
  const presets = (providers || []).flatMap((p) => getProviderModels(p).map((model) => ({ providerId: p.id, model })));
  const fallback = {
    providerId: providers[0]?.id || policy.fallbackProviderId || 'rcc-responses',
    model: getProviderModels(providers[0])[0] || policy.fallbackModel || 'deepseek-v4.1-flash',
  };
  return names.map((name, idx) => {
    const pick = presets[idx] || presets[idx % Math.max(1, presets.length)] || fallback;
    return { id: `agent-${idx + 1}`, name, providerId: pick.providerId, model: pick.model, effort: '' };
  });
}

export function buildNextDraftParticipant(providers = [], nextIdx = 0, policyOverride = null) {
  const policy = policyOverride || UI_DESIGN_VIEW_POLICY_TABLE;
  const prov = providers[nextIdx % Math.max(1, providers.length)] || providers[0];
  return {
    id: `agent-${nextIdx + 1}`,
    name: `成员 ${String.fromCharCode(65 + (nextIdx % 26))}`,
    providerId: prov?.id || policy.fallbackProviderId || 'rcc-responses',
    model: getProviderModels(prov)[0] || '',
    effort: '',
  };
}

export function canEditDesignModels(session) {
  const canContinue = isOpEnabled(session, 'start') || isOpEnabled(session, 'resume');
  if (!canContinue) return false;
  if (typeof session?.controlProjection?.canEditModels === 'boolean') {
    return session.controlProjection.canEditModels;
  }
  return true;
}

export function resolveDesignMessageSubmitPlan(session, tablesOverride = null) {
  const submitTable = tablesOverride?.DESIGN_MESSAGE_SUBMIT_META_TABLE || DESIGN_MESSAGE_SUBMIT_META_TABLE;
  const policy = tablesOverride?.UI_DESIGN_VIEW_POLICY_TABLE || UI_DESIGN_VIEW_POLICY_TABLE;
  const defaultReviseRounds = policy.defaultReviseRounds ?? 6;
  const canRevise = isOpEnabled(session, 'revise');
  const canInterject = isOpEnabled(session, 'start') || isOpEnabled(session, 'resume') || isOpEnabled(session, 'stop');
  const projectedTarget = session?.controlProjection?.messageSubmitTarget;
  if (projectedTarget === 'revise') {
    if (!canRevise) return submitTable.unavailable;
    return {
      ...submitTable.revise,
      rounds: Number(session?.controlProjection?.defaultContinueRounds || defaultReviseRounds),
    };
  }
  if (projectedTarget === 'interject') {
    if (!canInterject) return submitTable.unavailable;
    return submitTable.interject;
  }
  if (canRevise && !isOpEnabled(session, 'resume')) {
    return { ...submitTable.revise, rounds: defaultReviseRounds };
  }
  if (canInterject) {
    return submitTable.interject;
  }
  return submitTable.unavailable;
}

export function resolveDesignControlBarMode(session, barMetaOverride = null) {
  const barTable = barMetaOverride || DESIGN_CONTROL_BAR_META_TABLE;
  const hasStart = isOpEnabled(session, 'start');
  const hasResume = isOpEnabled(session, 'resume');
  const hasStop = isOpEnabled(session, 'stop');
  const hasApprove = isOpEnabled(session, 'approve');
  const hasDelete = isOpEnabled(session, 'delete');
  if (!hasStart && !hasResume && !hasStop && !hasApprove && !hasDelete) {
    return null;
  }
  const projected = session?.controlProjection?.barMode;
  if (projected === 'none') return null;
  if (projected && Object.prototype.hasOwnProperty.call(barTable, projected)) {
    return projected;
  }
  if (hasStart) return 'ready';
  if (hasResume) return 'paused';
  if (hasStop) return 'running';
  return null;
}

export function evaluateDesignControlBarPlan(session, completedRounds = 0, barMetaOverride = null) {
  const barTable = barMetaOverride || DESIGN_CONTROL_BAR_META_TABLE;
  const mode = resolveDesignControlBarMode(session, barTable);
  if (!mode) return null;
  const spec = barTable[mode];
  if (!spec) return null;
  const continueEnabled = spec.continueOp ? isOpEnabled(session, spec.continueOp) : false;
  let roundsVal = null;
  if (continueEnabled && spec.roundsLabel) {
    const rawRounds = spec.useSessionRoundBudget
      ? (session?.controlProjection?.defaultContinueRounds || session?.roundBudget || spec.fallbackRounds)
      : (session?.controlProjection?.defaultContinueRounds || spec.fallbackRounds);
    if (Number.isFinite(Number(rawRounds)) && Number(rawRounds) > 0) {
      roundsVal = Number(rawRounds);
    }
  }
  const infoText = String(spec.infoTemplate || '').replace('{completedRounds}', String(completedRounds));
  return {
    mode,
    cls: spec.cls,
    infoText,
    roundsLabel: spec.roundsLabel,
    roundsVal,
    showEditModelsBtn: Boolean(spec.showEditModels && canEditDesignModels(session)),
    continueOp: spec.continueOp,
    continueLabel: spec.continueLabel,
    showStop: Boolean(spec.showStop),
    showApprove: Boolean(spec.showApprove),
    approveLabel: spec.approveLabel || '直接定稿交付',
    showDelete: Boolean(spec.showDelete),
  };
}

export function evaluateDesignSelectionState({
  designs = [],
  activeDesignId = null,
  pendingDesignId = '',
  navProjectId = '',
  navProjectName = '',
  statusFilter = '',
  designTargetError = '',
  showCreator = false,
} = {}) {
  const visibleDesigns = statusFilter === 'waiting' ? designs.filter(isDesignWaitingHuman) : designs;
  let nextActiveId = activeDesignId;
  let nextPendingId = pendingDesignId;
  let nextTargetError = designTargetError;
  let nextShowCreator = showCreator;

  if (pendingDesignId) {
    const requestedDesignId = pendingDesignId;
    nextPendingId = '';
    const requestedDesign = designs.find((d) => (
      d.designId === requestedDesignId
      && (!navProjectId || d.projectId === navProjectId)
    ));
    nextActiveId = requestedDesign?.designId || null;
    nextTargetError = requestedDesign
      ? ''
      : `指定设计已不存在${navProjectName ? `：${navProjectName}` : ''}`;
  } else if (nextActiveId && !designs.some((d) => d.designId === nextActiveId)) {
    nextActiveId = null;
    nextTargetError = '当前设计已不存在';
  } else if (statusFilter && !visibleDesigns.some((d) => d.designId === nextActiveId)) {
    nextActiveId = visibleDesigns[0]?.designId || null;
  } else if (!nextActiveId && visibleDesigns.length > 0 && !nextTargetError) {
    nextActiveId = visibleDesigns[0].designId;
    nextTargetError = '';
  }
  if (designs.length === 0 && !statusFilter && !nextPendingId && !nextTargetError) {
    nextShowCreator = true;
  }
  return {
    visibleDesigns,
    activeDesignId: nextActiveId,
    pendingDesignId: nextPendingId,
    designTargetError: nextTargetError,
    showCreator: nextShowCreator,
  };
}

export function resolveParticipantLatestTraceTaskId(session, participantId, roundNum = null) {
  if (!session || !participantId) return null;
  if (isDesignRunning(session) && session.activeTicketHolderId === participantId && session.activeTaskId) {
    return session.activeTaskId;
  }
  for (const r of (session.rounds || []).slice().reverse()) {
    if (roundNum != null && r.round !== roundNum) continue;
    if (r.authorId === participantId && r.authorTaskId) return r.authorTaskId;
    const rev = (r.reviews || []).find((x) => x.reviewerId === participantId && x.taskId);
    if (rev?.taskId) return rev.taskId;
  }
  return null;
}

export function isLongMarkdown(text, maxChars = 360, maxLines = 7) {
  const s = String(text || '').trim();
  return Boolean(s && (s.length > maxChars || s.split('\n').length > maxLines));
}

export function formatDesignElapsedSince(isoStr, nowMs = Date.now()) {
  if (!isoStr) return '';
  const ts = Date.parse(isoStr);
  if (!Number.isFinite(ts)) return '';
  const secs = Math.max(0, Math.floor((nowMs - ts) / 1000));
  return secs < 60 ? `已思考 ${secs}s` : `已思考 ${Math.floor(secs / 60)}m ${secs % 60}s`;
}

export function evaluateDesignMemberBarPlan(session, verdictTableOverride = null) {
  const verdictTable = verdictTableOverride || DESIGN_VERDICT_META_TABLE;
  const activeHolder = session?.activeTicketHolderId || null;
  const rounds = session?.rounds || [];
  const convMap = session?.participantConversations || {};
  const latestRound = rounds.length > 0 ? rounds[rounds.length - 1] : null;
  const currentAuthorId = latestRound ? latestRound.authorId : (session?.participants?.[0]?.id || null);
  const latestReviewsById = new Map((latestRound?.reviews || []).map((r) => [r.reviewerId, r]));

  return (session?.participants || []).map((p) => {
    const isAuthor = p.id === currentAuthorId;
    const isHolding = isDesignRunning(session) && activeHolder === p.id;
    const revEntry = !isAuthor ? latestReviewsById.get(p.id) : null;
    const chipCls = [
      isAuthor ? 'is-role-author' : 'is-role-reviewer',
      isHolding ? (isAuthor ? 'is-holding-author' : 'is-holding-reviewer') : '',
      'is-clickable',
    ].filter(Boolean).join(' ');
    const convId = convMap[p.id] ? String(convMap[p.id]).slice(0, 8) : '';
    let badgeMode = isAuthor ? 'author_idle' : 'reviewer_idle';
    let verdictMeta = null;
    if (isHolding) {
      badgeMode = isAuthor ? 'author_thinking' : 'reviewer_thinking';
    } else if (!isAuthor && revEntry && !revEntry.error) {
      badgeMode = 'reviewer_verdict';
      verdictMeta = revEntry.verdict === 'approve' ? verdictTable.approve : verdictTable.revise;
    }
    return {
      participant: p,
      isAuthor,
      isHolding,
      chipCls,
      convShortId: convId,
      badgeMode,
      verdictMeta,
    };
  });
}

export function evaluateDesignGroupChatFeedPlan(session, tablesOverride = null) {
  const sectionSpecs = tablesOverride?.DESIGN_REVIEW_SECTION_TABLE || DESIGN_REVIEW_SECTION_TABLE;
  const verdictTable = tablesOverride?.DESIGN_VERDICT_META_TABLE || DESIGN_VERDICT_META_TABLE;
  const policy = tablesOverride?.UI_DESIGN_VIEW_POLICY_TABLE || UI_DESIGN_VIEW_POLICY_TABLE;
  const participants = Array.isArray(session?.participants) ? session.participants : [];
  const rounds = Array.isArray(session?.rounds) ? session.rounds : [];
  const humanMessages = Array.isArray(session?.humanMessages) ? session.humanMessages : [];
  const humanByRound = new Map();
  for (const hm of humanMessages) {
    const r = Number(hm.round || 1);
    if (!humanByRound.has(r)) humanByRound.set(r, []);
    humanByRound.get(r).push(hm);
  }

  const turns = [];
  for (const round of rounds) {
    const isLiveRound = isDesignRunning(session) && round.round === session.currentRound;
    const activeHolder = isLiveRound ? (session.activeTicketHolderId || null) : null;
    const sinceIso = session.updatedAt || round.startedAt;

    turns.push({
      kind: 'round_divider',
      roundNum: round.round,
      authorName: round.authorName,
      authorModel: round.authorModel,
    });

    const authorTid = round.authorTaskId || (isLiveRound && isTaskStatus(round, 'authoring') ? session.activeTaskId : null);
    const authorSummary = round.revisionSummary || round.draftMarkdown || '';

    if (authorSummary) {
      turns.push({
        kind: 'author_summary',
        roundNum: round.round,
        taskId: authorTid || '',
        authorId: round.authorId,
        authorName: round.authorName,
        authorProviderId: round.authorProviderId,
        authorModel: round.authorModel,
        startedAt: round.startedAt,
        docPath: session.docPath || '',
        clampKey: `author-${session.designId}-r${round.round}`,
        clampMaxChars: policy.authorClampMaxChars ?? 380,
        clampMaxLines: policy.authorClampMaxLines ?? 8,
        summaryMarkdown: authorSummary,
        diffAdded: round.diffAdded || 0,
        diffRemoved: round.diffRemoved || 0,
        hasDiffCounts: Boolean(round.diffAdded || round.diffRemoved),
        diffPreview: round.diffPreview || '',
        diffPath: round.diffPath || '',
      });
    } else if (isTaskStatus(round, 'authoring') && isLiveRound) {
      turns.push({
        kind: 'author_thinking',
        roundNum: round.round,
        taskId: authorTid || '',
        authorId: round.authorId,
        authorName: round.authorName,
        authorProviderId: round.authorProviderId,
        authorModel: round.authorModel,
        sinceIso,
      });
    } else if (round.error && !round.draftMarkdown) {
      turns.push({
        kind: 'author_error',
        roundNum: round.round,
        authorId: round.authorId,
        authorName: round.authorName,
        errorText: round.error,
      });
    }

    for (const rev of (round.reviews || [])) {
      const isApprove = rev.verdict === 'approve' && !rev.error;
      const vMeta = rev.error ? verdictTable.error : (isApprove ? verdictTable.approve : verdictTable.revise);
      const hasStructured = Boolean(rev.pros?.trim() || rev.cons?.trim() || rev.alternativeProposal?.trim());
      const sections = hasStructured
        ? sectionSpecs.map((sec) => ({
            cls: sec.cls,
            title: sec.title,
            markdown: rev[sec.field] || sec.emptyFallback,
          }))
        : [];
      const approxLength = [rev.pros, rev.cons, rev.alternativeProposal, rev.rawMarkdown]
        .reduce((n, s) => n + String(s || '').length, 0);
      turns.push({
        kind: 'review_turn',
        roundNum: round.round,
        taskId: rev.taskId || '',
        reviewerId: rev.reviewerId,
        reviewerName: rev.reviewerName,
        providerId: rev.providerId,
        model: rev.model,
        createdAt: rev.createdAt,
        verdictCls: vMeta.cls,
        verdictLabel: vMeta.label,
        errorText: rev.error || '',
        hasStructured,
        sections,
        rawMarkdown: rev.rawMarkdown || '（空评审）',
        approxLength,
        clampKey: `rev-${session.designId}-r${round.round}-${rev.reviewerId}`,
        clampMaxChars: policy.reviewClampMaxChars ?? 420,
      });
    }

    if (isTaskStatus(round, 'reviewing') && isLiveRound) {
      const reviewedIds = new Set((round.reviews || []).map((r) => r.reviewerId));
      for (const p of participants.filter((x) => x.id !== round.authorId && !reviewedIds.has(x.id))) {
        if (activeHolder === p.id) {
          turns.push({
            kind: 'reviewer_thinking',
            roundNum: round.round,
            taskId: session.activeTaskId || '',
            participantId: p.id,
            participantName: p.name,
            providerId: p.providerId,
            model: p.model,
            sinceIso,
          });
        } else {
          turns.push({
            kind: 'reviewer_waiting',
            roundNum: round.round,
            participantId: p.id,
            participantName: p.name,
            model: p.model,
          });
        }
      }
    }

    for (const hm of (humanByRound.get(round.round) || [])) {
      turns.push({
        kind: 'human_guidance',
        isPendingNextRound: false,
        createdAt: hm.createdAt,
        content: hm.content,
      });
    }
  }

  const maxRoundRendered = rounds.reduce((acc, r) => Math.max(acc, r.round), 0);
  for (const hm of humanMessages.filter((m) => Number(m.round || 1) > maxRoundRendered)) {
    turns.push({
      kind: 'human_guidance',
      isPendingNextRound: true,
      createdAt: hm.createdAt,
      content: hm.content,
    });
  }

  const emptyHint = turns.length === 0
    ? (isDesignStatus(session, 'ready')
      ? '群聊已建好，尚未启动推理。你可以先调整模型或发送指导，确认后点击「开始第 1 轮」。'
      : '正在等待首位成员输出…')
    : '';

  return { turns, emptyHint };
}

export function evaluateDesignApprovedResultPlan(session, policyOverride = null) {
  const policy = policyOverride || UI_DESIGN_VIEW_POLICY_TABLE;
  const docPath = session?.finalDesignPath || session?.docPath || '';
  const docFileName = docPath
    ? (docPath.split('/').filter(Boolean).pop() || `${session?.designId}.md`)
    : `${session?.designId || 'design'}.md`;
  const finalMd = String(session?.finalDesignMarkdown || '').trim();
  const roundCount = (session?.rounds || []).length;
  const memberCount = (session?.participants || []).length;
  const deliveredBugId = session?.deliveredBugId || '';
  const deliveredBugKind = session?.deliveredBugKind || 'feature';
  const bugKindLabel = deliveredBugKind === 'bug' ? 'Bug' : 'Feature 需求';
  return {
    docPath,
    docFileName,
    finalMd,
    roundCount,
    memberCount,
    deliveredBugId,
    deliveredBugKind,
    bugKindLabel,
    clampKey: `final-summary-${session?.designId}`,
    clampMaxChars: policy.finalSummaryClampMaxChars ?? 480,
    clampMaxLines: policy.finalSummaryClampMaxLines ?? 10,
  };
}

export const UiGraphSubgraphAndTreeChip = Object.freeze({
  id: 'UiGraphSubgraphAndTreeChip',
  consumes: Object.freeze(['ProjectCenterGraphPayload', 'GraphFilterOptions']),
  produces: Object.freeze(['FilteredSubgraph', 'FallbackDecompositionTrees', 'GraphOverviewPlan']),
  effect: 'Pure',
  tables: Object.freeze({
    GRAPH_GLOBAL_STATUS_STYLE_TABLE,
    UI_GRAPH_VIEW_POLICY_TABLE,
  }),
  evaluate: evaluateGraphOverviewPlan,
  filterByLeader: filterGraphByLeader,
  buildFallbackTrees: buildFallbackTreesFromGraph,
});

export const UiGraphDagLayoutAndStyleChip = Object.freeze({
  id: 'UiGraphDagLayoutAndStyleChip',
  consumes: Object.freeze(['SubgraphNodes', 'SubgraphEdges', 'MemberStatusSchemas']),
  produces: Object.freeze(['PositionedDagLayout', 'SvgBezierEdgeRoutes', 'GraphNodeCardPlan']),
  effect: 'Pure',
  tables: Object.freeze({
    GRAPH_EDGE_STYLE_TABLE,
    GRAPH_SOCKET_STYLE_TABLE,
    GRAPH_LOCAL_DEP_STYLE_TABLE,
    GRAPH_CRITICAL_ROLE_CHIP_TABLE,
    UI_GRAPH_NODE_FOCUS_TAB_TABLE,
    UI_GRAPH_VIEW_POLICY_TABLE,
  }),
  evaluate: computeDagLayout,
  evaluateNodeCard: evaluateGraphNodeCardPlan,
  estimateHeight: estimateGraphNodeHeight,
  resolveEdgeStyle: resolveGraphEdgeStyle,
  resolveSocketStyle: resolveGraphSocketStyle,
  resolveFocusTab: resolveGraphNodeFocusTab,
});

export const UiDesignSessionControlChip = Object.freeze({
  id: 'UiDesignSessionControlChip',
  consumes: Object.freeze(['DesignSessionSnapshot', 'ProvidersPoolConfig', 'DesignNavFilter']),
  produces: Object.freeze(['DesignSelectionState', 'DesignControlBarPlan', 'DesignMessageSubmitPlan']),
  effect: 'Pure',
  tables: Object.freeze({
    DESIGN_EFFORT_OPTION_TABLE,
    DESIGN_CONTROL_BAR_META_TABLE,
    DESIGN_MESSAGE_SUBMIT_META_TABLE,
    UI_DESIGN_VIEW_POLICY_TABLE,
  }),
  evaluate: evaluateDesignControlBarPlan,
  evaluateSelection: evaluateDesignSelectionState,
  resolveSubmitPlan: resolveDesignMessageSubmitPlan,
  resolveBarMode: resolveDesignControlBarMode,
  canEditModels: canEditDesignModels,
  extractProviders: extractEnabledProviders,
  getProviderModels,
  buildDefaultParticipants,
  buildNextParticipant: buildNextDraftParticipant,
  resolveTraceTaskId: resolveParticipantLatestTraceTaskId,
});

export const UiDesignRoundFeedAndResultChip = Object.freeze({
  id: 'UiDesignRoundFeedAndResultChip',
  consumes: Object.freeze(['DesignSessionSnapshot']),
  produces: Object.freeze(['DesignMemberBarPlan', 'DesignGroupChatFeedPlan', 'DesignApprovedResultPlan']),
  effect: 'Pure',
  tables: Object.freeze({
    DESIGN_REVIEW_SECTION_TABLE,
    DESIGN_VERDICT_META_TABLE,
    UI_DESIGN_VIEW_POLICY_TABLE,
  }),
  evaluate: evaluateDesignGroupChatFeedPlan,
  evaluateMemberBar: evaluateDesignMemberBarPlan,
  evaluateApprovedResult: evaluateDesignApprovedResultPlan,
  isLongMarkdown,
  formatElapsedSince: formatDesignElapsedSince,
});

export const UI_GRAPH_DESIGN_CHIP_CHAIN = Object.freeze([
  UiGraphSubgraphAndTreeChip,
  UiGraphDagLayoutAndStyleChip,
  UiDesignSessionControlChip,
  UiDesignRoundFeedAndResultChip,
]);

export function inspectGraphDesignCircuit() {
  return Object.freeze({
    id: 'UiGraphDesignCircuit',
    effect: 'Pure',
    chips: UI_GRAPH_DESIGN_CHIP_CHAIN.map((chip) => Object.freeze({
      id: chip.id,
      effect: chip.effect,
      consumes: chip.consumes,
      produces: chip.produces,
      tableNames: Object.keys(chip.tables),
    })),
  });
}
