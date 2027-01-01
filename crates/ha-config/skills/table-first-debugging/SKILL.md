---
name: table-first-debugging
description: "5-step table-first root-cause debugging: public repro, table/operator bisection, failing test, single-owner fix with branch capture, and empirical regression."
disable-model-invocation: false
user-invocable: true
---

# Table-First Root-Cause Debugging

Debug from the declarative truth outward instead of patching symptoms in handlers, UI, or shell glue. Always locate the single fault layer before editing production code.

## Step 1: Reproduce via Public Entry
- Trigger the failure through the real public entry point (CLI, HTTP endpoint, UI flow, or public API) with minimal inputs.
- Capture exact inputs, outputs, exit codes, and logs. Do not start editing based on guesswork or prose descriptions alone.

## Step 2: Inspect Tables & Operator Chains First
- Trace the failing path in this order:
  1. Declarative policy/rule tables and state transition tables (missing edge, wrong guard, ambiguous match, stale priority).
  2. Pure operator chain (`L0 -> L1 -> L2`) folding, parsing, or transforming data.
  3. Thin imperative shell boundary (external I/O, codec, wiring, finalize exit).
- Identify the First Divergence point and classify the single fault layer: **Table Rule**, **Pure Operator**, or **Thin Shell Boundary**.

## Step 3: Lock a Failing Test
- Add a minimal failing blackbox test at the public entry reproducing the observed defect.
- For **Table Rule** or **Pure Operator** defects, also add a failing pure whitebox test pinning the exact rule or operator input/output.
- When the project enforces a dual-repro bug-binding gate, bind both tests to the bug record before changing implementation code.

## Step 4: Fix Only the Single Owner
- Patch strictly the single owning table, operator, or shell boundary at the First Divergence.
- First-touch capture: if an ad-hoc handwritten branch caused or compounded the bug, move it into the owning table/operator and delete the old branch in the same edit.
- Zero shell band-aids: never hide a table/operator defect behind retry loops, hardcoded fallbacks, duplicate guards, silent defaults, or swallowed errors.

## Step 5: Clean Probes, Verify & Retain Repro
- Remove all temporary debug logs, ad-hoc probes, and scratch files.
- Run the repository's native gates plus the public-entry blackbox regression test to confirm the fix and zero regressions.
- Keep the minimal repro test in place as permanent regression coverage and cite exact `file:line` and command output in your handoff.
