/**
 * Components layer: sole owner of the Project Center Task Detail Drawer.
 * Renders human-readable Owner, Issuer, Scope, Requirements, Current Progress,
 * clickable Upstream/Downstream Dependencies, full Deliverable Viewer, Activity Log,
 * backend-projected Actions (`isOpEnabled`), and collapsible Technical Details.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import {
  esc,
  formatOwnerLabel,
  formatRoleLabel,
  formatTimelineTime,
  formatActivityKindLabel,
  resolveDeliveryOutcomeMeta,
  renderDualStatusBadgesHtml,
  renderRoleChipHtml,
  ensureProjectCenterViewStyles,
} from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import {
  extractFullTaskResultText,
  hasBackendTruncatedSuffix,
} from '../operators/task-result-expand-chips.js';
import { commitUiStateDelta } from '../operators/ui-state-dag.js';
import { getTaskOpDisabledReason } from '../operators/task-activity.js';
import { renderPlanChecklistHtml } from './win-tree.js';
import { formatTaskTrackingBadge } from './status-badge.js';
import {
  extractTaskTelemetry,
  formatExactCount,
  formatExecDuration,
} from '../operators/task-stats-format.js';
import {
  isOpEnabled,
  isTaskLive,
  canSwitchTaskModel,
  renderOpButtons,
} from '../operators/op-table.js';
import { bindActionTable, withBusyButton } from '../operators/dom-action-table.js';
import { runUiEffect } from '../operators/ui-effect-table.js';

const TASK_DRAWER_TABS = [
  { id: 'summary',      label: '概览与进展' },
  { id: 'dependencies', label: '上下游依赖' },
  { id: 'deliverable',  label: '完整交付物' },
  { id: 'activity',     label: '活动记录' },
];

const TASK_DRAWER_OP_TABLE = [
  { op: 'close',   label: '验收关闭', cls: 'send-btn' },
  { op: 'resume',  label: '继续执行', cls: 'subtle-btn' },
  { op: 'reopen',  label: '重新打开', cls: 'subtle-btn' },
  { op: 'stop',    label: '停止任务', cls: 'subtle-btn danger-btn' },
  { op: 'audit',   label: '独立 Review', cls: 'subtle-btn' },
  { op: 'archive', label: '归档',     cls: 'subtle-btn' },
];

const DRAWER_OP_API_HANDLERS = {
  close:   (id) => apiClient.closeTask(id, state.agentKey || undefined),
  stop:    (id) => apiClient.stopTask(id),
  resume:  (id) => apiClient.resumeTask(id),
  reopen:  (id) => apiClient.reopenTask(id),
  archive: (id) => apiClient.archiveTask(id),
  audit:   (id) => apiClient.auditTask(id),
};

function collectBoardColumnTasks(center) {
  const cols = center?.board?.columns;
  if (!cols || typeof cols !== 'object') return [];
  const out = [];
  for (const key of ['pending', 'in_progress', 'pending_review', 'done']) {
    if (Array.isArray(cols[key])) out.push(...cols[key]);
  }
  return out;
}

/**
 * Resolve a rich task object by merging center board item, graph node, member entry,
 * and fallback task pool without losing backend-projected `availableOperations`.
 */
export function resolveTaskFromCenterOrPool(taskId, center = null, explicitTask = null, fallbackPool = null) {
  const id = String(taskId || explicitTask?.taskId || '').trim();
  const boardItems = collectBoardColumnTasks(center);
  const boardMatch = id ? boardItems.find((t) => t && t.taskId === id) : null;
  const graphNodes = Array.isArray(center?.graph?.nodes) ? center.graph.nodes : [];
  const graphMatch = id ? graphNodes.find((n) => n && n.taskId === id) : null;
  const deliverables = Array.isArray(center?.overview?.recentDeliverables) ? center.overview.recentDeliverables : [];
  const delivMatch = id ? deliverables.find((d) => d && d.taskId === id) : null;
  const pool = Array.isArray(fallbackPool) && fallbackPool.length > 0
    ? fallbackPool
    : [...(Array.isArray(state.allTasks) ? state.allTasks : []), ...(Array.isArray(state.tasks) ? state.tasks : [])];
  const poolMatch = id ? pool.find((t) => t && t.taskId === id) : null;

  if (!boardMatch && !graphMatch && !explicitTask && !poolMatch && !delivMatch) return null;

  const base = {
    ...(poolMatch || {}),
    ...(graphMatch || {}),
    ...(boardMatch || {}),
    ...(explicitTask || {}),
  };

  // Preserve backend authoritative fields where any source provided them
  base.taskId = id || base.taskId || '';
  base.title = base.title || delivMatch?.title || id || '未命名任务';
  base.owner = base.owner || base.currentOwner || base.agentKey || '';
  base.issuer = base.issuer || base.creatorId || '';
  base.role = base.role || base.subagentRole || '';
  base.waitingReason = base.waitingReason ?? graphMatch?.waitingReason ?? null;
  base.deadProducer = Boolean(base.deadProducer || graphMatch?.deadProducer);
  base.recoveryOwner = base.recoveryOwner || graphMatch?.recoveryOwner || null;
  base.deliveryOutcome = base.deliveryOutcome || graphMatch?.deliveryOutcome || delivMatch?.deliveryOutcome || null;
  base.reportPath = base.reportPath || graphMatch?.reportPath || delivMatch?.reportPath || null;
  base.deliverableContent = base.deliverableContent || delivMatch?.deliverableContent || '';
  base.deliverableSummary = base.deliverableSummary || delivMatch?.summary || base.checkpoint?.compressed?.result || base.checkpoint?.summary || base.output || '';
  base.currentProgress = base.currentProgress || base.progressNote || base.checkpoint?.title || base.semanticStage || '';
  base.writeScope = Array.isArray(base.writeScope) ? base.writeScope : [];
  base.dependsOn = Array.isArray(base.dependsOn) ? base.dependsOn : [];
  base.dependents = Array.isArray(base.dependents) ? base.dependents : [];
  base.activityFeed = Array.isArray(base.activityFeed) ? base.activityFeed : [];
  base.availableOperations = Array.isArray(boardMatch?.availableOperations)
    ? boardMatch.availableOperations
    : (Array.isArray(explicitTask?.availableOperations)
      ? explicitTask.availableOperations
      : (Array.isArray(poolMatch?.availableOperations) ? poolMatch.availableOperations : []));

  // Enrich dependsOn / dependents from graph edges when missing on task object
  const edges = Array.isArray(center?.graph?.edges) ? center.graph.edges : [];
  if (edges.length > 0 && id) {
    const depSet = new Set(base.dependsOn);
    const revSet = new Set(base.dependents);
    for (const edge of edges) {
      if (!edge || edge.kind !== 'dependency') continue;
      if (edge.to === id && edge.from) depSet.add(edge.from);
      if (edge.from === id && edge.to) revSet.add(edge.to);
    }
    base.dependsOn = Array.from(depSet);
    base.dependents = Array.from(revSet);
  }
  return base;
}

