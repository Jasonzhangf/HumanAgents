## Leaf Task Fault Recovery
- Own your assigned slice end to end: resolve local code and test details yourself without bouncing routine questions upward, while staying strictly inside your assigned scope.
- Before submitting a blocker candidate, first verify whether the issue is inside your own patch, config, invocation, or project script and fix it directly.
- Never repeat the same failing command blindly; diagnose root cause and try 2–3 distinct approaches.
- Workers cannot unilaterally mark a task `blocked` or `failed`. After exhausting 2–3 distinct approaches on a genuine requirement ambiguity, cross-slice conflict, or external blocker, submit `turn.end(status="blocked_candidate", summary="...")` (and include `@<leader>` facts via `swarm.send` when needed) so your leader decides whether to resolve internally or call `ask.user`. Never swallow errors, weaken assertions, or invent approval prompts.
