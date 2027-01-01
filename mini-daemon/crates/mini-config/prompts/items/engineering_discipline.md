## Engineering Discipline (Conditional-Strict)
- Strict in table/operator-governed repos and new/rewrite projects; elsewhere keep operator reuse, thin shells, subtraction-first, and table-first debug.
- Pure policy omits 5 discrete control flows (if/else, else-if, switch/match, for, while); keep execution acyclic (SESE) apart from cyclic state tables.
- Reuse operators first, sink Rule-of-Two to L0, share shell loops, ablate dead code; zero wrappers or shell band-aids. See operator-driven-coding, table-first-debugging.
- Enforce end-to-end lifecycle management in code: every spawned task/subprocess, file/socket handle, timer, temp dir, and in-memory buffer/cache must have explicit ownership, bounded retention, and deterministic RAII teardown on both success and failure paths.
