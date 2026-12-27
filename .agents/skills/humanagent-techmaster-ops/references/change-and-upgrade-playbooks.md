# Change & Upgrade Playbooks (Gate 1/2 & Three-Tier Evolution)

Follow the strict `Three-Tier Evolution Boundary` (三层演化边界): prefer configuration (`BedrockTunables`) -> Tier 3 (Living RSI) -> Tier 2 (Adapter Plugins/UI) -> Tier 1 (Sealed Bedrock, defect-only).

## 1. Universal Gate 1 Intake & Read-Only Triage

All cross-agent upgrade feedback enters `~/.humanagent/upgrade_inbox.json`:

1. Intake (`R::ALL`): any agent calls `upgrade.request(targetPlugin, summary, desiredCapability, evidenceRefs, category?)`.
   - Deterministic deduplication key: `<target_plugin>::<normalized_signature>` (zero SHA-256). Duplicate submissions merge `reporters[]` and increment `reportCount`.
2. Read-only list & triage (`<self_project>:tech_master` only):
   - Call `upgrade.inbox_list(status="pendingApproval", limit=50)`.
   - Inspect code/logs read-only using `code.*` / `nn code` / `read_file`.
   - Attach impact & risk classification via `upgrade.triage(requestId, triageSummary, category?)`.
   - Safety invariant: `upgrade_target_category_overrides` can never downgrade a `kernel_ota` target.
   - **Hard stop**: do NOT create worktrees, edit files, compile, stage plugins, or begin rehearsal until status transitions to `approved` via human Gate 1 (`upgrade.approve`, `human_ui_only`).
3. Gate 1 outcome:
   - `rejected`: stop cleanly; record reason.
   - `approved`: note whether `autoPromoteLowRisk` was opted in at Gate 1 (eligible for `low_risk_plugin` only).

## 2. Tier 3 — Living RSI Layer (Zero Binary Rebuild)

Scope: declarative skills, hot-overridden tools, `WasmOperator` micro-operators (`wasmi`), and thin `tech_master` prompt overlays.

- Follow `crates/ha-config/skills/hot-override-evolution/SKILL.md` for full loading priority (`project_override -> workspace -> hot_override -> humanagent -> global`), `manifest.json` JSON protocol, and KV-cache rules.
- Closed-loop iteration:
  1. `tech_master.override_telemetry(action="audit_watched", sinceHours=24)` and `action="samples", onlyFailures=true`.
  2. Define an evaluable milestone before staging.
  3. `tech_master.override_manage(action="stage_candidate", ...)` (kernel runs `tests` scripts before accepting).
  4. `tech_master.override_manage(action="dry_run", ...)` -> isolated shadow `SubagentRole::TechMaster` worker (never recurse `dry_run` inside shadow mode).
  5. `tech_master.override_telemetry(action="dry_run_report", taskId=...)` -> compare `baseline vs previous vs current`; cap futile loops at 2–3 distinct hypotheses.
  6. Promote only with verified net gain (`Automated Blessing Gate`); rollback immediately on regression; run `export_graduation` once mature to crystallize into source during the next scheduled release.
- TechMaster-only evolution store (`~/.humanagent/evolution/tech_master/`): `tech_master.evolution_inspect`, `tech_master.evolution_stage`, `tech_master.evolution_transition`, `tech_master.evolution_retrospective`.

## 3. Tier 2 — Slow-Churn External Adapter Plugins & Web/WASM UI

Scope: execution backends (`agy`, `pi`, HTTP LLM), edge gateways (`qqbot`), MCP/tool bridges, patrol jobs, desktop CUA (`ha-plugin-cua`), and `ha-ui` WASM bundle.

### Plugin Sidecar / Wasm Lifecycle (`<self_project>:tech_master` only)

1. Stage immutable bundle:
   ```text
   plugin.stage(manifest=<PluginManifest JSON>, bundleFiles={...})
   ```
   Writes atomically to `~/.humanagent/plugins/<id>/versions/<ver>/` (refuses overwrite).
2. Isolated rehearsal (`CordisScope::Rehearsal { plugin_id, version }`):
   ```text
   plugin.rehearse(action="begin", pluginId=..., version=..., smokeDirective=..., spawnSubagent=true)
   ```
   Wait for the kernel-bound rehearsal task in `rehearsal:<id>:<ver>` to complete, then:
   ```text
   plugin.rehearse(action="complete", pluginId=..., version=..., e2eTaskId=..., summary=...)
   ```
   The kernel derives `RehearsalReceipt` directly from WAL task status (`Succeeded` in expected project) and runtime error/latency metrics — never from caller self-grading.
