import test from 'node:test';
import assert from 'node:assert/strict';

test('gate_sse_consumption: real controller consumes task and credential events and fences obsolete streams', { timeout: 3000 }, async (t) => {
  const { createRuntimeSyncController } = await import('../../docs/ui/operators/runtime-sync.js');
  const { createInitialUiStoreState } = await import('../../docs/ui/state/store.js');
  const globals = ['document', 'window', 'EventSource'].map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]);
  const streams = [];
  const calls = [];
  const windows = [];
  const modals = [];
  let url = 'http://node-a/api/events';
  let rendered;
  const renderDone = new Promise((resolve) => { rendered = resolve; });
  class Stream extends EventTarget {
    closed = false;
    close() { this.closed = true; }
    emit(kind, data) {
      const ev = new Event('update');
      ev.data = JSON.stringify({ kind, data });
      this.dispatchEvent(ev);
    }
  }
  try {
    globalThis.document = { hidden: false, getElementById: () => null, querySelector: () => null };
    globalThis.window = { dispatchEvent: (ev) => { windows.push(ev); } };
    globalThis.EventSource = Stream;
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const state = createInitialUiStoreState();
    state.viewMode = 'task';
    state.projId = 'sse-project';
    const task = { taskId: 'sse-task', projectId: 'sse-project', title: 'SSE updated task', status: 'running' };
    const controller = createRuntimeSyncController({
      state, buildDaemonUrl: () => url, els: {},
      apiClient: {
        openEventStream: (route) => { assert.equal(route, '/api/events'); const stream = new Stream(); streams.push(stream); return stream; },
        getTaskCompact: async (id) => { calls.push(id); return { task, tasksVersion: 7 }; },
        getStateSnapshot: async () => ({ unchanged: true }),
      },
      appRenderer: { schedule: async () => { rendered(); } },
      openVaultModal: (args) => { modals.push(args); },
    });
    controller.syncEventStreamTarget();
    streams[0].emit('unregistered.event', { taskId: 'ignored' });
    t.mock.timers.tick(1000);
    assert.deepEqual(calls, []);
    assert.deepEqual(modals, []);
    assert.deepEqual(windows, []);

    streams[0].emit('task.updated', { taskId: task.taskId });
    t.mock.timers.tick(1000);
    await renderDone;
    assert.deepEqual(calls, [task.taskId]);
    assert.deepEqual(state.tasks.find((item) => item.taskId === task.taskId), task);
    assert.equal(state.tasksVersion, 7);

    streams[0].emit('vault.credential_required', { deviceKey: 'node-a', machineName: 'Host A', username: 'user', credentialKind: 'sudo', reason: 'install' });
    assert.equal(modals.length, 1);
    assert.equal(modals[0].deviceKey, 'node-a');
    assert.equal(modals[0].reason, 'install');
    url = 'http://node-b/api/events';
    controller.syncEventStreamTarget();
    assert.equal(streams[0].closed, true);
    streams[0].emit('task.updated', { taskId: 'obsolete' });
    streams[0].emit('vault.credential_required', { deviceKey: 'obsolete' });
    t.mock.timers.tick(1000);
    assert.deepEqual(calls, [task.taskId]);
    assert.equal(modals.length, 1);
  } finally {
    streams.forEach((stream) => stream.close());
    t.mock.timers.reset();
    for (const [key, descriptor] of globals) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  }
});