function resolveDependencyPeerInfo(peerId, center, fallbackPool) {
  const peer = resolveTaskFromCenterOrPool(peerId, center, null, fallbackPool);
  return {
    taskId: peerId,
    title: peer?.title || peerId,
    owner: peer?.owner || peer?.currentOwner || '',
    businessStatus: peer?.businessStatus || '',
    runtimeStatus: peer?.runtimeStatus || '',
    status: peer?.status || '',
  };
}

function normalizeDrawerTab(focusTab) {
  const raw = String(focusTab || 'summary').trim().toLowerCase();
  if (raw === 'overview') return 'summary';
  if (raw === 'recovery') return 'dependencies';
  if (raw === 'technical') return 'summary';
  return TASK_DRAWER_TABS.some((t) => t.id === raw) ? raw : 'summary';
}

function renderDependencyChips(ids, direction, center, fallbackPool, edges) {
  if (!Array.isArray(ids) || ids.length === 0) {
    return `<div class="muted" style="font-size:12px;">${direction === 'upstream' ? '无前置依赖' : '暂无下游依赖'}</div>`;
  }
  return `<div style="display:flex;flex-direction:column;gap:6px;">${ids.map((peerId) => {
    const info = resolveDependencyPeerInfo(peerId, center, fallbackPool);
    const edge = Array.isArray(edges)
      ? edges.find((e) => e && e.kind === 'dependency' && (
          direction === 'upstream' ? (e.from === peerId) : (e.to === peerId)
        ))
      : null;
    const edgeBadge = edge
      ? (edge.satisfied
        ? '<span class="pc-status-badge pc-biz-completed">已满足</span>'
        : `<span class="pc-status-badge pc-biz-waiting">${esc(edge.waitingReason || '等待中')}</span>`)
      : '';
    return `<button type="button" class="pc-dep-btn" data-drawer-select-task="${esc(peerId)}" title="点击查看 ${esc(info.title)} 详情">
      <span style="flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${direction === 'upstream' ? '← ' : '→ '}<strong>${esc(info.title)}</strong></span>
      <span class="muted" style="font-size:11px;">${esc(formatOwnerLabel(info.owner))}</span>
      ${edgeBadge}
    </button>`;
  }).join('')}</div>`;
}

