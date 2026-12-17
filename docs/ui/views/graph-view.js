/**
 * Views layer: thin SVG/HTML & DOM-event shell for Project Center Graph DAG view.
 * Pure subgraph filtering, tree synthesis, layered DAG layout, and style tables live in
 * `../operators/graph-design-chips.js`.
 */

import {
  esc,
  formatOwnerLabel,
  formatRoleLabel,
  renderDualStatusBadgesHtml,
  ensureProjectCenterViewStyles,
} from '../operators/task-tree.js';
import {
  openTaskDetailDrawer,
  resolveTaskFromCenterOrPool,
} from '../components/task-detail-drawer.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { bindActionTable } from '../operators/dom-action-table.js';
import {
  GRAPH_CRITICAL_ROLE_CHIP_TABLE,
  GRAPH_EDGE_STYLE_TABLE,
  GRAPH_GLOBAL_STATUS_STYLE_TABLE,
  GRAPH_LOCAL_DEP_STYLE_TABLE,
  GRAPH_SOCKET_STYLE_TABLE,
  UiGraphDagLayoutAndStyleChip,
  UiGraphSubgraphAndTreeChip,
  computeDagLayout,
  filterGraphByLeader,
  resolveGraphEdgeStyle,
  resolveGraphNodeFocusTab,
  resolveGraphSocketStyle,
} from '../operators/graph-design-chips.js';

export {
  GRAPH_CRITICAL_ROLE_CHIP_TABLE,
  GRAPH_EDGE_STYLE_TABLE,
  GRAPH_GLOBAL_STATUS_STYLE_TABLE,
  GRAPH_LOCAL_DEP_STYLE_TABLE,
  GRAPH_SOCKET_STYLE_TABLE,
  computeDagLayout,
  filterGraphByLeader,
  resolveGraphEdgeStyle,
  resolveGraphNodeFocusTab,
  resolveGraphSocketStyle,
};

const SVG_ARROW_DEFS_HTML = `
  <defs>
    <marker id="pc-arrow-decomp" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 2 L 8 5 L 0 8 z" fill="#71717a" /></marker>
    <marker id="pc-arrow-dep-ok" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#22c55e" /></marker>
    <marker id="pc-arrow-dep-wait" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#f59e0b" /></marker>
    <marker id="pc-arrow-dep-dead" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#ef4444" /></marker>
    <marker id="pc-arrow-crit-active" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse"><path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#f97316" /></marker>
    <marker id="pc-arrow-crit-wait" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse"><path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#fb923c" /></marker>
    <marker id="pc-arrow-crit-dead" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse"><path d="M 0 1.5 L 9 5 L 0 8.5 z" fill="#ef4444" /></marker>
  </defs>`;

