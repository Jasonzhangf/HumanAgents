// Run from the integration checkout or from an externally prepared index projection.
// This driver verifies its own checkout; it does not create or alter a Git index.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { accessSync, constants } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const cwd = fileURLToPath(new URL('../', import.meta.url));
const env = {
  ...process.env,
  CARGO_TARGET_DIR: process.env.CARGO_TARGET_DIR || '/Volumes/extension/tmp/humanagent/target-p4a-code-intel',
};

function run(program, args) {
  console.log('+', program, ...args);
  const result = spawnSync(program, args, { cwd, env, encoding: 'utf8' });
  if (result.error) throw result.error;
  process.stdout.write(result.stdout);
  process.stderr.write(result.stderr);
  assert.equal(result.status, 0, `${program} failed (${result.signal ?? result.status})`);
  return result;
}

// --show-output exposes tests that log a skip and return instead of #[ignore].
function verify(target, required) {
  const baseArgs = [
    '--color=never', '-p', ...target,
    '--', '--test-threads=1', '--format=pretty', '--show-output',
  ];
  console.log('+', 'cargo', 'test', '--locked', ...baseArgs);
  let result = spawnSync('cargo', ['test', '--locked', ...baseArgs], { cwd, env, encoding: 'utf8' });
  if (result.error) throw result.error;
  if (result.status !== 0 && /the argument '--locked' cannot be used multiple times/.test(result.stderr)) {
    result = spawnSync('cargo', ['test', ...baseArgs], { cwd, env, encoding: 'utf8' });
    if (result.error) throw result.error;
  }
  process.stdout.write(result.stdout);
  process.stderr.write(result.stderr);
  assert.equal(result.status, 0, `cargo failed (${result.signal ?? result.status})`);
  const { stdout, stderr } = result;
  assert.doesNotMatch(`${stdout}\n${stderr}`, /\bskip(?:ping|ped)?\b/i);
  assert.match(stdout, /^test result: ok\. [1-9]\d* passed; 0 failed; 0 ignored;/m);
  const passed = new Set(Array.from(stdout.matchAll(/^test (\S+) \.\.\. ok$/gm), m => m[1]));
  for (const name of required) {
    assert([...passed].some(test => test === name || test.endsWith(`::${name}`)), `Missing pass: ${name}`);
  }
}

assert.equal(process.platform, 'darwin', 'P4-A requires macOS Seatbelt');
accessSync('/usr/bin/sandbox-exec', constants.X_OK);
const binary = join(env.HOME, '.nn-node/bin/nn-code');
accessSync(binary, constants.X_OK);
run('/usr/bin/codesign', ['--verify', '--strict', binary]);
assert.match(run('/usr/bin/codesign', ['-dv', '--verbose=2', binary]).stderr, /^Authority=Apple Development:/m);
run(binary, ['--version']);
console.log('CARGO_TARGET_DIR:', env.CARGO_TARGET_DIR);

verify(['ha-config', '--lib', 'p4a_code_contract_'], [
  'p4a_code_contract_preserves_existing_actions_and_adds_canonical_actions',
  'p4a_code_contract_documents_trace_search_and_native_batch_shape',
]);
verify(['ha-operators', '--lib', 'code_op_lowers_all_actions_and_keeps_native_parameters'], [
  'code_op_lowers_all_actions_and_keeps_native_parameters',
]);
verify(['ha-operators', '--test', 'nncode_code_intel_backend_blackbox', 'bug0199_'], [
  'bug0199_search_envelope_preserves_trace_and_loose_evidence',
  'bug0199_single_language_symbols_not_found_preserves_trace',
  'bug0199_code_op_real_search_not_found_envelope',
  'bug0199_code_op_real_single_language_symbols_not_found_trace',
]);
verify(['ha-operators', '--test', 'nncode_p4a_blackbox'], [
  'macos::original_five_public_actions_keep_native_diagnostics_and_honest_partial',
  'macos::files_slice_and_struct_execute_under_real_readonly_seatbelt',
  'macos::extended_search_files_count_multiline_and_context_are_delivered',
  'macos::default_compact_not_found_keeps_bug0199_execution_trace',
  'macos::compact_with_trace_preserves_provenance_and_full_mode_is_forwarded',
  'macos::batch_writes_native_stdin_and_returns_ordered_successes_then_safe_refusal',
  'macos::batch_stops_before_slice_if_refusal_precedes_it',
  'macos::git_readonly_subcommands_and_diff_impact_preserve_repository',
  'macos::locate_read_preserves_native_slices_and_budgets',
  'macos::traversal_symlink_and_batch_repo_overrides_are_refused_without_payload',
  'macos::trace_last_and_owned_run_id_are_workspace_and_humanagent_scoped',
  'macos::git_external_driver_cannot_execute_or_write_and_mutation_is_refused',
  'macos::fixture_forwarder_proves_kernel_seatbelt_at_public_entry',
  'macos::fixture_only_rejected_and_error_precede_multilanguage_success',
]);
