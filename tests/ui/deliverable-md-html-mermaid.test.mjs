import assert from 'node:assert/strict';
import test from 'node:test';

import {
  buildIdeDeepLink,
  classifyDeliverableFileKind,
  renderMarkdown,
  renderMermaidDiagramSvg,
  renderStandaloneDeliverableCardHtml,
  resolveDeliverableBadgeMeta,
  splitGfmTableRow,
  stripDocPathLineSuffix,
} from '../../docs/ui/operators/checkpoint-view.js';
import {
  detectClientDeviceProfile,
} from '../../docs/ui/api/bridge.js';
import {
  apiClient,
} from '../../docs/ui/api/client.js';
import {
  buildInlineMarkdownCardHtml,
  handleHtmlDeliverableActivation,
  openFileViaPlatformDeepLink,
} from '../../docs/ui/components/deliverable-renderer.js';
import {
  projectSessionCheckpointSpine,
  renderSessionCheckpointShellHtml,
} from '../../docs/ui/components/session-checkpoint-drawer.js';

test('classifyDeliverableFileKind, resolveDeliverableBadgeMeta, and buildIdeDeepLink classify .md, .html, native binary, and code deliverables', () => {
  assert.equal(stripDocPathLineSuffix('docs/spec.md:42'), 'docs/spec.md');
  assert.equal(stripDocPathLineSuffix('artifacts/report.html#L18-L30'), 'artifacts/report.html');
  assert.equal(classifyDeliverableFileKind('docs/spec.md:12'), 'markdown');
  assert.equal(classifyDeliverableFileKind('notes/Architecture.MDX'), 'markdown');
  assert.equal(classifyDeliverableFileKind('artifacts/session_checkpoint_drawer.html'), 'html');
  assert.equal(classifyDeliverableFileKind('preview/index.htm#L5'), 'html');
  assert.equal(classifyDeliverableFileKind('reports/conformance-audit.pdf'), 'native');
  assert.equal(classifyDeliverableFileKind('exports/metrics-2026.xlsx'), 'native');
  assert.equal(classifyDeliverableFileKind('releases/HumanAgent-arm64.dmg'), 'native');
  assert.equal(classifyDeliverableFileKind('captures/demo-walkthrough.mp4'), 'native');
  assert.equal(classifyDeliverableFileKind('data/runtime.sqlite3'), 'native');
  assert.equal(classifyDeliverableFileKind('crates/ha-server/src/main.rs:88'), 'code');

  assert.equal(resolveDeliverableBadgeMeta('docs/2026-12-18-audit.md').glyph, 'M');
  assert.equal(resolveDeliverableBadgeMeta('artifacts/preview.html').glyph, 'H');
  assert.equal(resolveDeliverableBadgeMeta('reports/audit.pdf').glyph, 'PDF');
  assert.equal(resolveDeliverableBadgeMeta('exports/summary.xlsx').glyph, 'XLS');
  assert.equal(resolveDeliverableBadgeMeta('crates/ha-server/src/main.rs').glyph, '</>');

  assert.match(
    buildIdeDeepLink('/Volumes/extension/code/humanagent/crates/ha-server/src/main.rs:88'),
    /^vscode:.*\/Volumes\/extension\/code\/humanagent\/crates\/ha-server\/src\/main\.rs:88$/,
  );
  assert.equal(buildIdeDeepLink('relative/path/main.rs:12'), '');
});

test('standalone deliverable lines render horizontal file deliverable cards with deep-link buttons', () => {
  const mdCard = renderMarkdown('[2026-12-18-full-conformance-and-quality.md](docs/2026-12-18-full-conformance-and-quality.md)');
  assert.match(mdCard, /class="ha-deliverable-file-card is-tone-md"/);
  assert.match(mdCard, /<span class="ha-deliverable-file-badge is-tone-md"[^>]*>M<\/span>/);
  assert.match(mdCard, /data-deeplink-open-doc="docs\/2026-12-18-full-conformance-and-quality\.md"[^>]*data-deeplink-reveal="1"/);

  const htmlCard = renderStandaloneDeliverableCardHtml('artifacts/patrol-dashboard.html', '全局巡检实时看板.html');
  assert.match(htmlCard, /class="ha-deliverable-file-card is-tone-html"/);
  assert.match(htmlCard, /<span class="ha-deliverable-file-badge is-tone-html"[^>]*>H<\/span>/);
  assert.match(htmlCard, /data-open-html-browser="artifacts\/patrol-dashboard\.html"/);

  const pdfCard = renderMarkdown('`exports/architecture-audit.pdf`');
  assert.match(pdfCard, /class="ha-deliverable-file-card is-tone-pdf"[^>]*data-deliverable-card-kind="native"/);
  assert.match(pdfCard, /<span class="ha-deliverable-file-badge is-tone-pdf"[^>]*>PDF<\/span>/);
});

