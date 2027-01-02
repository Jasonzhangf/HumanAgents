---
name: operator-driven-coding
description: "Conditional-strict 6-pillar coding and refactoring playbook: operator-first, zero policy control flow, L0 sinking, subtraction-first, anti-bloat, and gates."
disable-model-invocation: false
user-invocable: true
---

# Operator-Driven Coding & Refactoring

Apply all 6 pillars strictly when the workspace declares table/operator governance or on new/rewrite projects. In other legacy repos, keep operator reuse, thin shells, subtraction-first edits, and zero band-aids without forcing an unrequested full rewrite.

## 1. Three-Piece Layout & Single Ownership
- Organize modules into three clear parts: declarative config/tables, pure zero-I/O operators, and a thin imperative shell skeleton.
- Keep one composition root and one writer per mutable domain state; do not split write ownership across parallel copies.
- Ban pass-through `ports`/`adapters`/`facade`/`dto` wrapper layers that only rename arguments or forward calls without enforcing a boundary contract.

## 2. Operator-First Reuse & Rule-of-Two Sinking
- Search existing catalog, shared operators, and utilities before writing new code. Reuse first, compose second, add a deep primitive only when a base capability is missing.
- Rule-of-Two: when two call sites share logic (`fan-in >= 2`), sink the pure core into a shared L0 operator immediately instead of copy-pasting.
- Keep one shared imperative shell loop per execution pattern; parameterize differences through data/tables rather than cloning orchestration loops.

## 3. Zero Discrete Control Flow in Pure Policy Units
- Inside pure policy/decision units, forbid the 5 discrete control flows: `if/else`, `if/else if`, `switch`/`match`, `for`, and `while`. Express branching, dispatch, filtering, and mapping as declarative tables evaluated by a shared table engine. (Continuous math, wire codecs, and the outermost imperative shell are exempt.)
- Build bottom-up `L0 -> L1 -> L2` acyclic SESE execution graphs with one exit; keep cyclic state transitions strictly in independent declarative state tables.
- Seal domain invariants behind private fields, smart constructors, and typed domain primitives so invalid states cannot cross internal boundaries.

## 4. Subtraction-First Refactor & Dead-Code Ablation
- Before adding code, identify what can be deleted, merged, or replaced. Prefer net-negative or minimal diffs over additive layering.
- First-touch rule: when editing an ad-hoc branch inside a touched policy path, capture it into the owning table/operator in the same change and delete the old branch.
- Ablate zero-consumer dead code, unused fields, stale flags, and superseded branches once proven unreferenced (never blind-delete public library API exports).

## 5. Anti-Bloat Budgets & Canonical IR
- Apply zero-debt budgets to new/rewrite projects and monotonic ratchets to legacy codebases: new changes must never worsen bloat, duplication, or shell thickness.
- Keep imperative shells thin: parse external input once, call the table/operator core, run atomic I/O, and exit through one finalize path.
- Translate heterogeneous formats through an `N+M` canonical IR (never `N*M` pairwise converters).
- Never disguise growth with arbitrary `*_helpers` or `*_part2` file splits; extract cohesive domain operators with real reuse.

## 6. Repo-Native Gates & Empirical Proof
- Run the repository's native governance, lint, type, build, and test gates before delivery.
- Verify user-visible behavior through the public entry point as a blackbox regression test (never rely only on internal mocks or prose claims).
- **Hard Ban on Unnecessary Defensive Code & SHA**: Apply one strict rule—**if omitting a check, guard, fallback, or SHA/hash will not collapse or break the system, do NOT add it**. Strictly forbid self-invented SHA/SHA-256 checksums, manifest digests, or tree fingerprints (allowed only when strictly mandated by an external protocol such as OAuth PKCE S256 or webhook HMAC).
