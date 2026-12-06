/**
 * Views layer: sole owner of memory approval and reconciliation presentation.
 * Exports normalization, pending group markup, and renderMemoryApprovalsView.
 */

import { apiClient } from '../api/client.js';
import { state, resolveProjectName } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';

let memoryRenderSeq = 0;

function isMemoryAutoRejectEnabled() {
  try {
    return localStorage.getItem('ha_mem_auto_reject') === '1';
  } catch {
    return false;
  }
}

function computeMemoryRenderSignature(scopeKey, groups, autoReject, reconcileData) {
  const parts = [scopeKey, autoReject ? 'auto:1' : 'auto:0'];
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
      c.ruleSummary || '',
      c.realitySummary || '',
      c.linkedBugId || '',
      c.linkedTaskId || '',
      c.resolvedAt || '',
    ].join('\u001f'));
  }
  for (const g of groups) {
    parts.push(`G:${g.group || ''}`);
    for (const item of (g.items || [])) {
      const ra = item.reviewAdvice || {};
      parts.push([
        item.id || item.candidateId || '',
        item.status || '',
        item.title || '',
        item.content || '',
        item.createdAt || '',
        ra.status || '',
        ra.verdict || '',
        ra.reason || '',
        ra.updatedAt || '',
      ].join('\u001f'));
    }
  }
  return parts.join('\u001e');
}

function scopeLabel(scope) {
  if (scope === 'project_memory') return '项目语义记忆';
  if (scope === 'global_memory') return '全局架构记忆';
  if (scope === 'user_preference') return '用户偏好';
  return scope || '待审记忆';
}

