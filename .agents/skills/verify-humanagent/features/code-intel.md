# Code intel (P4-A code.op expansion)

P4-A expands `code.op` from five actions to the 13 canonical `nn-code` subcommands, adding `files`, `slice`, `git`, `struct`, `batch`, `diff_impact`, `locate_read`, and `trace` plus the `withTrace`/`compact`/`last`/`runId` top-level parameters, so read-only code intelligence no longer needs shell escape hatches.

## Sub-features

- `code-op-contract` declares all 13 actions in `crates/ha-config/src/op_contract_table.rs` with the nested `params` shapes for `files`/`slice`/`git`/`struct`/`diff_impact`/`locate_read`/`batch` and the `trace` `last`/`runId` exclusivity.
- `code-op-lowering` maps every action to its native `nn-code` subcommand (`value-flow`, `diff-impact` keep hyphenated child names in `batch`) while preserving native parameters.
- `code-op-native-batch` serializes `batch.requests=[{id,cmd,args}]` to stdin JSON and returns ordered per-request results, stopping before a refused request.
- `code-op-trace-and-provenance` supports `withTrace: true` alongside compact output and `trace` via `last: true` or `runId`, scoped to the workspace and `~/.humanagent`.
- `code-op-seatbelt-readonly` runs every action under the macOS Seatbelt read-only profile, refusing traversal, symlink escapes, and repository overrides without payload.

## How to get to it (user POV)

- Call `code.op(action="search", params={"pattern": "...", "regex": true})` for literal-or-regex search, `files`/`slice`/`struct`/`git`/`diff_impact`/`locate_read` for structural reads, `batch` for multi-request single-shot runs, and `trace` with `last: true` or `runId` to inspect a prior run.
- Add `withTrace: true` to any compact answer to get `executionTrace` and `provenanceCommand` back.
- Run `scripts/verify-p4a-code-intel.mjs` for the automated acceptance gate.

## Driving it with verify-p4a-code-intel.mjs

Preconditions:

- Host is macOS with `/usr/bin/sandbox-exec` executable (Seatbelt).
- `~/.nn-node/bin/nn-code` is installed, `codesign --verify --strict` passes, and its signing authority is `Apple Development:`.
- `CARGO_TARGET_DIR` defaults to `/Volumes/extension/tmp/humanagent/target-p4a-code-intel`.

- **Run the gate.** `node scripts/verify-p4a-code-intel.mjs` verifies its own checkout and runs four cargo verifications with `--test-threads=1 --show-output`.
- **Contract assertions (ha-config).** `verify(['ha-config', '--lib', 'p4a_code_contract_'], [...])` must report exactly these two passing test names: `p4a_code_contract_preserves_existing_actions_and_adds_canonical_actions` and `p4a_code_contract_documents_trace_search_and_native_batch_shape`.
- **Lowering and legacy blackbox (ha-operators).** `code_op_lowers_all_actions_and_keeps_native_parameters`, the four `bug0199_` tests in `nncode_code_intel_backend_blackbox`, and the 14 `macos::` tests in `nncode_p4a_blackbox` must pass with zero `skip`/`skipped`/`skipping` output.
- **Unavailable preconditions.** If macOS, `/usr/bin/sandbox-exec`, or the signed `nn-code` binary is missing, report the path as unavailable with the attempted command; never report the feature as passed.

## Gotchas

- The driver asserts no `skip`/`skipped`/`skipping` text in test output; a logging early-return instead of `#[ignore]` fails the gate.
- `code.op` `search` defaults to literal matching; regex needs `params.regex: true` (`BUG-proj-787818a8-0213`), and both the row description and the `params` description must keep that text.
- `trace` requires exactly one of `last: true` or `runId`; `batch` rejects an outer `compact`.
- `EXPECTED_NN_CODE_VERSION = "2.0.0-single-table"` and the Seatbelt write-isolation boundary must stay unchanged.
- Run only after the shared integration checkout is frozen. For index-projection proof, the caller must first prepare a fresh projection; this driver does not create one. Historical source results are not current integration proof.
