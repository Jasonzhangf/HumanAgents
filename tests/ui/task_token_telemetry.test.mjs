import test from 'node:test';
import assert from 'node:assert/strict';
import './hydrate-ui-schema.mjs';

import {
  STATS_TIME_RANGE_OPTIONS_TABLE,
  PROJECT_USAGE_RANGE_OPTIONS,
  extractTaskTelemetry,
  formatExecDuration,
  formatCompactTokenCount,
  renderTaskExecutionStatsBarHtml,
} from '../../docs/ui/operators/task-stats-format.js';
import {
  OVERVIEW_SECTION_TAB_TABLE,
  renderProjectUsagePanelHtml,
} from '../../docs/ui/views/project-overview.js';
import { renderTaskCardHtml } from '../../docs/ui/components/task-card.js';
import { renderTaskDetailDrawerHtml } from '../../docs/ui/components/task-detail-drawer.js';
import { renderTaskHistoryTreeNode } from '../../docs/ui/views/task-history-view.js';
import { renderLiveDelegatedFeedHtml } from '../../docs/ui/components/live-delegated-feed.js';

const sampleTask = {
  taskId: 'task-telemetry-1',
  title: 'Implement telemetry',
  status: 'succeeded',
  isTerminal: true,
  agentKey: 'proj-1:explicit',
  currentOwner: 'proj-1:explicit',
  creatorId: 'user',
  projectId: 'proj-1',
  createdAt: '2026-12-20T01:00:00Z',
  updatedAt: '2026-12-20T01:02:15Z',
  liveStats: {
    providerId: 'rcc-responses',
    model: 'gpt-5.4',
    modelCalls: 3,
    toolCalls: 5,
    inputTokens: 20_000,
    outputTokens: 2_400,
    cachedInputTokens: 15_000,
    totalTokens: 22_400,
    totalLatencyMs: 6_200,
    durationMs: 135_000,
    cacheHitRate: 75.0,
  },
};

test('STATS_TIME_RANGE_OPTIONS_TABLE covers today, 7d, cycle, history, custom', () => {
  const ids = STATS_TIME_RANGE_OPTIONS_TABLE.map((o) => o.id);
  assert.deepEqual(ids, ['today', 'last_week', 'cycle', 'history', 'custom']);
  assert.deepEqual(
    PROJECT_USAGE_RANGE_OPTIONS.map((o) => o.id),
    ['today', 'last_week', 'cycle', 'history'],
  );
});

test('extractTaskTelemetry and renderTaskExecutionStatsBarHtml surface duration, calls, model, in/out tokens, cache rate', () => {
  assert.equal(formatExecDuration(135_000), '2m 15s');
  assert.equal(formatCompactTokenCount(20_000), '20.0K');
  assert.equal(formatCompactTokenCount(2_400), '2.4K');

  const tel = extractTaskTelemetry(sampleTask);
  assert.equal(tel.model, 'gpt-5.4');
  assert.equal(tel.modelCalls, 3);
  assert.equal(tel.inputTokens, 20_000);
  assert.equal(tel.outputTokens, 2_400);
  assert.equal(tel.cacheHitRateText, '75%');
  assert.equal(tel.durationText, '2m 15s');

  const html = renderTaskExecutionStatsBarHtml(sampleTask, { compact: true });
  assert.match(html, /2m 15s/);
  assert.match(html, /3 次/);
  assert.match(html, /gpt-5\.4/);
  assert.match(html, /20\.0K \/ 2\.4K/);
  assert.match(html, /75%/);
  assert.match(html, /is-cache-high/);
});

test('task-card, task-detail-drawer, and task-history show telemetry outside debug fold', () => {
  const cardHtml = renderTaskCardHtml(sampleTask, false, { readOnly: true });
  const barIdx = cardHtml.indexOf('task-live-stats-bar');
  const detailsIdx = cardHtml.indexOf('stable-steps-fold');
  assert.ok(barIdx >= 0, 'task-card must render task-live-stats-bar');
  assert.ok(detailsIdx === -1 || barIdx < detailsIdx, 'stats bar must sit outside details fold');
  assert.match(cardHtml, /gpt-5\.4/);
  assert.match(cardHtml, /75%/);

  const drawerHtml = renderTaskDetailDrawerHtml(sampleTask, { readOnly: true });
  assert.match(drawerHtml, /data-drawer-section="telemetry"/);
  assert.match(drawerHtml, /20,000/);
  assert.match(drawerHtml, /2,400/);
  assert.match(drawerHtml, /75%/);

  const histHtml = renderTaskHistoryTreeNode(sampleTask, new Map());
  assert.match(histHtml, /task-live-stats-bar/);
  assert.match(histHtml, /gpt-5\.4/);
  assert.match(histHtml, /75%/);
});

test('live-delegated-feed renders telemetry for active child worker', () => {
  const root = { taskId: 'root-1', title: 'Root goal', status: 'running', agentKey: 'proj-1:explicit' };
  const child = {
    ...sampleTask,
    taskId: 'child-1',
    parentTaskId: 'root-1',
    status: 'running',
    subagentRole: 'worker',
    isRuntimeBusy: true,
    updatedAt: new Date().toISOString(),
  };
  const html = renderLiveDelegatedFeedHtml([root, child], [root, child], { proj: { id: 'proj-1' } });
  assert.match(html, /task-live-stats-bar/);
  assert.match(html, /gpt-5\.4/);
  assert.match(html, /75%/);
});

test('project-overview includes usage tab and renders ranges + per-task breakdown table', () => {
  assert.ok(OVERVIEW_SECTION_TAB_TABLE.some((t) => t.id === 'usage' && t.label === '用量统计'));
  const html = renderProjectUsagePanelHtml({
    projectId: 'proj-1',
    isGlobalCeoScope: false,
    range: 'cycle',
    usageState: {
      loading: false,
      error: '',
      data: {
        summary: {
          calls: 3,
          inputTokens: 20_000,
          outputTokens: 2_400,
          cachedInputTokens: 15_000,
          totalTokens: 22_400,
          totalLatencyMs: 6_200,
          cacheHitRate: 75.0,
        },
        byModel: [{ model: 'gpt-5.4' }],
        byTask: [{
          taskId: 'task-telemetry-1',
          taskTitle: 'Implement telemetry',
          projectId: 'proj-1',
          projectName: 'WS / P1',
          status: 'succeeded',
          primaryModel: 'gpt-5.4',
          calls: 3,
          inputTokens: 20_000,
          outputTokens: 2_400,
          cacheHitRate: 75.0,
          totalLatencyMs: 6_200,
          durationMs: 135_000,
        }],
      },
    },
  });
  assert.match(html, /当日/);
  assert.match(html, /7日/);
  assert.match(html, /周期（30日）/);
  assert.match(html, /历史/);
  assert.match(html, /data-pc-usage-range="cycle" aria-selected="true"/);
  assert.match(html, /Implement telemetry/);
  assert.match(html, /gpt-5\.4/);
  assert.match(html, /2m 15s/);
  assert.match(html, /75\.0%/);
});
