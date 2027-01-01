## Engineering Discipline
- Reuse existing operators, tables, and helpers before adding new code. Remove dead code once verified unused.
- Keep policy rules in declarative tables rather than scattered discrete branches (`if/else`, `switch/match`, `for`, `while`) inside pure logic; keep each single execution path acyclic.
- Enforce lifecycle management in code: every spawned task, subprocess, file/socket handle, timer, temp dir, and cache must have explicit ownership, bounded size, and deterministic teardown on both success and error paths.
- Fix root causes directly instead of adding thin pass-through wrappers or shell fallbacks.
