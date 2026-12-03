import { apiClient } from '../api/client.js';
import { resolveProjectName } from '../state/store.js';
import { esc } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';

export function renderPendingMemoryGroupsHtml(groups) {
  if (!Array.isArray(groups) || groups.length === 0) return '';
  return groups.map((g) => `
    <div class="sub-card mem-proj-group">
      <div class="ctx-head">
        <strong>待审批记忆 · ${esc(g.projectName)}</strong>
        <span class="task-meta">${g.totalPending || 0} 条待审</span>
      </div>
      ${(g.categories || []).map((cat) => `
        <div class="mem-cat-block">
          <div class="task-meta">分类：${esc(cat.categoryLabel || cat.category)}</div>
          ${(cat.items || []).map((item) => {
            const raw = String(item.content || '').trim();
            const firstLines = raw.split('\n').slice(0, 4).join('\n');
            const isLong = raw.length > 220 || raw.split('\n').length > 4;
            const previewMd = isLong ? `${firstLines.slice(0, 220)}…` : raw;
            const sourceMeta = [item.sourceTaskId ? `来源任务 ${item.sourceTaskId}` : '', item.createdAt ? new Date(item.createdAt).toLocaleString() : ''].filter(Boolean).join(' · ');
            return `
            <div class="mem-cand-row" data-mem-id="${esc(item.candidateId)}">
              <div class="mem-cand-head">
                <span class="mem-cand-title">${esc(item.title)}</span>
                <span class="task-meta">${esc(sourceMeta)}</span>
              </div>
              <div class="mem-cand-preview md-body">${renderMarkdown(previewMd)}</div>
              ${isLong ? `<details class="mem-detail-fold"><summary>展开完整详情</summary><div class="md-body" style="margin-top:6px;">${renderMarkdown(raw)}</div></details>` : ''}
              <div class="mem-actions">
                <button type="button" class="send-btn mem-btn" data-approve-mem="${esc(item.candidateId)}">审批入库</button>
                <button type="button" class="subtle-btn mem-btn" data-remove-mem="${esc(item.candidateId)}">移除</button>
              </div>
            </div>
          `;
          }).join('')}
        </div>
      `).join('')}
    </div>
  `).join('');
}

export async function renderMemoryApprovalsView(containerEl, projectId) {
  containerEl.innerHTML = '<div class="msg system">加载待审批记忆...</div>';
  const data = await apiClient.getMemoryPending(projectId);
  const groups = Array.isArray(data.grouped) ? data.grouped : [];
  const total = Array.isArray(data.items) ? data.items.length : 0;
  const label = projectId ? ` · ${resolveProjectName(projectId)}` : '（全局）';
  const headerHtml = `
    <div class="history-head">
      <div>
        <h3 style="margin:0;font-size:16px;">记忆审批中心${esc(label)}</h3>
        <div class="task-meta">共 ${total} 条待审批项目语义记忆（与 Board / 收件箱独立，仅沉淀 GATE、状态机、目标、流程与核心项目事实）</div>
      </div>
      <button type="button" class="subtle-btn" data-back-to-session="true">返回会话</button>
    </div>
  `;
  const bodyHtml = groups.length === 0
    ? '<div class="msg system">当前暂无待审批记忆</div>'
    : `<div class="history-list">${renderPendingMemoryGroupsHtml(groups)}</div>`;
  containerEl.innerHTML = headerHtml + bodyHtml;
}
