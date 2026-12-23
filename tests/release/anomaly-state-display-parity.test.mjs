import test from 'node:test';
import assert from 'node:assert/strict';

import {
  COMPACT_TASK_CARD_STATUS_TABLE,
  renderCompactSessionTaskCardsHtml,
} from '../../docs/ui/components/live-delegated-feed.js';

test('COMPACT_TASK_CARD_STATUS_TABLE partitions all 4 (isProblem, isBusy) cells into explicit states', () => {
  const expected = [
    { isProblem: true, isBusy: true, id: 'problem_active', label: '异常处理中', alwaysScroll: true, stateMod: ' is-alert is-live' },
    { isProblem: true, isBusy: false, id: 'problem_stalled', label: '异常 · 未处理', alwaysScroll: false, stateMod: ' is-alert' },
    { isProblem: false, isBusy: true, id: 'live', label: '运行中', alwaysScroll: true, stateMod: ' is-live' },
    { isProblem: false, isBusy: false, id: 'waiting', label: '等待中', alwaysScroll: false, stateMod: '' },
  ];

  for (const c of expected) {
    const hits = COMPACT_TASK_CARD_STATUS_TABLE.filter((r) =>
      r.when({ isProblem: c.isProblem, isBusy: c.isBusy }),
    );
    assert.equal(hits.length, 1, `Expected 1 row for isProblem=${c.isProblem} isBusy=${c.isBusy}`);
    assert.equal(hits[0].id, c.id);
    assert.equal(hits[0].statusLabel, c.label);
    assert.equal(hits[0].alwaysScroll, c.alwaysScroll);
    assert.equal(hits[0].stateMod, c.stateMod);
  }
});

test('renderCompactSessionTaskCardsHtml renders executing waiting lead with live child as 运行中 and distinguishes active vs stalled anomalies', () => {
  // 1. Live FIClash pattern: waiting + executing + treeEffectiveStatus=running + treeLiveDescendantCount=1 -> 运行中 (NOT 异常).
  const lead = {
    taskId: 'task-047c2945',
    title: '推进鸿蒙实际修复与构建真机验证',
    status: 'waiting',
    stage: 'executing',
    runtimeStatus: 'idle',
    treeEffectiveStatus: 'running',
    treeLiveDescendantCount: 1,
    agentKey: 'proj-48522357:implicit',
    updatedAt: '2026-12-23T01:52:55.840Z',
  };
  const leadHtml = renderCompactSessionTaskCardsHtml([lead], [lead], { proj: { id: 'proj-48522357' } });
  assert.ok(leadHtml.includes('运行中'), `Expected 运行中 for waiting lead with live child, got: ${leadHtml}`);
  assert.ok(!leadHtml.includes('异常'), `Waiting executing lead must not show 异常, got: ${leadHtml}`);

  // 2. Real anomaly actively being handled (busy or live descendant) -> 异常处理中 + pulsing dot + scrolling ticker.
  const activeProblem = {
    taskId: 'task-prob-active',
    title: '构建脚本异常修复中',
    status: 'blocked',
    stage: 'executing',
    runtimeStatus: 'busy',
    treeLiveDescendantCount: 0,
    error: { message: 'compile error' },
    agentKey: 'proj-48522357:implicit',
    updatedAt: '2026-12-23T01:53:00.000Z',
  };
  const activeProbHtml = renderCompactSessionTaskCardsHtml([activeProblem], [activeProblem], { proj: { id: 'proj-48522357' } });
  assert.ok(activeProbHtml.includes('异常处理中'), `Expected 异常处理中, got: ${activeProbHtml}`);
  assert.ok(activeProbHtml.includes('is-alert-pulse'), `Expected pulsing alert dot, got: ${activeProbHtml}`);
  assert.ok(activeProbHtml.includes('is-scrolling'), `Expected forced scrolling ticker, got: ${activeProbHtml}`);

  // 3. Real anomaly NOT being handled -> 异常 · 未处理 + static red dot + no forced scroll for short text.
  const stalledProblem = {
    taskId: 'task-prob-stalled',
    title: '已挂起异常',
    status: 'blocked',
    stage: 'executing',
    runtimeStatus: 'idle',
    treeLiveDescendantCount: 0,
    error: { message: '失败' },
    agentKey: 'proj-48522357:implicit',
    updatedAt: '2026-12-23T01:53:00.000Z',
  };
  const stalledProbHtml = renderCompactSessionTaskCardsHtml([stalledProblem], [stalledProblem], { proj: { id: 'proj-48522357' } });
  assert.ok(stalledProbHtml.includes('异常 · 未处理'), `Expected 异常 · 未处理, got: ${stalledProbHtml}`);
  assert.ok(stalledProbHtml.includes('step-dot fail'), `Expected static fail dot, got: ${stalledProbHtml}`);
  assert.ok(!stalledProbHtml.includes('is-alert-pulse'), `Stalled anomaly must not pulse, got: ${stalledProbHtml}`);
});
