#!/usr/bin/env node
/**
 * Self-check for gate `ontology.task_lifecycle_ownership@1`
 * (registered in verification-map as `ontology_task_lifecycle_ownership`).
 *
 * Proves the gate is BOUND and ENFORCED, not merely a string in memory:
 *  1. DECLARATION  - the gate id is registered in .appsdk/maps/verification-map.json
 *                    with a real producer and a runnable command.
 *  2. WIRING       - .appsdk/maps/function-map.json wires that gate into function
 *                    `task_lifecycle_ownership` through `required_gates`.
 *  3. ENFORCEMENT  - the kernel actually refuses to let an executor close a task,
 *                    i.e. a worker's own Cycle/Run terminal result can never be
 *                    copied into the whole-Task state (TASK_CLOSE_FORBIDDEN).
 *
 * Zero-dependency (node:test + node:fs), mirroring tests/release/*.mjs.
 * Run: node scripts/ontology-task-lifecycle-gate-check.mjs
 *      (run `pnpm build:kernel` first to enable check 3)
 */
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const projectRoot = join(fileURLToPath(import.meta.url), '..', '..');
const GATE_ID = 'ontology_task_lifecycle_ownership';
const MEMORY_CHECK = 'ontology.task_lifecycle_ownership@1';

function readJson(...candidates) {
  let lastErr;
  for (const rel of candidates) {
    try {
      return JSON.parse(readFileSync(join(projectRoot, rel), 'utf8'));
    } catch (err) {
      lastErr = err;
    }
  }
  throw lastErr;
}

const verificationMap = readJson(
  '.appsdk/maps/verification-map.json',
  '.appsdk/contracts/maps/verification-map.json',
);
const functionMap = readJson(
  '.appsdk/maps/function-map.json',
  '.appsdk/contracts/maps/function-map.json',
);

test('1. gate is declared in verification-map with a runnable command', () => {
  const gate = verificationMap.gates.find((g) => g.gate_id === GATE_ID);
  assert.ok(gate, `gate ${GATE_ID} must be registered in verification-map.json`);
  assert.equal(gate.producer, 'packages/kernel::operators/task-ops');
  assert.ok(gate.command && gate.command.length > 0, 'gate must carry a runnable verification command');
  assert.ok(gate.required_for.includes('release'), 'gate must be required for release');
  assert.ok(gate.human_contract && gate.human_contract.length > 0, 'gate must carry its human contract');
});

test('2. gate is wired into function task_lifecycle_ownership', () => {
  const fn = functionMap.functions.find((f) => f.function_id === 'task_lifecycle_ownership');
  assert.ok(fn, 'function task_lifecycle_ownership must exist in function-map.json');
  assert.ok(
    fn.required_gates.includes(GATE_ID),
    `function must declare required_gates including ${GATE_ID}`,
  );
  assert.equal(fn.owner, 'packages/kernel::operators/task-ops');
});

test('3. kernel enforces closure authority (executor cannot close task)', async (t) => {
  const modPath = join(projectRoot, 'packages/kernel/dist/operators/task-ops.js');
  const storePath = join(projectRoot, 'packages/kernel/dist/jsonl-store.js');
  let mod;
  let storeMod;
  try {
    mod = await import(modPath);
    storeMod = await import(storePath);
  } catch {
    t.skip('kernel dist missing; run `pnpm build:kernel` to exercise the runtime assertion');
    return;
  }

  assert.equal(typeof mod.canActorCloseTask, 'function', 'canActorCloseTask must be exported');
  assert.equal(typeof mod.taskCloseOp, 'function', 'taskCloseOp must be exported');

  // Prefer an in-repo scratch dir: sandboxed runners often forbid the OS temp dir.
  const scratchBase = join(projectRoot, 'node_modules', '.cache');
  let root;
  try {
    mkdirSync(scratchBase, { recursive: true });
    root = mkdtempSync(join(scratchBase, 'ha-gate-tlc-'));
  } catch {
    root = mkdtempSync(join(tmpdir(), 'ha-gate-tlc-'));
  }
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const store = new storeMod.JsonlStore(join(root, 'ws'));

  const created = mod.taskCreateOp(store, {
    title: 'gate fixture',
    directive: 'prove task_lifecycle_ownership gate is enforced',
    creatorId: 'creator-agent',
    initialOwner: 'worker-agent',
  });

  // Illegal case: an executor (not the creator) tries to close the task.
  assert.throws(
    () => mod.taskCloseOp(store, { taskId: created.taskId, callerId: 'worker-agent' }),
    (err) => err && err.code === 'TASK_CLOSE_FORBIDDEN',
    'executor must NOT close the task: its own terminal result may never become whole-Task state',
  );

  // Legal case: the creator holds closure authority.
  const closed = mod.taskCloseOp(store, {
    taskId: created.taskId,
    callerId: 'creator-agent',
    outcome: 'succeeded',
  });
  assert.equal(closed.stage, 'closed');
  assert.equal(closed.closedBy, 'creator-agent');
});