function renderTreeViewportHtml(treeNodes, treeEdges, opts) {
  const layout = UiGraphDagLayoutAndStyleChip.evaluate(treeNodes, treeEdges);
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

  const htmlNodes = layout.nodes.map((box) => {
    const card = UiGraphDagLayoutAndStyleChip.evaluateNodeCard(box, opts);
    const { node } = card;
    const roleLabel = node.semanticRoleLabel || formatRoleLabel(node.role, true);
    const ownerLabel = formatOwnerLabel(node.owner);
    return `
      <div
        role="button"
        tabindex="0"
        class="pc-graph-node ${card.stateCls}"
        style="left:${card.x}px;top:${card.y}px;width:${card.width}px;min-height:${card.height}px;"
        data-graph-open-node="${esc(node.taskId)}"
        data-graph-focus-tab="${esc(card.focusTab)}"
        data-dead-producer="${node.deadProducer ? 'true' : 'false'}"
        data-critical-path="${node.onCriticalPath ? 'true' : 'false'}"
        data-node-local-dep="${esc(card.localDepKey)}"
        ${node.recoveryOwner ? `data-recovery-owner="${esc(node.recoveryOwner)}"` : ''}
        aria-label="节点：${esc(card.displayTitle)}"
      >
        <span
          class="pc-graph-socket is-in${card.inSocketKey === 'none' ? ' is-none' : ''}${card.inSockStyle.critical ? ' is-critical' : ''}"
          style="border-color:${esc(card.inSockStyle.color)};"
          data-socket-in="${esc(card.inSocketKey)}"
          data-critical-socket="${card.inSockStyle.critical ? 'true' : 'false'}"
          title="输入 Socket：${esc(card.inSockStyle.label)}"
        ></span>
        <span
          class="pc-graph-socket is-out${card.outSocketKey === 'none' ? ' is-none' : ''}${card.outSockStyle.critical ? ' is-critical' : ''}"
          style="border-color:${esc(card.outSockStyle.color)};"
          data-socket-out="${esc(card.outSocketKey)}"
          data-critical-socket="${card.outSockStyle.critical ? 'true' : 'false'}"
          title="输出 Socket：${esc(card.outSockStyle.label)}"
        ></span>
        <div class="pc-kanban-card-meta">
          <span class="board-role-pill">${esc(roleLabel)}</span>
          ${card.criticalChip.label ? `<span class="pc-graph-critical-chip">${esc(card.criticalChip.label)}</span>` : ''}
          ${card.badges.map((b) => `<span class="pc-scope-chip">${esc(b)}</span>`).join('')}
          <span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;margin-left:auto;">${esc(ownerLabel)}</span>
        </div>
        <div class="pc-kanban-card-title">${esc(card.displayTitle)}</div>
        ${node.semanticSummary ? `<div class="pc-graph-summary-line" data-node-semantic-summary="1">${esc(node.semanticSummary)}</div>` : ''}
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          ${renderDualStatusBadgesHtml(node.businessStatus || 'idle', node.runtimeStatus || 'not_started', {
            compact: true,
            businessSchema: opts.memberBusinessStatuses,
            runtimeSchema: opts.memberRuntimeStatuses,
          })}
          <span class="pc-graph-local-dep ${esc(card.localDepMeta.badgeCls)}">${esc(card.localDepText)}</span>
        </div>
        ${node.deadProducer
          ? `<div class="pc-graph-dead-box" data-node-dead-alert="1">⚠ 上游已终止 · 恢复人：${esc(formatOwnerLabel(node.recoveryOwner || '未指定'))}</div>`
          : ''}
        ${node.waitingReason
          ? `<div class="pc-graph-wait-box" data-node-waiting-reason="1">⏳ ${esc(node.waitingReason)}</div>`
          : ''}
        ${card.delivMeta || node.reportPath
          ? `<div class="pc-kanban-card-meta">${card.delivMeta ? `<span class="pc-status-badge ${esc(card.delivMeta.badgeCls)}">${esc(card.delivMeta.label)}</span>` : ''}${node.reportPath ? '<span class="pc-scope-chip">📄 交付</span>' : ''}</div>`
          : ''}
        <div class="pc-graph-node-foot">
          <button type="button" class="subtle-btn pc-graph-session-btn" data-graph-open-agent-session="${esc(card.nodeSessionAgent)}" data-graph-session-task="${esc(node.taskId)}" title="查看该节点完整会话与执行过程">查看会话 →</button>
        </div>
      </div>`;
  }).join('');

  return `
    <div class="pc-graph-viewport" data-graph-viewport="1">
      <div class="pc-graph-canvas" style="width:${layout.width}px;height:${layout.height}px;">
        <svg class="pc-graph-svg" width="${layout.width}" height="${layout.height}" viewBox="0 0 ${layout.width} ${layout.height}" aria-hidden="true">
          ${SVG_ARROW_DEFS_HTML}
          ${svgEdgesHtml}
        </svg>
        <div class="pc-graph-nodes-layer">${htmlNodes}</div>
      </div>
    </div>`;
}

function renderDeadAuditStatusHtml(audit) {
  if (!audit || !audit.auditTaskId) return '';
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
        <span class="pc-dead-audit-step ${esc(audit.step1Cls || '')}">① 深度审计 Auditor 只读核查</span>
        <span aria-hidden="true">→</span>
        <span class="pc-dead-audit-step ${esc(audit.step2Cls || '')}">② 交互 Agent 执行清理</span>
      </div>
      ${audit.auditSummary ? `<div class="pc-dead-audit-summary">${esc(audit.auditSummary)}</div>` : ''}
    </div>`;
}

export function renderGraphViewHtml(graphData, opts = {}) {
  const plan = UiGraphSubgraphAndTreeChip.evaluate(graphData, opts);
  const {
    activeRootTaskId,
    leaders,
    allTrees,
    activeTrees,
    historicalTrees,
    showHistorical,
    deadProducerNodes,
    deadAudit,
    uncoveredDeadCount,
    decompCount,
    depCount,
    totalNodeCount,
    globalSummary,
    globalMeta,
    treePlans,
  } = plan;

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

  const deadAlertBannerHtml = (deadProducerNodes.length > 0 || Boolean(deadAudit))
    ? `<div class="pc-dead-alert-banner${deadProducerNodes.length === 0 && deadAudit?.phase === 'completed' ? ' is-resolved' : ''}" data-graph-dead-producer-alert="1">
        <div class="pc-dead-alert-head">
          <div class="pc-dead-alert-title-col">
            <div class="pc-dead-alert-title">${deadProducerNodes.length > 0
              ? `⚠ 项目存在 ${deadProducerNodes.length} 个死上游阻塞节点（上游已终止但下游仍在等待）`
              : '✓ 死上游阻塞节点深度审计与清理状态'}</div>
            <div class="pc-dead-alert-sub">点击派发独立「深度审计 Auditor」逐项核查是否过时或已被接替，完成后自动交交互 Agent 执行清理。</div>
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

  const treesHtml = treePlans.length > 0
    ? `<div class="pc-graph-trees">
        ${treePlans.map(({ tree, tNodes, tEdges, treeMeta, isOpen, cpCount, badges }) => `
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
          </details>`).join('')}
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
