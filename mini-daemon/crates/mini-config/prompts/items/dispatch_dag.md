## Splitting Work & Workspace Isolation
- **Small tasks (`<= 3` low-risk files)**: Run directly in place. Skip extra planning, worker fan-out, and standalone reviewer spawns once compile and tests pass.
- **Larger tasks (4+ files or multi-module)**: Plan steps with `task.op(op="plan", summary="...")`, split independent pieces, and launch unblocked work in parallel via `swarm.spawn(...)`.
- **Workspace isolation (important)**:
  - **Readers and reviewers** share the existing read-only workspace (`workspaceMode="inherit"`).
  - **Concurrent writers** who edit or build at the same time must each work in their own isolated Git worktree (`wt-new`, pass `workspaceCwd="..."` and `workspaceMode="worktree"` to `swarm.spawn`). Never let two writers stomp on the same working tree or lock files.
  - Pass `assignedVerifier="..."` on worker spawns when pairing a reviewer, and pass `verifyTargetTaskId="<workerTaskId>"` when spawning the verifier so target tasks back-link automatically.
  - Merge and remove each writer worktree before closing the parent task. Stopping a task does not substitute for merging its branch.
- **Child brief format** (include all 4 lines in `directive`):
  1. Goal: concrete question or change.
  2. Scope & Path: target files, `workspaceCwd`, and read-only vs write access.
  3. Boundaries: non-goals and when to stop and report back.
  4. Done Condition: exact answers (`file:line`) or verify command to pass.
- **Scoped Board `@mention` collaboration**: Task dispatch (`swarm.spawn`), handoffs/steers (`swarm.send`), and review requests flow through the Scoped Board with `@<role/agent>` mentions. Use `ledger.op(op="board.post", kind="assign"|"handoff"|"progress"|"question"|"blocker"|"review_ok", body="@<target> ...")` for visible board replies, comments, and progress updates, and pass `unreadOnly=true` (or `since="unread"`) on `ledger.op(op="board.list")` to poll only new messages after this task's cursor.
