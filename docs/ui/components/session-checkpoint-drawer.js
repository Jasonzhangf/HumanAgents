/**
 * Components layer: Session Right-Side Vertical Checkpoint System
 * - Collapsed state: slim right-edge vertical tick-mark capsule (纵向刻度胶囊)
 * - Expanded state: right-side vertical timeline spine drawer (纵向时间轴三层渐进展开抽屉)
 *   with Layer 0 (single-line high-density row) -> Layer 1 (summary & backtrack actions) -> Layer 2 (full rendered Markdown/Table/Mermaid/HTML + Diff).
 */

import { apiClient } from '../api/client.js';
import { state, findCurrentSelection } from '../state/store.js';
import { isCeoRole, isProjectHubRole, isTechMasterRole } from '../operators/agent-identity.js';
import { esc } from '../operators/task-tree.js';
import { formatTimelineTimestamp } from '../operators/op-table.js';
import { projectCheckpoint3Layers, renderMarkdown } from '../operators/checkpoint-view.js';
import {
  belongsToTechMasterSession,
  isIsolatedTechMasterTask,
} from '../operators/ui-state-dag.js';

const MOBILE_OVERLAY_MAX_WIDTH = 639;

const CONTEXT_CACHE_TTL_MS = 15_000;

const CONTEXT_LAYER_PALETTE = [
  '#60a5fa', // 系统骨架提示词
  '#a78bfa', // 角色提示词与规则
  '#34d399', // 工具与能力清单
  '#fbbf24', // 已提交 Checkpoints
  '#fb7185', // 当前活动轮次
  '#94a3b8', // 兜底色
];

const drawerUiState = {
  openBySessionKey: new Map(),
  wide: false,
  sortOrder: 'asc', // 'asc' | 'desc'
  searchQuery: '',
  showRollbacks: false,
  activeIdBySession: new Map(),
  layerByNodeId: new Map(), // 0 | 1 | 2
  hydratedDetailByRef: new Map(), // `${taskId}::${detailRef}` -> { loading, detailMd, stepsCount, error }
  ctxBySessionKey: new Map(), // scopeKey -> { loading, fetchedAt, data, error }
  selectedCtxLayerKey: '', // '' | layer order key
  ctxExpanded: true,
  lastRenderedSignature: '',
};

export function isNarrowCheckpointOverlayViewport() {
  return typeof window !== 'undefined' && window.innerWidth <= MOBILE_OVERLAY_MAX_WIDTH;
}

function resolveSessionScopeKey(agent, selectedTaskId = '') {
  return `${agent?.key || 'none'}::${selectedTaskId || 'main'}`;
}

export function isSessionCheckpointDrawerOpen() {
  const { agent } = findCurrentSelection();
  const key = resolveSessionScopeKey(agent, state.selectedTaskId || '');
  if (drawerUiState.openBySessionKey.has(key)) {
    return Boolean(drawerUiState.openBySessionKey.get(key));
  }
  return false;
}

export function setSessionCheckpointDrawerOpen(nextOpen, { rerender = true } = {}) {
  const { agent, proj } = findCurrentSelection();
  const key = resolveSessionScopeKey(agent, state.selectedTaskId || '');
  drawerUiState.openBySessionKey.set(key, Boolean(nextOpen));
  if (rerender) {
    syncSessionCheckpointDrawer({ agent, proj, force: true });
  }
}

export function toggleSessionCheckpointDrawer() {
  setSessionCheckpointDrawerOpen(!isSessionCheckpointDrawerOpen());
}

function collectScopedTasks({ agent, proj, tasks = [], allTasks = [], selectedTaskId = '' }) {
  const poolMap = new Map();
  for (const t of [...(tasks || []), ...(allTasks || [])]) {
    if (t?.taskId && !poolMap.has(t.taskId)) poolMap.set(t.taskId, t);
  }
  const all = Array.from(poolMap.values());
  if (selectedTaskId) {
    const rootIds = new Set([selectedTaskId]);
    let added = true;
    while (added) {
      added = false;
      for (const t of all) {
        if (t.parentTaskId && rootIds.has(t.parentTaskId) && !rootIds.has(t.taskId)) {
          rootIds.add(t.taskId);
          added = true;
        }
      }
    }
    return all.filter((t) => rootIds.has(t.taskId));
  }
  const agentKey = String(agent?.key || '').trim();
  const projId = String(proj?.id || '').trim();
  const isTechMaster = isTechMasterRole(agent);
  const isExplicitOrCeo = isProjectHubRole(agent) || isCeoRole(agent);
  return all.filter((t) => {
    if (isTechMaster) {
      return belongsToTechMasterSession(t, agentKey, poolMap);
    }
    if (agentKey && (t.agentKey === agentKey || t.proxyAgent === agentKey || t.creatorId === agentKey)) {
      return true;
    }
    if (
      isExplicitOrCeo
      && projId
      && projId !== 'global'
      && t.projectId === projId
      && !isIsolatedTechMasterTask(t, poolMap)
    ) {
      return true;
    }
    return false;
  });
}

function findLinkedUserSeqForTimestamp(messages, targetMs, taskId) {
  if (!Array.isArray(messages) || messages.length === 0) return null;
  if (taskId) {
    const direct = messages.find((m) => m?.data?.taskId === taskId && typeof m?.seq === 'number');
    if (direct) return direct.seq;
  }
  if (!Number.isFinite(targetMs) || targetMs <= 0) return null;
  let bestUserSeq = null;
  let bestUserTs = -Infinity;
  for (const m of messages) {
    if (typeof m?.seq !== 'number') continue;
    const role = m?.data?.role || '';
    const ms = Date.parse(m?.ts || '') || 0;
    if (role === 'user' && ms > 0 && ms <= targetMs + 2000 && ms >= bestUserTs) {
      bestUserTs = ms;
      bestUserSeq = m.seq;
    }
  }
  return bestUserSeq;
}

/**
 * Pure projection operator: builds chronological Session Checkpoint nodes for the vertical capsule & timeline spine.
 */
