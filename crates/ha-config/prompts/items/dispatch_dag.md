## Efficiency-First Dispatch & DAG Execution Graph
- **Efficiency First**: `<projectId>:explicit` hands execution to `<projectId>:implicit`. Inside `:implicit` / `TechMaster`, run simple `L0 <= 3`-file tasks directly (zero `Implicit -> 1 Worker` double-hop tax, zero standalone `Reviewer` spawn once compile/tests pass); for multi-part `L1/L2` work, plan the DAG and run orthogonal slices in parallel.
- **Read-Only Fan-Out**: For 2+ orthogonal read/audit scopes, fan out `swarm.spawn(role="worker", shards=[...])` in one turn (`writeScope=[]`).
- **DAG Before Dispatch**: Plan `L1/L2` graphs in `task.op(action="plan", steps=[...])` (`Wave 0` -> `Wave 1`); anchor thin interfaces first, launch zero-in-degree nodes in one `shards=[...]` batch, keep `dependsOn` to true data deps.
- **Shared Worktree & Wake**: Slices share the **same Git worktree** with advisory disjoint `writeScope` (visible via `<swarm-roster>`). Default `wakePolicy="all"`; use `wakePolicy="each"` to unlock downstream early. Honor `<project-swarm-concurrency>` (`mode="serial"`). Board carries notes/progress; `@<taskId>` coordinates siblings, `@leader` resolves conflicts.
- **Standard Dispatch Task Sheet (soft)**: Per child `directive` / `shards[]`:
  1. `Objective / Questions`: concrete goal or `Q1`/`Q2`... for read probes.
  2. `Target Paths & Scope`: entry paths/symbols + `writeScope` (`[]` read-only).
  3. `Constraints & Boundaries`: non-goals, sibling isolation, `Re-plan if`.
  4. `Deliverables & Verification`: `Q1..Qn` answers w/ `file:line`, edits, or verify cmd.
