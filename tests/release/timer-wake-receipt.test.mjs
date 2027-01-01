import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), 'utf8');

test('unbound timer FireNow settles a durable occurrence instead of treating enqueue as delivery', () => {
  const timers = source('crates/ha-runtime/src/patrol_timer_runtime/timers.rs');
  const fireNow = timers.slice(timers.indexOf('ha_operators::fsm::TimerFireAdmissionAction::FireNow'));
  assert.match(fireNow, /settle_agent_timer_wake/);
  assert.doesNotMatch(fireNow, /\.send_agent_comm\(/);
  assert.match(timers, /timer_wake_has_attempt/);
  assert.match(source('crates/ha-runtime/src/inbox.rs'), /confirm_timer_wakes\(holder, &seen.pending_timer_wake_ids, task_id\)/);
});
