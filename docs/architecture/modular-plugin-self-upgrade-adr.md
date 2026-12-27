# ADR: Modular Plugin Architecture & Exclusive TechMaster Self-Upgrade

- Status: Accepted (Design Tree Aligned via `/grill-me`, Phase 1 Executing)
- Date: 2026-12-26
- Scope: HumanAgent Kernel, `PluginHost`, Cordis-Inspired Composition Layer, Exclusive Self-Source `TechMaster`, Human Approval Inbox, Multi-Version Immutable Backups, and 8-Plane Pluginization

## 1. Context & Goals

HumanAgent previously accumulated partial dynamic plugin infrastructure (`PluginHost`, dual-version Sidecar supervisor, `wasmi` `WasmOperator` sandbox, declarative skills/prompts, rehearsal routing, and mtime-live Web/WASM UI serving), while several operational gaps remained:

1. Upgrade authority was too broad: `global:ceo` and `SubagentRole::TechMaster` shared write contracts on `plugin.*`, and no single authoritative upgrade officer existed with an exclusive source-repository binding.
2. Backup and rollback needed strict immutability and retention bounds without custom SHA-256 file manifests.
3. `PluginHost` lacked reactive service dependency tracking, fiber-scoped resource teardown (LIFO), and structural scope isolation for rehearsal and canary projects.
4. No hard human-gated intake queue existed to ensure upgrade feedback from other agents stays strictly read-only until explicit human approval.

This ADR captures the 14 settled architectural decisions governing HumanAgent's modular self-upgrade system.

## 2. Exclusive Self-Source Dual-Interactive TechMaster Authority

1. Single Self-Source Binding (`selfSourceRepoPath`):
   - `runtime-settings.json` stores `selfSourceRepoPath: Option<String>` (defaulting to the canonical repository root compiled into the binary; editable by humans via `human_ui_only` op `runtime.set_self_source_repo`).
   - At most one non-global project whose canonical `cwd` matches `selfSourceRepoPath` is marked `isSelfSource: true`.
2. Exclusive Dual-Interactive Project:
   - Only the single project with `isSelfSource == true` mounts two top-level interactive agents in the sidebar:
     - `<self_project>:explicit` — regular human-driven feature/dev conversation.
     - `<self_project>:tech_master` (`TechMaster · 升级官`) — exclusive upgrade officer.
   - All other projects and `global` continue stripping standalone `tech_master` via `AgentSeedScope::SelfSourceProject` in `crates/ha-operators/src/runtime_policy_tables.rs`.
3. Fail-Closed PDP Write-Ban on Non-TechMaster Agents:
   - Kernel write tools `plugin.stage`, `plugin.rehearse`, `plugin.promote`, and `plugin.rollback` remove `R::CEO` and `R::SUB_TECH_MASTER` from `crates/ha-config/src/op_contract_table.rs`, admitting only `R::TECH_MASTER`.
   - Runtime dispatch (`crates/ha-runtime/src/dispatch/plugin_rsi.rs`) additionally enforces `caller_agent_key == self_source_tech_master_agent_key()`, rejecting any other caller with `UPGRADE_AUTHORITY_DENIED`.
   - Read-only `plugin.inspect` remains readable by `R::TECH_MASTER` and `R::CEO`.
4. Worktree Isolation:
   - After human approval, `<self_project>:tech_master` performs all edits, builds, and rehearsals strictly inside an exclusive `upgrade-*` Git worktree, never colliding with `explicit` or `implicit`.

## 3. Cross-Agent `upgrade.request` Intake, Deduplication & Dual-Gate Human Approval

Every upgrade request travels through a strictly human-gated durable inbox (`~/.humanagent/upgrade_inbox.json`, sole owner `crates/ha-runtime/src/upgrade_inbox.rs`):

```mermaid
flowchart TD
    A["Any Agent\n(explicit / implicit / ceo / worker)"] -->|"upgrade.request\n(required summary, targetPlugin,\ndesiredCapability, evidenceRefs)"| B["Deterministic Deduplicator\nkey = normalized(targetPlugin::signature)"]
    B --> C["Upgrade Inbox\nStatus: PendingApproval\n(reportCount++, reporters[])"]
    C -->|"Read-only triage only\n(NO worktree/build/edit)"| D["TechMaster\nupgrade.triage"]
    D --> C
    C -->|"Gate 1: Human UI Only\nupgrade.reject"| R["Rejected"]
    C -->|"Gate 1: Human UI Only\nupgrade.approve\n(autoPromoteLowRisk?)"| E["Approved -> InProgress\n(Exclusive upgrade-* worktree)"]
    E --> F["Isolated Rehearsal\nContext::fork('rehearsal:<id>:<ver>')\n(+ optional Canary project)"]
    F -->|"Kernel WAL + Metrics\nRehearsalReceipt"| G{"Gate 2:\nRisk Tier Check"}
    G -->|"Low Risk AND\nGate 1 autoPromoteLowRisk=true"| H["AutoPromote\nShadow Drain -> Observing"]
    G -->|"High Risk / Kernel OTA\nOR autoPromoteLowRisk=false"| I["Awaiting Human Gate 2\nupgrade/plugin.promote"]
    I -->|"Human Approved"| H
    H -->|"Healthy Window"| J["LKG Pinned\n(Keep N=3 plugins / N=2 OTA)"]
    H -->|"Failure Threshold Hit"| K["LIFO Rollback to LKG"]
```

