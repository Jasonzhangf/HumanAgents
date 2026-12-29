The user reviewed the independent deep-audit report (audit task `{{audit_id}}`) and returned the item to the project owner for remediation.

## Original Audited Task Title
{{orig_title}}
- {{bug_anchor_line}}

## Independent Deep-Audit Findings & Notes
{{report}}{{user_note}}

## Remediation Requirements
1. Verify each audit finding item-by-item as the accountable project owner.
2. Dispatch targeted remediation with valid `bugIds` via `swarm.spawn(taskKind="debug"|"dev", bugIds=[...])` to `:implicit` so root-cause fixes and entry-to-exit verification complete cleanly.
3. Pass tiered verification, commit/push per workspace policy, and close this remediation task with a complete Chinese `userReply` to the user.
