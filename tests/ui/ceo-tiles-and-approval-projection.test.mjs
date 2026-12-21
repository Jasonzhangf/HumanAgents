import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { evaluateCeoFabState } from '../../docs/ui/operators/ceo-fab-chips.js';

const ROOT = process.cwd();

test('CEO floating ball ignores local project approvals even when raw projectId is global', () => {
  const result = evaluateCeoFabState({
    allTasks: [
      {
        taskId: 'task-bec38a7b',
        title: '[Dry-Run] skill:web-search@v0001',
        status: 'waiting',
        stage: 'waiting_user',
        projectId: 'global',
        attributedProjectId: 'proj-43ed7fd5',
        agentKey: 'global:tech_master',
        attributedAgentKey: 'proj-43ed7fd5:tech_master',
        pendingApproval: {
          approvalId: 'apr-54285089',
          requiresHuman: true,
          currentApprover: 'human',
        },
      },
    ],
    globalProjects: [{ id: 'global', name: '全局总控处理中心', agents: [{ key: 'global:ceo', role: 'ceo' }] }],
    workspaces: [{ id: 'ws-server', name: 'server', projects: [{ id: 'proj-43ed7fd5', name: 'server', agents: [{ key: 'proj-43ed7fd5:explicit', role: 'explicit' }] }] }],
    authoritativeProjection: {
      global: { liveCount: 0, waitingCount: 0, activeProjectCount: 0 },
      projects: {
        global: { liveCount: 0, waitingCount: 0 },
        'proj-43ed7fd5': { liveCount: 0, waitingCount: 1 },
      },
      agents: {
        'global:ceo': { liveCount: 0, waitingCount: 0, runtimeStatus: 'idle', activeTaskIds: [] },
        'global:implicit': { liveCount: 0, waitingCount: 0, runtimeStatus: 'idle', activeTaskIds: [] },
      },
    },
  });

  assert.notEqual(result.stateId, 'problem', 'local project human approval must NOT turn floating CEO ball red');
  assert.equal(result.badgeCount, 0);
  assert.equal(result.waitingApprovals.length, 0);
});

test('CEO floating ball still alerts when a genuinely global approval requires human', () => {
  const result = evaluateCeoFabState({
    allTasks: [
      {
        taskId: 'task-global-1',
        title: 'Global cluster decision',
        status: 'waiting',
        stage: 'waiting_user',
        projectId: 'global',
        attributedProjectId: 'global',
        agentKey: 'global:ceo',
        pendingApproval: {
          approvalId: 'apr-g1',
          requiresHuman: true,
          currentApprover: 'human',
        },
      },
    ],
    globalProjects: [{ id: 'global', name: '全局总控处理中心', agents: [{ key: 'global:ceo', role: 'ceo' }] }],
    workspaces: [],
    authoritativeProjection: {
      global: { liveCount: 0, waitingCount: 1, activeProjectCount: 1 },
      projects: { global: { liveCount: 0, waitingCount: 1 } },
      agents: {
        'global:ceo': { liveCount: 0, waitingCount: 1, runtimeStatus: 'idle', activeTaskIds: [] },
      },
    },
  });

  assert.equal(result.stateId, 'problem');
  assert.equal(result.badgeCount, 1);
});

test('V1 project-overview.js and global-dashboard.js render compact CEO square tiles with read-only approval projection', () => {
  const overviewSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/project-overview.js'), 'utf8');
  const dashboardSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/views/global-dashboard.js'), 'utf8');
  const stylesSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/styles.css'), 'utf8');

  assert.ok(overviewSrc.includes('pc-ceo-tile-grid'));
  assert.ok(overviewSrc.includes('pc-ceo-proj-tile'));
  assert.ok(overviewSrc.includes('pc-ceo-tile-drawer'));
  assert.ok(overviewSrc.includes('前往原项目裁决'));
  assert.ok(overviewSrc.includes('各项目待裁决汇总投影'));
  assert.ok(!overviewSrc.includes("const openByDefault = gIdx < 3 ? ' open' : ''"), 'must remove flat sprawl openByDefault');

  assert.ok(dashboardSrc.includes('pc-ceo-tile-grid'));
  assert.ok(dashboardSrc.includes('pc-ceo-proj-tile'));
  assert.ok(dashboardSrc.includes('pc-ceo-tile-drawer'));
  assert.ok(dashboardSrc.includes('前往原项目审批'));

  assert.ok(stylesSrc.includes('.pc-ceo-tile-grid'));
  assert.ok(stylesSrc.includes('.pc-ceo-proj-tile'));
  assert.ok(stylesSrc.includes('.pc-ceo-tile-drawer'));
});
