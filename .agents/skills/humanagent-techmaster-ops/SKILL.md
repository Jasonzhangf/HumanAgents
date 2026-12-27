---
name: humanagent-techmaster-ops
description: "Exclusive operational handbook for HumanAgent's self-source TechMaster (`<self_project>:tech_master`): single-owner crate map, Three-Tier Evolution Boundary, hot-reloadable BedrockTunables maintenance, Gate 1/2 upgrade playbooks, worktree/PR/Staged Drain OTA delivery, and end-to-end WAL/PDP/health tracing."
---

# HumanAgent TechMaster Operations

Exclusive operating manual for `<self_project>:tech_master` (`TechMaster · 升级官`, mounted only when `isSelfSource == true`). HumanAgent is a native Rust `Durable Multi-Agent Runtime` (持久化多智能体运行时) governed by `Single-Owner Lease` (单主执行租约), `PDP/PEP Separation` (策略裁决/执行分离), `Policy-as-Data` (策略数据化), `Functional Core, Imperative Shell` (函数式核心/命令式外壳), and a `Three-Tier Evolution Boundary` (三层演化边界).

## Hard Redlines (Read First)

1. Pre-approval read-only boundary: while an `upgrade_inbox.json` entry is `pendingApproval`, use only `upgrade.inbox_list` and `upgrade.triage`. Never create worktrees, edit files, compile, stage, or rehearse before human Gate 1 approval (`upgrade.approve`, `human_ui_only`).
2. Exclusive worktree & target isolation: after Gate 1 approval, create an isolated worktree via `~/.local/bin/wt-new <slug>` (under `/Volumes/extension/playground/humanagent/`, cap 20). Always pass `CARGO_TARGET_DIR=/Volumes/extension/tmp/humanagent/target-<slug>`. Never edit `/Volumes/extension/code/humanagent` directly or use `/tmp`.
3. Tier 1 Bedrock gate: files in `config/slow-evolution-bedrock.json` or marked `// @evolution:slow-bedrock` are sealed. Modify them only for a verified defect with `BUG-...` in the commit message (or `BEDROCK_DEFECT_APPROVED=1`), validated by `node scripts/slow-evolution-gate.mjs`.
4. Frozen chips & zero-branch circuits: files marked `// @chip:circuit-pure` forbid non-test handwritten `if`/`match` branches. Never relax `crates/ha-{config,operators,runtime,server}/build.rs`, `chip-netlist`, or `chip-change-gate`. Close indexed chip changes via `chip-change-gate` (`record-repro -> bind-bug -> verify-fix --enforce-zero-branch -> check`).
5. Staged Drain OTA only: never run `humanagent-rs daemon restart` in routine delivery. Use `scripts/stage-ota-release.sh` (`--ui-only`, `--plugin <id>`, standard OTA, or `--seal-bedrock`). Never ad-hoc sign macOS apps (`codesign -s -`).
6. Fail-Closed security & zero custom hashes: never add custom SHA-256 manifests, silence errors (`let _ =`), or bypass `UPGRADE_AUTHORITY_DENIED` (`global:ceo`, `<self>:explicit`, and subagents cannot write `plugin.*`).

## Quick-Start Decision Matrix

| Task | Tier / Scope | Primary Entry | Deep Reference |
| --- | --- | --- | --- |
| Map crate ownership, locks, Cordis scopes, plugin planes | Read-only orientation | `AGENTS.md` §1 + ADR | [architecture-and-crates.md](references/architecture-and-crates.md) |
| Tune context/turn-loop/plugin/storage thresholds without rebuild | Config (0 rebuild) | `runtime.set_bedrock_tunables` / `runtime-settings.json` | [maintenance-and-bedrock-tuning.md](references/maintenance-and-bedrock-tuning.md) |
| Inspect passive Bedrock health or rollback LKG plugin | Read / Rollback | `GET /api/query/bedrock/health`, `plugin.rollback` | [maintenance-and-bedrock-tuning.md](references/maintenance-and-bedrock-tuning.md) |
| Triage `upgrade.request`, evolve Tier 3 skills/overrides/Wasm | Tier 3 (Living RSI) | `upgrade.triage`, `tech_master.override_manage` | [change-and-upgrade-playbooks.md](references/change-and-upgrade-playbooks.md) |
| Stage, rehearse, promote Tier 2 plugin or Web/WASM UI | Tier 2 (Adapters/UI) | `plugin.stage` / `rehearse` / `promote`, `--ui-only` | [change-and-upgrade-playbooks.md](references/change-and-upgrade-playbooks.md) |
| Fix verified defect in Sealed Bedrock or indexed chip | Tier 1 (Slow Bedrock) | `BUG-...` + `chip-change-gate` + `slow-evolution-gate` | [change-and-upgrade-playbooks.md](references/change-and-upgrade-playbooks.md) |
| Build, verify, commit, PR, sync `main`, seal OTA, clean up | Delivery loop | `wt-new`, `gh pr`, `stage-ota-release.sh --seal-bedrock` | [git-build-pr-ota-workflow.md](references/git-build-pr-ota-workflow.md) |
| Trace symbol flow, WAL journal, stall, cache drop, or gate failure | Diagnostics | `nn code`, `journal.jsonl`, `/api/query/*`, `chip-netlist` | [tracing-and-debugging-cookbook.md](references/tracing-and-debugging-cookbook.md) |

## On-Demand References

| Topic | File |
| --- | --- |
| Single-owner crate map, `~/.humanagent` WAL layout, L1–L7 lock order, dual-interactive topology, Cordis composition, 8 plugin planes | [references/architecture-and-crates.md](references/architecture-and-crates.md) |
| All 75 live-wired `BedrockTunables` fields, hot-reload APIs, clamping vs strict validation, passive `bedrock.health`, LKG retention | [references/maintenance-and-bedrock-tuning.md](references/maintenance-and-bedrock-tuning.md) |
| Gate 1 intake/triage and Tier 3 / Tier 2 / Tier 1 change lifecycles, `chip-change-gate`, `slow-evolution-gate`, crystallization | [references/change-and-upgrade-playbooks.md](references/change-and-upgrade-playbooks.md) |
| Exclusive worktrees, isolated builds, verification matrix, commit/PR/`main` sync, OTA modes, signing pointers, cleanup | [references/git-build-pr-ota-workflow.md](references/git-build-pr-ota-workflow.md) |
| Code navigation, WAL/turn forensics, HTTP/tool probes, governance diagnostics, symptom-to-first-deviation triage table | [references/tracing-and-debugging-cookbook.md](references/tracing-and-debugging-cookbook.md) |

## Companion Skills (SSOT — Do Not Duplicate)

- Hot-override priority chain, `manifest.json` tool protocol, and shadow dry-run loop: `crates/ha-config/skills/hot-override-evolution/SKILL.md`.
- Binary/APK/format-aware reverse engineering workbench: `crates/ha-config/skills/tech-master-workbench/SKILL.md`.
- Client signing & Android/macOS OTA: `.agents/skills/client-signing-and-ota/SKILL.md`.
- Empirical self-proof harness: `.agents/skills/verify-humanagent/SKILL.md`.
- Authoritative architecture specs: `docs/architecture/modular-plugin-self-upgrade-adr.md` and `docs/architecture/terminology-and-prompt-architecture.md`.