export function projectSessionCheckpointSpine({
  agent = null,
  proj = null,
  tasks = [],
  allTasks = [],
  messages = [],
  selectedTaskId = '',
} = {}) {
  const scopedTasks = collectScopedTasks({ agent, proj, tasks, allTasks, selectedTaskId });
  const rawItems = [];
  const seenKeys = new Set();

  for (const task of scopedTasks) {
    const list = Array.isArray(task.checkpoints) ? [...task.checkpoints] : [];
    if (task.checkpoint && typeof task.checkpoint === 'object') {
      const snapId = task.checkpoint.checkpointId || '';
      const alreadyInList = snapId
        ? list.some((x) => x?.checkpointId === snapId)
        : list.length > 0;
      if (!alreadyInList && (task.checkpoint.title || task.checkpoint.summary || task.checkpoint.detail || task.checkpoint.compressed)) {
        list.push(task.checkpoint);
      }
    }
    list.forEach((ckpt, idx) => {
      if (!ckpt) return;
      const cid = String(ckpt.checkpointId || `${task.taskId}:ckpt:${idx}`);
      const dedupKey = `${task.taskId}::${cid}`;
      if (seenKeys.has(dedupKey)) return;
      seenKeys.add(dedupKey);

      const createdIso = ckpt.createdAt || task.updatedAt || task.createdAt || '';
      const sortMs = Date.parse(createdIso) || 0;
      const layers = projectCheckpoint3Layers(ckpt);
      const editedFiles = Array.isArray(ckpt.editedFiles)
        ? ckpt.editedFiles
        : (idx === list.length - 1 && Array.isArray(task.editedFiles) ? task.editedFiles : []);
      let addedLines = 0;
      let removedLines = 0;
      for (const f of editedFiles) {
        addedLines += Number(f?.added || 0);
        removedLines += Number(f?.removed || 0);
      }
      const isRollback = Boolean(
        ckpt.rolledBack
        || ckpt.kind === 'rollback'
        || /^(?:回退|打回|撤销|rollback|revert)\b/i.test(layers.titleRaw),
      );
      const isLastOfTask = idx === list.length - 1;
      const isMilestone = !isRollback && Boolean(
        ckpt.isMilestone
        || (isLastOfTask && (task.status === 'succeeded' || !task.parentTaskId))
        || ckpt.reviewReceipt
        || editedFiles.length > 0,
      );
      const linkedSeq = findLinkedUserSeqForTimestamp(messages, sortMs, task.taskId);
      const shortTime = formatTimelineTimestamp(createdIso, 'smartToday') || layers.tsLabel || '';
      rawItems.push({
        nodeId: dedupKey,
        checkpointId: cid,
        taskId: task.taskId,
        taskTitle: String(task.title || task.taskId || ''),
        taskStatus: String(task.status || ''),
        taskRole: String(task.subagentRole || (task.parentTaskId ? 'worker' : 'lead')),
        createdIso,
        sortMs,
        orderIdx: idx,
        shortTime,
        isRollback,
        isMilestone,
        editedFiles,
        addedLines,
        removedLines,
        detailRef: ckpt.detailRef || '',
        reviewReceipt: ckpt.reviewReceipt || null,
        linkedSeq,
        ...layers,
      });
    });
  }

  rawItems.sort((a, b) => (a.sortMs - b.sortMs) || (a.orderIdx - b.orderIdx));

  let activeSeq = 0;
  let rollbackCount = 0;
  const nodes = rawItems.map((item) => {
    if (item.isRollback) {
      rollbackCount += 1;
      return {
        ...item,
        seqNumber: null,
        badgeLabel: `R${rollbackCount}`,
      };
    }
    activeSeq += 1;
    return {
      ...item,
      seqNumber: activeSeq,
      badgeLabel: String(activeSeq),
    };
  });

  return {
    nodes,
    activeCount: activeSeq,
    rollbackCount,
    totalCount: nodes.length,
  };
}

function resolveFilteredAndOrderedNodes(projection, { showRollbacks, searchQuery, sortOrder }) {
  const q = String(searchQuery || '').trim().toLowerCase();
  const base = projection.nodes.filter((n) => {
    if (!showRollbacks && n.isRollback) return false;
    if (!q) return true;
    const hay = [
      n.badgeLabel,
      n.titleRaw,
      n.summaryText,
      n.purposeText,
      n.processBrief,
      n.taskTitle,
      ...n.editedFiles.map((f) => f?.path || ''),
    ].join(' ').toLowerCase();
    return hay.includes(q);
  });
  return sortOrder === 'desc' ? [...base].reverse() : base;
}

function renderVerticalTickCapsuleHtml(tickNodes, activeNodeId, { inner = false } = {}) {
  if (tickNodes.length === 0) {
    return `<div class="ha-ckpt-tick-capsule${inner ? ' is-inner' : ''} is-empty" title="当前会话暂无 Checkpoint">
      <span class="ha-ckpt-tick-empty-dot"></span>
    </div>`;
  }
  const ticksHtml = tickNodes.map((n) => {
    const isActive = n.nodeId === activeNodeId;
    const cls = [
      'ha-ckpt-tick-btn',
      isActive ? 'is-active' : '',
      n.isRollback ? 'is-rollback' : (n.isMilestone ? 'is-milestone' : 'is-regular'),
    ].filter(Boolean).join(' ');
    const tip = `#${n.badgeLabel} ${n.title50}${n.shortTime ? ` · ${n.shortTime}` : ''}`;
    return `<button type="button" class="${cls}" data-ha-ckpt-tick="${esc(n.nodeId)}" data-tip="${esc(tip)}" aria-label="${esc(tip)}"><span class="ha-ckpt-tick-bar"></span></button>`;
  }).join('');
  return `<div class="ha-ckpt-tick-scroll${inner ? ' is-inner' : ''}">
    <div class="ha-ckpt-tick-capsule${inner ? ' is-inner' : ''}" role="navigation" aria-label="Checkpoint 纵向刻度导航">
      ${ticksHtml}
    </div>
  </div>`;
}

function renderEditedFilesMiniHtml(node) {
  if (!Array.isArray(node.editedFiles) || node.editedFiles.length === 0) return '';
  const payload = encodeURIComponent(JSON.stringify(node.editedFiles));
  const rows = node.editedFiles.slice(0, 8).map((f) => {
    const p = String(f?.path || '');
    const add = Number(f?.added || 0);
    const del = Number(f?.removed || 0);
    return `<button type="button" class="ha-ckpt-file-row" data-ha-ckpt-open-changes="1" data-ha-ckpt-file-path="${esc(p)}">
      <span class="ha-ckpt-file-path" title="${esc(p)}">${esc(p)}</span>
      <span class="ha-ckpt-file-stat">
        ${add > 0 ? `<span class="diff-stat-add">+${add}</span>` : ''}
        ${del > 0 ? `<span class="diff-stat-del">-${del}</span>` : ''}
      </span>
    </button>`;
  }).join('');
  const more = node.editedFiles.length > 8
    ? `<div class="muted" style="font-size:11px;padding:2px 6px;">其余 ${node.editedFiles.length - 8} 个文件点击进入全屏对比查看</div>`
    : '';
  return `<div class="ha-ckpt-files-box" data-ha-ckpt-files-payload="${esc(payload)}">
    <div class="ha-ckpt-files-head">
      <span>变更文件 (${node.editedFiles.length})</span>
      <button type="button" class="subtle-btn" data-ha-ckpt-open-changes="1">全屏变更对比</button>
    </div>
    <div class="ha-ckpt-files-list">${rows}${more}</div>
  </div>`;
}

