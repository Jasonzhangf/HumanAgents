import assert from 'node:assert/strict';
import test from 'node:test';

import {
  PRESENT_KIND_RENDER_TABLE,
  SUPPORTED_PRESENT_KINDS,
  renderPresentationsHtml,
} from '../../docs/ui/components/present-renderer.js';

const EXPECTED_KINDS = [
  'html_file',
  'html',
  'markdown_file',
  'markdown',
  'image',
  'table',
  'mermaid',
  'file',
  'link',
];

test('PRESENT_KIND_RENDER_TABLE covers all 9 canonical kinds and renders interactive DOM', () => {
  assert.deepEqual(SUPPORTED_PRESENT_KINDS, EXPECTED_KINDS);
  for (const kind of EXPECTED_KINDS) {
    assert.equal(typeof PRESENT_KIND_RENDER_TABLE[kind], 'function', `missing renderer for ${kind}`);
  }

  const html = renderPresentationsHtml([
    { kind: 'html_file', path: '/Users/demo/page.html', title: '原型页', description: '可点击浏览' },
    { kind: 'html', html: '<h1>Inline</h1>', title: '内联原型' },
    { kind: 'markdown_file', path: 'docs/report.md', label: '报告' },
    { kind: 'markdown', title: '摘要', content: '## 标题\n\n正文内容' },
    { kind: 'image', path: '/Users/demo/shot.png', title: '截图' },
    {
      kind: 'table',
      caption: '状态对比',
      headers: ['项', '值'],
      rows: [['A', '1|2']],
    },
    { kind: 'mermaid', title: '流程图', code: 'flowchart LR\n  A-->B' },
    { kind: 'file', path: '/Users/demo/out.pdf', description: '导出 PDF' },
    { kind: 'link', url: 'https://example.com/demo', title: '远程地址' },
  ]);

  assert.match(html, /class="ha-present-deck"/);
  assert.match(html, /data-present-kind="html_file"/);
  assert.match(html, /data-open-html-browser="\/Users\/demo\/page\.html"/);
  assert.match(html, /data-present-kind="html"/);
  assert.match(html, /md-html-fence-card/);
  assert.match(html, /data-present-kind="markdown_file"/);
  assert.match(html, /data-present-kind="markdown"/);
  assert.match(html, /data-present-kind="image"/);
  assert.match(html, /ha-image-preview-card/);
  assert.match(html, /data-present-kind="table"/);
  assert.match(html, /<td>1\|2<\/td>/);
  assert.match(html, /data-present-kind="mermaid"/);
  assert.match(html, /data-present-kind="file"/);
  assert.match(html, /data-present-kind="link"/);
  assert.match(html, /href="https:\/\/example\.com\/demo"/);
});

test('renderPresentationsHtml rejects unsafe link schemes and skips unknown kinds', () => {
  const html = renderPresentationsHtml([
    { kind: 'link', url: 'javascript:alert(1)', title: 'Bad' },
    { kind: 'unknown_widget', content: 'noop' },
  ]);
  assert.equal(html, '');
});
