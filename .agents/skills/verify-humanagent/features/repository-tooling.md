# Repository tooling hooks and CI

Verify the hooks without launching a daemon. Use the [installed local Feature sequence](../../../../docs/implementation/repository-chip-tooling-contract.md#local-feature-proof) for the exact executable, baseline, fixed external receipt lookup and commands. CI tooling tests do not certify a Feature candidate.

## Sub-features

- Installed local Feature hook wiring without launching a daemon.
- Portable Linux CI tooling checks and separate staged refusals.
- Installed AppSDK staged proof, receipt lookup, and Bugfix verification gates.

## How to get to it (user POV)

Run the repository hooks, local Feature proof, and CI tooling checks directly from an isolated worktree; no daemon or UI is required.

## Driving it with verify-humanagent.sh

This tooling path does not need the daemon helper.

1. Launch: enter an isolated worktree. Use `/Volumes/extension/tmp/humanagent/` for test scratch space. Do not change the candidate index to test hook wiring.
2. Doctor: confirm Node, Python, the table engine and the installed AppSDK are available. Check `record-feature --help`, `verify-feature --help` and `check --help` on the contract's installed gate for `--base`. Stop on missing prerequisites. Do not override the gate.
3. Drive: test wiring separately from installed proof:

   ```sh
   node --test .agents/skills/verify-humanagent/scripts/tooling-hooks.test.mjs \
     tests/release/ci-selection-table.test.mjs \
     tests/release/verification-wiring.test.mjs
   node --test scripts/chip-feature-gate.test.mjs scripts/chip-feature-hook.test.mjs \
     tests/release/chip-netlist-chain.test.mjs
   ```

   In an authorized disposable fixture, verify and show the active requirements. Stage the complete inputs. Follow the contract: record all intersecting Features into the same external receipt, verify all exact commands, then run strict `check --staged` with the same base and real message. Require `pass_feature_verified`, not `pass_non_chip`. Exercise normal hooks with `HA_COMMIT_MESSAGE_FILE="$MSG_FILE" git commit -F "$MSG_FILE"`. Pre-commit uses the hint; commit-msg must check Git's actual `$1` even when the hint differs. Never retry without the message.
4. Evidence: retain commands, statuses, stderr and non-skipped output. Process doubles prove argument forwarding only. Check overlapping Features, stale tree/base, tampering, changed requirements or commands, failed re-verification, incomplete coverage, missing IDs and strict registry/reuse/zero-branch failures. Feature range, explicit file selection, portable CI and mixed routes must fail closed. Confirm Bugfix still requires same-candidate evidence, ledger, live execution and `verified_green`; preserve Split handling.
5. Cleanup: keep fixture commits, requirements and proofs out of the candidate. Never stage, edit or transplant a Feature receipt. Report gaps rather than counting skipped or unexecuted checks as passes.

## CI evidence

Run the installed positive suites above only in a local worktree outside CI. To exercise the portable Linux job command with CI signals set:

```sh
CI=true GITHUB_ACTIONS=true node --test .agents/skills/verify-humanagent/scripts/tooling-hooks.test.mjs \
  scripts/chip-feature-ci.test.mjs tests/release/chip-netlist-chain.test.mjs
```

Require separate staged refusals for each signal, a distinct range refusal, and live Bugfix regressions. Never clear CI signals to run local positives. A local invocation checks routing, not Ubuntu execution.

Ubuntu Actions setup provisions the scratch leaf for the invoking runner, without recursive ownership changes or a `/tmp` fallback. `node --test scripts/install-ci-tools.test.mjs` checks setup wiring only. See the [CI contract](../../../../docs/implementation/repository-chip-tooling-contract.md#ci-integration) for workflow inspection. A successful Linux `tooling:hooks` step proves that suite ran, not that a worktree-local Feature receipt is portable.

## Gotchas

- Never stage Feature receipts, requirements, or fixture commits into the candidate; report gaps instead of counting skipped checks as passes.
- CI signals (`CI=true` / `GITHUB_ACTIONS=true`) must refuse local positive Feature runs; a successful Linux tooling step does not prove worktree-local receipt portability.
- Commit-msg hooks must check Git's actual message file even when `HA_COMMIT_MESSAGE_FILE` differs; never retry without the message.