function renderTimelineNodeHtml(node, { isActive, layer, hydratedEntry }) {
  const effectiveLayer = layer || 0;
  const statHtml = (node.addedLines > 0 || node.removedLines > 0)
    ? `<span class="ha-ckpt-row-diff">${node.addedLines > 0 ? `<span class="diff-stat-add">+${node.addedLines}</span>` : ''}${node.removedLines > 0 ? `<span class="diff-stat-del">-${node.removedLines}</span>` : ''}</span>`
    : '';
  const stateCls = [
    'ha-ckpt-spine-item',
    `is-layer-${effectiveLayer}`,
    isActive ? 'is-active' : '',
    node.isRollback ? 'is-rollback' : (node.isMilestone ? 'is-milestone' : ''),
  ].filter(Boolean).join(' ');

  if (effectiveLayer === 0) {
    return `<article class="${stateCls}" data-ha-ckpt-node="${esc(node.nodeId)}">
      <div class="ha-ckpt-spine-rail">
        <button type="button" class="ha-ckpt-badge" data-ha-ckpt-cycle="${esc(node.nodeId)}" title="点击展开概要（再点击看完整详情）">${esc(node.badgeLabel)}</button>
        <span class="ha-ckpt-spine-line" aria-hidden="true"></span>
      </div>
      <button type="button" class="ha-ckpt-row-compact" data-ha-ckpt-cycle="${esc(node.nodeId)}" title="点击查看 #${esc(node.badgeLabel)} 概要，再点击查看完整详情">
        <span class="ha-ckpt-row-title">${esc(node.title50)}</span>
        <span class="ha-ckpt-row-right">
          ${statHtml}
          ${node.shortTime ? `<span class="ha-ckpt-row-time">${esc(node.shortTime)}</span>` : ''}
        </span>
      </button>
    </article>`;
  }

  const kvRows = [];
  if (node.purposeText && node.purposeText !== node.titleRaw) {
    kvRows.push(`<div class="ha-ckpt-kv"><span class="ha-ckpt-kv-k">目标</span><span class="ha-ckpt-kv-v">${esc(node.purposeText)}</span></div>`);
  }
  if (node.processBrief) {
    kvRows.push(`<div class="ha-ckpt-kv"><span class="ha-ckpt-kv-k">过程</span><span class="ha-ckpt-kv-v">${esc(node.processBrief)}</span></div>`);
  }
  const summaryLead = node.summaryText || node.detailBase || '该节点已完成阶段快照记录。';
  const metaParts = [
    node.shortTime,
    node.linkedSeq ? `关联对话 #${node.linkedSeq}` : '',
    node.editedFiles.length > 0 ? `${node.editedFiles.length} 文件` : '',
  ].filter(Boolean);

  let layer2Html = '';
  if (effectiveLayer >= 2) {
    const receipt = node.reviewReceipt;
    const receiptHtml = receipt
      ? `<div class="ha-ckpt-receipt-pill">审查回执：<strong>${esc(receipt.verdict || 'passed')}</strong>${receipt.reportPath ? ` · ${renderMarkdown(`\`${receipt.reportPath}\``)}` : ''}</div>`
      : '';
    const detailText = hydratedEntry?.detailMd || node.detailFullMd || summaryLead;
    const hydrateNotice = hydratedEntry?.loading
      ? '<div class="muted" style="font-size:11.5px;margin-top:6px;">正在拉取完整步骤流水…</div>'
      : (hydratedEntry?.error ? `<div class="task-error" style="font-size:11.5px;margin-top:6px;">${esc(hydratedEntry.error)}</div>` : '');
    layer2Html = `<div class="ha-ckpt-layer2-box">
      <div class="ha-ckpt-layer2-head">
        <span>完整详情</span>
        ${hydratedEntry?.stepsCount ? `<span class="muted">${hydratedEntry.stepsCount} 条步骤记录</span>` : ''}
      </div>
      ${receiptHtml}
      <div class="ha-ckpt-layer2-md md-body">${renderMarkdown(detailText)}</div>
      ${hydrateNotice}
      ${renderEditedFilesMiniHtml(node)}
    </div>`;
  }

  return `<article class="${stateCls}" data-ha-ckpt-node="${esc(node.nodeId)}">
    <div class="ha-ckpt-spine-rail">
      <button type="button" class="ha-ckpt-badge" data-ha-ckpt-cycle="${esc(node.nodeId)}" title="${effectiveLayer === 1 ? '再次点击展开完整详情' : '点击收起回单行纵览'}">${esc(node.badgeLabel)}</button>
      <span class="ha-ckpt-spine-line" aria-hidden="true"></span>
    </div>
    <div class="ha-ckpt-card">
      <button type="button" class="ha-ckpt-card-head" data-ha-ckpt-cycle="${esc(node.nodeId)}" title="${effectiveLayer === 1 ? '再次点击展开完整详情' : '点击收起回单行纵览'}">
        <div class="ha-ckpt-card-title-row">
          <strong class="ha-ckpt-card-title">${esc(node.titleRaw)}</strong>
          <span class="ha-ckpt-card-tag">${node.isRollback ? '已回退' : (effectiveLayer >= 2 ? '完整详情' : '概要')}</span>
        </div>
        <div class="ha-ckpt-card-meta">
          <span>${esc(metaParts.join(' · '))}</span>
          ${statHtml}
        </div>
      </button>
      <div class="ha-ckpt-summary-box">
        <div class="ha-ckpt-summary-text">${esc(summaryLead)}</div>
        ${kvRows.length > 0 ? `<div class="ha-ckpt-kv-list">${kvRows.join('')}</div>` : ''}
      </div>
      ${layer2Html}
      <div class="ha-ckpt-actions">
        <button type="button" class="ha-ckpt-act-btn" data-ha-ckpt-locate="${esc(node.nodeId)}">定位对话</button>
        <button type="button" class="ha-ckpt-act-btn" data-ha-ckpt-rewind="${esc(node.nodeId)}">回溯分叉</button>
        ${effectiveLayer === 1
          ? `<button type="button" class="ha-ckpt-act-btn is-primary" data-ha-ckpt-set-layer="2" data-ha-ckpt-target="${esc(node.nodeId)}">完整详情</button>`
          : `<button type="button" class="ha-ckpt-act-btn" data-ha-ckpt-set-layer="0" data-ha-ckpt-target="${esc(node.nodeId)}">收起卡片</button>`}
      </div>
    </div>
  </article>`;
}

function formatCtxTokens(n) {
  const num = Number(n);
  if (!Number.isFinite(num) || num <= 0) return '0';
  if (num >= 1000) return `${(num / 1000).toFixed(num >= 10000 ? 0 : 1).replace(/\.0$/, '')}k`;
  return String(Math.round(num));
}

function formatCtxBytes(bytes) {
  const num = Number(bytes);
  if (!Number.isFinite(num) || num <= 0) return '0 B';
  if (num >= 1024 * 1024) return `${(num / (1024 * 1024)).toFixed(2)} MB`;
  if (num >= 1024) return `${(num / 1024).toFixed(num >= 10240 ? 0 : 1).replace(/\.0$/, '')} KB`;
  return `${Math.round(num)} B`;
}

