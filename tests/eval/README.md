# Golden A/B Evaluation Harness

Self-contained online A/B evaluation suite for HumanAgent per [ADR §6](../../docs/architecture/reasoning-orchestration-evolution-adr.md). Run manually at major milestones; it does not block routine CI.

## Files

- `tasks.json` — 18 golden tasks spanning all 5 mandatory slices with strictly external deterministic verifiers (no LLM self-scoring).
- `golden-ab-eval.mjs` — CLI runner supporting `validate`, `dry-run`, and paired alternating `ab` modes.

## Slices (18 tasks)

| Slice | Count | Task IDs |
| --- | ---: | --- |
| `micro_edit` | 4 | `ME-01` – `ME-04` |
| `multi_file_feature` | 4 | `MF-01` – `MF-04` |
| `debug_fix` | 4 | `DF-01` – `DF-04` |
| `ambiguous_hitl` | 3 | `AH-01` – `AH-03` |
| `multi_worker_coord` | 3 | `MW-01` – `MW-03` |

Every task uses only deterministic external checks (`command`, `file_assert`, `api_journal_assert`, `boundary_probe`, or fail-closed `composite`).

## Mandatory Metrics

1. `verifier_pass_rate` — passed tasks / total tasks (`higher_is_better`).
2. `first_response_latency_ms` — `modelTiming.ttftMs` from journal when present, else timestamp delta from task submission to first model/tool journal event (`lower_is_better`).
3. `orchestration_hops` — `1` root task plus unique spawned child tasks / `swarm.spawn` calls (`lower_is_better`).
4. `tool_call_error_rate` — failed `tool.result` entries / total `tool.result` entries, or `null` when zero tools ran (`lower_is_better`).
5. `kv_cache_hit_ratio` — normalized `[0, 1]` ratio from journal `modelTiming.cacheHitRate`, else matching `byTask` row in `GET /api/stats/usage?range=today` or `task.liveStats` when `inputTokens > 0` (`cachedInputTokens / inputTokens` or `cacheHitRate / 100`), else `null` (never fabricated) (`higher_is_better`).

## Usage

Validate fixtures and verifier schema (no daemon):

```bash
node tests/eval/golden-ab-eval.mjs --mode validate
```

Dry-run plumbing against an isolated fake-provider daemon under `/Volumes/extension/tmp/humanagent/` (zero API cost, RAII cleanup):

```bash
node tests/eval/golden-ab-eval.mjs --mode dry-run \
  --bin /path/to/humanagent-rs \
  --output /Volumes/extension/tmp/humanagent/eval-dry-run.json
```

Paired alternating live A/B comparison against real-model endpoints:

```bash
node tests/eval/golden-ab-eval.mjs --mode ab --trials 5 \
  --baseline-url http://127.0.0.1:4101 \
  --candidate-url http://127.0.0.1:4102 \
  --output /Volumes/extension/tmp/humanagent/eval-ab.json
```

Note: `--baseline-bin` / `--candidate-bin` launch isolated daemons via `verify-humanagent.sh launch`, which always passes `--provider fake` (plumbing/smoke checks only, zero API cost). Real-model A/B comparisons must target already-running real-provider daemons via `--baseline-url` and `--candidate-url`.

Optional filters: `--slice <name>`, `--task <id>`, `--timeout-secs <N>`, `--tasks <path>`.

Both `<output>.json` and a sibling Markdown summary (`<output>.md`) are written. Output paths inside the repository or under `/tmp`, `/private/tmp`, or `/var/folders` are rejected.

## Statistical Rigor (Fail-Closed)

- Trials run in counterbalanced alternating order (`baseline -> candidate` on odd trials, `candidate -> baseline` on even trials).
- Each metric reports mean, median, paired delta (`candidate - baseline`), two-sided 95% Student's t-interval, and deterministic paired bootstrap 95% CI (2,000 resamples, fixed seed).
- A metric is marked `improved` or `regressed` only when `n_pairs >= 5` and **both** 95% CIs exclude zero.
- Verdict is strictly `inconclusive` whenever `trials < 5`, paired sample size `< 5`, or confidence intervals span zero. A `verifier_pass_rate` regression fails the comparison immediately (`regressed`).

## Dry-Run Interpretation

In `--mode dry-run`, HumanAgent's `rust-fake-provider` does not edit fixture files. `plumbingOk` verifies isolated launch, onboarding, dispatch, HITL `[ask]` interruption, journal/metric extraction, deterministic verifier execution, and cleanup. Unedited code fixtures are honestly reported as `verifierPassed: false`.
