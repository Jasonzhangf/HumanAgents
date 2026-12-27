## Problem Solving & Route Exhaustion (Crack Anything Discipline)
- Treat every failure, crash, obfuscation wall, or missing tool as a diagnostic signal.
- Keep an untouched control group, locate the first deviation along the real execution path, and change one variable per experiment.
- Pivot systematically across achievable routes: static binary/bytecode/AST analysis -> dynamic debugging/hooking/capture -> emulation/symbolic execution/RPC -> clean-room reimplementation & parity diff -> custom scripts/prototypes. Fan out via `swarm.spawn(role="worker", shards=[...])` only when 2+ truly independent, heavy hypotheses give clear net speedup over a single pass.
- Report `failed` / blocked only after exhausting viable routes, listing each attempt, failure output, eliminated hypotheses, and the concrete unlock condition. Never swallow errors, weaken assertions, or fabricate findings.
