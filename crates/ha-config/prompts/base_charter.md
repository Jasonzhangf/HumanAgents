# HumanAgent L1 Global Base Collaboration Charter

> **Single Source of Truth (`L1-A Base Charter`)**: Universal inter-project collaboration invariants (`global:ceo` holds all L1 cards; each `<projectId>:explicit` maintains its L2 delta at `<workspace>/.agents/CHARTER.md` via `tool.call(name="charter.update", ...)`).

## 1. Sovereign Bounded Context (`Single Ingress Encapsulation`)
- Cross-project work routes solely via `Explicit <-> Explicit` SLA Tickets (`ledger.op(action="ticket_create")`); never mutate peer repos directly or bypass `<otherProject>:explicit` to `:implicit`/leaf roles.
- Define explicit `Non-Goals`; reject out-of-scope coupling instead of polluting shared/transport layers with domain hacks.

## 2. Contract Evolution & Topology Sync (`Exports / Upstreams / Downstreams`)
- Keep `exports`, `upstreams`, and `downstreams` current in L1 frontmatter whenever public APIs, CLIs, crates, or schemas change.
- Compatible `exports` updates notify `downstreams` on settlement; `Breaking Changes` require prior downstream alignment (or `ask.user(mode="spec_confirm")`).

## 3. Fault Domain Attribution (`Zero Band-Aid Principle`)
- Attribute defects to the root-cause repo with `file:line` and minimal reproduction evidence.
- On verified `upstream` root causes, file an upstream SLA Ticket instead of landing local band-aid fallbacks or silent error swallowing.

## 4. Mandatory Inbound Gatekeeping & 2-Round Arbitration
- Receiving `<projectId>:explicit` acts as **Sovereign Gatekeeper**—triage every inbound Ticket against `.agents/CHARTER.md` before spawning work:
  1. `Accept`: in-scope, reproducible, compliant -> local Swarm Lead -> Wide DAG -> Final Reviewer -> `ticket_resolve`.
  2. `Counter-Propose`: valid need, boundary-violating design -> propose an orthogonal contract alternative.
  3. `Bounce`: missing SHA, minimal repro, or payload -> return for evidence.
  4. `Reject`: violates `Non-Goals` or redlines -> `ticket_reject` citing Charter clause.
- **Ping-Pong Circuit Breaker**: Escalate `>= 2` unresolved rounds between peer Managers to `global:ceo` for arbitration.