function renderTechnicalDetailsHtml(task, openByDefault = false) {
  const tech = task?.technicalDetails && typeof task.technicalDetails === 'object' ? task.technicalDetails : {};
  const rows = [
    ['Task ID', tech.taskId || task.taskId || '—'],
    ['Parent Task ID', tech.parentTaskId || task.parentTaskId || '—'],
    ['Ticket ID', tech.ticketId || task.ticketId || '—'],
    ['Bug / Feature IDs', Array.isArray(tech.bugIds) && tech.bugIds.length > 0 ? tech.bugIds.join(', ') : (Array.isArray(task.bugIds) && task.bugIds.length > 0 ? task.bugIds.join(', ') : '—')],
    ['Owner Epoch', tech.ownerEpoch ?? task.ownerEpoch ?? '—'],
    ['Turn Count', tech.turnCount ?? task.turnCount ?? '—'],
    ['Delivery Version', tech.deliveryVersion ?? task.deliveryVersion ?? '—'],
    ['Delivery Event ID', tech.deliveryEventId || task.deliveryEventId || '—'],
    ['Provider / Model', [tech.providerId || task.providerId, tech.model || task.modelOverride].filter(Boolean).join(' / ') || '—'],
    ['Total Tokens', tech.totalTokens != null ? Number(tech.totalTokens).toLocaleString() : (task.liveStats?.totalTokens != null ? Number(task.liveStats.totalTokens).toLocaleString() : '—')],
    ['Review Receipts', tech.reviewReceiptsCount ?? (Array.isArray(task.reviewReceipts) ? task.reviewReceipts.length : '—')],
    ['Workspace CWD', tech.workspaceCwd || task.workspaceCwd || '—'],
  ];
  return `
    <details class="pc-drawer-section" data-drawer-technical="1"${openByDefault ? ' open' : ''}>
      <summary class="pc-drawer-section-title" style="cursor:pointer;">技术详情（Journal / Event IDs / Provider）</summary>
      <div class="pc-kv-grid" style="margin-top:8px;">
        ${rows.map(([k, v]) => `<div><div class="muted" style="font-size:10.5px;">${esc(k)}</div><code style="font-size:11px;word-break:break-all;">${esc(String(v))}</code></div>`).join('')}
      </div>
    </details>`;
}

/**
 * Pure HTML renderer for Task Detail Drawer (used by both browser mount and blackbox tests).
 */
