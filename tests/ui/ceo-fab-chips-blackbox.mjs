import test from 'node:test';
import assert from 'node:assert/strict';

import {
  CEO_FAB_VISUAL_STATE_TABLE,
  UiCeoFabStateChip,
  clampCeoFabPosition,
  evaluateCeoFabState,
} from '../../docs/ui/operators/ceo-fab-chips.js';
import './hydrate-ui-schema.mjs';

test('CEO_FAB_VISUAL_STATE_TABLE declares all 4 mutually-exclusive states with strict priority and motion', () => {
  assert.deepEqual(
    CEO_FAB_VISUAL_STATE_TABLE.map((r) => r.id),
    ['problem', 'running', 'result', 'idle'],
  );
  assert.equal(CEO_FAB_VISUAL_STATE_TABLE[0].motion, 'pulse-fast');
  assert.equal(CEO_FAB_VISUAL_STATE_TABLE[0].colorToken, 'red');
  assert.equal(CEO_FAB_VISUAL_STATE_TABLE[1].motion, 'breathe-slow');
  assert.equal(CEO_FAB_VISUAL_STATE_TABLE[1].colorToken, 'blue');
  assert.equal(CEO_FAB_VISUAL_STATE_TABLE[2].motion, 'steady-glow');
  assert.equal(CEO_FAB_VISUAL_STATE_TABLE[2].colorToken, 'green');
  assert.equal(CEO_FAB_VISUAL_STATE_TABLE[3].motion, 'steady');
  assert.equal(UiCeoFabStateChip.effect, 'Pure');
});

test('CEO floating ball prioritizes problem (approval & unacked failure) > running > result > idle', () => {
  const succeededTask = {
    taskId: 't-ok',
    projectId: 'global',
    agentKey: 'global:ceo',
    status: 'succeeded',
    stage: 'closed',
    title: '完成全机状态核查',
    updatedAt: '2026-12-18T10:05:00Z',
  };
  const runningTask = {
    taskId: 't-run',
    projectId: 'global',
    agentKey: 'global:implicit',
    status: 'running',
    runtimeStatus: 'running',
    title: '生成跨项目汇总报表',
    updatedAt: '2026-12-18T10:06:00Z',
  };
  const waitingTask = {
    taskId: 't-wait',
    projectId: 'global',
    agentKey: 'global:ceo',
    status: 'waiting',
    stage: 'waiting_user',
    title: '确认跨机清理规格',
    pendingApproval: {
      requiresHuman: true,
      currentApprover: 'human',
      kind: 'feedback',
    },
    updatedAt: '2026-12-18T10:07:00Z',
  };
  const failedTask = {
    taskId: 't-fail',
    projectId: 'global',
    agentKey: 'global:implicit',
    status: 'failed',
    stage: 'open',
    title: '远端脚本执行失败',
    updatedAt: '2026-12-18T10:08:00Z',
  };
  const projectTask = {
    taskId: 't-proj-fail',
    projectId: 'proj-alpha',
    agentKey: 'proj-alpha:explicit',
    status: 'failed',
    stage: 'open',
    title: '项目内失败不影响 CEO 悬浮球',
    updatedAt: '2026-12-18T10:09:00Z',
  };

  // Approval waiting beats running + result -> problem (red fast pulse)
  const problemApproval = evaluateCeoFabState({
    allTasks: [succeededTask, runningTask, waitingTask],
    seenResultTs: 0,
  });
  assert.equal(problemApproval.stateId, 'problem');
  assert.equal(problemApproval.visualState.motion, 'pulse-fast');
  assert.equal(problemApproval.badgeCount, 1);
  assert.equal(problemApproval.statusText, 'CEO 待你确认 1');
  assert.deepEqual(problemApproval.waitingApprovals.map((t) => t.taskId), ['t-wait']);

  // Unacknowledged global failure also triggers problem; project-scoped failure does not
  const problemFail = evaluateCeoFabState({
    allTasks: [succeededTask, failedTask, projectTask],
    seenResultTs: Date.parse('2026-12-18T10:07:00Z'),
  });
  assert.equal(problemFail.stateId, 'problem');
  assert.equal(problemFail.statusText, 'CEO 有问题 1');
  assert.equal(problemFail.failedTasks.length, 1);

  const ignoreOtherProj = evaluateCeoFabState({
    allTasks: [projectTask],
    seenResultTs: 0,
  });
  assert.equal(ignoreOtherProj.stateId, 'idle');

  // Running on global:implicit beats unread result -> running (blue slow breathe)
  const runningState = evaluateCeoFabState({
    allTasks: [succeededTask, runningTask],
    seenResultTs: 0,
  });
  assert.equal(runningState.stateId, 'running');
  assert.equal(runningState.visualState.motion, 'breathe-slow');
  assert.equal(runningState.badgeCount, 1);
  assert.equal(runningState.statusText, 'CEO 执行中 1');

  // Active intake on global:ceo also triggers running
  const intakeRunning = evaluateCeoFabState({
    allTasks: [succeededTask],
    activeIntakes: [{ requestId: 'in-1', agentKey: 'global:ceo', text: '查询全网机器' }],
    seenResultTs: Date.parse('2026-12-18T10:06:00Z'),
  });
  assert.equal(intakeRunning.stateId, 'running');
  assert.equal(intakeRunning.badgeCount, 1);

  // Unread succeeded task triggers steady green glow result state
  const resultState = evaluateCeoFabState({
    allTasks: [succeededTask],
    seenResultTs: Date.parse('2026-12-18T10:04:00Z'),
  });
  assert.equal(resultState.stateId, 'result');
  assert.equal(resultState.visualState.motion, 'steady-glow');
  assert.equal(resultState.statusText, 'CEO 有新结果');
  assert.equal(resultState.badgeCount, 1);

  // Once seenResultTs >= updatedAt, transitions cleanly to idle
  const seenState = evaluateCeoFabState({
    allTasks: [succeededTask],
    seenResultTs: Date.parse('2026-12-18T10:05:00Z'),
  });
  assert.equal(seenState.stateId, 'idle');
  assert.equal(seenState.badgeCount, 0);
  assert.equal(seenState.statusText, 'CEO 就绪');
});

