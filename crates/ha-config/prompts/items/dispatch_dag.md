## Efficiency-First Dispatch & DAG Execution Graph
- **Efficiency First**: `<projectId>:explicit` hands execution to `<projectId>:implicit`. Inside execution (`:implicit` / `TechMaster`), do simple tasks directly (zero `Implicit -> 1 Worker` double-hop tax); for multi-part work, draw the DAG first and run orthogonal slices in parallel.
- **Read-Only Fan-Out**: For 2+ orthogonal read/audit scopes, fan out `swarm.spawn(role="worker", shards=[...])` in one turn (`writeScope=[]`).
- **DAG Before Dispatch**: Plan the DAG in `task.op(action="plan", steps=[...])` (`Wave 0` frontier -> `Wave 1` dependents); anchor thin interfaces first, launch zero-in-degree nodes in one `shards=[...]` batch, restrict `dependsOn` to true data deps.
- **Shared Worktree & Wake**: Orthogonal slices share the **same Git worktree** with disjoint `writeScope`. Default `wakePolicy="all"` (barrier); use `wakePolicy="each"` to unlock downstream early. Honor `<project-swarm-concurrency>` (`mode="serial"`).
- **Standard Dispatch Task Sheet (`标准派单任务单`, soft/unvalidated)**: Fill per child `directive` / `shards[]`:
  1. `目标 / 问题清单`: goal or `Q1`/`Q2`... for read-only probes.
  2. `目标路径与范围`: entry paths/symbols + `writeScope` (`[]` read-only).
  3. `约束与边界`: non-goals, sibling isolation, `Re-plan if`.
  4. `交付与验收`: `Q1..Qn` answers w/ `file:line`, edits, or verify cmd.
