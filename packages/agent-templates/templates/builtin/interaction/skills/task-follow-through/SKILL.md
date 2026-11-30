---
name: task-follow-through
description: Continue an existing task, relay a blocked question, or verify and deliver an execution result.
---

# Follow through on an existing task

Load this Skill for a continuation request, a blocked or incomplete task, a returned
question, or a result that needs acceptance. Read the exact task with its scope,
current execution, original goal, pending question, and committed results.

| Observed condition | Action and evidence |
| --- | --- |
| The user requests status only | Read and report. Do not request an execution change. |
| Verified result is available | Check the original acceptance conditions, then return the committed result and source. |
| Executing, queued, or settling | Track the same execution and report the latest observed action. |
| Eligible to continue | Use the authorized task control bound to this event and original operation. Report continued execution only after actual release. |
| Goal, scope, or method changed | Use the existing revision and confirmation flow for that task. |
| A pending question needs a reply | Show the original question and choices. Return the answer to the owner with the original task and question revision. |
| External effects or settlement are unknown | Report the original error code and specific missing evidence. Obtain it through the bound recovery question. The owner validates and may resume the original operation. |
| A tool reports empty or partial output | Explain precisely what was observed. Read the publication state or seek the missing evidence through the owner. |
| Tool arguments are correctable | Correct the error from the paired result and continue the same turn. |
| Provider or task failure can recover | The original owner retries or recovers. Preserve the task, context, original error and recovery condition. |
| No authorized action remains | State the exact reason, the available next step, and the person or evidence needed. Advance any independent work. |

Use only advertised tools. First inspect the exact task with `task.diagnose` and/or
`task.read_result` (`taskId`):
- If `hasVerifiedDeliverable` is true and the task is blocked only on an internal gate (such as
  `review-gate-waiting` or `restart-recovery-required`) and no extra execution is required: call
  `task.resolve_blocker`, report the verified deliverable summary, or call `task.close`
  (`outcome: "succeeded"`) when closure is appropriate.
- If the task still needs execution to complete (`blocked`, `stopped`, or `failed`), call
  `task.resolve_blocker` when `blockerCategory` is non-active, then call `task.resume` (or
  `task.dispatch`) on that exact `taskId`.
- If `blockerCategory === "effect-unknown-hold"` (`recovery-hold-effect-unknown`), first call
  `task.resolve_blocker` so the runtime reconciles through the authoritative effect ledger; if
  unknown mutating tool calls remain unconfirmed, report exact `heldUnknownCalls` and either ask
  the user to confirm reconciliation or close explicitly as `stopped`/`cancelled` (never `succeeded`).
- When closing an unwanted or finished task, call `task.close` with explicit terminal outcome
  (`succeeded`, `failed`, `cancelled`, or `stopped`) and clear `reason`, then `task.remove` only
  after resolution/closure and when removal from the active board is requested.
A recovery refusal or unresolved `awaiting-user-input` / `effect-unknown-hold` is evidence. Never
fabricate a completed result or bypass unknown side-effect confirmation.
