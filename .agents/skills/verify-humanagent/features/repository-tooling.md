# Repository tooling hooks and CI

Verify the repository's hook and CI entry points separately from the runtime daemon. The [tooling contract](../../../../docs/implementation/repository-chip-tooling-contract.md) defines the supported commit-message and exact-candidate proof boundaries.

## Sub-features

- Real Bash pre-commit and commit-msg invocation with explicit message-file forwarding.
- First-failure propagation without suppressed stderr or a no-message Bug retry.
- One canonical chip runner in affected CI, using a committed base range.
- Canonical Feature lifecycle and Chain-aware scanner coverage, separate from hook process doubles.

## How to get to it (user POV)

Run from the isolated repository worktree. Keep temporary evidence under `/Volumes/extension/tmp/humanagent/`. Do not launch a daemon or use the host runtime data directory. Do not modify the Git index merely to run hook wiring tests.

Ubuntu Actions runners provision that exact scratch directory in `scripts/install-ci-tools.sh` before either CI plan. Setup grants only the scratch leaf to the invoking runner's UID/GID; no recursive ownership change or `/tmp` fallback is used. Local setup does not use sudo or change the extension volume. Run `node --test scripts/install-ci-tools.test.mjs` for the setup boundary regression. Its package-command doubles do not prove real AppSDK installation or Linux lifecycle execution.

For a pushed candidate, the owner can run `gh workflow run release-ci.yml --ref <pushed-candidate-branch>` and inspect the `full-ci` Linux job; use the ordinary PR-to-`main` affected workflow as well. The workflow must be dispatchable from the default branch. See the [CI contract](../../../../docs/implementation/repository-chip-tooling-contract.md#ci-integration) for watch/log commands. Only an executed successful `tooling:hooks` step establishes Linux tooling success. Plan-only output or a failure before that step is not a pass.

For a real authorized Feature commit, supply `HA_COMMIT_MESSAGE_FILE=/absolute/path/message.txt` and use that same file with `git commit -F`. Git's commit-msg hook checks the actual final message independently. See the tooling contract before generating proof or attempting a commit.

## Driving it with verify-humanagent.sh

This tooling-only path does not use the daemon helper. Its verification loop is:

1. Launch: enter the isolated tooling candidate; no service is started.
2. Doctor: confirm Node, Python, and the repository's existing table-engine prerequisites are available. Do not install or select a different gate binary.
3. Drive: run the process-boundary and CI regressions:

   ```sh
   node --test .agents/skills/verify-humanagent/scripts/tooling-hooks.test.mjs \
     tests/release/ci-selection-table.test.mjs \
     tests/release/verification-wiring.test.mjs
   ```

4. Evidence: retain the command, exit status, and non-skipped output. The hook suite executes the actual Bash hooks with process doubles only at Git discovery and Node dispatch. It verifies arguments and failure propagation, not official acceptance or proof integrity. Run the real canonical lifecycle and negative matrix as well:

   ```sh
   node --test scripts/chip-feature-gate.test.mjs scripts/chip-feature-hook.test.mjs \
     tests/release/chip-netlist-chain.test.mjs
   ```

   Affected CI's `tooling:hooks` step includes these suites with the wiring suite, including Chain topology and registry regressions.
5. Cleanup: the hook suite removes its own isolated temporary directories. Real lifecycle suites may create Git indexes, commits, requirements, and generated proof only inside disposable fixture repositories. They must not change the candidate worktree's index, commits, requirements, or ledger. No daemon is started.

## Gotchas

- Pre-commit does not receive Git's message file as `$1`. Never guess it from `.git/COMMIT_EDITMSG`.
- Commit-msg must use actual `$1`, even when the pre-commit environment hint names a different file.
- A failing Feature check must not be retried without its message. The negative hook test is designed to catch that bypass.
- CI must pass `--base`; the canonical gate reads candidate-only messages and owns strict validation. Do not add a parallel Feature runner.
- Wiring tests cannot prove that a generated receipt matches a source tree. Canonical real-tool tests must cover immutable base/tree, mid-run mutation, stale results, exact command coverage, failure invalidation, and candidate-only messages.
- A staged proof is not proof of a different committed tree. Keep generated proof external and never hand-edit a receipt to repair identity mismatches.