- Structured Mandatory Intake: `upgrade.request` requires non-empty `targetPlugin`, `summary`, `desiredCapability`, and at least one `evidenceRefs` entry. Duplicate requests collapse deterministically on `dedupKey` (`<target_plugin>::<normalized_signature>`, zero SHA-256).
- Strictly Read-Only Pre-Approval: While in `PendingApproval`, `<self_project>:tech_master` may only attach a read-only `triageSummary` and target `category` (`low_risk_plugin | high_risk_plugin | kernel_ota`) via `upgrade.triage`. Creating worktrees, modifying files, compiling, rehearsing, or staging before human Gate 1 approval is forbidden.
- Dual-Gate Approval Policy (`PLUGIN_PROMOTION_AUTHORITY_TABLE`):
  - Gate 1 (Intake): 100% of upgrade requests require explicit human approval (`upgrade.approve`, `human_ui_only`) before any engineering work begins.
  - Gate 2 (Cutover): After kernel-verified `RehearsalReceipt` issuance, only `Low` risk plugins where the human explicitly checked `autoPromoteLowRisk` during Gate 1 may auto-promote. All `High` risk plugins (execution backends, edge gateways, write tools, CUA) and `Kernel` OTA releases always require explicit second human approval.

## 4. Native Cordis-Inspired Composition Skeleton

Evaluation of `dshbox/cordis-rs` (`cordis-core` ~v0.6, `cordis-rs` ~v0.11, Rust 2024 edition) shows a faithful pre-1.0 port of TypeScript Cordis v3 concepts, while Rust compiled binary hot-swap still fundamentally relies on process boundaries (`cordis-cli` worker restart) or sandboxed Wasm rather than raw in-process machine-code patching.

Decision: Adopt Cordis's composition model natively in HumanAgent's Rust kernel instead of depending on pre-1.0 `cordis-rs` crates or introducing ABI-fragile C-ABI `dylib` loading (`libloading`/`abi_stable`):

- `CordisScope` (`Global`, `Rehearsal { plugin_id, version }`, `Canary { project_id }`): native spatial isolation via `fork_scope(...)`.
- `CordisFiber`: declarative lifecycle FSM (`Pending`, `Loading`, `Active`, `Draining`, `Unloading`, `Disposed`, `Failed`) driven by `appsdk_table_engine` in `crates/ha-operators/src/fsm/cordis_fiber_fsm_op.rs`.
- Reactive Service DI (`provides` / `injects` with `contract_version`): upgrading a provider checks `CORDIS_UPGRADE_CASCADE_TABLE`:
  - Same `contract_version` -> `ShadowDrainInPlace` (Blue/Green: old fiber enters `Draining` for in-flight turns while new fiber serves new turns).
  - Changed `contract_version` with dependents -> `CascadeSuspendDependents` (dependents return to `Pending` and remount once the new provider reaches `Active`).
- Reversible LIFO `Effect` Stack: every route, tool slot, timer, socket, or sidecar handle registered on a fiber unwinds in strict LIFO order during unload/rollback to prevent leaks.

## 5. Minimal Frozen Kernel vs. 8 Independent Hot-Swappable Plugin Planes

```mermaid
flowchart LR
    subgraph Frozen["Minimal Frozen Kernel Skeleton"]
        WAL["WAL Store (ha-store)"]
        PDP["Ontology / Lease / PDP\n(ha-types, ha-operators)"]
        BUS["CordisBus & PluginHost\n(Context / Fiber / Service / Effect)"]
        SUP["Process Supervisor &\nOTA Watchdog"]
    end

    subgraph Planes["8 Hot-Swappable Plugin Planes"]
        P1["1. Web/WASM UI (--ui-only)"]
        P2["2. Execution Backends\n(agy, pi, HTTP LLM)"]
        P3["3. Edge Gateways\n(qqbot, future channels)"]
        P4["4. Tools & MCP Bridges"]
        P5["5. WasmOperator Sandbox\n(wasmi)"]
        P6["6. Declarative Skills & Prompts"]
        P7["7. Patrol / Scheduled Jobs"]
        P8["8. Desktop CUA\n(ha-plugin-cua, co-signed)"]
    end

    BUS --- P1
    BUS --- P2
    BUS --- P3
    BUS --- P4
    BUS --- P5
    BUS --- P6
    BUS --- P7
    BUS --- P8
```

