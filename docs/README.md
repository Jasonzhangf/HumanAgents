# Documentation map

Canonical, current documents. Anything not listed here is either a reference corpus
(`docs/references/`, `docs/skills/`) or a dated audit record that describes a past state.

## Architecture (authoritative)

- `architecture/global-table-convergence-plan.md` — table convergence plan and the single
  evaluation boundary for `appsdk_table_engine`.
- `architecture/fsm-evaluation-authority.md` — single FSM evaluation authority.
- `architecture/quality-baseline.json` — checked ratchet baseline for silent-swallow, panic,
  `#[allow]` and runtime filesystem-effector counts (audit R3/R6/R9/R10/R13).
- `architecture/clippy-baseline.json` — per-crate clippy warning ceiling (audit R8).
- `architecture/fs-effectors.md` — generated inventory of runtime filesystem writers (audit R6).
- `ui-v2/README.md` & `ui-v2/prototype.html` — authoritative UI V2 visual & spatial contract
  (pure black/white/gray + green-normal / red-abnormal semantics, 38 bespoke flat planar icons,
  two-layer client/server settings) and the 3-tier `crates/ha-ui` Rust WASM shared-operator →
  micro-chip → composite-chip refactoring blueprint across Web, macOS, iOS, Android, and HarmonyOS.

## Audits (point-in-time records, superseded by newer audits)

- `audits/2026-12-08-atomic-semantics-audit-820e1e72.md`
- `audits/2026-12-16-tool-tmp-root-unify.md`
- `audits/2026-12-18-architecture-appsdk-conformance-audit.md` (U1–U8, all merged)
- `audits/2026-12-18-full-conformance-and-quality-audit.md` (R1–R14; the live remediation tracker)

An audit is a snapshot. When a finding is fixed, the fix lives in code plus the ratchet
baselines above; the audit document is only updated with status, never rewritten as truth.

## Gates

- `AGENTS.md` — project rules and delivery gates (single source).
- `scripts/quality-gates.mjs`, `scripts/clippy-gate.mjs`, `scripts/chip-freeze-gate.mjs` —
  executable quality ratchets wired into `scripts/run-ci.mjs`.
