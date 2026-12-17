import test from 'node:test';
import assert from 'node:assert/strict';
import { renderMarkdown } from '../../docs/ui/operators/checkpoint-view.js';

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

