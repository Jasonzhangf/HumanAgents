import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import './hydrate-ui-schema.mjs';
import {
  COMPACT_TASK_CARTOON_ROLE_TABLE,
  renderCompactSessionTaskCardsHtml,
} from '../../docs/ui/components/live-delegated-feed.js';

const ROOT = path.resolve(import.meta.dirname, '../..');
const nowIso = new Date().toISOString();

test('renderCompactSessionTaskCardsHtml caps inline cards at 2 (Lead + Worker) with cartoon SVGs and scrolling ticker', () => {
  assert.ok(COMPACT_TASK_CARTOON_ROLE_TABLE.lead.svg.includes('<svg'));
  assert.ok(COMPACT_TASK_CARTOON_ROLE_TABLE.worker.svg.includes('<svg'));

  const lead = {
    taskId: 'lead-1',
    projectId: 'proj-rc',
    title: '治 CI 测试隔离并依次合 #883->#884',
    status: 'running',
    runtimeStatus: 'busy',
    agentKey: 'proj-rc:implicit',
    currentOwner: 'proj-rc:implicit',
    updatedAt: nowIso,
    liveStats: {
      currentTool: { tool: 'mkdir', intent: '取 main run 与 PR 状态真值', phase: 'running' },
    },
  };
  const worker = {
    taskId: 'worker-1',
    parentTaskId: 'lead-1',
    rootTaskId: 'lead-1',
    projectId: 'proj-rc',
    subagentRole: 'worker',
    title: 'W2: 定性并修复 blackbox 交互缺陷',
    status: 'running',
    runtimeStatus: 'busy',
    agentKey: 'proj-rc:implicit',
    currentOwner: 'proj-rc:implicit',
    updatedAt: nowIso,
    progressNote: 'Diagnostic confirmed the failing combination',
  };
  const reviewer = {
    taskId: 'rev-1',
    parentTaskId: 'lead-1',
    rootTaskId: 'lead-1',
    projectId: 'proj-rc',
    subagentRole: 'reviewer',
    title: '等待独立审查签发',
    status: 'queued',
    runtimeStatus: 'idle',
    agentKey: 'proj-rc:implicit',
    updatedAt: nowIso,
  };

  const html = renderCompactSessionTaskCardsHtml([lead, worker, reviewer], [lead, worker, reviewer], {
    proj: { id: 'proj-rc' },
  });

  assert.match(html, /v1-task-mini-grid/);
  assert.equal((html.match(/class="v1-task-mini-card /g) || []).length, 2, 'must render at most 2 compact cards');
  assert.match(html, /data-enter-task="lead-1"/);
  assert.match(html, /data-compact-task-card="lead-1"/);
  assert.match(html, /data-enter-task="worker-1"/);
  assert.match(html, /data-compact-task-card="worker-1"/);
  assert.match(html, /data-cartoon-role="lead"/);
  assert.match(html, /data-cartoon-role="worker"/);
  assert.match(html, /v1-task-ticker/);
  assert.match(html, /v1-task-ticker-track/);
  assert.match(html, /mkdir · 取 main run 与 PR 状态真值/);
  assert.match(html, /Diagnostic confirmed the failing combination/);
  assert.match(html, /运行中/);
  assert.match(html, /\+ 1 个进行中任务 · 前往 Board 查看 ›/);
  assert.match(html, /data-open-panel="board"/);

  for (const bloat of ['耗时', '询问交互', '快捷处理', '指示处理', '后台委派推进（实时）']) {
    assert.ok(!html.includes(bloat), `compact entry card must omit bulky text: ${bloat}`);
  }
});

test('V1 message-list renders compact bottom dock instead of bulky live-delegated-feed and wires Board click navigation', () => {
  const msgListSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/session/message-list.js'), 'utf8');
  assert.ok(msgListSrc.includes('renderCompactSessionTaskCardsHtml'), 'message-list must use renderCompactSessionTaskCardsHtml');
  assert.ok(msgListSrc.includes('session-compact-tasks-dock'), 'message-list must render session-compact-tasks-dock');
  assert.ok(!msgListSrc.includes('renderLiveDelegatedFeedHtml('), 'message-list must NOT render bulky renderLiveDelegatedFeedHtml');

  const eventsSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/events/session/task-action-events.js'), 'utf8');
  assert.ok(eventsSrc.includes("button[data-compact-task-card]"), 'task-action-events must handle clicking compact task card to jump to Board');

  const css = fs.readFileSync(path.join(ROOT, 'docs/ui/styles.css'), 'utf8');
  for (const cls of ['.v1-task-mini-grid', '.v1-task-mini-card', '.v1-task-ticker', '@keyframes v1-ticker-scroll']) {
    assert.ok(css.includes(cls), `docs/ui/styles.css must define ${cls}`);
  }
});