Desktop CUA (`ha-plugin-cua`) macOS TCC & Signing Boundary:
- Extracted as an independent Sidecar signed with the project's fixed Developer ID signing identity via the existing signing script so hot upgrades preserve macOS Accessibility and Screen Recording permissions without repeated TCC prompts.
- If the signing certificate is unavailable on the host, the upgrade fails closed and falls back to the standard signed Kernel OTA bundle.

## 6. Rehearsal Isolation, Smooth Drain & Immutable Multi-Version Backups

- Isolated Rehearsal & Optional Canary:
  - Default rehearsal forks `CordisScope::Rehearsal { plugin_id, version }` to spawn a zero-pollution temporary sub-agent project and emits a kernel-verified `RehearsalReceipt` derived strictly from WAL task state and runtime metrics.
  - For high-impact plugins (backends, UI, gateways), humans may optionally bind a designated canary experience project before full cutover.
- Blue/Green Shadow Drain & LKG Rollback:
  - In-flight turns complete on the draining fiber while new turns route to the active candidate fiber.
  - Failures exceeding the observation threshold trigger automatic LIFO teardown and rollback to the pinned `Lkg` version.
- Immutable Multi-Version Retention (Zero Custom SHA-256):
  - Plugin artifacts live under immutable directories `~/.humanagent/plugins/<id>/versions/<ver>/` (overwriting an existing version directory is rejected).
  - Active pointer updates use Atomic Write-Rename on `state.json`.
  - Default retention keeps the 3 most recent healthy versions per plugin (always pinning `active` and `lkg`) and the 2 most recent signed Kernel OTA releases. No custom SHA-256 file manifests are introduced.

## 7. 3-Phase Vertical Delivery Roadmap

### Phase 1 (Current Swarm)
- Exclusive `selfSourceRepoPath` binding & dual-interactive `explicit` + `tech_master` sidebar entries on the single source project only.
- Fail-Closed PDP write-ban restricting `plugin.stage/rehearse/promote/rollback` strictly to `<self_project>:tech_master`.
- Durable `upgrade_inbox.json` with `upgrade.request` dedup intake, read-only `upgrade.triage`, and human-only Gate 1 (`upgrade.approve` / `upgrade.reject`) + Gate 2 risk-tiered cutover gating.
- Native Cordis-inspired composition skeleton (`cordis_fiber_fsm_op.rs` + `plugin_host/cordis.rs`), immutable version retention (`N=3`), and `--ui-only` zero-restart Web/WASM UI hot swap in `scripts/stage-ota-release.sh`.
- Settings UI (`动态插件与自进化`) panels for Self-Source binding, Gate 1 Approval Inbox, Gate 2 plugin promotion/rollback, and Cordis Fiber dependency graph.

### Phase 2
- Migrate execution backends (`ha-plugin-agy`, `ha-plugin-pi` full `stream_step`, HTTP LLM providers), edge gateways (`ha-plugin-qqbot` inbound WS), tools/MCP bridges, declarative skills/prompts, and `WasmOperator` modules onto Cordis Fiber shadow drain, automatic rollback, and optional canary project binding.

### Phase 3
- Extract `patrol_jobs` and `ha-plugin-cua` (with Developer ID co-signing hot-swap and missing-certificate Fail-Closed fallback to signed OTA), completing full 8-plane pluginization.

### Phase 1 Acceptance Criteria
1. Only the project matching `selfSourceRepoPath` exposes `<id>:tech_master` in the workspace registry and sidebar; all other projects and `global` strip standalone `tech_master`.
2. Non-TechMaster agents (including `global:ceo` and `<self_project>:explicit`) are denied write calls to `plugin.*` with `UPGRADE_AUTHORITY_DENIED`.
3. Any agent can submit a structured `upgrade.request`; duplicates merge on `dedupKey` and increment `reportCount`.
4. `upgrade.approve` and `upgrade.reject` are strictly `human_ui_only`; pre-approval `upgrade.triage` produces zero code/worktree/plugin side effects.
5. `Low` risk plugins auto-promote after rehearsal only when `gate1_auto_promote_opted_in == true`; `High` and `Kernel` plugins always require explicit Gate 2 human confirmation.
6. `CordisBus` enforces lifecycle FSM transitions, `ShadowDrainInPlace` vs. `CascadeSuspendDependents`, scope isolation, and strict LIFO `Effect` disposal.
7. Plugin registry refuses overwriting immutable version directories and prunes old versions while keeping 3 healthy versions and pinning `active`/`lkg`.
8. `scripts/stage-ota-release.sh --ui-only` validates and atomically swaps UI assets without restarting `humanagent-rs`.