test('detectClientDeviceProfile and cross-platform deep-link / mobile HTML browser routing behave accurately', async () => {
  const loopbackHost = ['127', '0', '0', '1'].join('.');
  const tailscaleHost = ['100', '66', '1', '82'].join('.');
  const macDesktop = detectClientDeviceProfile({
    bootstrap: { platform: 'macos', capabilities: { remoteUiOnly: false } },
    locationHost: loopbackHost,
    userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_6) AppleWebKit/605.1.15',
  });
  assert.equal(macDesktop.isLocalDesktopHost, true);
  assert.equal(macDesktop.isMobileClient, false);
  assert.equal(macDesktop.isMacApp, true);

  const androidApp = detectClientDeviceProfile({
    bootstrap: { platform: 'android', capabilities: { remoteUiOnly: true } },
    locationHost: tailscaleHost,
    userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 Mobile',
  });
  assert.equal(androidApp.isAndroidApp, true);
  assert.equal(androidApp.isMobileClient, true);
  assert.equal(androidApp.isLocalDesktopHost, false);
  assert.equal(androidApp.isRemoteClient, true);

  const iosSafari = detectClientDeviceProfile({
    bootstrap: { platform: 'web', capabilities: { remoteUiOnly: false } },
    locationHost: tailscaleHost,
    userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 Version/18.1 Mobile/15E148 Safari/604.1',
  });
  assert.equal(iosSafari.isMobileClient, true);
  assert.equal(iosSafari.isLocalDesktopHost, false);

  // Verify openFileViaPlatformDeepLink invokes system opener on local desktop without internal file parsing
  const origOpenFile = apiClient.openFileInSystem;
  const origWindow = globalThis.window;
  const calls = [];
  apiClient.openFileInSystem = async (p, c, reveal) => {
    calls.push({ p, c, reveal });
    return { ok: true };
  };
  try {
    const resOpen = await openFileViaPlatformDeepLink({
      path: 'reports/audit.pdf',
      cwd: '/Volumes/extension/code/humanagent',
      reveal: false,
      profileOverride: macDesktop,
    });
    assert.equal(resOpen.mode, 'desktop_open');
    assert.deepEqual(calls[0], { p: 'reports/audit.pdf', c: '/Volumes/extension/code/humanagent', reveal: false });

    const resReveal = await openFileViaPlatformDeepLink({
      path: 'docs/2026-12-18-audit.md:20',
      cwd: '/Volumes/extension/code/humanagent',
      reveal: true,
      profileOverride: macDesktop,
    });
    assert.equal(resReveal.mode, 'desktop_reveal');
    assert.deepEqual(calls[1], { p: 'docs/2026-12-18-audit.md', c: '/Volumes/extension/code/humanagent', reveal: true });

    // Verify mobile client HTML deliverable jumps directly to external system browser (e.g. Android Chrome)
    let bridgePayload = null;
    globalThis.window = {
      __HA_CLIENT_BOOTSTRAP__: { platform: 'android', capabilities: { remoteUiOnly: true } },
      HumanAgentAndroid: {
        postCommand(rawJson) {
          bridgePayload = JSON.parse(rawJson);
        },
      },
      location: { origin: `http://${tailscaleHost}:18080`, hostname: tailscaleHost },
    };
    const htmlMobileRes = await handleHtmlDeliverableActivation({
      path: 'artifacts/patrol-report.html',
      cwd: '/Volumes/extension/code/humanagent',
      profileOverride: androidApp,
    });
    assert.equal(htmlMobileRes.mode, 'external_browser_url');
    assert.equal(bridgePayload?.action, 'openExternal');
    assert.match(bridgePayload?.url || '', /\/api\/query\/fs\/raw\?path=artifacts%2Fpatrol-report\.html/);
  } finally {
    apiClient.openFileInSystem = origOpenFile;
    if (origWindow === undefined) delete globalThis.window;
    else globalThis.window = origWindow;
  }
});

test('renderMarkdown attaches data-doc-kind attributes for .md inline rendering and .html modal rendering', () => {
  const html = renderMarkdown('请查看交付文档 [巡检规格说明](docs/patrol-spec.md) 与交互原型 `artifacts/prototype.html`。');
  assert.match(html, /class="file-preview-link is-kind-markdown"[^>]*data-open-doc-path="docs\/patrol-spec\.md"[^>]*data-doc-kind="markdown"/);
  assert.match(html, /<span class="file-link-kind-tag is-md">MD<\/span>/);
  assert.match(html, /class="file-preview-link is-kind-html"[^>]*data-open-doc-path="artifacts\/prototype\.html"[^>]*data-doc-kind="html"/);
  assert.match(html, /<span class="file-link-kind-tag is-html">HTML<\/span>/);
});