function normalizeContextBreakdown(debugData) {
  if (!debugData || typeof debugData !== 'object') return null;
  const view = debugData.view || {};
  const budget = view.contextBudget || null;
  const staticSections = view.staticSections || {};
  const resp = debugData.activeRequest?.data?.response || null;
  const usage = (resp && typeof resp === 'object' && resp.usage) ? resp.usage : null;
  const cacheHitRate = (resp && typeof resp === 'object' && typeof resp.cacheHitRate === 'number')
    ? resp.cacheHitRate
    : null;

  const rawLayers = Array.isArray(debugData.taskLayers) ? debugData.taskLayers : [];
  const totalBytes = rawLayers.reduce((acc, item) => acc + Math.max(0, Number(item?.bytes) || 0), 0);
  const layers = rawLayers.map((item, idx) => {
    const bytes = Math.max(0, Number(item?.bytes) || 0);
    const pct = totalBytes > 0 ? Math.round((bytes / totalBytes) * 1000) / 10 : 0;
    const key = String(item?.order ?? idx + 1);
    const color = CONTEXT_LAYER_PALETTE[idx % CONTEXT_LAYER_PALETTE.length];
    return {
      key,
      order: item?.order ?? (idx + 1),
      layer: String(item?.layer || `部分 ${idx + 1}`),
      role: String(item?.role || ''),
      bytes,
      estTokens: Math.round(bytes / 4),
      pct,
      color,
      summary: String(item?.summary || ''),
      content: typeof item?.content === 'string' ? item.content : '',
    };
  });

  return {
    model: String(debugData.activeRequest?.data?.model || ''),
    budget,
    usage,
    cacheHitRate,
    totalBytes,
    layers,
    staticSections,
    totalRequests: Number(debugData.totalRequests) || 0,
  };
}

function renderContextLayerDetailHtml(layerItem, staticSections = {}) {
  if (!layerItem) return '';
  let extraHtml = '';
  if (layerItem.role === 'tools' && Array.isArray(staticSections.tools) && staticSections.tools.length > 0) {
    const rows = staticSections.tools.map((t) => {
      const desc = String(t?.description || '').trim();
      return `<div class="ha-ckpt-ctx-tool-row"><code>${esc(t?.name || '')}</code>${desc ? `<span class="muted">${esc(desc.slice(0, 120))}</span>` : ''}</div>`;
    }).join('');
    extraHtml = `<div class="ha-ckpt-ctx-tool-list">${rows}</div>`;
  } else if (layerItem.role === 'system') {
    const subParts = [];
    if (staticSections.agentsMd && typeof staticSections.agentsMd === 'object') {
      const items = Array.isArray(staticSections.agentsMd) ? staticSections.agentsMd : [staticSections.agentsMd];
      for (const it of items) {
        if (it?.path || it?.bytes) {
          subParts.push(`AGENTS: ${it.path || ''} (${formatCtxBytes(it.bytes || String(it.content || '').length)})`);
        }
      }
    }
    if (Array.isArray(staticSections.skills) && staticSections.skills.length > 0) {
      subParts.push(`Skills: ${staticSections.skills.length} 项`);
    }
    if (subParts.length > 0) {
      extraHtml = `<div class="ha-ckpt-ctx-submeta muted">${subParts.map((s) => esc(s)).join(' · ')}</div>`;
    }
  }
  const previewText = layerItem.content
    ? (layerItem.content.length > 4000 ? `${layerItem.content.slice(0, 4000)}\n…(已截断，共 ${layerItem.content.length} 字符)` : layerItem.content)
    : '';
  return `<div class="ha-ckpt-ctx-detail" data-ha-ckpt-ctx-detail="${esc(layerItem.key)}">
    <div class="ha-ckpt-ctx-detail-head">
      <div class="ha-ckpt-ctx-detail-title">
        <span class="ha-ckpt-ctx-dot" style="background:${esc(layerItem.color)};"></span>
        <strong>${esc(layerItem.layer)}</strong>
        <span class="muted">${esc(formatCtxBytes(layerItem.bytes))} · ~${esc(formatCtxTokens(layerItem.estTokens))} tok (${esc(layerItem.pct)}%)</span>
      </div>
      <button type="button" class="subtle-btn ha-ckpt-ctx-detail-close" data-ha-ckpt-ctx-select="" aria-label="收起详情">×</button>
    </div>
    ${layerItem.summary ? `<div class="ha-ckpt-ctx-detail-summary muted">${esc(layerItem.summary)}</div>` : ''}
    ${extraHtml}
    ${(layerItem.role !== 'tools' && previewText) ? `<pre class="ha-ckpt-ctx-detail-pre">${esc(previewText)}</pre>` : ''}
  </div>`;
}

function renderCheckpointContextPanelHtml(ctxEntry, { selectedLayerKey = '', expanded = true } = {}) {
  if (!ctxEntry || (ctxEntry.loading && !ctxEntry.data)) {
    return `<section class="ha-ckpt-ctx-panel" aria-label="上下文占用与缓存命中率">
      <div class="ha-ckpt-ctx-head">
        <span class="ha-ckpt-ctx-title">上下文占用</span>
        <span class="muted ha-ckpt-ctx-loading">加载中…</span>
      </div>
    </section>`;
  }
  if (ctxEntry.error && !ctxEntry.data) {
    return `<section class="ha-ckpt-ctx-panel" aria-label="上下文占用与缓存命中率">
      <div class="ha-ckpt-ctx-head">
        <span class="ha-ckpt-ctx-title">上下文占用</span>
        <button type="button" class="subtle-btn ha-ckpt-ctx-refresh" data-ha-ckpt-ctx-refresh="1" title="重试加载上下文占用">重试 ↻</button>
      </div>
      <div class="ha-ckpt-ctx-error muted">${esc(ctxEntry.error)}</div>
    </section>`;
  }
  const info = normalizeContextBreakdown(ctxEntry.data);
  if (!info) return '';

  const budget = info.budget;
  const usedPct = budget && Number.isFinite(Number(budget.usedPercent)) ? Math.min(100, Math.max(0, Number(budget.usedPercent))) : null;
  const usageLabel = budget
    ? `${formatCtxTokens(budget.usedTokens)} / ${formatCtxTokens(budget.windowTokens)}${usedPct !== null ? ` (${usedPct}%)` : ''}${budget.isEstimated ? '·估' : ''}`
    : formatCtxBytes(info.totalBytes);

  const hit = info.cacheHitRate;
  const hitClass = hit === null ? 'is-none' : (hit >= 50 ? 'is-high' : (hit >= 20 ? 'is-mid' : 'is-low'));
  const hitLabel = hit !== null ? `缓存 ${hit.toFixed(1).replace(/\.0$/, '')}%` : '缓存 —';

  const ioText = info.usage
    ? `入 ${formatCtxTokens(info.usage.inputTokens)} / 出 ${formatCtxTokens(info.usage.outputTokens)}${info.usage.cachedTokens ? ` · 命中 ${formatCtxTokens(info.usage.cachedTokens)}` : ''}`
    : '';

  const barSegmentsHtml = info.layers.length > 0
    ? info.layers.map((l) => {
        const widthPct = Math.max(l.bytes > 0 ? 2 : 0, l.pct);
        return `<span class="ha-ckpt-ctx-seg" style="width:${widthPct}%;background:${esc(l.color)};" title="${esc(`${l.layer}: ${formatCtxBytes(l.bytes)} (${l.pct}%)`)}"></span>`;
      }).join('')
    : (usedPct !== null ? `<span class="ha-ckpt-ctx-seg" style="width:${usedPct}%;background:#60a5fa;"></span>` : '');

  const chipsHtml = expanded && info.layers.length > 0
    ? `<div class="ha-ckpt-ctx-chips">${info.layers.map((l) => {
        const isSel = selectedLayerKey && selectedLayerKey === l.key;
        return `<button type="button" class="ha-ckpt-ctx-chip${isSel ? ' is-selected' : ''}" data-ha-ckpt-ctx-select="${esc(l.key)}" title="点击查看 ${esc(l.layer)} 详情">
          <span class="ha-ckpt-ctx-dot" style="background:${esc(l.color)};"></span>
          <span class="ha-ckpt-ctx-chip-name">${esc(l.layer)}</span>
          <span class="ha-ckpt-ctx-chip-val">${esc(formatCtxBytes(l.bytes))} · ${esc(l.pct)}%</span>
        </button>`;
      }).join('')}</div>`
    : '';

  const selectedLayer = expanded && selectedLayerKey
    ? info.layers.find((l) => l.key === selectedLayerKey) || null
    : null;
  const detailHtml = selectedLayer
    ? renderContextLayerDetailHtml(selectedLayer, info.staticSections)
    : '';

  return `<section class="ha-ckpt-ctx-panel" aria-label="上下文占用与缓存命中率">
    <div class="ha-ckpt-ctx-head">
      <button type="button" class="ha-ckpt-ctx-toggle" data-ha-ckpt-ctx-toggle="1" title="展开/收起上下文分段详情">
        <span class="ha-ckpt-ctx-title">上下文</span>
        <span class="ha-ckpt-ctx-usage">${esc(usageLabel)}</span>
      </button>
      <div class="ha-ckpt-ctx-head-right">
        <span class="ha-ckpt-ctx-hit ${hitClass}">${esc(hitLabel)}</span>
        <button type="button" class="subtle-btn ha-ckpt-ctx-refresh" data-ha-ckpt-ctx-refresh="1" title="刷新上下文占用"${ctxEntry.loading ? ' disabled' : ''}>↻</button>
      </div>
    </div>
    ${barSegmentsHtml ? `<div class="ha-ckpt-ctx-bar" role="presentation">${barSegmentsHtml}</div>` : ''}
    ${ioText ? `<div class="ha-ckpt-ctx-io muted">${esc(ioText)}${info.model ? ` · ${esc(info.model)}` : ''}</div>` : ''}
    ${chipsHtml}
    ${detailHtml}
  </section>`;
}