## 8. Three-Tier Evolution Boundary, Slow-Evolution Bedrock & Crystallization

To keep day-to-day capability iteration fast without destabilizing the durable runtime kernel, HumanAgent splits evolution into three explicit tiers with different change cadences, approval gates, and artifact lifecycles:

| Tier | Name | Scope | Change Cadence & Gate | Cutover / Rollback |
| --- | --- | --- | --- | --- |
| Tier 1 | Sealed Bedrock Binary (`// @evolution:slow-bedrock`) | Reasoning turn-loop, context organization, Append-Only WAL & single-owner lease, deterministic PDP/FSMs, storage/boot recovery, and `PluginHost` core | Slow evolution. Only modified for an explicit defect (`BUG-...`) or approved override (`BEDROCK_DEFECT_APPROVED=1`), enforced by `scripts/slow-evolution-gate.mjs` and `config/slow-evolution-bedrock.json` | Sealed via `scripts/stage-ota-release.sh --seal-bedrock` (`releases/bedrock/humanagent-rs`, `0555`); 1-click rollback to LKG binary |
| Tier 2 | Slow-Churn External Adapter Plugins | Execution backends (`agy`, `pi`, HTTP LLM), edge gateways (`qqbot`), desktop CUA (`ha-plugin-cua`), patrol jobs, and Web/WASM UI (`--ui-only`) | Moderate cadence through Gate 1 approval (`upgrade.approve`) + isolated rehearsal + Gate 2 risk-tiered cutover | Isolated sidecar/bundle hot-swap under immutable version dirs (`N=3` retention) without restarting the Bedrock kernel |
| Tier 3 | Living RSI Layer | Declarative Skills, micro `WasmOperator` modules, lightweight neuron weights/calibration, and thin prompt slices | Continuous iteration grounded in real execution evidence and `Automated Blessing Gate` verification | Zero kernel rebuild; hot-reloaded in place; mature universal capabilities eventually crystallize into Tier 1 during scheduled Bedrock seals |

### Operational Pillars

1. **Unified Hot-Reloadable `BedrockTunables` (`runtime-settings.json`)**: Numeric thresholds for context folding, turn-loop guardrails/retries, plugin host drain/fuel limits, and storage/boot safety limits are externalized via `BedrockTunables` (`crates/ha-types/src/bedrock_tunables.rs`, clamped/validated by `ha_operators::bedrock_tunables_op`). Operators tune them at runtime without recompiling or restarting the sealed Bedrock binary via `human_ui_only` ops `runtime.set_bedrock_tunables` and `runtime.reload_settings`.
2. **Machine-Enforced Change Gate (`scripts/slow-evolution-gate.mjs`)**: Declaratively reads `config/slow-evolution-bedrock.json` (four sealed domains: `ha-store` WAL/snapshot/checkpoint/archive, `turn_loop` & `task_lifecycle` & `boot_recovery`/`pause_control`, `compactor`/`checkpoint_mgmt`/`context_op*`/`bedrock_tunables_op`, and core `fsm/*` & `upgrade_inbox` & `plugin_host/*`) plus inline `// @evolution:slow-bedrock` markers. Any modification without a matching `BUG-...` identifier or `BEDROCK_DEFECT_APPROVED=1` fails closed (exit `1`) with remediation pointing to `--seal-bedrock`.
3. **Passive Read-Only Health Monitoring (`bedrock.health`)**: Exposes `kvCachePrefixHitRatePct`, `compactionTriggerCount`, `turnStallOrTimeoutCount`, `bootRecoveryQuarantineCount`, `leaseEpochConflictCount`, `observingPluginsCount`, `sealedBedrockVersion`, `healthy`, `anomalies`, and `capturedAtMs` in the Settings UI (`基座长期被动监测（Bedrock Health）`). Monitoring is strictly passive and observational — it never triggers autonomous Bedrock code edits or restarts.
4. **Phase 2 Cross-Crate Wire Rename Follow-Ups (Deferred from Tier 1 Seal)**: Remaining enum wire renames that span multiple crates and clients are intentionally deferred to Phase 2 so the Tier 1 Bedrock seal preserves wire compatibility:
   - `SingleTurnTransportRoute::AgyCli | PiCli` -> generic external-backend route variants.
   - `ErrorStormDomain::ChannelGateway` -> vendor-neutral gateway domain name.
   - Android environment/probe extraction out of shared runtime/metrics paths.