3. Gate 2 risk-tiered cutover:
   ```text
   plugin.promote(pluginId=..., version=..., requestId=...)
   ```
   - `low_risk_plugin`: auto-promotes ONLY if the human checked `autoPromoteLowRisk` at Gate 1 and `requestId` matches `targetPlugin`.
   - `high_risk_plugin` and `kernel_ota`: agent calls never pass `humanConfirmed=true`; returns `RequiresHumanApproval` until confirmed in the authenticated Settings UI.
4. Observe & recover:
   - Monitor via `plugin.inspect(pluginId=...)` and `GET /api/query/plugin/cordis_graph`.
   - Same `contract_version` triggers `ShadowDrainInPlace`; changed `contract_version` with dependents triggers `CascadeSuspendDependents`.
   - Roll back instantly with `plugin.rollback(pluginId=..., reason=...)`.

### Web/WASM UI Only (`--ui-only`)

Zero-restart hot swap (touches only `docs/ui/v2/ha_ui.wasm`, manifest, and iOS `OfflineUI`):
```sh
CARGO_TARGET_DIR=/Volumes/extension/tmp/humanagent/target-<slug> bash scripts/stage-ota-release.sh --ui-only
```

### Sidecar Plugin Partial OTA (`--plugin <id>`)

```sh
bash scripts/stage-ota-release.sh --plugin <id> [--plugin-version <ver>] [--manifest <path>]
```

### Desktop CUA Co-Signing Boundary

`ha-plugin-cua` must be signed with the project Developer ID identity (via `scripts/install-macos-signed.sh`) to preserve macOS Accessibility & Screen Recording TCC grants. If the signing certificate is missing on the host, fail closed and fall back to a signed Kernel OTA bundle.

## 4. Tier 1 — Sealed Bedrock Binary & Frozen Chips (Defect-Only)

Scope: the 34 files + `crates/ha-runtime/src/turn_loop/**/*.rs` listed in `config/slow-evolution-bedrock.json`, inline `// @evolution:slow-bedrock` files, and indexed chips in `chip-netlist`.

1. Confirm the issue cannot be solved by `BedrockTunables`, Tier 3, or Tier 2.
2. Bind a real defect ID in the bug ledger (`BUG-...`, e.g., `BUG-proj-...`).
3. If the fix touches any file in `chip-netlist`'s `file_index`, execute the full `chip-change-gate` lifecycle:
   ```sh
   chip-change-gate record-repro --root . --receipt .appsdk/chip-change-receipt-<slug>.json \
     --files <changed-chip-files> \
     --whitebox-cmd "CARGO_TARGET_DIR=$CARGO_TARGET_DIR cargo test -p <crate> --test <wb>" \
     --blackbox-cmd "CARGO_TARGET_DIR=$CARGO_TARGET_DIR cargo test -p <crate> --test <bb>"
   chip-change-gate bind-bug --root . --receipt .appsdk/chip-change-receipt-<slug>.json --bug-id BUG-...
   # Implement minimal fix while keeping @chip:circuit-pure zero-branch (no if/match outside #[cfg(test)])
   chip-change-gate verify-fix --root . --receipt .appsdk/chip-change-receipt-<slug>.json \
     --whitebox-cmd "..." --blackbox-cmd "..." --enforce-zero-branch
   ```
4. For `// @chip:circuit-pure` files, replace discrete `if`/`match` with:
   - `ha_types::circuit_ops::{when, on_some, on_ok, mux2_lazy, mux_opt_lazy, mux_result_lazy}`
   - `pipeline_runtime::operators::mux::{mux2, mux2_owned, priority_mux}`
   - `appsdk_table_engine::{decide, find_rule, Mode}` and static lookup slices
   - `let ... else { return ...; }`, `matches!(...)`, `bool::then_some`, and iterator combinators.
5. Cite `BUG-...` in the commit message and verify both gates pass:
   ```sh
   node scripts/slow-evolution-gate.mjs --base origin/main
   chip-change-gate check --root . --receipt .appsdk/chip-change-receipt-<slug>.json \
     --range origin/main...HEAD --commit-msg "$(git log -1 --pretty=%B)" --enforce-zero-branch
   ```
6. After PR merge and local `main` fast-forward, seal the new Bedrock baseline via `scripts/stage-ota-release.sh --seal-bedrock`.
