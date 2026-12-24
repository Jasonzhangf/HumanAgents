---
name: humanagent-mvp-ontology
description: "HumanAgent Durable Multi-Agent Runtime Ontology invariants and executable verification gates (appsdk verify . and ontology_gates.rs)."
disable-model-invocation: true
user-invocable: true
---

# HumanAgent Durable Runtime Ontology Gate

This skill anchors HumanAgent's approved Durable Multi-Agent Runtime Ontology invariants (`Append-Only WAL & Tiered Storage`, `Single-Owner Lease & Epoch Fencing`, `KV-Cache Prefix Pinning & Context-Pressure Rotation`, `PDP / PEP Separation & Invalid Action Masking`) and executable verification gates.

## Authoritative Sources

- Machine governance config: `.appsdk/project.json` (validated via `appsdk verify .`).
- Executable Ontology gates: `crates/ha-runtime/tests/ontology_gates.rs` and `crates/ha-config/tests/lean_role_contract.rs`.
- Controlled Vocabulary & Prompt SSOT map: `docs/architecture/terminology-and-prompt-architecture.md`.
- Guidance ledger: `memory/{knowledge,plan}.jsonl` and [`appsdk-guidance.json`](appsdk-guidance.json).

## Verification Commands

- `appsdk verify .` — validates minimal topology, requirements ledger, and `.agents/skills/verify-humanagent/`.
- `cargo test --offline -p ha-config` — validates compiled role prompt byte budgets, SSOT markers, line lengths, and `AGENTS.md` budget.
- `cargo test --offline -p ha-runtime --test ontology_gates` — executes runtime Ontology invariants.
