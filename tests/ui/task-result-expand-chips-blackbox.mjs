import test from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.window === 'undefined') globalThis.window = {};
if (typeof globalThis.document === 'undefined') {
  globalThis.document = { getElementById: () => null, querySelectorAll: () => [] };
}
if (typeof globalThis.localStorage === 'undefined') {
  const store = new Map();
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => { store.set(k, String(v)); },
    removeItem: (k) => { store.delete(k); },
  };
}

import {
  TASK_RESULT_DISPLAY_POLICY_TABLE,
  TASK_COMPACT_PRESERVE_POLICY_TABLE,
  buildTaskResultCacheKey,
  extractFullTaskResultText,
  mergeTaskPreservingFullPayload,
  resolveTaskResultExpandView,
} from '../../docs/ui/operators/task-result-expand-chips.js';
import { renderTaskConclusion } from '../../docs/ui/components/task-card.js';
import {
  INTERNAL_PROGRESS_STATE_META_TABLE,
  renderInternalUrgentProgressHtml,
} from '../../docs/ui/views/project-overview.js';

test('resolveTaskResultExpandView handles backend truncation, cached full expansion, long inline text, loading, and short text', () => {
  const needsFetch = resolveTaskResultExpandView({
    taskId: 'task-1',
    checkpointId: 'ckpt-1',
    rawResult: '1. 前段内容\n2. ...(truncated)',
    cachedFullResult: '',
    isExpanded: false,
    isLoading: false,
  });
  assert.equal(needsFetch.mode, 'preview_needs_fetch');
  assert.equal(needsFetch.needsHydration, true);
  assert.equal(needsFetch.isCollapsible, true);
  assert.equal(needsFetch.toggleLabel, '展开全文 ▾');
  assert.equal(needsFetch.displayText.includes('(truncated)'), false);
  assert.equal(needsFetch.displayText.endsWith('…'), true);

  const loading = resolveTaskResultExpandView({
    taskId: 'task-1',
    checkpointId: 'ckpt-1',
    rawResult: '1. 前段内容\n2. ...(truncated)',
    cachedFullResult: '',
    isExpanded: false,
    isLoading: true,
  });
  assert.equal(loading.mode, 'loading');
  assert.equal(loading.toggleLabel, '加载完整内容…');

  const fullText = 'A'.repeat(600);
  const cachedExpanded = resolveTaskResultExpandView({
    taskId: 'task-1',
    checkpointId: 'ckpt-1',
    rawResult: '1. 前段内容\n2. ...(truncated)',
    cachedFullResult: fullText,
    isExpanded: true,
    isLoading: false,
  });
  assert.equal(cachedExpanded.mode, 'full_cached');
  assert.equal(cachedExpanded.needsHydration, false);
  assert.equal(cachedExpanded.isExpandedView, true);
  assert.equal(cachedExpanded.displayText, fullText);
  assert.equal(cachedExpanded.toggleLabel, '收起全文 ▴');

  const shortView = resolveTaskResultExpandView({
    taskId: 'task-2',
    checkpointId: 'ckpt-2',
    rawResult: '简短结论',
    cachedFullResult: '',
    isExpanded: false,
    isLoading: false,
  });
  assert.equal(shortView.mode, 'full_short');
  assert.equal(shortView.isCollapsible, false);
  assert.equal(shortView.toggleLabel, '');
});

test('mergeTaskPreservingFullPayload keeps full hydrated checkpoint & directive across same-checkpoint compact patches, and replaces on new checkpoint', () => {
  const fullText = '完整交付报告正文\n'.repeat(60);
  const fullTask = {
    taskId: 'task-24fcbf74',
    directive: '完整任务需求说明'.repeat(40),
    status: 'ready_for_review',
    checkpoint: {
      checkpointId: 'ckpt-e219f70b',
      detail: fullText,
      compressed: {
        purpose: '方案②阶段 2',
        process: 'AGY (native) 单轮执行完成',
        result: fullText,
        summary: '摘要',
        fileChanges: [{ path: 'src/lib.rs' }],
      },
    },
    checkpoints: [{ checkpointId: 'ckpt-e219f70b' }],
  };
  const compactPatchSameCkpt = {
    taskId: 'task-24fcbf74',
    directive: '完整任务需求说明…(truncated)',
    status: 'ready_for_review',
    checkpoint: {
      checkpointId: 'ckpt-e219f70b',
      summary: '摘要',
      compressed: {
        result: '完整交付报告正文…(truncated)',
        summary: '摘要',
      },
    },
  };

  const merged = mergeTaskPreservingFullPayload(fullTask, compactPatchSameCkpt);
  assert.equal(merged.directive, fullTask.directive);
  assert.equal(merged.checkpoint.compressed.result, fullText);
  assert.equal(merged.checkpoint.detail, fullText);
  assert.equal(merged.checkpoint.compressed.process, 'AGY (native) 单轮执行完成');
  assert.equal(merged.checkpoints.length, 1);

  const newerCompactPatch = {
    taskId: 'task-24fcbf74',
    directive: '完整任务需求说明…(truncated)',
    status: 'succeeded',
    checkpoint: {
      checkpointId: 'ckpt-newer-2',
      summary: '新版摘要',
      compressed: {
        result: '新版结果',
        summary: '新版摘要',
      },
    },
  };
  const replaced = mergeTaskPreservingFullPayload(fullTask, newerCompactPatch);
  assert.equal(replaced.checkpoint.checkpointId, 'ckpt-newer-2');
  assert.equal(replaced.checkpoint.compressed.result, '新版结果');
  assert.equal(replaced.directive, fullTask.directive);
});

