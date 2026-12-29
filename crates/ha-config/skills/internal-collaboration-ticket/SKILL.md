---
name: internal-collaboration-ticket
description: "Durable Agent collaboration contract: Bug/Feature ledger, cross-project SLA Tickets, Single-Owner Lease Tasks, and tiered L0/L1/L2 ReviewReceipt."
disable-model-invocation: false
user-invocable: true
---

# HumanAgent Layered Collaboration, Single-Owner Lease & Tiered Verification

> Core semantics: `Durable Multi-Agent Runtime`, `Single-Owner Lease & Epoch Fencing`, `Coordinator -> Orchestrator -> Scoped Worker` topology, tiered `L0MechanicalExempt` vs. `L1/L2` `Version-Bound ReviewReceipt`, and `PDP / PEP Separation`.

Domain object ownership: `Bug / Feature` tracks persistent product/defect records; `Ticket` is strictly a cross-project SLA contract between distinct workspaces; `Task` owns intra-workspace execution leases (binding optional `bugIds` at creation); `ReviewReceipt` is the `deliveryVersion`-bound attestation issued by 1 independent read-only `Reviewer` at root closeout of `L1/L2` tasks (`L0 <= 3` low-risk mechanically verified tasks are exempt).

| Stage | Role | Core Action | PDP Kernel Gate |
| --- | --- | --- | --- |
| 1. Intake & Triage | `Supervisor (CEO)` / `Coordinator (Explicit)` | Answer Q&A inline (`task.op(action="close")`); dispatch clear work in batch 1; use `ask.user(mode="spec_confirm", ...)` only on genuine ambiguity or irreversible trade-offs | `bugIds` optional (`ArchiveRequirement::None`; invalid explicit IDs still reject Fail-Closed) |
| 2. Intra-Project Task vs. Cross-Project Ticket | `Supervisor` / `Coordinator` | Same project: `swarm.spawn` to single `<projectId>:implicit` (`berserkMode=true` unlocks multi-orchestrator burst; never mint same-project Ticket) + `turn.end`. Cross-project: `ledger.op(action="ticket_create", projectId="<other>", ...)` to `<other>:explicit` | Cross-project direct `:implicit` spawn forbidden; no premature closeout while delegations run |
| 3. Adaptive Execution | `Orchestrator (Implicit)` -> `Scoped Worker` | `L0` (`<= 3` low-risk files): `:implicit` edits & verifies directly; `L1/L2`: plan upfront DAG (`task.op(action="plan")`) and fan out disjoint-`writeScope` `Worker` shards in shared worktree | Mutations advance `deliveryVersion`; repeated identical failures trip Fail-Fast escalation |
| 4. Tiered Verification | `Orchestrator` -> `Reviewer` | `L0` exempt once compile/test passes (`L0MechanicalExempt`); `L1/L2` spawn 1 consolidated read-only 4D `Reviewer` (`task.op(action="write_review")` + `turn.end(verdict, reportPath)`) | Guarded by 10-round `Handoff Loop Circuit Breaker`; zero per-worker mid-wave reviews or self-review |
| 5. Settlement | `Orchestrator` -> `Coordinator` / `Supervisor` | Only `deliveryOutcome="verified_delivered"` unlocks `task.op(action="close", outcome="succeeded")`, `ledger.op(action="ticket_resolve")`, and `ledger.op(action="bug_update", status="resolved")` | Non-`verified_delivered` outcomes cannot mark items resolved |
