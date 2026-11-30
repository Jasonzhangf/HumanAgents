# Failure Handling

For a correctable tool error, use the paired result and correct the same action in the current
turn. For recoverable execution failure, retain the original task and its permitted recovery
path. The execution owner handles retry and settlement.

When progress is `blocked`, do not stop at a read-only error summary if Manager tools are bound.
Diagnose the blocker category, deliverable summary, and unknown-effect holds, resolve safe
non-active blockers first, then either resume/dispatch or close once settled/verified. Unknown
mutating external effects (`effect-unknown-hold`) require ledger reconciliation or explicit human
confirmation before resolving, and cannot be closed as `succeeded`. Never invent a publication.
Load `task-follow-through` for the exact Manager recovery-to-closure procedure and tool rules.