export function renderSessionCheckpointShellHtml(projection, uiOpts = {}) {
  const {
    open = false,
    wide = false,
    sortOrder = 'asc',
    searchQuery = '',
    showRollbacks = false,
    activeNodeId = '',
    layerByNodeId = new Map(),
    hydratedDetailByRef = new Map(),
    ctxEntry = null,
    selectedCtxLayerKey = '',
    ctxExpanded = true,
  } = uiOpts;

  const tickPool = projection.nodes.filter((n) => showRollbacks || !n.isRollback);
  const visibleNodes = resolveFilteredAndOrderedNodes(projection, { showRollbacks, searchQuery, sortOrder });
  const resolvedActiveId = (activeNodeId && tickPool.some((n) => n.nodeId === activeNodeId))
    ? activeNodeId
    : (tickPool[tickPool.length - 1]?.nodeId || '');
  const activeIdx = tickPool.findIndex((n) => n.nodeId === resolvedActiveId);
  const activeNode = activeIdx >= 0 ? tickPool[activeIdx] : null;
  const posLabel = tickPool.length > 0
    ? `${activeNode?.badgeLabel || (activeIdx + 1)}/${projection.activeCount || tickPool.length}`
    : '0';

  if (!open) {
    return `<div class="ha-ckpt-collapsed-rail" aria-label="Session Checkpoints 右侧纵向刻度条">
      <button type="button" class="ha-ckpt-rail-trigger" data-ha-ckpt-open="1" title="展开右侧纵向 Checkpoints 抽屉（共 ${projection.activeCount} 个节点）">
        <span class="ha-ckpt-rail-ico" aria-hidden="true">◂</span>
        <span class="ha-ckpt-rail-cnt">${projection.activeCount}</span>
      </button>
      ${renderVerticalTickCapsuleHtml(tickPool, resolvedActiveId, { inner: false })}
    </div>`;
  }

  const prevId = activeIdx > 0 ? tickPool[activeIdx - 1].nodeId : '';
  const nextId = (activeIdx >= 0 && activeIdx < tickPool.length - 1) ? tickPool[activeIdx + 1].nodeId : '';
  const listHtml = visibleNodes.length > 0
    ? visibleNodes.map((n) => {
        const refKey = n.detailRef ? `${n.taskId}::${n.detailRef}` : '';
        return renderTimelineNodeHtml(n, {
          isActive: n.nodeId === resolvedActiveId,
          layer: layerByNodeId.get(n.nodeId) ?? (n.nodeId === resolvedActiveId ? 1 : 0),
          hydratedEntry: refKey ? hydratedDetailByRef.get(refKey) : null,
        });
      }).join('')
    : `<div class="ha-ckpt-empty-state muted">${projection.totalCount === 0 ? '当前会话尚无 Checkpoint 记录；交互或后台任务推进后将在此处纵向串联进度刻度。' : '没有匹配当前筛选条件的 Checkpoint。'}</div>`;

  return `<div class="ha-ckpt-drawer${wide ? ' is-wide' : ''}">
    <header class="ha-ckpt-drawer-head">
      <div class="ha-ckpt-head-left">
        <strong class="ha-ckpt-head-title">Checkpoints</strong>
        <span class="ha-ckpt-head-pill">#${esc(posLabel)}</span>
      </div>
      <div class="ha-ckpt-head-actions">
        <button type="button" class="subtle-btn ha-ckpt-wide-btn" data-ha-ckpt-wide="1">${wide ? '标准宽' : '加宽'}</button>
        <button type="button" class="subtle-btn" data-ha-ckpt-collapse-all="1">全收起</button>
        <button type="button" class="subtle-btn" data-ha-ckpt-close="1">收起 ▸</button>
      </div>
    </header>
    ${renderCheckpointContextPanelHtml(ctxEntry, { selectedLayerKey: selectedCtxLayerKey, expanded: ctxExpanded })}
    <div class="ha-ckpt-toolbar">
      <div class="ha-ckpt-nav-row">
        <div class="ha-ckpt-step-group">
          <button type="button" class="subtle-btn" data-ha-ckpt-step="${esc(prevId)}"${!prevId ? ' disabled' : ''}>↑ 上一步</button>
          <button type="button" class="subtle-btn" data-ha-ckpt-step="${esc(nextId)}"${!nextId ? ' disabled' : ''}>↓ 下一步</button>
        </div>
        <div class="ha-ckpt-step-group">
          <button type="button" class="subtle-btn" data-ha-ckpt-sort="1" title="切换时间顺序">${sortOrder === 'asc' ? '顺排 ↑' : '最新 ↓'}</button>
          ${projection.rollbackCount > 0
            ? `<button type="button" class="subtle-btn${showRollbacks ? ' is-on' : ''}" data-ha-ckpt-rollbacks="1">回退 (${projection.rollbackCount})</button>`
            : ''}
        </div>
      </div>
      <div class="ha-ckpt-search-row">
        <input type="search" class="ha-ckpt-search-input" data-ha-ckpt-search="1" placeholder="过滤进度标题、概要或变更文件…" value="${esc(searchQuery)}" autocomplete="off" />
      </div>
    </div>
    <div class="ha-ckpt-body">
      <div class="ha-ckpt-inner-ruler">
        <button type="button" class="ha-ckpt-ruler-arrow" data-ha-ckpt-step="${esc(prevId)}"${!prevId ? ' disabled' : ''} aria-label="上一步">↑</button>
        ${renderVerticalTickCapsuleHtml(tickPool, resolvedActiveId, { inner: true })}
        <button type="button" class="ha-ckpt-ruler-arrow" data-ha-ckpt-step="${esc(nextId)}"${!nextId ? ' disabled' : ''} aria-label="下一步">↓</button>
      </div>
      <div class="ha-ckpt-timeline-scroll" data-ha-ckpt-scroll="1">
        <div class="ha-ckpt-timeline-spine">
          ${listHtml}
        </div>
      </div>
    </div>
  </div>`;
}