export function renderTaskDetailDrawerHtml(task, opts = {}) {
  if (!task) {
    return '<div class="pc-drawer-body"><div class="muted" style="padding:14px;">未找到任务详情。</div></div>';
  }
  const center = opts.center || null;
  const fallbackPool = opts.allTasks || null;
  const activeTab = normalizeDrawerTab(opts.focusTab || opts.initialTab);
  const openTech = String(opts.focusTab || opts.initialTab || '').toLowerCase() === 'technical';
  const edges = Array.isArray(center?.graph?.edges) ? center.graph.edges : [];
  const taskEdges = edges.filter((e) => e && (e.from === task.taskId || e.to === task.taskId));
  const ownerLabel = formatOwnerLabel(task.owner || task.currentOwner || task.agentKey);
  const issuerLabel = formatOwnerLabel(task.issuer || task.creatorId || 'user');
  const roleChipHtml = renderRoleChipHtml(task, { labelMode: 'full', extraCls: 'board-role-pill' });
  const delivMeta = resolveDeliveryOutcomeMeta(task.deliveryOutcome);
  const statusHtml = (task.businessStatus || task.runtimeStatus)
    ? renderDualStatusBadgesHtml(task.businessStatus || 'idle', task.runtimeStatus || 'not_started', {
        showHealthHint: true,
        businessSchema: opts.memberBusinessStatuses,
        runtimeSchema: opts.memberRuntimeStatuses,
      })
    : formatTaskTrackingBadge(task);

  const actionSpecs = TASK_DRAWER_OP_TABLE.map((spec) => ({
    ...spec,
    attrs: `data-drawer-op="${esc(spec.op)}" data-drawer-task-id="${esc(task.taskId)}"`,
  }));
  const opButtonsHtml = opts.readOnly ? '' : renderOpButtons(task, actionSpecs);

  const recoveryBannerHtml = (task.deadProducer || task.waitingReason)
    ? `<div class="${task.deadProducer ? 'pc-graph-dead-box' : 'pc-graph-wait-box'}" data-drawer-blocker-banner="1">
        ${task.deadProducer
          ? `<div>⚠ 上游生产者已终止（Dead Producer）${task.recoveryOwner ? ` · 恢复负责人：${esc(formatOwnerLabel(task.recoveryOwner))}` : ''}</div>`
          : ''}
        ${task.waitingReason ? `<div style="margin-top:2px;font-weight:400;">阻塞 / 等待原因：${esc(task.waitingReason)}</div>` : ''}
      </div>`
    : '';

  const scopeChipsHtml = Array.isArray(task.writeScope) && task.writeScope.length > 0
    ? `<div class="pc-scope-chips">${task.writeScope.map((p) => `<span class="pc-scope-chip">${esc(p)}</span>`).join('')}</div>`
    : '<span class="muted" style="font-size:12px;">未限定专属写域（共享或只读）</span>';

  const canSwitchModel = !opts.readOnly && canSwitchTaskModel(task);
  const poolList = Array.isArray(state.providerPool) ? state.providerPool : [];
  const rawProvidersList = Array.isArray(opts.providers)
    ? opts.providers
    : (Array.isArray(state.providers) ? state.providers : []);
  const modelsForDrawerProvider = (pid) => {
    const out = [];
    const push = (m) => {
      const clean = String(m || '').trim();
      if (clean && !out.includes(clean)) out.push(clean);
    };
    const poolEntry = poolList.find((p) => p && p.id === pid);
    if (poolEntry) {
      if (Array.isArray(poolEntry.models)) for (const m of poolEntry.models) push(m);
      if (poolEntry.model) push(poolEntry.model);
    }
    const provEntry = rawProvidersList.find((p) => p && p.id === pid);
    if (provEntry) {
      if (Array.isArray(provEntry.models)) for (const m of provEntry.models) push(m);
      if (provEntry.model) push(provEntry.model);
    }
    return out;
  };
  const providersList = rawProvidersList.map((p) => ({
    ...p,
    models: modelsForDrawerProvider(p.id),
  }));
  const activeDrawerProvId = task.providerId || state.defaultProvider || '';
  const activeDrawerModels = modelsForDrawerProvider(activeDrawerProvId);
  const currentDrawerModel = String(task.modelOverride || '').trim();
  const drawerModelOptsHtml = [
    '<option value="">默认模型</option>',
    ...activeDrawerModels.map((m) => `<option value="${esc(m)}"${currentDrawerModel === m ? ' selected' : ''}>${esc(m)}</option>`),
    ...(currentDrawerModel && !activeDrawerModels.includes(currentDrawerModel)
      ? [`<option value="${esc(currentDrawerModel)}" selected>${esc(currentDrawerModel)} (自定义)</option>`]
      : []),
  ].join('');
  const modelSwitchHtml = canSwitchModel
    ? `<section class="pc-drawer-section drawer-model-switch" data-drawer-section="model-switch">
        <div class="pc-drawer-section-title">热切换模型 / Provider（保留完整上下文）</div>
        <form data-drawer-model-form="1" data-drawer-task-id="${esc(task.taskId)}">
          <div class="drawer-model-switch-grid">
            <label style="display:flex;flex-direction:column;gap:3px;font-size:11.5px;">
              <span class="muted">目标 Provider</span>
              <select name="providerId" class="pc-pill-btn">
                <option value="">保持当前 (${esc(task.providerId || 'default')})</option>
                ${providersList.map((p) => `<option value="${esc(p.id)}"${task.providerId === p.id ? ' selected' : ''}>${esc(p.label || p.name || p.id)}</option>`).join('')}
              </select>
            </label>
            <label style="display:flex;flex-direction:column;gap:3px;font-size:11.5px;">
              <span class="muted">选择模型 (Model)</span>
              <select name="model" class="pc-pill-btn">${drawerModelOptsHtml}</select>
            </label>
            <label style="display:flex;flex-direction:column;gap:3px;font-size:11.5px;">
              <span class="muted">切换原因</span>
              <input type="text" name="reason" placeholder="可选：限流/能力调整" />
            </label>
          </div>
          <div class="drawer-model-switch-actions">
            <label style="display:inline-flex;align-items:center;gap:5px;font-size:11.5px;cursor:pointer;">
              <input type="checkbox" name="resume" />
              <span>切换后立即唤醒继续执行</span>
            </label>
            <button type="submit" class="subtle-btn">应用切换</button>
          </div>
          <div data-drawer-model-msg="1" style="display:none;font-size:11.5px;margin-top:6px;"></div>
        </form>
      </section>`
    : (!opts.readOnly && getTaskOpDisabledReason(task, 'switch_model')
      ? `<section class="pc-drawer-section drawer-model-switch-disabled" data-drawer-model-disabled="1"><div class="muted" style="font-size:11.5px;">模型切换暂不可用：${esc(getTaskOpDisabledReason(task, 'switch_model'))}</div></section>`
      : '');

  const telemetry = extractTaskTelemetry(task);
  const telemetrySectionHtml = `
    <section class="pc-drawer-section" data-drawer-section="telemetry">
      <div class="pc-drawer-section-title">执行与 Token 统计</div>
      <div class="pc-kv-grid">
        <div><div class="muted" style="font-size:11px;">执行耗时</div><div><strong>${esc(telemetry.durationText || '—')}</strong>${telemetry.totalLatencyMs > 0 ? ` <span class="muted" style="font-size:10.5px;">(模型 ${esc(formatExecDuration(telemetry.totalLatencyMs))})</span>` : ''}</div></div>
        <div><div class="muted" style="font-size:11px;">调用次数</div><div><strong>${esc(formatExactCount(telemetry.modelCalls))}</strong> 次模型${telemetry.toolCalls > 0 ? ` / ${esc(formatExactCount(telemetry.toolCalls))} 次工具` : ''}</div></div>
        <div><div class="muted" style="font-size:11px;">模型 / Provider</div><div><code>${esc(telemetry.modelLabel || '—')}</code></div></div>
        <div><div class="muted" style="font-size:11px;">输入 Token</div><div><strong>${esc(formatExactCount(telemetry.inputTokens))}</strong></div></div>
        <div><div class="muted" style="font-size:11px;">输出 Token</div><div><strong>${esc(formatExactCount(telemetry.outputTokens))}</strong></div></div>
        <div><div class="muted" style="font-size:11px;">缓存命中率</div><div><strong style="color:${telemetry.cacheHitRatePct !== null && telemetry.cacheHitRatePct >= 50 ? '#86efac' : (telemetry.cacheHitRatePct !== null ? '#fbbf24' : 'inherit')};">${esc(telemetry.cacheHitRateText || '—')}</strong>${telemetry.cachedInputTokens > 0 ? ` <span class="muted" style="font-size:10.5px;">(${esc(formatExactCount(telemetry.cachedInputTokens))})</span>` : ''}</div></div>
      </div>
    </section>`;

  const summarySectionHtml = `
    ${telemetrySectionHtml}
    <section class="pc-drawer-section" data-drawer-section="summary">
      <div class="pc-drawer-section-title">责任与归属</div>
      <div class="pc-kv-grid">
        <div><div class="muted" style="font-size:11px;">负责人 (Owner)</div><div><strong>${esc(ownerLabel)}</strong></div></div>
        <div><div class="muted" style="font-size:11px;">派发人 (Issuer)</div><div>${esc(issuerLabel)}</div></div>
        <div><div class="muted" style="font-size:11px;">角色定位</div><div>${roleChipHtml}</div></div>
        <div><div class="muted" style="font-size:11px;">最近更新</div><div>${esc(formatTimelineTime(task.updatedAt || task.createdAt) || '—')}</div></div>
      </div>
      <div style="margin-top:6px;">
        <div class="muted" style="font-size:11px;margin-bottom:4px;">工作范围 (Write Scope)</div>
        ${scopeChipsHtml}
      </div>
    </section>
    ${modelSwitchHtml}
    <section class="pc-drawer-section" data-drawer-section="requirements">
      <div class="pc-drawer-section-title">需求与任务说明</div>
      <div class="md-body" style="font-size:12.5px;">${task.directive ? renderMarkdown(task.directive) : `<p class="muted">${esc(task.title)}</p>`}</div>
    </section>
    <section class="pc-drawer-section" data-drawer-section="progress">
      <div class="pc-drawer-section-title">当前进展</div>
      <div style="font-size:12.5px;line-height:1.5;">${esc(task.currentProgress || '暂无进展更新')}</div>
      ${renderPlanChecklistHtml(task.planSteps, isTaskLive(task), task.status)}
    </section>`;

  const depsSectionHtml = `
    <section class="pc-drawer-section" data-drawer-section="dependencies">
      <div class="pc-drawer-section-title">上游依赖 (${task.dependsOn?.length || 0})</div>
      ${renderDependencyChips(task.dependsOn, 'upstream', center, fallbackPool, taskEdges)}
      <div class="pc-drawer-section-title" style="margin-top:10px;">下游任务 (${task.dependents?.length || 0})</div>
      ${renderDependencyChips(task.dependents, 'downstream', center, fallbackPool, taskEdges)}
    </section>`;

  const fullDeliverableContent = (typeof opts.deliverableContent === 'string' && opts.deliverableContent.length > 0)
    ? opts.deliverableContent
    : ((typeof task.deliverableContent === 'string' && task.deliverableContent.length > 0)
      ? task.deliverableContent
      : (typeof task.deliverableSummary === 'string' && task.deliverableSummary.length > 0 ? task.deliverableSummary : ''));
  const deliverableBodyHtml = opts.deliverableLoading
    ? '<div class="muted" style="font-size:12px;padding:8px 0;">正在加载完整交付物内容…</div>'
    : opts.deliverableError
      ? `<div class="task-error" style="font-size:12px;">读取交付物失败：${esc(opts.deliverableError)}</div>`
      : fullDeliverableContent
        ? `<div class="pc-deliverable-full md-body" data-drawer-deliverable-full="1">${renderMarkdown(fullDeliverableContent)}</div>`
        : '<div class="muted" style="font-size:12px;">暂未提交交付物或审查报告。</div>';

  const deliverableSectionHtml = `
    <section class="pc-drawer-section" data-drawer-section="deliverable">
      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
        <span class="pc-drawer-section-title">最新交付物</span>
        ${delivMeta ? `<span class="pc-status-badge ${esc(delivMeta.badgeCls)}">${esc(delivMeta.label)}</span>` : ''}
      </div>
      ${task.reportPath
        ? `<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:12px;">
            <span class="muted">报告路径：</span>
            <button type="button" class="subtle-btn" data-drawer-open-doc="${esc(task.reportPath)}" data-doc-cwd="${esc(task.technicalDetails?.workspaceCwd || task.workspaceCwd || opts.cwd || '')}">📄 ${esc(task.reportPath)}</button>
          </div>`
        : ''}
      ${deliverableBodyHtml}
    </section>`;

  const activities = Array.isArray(task.activityFeed) ? task.activityFeed : [];
  const activitySectionHtml = `
    <section class="pc-drawer-section" data-drawer-section="activity">
      <div class="pc-drawer-section-title">活动记录 (${activities.length})</div>
      ${activities.length > 0
        ? `<ul class="pc-activity-list">${activities.map((ev) => `
            <li class="pc-activity-item">
              <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
                <strong>${esc(formatActivityKindLabel(ev))}</strong>
                ${ev.ts ? `<span class="timeline-time-pill">${esc(formatTimelineTime(ev.ts))}</span>` : ''}
              </div>
              ${ev.summary ? `<div class="muted" style="margin-top:4px;font-size:12px;white-space:pre-wrap;">${esc(ev.summary)}</div>` : ''}
            </li>`).join('')}</ul>`
        : '<div class="muted" style="font-size:12px;">暂无可读活动记录。</div>'}
    </section>`;

  const tabBodyMap = {
    summary: `${summarySectionHtml}${depsSectionHtml}${deliverableSectionHtml}${activitySectionHtml}`,
    dependencies: `${depsSectionHtml}${summarySectionHtml}`,
    deliverable: `${deliverableSectionHtml}${summarySectionHtml}`,
    activity: `${activitySectionHtml}${summarySectionHtml}`,
  };

  const tabsHtml = `<div class="pc-drawer-tabs" role="tablist" aria-label="任务详情分区">${TASK_DRAWER_TABS.map((tab) => `
    <button type="button" role="tab" class="pc-pill-btn${activeTab === tab.id ? ' active' : ''}" data-drawer-tab="${esc(tab.id)}" aria-selected="${activeTab === tab.id ? 'true' : 'false'}">${esc(tab.label)}</button>
  `).join('')}</div>`;

  const navActionsHtml = opts.readOnly
    ? ''
    : `<div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
        ${opButtonsHtml}
        <button type="button" class="subtle-btn" data-drawer-open-session="${esc(task.taskId)}" data-agent-key="${esc(task.owner || task.agentKey || '')}">查看会话 →</button>
        ${task.taskId ? `<button type="button" class="subtle-btn" data-drawer-scope-board="${esc(task.taskId)}">聚焦目标看板</button>` : ''}
      </div>`;

  return `
    <div class="pc-task-detail-drawer" data-drawer-task-id="${esc(task.taskId)}" data-drawer-active-tab="${esc(activeTab)}">
      <div class="pc-drawer-header">
        <div style="display:flex;flex-direction:column;gap:6px;min-width:0;flex:1;">
          <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
            ${roleChipHtml}
            ${statusHtml}
          </div>
          <strong style="font-size:14.5px;line-height:1.35;word-break:break-word;">${esc(task.title)}</strong>
        </div>
        ${opts.showCloseButton !== false ? '<button type="button" class="subtle-btn" data-drawer-close="1" aria-label="关闭任务详情">✕</button>' : ''}
      </div>
      ${tabsHtml}
      <div class="pc-drawer-body">
        ${recoveryBannerHtml}
        ${navActionsHtml}
        ${tabBodyMap[activeTab] || tabBodyMap.summary}
        ${renderTechnicalDetailsHtml(task, openTech)}
      </div>
    </div>`;
}