export function normalizePendingMemoryGroups(data, projectId = null) {
  const rawItems = Array.isArray(data?.items)
    ? data.items
    : (Array.isArray(data?.grouped) ? data.grouped.flatMap((g) => (Array.isArray(g.items) ? g.items : [])) : []);

  const defaultGlobalProjId = state.globalProjects?.[0]?.id || '';
  const filtered = projectId
    ? rawItems.filter((item) => item?.projectId === projectId && item?.scope === 'project_memory')
    : rawItems.filter((item) => item?.scope !== 'project_memory' || !item?.projectId || (defaultGlobalProjId && item.projectId === defaultGlobalProjId));

  const sorted = [...filtered].sort(
    (a, b) => Date.parse(b?.createdAt || '') - Date.parse(a?.createdAt || ''),
  );

  const byGroup = new Map();
  for (const item of sorted) {
    const groupName = item.scope === 'project_memory'
      ? `项目记忆 · ${resolveProjectName(item.projectId)}`
      : (item.scope === 'user_preference' ? '用户喜好与偏好' : '全局记忆');
    if (!byGroup.has(groupName)) {
      byGroup.set(groupName, { group: groupName, items: [] });
    }
    byGroup.get(groupName).items.push(item);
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

export function renderPendingMemoryGroupsHtml(groups) {
  if (!Array.isArray(groups) || groups.length === 0) return '';
  return groups.map((g) => {
    const groupTitle = g.group || g.projectName || '待审批记忆';
    const items = Array.isArray(g.items)
      ? g.items
      : (Array.isArray(g.categories) ? g.categories.flatMap((c) => c.items || []) : []);
    if (items.length === 0) return '';
    return `
      <section class="mem-proj-group">
        <div class="mem-group-head">
          <h4>${esc(groupTitle)}</h4>
          <span class="mem-count-pill">${items.length}</span>
        </div>
        <div class="mem-card-grid">
          ${items.map((item) => {
            const cid = item.id || item.candidateId || '';
            const raw = String(item.content || '').trim();
            const taskId = item.taskId || item.sourceTaskId || '';
            const projLabel = item.projectId ? resolveProjectName(item.projectId) : '';
            const relTime = formatRelativeTime(item.createdAt);
            const hoverDetails = [
              cid ? `ID: ${cid}` : '',
              projLabel ? `项目: ${projLabel}` : '',
              taskId ? `来源: ${taskId}` : '',
              item.createdAt ? new Date(item.createdAt).toLocaleString() : '',
            ].filter(Boolean).join(' · ');
            const titleText = String(item.title || '未命名记忆提案').trim();
            const copyPayload = raw ? `${titleText}\n\n${raw}` : titleText;
            const ra = item.reviewAdvice || null;
            const isReviewRunning = ra?.status === 'running';
            const reviewAdviceHtml = ra ? (() => {
              const cls = ra.status === 'running'
                ? 'is-running'
                : (ra.verdict === 'reject' ? 'is-reject' : 'is-approve');
              const badge = ra.status === 'running'
                ? '<span class="mem-review-dot"></span>独立 Reviewer 审计中...'
                : (ra.verdict === 'reject'
                    ? '独立审计建议：拒绝'
                    : '独立审计建议：通过（待人工确认入库）');
              return `
                <div class="mem-review-advice ${cls}">
                  <div class="mem-review-head">
                    <span class="mem-review-badge">${badge}</span>
                  </div>
                  ${ra.reason ? `<div class="mem-review-body md-body">${renderMarkdown(String(ra.reason))}</div>` : ''}
                </div>
              `;
            })() : '';
            return `
              <article class="mem-cand-row" data-mem-id="${esc(cid)}">
                <header class="mem-cand-head">
                  <h5 class="mem-cand-title">${esc(titleText)}</h5>
                  <span class="mem-cand-meta" title="${esc(hoverDetails)}">${esc([scopeLabel(item.scope), relTime].filter(Boolean).join(' · '))}</span>
                </header>
                <div class="mem-cand-body md-body">${renderMarkdown(raw)}</div>
                ${reviewAdviceHtml}
                <textarea class="mem-copy-source" hidden readonly aria-hidden="true">${esc(copyPayload)}</textarea>
                <footer class="mem-actions">
                  <div class="mem-comment-row">
                    <input type="text" class="mem-comment-input" placeholder="修改意见..." />
                    <button type="button" class="subtle-btn mem-btn" data-revise-mem="${esc(cid)}">打回重整</button>
                  </div>
                  <div class="mem-decision-row">
                    <button type="button" class="send-btn mem-btn" data-approve-mem="${esc(cid)}">入库</button>
                    <button type="button" class="subtle-btn mem-btn" data-remove-mem="${esc(cid)}">拒绝</button>
                    <button type="button" class="subtle-btn mem-btn" data-review-mem="${esc(cid)}" ${isReviewRunning ? 'disabled' : ''} title="在目标项目内启动独立只读 Reviewer 核查事实与价值">${isReviewRunning ? '审计中...' : '独立审计'}</button>
                    <button type="button" class="subtle-btn mem-btn" data-copy-mem="${esc(cid)}" title="复制完整记忆文本">复制</button>
                  </div>
                </footer>
              </article>
            `;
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
        <div style="display:flex;align-items:center;gap:8px;">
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

export async function renderMemoryApprovalsView(containerEl, projectId) {
  const seq = ++memoryRenderSeq;
  const scopeKey = projectId ? `proj:${projectId}` : 'global';
  const sameScopeRendered = Boolean(containerEl.querySelector('.mem-approvals-root'))
    && containerEl.dataset.memViewScope === scopeKey;

  if (!sameScopeRendered) {
    containerEl.innerHTML = '<div class="msg system">加载待审批记忆...</div>';
    containerEl.dataset.memViewScope = scopeKey;
    delete containerEl.dataset.memRenderSig;
  }

  const [data, reconcileData] = await Promise.all([
    apiClient.getMemoryPending(projectId),
    apiClient.getMemoryReconcile(projectId),
  ]);
  if (seq !== memoryRenderSeq || state.viewMode !== 'memory-approvals') {
    return;
  }

  const groups = normalizePendingMemoryGroups(data, projectId);
  const autoReject = isMemoryAutoRejectEnabled();
  const nextSig = computeMemoryRenderSignature(scopeKey, groups, autoReject, reconcileData);
  const stillSameScope = Boolean(containerEl.querySelector('.mem-approvals-root'))
    && containerEl.dataset.memViewScope === scopeKey;

  if (stillSameScope && containerEl.dataset.memRenderSig === nextSig) {
    return;
  }

  const prevScrollTop = stillSameScope ? containerEl.scrollTop : 0;
  const openDetailIds = new Set(
    stillSameScope
      ? Array.from(containerEl.querySelectorAll('.mem-cand-row[data-mem-id] details.mem-detail-fold[open]'))
          .map((d) => d.closest('.mem-cand-row')?.getAttribute('data-mem-id'))
          .filter(Boolean)
      : [],
  );

  const total = groups.reduce((acc, g) => acc + g.items.length, 0);
  const openConflictCount = Number(reconcileData?.openCount || 0);
  const isReconciling = reconcileData?.latestRun?.status === 'running';
  const label = projectId ? ` · ${resolveProjectName(projectId)}` : '（全局）';
  const headerHtml = `
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">记忆审批${esc(label)}</h3>
        <div class="task-meta">共 ${total} 条待审批 · ${openConflictCount} 处核对冲突 · 独立审计：拒绝可自动，通过需人工确认</div>
      </div>
      <div class="mem-head-actions">
        <button type="button" class="subtle-btn" data-run-memory-reconcile="true" ${isReconciling ? 'disabled' : ''} title="将已入库的 Ontology 与记忆规则和当前代码现状逐条比对，列出冲突交由人工裁决">${isReconciling ? '记忆核对中...' : '记忆核对'}</button>
        <button type="button" class="subtle-btn mem-auto-toggle ${autoReject ? 'is-on' : ''}" data-toggle-mem-auto-review="true" title="开启后：独立审计判定拒绝将自动拒绝；判定通过仍保留待人工确认入库">Auto 拒绝：${autoReject ? '开' : '关'}</button>
        ${total > 0 ? '<button type="button" class="subtle-btn" data-review-all-mem="true" title="对当前列表全部待审记忆发起独立 Reviewer 审计">全部独立审计</button>' : ''}
        <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
      </div>
    </div>
  `;
  const reconcileHtml = renderMemoryReconcileSectionHtml(reconcileData);
  const pendingHtml = total === 0
    ? (reconcileHtml ? '' : '<div class="msg system">当前范围暂无待审批记忆提案，点击右上角「记忆核对」可核查已入库 Ontology 与现状是否冲突</div>')
    : `<div class="history-list">${renderPendingMemoryGroupsHtml(groups)}</div>`;
  containerEl.innerHTML = `<div class="mem-approvals-root">${headerHtml}${reconcileHtml}${pendingHtml}</div>`;
  containerEl.dataset.memViewScope = scopeKey;
  containerEl.dataset.memRenderSig = nextSig;

  if (openDetailIds.size > 0) {
    for (const row of containerEl.querySelectorAll('.mem-cand-row[data-mem-id]')) {
      const cid = row.getAttribute('data-mem-id');
      if (cid && openDetailIds.has(cid)) {
        const fold = row.querySelector('details.mem-detail-fold');
        if (fold) fold.open = true;
      }
    }
  }
  if (stillSameScope) {
    containerEl.scrollTop = prevScrollTop;
  }
}
