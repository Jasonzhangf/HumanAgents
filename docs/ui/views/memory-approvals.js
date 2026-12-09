/**
 * Views layer: sole owner of Memory Center (pending approvals, stored memories, and reconciliation).
 * Exports normalization, pending group markup, and renderMemoryApprovalsView.
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectName } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';
import { withPreservedScroll } from '../operators/scroll-preserve.js';
import { deferIfEditing } from '../operators/render-guard.js';
import { isOpEnabled, resolveStatusMeta } from '../operators/op-table.js';

const REVIEW_ADVICE_META = Object.freeze({
  running: { cls: 'is-running', badge: '<span class="mem-review-dot"></span>独立 Reviewer 并发审计中...' },
  reject: { cls: 'is-reject', badge: '独立审计建议：直接拒绝（无价值 / 流水账）' },
  revise: { cls: 'is-running', badge: '独立审计建议：打回记忆 Agent 重整' },
  approve: { cls: 'is-approve', badge: '独立审计建议：通过（待人工确认入库）' },
});

let memoryRenderSeq = 0;

function isMemoryAutoRejectEnabled() {
  try {
    return localStorage.getItem('ha_mem_auto_reject') === '1';
  } catch {
    return false;
  }
}

function scopeLabel(scope) {
  if (scope === 'erp_skill') return 'ERP 流程与 Skill 优化';
  if (scope === 'project_memory') return '项目语义记忆';
  if (scope === 'global_memory') return '全局架构记忆';
  if (scope === 'user_preference') return '用户偏好';
  return scope || '记忆条目';
}

export function normalizePendingMemoryGroups(data, projectId = null) {
  const rawItems = Array.isArray(data?.items)
    ? data.items
    : (Array.isArray(data?.grouped) ? data.grouped.flatMap((g) => (Array.isArray(g.items) ? g.items : [])) : []);

  const filtered = projectId
    ? rawItems.filter((item) => item?.projectId === projectId && item?.scope === 'project_memory')
    : rawItems;

  const sorted = [...filtered].sort(
    (a, b) => Date.parse(b?.createdAt || '') - Date.parse(a?.createdAt || ''),
  );

  const byGroup = new Map();
  for (const item of sorted) {
    const scope = item.scope === 'project_memory'
      ? 'project_memory'
      : (item.scope === 'user_preference'
        ? 'user_preference'
        : (item.scope === 'erp_skill' ? 'erp_skill' : 'global_memory'));
    const projId = scope === 'project_memory' ? (item.projectId || 'global') : '';
    const projName = scope === 'project_memory' ? resolveProjectName(projId) : '';
    const groupKey = scope === 'project_memory' ? `project:${projId}` : scope;
    const groupName = scope === 'project_memory'
      ? projName
      : (scope === 'user_preference'
        ? '用户喜好与偏好'
        : (scope === 'erp_skill' ? 'ERP 流程与 Skill 优化' : '全局记忆'));
    if (!byGroup.has(groupKey)) {
      byGroup.set(groupKey, { key: groupKey, scope, projectId: projId, projectName: projName, group: groupName, items: [] });
    }
    byGroup.get(groupKey).items.push(item);
  }
  return Array.from(byGroup.values());
}

function normalizeStoredMemoryGroups(data, query = '') {
  const rawItems = Array.isArray(data?.items) ? data.items : [];
  const q = String(query || '').trim().toLowerCase();
  const filtered = q
    ? rawItems.filter((item) => (
      String(item.title || '').toLowerCase().includes(q)
      || String(item.content || '').toLowerCase().includes(q)
      || String(item.projectId || '').toLowerCase().includes(q)
      || String(item.sourceFile || '').toLowerCase().includes(q)
      || String(item.id || '').toLowerCase().includes(q)
    ))
    : rawItems;

  const byGroup = new Map();
  for (const item of filtered) {
    const scope = item.scope === 'project_memory'
      ? 'project_memory'
      : (item.scope === 'user_preference'
        ? 'user_preference'
        : (item.scope === 'erp_skill' ? 'erp_skill' : 'global_memory'));
    const projId = scope === 'project_memory' ? (item.projectId || 'global') : '';
    const projName = scope === 'project_memory' ? resolveProjectName(projId) : '';
    const groupKey = scope === 'project_memory' ? `project:${projId}` : scope;
    const groupName = scope === 'project_memory'
      ? projName
      : (scope === 'user_preference'
        ? '用户喜好与偏好'
        : (scope === 'erp_skill' ? 'ERP 流程与 Skill 优化' : '全局记忆'));
    if (!byGroup.has(groupKey)) {
      byGroup.set(groupKey, { key: groupKey, scope, projectId: projId, projectName: projName, group: groupName, items: [] });
    }
    byGroup.get(groupKey).items.push(item);
  }
  return Array.from(byGroup.values());
}

function formatRelativeTime(iso) {
  const ts = Date.parse(iso || '');
  if (!Number.isFinite(ts)) return '';
  const diffSec = Math.max(0, Math.round((Date.now() - ts) / 1000));
  if (diffSec < 60) return '刚刚';
  if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前`;
  if (diffSec < 86400) return `${Math.floor(diffSec / 3600)} 小时前`;
  return `${Math.floor(diffSec / 86400)} 天前`;
}

function computeMemoryRenderSignature(scopeKey, activeTab, selectedId, searchQuery, pendingGroups, storedGroups, autoReject, reconcileData, checkedIds = []) {
  const parts = [scopeKey, `tab:${activeTab}`, `sel:${selectedId || ''}`, `chk:${checkedIds.join(',')}`, `q:${searchQuery || ''}`, autoReject ? 'auto:1' : 'auto:0'];
  const run = reconcileData?.latestRun || null;
  if (run) {
    parts.push([
      'R',
      run.runId || '',
      run.status || '',
      run.summary || '',
      String(run.checkedCount ?? 0),
      String(run.conflictCount ?? 0),
      run.finishedAt || '',
    ].join('\u001f'));
  }
  for (const c of (reconcileData?.conflicts || [])) {
    parts.push([
      'C',
      c.id || '',
      c.status || '',
      c.severity || '',
      c.suggestion || '',
      c.ruleSource || '',
      c.linkedBugId || '',
      c.linkedTaskId || '',
      c.resolvedAt || '',
    ].join('\u001f'));
  }
  for (const g of pendingGroups) {
    parts.push(`PG:${g.group || ''}`);
    for (const item of (g.items || [])) {
      const ra = item.reviewAdvice || {};
      parts.push([
        item.id || item.candidateId || '',
        item.status || '',
        item.title || '',
        String(item.content || '').length,
        ra.status || '',
        ra.verdict || '',
        ra.updatedAt || '',
      ].join('\u001f'));
    }
  }
  for (const g of storedGroups) {
    parts.push(`SG:${g.group || ''}`);
    for (const item of (g.items || [])) {
      parts.push([item.id || '', item.title || '', String(item.content || '').length, item.sourceFile || ''].join('\u001f'));
    }
  }
  return parts.join('\u001e');
}

export function renderPendingMemoryGroupsHtml(groups) {
  if (!Array.isArray(groups) || groups.length === 0) return '';
  return groups.map((g) => {
    const items = Array.isArray(g.items) ? g.items : [];
    if (items.length === 0) return '';
    return `
      <section class="mem-proj-group">
        <div class="mem-group-head">
          <h4>${esc(g.group || '待审批记忆')}</h4>
          <span class="mem-count-pill">${items.length}</span>
        </div>
        <div class="mem-card-grid">
          ${items.map((item) => {
            const cid = item.id || item.candidateId || '';
            const raw = String(item.content || '').trim();
            const titleText = String(item.title || '未命名记忆提案').trim();
            return `<article class="mem-cand-row" data-mem-id="${esc(cid)}"><h5>${esc(titleText)}</h5><div class="md-body">${renderMarkdown(raw)}</div></article>`;
          }).join('')}
        </div>
      </section>
    `;
  }).join('');
}

function renderMemoryReconcileSectionHtml(reconcileData) {
  const run = reconcileData?.latestRun || null;
  const conflicts = Array.isArray(reconcileData?.conflicts) ? reconcileData.conflicts : [];
  const openConflicts = conflicts.filter((c) => c.status === 'open');
  const resolvedConflicts = conflicts.filter((c) => c.status !== 'open');
  if (!run && conflicts.length === 0) {
    return '';
  }
  const isRunning = run?.status === 'running';
  const runStatusBadge = isRunning
    ? '<span class="mem-reconcile-pill is-running"><span class="mem-review-dot"></span>核对中...</span>'
    : (openConflicts.length > 0
      ? `<span class="mem-reconcile-pill is-conflict">${openConflicts.length} 处冲突待裁决</span>`
      : '<span class="mem-reconcile-pill is-clean">已对齐 · 0 冲突</span>');
  const runMeta = run
    ? [
        run.checkedCount ? `已核对 ${run.checkedCount} 项` : '',
        run.finishedAt ? formatRelativeTime(run.finishedAt) : (run.startedAt ? formatRelativeTime(run.startedAt) : ''),
      ].filter(Boolean).join(' · ')
    : '';

  const renderConflictCard = (c) => {
    const sevClass = c.severity === 'high' ? 'is-high' : (c.severity === 'low' ? 'is-low' : 'is-medium');
    const sevText = c.severity === 'high' ? '高冲突' : (c.severity === 'low' ? '低冲突' : '中冲突');
    const sugText = c.suggestion === 'fix_code'
      ? '核对建议：修代码 · 报 Bug'
      : (c.suggestion === 'update_memory' ? '核对建议：修记忆规则' : '待人工裁决');
    const isOpen = c.status === 'open';
    const resolvedBadge = c.status === 'resolved_bug'
      ? `已裁决：修代码报 Bug${c.linkedBugId ? ` (${c.linkedBugId})` : ''}`
      : (c.status === 'resolved_memory'
        ? `已裁决：修记忆规则${c.linkedTaskId ? ` (${c.linkedTaskId})` : ''}`
        : '已忽略');
    return `
      <article class="mem-reconcile-card ${isOpen ? '' : 'is-resolved'}" data-reconcile-id="${esc(c.id)}">
        <header class="mem-reconcile-card-head">
          <div class="mem-reconcile-title-wrap">
            <span class="mem-sev-badge ${sevClass}">${sevText}</span>
            <h5 class="mem-cand-title">${esc(c.ruleSource || '已入库规则')}</h5>
          </div>
          <span class="mem-reconcile-sug">${esc(isOpen ? sugText : resolvedBadge)}</span>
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
              <button type="button" class="send-btn mem-btn" data-reconcile-resolve="${esc(c.id)}" data-reconcile-action="fix_code" title="以 Ontology 规则为准，自动在目标项目提 Bug 修复代码">修代码 · 报 Bug</button>
              <button type="button" class="subtle-btn mem-btn" data-reconcile-resolve="${esc(c.id)}" data-reconcile-action="update_memory" title="以当前代码现状为准，派发记忆 Agent 修订规则">修记忆规则</button>
              <button type="button" class="subtle-btn mem-btn" data-reconcile-resolve="${esc(c.id)}" data-reconcile-action="dismiss" title="忽略此条冲突">忽略</button>
            </div>
          </footer>
        ` : (c.resolutionNote ? `<div class="mem-reconcile-note-view">裁决备注：${esc(c.resolutionNote)}</div>` : '')}
      </article>
    `;
  };

  const openHtml = openConflicts.length > 0
    ? `<div class="mem-reconcile-list">${openConflicts.map(renderConflictCard).join('')}</div>`
    : '';
  const resolvedHtml = resolvedConflicts.length > 0
    ? `
      <details class="mem-detail-fold mem-reconcile-resolved-fold">
        <summary>已裁决冲突（${resolvedConflicts.length}）</summary>
        <div class="mem-reconcile-list" style="margin-top:8px;">${resolvedConflicts.map(renderConflictCard).join('')}</div>
      </details>
    `
    : '';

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
      ${openHtml}
      ${resolvedHtml}
    </section>
  `;
}

function renderMemoryItemRowHtml(item, selectedId, activeTab, checkedSet) {
  const itemId = item.id || item.candidateId || '';
  const isSel = itemId && itemId === selectedId;
  const isChecked = activeTab === 'pending' && itemId && checkedSet.has(itemId);
  const titleText = String(item.title || '未命名记忆').trim();
  const metaRight = activeTab === 'pending'
    ? formatRelativeTime(item.createdAt)
    : (item.sourceFile || '');
  const ra = item.reviewAdvice || null;
  const adviceTag = activeTab === 'pending' && ra
    ? `<span class="mem-list-tag ${ra.status === 'running' ? 'is-running' : (ra.verdict === 'reject' ? 'is-reject' : (ra.verdict === 'revise' ? 'is-running' : 'is-approve'))}">${ra.status === 'running' ? '审计中' : (ra.verdict === 'reject' ? '建议拒绝' : (ra.verdict === 'revise' ? '建议重整' : '建议通过'))}</span>`
    : '';
  const snippet = String(item.content || '').replace(/\s+/g, ' ').trim().slice(0, 72);
  return `
    <div class="mem-list-row ${isSel ? 'active' : ''}" data-mem-select="${esc(itemId)}" role="button" tabindex="0">
      <div class="mem-list-row-top">
        ${activeTab === 'pending' ? `<input type="checkbox" data-mem-check="${esc(itemId)}" ${isChecked ? 'checked' : ''} style="margin-right:6px;flex-shrink:0;" aria-label="选择记忆 ${esc(titleText)}" />` : ''}
        <span class="mem-list-row-title">${esc(titleText)}</span>
        ${adviceTag}
      </div>
      ${snippet ? `<div class="mem-list-row-snippet">${esc(snippet)}${snippet.length >= 72 ? '…' : ''}</div>` : ''}
      <div class="mem-list-row-meta">
        <span>${esc(scopeLabel(item.scope))}</span>
        <span>${esc(metaRight)}</span>
      </div>
    </div>
  `;
}

function renderMemoryListPaneHtml(groups, selectedId, activeTab, searchQuery, checkedSet = new Set(), isGlobalCenter = true) {
  const totalCount = groups.reduce((acc, g) => acc + (g.items?.length || 0), 0);
  const searchBar = activeTab === 'stored'
    ? `
      <div class="mem-search-wrap">
        <input type="search" class="mem-comment-input mem-search-input" data-mem-search="true" placeholder="筛选已入库记忆（标题 / 正文 / 项目）..." value="${esc(searchQuery || '')}" />
      </div>
    `
    : (totalCount > 0
      ? `
        <div class="mem-search-wrap" style="display:flex;align-items:center;justify-content:space-between;gap:8px;padding:6px 10px;border-bottom:1px solid rgba(255,255,255,0.08);">
          <label style="display:inline-flex;align-items:center;gap:6px;font-size:12px;cursor:pointer;">
            <input type="checkbox" data-mem-select-all="true" ${checkedSet.size > 0 && checkedSet.size === totalCount ? 'checked' : ''} />
            <span>批量选择 (${checkedSet.size})</span>
          </label>
          <span class="muted" style="font-size:11px;">每条独立并发审计</span>
        </div>
      `
      : '');

  if (!groups.length) {
    const emptyText = activeTab === 'pending'
      ? '当前范围暂无等待入库的记忆提案'
      : (searchQuery ? '未找到匹配的已入库记忆' : '当前范围暂无已入库记忆');
    return `${searchBar}<div class="msg system" style="margin:12px;">${emptyText}</div>`;
  }

  // Single-project Memory Center: keep concise single-level list
  if (!isGlobalCenter) {
    return `
      ${searchBar}
      ${groups.map((g) => `
        <div class="mem-list-group">
          <div class="mem-list-group-head">
            <span>${esc(g.group)}</span>
            <span class="mem-count-pill">${g.items.length}</span>
          </div>
          ${(g.items || []).map((item) => renderMemoryItemRowHtml(item, selectedId, activeTab, checkedSet)).join('')}
        </div>
      `).join('')}
    `;
  }

  // Global Control Center Memory Center: 4 progressive hierarchical sections
  // 1) ERP 流程与 Skill 优化 2) 全局记忆（跨项目） 3) 用户喜好与偏好 4) 项目记忆（按项目递进分组）
  const erpItems = groups.filter((g) => g.scope === 'erp_skill').flatMap((g) => g.items || []);
  const globalItems = groups.filter((g) => g.scope === 'global_memory').flatMap((g) => g.items || []);
  const prefItems = groups.filter((g) => g.scope === 'user_preference').flatMap((g) => g.items || []);
  const projectGroups = groups
    .filter((g) => g.scope === 'project_memory')
    .sort((a, b) => String(a.projectName || a.group).localeCompare(String(b.projectName || b.group)));
  const projectTotal = projectGroups.reduce((acc, g) => acc + (g.items?.length || 0), 0);

  const renderTopSection = (title, count, bodyHtml, defaultOpen) => `
    <details class="mem-tree-section" ${defaultOpen ? 'open' : ''}>
      <summary class="mem-tree-section-head">
        <span class="mem-tree-title"><span class="mem-tree-caret">▸</span>${esc(title)}</span>
        <span class="mem-count-pill">${count}</span>
      </summary>
      <div class="mem-tree-section-body">
        ${count > 0 ? bodyHtml : '<div class="mem-tree-empty">暂无条目</div>'}
      </div>
    </details>
  `;

  const erpHtml = renderTopSection(
    'ERP 流程与 Skill 优化',
    erpItems.length,
    erpItems.map((item) => renderMemoryItemRowHtml(item, selectedId, activeTab, checkedSet)).join(''),
    erpItems.length > 0,
  );
  const globalHtml = renderTopSection(
    '全局记忆（全项目）',
    globalItems.length,
    globalItems.map((item) => renderMemoryItemRowHtml(item, selectedId, activeTab, checkedSet)).join(''),
    globalItems.length > 0,
  );
  const prefHtml = renderTopSection(
    '用户喜好与偏好',
    prefItems.length,
    prefItems.map((item) => renderMemoryItemRowHtml(item, selectedId, activeTab, checkedSet)).join(''),
    prefItems.length > 0,
  );
  const projectsInnerHtml = projectGroups.map((pg) => {
    const hasSelected = (pg.items || []).some((it) => (it.id || it.candidateId) === selectedId);
    return `
      <details class="mem-tree-project" ${hasSelected || projectGroups.length <= 3 ? 'open' : ''}>
        <summary class="mem-tree-project-head">
          <span class="mem-tree-title"><span class="mem-tree-caret">▸</span>${esc(pg.projectName || pg.group)}</span>
          <span class="mem-count-pill">${pg.items.length}</span>
        </summary>
        <div class="mem-tree-project-body">
          ${(pg.items || []).map((item) => renderMemoryItemRowHtml(item, selectedId, activeTab, checkedSet)).join('')}
        </div>
      </details>
    `;
  }).join('');
  const projectsHtml = renderTopSection(
    `项目记忆（${projectGroups.length} 个项目）`,
    projectTotal,
    projectsInnerHtml,
    projectTotal > 0,
  );

  return `
    ${searchBar}
    <div class="mem-tree-root">
      ${erpHtml}
      ${globalHtml}
      ${prefHtml}
      ${projectsHtml}
    </div>
  `;
}

function renderMemoryPreviewPaneHtml(flatItems, selectedIdx, activeTab) {
  if (!flatItems.length || selectedIdx < 0 || selectedIdx >= flatItems.length) {
    return `
      <div class="msg system" style="margin:16px;">
        ${activeTab === 'pending'
          ? '选择左侧等待入库的记忆提案即可预览完整内容，或切换到「已入库记忆」按顺序浏览历史记忆。'
          : '选择左侧已入库记忆即可预览完整内容，支持点击「上一条 / 下一条」连续翻阅。'}
      </div>
    `;
  }

  const item = flatItems[selectedIdx];
  const cid = item.id || item.candidateId || '';
  const raw = String(item.content || '').trim();
  const titleText = String(item.title || '未命名记忆').trim();
  const projLabel = item.projectId ? resolveProjectName(item.projectId) : '';
  const copyPayload = raw ? `${titleText}\n\n${raw}` : titleText;
  const hasPrev = selectedIdx > 0;
  const hasNext = selectedIdx < flatItems.length - 1;
  const isPending = activeTab === 'pending';

  const metaPills = [
    `<span class="mem-meta-chip is-scope">${esc(scopeLabel(item.scope))}</span>`,
    item.targetSkill ? `<span class="mem-meta-chip is-mono">目标 Skill：${esc(item.targetSkill)}</span>` : '',
    item.scope === 'erp_skill' && item.targetFile ? `<span class="mem-meta-chip is-mono">审批后更新：${esc(item.targetFile)}</span>` : '',
    projLabel ? `<span class="mem-meta-chip">项目：${esc(projLabel)}</span>` : '',
    isPending
      ? '<span class="mem-meta-chip is-pending">等待入库</span>'
      : '<span class="mem-meta-chip is-stored">已入库</span>',
    item.sourceFile ? `<span class="mem-meta-chip is-mono">${esc(item.sourceFile)}</span>` : '',
    item.createdAt ? `<span class="mem-meta-chip">${esc(formatRelativeTime(item.createdAt))}</span>` : '',
    cid ? `<span class="mem-meta-chip is-mono">${esc(cid)}</span>` : '',
  ].filter(Boolean).join('');

  const ra = isPending ? (item.reviewAdvice || null) : null;
  const isReviewRunning = ra?.status === 'running';
  const canApproveMem = isOpEnabled(item, 'human_approve', isPending);
  const canRejectMem = isOpEnabled(item, 'human_reject', isPending);
  const reviewAdviceHtml = ra ? (() => {
    const metaKey = ra.status === 'running' ? 'running' : (ra.verdict || 'approve');
    const { cls, badge } = resolveStatusMeta(metaKey, REVIEW_ADVICE_META, REVIEW_ADVICE_META.approve);
    const quickActionsHtml = ra.status === 'running'
      ? ''
      : (ra.verdict === 'revise'
          ? `<div class="mem-decision-row" style="margin-top:8px;">
              <button type="button" class="send-btn mem-btn" data-apply-audit-revise="${esc(cid)}">按审计建议打回重整</button>
              ${canRejectMem ? `<button type="button" class="subtle-btn danger-btn mem-btn" data-remove-mem="${esc(cid)}">直接拒绝</button>` : ''}
            </div>`
          : (ra.verdict === 'reject'
              ? `<div class="mem-decision-row" style="margin-top:8px;">
                  ${canRejectMem ? `<button type="button" class="subtle-btn danger-btn mem-btn" data-remove-mem="${esc(cid)}">按审计建议直接拒绝</button>` : ''}
                  <button type="button" class="subtle-btn mem-btn" data-apply-audit-revise="${esc(cid)}">按审计建议打回重整</button>
                </div>`
              : `<div class="mem-decision-row" style="margin-top:8px;">
                  ${canApproveMem ? `<button type="button" class="send-btn mem-btn" data-approve-mem="${esc(cid)}">按审计建议批准入库</button>` : ''}
                  <button type="button" class="subtle-btn mem-btn" data-apply-audit-revise="${esc(cid)}">按审计建议打回重整</button>
                </div>`));
    return `
      <div class="mem-review-advice ${cls}">
        <div class="mem-review-head">
          <span class="mem-review-badge">${badge}</span>
        </div>
        ${ra.reason ? `<div class="mem-review-body md-body">${renderMarkdown(String(ra.reason))}</div>` : ''}
        <textarea class="mem-audit-reason-source" hidden readonly aria-hidden="true">${esc(String(ra.reason || ''))}</textarea>
        ${quickActionsHtml}
      </div>
    `;
  })() : '';

  const pendingActionsHtml = isPending
    ? `
      <footer class="mem-actions mem-preview-actions">
        <div class="mem-comment-row">
          <input type="text" class="mem-comment-input" placeholder="修改意见（打回重整时必填）..." />
          <button type="button" class="subtle-btn mem-btn" data-revise-mem="${esc(cid)}">打回重整</button>
        </div>
        <div class="mem-decision-row">
          ${canApproveMem ? `<button type="button" class="send-btn mem-btn" data-approve-mem="${esc(cid)}">${item.scope === 'erp_skill' ? '批准并更新 Skill 文档' : '批准入库'}</button>` : ''}
          ${canRejectMem ? `<button type="button" class="subtle-btn danger-btn mem-btn" data-remove-mem="${esc(cid)}">拒绝</button>` : ''}
          <button type="button" class="subtle-btn mem-btn" data-review-mem="${esc(cid)}" ${isReviewRunning ? 'disabled' : ''} title="在目标项目内启动独立只读 Reviewer 核查事实与价值">${isReviewRunning ? '审计中...' : '独立审计'}</button>
          <button type="button" class="subtle-btn mem-btn" data-copy-mem="${esc(cid)}" title="复制完整记忆文本">复制</button>
        </div>
      </footer>
    `
    : `
      <footer class="mem-actions mem-preview-actions">
        <div class="mem-decision-row" style="justify-content:space-between;width:100%;">
          <span class="task-meta">已归档至 ~/.humanagent/memory/${esc(item.sourceFile || '')}</span>
          <button type="button" class="subtle-btn mem-btn" data-copy-mem="${esc(cid)}" title="复制完整记忆文本">复制全文</button>
        </div>
      </footer>
    `;

  return `
    <article class="mem-preview-card mem-cand-row" data-mem-id="${esc(cid)}">
      <div class="mem-preview-nav">
        <span class="mem-preview-pos">第 ${selectedIdx + 1} / 共 ${flatItems.length} 条</span>
        <div class="mem-preview-step-btns">
          <button type="button" class="subtle-btn mem-btn" data-mem-step="-1" ${hasPrev ? '' : 'disabled'}>← 上一条</button>
          <button type="button" class="subtle-btn mem-btn" data-mem-step="1" ${hasNext ? '' : 'disabled'}>下一条 →</button>
        </div>
      </div>
      <header class="mem-preview-head">
        <h4 class="mem-preview-title">${esc(titleText)}</h4>
        <div class="mem-preview-meta-row">${metaPills}</div>
      </header>
      <div class="mem-preview-body md-body">${renderMarkdown(raw || '_（无正文内容）_')}</div>
      ${reviewAdviceHtml}
      <textarea class="mem-copy-source" hidden readonly aria-hidden="true">${esc(copyPayload)}</textarea>
      ${pendingActionsHtml}
    </article>
  `;
}

export async function renderMemoryApprovalsView(containerEl, projectId, forceRedraw = false) {
  const seq = ++memoryRenderSeq;
  const scopeKey = projectId ? `proj:${projectId}` : 'global';
  const sameScopeRendered = Boolean(containerEl.querySelector('.mem-approvals-root'))
    && containerEl.dataset.memViewScope === scopeKey;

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
  if (seq !== memoryRenderSeq || state.viewMode !== 'memory-approvals') {
    return;
  }

  const pendingGroups = normalizePendingMemoryGroups(pendingData, projectId);
  const pendingFlat = pendingGroups.flatMap((g) => g.items || []);
  const pendingTotal = pendingFlat.length;

  const searchQuery = String(state.memoryCenterSearch || '');
  const storedGroups = normalizeStoredMemoryGroups(storedData, searchQuery);
  const storedFlat = storedGroups.flatMap((g) => g.items || []);
  const storedTotal = Number(storedData?.total ?? (Array.isArray(storedData?.items) ? storedData.items.length : 0));

  // Default to 'pending' when there are pending items, otherwise 'stored' if user hasn't picked a tab yet
  if (!state.memoryCenterTab || (state.memoryCenterTab !== 'pending' && state.memoryCenterTab !== 'stored')) {
    state.memoryCenterTab = pendingTotal > 0 ? 'pending' : 'stored';
  }
  const activeTab = state.memoryCenterTab;
  const activeGroups = activeTab === 'pending' ? pendingGroups : storedGroups;
  const activeFlat = activeTab === 'pending' ? pendingFlat : storedFlat;

  const selectedKeyField = activeTab === 'pending' ? 'selectedPendingMemoryId' : 'selectedStoredMemoryId';
  let selectedId = state[selectedKeyField] || '';
  if (!selectedId || !activeFlat.some((it) => (it.id || it.candidateId) === selectedId)) {
    selectedId = activeFlat.length > 0 ? (activeFlat[0].id || activeFlat[0].candidateId || '') : '';
    state[selectedKeyField] = selectedId;
  }
  const selectedIdx = activeFlat.findIndex((it) => (it.id || it.candidateId) === selectedId);
  state.lastMemoryCenterFlatIds = activeFlat.map((it) => it.id || it.candidateId || '').filter(Boolean);

  if (!(state.selectedMemoryReviewIds instanceof Set)) {
    state.selectedMemoryReviewIds = new Set();
  }
  const pendingIdSet = new Set(pendingFlat.map((it) => it.id || it.candidateId || '').filter(Boolean));
  for (const oldId of Array.from(state.selectedMemoryReviewIds)) {
    if (!pendingIdSet.has(oldId)) state.selectedMemoryReviewIds.delete(oldId);
  }
  const checkedIds = Array.from(state.selectedMemoryReviewIds).sort();

  const autoReject = isMemoryAutoRejectEnabled();
  const nextSig = computeMemoryRenderSignature(
    scopeKey,
    activeTab,
    selectedId,
    searchQuery,
    pendingGroups,
    storedGroups,
    autoReject,
    reconcileData,
    checkedIds,
  );
  const stillSameScope = Boolean(containerEl.querySelector('.mem-approvals-root'))
    && containerEl.dataset.memViewScope === scopeKey;

  if (!forceRedraw && stillSameScope && containerEl.dataset.memRenderSig === nextSig) {
    return;
  }
  if (!forceRedraw && stillSameScope && deferIfEditing(containerEl, () => { void renderMemoryApprovalsView(containerEl, projectId, false); })) {
    return;
  }

  const prevListScroll = stillSameScope ? (containerEl.querySelector('.mem-center-list')?.scrollTop || 0) : 0;
  const prevPreviewScroll = stillSameScope ? (containerEl.querySelector('.mem-center-preview')?.scrollTop || 0) : 0;
  const searchFocused = document.activeElement?.matches?.('input[data-mem-search]');

  const openConflictCount = Number(reconcileData?.openCount || 0);
  const isReconciling = reconcileData?.latestRun?.status === 'running';
  const label = projectId ? ` · ${resolveProjectName(projectId)}` : '（全局）';

  const headerHtml = `
    <div class="history-head mem-center-head">
      <div>
        <h3 style="margin:0;font-size:16px;">记忆中心${esc(label)}</h3>
        <div class="task-meta">等待入库 ${pendingTotal} 条 · 已入库 ${storedTotal} 条 · 核对冲突 ${openConflictCount} 处</div>
      </div>
      <div class="mem-head-actions">
        <button type="button" class="subtle-btn" data-run-memory-reconcile="true" ${isReconciling ? 'disabled' : ''} title="将已入库的 Ontology 与记忆规则和当前代码现状逐条比对，列出冲突交由人工裁决">${isReconciling ? '记忆核对中...' : '记忆核对'}</button>
        <button type="button" class="subtle-btn mem-auto-toggle ${autoReject ? 'is-on' : ''}" data-toggle-mem-auto-review="true" title="开启后：独立审计判定拒绝将自动拒绝；判定通过仍保留待人工确认入库">Auto 拒绝：${autoReject ? '开' : '关'}</button>
        ${activeTab === 'pending' && checkedIds.length > 0 ? `<button type="button" class="send-btn" data-review-selected-mem="true" title="并发派发独立 Memory Review 审计已勾选的 ${checkedIds.length} 条记忆">并发审计已选 (${checkedIds.length})</button>` : ''}
        ${activeTab === 'pending' && pendingTotal > 0 ? '<button type="button" class="subtle-btn" data-review-all-mem="true" title="对当前列表全部待审记忆并发发起独立 Memory Review 审计">全部并发审计</button>' : ''}
        <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
      </div>
    </div>
    <div class="mem-center-tabs" role="tablist" aria-label="记忆中心分类">
      <button type="button" role="tab" aria-selected="${activeTab === 'pending'}" class="mem-tab-btn ${activeTab === 'pending' ? 'active' : ''}" data-mem-tab="pending">
        等待入库 <span class="mem-count-pill">${pendingTotal}</span>
      </button>
      <button type="button" role="tab" aria-selected="${activeTab === 'stored'}" class="mem-tab-btn ${activeTab === 'stored' ? 'active' : ''}" data-mem-tab="stored">
        已入库记忆 <span class="mem-count-pill">${storedTotal}</span>
      </button>
    </div>
  `;

  const reconcileHtml = renderMemoryReconcileSectionHtml(reconcileData);
  const splitHtml = `
    <div class="mem-center-split">
      <aside class="mem-center-list" aria-label="记忆列表">
        ${renderMemoryListPaneHtml(activeGroups, selectedId, activeTab, searchQuery, state.selectedMemoryReviewIds, !projectId)}
      </aside>
      <section class="mem-center-preview" aria-label="记忆详情预览">
        ${renderMemoryPreviewPaneHtml(activeFlat, selectedIdx, activeTab)}
      </section>
    </div>
  `;

  const doRender = () => {
    containerEl.innerHTML = `<div class="mem-approvals-root mem-center-root">${headerHtml}${reconcileHtml}${splitHtml}</div>`;
  };
  if (stillSameScope) {
    withPreservedScroll(containerEl, doRender);
  } else {
    doRender();
  }
  containerEl.dataset.memViewScope = scopeKey;
  containerEl.dataset.memRenderSig = nextSig;
  if (searchFocused) {
    const inp = containerEl.querySelector('input[data-mem-search]');
    if (inp) {
      inp.focus();
      const len = inp.value.length;
      inp.setSelectionRange(len, len);
    }
  }
}