/**
 * Mount Task Detail Drawer inside a host container (aligned with `#32` `pc-shell` contract).
 * `data`: `{ taskId, task, center, projectId, cwd, focusTab?, memberBusinessStatuses?, memberRuntimeStatuses? }`
 * `callbacks`: `{ openTaskDetail, openDoc, openAgentSession, openScopedBoard, openScopedGraph, refreshCenter, closeDrawer }`
 */
export function renderTaskDetailDrawer(container, data = {}, callbacks = {}) {
  if (!container) return;
  ensureProjectCenterViewStyles();

  const center = data?.center || null;
  const resolved = resolveTaskFromCenterOrPool(data?.taskId || data?.task?.taskId, center, data?.task || null, data?.allTasks || null);
  const activeTab = normalizeDrawerTab(data?.focusTab || data?.initialTab || container.dataset.drawerActiveTab || 'summary');
  const cwd = data?.cwd || resolved?.technicalDetails?.workspaceCwd || resolved?.workspaceCwd || '';

  const renderState = {
    task: resolved,
    center,
    activeTab,
    cwd,
    deliverableContent: typeof data?.deliverableContent === 'string' && data.deliverableContent.length > 0
      ? data.deliverableContent
      : (typeof resolved?.deliverableContent === 'string' ? resolved.deliverableContent : ''),
    deliverableLoading: false,
    deliverableError: '',
    loadedReportPath: '',
  };

  const paint = () => {
    container.dataset.drawerActiveTab = renderState.activeTab;
    container.innerHTML = renderTaskDetailDrawerHtml(renderState.task, {
      center: renderState.center,
      focusTab: renderState.activeTab,
      cwd: renderState.cwd,
      deliverableContent: renderState.deliverableContent,
      deliverableLoading: renderState.deliverableLoading,
      deliverableError: renderState.deliverableError,
      memberBusinessStatuses: data?.memberBusinessStatuses,
      memberRuntimeStatuses: data?.memberRuntimeStatuses,
      showCloseButton: typeof callbacks?.closeDrawer === 'function',
    });
  };

  const maybeLoadFullDeliverable = async () => {
    const task = renderState.task;
    const taskId = String(task?.taskId || '').trim();
    const reportPath = String(task?.reportPath || '').trim();
    if (reportPath && !renderState.deliverableContent && renderState.loadedReportPath !== reportPath && typeof apiClient?.readFile === 'function') {
      renderState.loadedReportPath = reportPath;
      renderState.deliverableLoading = true;
      renderState.deliverableError = '';
      paint();
      try {
        const res = await apiClient.readFile(reportPath, renderState.cwd);
        if (res?.aborted) return;
        renderState.deliverableLoading = false;
        if (res?.ok && typeof res.content === 'string') {
          renderState.deliverableContent = res.content;
        } else {
          renderState.deliverableError = res?.error || '无法读取交付物文件';
        }
        paint();
      } catch (err) {
        renderState.deliverableLoading = false;
        renderState.deliverableError = err?.message || '读取交付物失败';
        paint();
      }
      return;
    }
    const needsTaskHydration = Boolean(
      taskId
      && typeof apiClient?.getTask === 'function'
      && renderState.loadedTaskDeliverableId !== taskId
      && !renderState.deliverableContent
      && (hasBackendTruncatedSuffix(task?.deliverableSummary) || !extractFullTaskResultText(task)),
    );
    if (!needsTaskHydration) return;
    renderState.loadedTaskDeliverableId = taskId;
    renderState.deliverableLoading = true;
    renderState.deliverableError = '';
    paint();
    try {
      const detail = await apiClient.getTask(taskId);
      if (detail?.aborted) return;
      renderState.deliverableLoading = false;
      const fetchedTask = detail?.task || detail?.snapshot || null;
      if (fetchedTask?.taskId === taskId) {
        commitUiStateDelta(state, 'task_patch', { tasks: [fetchedTask] });
        const fullText = extractFullTaskResultText(fetchedTask);
        if (fullText) {
          renderState.deliverableContent = fullText;
          renderState.task = { ...renderState.task, deliverableContent: fullText, deliverableSummary: fullText };
        }
      } else {
        renderState.deliverableError = '无法读取完整任务交付物';
      }
      paint();
    } catch (err) {
      renderState.deliverableLoading = false;
      renderState.deliverableError = err?.message || '读取完整交付物失败';
      paint();
    }
  };

  container._haDrawerCtx = { renderState, callbacks, data, paint };
  if (container.dataset.haDrawerBound !== '1') {
    container.dataset.haDrawerBound = '1';
    bindActionTable(container, [
      ['[data-drawer-close]', (_el, ev) => {
        ev.preventDefault();
        container._haDrawerCtx?.callbacks?.closeDrawer?.();
      }],
      ['button[data-drawer-tab]', (el, ev) => {
        ev.preventDefault();
        const ctx = container._haDrawerCtx;
        if (!ctx) return;
        ctx.renderState.activeTab = normalizeDrawerTab(el.getAttribute('data-drawer-tab'));
        ctx.paint();
      }],
      ['[data-drawer-select-task]', (el, ev) => {
        ev.preventDefault();
        const ctx = container._haDrawerCtx;
        const nextId = el.getAttribute('data-drawer-select-task');
        if (!nextId || !ctx) return;
        const peerTask = resolveTaskFromCenterOrPool(nextId, ctx.renderState.center);
        if (typeof ctx.callbacks?.openTaskDetail === 'function') {
          ctx.callbacks.openTaskDetail(nextId, peerTask);
        } else {
          renderTaskDetailDrawer(container, { ...ctx.data, taskId: nextId, task: peerTask, focusTab: 'summary' }, ctx.callbacks);
        }
      }],
      ['[data-drawer-open-doc]', (el, ev) => {
        ev.preventDefault();
        const ctx = container._haDrawerCtx;
        const docPath = el.getAttribute('data-drawer-open-doc');
        const docCwd = el.getAttribute('data-doc-cwd') || ctx?.renderState?.cwd || '';
        if (docPath && typeof ctx?.callbacks?.openDoc === 'function') {
          ctx.callbacks.openDoc(docPath, docCwd);
        }
      }],
      ['[data-drawer-open-session]', (el, ev) => {
        ev.preventDefault();
        const ctx = container._haDrawerCtx;
        const tid = el.getAttribute('data-drawer-open-session');
        const aKey = el.getAttribute('data-agent-key') || '';
        closeTaskDetailDrawer();
        ctx?.callbacks?.openAgentSession?.(aKey, tid);
      }],
      ['[data-drawer-scope-board]', (el, ev) => {
        ev.preventDefault();
        const ctx = container._haDrawerCtx;
        const tid = el.getAttribute('data-drawer-scope-board');
        closeTaskDetailDrawer();
        if (tid) ctx?.callbacks?.openScopedBoard?.(tid);
      }],
      ['[data-drawer-op]', async (el, ev) => {
        ev.preventDefault();
        const ctx = container._haDrawerCtx;
        const op = el.getAttribute('data-drawer-op');
        const tid = el.getAttribute('data-drawer-task-id');
        if (!op || !tid || !isOpEnabled(ctx?.renderState?.task, op)) return;
        const fn = DRAWER_OP_API_HANDLERS[op];
        if (!fn) return;
        await withBusyButton(el, '处理中…', async () => {
          await fn(tid);
          await ctx?.callbacks?.refreshCenter?.();
        }, { restore: true });
      }],
    ]);

    container.addEventListener('change', (ev) => {
      const provSel = ev.target?.closest?.('[data-drawer-model-form="1"] select[name="providerId"]');
      if (!provSel) return;
      const form = provSel.closest('[data-drawer-model-form="1"]');
      const modelSel = form?.querySelector('select[name="model"]');
      if (!modelSel) return;
      const ctx = container._haDrawerCtx;
      const pid = String(provSel.value || '').trim() || ctx?.renderState?.task?.providerId || state.defaultProvider || '';
      const models = [];
      const push = (m) => {
        const clean = String(m || '').trim();
        if (clean && !models.includes(clean)) models.push(clean);
      };
      const poolList = Array.isArray(state.providerPool) ? state.providerPool : [];
      const provList = Array.isArray(state.providers) ? state.providers : [];
      const pe = poolList.find((p) => p && p.id === pid);
      if (pe) {
        if (Array.isArray(pe.models)) for (const m of pe.models) push(m);
        if (pe.model) push(pe.model);
      }
      const pr = provList.find((p) => p && p.id === pid);
      if (pr) {
        if (Array.isArray(pr.models)) for (const m of pr.models) push(m);
        if (pr.model) push(pr.model);
      }
      modelSel.innerHTML = [
        '<option value="">默认模型</option>',
        ...models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`),
      ].join('');
      modelSel.value = '';
    });

    container.addEventListener('submit', async (ev) => {
      const form = ev.target?.closest?.('[data-drawer-model-form="1"]');
      if (!form) return;
      ev.preventDefault();
      const ctx = container._haDrawerCtx;
      const tid = form.getAttribute('data-drawer-task-id');
      const msgEl = form.querySelector('[data-drawer-model-msg="1"]');
      const providerId = String(form.querySelector('select[name="providerId"]')?.value || '').trim();
      const model = String(form.querySelector('select[name="model"], input[name="model"]')?.value || '').trim();
      const reason = String(form.querySelector('input[name="reason"]')?.value || '').trim();
      const resume = Boolean(form.querySelector('input[name="resume"]')?.checked);
      if (!tid) return;
      if (!providerId && !model) {
        if (msgEl) {
          msgEl.textContent = '请至少选择目标 Provider 或填写模型覆盖名称';
          msgEl.style.color = '#fca5a5';
          msgEl.style.display = 'block';
        }
        return;
      }
      const btn = form.querySelector('button[type="submit"]');
      if (btn) btn.disabled = true;
      try {
        const res = await runUiEffect(
          'task.switch_model',
          { taskId: tid, providerId, model, reason, resume },
          { refreshAll: ctx?.callbacks?.refreshCenter },
        );
        if (res?.snapshot && ctx?.renderState) {
          ctx.renderState.task = { ...ctx.renderState.task, ...res.snapshot };
        }
        if (msgEl) {
          msgEl.textContent = `已切换至 ${res?.providerId || '当前 Provider'} / ${res?.modelOverride || '默认模型'}`;
          msgEl.style.color = '#86efac';
          msgEl.style.display = 'block';
        }
      } catch (err) {
        if (msgEl) {
          msgEl.textContent = `切换失败：${err?.message || String(err)}`;
          msgEl.style.color = '#fca5a5';
          msgEl.style.display = 'block';
        }
      } finally {
        if (btn) btn.disabled = false;
      }
    });
  }

  paint();
  void maybeLoadFullDeliverable();
}

const STANDALONE_DRAWER_HOST_ID = 'ha-standalone-task-detail-drawer';

export function closeTaskDetailDrawer() {
  if (typeof document === 'undefined') return;
  const host = document.getElementById(STANDALONE_DRAWER_HOST_ID);
  if (host) host.remove();
}

/**
 * Self-managed slide-over drawer overlay fallback when host shell does not supply `openTaskDetail`.
 */
export function openTaskDetailDrawer(taskOrId, opts = {}) {
  if (typeof document === 'undefined' || !document.body) return null;
  ensureProjectCenterViewStyles();
  closeTaskDetailDrawer();

  const taskId = typeof taskOrId === 'string' ? taskOrId : taskOrId?.taskId;
  const taskObj = typeof taskOrId === 'object' ? taskOrId : opts.task || null;

  const backdrop = document.createElement('div');
  backdrop.id = STANDALONE_DRAWER_HOST_ID;
  backdrop.className = 'pc-drawer-backdrop';
  backdrop.setAttribute('role', 'dialog');
  backdrop.setAttribute('aria-modal', 'true');

  const panel = document.createElement('div');
  panel.className = 'pc-drawer-panel';
  backdrop.appendChild(panel);
  document.body.appendChild(backdrop);

  const handleClose = () => {
    closeTaskDetailDrawer();
    opts.closeDrawer?.();
    opts.onClose?.();
  };

  backdrop.addEventListener('click', (ev) => {
    if (ev.target === backdrop) handleClose();
  });

  renderTaskDetailDrawer(
    panel,
    {
      taskId,
      task: taskObj,
      center: opts.center || null,
      projectId: opts.projectId || state.projId || '',
      cwd: opts.cwd || '',
      focusTab: opts.focusTab || opts.initialTab || 'summary',
      ...(typeof opts.deliverableContent === 'string' ? { deliverableContent: opts.deliverableContent } : {}),
      memberBusinessStatuses: opts.memberBusinessStatuses,
      memberRuntimeStatuses: opts.memberRuntimeStatuses,
    },
    {
      openTaskDetail: opts.openTaskDetail || ((nextId, nextTask) => openTaskDetailDrawer(nextTask || nextId, opts)),
      openDoc: opts.openDoc || opts.onOpenDoc,
      openAgentSession: opts.openAgentSession || opts.onEnterSession,
      openScopedBoard: opts.openScopedBoard,
      openScopedGraph: opts.openScopedGraph,
      refreshCenter: opts.refreshCenter,
      closeDrawer: handleClose,
    },
  );
  return backdrop;
}