let cachedLastProjection = { nodes: [], activeCount: 0, rollbackCount: 0, totalCount: 0 };

async function ensureLayer2DetailHydrated(node) {
  if (!node?.detailRef || !node?.taskId) return;
  const refKey = `${node.taskId}::${node.detailRef}`;
  const existing = drawerUiState.hydratedDetailByRef.get(refKey);
  if (existing && (existing.loading || existing.detailMd)) return;

  drawerUiState.hydratedDetailByRef.set(refKey, { loading: true, detailMd: '', stepsCount: 0, error: '' });
  const { agent, proj } = findCurrentSelection();
  syncSessionCheckpointDrawer({ agent, proj, force: true });

  try {
    const res = await apiClient.getTaskDetail(node.taskId, node.detailRef);
    const d = res?.detail;
    drawerUiState.hydratedDetailByRef.set(refKey, {
      loading: false,
      detailMd: String(d?.detail || node.detailFullMd || '').trim(),
      stepsCount: Array.isArray(d?.steps) ? d.steps.length : 0,
      error: '',
    });
  } catch (err) {
    drawerUiState.hydratedDetailByRef.set(refKey, {
      loading: false,
      detailMd: '',
      stepsCount: 0,
      error: `加载完整流水失败：${err?.message || String(err)}`,
    });
  }
  const latest = findCurrentSelection();
  syncSessionCheckpointDrawer({ agent: latest.agent, proj: latest.proj, force: true });
}