test('renderTaskConclusion renders clean preview + expand toggle when truncated, and full body + collapse toggle when expanded', () => {
  const fullResult = '# 完整交付总结\n\n' + '详细验收结果行。\n'.repeat(45);
  const compactTask = {
    taskId: 'task-24fcbf74',
    title: '方案②阶段 2',
    status: 'ready_for_review',
    checkpoint: {
      checkpointId: 'ckpt-e219f70b',
      compressed: {
        purpose: '方案②阶段 2',
        result: '1. 工作树与基线\n2. ...(truncated)',
        summary: '摘要',
      },
    },
  };
  const key = buildTaskResultCacheKey('task-24fcbf74', 'ckpt-e219f70b');
  const expandState = {
    fullCache: new Map(),
    expandedKeys: new Set(),
    loadingKeys: new Set(),
    errorByKey: new Map(),
  };

  const collapsedHtml = renderTaskConclusion(compactTask, [], [], expandState);
  assert.equal(collapsedHtml.includes('data-toggle-full-result="task-24fcbf74"'), true);
  assert.equal(collapsedHtml.includes('展开全文 ▾'), true);
  assert.equal(collapsedHtml.includes('(truncated)'), false);

  expandState.fullCache.set(key, fullResult);
  expandState.expandedKeys.add(key);
  const expandedHtml = renderTaskConclusion(compactTask, [], [], expandState);
  assert.equal(expandedHtml.includes('收起全文 ▴'), true);
  assert.equal(expandedHtml.includes('完整交付总结'), true);
  assert.equal(extractFullTaskResultText({ checkpoint: { compressed: { result: 'ok full' } } }), 'ok full');
});

test('renderInternalUrgentProgressHtml renders live pulse dot and activity timer for in_progress internal items', () => {
  const inProg = renderInternalUrgentProgressHtml({
    internalProgress: {
      state: 'in_progress',
      label: '父任务正在检查处置',
      actorLabel: 'Leader 修复线',
      lastActivityAt: '2026-12-16T08:10:00Z',
    },
  });
  assert.equal(inProg.pillsHtml.includes('pulse-dot'), true);
  assert.equal(inProg.pillsHtml.includes('父任务正在检查处置'), true);
  assert.equal(inProg.pillsHtml.includes('2026-12-16T08:10:00Z'), true);
  assert.equal(inProg.guidanceText, '父任务正在检查处置（Leader 修复线）');

  const orphan = renderInternalUrgentProgressHtml({
    internalProgress: {
      state: 'orphan_pending',
      label: '无活跃父任务 · 等待交互 Agent 核查',
      actorLabel: 'proj-a:explicit',
      lastActivityAt: '2026-12-16T08:00:00Z',
    },
  });
  assert.equal(orphan.pillsHtml.includes('pulse-dot'), false);
  assert.equal(orphan.pillsHtml.includes('无活跃父任务 · 等待交互 Agent 核查'), true);
  assert.equal(orphan.pillsHtml.includes('is-stalled'), false);

  const waitingParent = renderInternalUrgentProgressHtml({
    internalProgress: {
      state: 'waiting_parent',
      label: '已交回 · 等待 Lead 验收',
      actorLabel: 'proj-a:implicit',
      lastActivityAt: '2026-12-16T08:00:00Z',
    },
  });
  assert.equal(waitingParent.pillsHtml.includes('is-stalled'), false);
  assert.equal(waitingParent.pillsHtml.includes('is-waiting'), true);
});