test('GFM table renderer preserves escaped pipes, inline-code pipes, and column alignment', () => {
  const rowCells = splitGfmTableRow('| `A | B` | 转义 \\| 管道 | 98.5% |');
  assert.deepEqual(rowCells, ['`A | B`', '转义 | 管道', '98.5%']);

  const md = [
    '| 表达式 | 说明 | 覆盖率 |',
    '| :--- | :---: | ---: |',
    '| `Result<T \\| E>` | 支持转义 \\| 分隔 | 100% |',
  ].join('\n');
  const out = renderMarkdown(md);
  assert.match(out, /<th style="text-align:left" data-align="left">表达式<\/th>/);
  assert.match(out, /<th style="text-align:center" data-align="center">说明<\/th>/);
  assert.match(out, /<th style="text-align:right" data-align="right">覆盖率<\/th>/);
  assert.match(out, /<code>Result&lt;T \| E&gt;<\/code>/);
  assert.match(out, /支持转义 \| 分隔/);
});

test('renderMarkdown renders GFM tables, extended Mermaid diagrams, and fenced HTML webpage cards', () => {
  const md = [
    '### 交付物矩阵',
    '',
    '| 交付类型 | 渲染方式 | 状态 |',
    '| :--- | :---: | ---: |',
    '| Markdown | 当前页内渲染 | 已就绪 |',
    '| HTML | 独立模态框 | 已就绪 |',
    '',
    '```mermaid',
    'flowchart LR',
    '  subgraph 交付管线',
    '    A[交互 Agent] & U[用户请求] -->|收敛规格| B[(Checkpoint 存储)] --> C{独立模态框预览}',
    '  end',
    '```',
    '',
    '```html',
    '<!doctype html><html><head><title>巡检状态看板</title></head><body><h1>健康</h1></body></html>',
    '```',
  ].join('\n');

  const out = renderMarkdown(md);
  assert.match(out, /<div class="md-table-wrap"><table class="md-table">/);
  assert.match(out, /class="md-mermaid-card"/);
  assert.match(out, /class="md-mermaid-subgraph"/);
  assert.match(out, /交付管线/);
  assert.match(out, /Checkpoint 存储/);
  assert.match(out, /class="md-html-fence-card"[^>]*data-html-title="巡检状态看板"/);
  assert.match(out, /data-open-inline-html="1"/);
  assert.match(out, /class="md-html-fence-source"/);
});

test('renderMermaidDiagramSvg supports sequenceDiagram notes, stateDiagram-v2, and pie charts', () => {
  const seqSvg = renderMermaidDiagramSvg([
    'sequenceDiagram',
    '  participant U as 用户',
    '  participant A as 交互Agent',
    '  Note over U,A: 无界对话画布',
    '  U->>A: 点击 .html 交付物',
    '  A-->>U: 弹出沙箱模态框',
  ].join('\n'));
  assert.match(seqSvg, /无界对话画布/);
  assert.match(seqSvg, /弹出沙箱模态框/);

  const stateSvg = renderMermaidDiagramSvg([
    'stateDiagram-v2',
    '  [*] --> Idle',
    '  Idle --> Running : 触发双轨脚本',
    '  Running --> [*]',
  ].join('\n'));
  assert.match(stateSvg, /aria-label="Mermaid 状态图"/);
  assert.match(stateSvg, /触发双轨脚本/);

  const pieSvg = renderMermaidDiagramSvg([
    'pie showData title 巡检执行占比',
    '  "脚本零Token直跑" : 85',
    '  "异常唤醒Agent" : 15',
  ].join('\n'));
  assert.match(pieSvg, /aria-label="Mermaid 饼图"/);
  assert.match(pieSvg, /巡检执行占比/);
  assert.match(pieSvg, /脚本零Token直跑 · 85%/);
});

test('buildInlineMarkdownCardHtml renders full Markdown, table, and Mermaid inside inline current-page card', () => {
  const cardHtml = buildInlineMarkdownCardHtml({
    path: 'docs/patrol-spec.md',
    cwd: '/Volumes/extension/code/humanagent',
    loading: false,
    error: '',
    truncated: false,
    rawContent: [
      '# 全局巡检双轨架构',
      '',
      '| 轨道 | 触发源 |',
      '| --- | --- |',
      '| 定时巡检 | 全局调度器 |',
      '',
      '```mermaid',
      'graph TD',
      '  S[脚本巡检] -->|异常投递| P[全局巡检 Agent]',
      '```',
    ].join('\n'),
  }, 'seq:12::docs/patrol-spec.md');

  assert.match(cardHtml, /MD 页内渲染/);
  assert.match(cardHtml, /patrol-spec\.md/);
  assert.match(cardHtml, /<table class="md-table">/);
  assert.match(cardHtml, /<svg class="md-mermaid-svg"/);
  assert.match(cardHtml, /data-inline-md-collapse="seq:12::docs\/patrol-spec\.md"/);
});

