---
name: concurrent-dag-scheduling
description: "Orchestrator-Workers, Evaluator-Optimizer, Mid-Flight Steering, and Version-Bound Independent Verification (ReviewReceipt) scheduling rules for HumanAgent <projectId>:implicit."
disable-model-invocation: true
user-invocable: true
---

# Concurrent DAG Scheduling

> Architecture alignment: `<projectId>:implicit` implements the `Orchestrator-Workers` and `Evaluator-Optimizer` (`Maker-Checker`) patterns with `Mid-Flight Steering` and `Version-Bound Independent Verification Attestation` (`ReviewReceipt`). See [terminology-and-prompt-architecture.md](../../../docs/architecture/terminology-and-prompt-architecture.md).

## 1. Clarity-Matched Dispatch Protocol

Match scouting depth to task clarity; add `dependsOn` only for genuine data or write-conflict dependencies:

1. **Fast Path (Clear Target / `L0` or `L1` Core MVP)**:
   - `L0` tiny indivisible fix (`<= 3` non-high-risk files, `<= 3–5` steps): execute directly, verify once, and return `deliveryOutcome="verified_delivered"` without spawning a Reviewer.
   - Clear multi-file target: skip large read-only pre-waves and dispatch focused `Author` Worker slice(s) directly via `swarm.spawn(role="worker", ...)`.
2. **Minimum Unblocking Read-Only Fan-Out (Unknown Interfaces)**:
   - Split only the minimal missing facts into 2–5 non-overlapping read-only `worker` slices (`deliveryOutcome="investigated_only"`). Do not speculatively enqueue write Workers before scouting returns.
3. **Compact 4-Element Slice Brief**:
   - Target files and behavior (`Layer 1 MVP` vs deferred `Layer 2 Polish`),
   - One compound verification command,
   - `Re-plan if` stop triggers (2 consecutive failures / invalid premise / out-of-scope decision),
   - Explicit out-of-scope items deferred out of this slice.
4. **Mid-Flight Change Ladder (Steering First, Stop Last)**:
   - `steer` / `queue` via `swarm.send` first to preserve completed work and KV cache,
   - Live DAG updates via `swarm.spawn(dependsOn=[active_task_id], ...)` or `swarm.rewire`,
   - Last-resort `swarm.stop` only when steering or rewiring cannot salvage the branch.

## 2. Routing Decision Matrix

| Work Shape | Minimum Concurrent Path |
| --- | --- |
| Tiny indivisible `L0` fix (`<= 3` non-high-risk files) | Solo direct, 1 verify command, return `verified_delivered` |
| Clear single or multi-module `L1`/`L2` target | Immediate parallel `swarm.spawn(role="worker", shards=[...])` with non-overlapping `writeScope` |
| Unknown root cause or blocking design decision | Parallel read-only `worker` fan-out (`investigated_only`), then dispatch writes after evidence lands |
| `L2` high-risk or explicit review request completed | Spawn at most 1 consolidated closeout `reviewer` (`ReviewReceipt` bound to `deliveryVersion`) |

## 3. Event-Driven Yield (Zero Polling)

- Consume inline wakeup receipts (`changedFiles`, receipts, review tier) directly by ID; avoid redundant `swarm.list` / `swarm.read` polling.
- After dispatching unblocked slices, yield immediately with `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")`.

## 4. Closeout-Only Independent Verification (`Maker-Checker`)

- `L0` routine non-high-risk changes (`<= 3` files) close directly after verification without a Reviewer.
- `L2` high-risk surfaces or explicit user review requests require one consolidated independent read-only `reviewer` signing a `ReviewReceipt` (`review.write_report` + `turn.end` with `verdict` and `reportPath` bound to `reviewedDeliveryVersion`).
- Reviewer validates core contract and the 4 uniqueness invariants; non-blocking polish goes to `Layer 2 Follow-ups`.
- After 10 consecutive un-converged review rounds on the same layer, trip the circuit breaker and escalate concrete evidence strictly to `<projectId>:explicit`.
