---
name: humanagent-mvp-ontology
description: "HumanAgent MVP Ontology governance and executable gate references (verified by appsdk verify . and ontology_gates.rs)."
disable-model-invocation: true
user-invocable: true
---

# HumanAgent MVP Ontology Gate

This skill anchors HumanAgent's approved Ontology invariants (`Single-Owner Liveness`, `PDP / PEP Separation`, `Event Sourcing + CQRS`) and executable verification gates.

## Authoritative Sources

- Machine governance config: `.appsdk/project.json` (validated via `appsdk verify .`).
- Executable Ontology gates: `crates/ha-runtime/tests/ontology_gates.rs`.
- Terminology and Prompt SSOT map: `docs/architecture/terminology-and-prompt-architecture.md`.
- Guidance ledger: `memory/{knowledge,plan}.jsonl` and [`appsdk-guidance.json`](appsdk-guidance.json).

## Verification Commands

- `appsdk verify .` — validates minimal topology, requirements ledger, and `.agents/skills/verify-humanagent/`.
- `cargo test -p ha-runtime --test ontology_gates` — executes runtime Ontology invariants.
