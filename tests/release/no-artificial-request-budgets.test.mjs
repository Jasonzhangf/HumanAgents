import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');

test('runtime config, tool loop, and prompts contain zero artificial request budget caps while keeping context and max_tokens limits', () => {
  const roleBudgetSrc = fs.readFileSync(
    path.join(repoRoot, 'crates/ha-config/src/role_budget_table.rs'),
    'utf8',
  );
  assert.ok(
    !roleBudgetSrc.includes('RoleBudgetEnforcement::Hard'),
    'ROLE_TURN_BUDGET_POLICY_TABLE must not enforce Hard artificial request/call truncation',
  );
  assert.ok(
    !roleBudgetSrc.includes('max_tool_calls: 10') && !roleBudgetSrc.includes('max_tool_calls: 3'),
    'ROLE_TURN_BUDGET_POLICY_TABLE must not set artificial 3-call or 10-call ceilings',
  );

  const schemaSrc = fs.readFileSync(
    path.join(repoRoot, 'crates/ha-config/src/schema.rs'),
    'utf8',
  );
  assert.match(
    schemaSrc,
    /pub const DEFAULT_CHECKPOINT_INTERVAL_STEPS:\s*usize\s*=\s*0;/,
    'DEFAULT_CHECKPOINT_INTERVAL_STEPS must be 0 so only standard context window limits trigger compaction',
  );
  assert.match(
    schemaSrc,
    /pub const DEFAULT_CONTEXT_WINDOW_TOKENS:\s*usize\s*=\s*262_144;/,
    'standard context window limit must remain preserved',
  );
  assert.match(
    schemaSrc,
    /pub const DEFAULT_MAX_OUTPUT_TOKENS:\s*u64\s*=\s*ha_types::DEFAULT_MAX_OUTPUT_TOKENS;/,
    'standard max_tokens limit must remain preserved',
  );

  const toolExecSrc = fs.readFileSync(
    path.join(repoRoot, 'crates/ha-runtime/src/turn_loop/tool_exec.rs'),
    'utf8',
  );
  assert.ok(
    !toolExecSrc.includes('plan_role_budget_denials'),
    'execute_turn_tools must not deny or truncate tool calls via artificial plan_role_budget_denials',
  );

  for (const relPrompt of [
    'crates/ha-config/prompts/items/role_reviewer.md',
    'crates/ha-config/prompts/items/role_explicit.md',
    'crates/ha-config/prompts/items/role_ceo.md',
    'crates/ha-config/prompts/items/user_relation_explicit_ceo.md',
  ]) {
    const promptText = fs.readFileSync(path.join(repoRoot, relPrompt), 'utf8');
    assert.ok(
      !promptText.includes('ROLE_BUDGET_REVIEWER_MAX_TOOL_CALLS') &&
        !promptText.includes('ROLE_BUDGET_EXPLICIT_QA_MAX_TOOL_CALLS') &&
        !promptText.includes('Calls Budget'),
      `${relPrompt} must not impose artificial call-count budget ceilings`,
    );
  }
});
