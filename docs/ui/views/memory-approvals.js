/**
 * Views layer: sole owner of Memory Center (pending approvals, stored memories, and reconciliation).
 * Renders a single vertical item-by-item card stream (title & chips on top, full content below,
 * decision actions at the bottom) without half-height master-detail split panes.
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectName } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { deferIfEditing } from '../operators/render-guard.js';
import {
  isOpEnabled,
  resolveStatusMeta,
  isTaskRunning,
  isTaskStatus,
  REVIEW_ADVICE_META,
  resolveMemoryScopeApproveMeta,
  renderReviewAdviceHtml,
  formatRelativeTime,
} from '../operators/op-table.js';

const MEMORY_SCOPE_TABLE = [
  { scope: 'erp_skill', itemLabel: 'ERP 流程与 Skill 优化', groupLabel: 'ERP 流程与 Skill 优化', treeTitle: 'ERP 流程与 Skill 优化', byProject: false },
  { scope: 'global_memory', itemLabel: '全局架构记忆', groupLabel: '全局记忆', treeTitle: '全局记忆（全项目）', byProject: false },
  { scope: 'user_preference', itemLabel: '用户偏好', groupLabel: '用户喜好与偏好', treeTitle: '用户喜好与偏好', byProject: false },
  { scope: 'project_memory', itemLabel: '项目语义记忆', groupLabel: '', treeTitle: '项目记忆', byProject: true },
];
const MEMORY_SCOPE_BY_KEY = Object.fromEntries(MEMORY_SCOPE_TABLE.map((r) => [r.scope, r]));

const RECONCILE_SEVERITY_META = {
  high: { cls: 'is-high', label: '高冲突' },
  low: { cls: 'is-low', label: '低冲突' },
  medium: { cls: 'is-medium', label: '中冲突' },
};

const RECONCILE_SUGGESTION_LABELS = {
  fix_code: '核对建议：修代码 · 报 Bug',
  update_memory: '核对建议：修记忆规则',
};

const RECONCILE_DECISION_BTNS = [
  { action: 'fix_code', cls: 'send-btn mem-btn', label: '修代码 · 报 Bug', title: '以 Ontology 规则为准，自动在目标项目提 Bug 修复代码' },
  { action: 'update_memory', cls: 'subtle-btn mem-btn', label: '修记忆规则', title: '以当前代码现状为准，派发记忆 Agent 修订规则' },
  { action: 'dismiss', cls: 'subtle-btn mem-btn', label: '忽略', title: '忽略此条冲突' },
];

let memoryRenderSeq = 0;

function isMemoryAutoRejectEnabled() {
  try { return localStorage.getItem('ha_mem_auto_reject') === '1'; } catch { return false; }
}

function normalizeScopeKey(rawScope) {
  return MEMORY_SCOPE_BY_KEY[rawScope] ? rawScope : 'global_memory';
}

function scopeLabel(scope) {
  return MEMORY_SCOPE_BY_KEY[scope]?.itemLabel || scope || '记忆条目';
}

function groupMemoryItemsByScope(items) {
  const byGroup = new Map();
  for (const item of items) {
    const scope = normalizeScopeKey(item?.scope);
    const meta = MEMORY_SCOPE_BY_KEY[scope];
    const projId = meta.byProject ? (item.projectId || 'global') : '';
    const projName = meta.byProject ? resolveProjectName(projId) : '';
    const groupKey = meta.byProject ? `project:${projId}` : scope;
    const groupName = meta.byProject ? projName : meta.groupLabel;
    if (!byGroup.has(groupKey)) {
      byGroup.set(groupKey, { key: groupKey, scope, projectId: projId, projectName: projName, group: groupName, items: [] });
    }
    byGroup.get(groupKey).items.push(item);
  }
  return Array.from(byGroup.values());
}

export function normalizePendingMemoryGroups(data, projectId = null) {
  const groupedItems = Array.isArray(data?.grouped)
    ? data.grouped.flatMap((g) => (Array.isArray(g.items) ? g.items : []))
    : [];
  const rawItems = groupedItems.length > 0 ? groupedItems : (Array.isArray(data?.items) ? data.items : []);
  const filtered = projectId
    ? rawItems.filter((item) => item?.projectId === projectId && item?.scope === 'project_memory')
    : rawItems;
  const sorted = [...filtered].sort((a, b) => Date.parse(b?.createdAt || '') - Date.parse(a?.createdAt || ''));
  return groupMemoryItemsByScope(sorted);
}

function normalizeStoredMemoryGroups(data, query = '') {
  const rawItems = Array.isArray(data?.items) ? data.items : [];
  const q = String(query || '').trim().toLowerCase();
  const filtered = q
    ? rawItems.filter((item) => [item.title, item.content, item.projectId, item.sourceFile, item.id]
      .some((v) => String(v || '').toLowerCase().includes(q)))
    : rawItems;
  return groupMemoryItemsByScope(filtered);
}

export function computeMemoryRenderSignature(scopeKey, activeTab, searchQuery, pendingGroups, storedGroups, autoReject, reconcileData, checkedIds = [], projectRequirements = null) {
  const reqEntries = Array.isArray(projectRequirements?.entries) ? projectRequirements.entries : [];
  const reqSig = projectRequirements?.path
    ? `REQ:${projectRequirements.path}|${reqEntries.length}|${projectRequirements.markdown ? projectRequirements.markdown.length : 0}`
    : 'REQ:none';
  const parts = [scopeKey, `tab:${activeTab}`, `chk:${checkedIds.join(',')}`, `q:${searchQuery || ''}`, autoReject ? 'auto:1' : 'auto:0', reqSig];
  const run = reconcileData?.latestRun || null;
  if (run) {
    parts.push(['R', run.runId || '', run.status || '', run.summary || '', String(run.checkedCount ?? 0), String(run.conflictCount ?? 0), run.finishedAt || ''].join('\u001f'));
  }
  for (const c of (reconcileData?.conflicts || [])) {
    parts.push(['C', c.id || '', c.status || '', c.severity || '', c.suggestion || '', c.ruleSource || '', c.linkedBugId || '', c.linkedTaskId || '', c.resolvedAt || ''].join('\u001f'));
  }
  for (const g of pendingGroups) {
    parts.push(`PG:${g.group || ''}`);
    for (const item of (g.items || [])) {
      const ra = item.reviewAdvice || {};
      parts.push([
        item.id || item.candidateId || '',
        item.status || '',
        item.title || '',
        item.content || '',
        item.targetSkill || '',
        item.targetFile || '',
        ra.status || '',
        ra.verdict || '',
        ra.reason || '',
        ra.updatedAt || '',
      ].join('\u001f'));
    }
  }
  for (const g of storedGroups) {
    parts.push(`SG:${g.group || ''}`);
    for (const item of (g.items || [])) {
      parts.push([
        item.id || '',
        item.title || '',
        item.content || '',
        item.sourceFile || '',
      ].join('\u001f'));
    }
  }
  return parts.join('\u001e');
}

function renderMemoryReconcileSectionHtml(reconcileData) {
  const run = reconcileData?.latestRun || null;
  const conflicts = Array.isArray(reconcileData?.conflicts) ? reconcileData.conflicts : [];
  if (!run && conflicts.length === 0) return '';

  const openConflicts = conflicts.filter((c) => isTaskStatus(c, 'open'));
  const resolvedConflicts = conflicts.filter((c) => !isTaskStatus(c, 'open'));
  const runStatusBadge = isTaskRunning(run)
    ? '<span class="mem-reconcile-pill is-running"><span class="mem-review-dot"></span>核对中...</span>'
    : (openConflicts.length > 0
      ? `<span class="mem-reconcile-pill is-conflict">${openConflicts.length} 处冲突待裁决</span>`
      : '<span class="mem-reconcile-pill is-clean">已对齐 · 0 冲突</span>');
  const runMeta = run
    ? [run.checkedCount ? `已核对 ${run.checkedCount} 项` : '', formatRelativeTime(run.finishedAt || run.startedAt)].filter(Boolean).join(' · ')
    : '';

  const renderConflictCard = (c) => {
    const sev = RECONCILE_SEVERITY_META[c.severity] || RECONCILE_SEVERITY_META.medium;
    const isOpen = isTaskStatus(c, 'open');
    const statusLabel = isOpen
      ? (RECONCILE_SUGGESTION_LABELS[c.suggestion] || '待人工裁决')
      : (isTaskStatus(c, 'resolved_bug')
        ? `已裁决：修代码报 Bug${c.linkedBugId ? ` (${c.linkedBugId})` : ''}`
        : (isTaskStatus(c, 'resolved_memory') ? `已裁决：修记忆规则${c.linkedTaskId ? ` (${c.linkedTaskId})` : ''}` : '已忽略'));
    return `
      <article class="mem-reconcile-card ${isOpen ? '' : 'is-resolved'}" data-reconcile-id="${esc(c.id)}">
        <header class="mem-reconcile-card-head">
          <div class="mem-reconcile-title-wrap">
            <span class="mem-sev-badge ${sev.cls}">${sev.label}</span>
            <h5 class="mem-cand-title">${esc(c.ruleSource || '已入库规则')}</h5>
          </div>
          <span class="mem-reconcile-sug">${esc(statusLabel)}</span>
        </header>
        <div class="mem-reconcile-compare">
          <div class="mem-reconcile-col is-rule">
            <div class="mem-reconcile-col-label">记忆 / Ontology 规则</div>
            <div class="md-body">${renderMarkdown(String(c.ruleSummary || ''))}</div>
          </div>
          <div class="mem-reconcile-col is-reality">
            <div class="mem-reconcile-col-label">当前代码 / 现状事实</div>
            <div class="md-body">${renderMarkdown(String(c.realitySummary || ''))}</div>
          </div>
        </div>
        ${isOpen ? `
          <footer class="mem-actions">
            <div class="mem-comment-row">
              <input type="text" class="mem-comment-input mem-reconcile-note" placeholder="裁决备注（可选，将附带到 Bug 或记忆修订任务）..." />
            </div>
            <div class="mem-decision-row">
              ${RECONCILE_DECISION_BTNS.map((b) => `<button type="button" class="${b.cls}" data-reconcile-resolve="${esc(c.id)}" data-reconcile-action="${b.action}" title="${b.title}">${b.label}</button>`).join('')}
            </div>
          </footer>
        ` : (c.resolutionNote ? `<div class="mem-reconcile-note-view">裁决备注：${esc(c.resolutionNote)}</div>` : '')}
      </article>`;
  };

  return `
    <section class="mem-proj-group mem-reconcile-section">
      <div class="mem-group-head">
        <h4>记忆核对 · Ontology 与现状比对</h4>
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap;">
          ${runMeta ? `<span class="mem-cand-meta">${esc(runMeta)}</span>` : ''}
          ${runStatusBadge}
        </div>
      </div>
      ${run?.summary ? `<div class="mem-reconcile-summary">${esc(run.summary)}</div>` : ''}
      ${openConflicts.length > 0 ? `<div class="mem-reconcile-list">${openConflicts.map(renderConflictCard).join('')}</div>` : ''}
      ${resolvedConflicts.length > 0 ? `<details class="mem-detail-fold mem-reconcile-resolved-fold"><summary>已裁决冲突（${resolvedConflicts.length}）</summary><div class="mem-reconcile-list" style="margin-top:8px;">${resolvedConflicts.map(renderConflictCard).join('')}</div></details>` : ''}
    </section>`;
}

function renderReviewQuickActionsHtml(verdict, cid, canApproveMem, canRejectMem) {
  const buttonsByVerdict = {
    revise: [
      { show: true, cls: 'send-btn mem-btn', attr: 'data-apply-audit-revise', label: '按审计建议打回重整' },
      { show: canRejectMem, cls: 'subtle-btn danger-btn mem-btn', attr: 'data-remove-mem', label: '直接拒绝' },
    ],
    reject: [
      { show: canRejectMem, cls: 'subtle-btn danger-btn mem-btn', attr: 'data-remove-mem', label: '按审计建议直接拒绝' },
      { show: true, cls: 'subtle-btn mem-btn', attr: 'data-apply-audit-revise', label: '按审计建议打回重整' },
    ],
    approve: [
      { show: canApproveMem, cls: 'send-btn mem-btn', attr: 'data-approve-mem', label: '按审计建议批准入库' },
      { show: true, cls: 'subtle-btn mem-btn', attr: 'data-apply-audit-revise', label: '按审计建议打回重整' },
    ],
  };
  const specs = (buttonsByVerdict[verdict] || buttonsByVerdict.approve).filter((b) => b.show);
  return specs.length > 0
    ? `<div class="mem-decision-row" style="margin-top:8px;">${specs.map((b) => `<button type="button" class="${b.cls}" ${b.attr}="${esc(cid)}">${b.label}</button>`).join('')}</div>`
    : '';
}

function renderMemoryStreamCardHtml(item, flatIdx, totalCount, activeTab, checkedSet, draftNotes) {
  const cid = item.id || item.candidateId || '';
  const raw = String(item.content || '').trim();
  const titleText = String(item.title || '未命名记忆').trim();
  const projLabel = item.projectId ? resolveProjectName(item.projectId) : '';
  const isPending = activeTab === 'pending';
  const isChecked = isPending && cid && checkedSet.has(cid);
  const draftNote = (draftNotes?.get?.(cid) ?? '') || '';

  const scopeApproveMeta = resolveMemoryScopeApproveMeta(item.scope);
  const ra = isPending ? (item.reviewAdvice || null) : null;
  const isReviewRunning = isTaskRunning(ra);
  const raMeta = ra ? resolveStatusMeta(isReviewRunning ? 'running' : (ra.verdict || 'approve'), REVIEW_ADVICE_META, REVIEW_ADVICE_META.approve) : null;

  const metaPills = [
    `<span class="mem-meta-chip is-scope">${esc(scopeLabel(item.scope))}</span>`,
    projLabel ? `<span class="mem-meta-chip">项目：${esc(projLabel)}</span>` : '',
    item.targetSkill ? `<span class="mem-meta-chip is-mono">目标 Skill：${esc(item.targetSkill)}</span>` : '',
    scopeApproveMeta.showTargetFile && item.targetFile ? `<span class="mem-meta-chip is-mono">审批后更新：${esc(item.targetFile)}</span>` : '',
    isPending ? '<span class="mem-meta-chip is-pending">等待入库</span>' : '<span class="mem-meta-chip is-stored">已入库</span>',
    item.sourceFile ? `<span class="mem-meta-chip is-mono">${esc(item.sourceFile)}</span>` : '',
    item.createdAt ? `<span class="mem-meta-chip">${esc(formatRelativeTime(item.createdAt))}</span>` : '',
    raMeta ? `<span class="mem-list-tag ${raMeta.listCls}">${raMeta.listTag}</span>` : '',
  ].filter(Boolean).join('');

  const hasAvailOps = Array.isArray(item?.availableOperations);
  const canApproveMem = hasAvailOps ? isOpEnabled(item, 'human_approve') : true;
  const canRejectMem = hasAvailOps ? isOpEnabled(item, 'human_reject') : true;
  const reviewAdviceHtml = renderReviewAdviceHtml(ra, {
    isRunning: isReviewRunning,
    bodyHtml: ra?.reason ? renderMarkdown(String(ra.reason)) : '',
    extraHtml: ra
      ? `<textarea class="mem-audit-reason-source" hidden readonly aria-hidden="true">${esc(String(ra.reason || ''))}</textarea>${isReviewRunning ? '' : renderReviewQuickActionsHtml(ra.verdict, cid, canApproveMem, canRejectMem)}`
      : '',
  });

  const footerHtml = isPending
    ? `<footer class="mem-actions">
        <div class="mem-comment-row">
          <input type="text" class="mem-comment-input" data-mem-note="${esc(cid)}" placeholder="修改意见（打回重整时必填）..." value="${esc(draftNote)}" />
          <button type="button" class="subtle-btn mem-btn" data-revise-mem="${esc(cid)}">打回重整</button>
        </div>
        <div class="mem-decision-row">
          ${canApproveMem ? `<button type="button" class="send-btn mem-btn" data-approve-mem="${esc(cid)}">${esc(scopeApproveMeta.approveLabel)}</button>` : ''}
          ${canRejectMem ? `<button type="button" class="subtle-btn danger-btn mem-btn" data-remove-mem="${esc(cid)}">拒绝</button>` : ''}
          <button type="button" class="subtle-btn mem-btn" data-review-mem="${esc(cid)}" ${isReviewRunning ? 'disabled' : ''} title="在目标项目内启动独立只读 Reviewer 核查事实与价值">${isReviewRunning ? '审计中...' : '独立审计'}</button>
          <button type="button" class="subtle-btn mem-btn" data-copy-mem="${esc(cid)}" title="复制完整记忆文本">复制</button>
        </div>
      </footer>`
    : `<footer class="mem-actions">
        <div class="mem-decision-row" style="justify-content:space-between;width:100%;">
          <span class="task-meta">已归档至 ~/.humanagent/memory/${esc(item.sourceFile || '')}</span>
          <button type="button" class="subtle-btn mem-btn" data-copy-mem="${esc(cid)}" title="复制完整记忆文本">复制全文</button>
        </div>
      </footer>`;

  return `
    <article class="mem-stream-card mem-cand-row" data-mem-id="${esc(cid)}">
      <header class="mem-stream-card-head">
        <div class="mem-stream-title-row">
          ${isPending ? `<input type="checkbox" data-mem-check="${esc(cid)}" ${isChecked ? 'checked' : ''} style="margin-top:3px;flex-shrink:0;" aria-label="选择记忆 ${esc(titleText)}" />` : ''}
          <span class="mem-item-index-pill">第 ${flatIdx + 1} / ${totalCount} 条</span>
          <h4 class="mem-cand-title">${esc(titleText)}</h4>
        </div>
        <div class="mem-preview-meta-row">${metaPills}</div>
      </header>
      <div class="mem-cand-body md-body">${renderMarkdown(raw || '_（无正文内容）_')}</div>
      ${reviewAdviceHtml}
      <textarea class="mem-copy-source" hidden readonly aria-hidden="true">${esc(raw ? `${titleText}\n\n${raw}` : titleText)}</textarea>
      ${footerHtml}
    </article>`;
}

function renderMemoryStreamHtml(groups, activeTab, searchQuery, checkedSet = new Set(), draftNotes = null) {
  const totalCount = groups.reduce((acc, g) => acc + (g.items?.length || 0), 0);
  const toolbarHtml = activeTab === 'stored'
    ? `<div class="mem-stream-toolbar mem-search-wrap"><input type="search" class="mem-comment-input mem-search-input" data-mem-search="true" placeholder="筛选已入库记忆（标题 / 正文 / 项目）..." value="${esc(searchQuery || '')}" /></div>`
    : (totalCount > 0
      ? `<div class="mem-stream-toolbar" style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
          <label style="display:inline-flex;align-items:center;gap:6px;font-size:12px;cursor:pointer;">
            <input type="checkbox" data-mem-select-all="true" ${checkedSet.size > 0 && checkedSet.size === totalCount ? 'checked' : ''} />
            <span>全选当前待批 (${checkedSet.size} / ${totalCount})</span>
          </label>
          <span class="muted" style="font-size:11px;">逐条独立展示，可勾选后并发审计或逐条直接裁决</span>
        </div>`
      : '');

  if (!groups.length) {
    const emptyText = activeTab === 'pending'
      ? '当前范围暂无等待入库的记忆提案'
      : (searchQuery ? '未找到匹配的已入库记忆' : '当前范围暂无已入库记忆');
    return `${toolbarHtml}<div class="msg system" style="margin:12px;">${emptyText}</div>`;
  }

  let runningIdx = 0;
  const groupsHtml = groups.map((g) => `
    <section class="mem-stream-group">
      <div class="mem-group-head">
        <h4>${esc(g.group || '记忆列表')}</h4>
        <span class="mem-count-pill">${g.items.length} 条</span>
      </div>
      <div class="mem-stream-cards">
        ${(g.items || []).map((item) => {
          const card = renderMemoryStreamCardHtml(item, runningIdx, totalCount, activeTab, checkedSet, draftNotes);
          runningIdx += 1;
          return card;
        }).join('')}
      </div>
    </section>
  `).join('');

  return `${toolbarHtml}<div class="mem-stream">${groupsHtml}</div>`;
}

function renderProjectRequirementsSectionHtml(projectRequirements) {
  if (!projectRequirements || !projectRequirements.path) return '';
  const entries = Array.isArray(projectRequirements.entries) ? projectRequirements.entries : [];
  const relPath = String(projectRequirements.relPath || projectRequirements.path || '');
  const countLabel = projectRequirements.format === 'appsdk_json'
    ? `${entries.length} 条生效需求`
    : 'Markdown 文档';
  const bodyHtml = projectRequirements.format === 'appsdk_json'
    ? (entries.length > 0
      ? entries.map((entry) => `
          <div class="mem-req-entry">
            <div class="mem-req-entry-meta">
              <span class="mem-meta-chip is-mono">${esc(entry.id || 'req')}</span>
              ${entry.version ? `<span class="mem-meta-chip">v${esc(entry.version)}</span>` : ''}
            </div>
            <div class="md-body">${renderMarkdown(String(entry.text || ''))}</div>
          </div>
        `).join('')
      : '<div class="muted" style="font-size:12px;">当前需求文件无生效条目。</div>')
    : `<div class="md-body">${renderMarkdown(String(projectRequirements.markdown || ''))}</div>`;

  return `
    <details class="mem-req-collapsible" data-mem-section="project-requirements">
      <summary class="mem-req-summary">
        <span class="mem-req-summary-left">
          <span class="mem-req-title">项目需求文档</span>
          <span class="mem-count-pill">${esc(countLabel)}</span>
          <span class="mem-meta-chip is-mono">${esc(relPath)}</span>
        </span>
        <button type="button" class="subtle-btn mem-btn" data-mem-open-doc="${esc(projectRequirements.path)}" data-mem-doc-cwd="${esc(projectRequirements.cwd || '')}" title="${esc(projectRequirements.path)}">查看原文 →</button>
      </summary>
      <div class="mem-req-body">${bodyHtml}</div>
    </details>
  `;
}

export function renderMemoryApprovalsFromData(containerEl, projectId, bundle, { forceRedraw = false } = {}) {
  const scopeKey = projectId ? `proj:${projectId}` : 'global';
  const pendingData = bundle?.pendingData || null;
  const storedData = bundle?.storedData || null;
  const reconcileData = bundle?.reconcileData || null;

  const pendingGroups = normalizePendingMemoryGroups(pendingData, projectId);
  const pendingFlat = pendingGroups.flatMap((g) => g.items || []);
  const pendingTotal = pendingFlat.length;

  const searchQuery = String(state.memoryCenterSearch || '');
  const storedGroups = normalizeStoredMemoryGroups(storedData, searchQuery);
  const storedTotal = Number(storedData?.total ?? (Array.isArray(storedData?.items) ? storedData.items.length : 0));

  if (state.memoryCenterTab !== 'pending' && state.memoryCenterTab !== 'stored') {
    state.memoryCenterTab = pendingTotal > 0 ? 'pending' : 'stored';
  }
  const activeTab = state.memoryCenterTab;
  const activeGroups = activeTab === 'pending' ? pendingGroups : storedGroups;

  if (!(state.selectedMemoryReviewIds instanceof Set)) state.selectedMemoryReviewIds = new Set();
  const pendingIdSet = new Set(pendingFlat.map((it) => it.id || it.candidateId || '').filter(Boolean));
  for (const oldId of Array.from(state.selectedMemoryReviewIds)) {
    if (!pendingIdSet.has(oldId)) state.selectedMemoryReviewIds.delete(oldId);
  }
  const checkedIds = Array.from(state.selectedMemoryReviewIds).sort();
  state.lastMemoryCenterFlatIds = pendingFlat.map((it) => it.id || it.candidateId || '').filter(Boolean);

  const autoReject = isMemoryAutoRejectEnabled();
  const projectRequirements = storedData?.projectRequirements || null;
  const nextSig = computeMemoryRenderSignature(
    scopeKey,
    activeTab,
    searchQuery,
    pendingGroups,
    storedGroups,
    autoReject,
    reconcileData,
    checkedIds,
    projectRequirements,
  );
  const stillSameScope = Boolean(containerEl.querySelector('.mem-approvals-root')) && containerEl.dataset.memViewScope === scopeKey;

  if (!forceRedraw && stillSameScope && containerEl.dataset.memRenderSig === nextSig) return;
  if (!forceRedraw && stillSameScope && deferIfEditing(containerEl, () => {
    renderMemoryApprovalsFromData(containerEl, projectId, state.lastMemoryCenterData || bundle, { forceRedraw: false });
  })) return;

  const searchFocused = document.activeElement?.matches?.('input[data-mem-search]');
  const openConflictCount = Number(reconcileData?.openCount || 0);
  const isReconciling = isTaskRunning(reconcileData?.latestRun);
  const label = projectId ? ` · ${resolveProjectName(projectId)}` : '（全局）';

  const headerHtml = `
    <div class="history-head mem-center-head">
      <div>
        <h3 style="margin:0;font-size:16px;">记忆中心${esc(label)}</h3>
        <div class="task-meta">等待入库 ${pendingTotal} 条 · 已入库 ${storedTotal} 条 · 核对冲突 ${openConflictCount} 处</div>
      </div>
      <div class="mem-head-actions">
        <button type="button" class="subtle-btn" data-mem-refresh="true">刷新</button>
        <button type="button" class="subtle-btn" data-run-memory-reconcile="true" ${isReconciling ? 'disabled' : ''} title="将已入库的 Ontology 与记忆规则和当前代码现状逐条比对，列出冲突交由人工裁决">${isReconciling ? '记忆核对中...' : '记忆核对'}</button>
        <button type="button" class="subtle-btn mem-auto-toggle ${autoReject ? 'is-on' : ''}" data-toggle-mem-auto-review="true" title="开启后：独立审计判定拒绝将自动拒绝；判定通过仍保留待人工确认入库">Auto 拒绝：${autoReject ? '开' : '关'}</button>
        ${activeTab === 'pending' && checkedIds.length > 0 ? `<button type="button" class="send-btn" data-review-selected-mem="true" title="并发派发独立 Memory Review 审计已勾选的 ${checkedIds.length} 条记忆">并发审计已选 (${checkedIds.length})</button>` : ''}
        ${activeTab === 'pending' && pendingTotal > 0 ? '<button type="button" class="subtle-btn" data-review-all-mem="true" title="对当前列表全部待审记忆并发发起独立 Memory Review 审计">全部并发审计</button>' : ''}
        <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
      </div>
    </div>
    <div class="mem-center-tabs" role="tablist" aria-label="记忆中心分类">
      ${[
        ['pending', '等待入库', pendingTotal],
        ['stored', '已入库记忆', storedTotal],
      ].map(([tab, text, cnt]) => `<button type="button" role="tab" aria-selected="${activeTab === tab}" class="mem-tab-btn ${activeTab === tab ? 'active' : ''}" data-mem-tab="${tab}">${text} <span class="mem-count-pill">${cnt}</span></button>`).join('')}
    </div>`;

  const html = `<div class="mem-approvals-root mem-center-root">
    ${headerHtml}
    ${renderMemoryReconcileSectionHtml(reconcileData)}
    ${renderMemoryStreamHtml(activeGroups, activeTab, searchQuery, state.selectedMemoryReviewIds, state.memoryDraftNotes)}
    ${activeTab === 'stored' ? renderProjectRequirementsSectionHtml(projectRequirements) : ''}
  </div>`;

  const doRender = () => { containerEl.innerHTML = html; };
  if (stillSameScope) withPreservedScroll(containerEl, doRender);
  else doRender();
  containerEl.dataset.memViewScope = scopeKey;
  containerEl.dataset.memRenderSig = nextSig;
  state.lastMemoryCenterData = { scopeKey, pendingData, storedData, reconcileData };
  if (searchFocused) {
    const inp = containerEl.querySelector('input[data-mem-search]');
    if (inp) {
      inp.focus();
      const len = inp.value.length;
      inp.setSelectionRange(len, len);
    }
  }
}

export async function renderMemoryApprovalsView(containerEl, projectId, forceRedraw = false) {
  const seq = ++memoryRenderSeq;
  const scopeKey = projectId ? `proj:${projectId}` : 'global';
  const sameScopeRendered = Boolean(containerEl.querySelector('.mem-approvals-root')) && containerEl.dataset.memViewScope === scopeKey;

  if (!sameScopeRendered) {
    containerEl.innerHTML = '<div class="msg system">加载记忆中心...</div>';
    containerEl.dataset.memViewScope = scopeKey;
    delete containerEl.dataset.memRenderSig;
  }

  const [pendingData, storedData, reconcileData] = await Promise.all([
    apiClient.getMemoryPending(projectId),
    apiClient.getMemoryStored(projectId),
    apiClient.getMemoryReconcile(projectId),
  ]);
  if (seq !== memoryRenderSeq || state.viewMode !== 'memory-approvals') return;

  renderMemoryApprovalsFromData(containerEl, projectId, { pendingData, storedData, reconcileData }, { forceRedraw });
}
