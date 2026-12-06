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

function computeMemoryRenderSignature(scopeKey, groups, autoReject) {
  const parts = [scopeKey, autoReject ? 'auto:1' : 'auto:0'];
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

  const data = await apiClient.getMemoryPending(projectId);
  if (seq !== memoryRenderSeq || state.viewMode !== 'memory-approvals') {
    return;
  }

  const groups = normalizePendingMemoryGroups(data, projectId);
  const autoReject = isMemoryAutoRejectEnabled();
  const nextSig = computeMemoryRenderSignature(scopeKey, groups, autoReject);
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
  const label = projectId ? ` · ${resolveProjectName(projectId)}` : '（全局）';
  const headerHtml = `
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">记忆审批${esc(label)}</h3>
        <div class="task-meta">共 ${total} 条待审批 · 独立审计：拒绝可自动，通过需人工确认</div>
      </div>
      <div class="mem-head-actions">
        <button type="button" class="subtle-btn mem-auto-toggle ${autoReject ? 'is-on' : ''}" data-toggle-mem-auto-review="true" title="开启后：独立审计判定拒绝将自动拒绝；判定通过仍保留待人工确认入库">Auto 拒绝：${autoReject ? '开' : '关'}</button>
        ${total > 0 ? '<button type="button" class="subtle-btn" data-review-all-mem="true" title="对当前列表全部待审记忆发起独立 Reviewer 审计">全部独立审计</button>' : ''}
        <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
      </div>
    </div>
  `;
  const bodyHtml = total === 0
    ? '<div class="msg system">当前范围暂无待审批记忆提案</div>'
    : `<div class="history-list">${renderPendingMemoryGroupsHtml(groups)}</div>`;
  containerEl.innerHTML = `<div class="mem-approvals-root">${headerHtml}${bodyHtml}</div>`;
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