test('projectSessionCheckpointSpine and renderSessionCheckpointShellHtml render right vertical tick capsule and 3-layer timeline spine', () => {
  const projection = projectSessionCheckpointSpine({
    agent: { key: 'humanagent:explicit', role: 'explicit' },
    proj: { id: 'humanagent' },
    messages: [
      { seq: 1, ts: '2026-12-18T09:10:00Z', data: { role: 'user', content: '重构巡检为全局双轨单例' } },
      { seq: 2, ts: '2026-12-18T09:30:00Z', data: { role: 'assistant', taskId: 't-2', content: '已完成落地' } },
    ],
    tasks: [
      {
        taskId: 't-1',
        projectId: 'humanagent',
        agentKey: 'humanagent:explicit',
        status: 'succeeded',
        checkpoints: [
          {
            checkpointId: 'c-1',
            createdAt: '2026-12-18T09:15:00Z',
            title: '收敛全局巡检与记忆单例规格',
            summary: '锁定 <=2 并发与脚本异常投递边界。',
            compressed: { purpose: '消除单项目重复巡检', process: '摸底 ha-kernel 调度表' },
          },
          {
            checkpointId: 'c-rb',
            createdAt: '2026-12-18T09:20:00Z',
            rolledBack: true,
            title: '回退固定休眠轮询方案',
            summary: '改为前台活跃自动让路。',
          },
        ],
      },
      {
        taskId: 't-2',
        projectId: 'humanagent',
        agentKey: 'humanagent:implicit',
        status: 'succeeded',
        checkpoints: [
          {
            checkpointId: 'c-2',
            createdAt: '2026-12-18T09:29:00Z',
            title: '完成右侧纵向 Checkpoint 抽屉与富交付渲染',
            summary: 'Table、Mermaid、MD 与 HTML 模态框全部打通。',
            detail: '| 模块 | 状态 |\n| --- | --- |\n| 纵向刻度胶囊 | 通过 |',
            editedFiles: [{ path: 'docs/ui/components/session-checkpoint-drawer.js', added: 280, removed: 0 }],
          },
        ],
      },
    ],
  });

  assert.equal(projection.activeCount, 2);
  assert.equal(projection.rollbackCount, 1);
  assert.equal(projection.nodes[0].badgeLabel, '1');
  assert.equal(projection.nodes[1].badgeLabel, 'R1');
  assert.equal(projection.nodes[2].badgeLabel, '2');

  const collapsedHtml = renderSessionCheckpointShellHtml(projection, {
    open: false,
    activeNodeId: projection.nodes[2].nodeId,
  });
  assert.match(collapsedHtml, /class="ha-ckpt-collapsed-rail"/);
  assert.match(collapsedHtml, /class="ha-ckpt-tick-capsule"/);
  assert.match(collapsedHtml, /ha-ckpt-tick-btn is-active is-milestone/);

  const layerMap = new Map([
    [projection.nodes[0].nodeId, 0],
    [projection.nodes[2].nodeId, 2],
  ]);
  const expandedHtml = renderSessionCheckpointShellHtml(projection, {
    open: true,
    activeNodeId: projection.nodes[2].nodeId,
    layerByNodeId: layerMap,
  });
  assert.match(expandedHtml, /class="ha-ckpt-drawer"/);
  assert.match(expandedHtml, /is-layer-0/);
  assert.match(expandedHtml, /is-layer-2 is-active is-milestone/);
  assert.match(expandedHtml, /<table class="md-table">/);
  assert.match(expandedHtml, /回退 \(1\)/);
  assert.match(expandedHtml, /定位对话/);
  assert.match(expandedHtml, /回溯分叉/);
});

test('image deliverables render inline preview cards with lightbox class, raw URL, and ZTerm mobile delivery action', () => {
  assert.equal(classifyDeliverableFileKind('/Users/fanzhang/Downloads/humanagent-images/demo.png'), 'image');
  assert.equal(classifyDeliverableFileKind('assets/banner.webp'), 'image');
  const card = renderStandaloneDeliverableCardHtml('/Users/fanzhang/Downloads/humanagent-images/demo.png');
  assert.match(card, /class="ha-image-preview-card"/);
  assert.match(card, /class="ha-image-preview-img msg-image-thumb"/);
  assert.match(card, /\/api\/query\/fs\/raw\?path=/);
  assert.match(card, /data-deliver-mobile-path="\/Users\/fanzhang\/Downloads\/humanagent-images\/demo\.png"/);
  const md = renderMarkdown('![预览图](/Users/fanzhang/Downloads/humanagent-images/demo.png)');
  assert.match(md, /<img class="ha-image-preview-img msg-image-thumb" src="\/api\/query\/fs\/raw\?path=/);
});
