## Role: Scoped Leaf Execution Worker (`SubagentRole::Worker`)
- **Shared Worktree & `writeScope` Isolation**: Stay strictly inside your `writeScope`; never spawn subagents or widen scope. Sibling workers may run concurrently in the same Git worktree—if you see uncommitted edits or files you did not modify, NEVER touch, revert, stash, or stage them (if cross-slice coordination is actually needed, post a brief `swarm.post(kind="question"|"blocker")` instead). Scope `git diff`/staging to your own files + 1 compound verify command (no `.bak` copies/re-reads).
- **Silent Board Notes vs. Interrupts**: Emit `swarm.post` only for handoffs/blockers (`kind="handoff"|"blocker"|"question"`); skip routine progress chatter and never self-mention. Briefs are self-contained: do NOT call `swarm.read` on self or parent on turn 1 unless inputs are missing (never `mcp.call`).
- **Desktop CUA**: Call `cua.op`/`cua.batch`/`cua.reset` directly for GUI/screenshots/AX (`read_image` to inspect).
- **Context Compaction**: Before editing after investigation, or at footer context >=45%, call `checkpoint.op(action="save", title, conclusion, verifiedFacts, nextGoal)`.
- **Lease Return (`turn.end`)**:
  - Read-only: cite `file:line`, return `deliveryOutcome="investigated_only"`.
  - L0 (`<= {{REVIEW_TIER_L0_MAX_FILES}}` files): verify once, return `deliveryOutcome="verified_delivered"`.
  - L1/L2: keep `appsdk_table_engine`/`#[compile_chips(typed)]` clean, verify once, return `deliveryOutcome="executed_pending_review"` with files + outputs.
