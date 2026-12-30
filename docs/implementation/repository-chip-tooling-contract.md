# Repository chip tooling contract

## Canonical entry

Use the checked-in entry point, not an installed `chip-change-gate` or scanner:

```sh
node scripts/chip-freeze-gate.mjs --staged --message-file /absolute/path/commit-message.txt
node scripts/chip-freeze-gate.mjs --base <immutable-base-commit>
```

The canonical wrapper owns Feature selection, the vendored Python Feature lifecycle, and legacy Bug handling. It selects active requirements that intersect the changed files. Hooks and CI do not run a second Feature dispatcher. Keep registry, reuse, zero-branch, topology, and live acceptance checks enabled. Do not supply a gate override or create a manual authorization manifest.

## Commit message boundary

Git does not pass a message pathname to `pre-commit`. For a Feature change, prepare one message file containing every applicable Feature ID. Use that same file for the explicit pre-commit hint and Git's message input:

```sh
HA_COMMIT_MESSAGE_FILE=/absolute/path/commit-message.txt \
  git commit -F /absolute/path/commit-message.txt
```

This is the supported commit interface, not an instruction to commit during read-only verification. The hook translates `HA_COMMIT_MESSAGE_FILE` into `--message-file`. A normal Bug commit can still use the canonical staged path without that hint. Missing Feature IDs must fail rather than fall back to a Bug invocation.

`commit-msg` checks Git's actual `$1` file. It does not trust the earlier hint as the final message. Both hooks preserve the first failing gate's exit status and stderr. Neither suppresses errors nor retries without the message. Slow-evolution checks remain in both message-aware hook paths; permission-tool checks remain in pre-commit.

## Candidate and proof identity

Pin the base commit and candidate tree before generating proof. Staged checks refer to the index tree, not an unstaged working copy. Committed-range CI must use candidate messages from `base..HEAD`, not messages reachable only from the base side.

Generated Feature proof belongs outside the candidate tree. The canonical lifecycle records all active intersecting requirements before verifying any of them. It must bind proof to the immutable base and exact candidate tree, then check that binding again after acceptance. A changed base, changed index, source mutation during acceptance, or dirty committed-range candidate invalidates the proof. A staged proof cannot stand in for a different committed tree. Keep the same base and exact tree when checking the committed candidate in CI.

Only the canonical lifecycle may write generated receipts and results. Do not hand-edit requirements, ledgers, receipt files, command results, or verdicts. Acceptance failure must invalidate an earlier success before execution. A missing command result, extra result, different command, stale receipt, or non-Feature verdict is not successful Feature verification.

## CI integration

`scripts/run-ci.mjs` invokes `scripts/chip-freeze-gate.mjs` once for chip checks. It passes `--base <ref>` and defaults to `HEAD~1` only when no base is supplied. Supply an immutable base commit for reproducible multi-commit verification. The canonical gate owns candidate-message extraction and every strict flag.

Changes under `.githooks`, `scripts/chip-*`, and `scripts/tools` select the tooling behavior suite through the existing affected-CI table. The suite also runs in the Linux full plan. Hook argument tests cover process boundaries; they do not replace real canonical Feature lifecycle and Chain scanner tests.

## Verification

See the [repository tooling recipe](../../.agents/skills/verify-humanagent/features/repository-tooling.md). Run the real hook suite and affected-CI regression tests without daemon startup, index changes, or commits. Use the canonical Feature and scanner suites for acceptance and exact-tree claims. Report a missing prerequisite as a gap, never as a successful skipped run.