test('CEO floating ball visibility and viewport clamping', () => {
  assert.equal(
    evaluateCeoFabState({
      currentViewMode: 'agent',
      currentAgentKey: 'global:ceo',
      currentActivePanel: '',
      drawerOpen: false,
    }).shouldHideFab,
    true,
  );
  assert.equal(
    evaluateCeoFabState({
      currentViewMode: 'agent',
      currentAgentKey: 'global:ceo',
      currentActivePanel: 'overview',
      drawerOpen: false,
    }).shouldHideFab,
    false,
  );
  assert.equal(
    evaluateCeoFabState({
      currentViewMode: 'agent',
      currentAgentKey: 'proj-alpha:explicit',
      currentActivePanel: '',
      drawerOpen: false,
    }).shouldHideFab,
    false,
  );
  assert.equal(
    evaluateCeoFabState({
      currentViewMode: 'agent',
      currentAgentKey: 'global:ceo',
      currentActivePanel: '',
      drawerOpen: true,
    }).shouldHideFab,
    false,
  );

  // Desktop & mobile drag clamping
  assert.deepEqual(
    clampCeoFabPosition({ x: -100, y: 10, viewportWidth: 1280, viewportHeight: 800 }),
    { x: 12, y: 56 },
  );
  assert.deepEqual(
    clampCeoFabPosition({ x: 9999, y: 9999, viewportWidth: 390, viewportHeight: 844 }),
    { x: 330, y: 740 },
  );
});

test('File attachment policy and composer submit accept uploaded inbound files', async () => {
  const {
    evaluateFileAttachmentCandidate,
    formatInboundFileContextLines,
    planComposerSubmit,
  } = await import('../../docs/ui/operators/composer-submit-chips.js');

  assert.equal(
    evaluateFileAttachmentCandidate({ fileName: 'spec.pdf', mimeType: 'application/pdf', sizeBytes: 1024, currentCount: 0 }).admitted,
    true,
  );
  assert.equal(
    evaluateFileAttachmentCandidate({ fileName: 'empty.pdf', mimeType: 'application/pdf', sizeBytes: 0, currentCount: 0 }).admitted,
    false,
  );
  assert.equal(
    evaluateFileAttachmentCandidate({ fileName: 'huge.zip', mimeType: 'application/zip', sizeBytes: 26 * 1024 * 1024, currentCount: 0 }).admitted,
    false,
  );

  const files = [{ name: 'spec.pdf', sizeBytes: 2048, hostPath: '/root/.humanagent/artifacts/inbound/2026-12-18/abcd-spec.pdf' }];
  assert.ok(formatInboundFileContextLines(files).includes('[附件文档] /root/.humanagent/artifacts/inbound/2026-12-18/abcd-spec.pdf（2.0 KB）'));

  const planned = planComposerSubmit({
    trigger: 'submit',
    rawInput: '',
    pendingFiles: files,
    agent: { key: 'global:ceo', role: 'ceo' },
  });
  assert.equal(planned.action, 'send');
  assert.ok(planned.payload.input.includes('abcd-spec.pdf'));
});
