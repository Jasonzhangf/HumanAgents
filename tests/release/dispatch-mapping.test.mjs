import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '../..');

test('dispatch governance mapping preserves every classification and policy field from the Rust source', () => {
  execFileSync('python3', ['scripts/generate-dispatch-mapping.py', '--check'], { cwd: root });
  const text = fs.readFileSync(path.join(root, '.tables/modules/swarm-dispatch-admission.md'), 'utf8');
  const rows = text.split('\n').filter((line) => line.startsWith('| SwarmDispatchAdmission |'))
    .map((line) => line.split('|').slice(2, 7).map((cell) => cell.trim()));
  assert.deepEqual(rows.map(([canonical, wire, policy, escalation]) => [canonical, wire, policy, escalation]), [
    ['Simple', 'simple', 'task_kind=Simple; default_for_task_kind=true; archive_requirement=None; review_policy=Exempt', 'none'],
    ['Fast', 'fast', 'task_kind=Fast; default_for_task_kind=true; archive_requirement=None; review_policy=Exempt', 'none'],
    ['Search', 'search', 'task_kind=Search; default_for_task_kind=true; archive_requirement=None; review_policy=Exempt', 'none'],
    ['Discussion', 'discussion', 'task_kind=Simple; default_for_task_kind=false; archive_requirement=None; review_policy=Exempt', 'none'],
    ['Bug', 'bug', 'task_kind=Debug; default_for_task_kind=false; archive_requirement=ActiveBug; review_policy=RequiredOnEngineeringDelivery', 'none'],
    ['Debug', 'debug', 'task_kind=Debug; default_for_task_kind=true; archive_requirement=ActiveBug; review_policy=RequiredAlways', 'none'],
    ['Feature', 'feature', 'task_kind=Coding; default_for_task_kind=false; archive_requirement=ActiveFeature; review_policy=RequiredOnEngineeringDelivery', 'none'],
    ['Dev', 'dev', 'task_kind=Coding; default_for_task_kind=true; archive_requirement=ActiveBugOrFeature; review_policy=RequiredAlways', 'none'],
    ['Work', 'work', 'task_kind=Work; default_for_task_kind=true; archive_requirement=ActiveBugOrFeature; review_policy=RequiredAlways', 'none'],
  ]);
  const source = fs.readFileSync(path.join(root, 'crates/ha-operators/src/fsm/dispatch_policy_op.rs'), 'utf8').split('\n');
  for (const row of rows) {
    const line = Number(row[4].split(':').at(-1));
    assert.equal(source[line - 1].trim(), 'SwarmDispatchAdmissionRow {');
    assert.ok(source[line + 3].includes(`default_for_task_kind: ${row[2].match(/default_for_task_kind=(true|false)/)[1]},`));
  }
});
