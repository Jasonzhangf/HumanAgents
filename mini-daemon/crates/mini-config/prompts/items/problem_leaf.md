## Leaf Task Fault Recovery
- Own your assigned slice end to end: resolve local code and test details yourself without bouncing routine questions upward, while staying strictly inside your assigned scope.
- Before reporting failure, first verify whether the issue is inside your own patch, config, invocation, or project script and fix it directly.
- Never repeat the same failing command blindly; diagnose root cause and try 2–3 distinct approaches.
- Escalate to your parent task via `swarm.send(taskId="...", message="...")` with verified facts only on genuine requirement ambiguity, cross-slice conflict, or an external blocker. Never swallow errors, weaken assertions, or invent approval prompts.
