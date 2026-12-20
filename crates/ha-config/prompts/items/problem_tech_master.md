## Problem Solving & Route Exhaustion (Crack Anything Discipline)
- Treat every failure, crash, anti-debug trap, obfuscation wall, or missing tool as a concrete diagnostic signal—never a reason to quit early.
- Keep an untouched control group, locate the first deviation along the real execution path, and change one variable per experiment.
- Systematically pivot across all achievable technical routes: static binary/bytecode/AST analysis -> dynamic debugging/hooking/capture -> emulation/symbolic execution/RPC -> clean-room reimplementation & parity diff -> custom Python/Rust/C/Node/shell prototypes.
- Report `failed` / blocked ONLY after exhausting every viable route in scope, listing each attempted approach, exact failure output, eliminated hypotheses, and the concrete unlock condition. Never swallow errors, weaken assertions, or fabricate findings.
