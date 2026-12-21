import test from 'node:test';
import assert from 'node:assert/strict';

import './hydrate-ui-schema.mjs';
import { state } from '../../docs/ui/state/store.js';
import { renderTaskCardHtml } from '../../docs/ui/components/task-card.js';

function makeFixtureTasks(approvalCreatedAt) {
  const rfrTask = {
    taskId: 'task-bb3f9f5c',
    projectId: 'proj-rc',
    title: '治主干既有红 + 32K 单独 PR',
    status: 'ready_for_review',
    stage: 'ready_for_review',
    semanticStage: '待验收',
    agentKey: 'proj-rc:implicit',
    currentOwner: 'global:ceo',
    creatorId: 'proj-rc:explicit',
    parentTaskId: null,
    ownerEpoch: 2,
    updatedAt: '2026-12-21T13:17:04Z',
    createdAt: '2026-12-21T07:45:05Z',
    checkpoint: { summary: 'handed off awaiting review' },
    availableOperations: [],
  };
  const ceoWaitTask = {
    taskId: 'task-72be6c9d',
    projectId: 'global',
    title: '转向可用技术路线并落地',
    status: 'waiting',
    stage: 'waiting_user',
    agentKey: 'global:ceo',
    currentOwner: 'user',
    creatorId: 'user',
    parentTaskId: null,
    ownerEpoch: 12,
    updatedAt: approvalCreatedAt,
    pendingApproval: {
      approvalId: 'apr-51d4b15a',
      requiresHuman: true,
      currentApprover: 'human',
      createdAt: approvalCreatedAt,
      reason: 'Choose plan A/B/C',
    },
  };
  return { rfrTask, ceoWaitTask };
}

test('Scenario 1: ReadyForReview card surfaces owner human-approval wait and jump link', () => {
  const prevAll = state.allTasks;
  const prevTasks = state.tasks;
  try {
    const { rfrTask, ceoWaitTask } = makeFixtureTasks('2026-12-21T13:37:37Z');
    state.allTasks = [rfrTask, ceoWaitTask];
    state.tasks = [rfrTask];

    const html = renderTaskCardHtml(rfrTask, false, { allowUserAction: true });
    assert.ok(
      html.includes('待你审批') || html.includes('等待你的审批'),
      `expected ReadyForReview card to show owner human-approval hint, got:\n${html}`
    );
    assert.ok(
      html.includes('data-select-agent="global:ceo"'),
      `expected ReadyForReview card to link to global:ceo, got:\n${html}`
    );
    assert.ok(
      html.includes('apr-51d4b15a'),
      `expected ReadyForReview card to mention approval id apr-51d4b15a, got:\n${html}`
    );
  } finally {
    state.allTasks = prevAll;
    state.tasks = prevTasks;
  }
});

test('Scenario 2: unrelated pre-existing owner approval does not badge ReadyForReview card', () => {
  const prevAll = state.allTasks;
  const prevTasks = state.tasks;
  try {
    const { rfrTask, ceoWaitTask } = makeFixtureTasks('2026-12-21T10:00:00Z');
    state.allTasks = [rfrTask, ceoWaitTask];
    state.tasks = [rfrTask];

    const html = renderTaskCardHtml(rfrTask, false, { allowUserAction: true });
    assert.ok(
      !html.includes('apr-51d4b15a'),
      `unrelated prior approval must NOT be attributed to task-bb3f9f5c, got:\n${html}`
    );
  } finally {
    state.allTasks = prevAll;
    state.tasks = prevTasks;
  }
});