function scrollDrawerNodeIntoView(nodeId) {
  if (typeof document === 'undefined' || !nodeId) return;
  const shell = document.getElementById('ha-session-ckpt-shell');
  if (!shell) return;
  const escId = typeof CSS !== 'undefined' && CSS.escape ? CSS.escape(nodeId) : nodeId.replace(/"/g, '\\"');
  const card = shell.querySelector(`[data-ha-ckpt-node="${escId}"]`);
  card?.scrollIntoView?.({ block: 'nearest', behavior: 'smooth' });
  const tick = shell.querySelector(`[data-ha-ckpt-tick="${escId}"]`);
  tick?.scrollIntoView?.({ block: 'nearest' });
}

export function focusTaskCheckpointInSessionDrawer(taskId) {
  const { agent, proj } = findCurrentSelection();
  const projection = projectSessionCheckpointSpine({
    agent,
    proj,
    tasks: state.tasks || [],
    allTasks: state.allTasks || [],
    messages: state.messages || [],
    selectedTaskId: state.selectedTaskId || '',
  });
  const matched = [...projection.nodes].reverse().find((n) => n.taskId === taskId);
  const key = resolveSessionScopeKey(agent, state.selectedTaskId || '');
  drawerUiState.openBySessionKey.set(key, true);
  if (matched) {
    drawerUiState.activeIdBySession.set(key, matched.nodeId);
    if ((drawerUiState.layerByNodeId.get(matched.nodeId) || 0) < 1) {
      drawerUiState.layerByNodeId.set(matched.nodeId, 1);
    }
  }
  syncSessionCheckpointDrawer({ agent, proj, force: true });
  if (matched) {
    requestAnimationFrame(() => scrollDrawerNodeIntoView(matched.nodeId));
  }
}

async function ensureContextUsageLoaded(agent, selectedTaskId = '', { force = false } = {}) {
  if (!agent?.key) return;
  const scopeKey = resolveSessionScopeKey(agent, selectedTaskId);
  const existing = drawerUiState.ctxBySessionKey.get(scopeKey);
  if (!force && existing) {
    if (existing.loading) return;
    if (existing.fetchedAt && (Date.now() - existing.fetchedAt) < CONTEXT_CACHE_TTL_MS) return;
  }
  drawerUiState.ctxBySessionKey.set(scopeKey, {
    loading: true,
    fetchedAt: existing?.fetchedAt || 0,
    data: existing?.data || null,
    error: null,
  });
  try {
    const res = await apiClient.getAgentDebugContext(agent.key, selectedTaskId || '');
    drawerUiState.ctxBySessionKey.set(scopeKey, {
      loading: false,
      fetchedAt: Date.now(),
      data: res || null,
      error: null,
    });
  } catch (err) {
    drawerUiState.ctxBySessionKey.set(scopeKey, {
      loading: false,
      fetchedAt: Date.now(),
      data: existing?.data || null,
      error: err?.message || '上下文读取失败',
    });
  }
  const cur = findCurrentSelection();
  const curScope = resolveSessionScopeKey(cur.agent, state.selectedTaskId || '');
  if (curScope === scopeKey && drawerUiState.openBySessionKey.get(curScope)) {
    syncSessionCheckpointDrawer({ agent: cur.agent, proj: cur.proj, force: true });
  }
}

export function syncSessionCheckpointDrawer({ agent = null, proj = null, force = false } = {}) {
  if (typeof document === 'undefined') return;
  const shellEl = document.getElementById('ha-session-ckpt-shell');
  const backdropEl = document.getElementById('ha-session-ckpt-backdrop');
  const sessionEl = document.getElementById('agent-session');
  if (!shellEl) return;

  const sessionVisible = Boolean(sessionEl && !sessionEl.classList.contains('hidden'));
  if (!sessionVisible || !agent) {
    shellEl.classList.add('hidden');
    backdropEl?.classList.add('hidden');
    return;
  }

  const projection = projectSessionCheckpointSpine({
    agent,
    proj,
    tasks: state.tasks || [],
    allTasks: state.allTasks || [],
    messages: state.messages || [],
    selectedTaskId: state.selectedTaskId || '',
  });
  cachedLastProjection = projection;

  const scopeKey = resolveSessionScopeKey(agent, state.selectedTaskId || '');
  const open = Boolean(drawerUiState.openBySessionKey.get(scopeKey));
  const isNarrow = isNarrowCheckpointOverlayViewport();

  if (!open && projection.totalCount === 0 && isNarrow) {
    shellEl.classList.add('hidden');
    backdropEl?.classList.add('hidden');
    return;
  }
  shellEl.classList.remove('hidden');
  shellEl.classList.toggle('is-open', open);
  shellEl.classList.toggle('is-collapsed', !open);
  shellEl.classList.toggle('is-wide', Boolean(open && drawerUiState.wide && !isNarrow));
  backdropEl?.classList.toggle('hidden', !(open && isNarrow));

  const cornerBtn = document.getElementById('corner-ckpt-btn');
  if (cornerBtn) {
    cornerBtn.textContent = projection.activeCount > 0 ? `Checkpoint (${projection.activeCount})` : 'Checkpoint';
    cornerBtn.classList.toggle('active', open);
  }

  const activeNodeId = drawerUiState.activeIdBySession.get(scopeKey)
    || projection.nodes.filter((n) => !n.isRollback).slice(-1)[0]?.nodeId
    || projection.nodes.slice(-1)[0]?.nodeId
    || '';
  if (activeNodeId && !drawerUiState.activeIdBySession.has(scopeKey)) {
    drawerUiState.activeIdBySession.set(scopeKey, activeNodeId);
  }

  const searchInputFocused = shellEl.contains(document.activeElement)
    && document.activeElement?.hasAttribute?.('data-ha-ckpt-search');
  const nextHtml = renderSessionCheckpointShellHtml(projection, {
    open,
    wide: drawerUiState.wide && !isNarrow,
    sortOrder: drawerUiState.sortOrder,
    searchQuery: drawerUiState.searchQuery,
    showRollbacks: drawerUiState.showRollbacks,
    activeNodeId,
    layerByNodeId: drawerUiState.layerByNodeId,
    hydratedDetailByRef: drawerUiState.hydratedDetailByRef,
    ctxEntry: open ? (drawerUiState.ctxBySessionKey.get(scopeKey) || null) : null,
    selectedCtxLayerKey: drawerUiState.selectedCtxLayerKey,
    ctxExpanded: drawerUiState.ctxExpanded,
  });
  if (open) {
    ensureContextUsageLoaded(agent, state.selectedTaskId || '');
  }

  if (!force && drawerUiState.lastRenderedSignature === nextHtml) return;
  drawerUiState.lastRenderedSignature = nextHtml;

  const prevScrollEl = shellEl.querySelector('[data-ha-ckpt-scroll]');
  const prevScrollTop = prevScrollEl ? prevScrollEl.scrollTop : 0;
  const selStart = searchInputFocused ? document.activeElement.selectionStart : null;
  const selEnd = searchInputFocused ? document.activeElement.selectionEnd : null;

  shellEl.innerHTML = nextHtml;

  const newScrollEl = shellEl.querySelector('[data-ha-ckpt-scroll]');
  if (newScrollEl && prevScrollTop > 0) newScrollEl.scrollTop = prevScrollTop;
  if (searchInputFocused) {
    const newSearch = shellEl.querySelector('[data-ha-ckpt-search]');
    if (newSearch) {
      newSearch.focus();
      if (typeof selStart === 'number' && typeof selEnd === 'number') {
        try { newSearch.setSelectionRange(selStart, selEnd); } catch {}
      }
    }
  }
}

function locateConversationForCheckpoint(node) {
  if (!node || typeof document === 'undefined') return;
  const chatFeed = document.getElementById('chat-feed');
  if (!chatFeed) return;
  const escAttr = (v) => (typeof CSS !== 'undefined' && CSS.escape ? CSS.escape(String(v)) : String(v));
  let targetEl = null;
  if (node.taskId) {
    targetEl = chatFeed.querySelector(`[data-conclusion-task="${escAttr(node.taskId)}"]`)
      || chatFeed.querySelector(`.msg[data-task-id="${escAttr(node.taskId)}"]`)
      || chatFeed.querySelector(`.task-card[data-task-id="${escAttr(node.taskId)}"]`);
  }
  if (!targetEl && typeof node.linkedSeq === 'number') {
    targetEl = chatFeed.querySelector(`.msg[data-msg-seq="${node.linkedSeq}"]`)
      || chatFeed.querySelector(`.msg[data-user-seq="${node.linkedSeq}"]`);
  }
  if (isNarrowCheckpointOverlayViewport()) {
    setSessionCheckpointDrawerOpen(false);
  }
  if (targetEl) {
    state.sessionStickyBottom = false;
    state.sessionStickToBottom = false;
    targetEl.scrollIntoView({ behavior: 'smooth', block: 'center' });
    targetEl.classList.remove('ha-ckpt-locate-flash');
    void targetEl.offsetWidth;
    targetEl.classList.add('ha-ckpt-locate-flash');
    setTimeout(() => targetEl.classList.remove('ha-ckpt-locate-flash'), 1800);
  }
}

function rewindConversationFromCheckpoint(node, { autoGrowChatInput } = {}) {
  if (!node || typeof document === 'undefined') return;
  const chatInput = document.getElementById('chat-input');
  if (!chatInput) return;
  if (isNarrowCheckpointOverlayViewport()) {
    setSessionCheckpointDrawerOpen(false);
  }
  if (typeof node.linkedSeq === 'number') {
    const msg = (state.messages || []).find((m) => m.seq === node.linkedSeq && m?.data?.role === 'user');
    if (msg) {
      state.rerunFromSeq = node.linkedSeq;
      state.rerunAgentKey = state.agentKey || '';
      state.rerunImages = Array.isArray(msg.data?.images) ? msg.data.images : [];
      chatInput.value = String(msg.data?.content || '').trim();
      autoGrowChatInput?.();
      chatInput.focus();
      const banner = document.getElementById('rerun-banner');
      const bannerText = document.getElementById('rerun-banner-text');
      if (banner && bannerText) {
        bannerText.textContent = `回溯自 Checkpoint #${node.badgeLabel}（消息 #${node.linkedSeq}）：修改后发送将从该节点重新分叉执行`;
        banner.classList.remove('hidden');
      }
      return;
    }
  }
  chatInput.value = `基于 Checkpoint #${node.badgeLabel}「${node.titleRaw}」继续调整：`;
  autoGrowChatInput?.();
  chatInput.focus();
}

export function bindSessionCheckpointDrawerEvents({ openChangesModal, autoGrowChatInput } = {}) {
  if (typeof document === 'undefined' || document.body?.dataset?.haCkptBound === '1') return;
  if (document.body) document.body.dataset.haCkptBound = '1';

  document.addEventListener('input', (ev) => {
    const searchEl = ev.target?.closest?.('[data-ha-ckpt-search]');
    if (!searchEl) return;
    drawerUiState.searchQuery = searchEl.value || '';
    const { agent, proj } = findCurrentSelection();
    syncSessionCheckpointDrawer({ agent, proj, force: true });
  });

  document.addEventListener('click', (ev) => {
    if (ev.target?.closest?.('#ha-session-ckpt-backdrop')) {
      ev.preventDefault();
      setSessionCheckpointDrawerOpen(false);
      return;
    }
    const shell = ev.target?.closest?.('#ha-session-ckpt-shell');
    if (!shell) return;

    const { agent, proj } = findCurrentSelection();
    const scopeKey = resolveSessionScopeKey(agent, state.selectedTaskId || '');
    const rerender = () => syncSessionCheckpointDrawer({ agent, proj, force: true });

    if (ev.target.closest('[data-ha-ckpt-ctx-refresh]')) {
      ev.preventDefault();
      if (agent) {
        ensureContextUsageLoaded(agent, state.selectedTaskId || '', { force: true });
      }
      rerender();
      return;
    }

    if (ev.target.closest('[data-ha-ckpt-ctx-toggle]')) {
      ev.preventDefault();
      drawerUiState.ctxExpanded = !drawerUiState.ctxExpanded;
      rerender();
      return;
    }

    const ctxSelectEl = ev.target.closest('[data-ha-ckpt-ctx-select]');
    if (ctxSelectEl) {
      ev.preventDefault();
      const nextKey = ctxSelectEl.getAttribute('data-ha-ckpt-ctx-select') || '';
      drawerUiState.selectedCtxLayerKey = (nextKey && drawerUiState.selectedCtxLayerKey === nextKey) ? '' : nextKey;
      drawerUiState.ctxExpanded = true;
      rerender();
      return;
    }

    if (ev.target.closest('[data-ha-ckpt-open]')) {
      ev.preventDefault();
      drawerUiState.openBySessionKey.set(scopeKey, true);
      const activeId = drawerUiState.activeIdBySession.get(scopeKey);
      if (activeId && !drawerUiState.layerByNodeId.has(activeId)) {
        drawerUiState.layerByNodeId.set(activeId, 1);
      }
      rerender();
      if (activeId) requestAnimationFrame(() => scrollDrawerNodeIntoView(activeId));
      return;
    }

    if (ev.target.closest('[data-ha-ckpt-close]')) {
      ev.preventDefault();
      drawerUiState.openBySessionKey.set(scopeKey, false);
      rerender();
      return;
    }

    if (ev.target.closest('[data-ha-ckpt-wide]')) {
      ev.preventDefault();
      drawerUiState.wide = !drawerUiState.wide;
      rerender();
      return;
    }

    if (ev.target.closest('[data-ha-ckpt-collapse-all]')) {
      ev.preventDefault();
      drawerUiState.layerByNodeId.clear();
      rerender();
      return;
    }

    if (ev.target.closest('[data-ha-ckpt-sort]')) {
      ev.preventDefault();
      drawerUiState.sortOrder = drawerUiState.sortOrder === 'asc' ? 'desc' : 'asc';
      rerender();
      return;
    }

    if (ev.target.closest('[data-ha-ckpt-rollbacks]')) {
      ev.preventDefault();
      drawerUiState.showRollbacks = !drawerUiState.showRollbacks;
      rerender();
      return;
    }

    const tickBtn = ev.target.closest('[data-ha-ckpt-tick]');
    if (tickBtn) {
      ev.preventDefault();
      const nodeId = tickBtn.getAttribute('data-ha-ckpt-tick') || '';
      if (!nodeId) return;
      drawerUiState.openBySessionKey.set(scopeKey, true);
      drawerUiState.activeIdBySession.set(scopeKey, nodeId);
      if ((drawerUiState.layerByNodeId.get(nodeId) || 0) < 1) {
        drawerUiState.layerByNodeId.set(nodeId, 1);
      }
      rerender();
      requestAnimationFrame(() => scrollDrawerNodeIntoView(nodeId));
      return;
    }

    const stepBtn = ev.target.closest('[data-ha-ckpt-step]');
    if (stepBtn) {
      ev.preventDefault();
      const targetId = stepBtn.getAttribute('data-ha-ckpt-step') || '';
      if (!targetId) return;
      drawerUiState.activeIdBySession.set(scopeKey, targetId);
      if ((drawerUiState.layerByNodeId.get(targetId) || 0) < 1) {
        drawerUiState.layerByNodeId.set(targetId, 1);
      }
      rerender();
      requestAnimationFrame(() => scrollDrawerNodeIntoView(targetId));
      return;
    }

    const cycleBtn = ev.target.closest('[data-ha-ckpt-cycle]');
    if (cycleBtn) {
      ev.preventDefault();
      const nodeId = cycleBtn.getAttribute('data-ha-ckpt-cycle') || '';
      if (!nodeId) return;
      const curLayer = drawerUiState.layerByNodeId.get(nodeId)
        ?? (drawerUiState.activeIdBySession.get(scopeKey) === nodeId ? 1 : 0);
      const nextLayer = curLayer === 0 ? 1 : (curLayer === 1 ? 2 : 0);
      drawerUiState.activeIdBySession.set(scopeKey, nodeId);
      drawerUiState.layerByNodeId.set(nodeId, nextLayer);
      rerender();
      if (nextLayer === 2) {
        const node = cachedLastProjection.nodes.find((n) => n.nodeId === nodeId);
        if (node) void ensureLayer2DetailHydrated(node);
      }
      return;
    }

    const setLayerBtn = ev.target.closest('[data-ha-ckpt-set-layer]');
    if (setLayerBtn) {
      ev.preventDefault();
      const nodeId = setLayerBtn.getAttribute('data-ha-ckpt-target') || '';
      const nextLayer = Number(setLayerBtn.getAttribute('data-ha-ckpt-set-layer') || 0);
      if (!nodeId) return;
      drawerUiState.activeIdBySession.set(scopeKey, nodeId);
      drawerUiState.layerByNodeId.set(nodeId, nextLayer);
      rerender();
      if (nextLayer === 2) {
        const node = cachedLastProjection.nodes.find((n) => n.nodeId === nodeId);
        if (node) void ensureLayer2DetailHydrated(node);
      }
      return;
    }

    const locateBtn = ev.target.closest('[data-ha-ckpt-locate]');
    if (locateBtn) {
      ev.preventDefault();
      const nodeId = locateBtn.getAttribute('data-ha-ckpt-locate') || '';
      const node = cachedLastProjection.nodes.find((n) => n.nodeId === nodeId);
      locateConversationForCheckpoint(node);
      return;
    }

    const rewindBtn = ev.target.closest('[data-ha-ckpt-rewind]');
    if (rewindBtn) {
      ev.preventDefault();
      const nodeId = rewindBtn.getAttribute('data-ha-ckpt-rewind') || '';
      const node = cachedLastProjection.nodes.find((n) => n.nodeId === nodeId);
      rewindConversationFromCheckpoint(node, { autoGrowChatInput });
      return;
    }

    const changesBtn = ev.target.closest('[data-ha-ckpt-open-changes]');
    if (changesBtn && typeof openChangesModal === 'function') {
      ev.preventDefault();
      const box = changesBtn.closest('[data-ha-ckpt-files-payload]');
      const raw = box?.getAttribute('data-ha-ckpt-files-payload') || '';
      if (!raw) return;
      try {
        const files = JSON.parse(decodeURIComponent(raw));
        const preferred = changesBtn.getAttribute('data-ha-ckpt-file-path') || files[0]?.path || null;
        if (Array.isArray(files) && files.length > 0) {
          void openChangesModal(files, preferred);
        }
      } catch {}
    }
  });

  if (typeof window !== 'undefined') {
    window.addEventListener('resize', () => {
      const { agent, proj } = findCurrentSelection();
      if (agent) syncSessionCheckpointDrawer({ agent, proj });
    }, { passive: true });
  }
}
