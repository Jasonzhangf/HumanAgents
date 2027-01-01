---
name: fsm-operator-architecture
description: "Table-driven FSM operators on a shared declarative table engine (PDP/PEP, Functional Core, CQRS, KV-cache safe, single finalize)."
disable-model-invocation: false
user-invocable: true
---

# Table-Driven FSM Operator Architecture

Wire all stateful domain lifecycles onto the shared declarative table engine (`PDP / PEP Separation` + `Functional Core, Imperative Shell`). Projects declare states, facts, operations, and plans—never embed a local engine copy.
- Build / Refactor flow: define Object -> draw state graph & populate declarative transition table (`const TRANSITIONS`) -> project `availableOperations` + unified endpoint `POST /api/op/{resource}/{id}` + pure table-lookup UI (`op-table`, `CQRS` read projection) -> single-responsibility action operators -> thin-shell single `finalize` exit.
- Debug Table-First: inspect transition and enablement tables first, then bisect across Object fold -> action operator -> thin-shell `finalize`.

## 1. Scope Boundaries

- Use for: domain objects and async/inference loops with independent lifecycle states (`>= 3` states, multi-entry mutations, recovery/replay, or UI-bound state actions).
- Skip for: stateless pure transforms, one-shot scripts, static config, or simple pass-through queries (use a single pure/action operator without forcing an FSM).

## 2. Four-Piece Single-Owner Contract

Keep a single file per core object under `operators/fsm/<object>_fsm_op`:

1. Static Transition Table + Shared `table_engine` (Zero-IO `Functional Core`):
   - Declare `TransitionRule<State, Op, Facts>` and evaluate via `transition`.
   - Operation projection and execution MUST share the same declarative table and guards. In HumanAgent production code, Ontology `Transitions` (via `ha_operators::fsm::table_engine`) is the sole FSM evaluation authority (compile gate G8 rejects parallel `TableFsmSpec` state machines to prevent dual-write drift). States may cycle; a single execution dependency graph must remain a DAG.
   - Reject `Unknown` states and undeclared edges Fail-Closed before any disk write, enqueue, or RPC (zero side effects, zero silent `_ => {}` fallbacks).
2. Unified Action Endpoint & Pure Lookup UI (`Event Sourcing + CQRS`):
   - Route mutations through `POST /api/op/{resource}/{id}` instead of per-action handler boilerplate.
   - Frontend (`op-table.js`) keeps static presentation metadata (`OP_UI_META` / `STATUS_META`) and generic renderers (`renderOpButtons` / `resolveStatusMeta` / `isOpEnabled`)—never duplicate state arrays in UI code.
3. Deterministic Event Folder (`apply_<object>_event` / `fold_<object>_journal`):
   - Zero-IO pure functions fold snapshots and lane projections (`classify_board_lane`); storage owner alone writes to disk while reads, replays, and UI views share the same folder.
4. Action Operators & Thin-Shell Single Exit (`Imperative Shell`):
   - Action operators execute an authorized `TransitionPlan` with single-responsibility compute or atomic IO/RPC (no hidden cross-state branches).
   - Thin shell validates external trust boundary once -> `table_engine` decides -> action operator runs -> single `finalize` releases locks, persists, and broadcasts.

## 3. Three Hard Redlines for Async & Inference Loops

1. `KV-Cache-Aware Append-Only Context`: pin per-turn `tools` once at entry and append-only `messages`; enforce permissions in runtime authorization operators.
2. Strict `tool_call_id` Pairing: preserve `call_id` order on parallel read tools and synthesize deterministic receipts for unexecuted `call_id`s on denial, `stop`, or `steer`.
3. `Single Finalize Funnel`: normal, error, timeout, and cancel paths all converge on the single `finalize` exit to release leases and handles.

## 4. Review & Audit Blocking Checklist (Include Concrete Target Fix)

1. Duplicate or handwritten state checks outside `table_engine` / Ontology `Transitions` in handlers, recovery, or UI.
2. Side effects before table evaluation, or silent fallbacks / swallowed errors on internal channels.
3. Hardcoded magic strings, paths, ports, or status literals instead of typed enums/tables/config.
4. Bypassed `finalize` exit or missing public-entry blackbox regression test.
5. Every finding must cite `file:line`, the single target table/operator replacement, and legacy code to delete.
