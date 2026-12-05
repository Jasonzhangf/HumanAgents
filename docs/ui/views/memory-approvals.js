import { apiClient } from '../api/client.js';
import { resolveProjectName } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';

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

  const filtered = projectId
    ? rawItems.filter((item) => item?.projectId === projectId)
    : rawItems;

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

export function renderPendingMemoryGroupsHtml(groups) {
  if (!Array.isArray(groups) || groups.length === 0) return '';
  return groups.map((g) => {
    const groupTitle = g.group || g.projectName || '待审批记忆';
    const items = Array.isArray(g.items)
      ? g.items
      : (Array.isArray(g.categories) ? g.categories.flatMap((c) => c.items || []) : []);
    if (items.length === 0) return '';
    return `
      <div class="sub-card mem-proj-group">
        <div class="ctx-head">
          <strong>${esc(groupTitle)}</strong>
          <span class="task-meta">${items.length} 条待审</span>
        </div>
        <div class="mem-cat-block">
          ${items.map((item) => {
            const cid = item.id || item.candidateId || '';
            const raw = String(item.content || '').trim();
            const firstLines = raw.split('\n').slice(0, 6).join('\n');
            const isLong = raw.length > 320 || raw.split('\n').length > 6;
            const previewMd = isLong ? `${firstLines.slice(0, 320)}…` : raw;
            const taskId = item.taskId || item.sourceTaskId || '';
            const projLabel = item.projectId ? resolveProjectName(item.projectId) : '';
            const sourceMeta = [
              cid ? `ID ${cid}` : '',
              item.scope ? scopeLabel(item.scope) : '',
              projLabel ? `项目 ${projLabel}` : '',
              taskId ? `来源 ${taskId}` : '',
              item.createdAt ? new Date(item.createdAt).toLocaleString() : '',
            ].filter(Boolean).join(' · ');
            return `
              <div class="mem-cand-row" data-mem-id="${esc(cid)}">
                <div class="mem-cand-head">
                  <span class="mem-cand-title">${esc(item.title || cid || '未命名记忆提案')}</span>
                  <span class="task-meta">${esc(sourceMeta)}</span>
                </div>
                <div class="mem-cand-preview md-body">${renderMarkdown(previewMd)}</div>
                ${isLong ? `<details class="mem-detail-fold"><summary>展开完整详情（${raw.length} 字符）</summary><div class="md-body" style="margin-top:6px;">${renderMarkdown(raw)}</div></details>` : ''}
                <div class="mem-actions">
                  <button type="button" class="send-btn mem-btn" data-approve-mem="${esc(cid)}">审批入库</button>
                  <button type="button" class="subtle-btn mem-btn" data-remove-mem="${esc(cid)}">拒绝并移除</button>
                </div>
              </div>
            `;
          }).join('')}
        </div>
      </div>
    `;
  }).join('');
}

export async function renderMemoryApprovalsView(containerEl, projectId) {
  containerEl.innerHTML = '<div class="msg system">加载待审批记忆...</div>';
  const data = await apiClient.getMemoryPending(projectId);
  const groups = normalizePendingMemoryGroups(data, projectId);
  const total = groups.reduce((acc, g) => acc + g.items.length, 0);
  const label = projectId ? ` · ${resolveProjectName(projectId)}` : '（全局）';
  const headerHtml = `
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">记忆审批中心${esc(label)}</h3>
        <div class="task-meta">共 ${total} 条待审批记忆提案（按时间倒序排列，逐项审计后点击「审批入库」或「拒绝并移除」）</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>
  `;
  const bodyHtml = total === 0
    ? '<div class="msg system">当前范围暂无待审批记忆提案</div>'
    : `<div class="history-list">${renderPendingMemoryGroupsHtml(groups)}</div>`;
  containerEl.innerHTML = headerHtml + bodyHtml;
}
