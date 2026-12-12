import test from 'node:test';
import assert from 'node:assert/strict';
import { renderMarkdown } from '../../docs/ui/operators/checkpoint-view.js';
import { renderPendingMemoryGroupsHtml } from '../../docs/ui/views/memory-approvals.js';

test('renderMarkdown renders headings, lists, blockquotes, and tables cleanly for approval cards', () => {
  const sample = [
    '只读汇总已完成，以下为结论。',
    '',
    '## 一、实际状态',
    '- 提交 `6f8e7dc994`：已验证',
    '- 提交 `ae897c73`：已验证',
    '',
    '> 注意：仅本地 main，尚未 push',
    '',
    '| 清单 | 项 | 状态 |',
    '|---|---|---|',
    '| B1 | 哨兵统一化 | 已落本地 main |',
    '| B2 | Direct 接入 | 已通过 |',
  ].join('\n');

  const html = renderMarkdown(sample);
  assert.match(html, /<h2>一、实际状态<\/h2>/);
  assert.match(html, /<ul><li>提交 <code>6f8e7dc994<\/code>：已验证<\/li>/);
  assert.match(html, /<blockquote><p>注意：仅本地 main，尚未 push<\/p><\/blockquote>/);
  assert.match(html, /<div class="md-table-wrap"><table class="md-table"><thead><tr><th>清单<\/th><th>项<\/th><th>状态<\/th><\/tr><\/thead><tbody>/);
  assert.match(html, /<td>哨兵统一化<\/td><td>已落本地 main<\/td>/);
  assert.doesNotMatch(html, /## 一、/);
  assert.doesNotMatch(html, /\|---\|---\|---\|/);
});

test('renderPendingMemoryGroupsHtml renders Rust /api/memory/pending schema with real candidate IDs', () => {
  const html = renderPendingMemoryGroupsHtml([
    {
      group: '项目记忆 · routecodex',
      items: [
        {
          id: 'mem-577fefef',
          title: 'RouteCodex OpenAI Chat [DONE] sentinel 真源口径最终裁定',
          content: '## 裁定结论\n- 唯一真源 `seal_done_sentinel`',
          projectId: 'proj--Users-fanzhang-Document',
          scope: 'project_memory',
          taskId: 'task-0062f312',
          createdAt: '2026-12-04T16:52:31.637365+00:00',
          availableOperations: [
            { op: 'human_approve', enabled: true },
            { op: 'human_reject', enabled: true },
          ],
        },
      ],
    },
  ]);
  assert.match(html, /data-mem-id="mem-577fefef"/);
  assert.match(html, /data-approve-mem="mem-577fefef"/);
  assert.match(html, /data-remove-mem="mem-577fefef"/);
  assert.match(html, /<h2>裁定结论<\/h2>/);
});
