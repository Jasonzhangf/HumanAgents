# Repository chip tooling contract

## Local Feature proof

The installed AppSDK verifies only this worktree's staged index. The repository hooks check existing proof; they do not grant approval or replace acceptance. Feature `--range`, `--run-live`, file-selected checks, portable CI and ambiguous or mixed Feature/Bugfix/Split requests fail closed. Keep the existing Bugfix and Split routes separate. A Bugfix still needs its same-candidate receipt, ledger entry, `verified_green` and live checks. Never retry a rejected route as another change type.

Run from the worktree root. Only for a separately authorized new registration, first run `appsdk requirements apply . --input /absolute/path/to/authorized-request.json`. For existing registrations, start here:

```sh
appsdk requirements verify .
appsdk requirements show .
```

Stage the actual ledger, implementation and acceptance changes. The index must contain `.appsdk/project.json`, `.appsdk/requirements.json` and every declared input. Leave no unstaged source edits. The SDK uses the merge-base of `refs/remotes/origin/main` and `HEAD` with no fallback. Use the same baseline throughout. Every active `appsdk-feature:` declaration intersecting the complete baseline-to-index net change is required, including overlapping declarations. Cover every changed Chip path.

The fixed external receipt is `$(git rev-parse --absolute-git-dir)/feature-receipt.json`. The lookup below resolves that worktree-local file, not a discovered Bugfix receipt. Start fresh: before a new preparation, archive any prior receipt outside the index. Never stage, hand-edit or transplant it. A changed base, index tree or projection policy requires fresh proof from the beginning.

For a fresh receipt, `node scripts/chip-freeze-gate.mjs --staged --prepare-feature --message-file "$MSG_FILE"` requests the installed sequence below. Use one preparation method, not both. Without `--prepare-feature`, the staged wrapper and hooks only check the existing receipt.

This installed command template illustrates two Features sharing `src/registry.rs`. Substitute the active IDs, requirement IDs (`RID1`, `RID2`), full declared file lists and exact command strings from `show`. Put every required Feature ID in the proposed message. Stop on any failure.

```sh
GATE="$HOME/.local/bin/chip-change-gate"
BASE=$(git merge-base origin/main HEAD)
RECEIPT=$(git rev-parse --git-path feature-receipt.json)
MSG_FILE=/absolute/path/to/real-proposed-commit-message

# Record all before verifying any: each record clears all previous results.
"$GATE" record-feature --root . --base "$BASE" --receipt "$RECEIPT" \
  --feature-id FEAT-example-1 --requirement-id "$RID1" --files src/registry.rs test.py
"$GATE" record-feature --root . --base "$BASE" --receipt "$RECEIPT" \
  --feature-id FEAT-example-2 --requirement-id "$RID2" --files src/registry.rs test2.py

"$GATE" verify-feature --root . --base "$BASE" --receipt "$RECEIPT" \
  --feature-id FEAT-example-1 --acceptance-cmd 'python3 test.py'
"$GATE" verify-feature --root . --base "$BASE" --receipt "$RECEIPT" \
  --feature-id FEAT-example-2 --acceptance-cmd 'python3 test2.py'

"$GATE" check --root . --base "$BASE" --staged --receipt "$RECEIPT" \
  --require-registry --enforce-reuse --enforce-zero-branch \
  --commit-msg-file "$MSG_FILE"
```

The SDK runs each command against a projection of the recorded tree. A failed retry invalidates the earlier result. Require `pass_feature_verified`; `pass_non_chip` is not Feature verification. Do not use binary or receipt overrides. Direct success does not replace the normal hooks.

## Commit message boundary

Git does not give pre-commit a message pathname. For an authorized commit, use the same proposed message for the explicit hint and `git commit -F`:

```sh
node scripts/chip-freeze-gate.mjs --staged --message-file "$MSG_FILE"
HA_COMMIT_MESSAGE_FILE="$MSG_FILE" git commit -F "$MSG_FILE"
```

Pre-commit translates the hint to `--message-file`. Commit-msg checks Git's actual `$1`, not the hint. Both require all Feature IDs. Preserve the first failing status and stderr; do not retry without a message. Slow-evolution checks remain in both hooks and permission-tool checks remain in pre-commit.

## CI integration

The committed-range runner cannot verify a local Feature receipt. Fail closed rather than reporting a local staged pass as committed-tree or CI proof. The following checks concern the tooling suite only.

Changes under `.githooks`, `scripts/chip-*`, and `scripts/tools` select the tooling behavior suite through the existing affected-CI table. The suite also runs in the Linux full plan. Hook argument tests cover process boundaries; they do not replace real canonical Feature lifecycle and Chain scanner tests.

With either `CI` or `GITHUB_ACTIONS` set to a nonempty value, affected and full `tooling:hooks` plans use `scripts/chip-feature-ci.test.mjs`. The direct Linux job uses that same suite. It requires `FEATURE_STAGED_ONLY` for staged checks and preparation under each signal alone, `FEATURE_RANGE_UNSUPPORTED` for a separate committed range, and real Bugfix staged/range live checks. Hook wiring and Chain scanner tests run in both environments.

Local plans run `scripts/chip-feature-gate.test.mjs` (including the portable regressions) and `scripts/chip-feature-hook.test.mjs` for installed proof and normal hooks. Never clear CI signals to obtain a positive proof.

Both Ubuntu workflows run `bash scripts/install-ci-tools.sh` before their plans. Only on GitHub Actions Linux (`GITHUB_ACTIONS=true`, `RUNNER_OS=Linux`), setup uses `sudo install -d` to create `/Volumes/extension/tmp/humanagent` with the invoking runner's UID/GID and mode `0755`. It does not recursively change ownership, change parent ownership, or substitute `/tmp`. Local setup does not provision or change ownership of the extension volume. Helpers and fixtures keep the mandated scratch path. `scripts/install-ci-tools.test.mjs` checks this setup boundary in both Ubuntu workflows; its package-command doubles are not real Linux tooling-suite proof.

For genuine Ubuntu suite evidence, the owner must commit and push the reviewed candidate to the repository, then use an ordinary PR targeting `main` for affected CI. The existing full workflow supports a candidate branch:

```sh
gh workflow run release-ci.yml --ref <pushed-candidate-branch>
gh run list --workflow release-ci.yml --branch <pushed-candidate-branch> --event workflow_dispatch
gh run watch <run-id> --exit-status
gh run view <run-id> --log
```

The workflow must already be dispatchable on the default branch, and the candidate ref must contain this setup fix. Inspect the `full-ci` job's Linux plan log for execution of `tooling:hooks`, not just workflow creation or plan selection. A failure before that step means the suite is unexecuted, not passed. These commands require the owner's authorized branch push; local dry runs, non-root provisioning probes, and macOS suite results do not establish a clean Ubuntu full-tooling pass.

## Verification

See the [repository tooling recipe](../../.agents/skills/verify-humanagent/features/repository-tooling.md). Run real hook acceptance in a disposable fixture, separately from wiring tests. Report missing prerequisites as gaps.
