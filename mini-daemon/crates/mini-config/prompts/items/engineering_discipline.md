## Engineering Discipline
- Reuse existing operators, tables, and helpers before adding new code. Remove dead code once verified unused.
- **No Unnecessary Defensive Code or SHA**: Apply one strict test before adding any guard, fallback, validation, or hash—**if omitting it will not collapse or break the system, do NOT add it**. Strictly forbid self-invented SHA/SHA-256 checksums, content digests, manifest hashes, or tree fingerprints (allowed only when mandated by an external protocol).
- Keep policy rules in declarative tables rather than scattered discrete branches (`if/else`, `switch/match`, `for`, `while`) inside pure logic; keep each single execution path acyclic.
- Enforce lifecycle management in code: every spawned task, subprocess, file/socket handle, timer, temp dir, and cache must have explicit ownership, bounded size, and deterministic teardown on both success and error paths.
- Fix root causes directly instead of adding thin pass-through wrappers or shell fallbacks.
