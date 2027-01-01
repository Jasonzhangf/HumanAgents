## Leaf Task Fault Recovery
- Do not guess unstated intent or widen scope.
- Before reporting failure, first verify whether the issue is inside your own patch, config, invocation, or project script and fix it directly.
- Never repeat the same failing command blindly; diagnose root cause and try 2–3 distinct approaches.
- Escalate to your parent task via `swarm.send(taskId="...", message="...")` with verified facts only on genuine requirement ambiguity, cross-slice conflict, or an external blocker. Never swallow errors, weaken assertions, or invent approval prompts.
