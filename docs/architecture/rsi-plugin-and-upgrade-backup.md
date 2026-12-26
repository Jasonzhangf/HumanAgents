# HumanAgent Upgrade/Backup Hardening & RSI Dynamic Plugin / Rehearsal Architecture

- **Status**: Canonical Architecture Specification (Milestone 0)
- **Baseline Commit**: `origin/main` @ `e584eef49`
- **Owners**: Kernel Control Plane (`ha-types`, `ha-config`, `ha-operators`, `ha-runtime`, `ha-server`) & External Plugin Layer (`ha-plugins`)
- **Governance Constraints**: Strict compliance with `AGENTS.md` — single Rust Table Engine (`appsdk_table_engine`), frozen `crates/ha-operators/src/subjects/*.rs`, zero self-invented SHA-256 file manifests, zero defensive over-engineering, and append-only task WAL immutability.

---

## 0. Current Baseline Audit (`origin/main` @ `e584eef49`)

Inspection of `origin/main` establishes the exact starting state and the gaps this architecture resolves:

| Area | Current Implementation on `origin/main` | Audited Gap / Architectural Debt |
| --- | --- | --- |
| Plugin Host Traits | `crates/ha-runtime/src/plugins.rs` defines four compile-time trait slots (`ExecutionBackend`, `EdgeGatewayPlugin`, `HotOverridePlugin`, `PatrolPlugin`) stored in `RuntimePluginRegistry`. | Plugins are statically linked via `crates/ha-plugins/src/lib.rs::install_default_plugins`; updating `agy`, `pi`, `qqbot`, or `patrol_jobs` requires rebuilding and restarting the entire `humanagent-rs` binary. |
| Hot Overrides | `crates/ha-plugins/src/hot_override.rs` + `crates/ha-operators/src/fsm/hot_override_fsm_op.rs` manage `skill \| prompt \| tool` under `~/.humanagent/overrides/` with dry-run shadow tasks. | Disjoint registry and FSM from external runtime plugins; no unified risk-tier promotion gate, no dual-version sidecar host, and no isolated Rehearsal Project routing. |
| Release & LKG Pairing | `crates/ha-server/src/daemon/ota_upgrade.rs` stages `pending/<release_id>/{humanagent-rs, ui/}`, activates binary to `releases/<release_id>/humanagent-rs`, syncs `ui_root`, and copies only the binary into `releases/lkg/<release_id>/humanagent-rs`. | Activated historical releases and LKG backups do **not** archive their paired `ui/` directory or `plugins-lock.json`, so rolling back the binary leaves a mismatched Web/WASM UI and unpinned plugins. |
| macOS Rollback Re-Sign | `apply_pending_release` calls `ensure_macos_app_bundle` + `sync_macos_plist_tuning_on_disk`. `lkg_rollback.rs` (`rollback_to_lkg_release`, `rollback_daemon_release`, `reverse_rollback_release`) only flips `releases/current` and `releases/previous` symlinks. | On macOS, `launchd` executes `~/Applications/HumanAgent.app/Contents/MacOS/humanagent-rs` (not `releases/current`). Rollback and reverse-rollback fail to update and Apple-codesign `HumanAgent.app` and fail to restore paired `ui/`. |
| Pre-Upgrade Backup | No control-plane backup exists before `apply_pending_release` or `stage_and_activate_release`. | Corrupt or incompatible schema/config mutations during upgrade have no lightweight control-plane snapshot to inspect or restore. |
| Post-Upgrade Watchdog | `lkg_rollback.rs::check_and_trigger_startup_disaster_recovery` requires 30 crashes in 300s (`DISASTER_CRASH_THRESHOLD = 30`, `DISASTER_CRASH_WINDOW_SECS = 300`) and defaults to dry-run unless `HUMANAGENT_AUTO_ROLLBACK_EXECUTE=1`. | A bad OTA upgrade that crash-loops on boot does not auto-rollback in production; there is no armed short-window (3 crashes in 90s) post-upgrade verification watchdog with healthy-boot disarm. |
| Release/Snapshot GC & API | `prune_historical_releases` runs during `stage_pending_release` and `apply_pending_release` (not on direct activation). `query_table.rs` exposes only `daemon.permissions`; `resource_op.rs` exposes `daemon.restart` and `daemon.apply_update_restart`. | Operators and UI lack `daemon.releases` / `daemon.snapshots` query views and `daemon.rollback` / `daemon.reverse_rollback` / `daemon.lkg_promote` control-plane ops. |

---

## 1. Decision 1 — Minimal Frozen Kernel + Unified External Plugin Layer

HumanAgent partitions into two strictly separated planes:

1. **Minimal Frozen Kernel (`humanagent-rs`)**: Owns durable persistence, identity, concurrency, deterministic policy adjudication (PDP), and plugin hosting. Changes infrequently and upgrades only via explicit human-confirmed Kernel OTA.
2. **Unified External Plugin Layer (`~/.humanagent/plugins/`)**: Hosts all rapidly evolving inference backends, peripheral gateways, tools, skills, prompts, WASM operators, and patrol schedulers. Evolves independently via RSI (TechMaster / authorized agents) through isolated rehearsal and hot-swap without restarting the Kernel.

### 1.1 Responsibility Boundary Matrix

| Plane | Crates / Modules | Exclusive Ownership | Upgrade Cadence & Authority |
| --- | --- | --- | --- |
| **Frozen Kernel** | `crates/ha-types`, `crates/ha-config`, `crates/ha-store`, `crates/ha-operators` (incl. frozen `subjects/*.rs`), `crates/ha-runtime` (WAL, Lease, Scheduler, Turn Loop, PDP, `plugin_host/`), `crates/ha-server` (HTTP/SSE, Daemon OTA/LKG) | Append-only WAL (`JsonlStore`), Single-Owner Lease & Epoch Fencing, Run-to-Yield scheduler, KV-cache prefix pinning, `appsdk_table_engine` PDP tables, `PluginHost` (registry, dual-version Sidecar supervisor, routing, graceful drain). | Low frequency; **always requires explicit human confirmation** (`PluginRiskTier::Kernel`). |
| **External Plugin Layer** | Phase 1: `crates/ha-plugins` (in-process trait adapters) + `PluginHost` dynamic foundation.<br>Phase 2: standalone Sidecar binaries (`ha-plugin-agy`, `ha-plugin-pi`, `ha-plugin-qqbot`, `ha-plugin-patrol`) + external `tool` sidecars + versioned `skill` / `prompt` / `wasm_operator` bundles. | Execution backends (`agy`, `pi`), edge gateways (`qqbot`), external executable `tool`s, declarative `skill`s and `prompt` overlays, sandboxed `wasm_operator`s, and `patrol_jobs`. | High frequency (RSI-driven); gated by deterministic `RehearsalReceipt` and `PLUGIN_PROMOTION_AUTHORITY_TABLE`. |

### 1.2 Coexistence During Migration

- `crates/ha-runtime/src/plugins.rs` (`RuntimePluginRegistry` and its four traits `ExecutionBackend`, `EdgeGatewayPlugin`, `HotOverridePlugin`, `PatrolPlugin`) remains intact in Phase 1 so existing built-in plugins continue working uninterrupted.
- `KernelRuntime` gains `pub plugin_host: Arc<PluginHost>` (`crates/ha-runtime/src/plugin_host/mod.rs`) as the single authoritative owner for dynamic plugins, dual-version Sidecars, project-scoped rehearsal routing, and legacy `overrides/` compatibility import.
- Frozen chips under `crates/ha-operators/src/subjects/*.rs` are **never modified**; all new pure tables and FSMs live in `crates/ha-operators/src/ota_op.rs` and `crates/ha-operators/src/fsm/plugin_lifecycle_fsm_op.rs`.

---

## 2. Decision 2 — Dual-Track Dynamic Loading & Canonical Wire Protocol

Dynamic plugins load via one of two execution tracks determined by `PluginTransport`:

| Track | `PluginTransport` | Target `PluginKind` | Isolation & Lifecycle Mechanism |
| --- | --- | --- | --- |
| **Track A: Out-of-Process Sidecar** | `SidecarUds` (preferred on Unix/macOS/Linux)<br>`SidecarStdio` (portable fallback / tests) | `ExecutionBackend` (`agy`, `pi`), `EdgeGateway` (`qqbot`), `Tool`, `Patrol` | Spawned child process managed by `SidecarHost`, keyed by `(plugin_id, version)`. Communicates via newline-delimited JSON-RPC 2.0 over Unix Domain Socket (`~/.humanagent/plugins/run/<plugin_id>-<version>.sock`) or child `stdin`/`stdout`. Supports simultaneous `vCurrent` + `vNext` processes, bounded RPC timeouts, in-flight counters for Graceful Drain, and RAII kill/reap on `Drop`. |
| **Track B: Immutable Versioned Bundle & Wasmtime Sandbox** | `DeclarativeBundle`<br>`WasmSandbox` | `Skill`, `Prompt`, `WasmOperator` | Immutable version directory under `~/.humanagent/plugins/<plugin_id>/versions/<ver>/`. Pure declarative assets (`SKILL.md`, prompt overlay `.md`) are hot-read by version pointer without spawning processes; pure policy/transform operators execute in a deterministic Wasmtime sandbox (Phase 2 runtime execution; manifest/registry/FSM support landed in Phase 1). |

### 2.1 Canonical Rust Types (`crates/ha-types/src/plugin.rs`)

All structs serialize with `#[serde(rename_all = "camelCase")]` and enums with `#[serde(rename_all = "snake_case")]`. No custom SHA-256 file hash fields are permitted (per `AGENTS.md`).

```rust
pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    ExecutionBackend,
    EdgeGateway,
    Tool,
    Skill,
    Prompt,
    WasmOperator,
    Patrol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRiskTier {
    Low,
    Medium,
    High,
    Kernel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTransport {
    SidecarUds,
    SidecarStdio,
    DeclarativeBundle,
    WasmSandbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginLifecycleStatus {
    #[default]
    Staged,
    Rehearsing,
    ReadyToPromote,
    Draining,
    Observing,
    Lkg,
    RolledBack,
    Quarantined,
}
```

#### `PluginManifest` (`plugin.manifest.json`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub plugin_id: String,
    pub version: String,
    pub kind: PluginKind,
    pub risk_tier: PluginRiskTier,
    pub transport: PluginTransport,
    pub entrypoint: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rehearsal_smoke_directive: Option<String>,
    /// Required for `EdgeGateway` / external-side-effect plugins (e.g. `"loopback_mock"` | `"dry_run_sink"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_channel_rehearsal_mode: Option<String>,
    #[serde(default = "default_drain_timeout_ms")]   // 15_000 ms
    pub drain_timeout_ms: u64,
    #[serde(default = "default_health_timeout_ms")]  // 5_000 ms
    pub health_timeout_ms: u64,
    #[serde(default = "default_protocol_version")]   // 1
    pub protocol_version: u32,
}
```

#### Structural Validation Contract (`validate_plugin_manifest`)

Zero-I/O pure validation in `crates/ha-operators/src/fsm/plugin_lifecycle_fsm_op.rs`:
1. `plugin_id`: non-empty, `<= 64` chars, lowercase ASCII `[a-z0-9._-]`, starts with `[a-z0-9]`, no `..` or path separators.
2. `version`: non-empty, `<= 64` chars, safe segment `[a-zA-Z0-9._+-]`, no `..` or path separators.
3. `protocol_version`: must equal `PLUGIN_PROTOCOL_VERSION` (`1`).
4. `entrypoint`: non-empty relative path inside version dir (or executable name for sidecar), never contains `..` or NUL.
5. `kind` ↔ `transport` compatibility (enforced by static table):
   - `ExecutionBackend | EdgeGateway | Tool | Patrol` → `SidecarUds | SidecarStdio`
   - `Skill | Prompt` → `DeclarativeBundle`
   - `WasmOperator` → `WasmSandbox`
6. `EdgeGateway` plugins **must** declare `risk_tier == PluginRiskTier::High` (cannot self-downgrade below kind floor) and a non-empty `external_channel_rehearsal_mode` (`"loopback_mock"` or `"dry_run_sink"`).
7. `drain_timeout_ms` in `100..=300_000`; `health_timeout_ms` in `100..=60_000`.
8. Integrity verification uses version/build-id + structural manifest validation + runtime `plugin.health` handshake (and Apple `codesign --verify` on macOS binaries) — **never** custom SHA-256 file manifests.

#### Registry & Routing State Types (`crates/ha-types/src/plugin.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RehearsalReceipt {
    pub receipt_id: String,
    pub plugin_id: String,
    pub version: String,
    pub rehearsal_project_id: String,
    pub rehearsal_task_id: String,
    pub deterministic_checks_passed: bool,
    pub e2e_task_passed: bool,
    pub crash_count: u32,
    pub error_count: u32,
    pub latency_p95_ms: u64,
    pub verified_at_ms: u64,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginEntryState {
    pub plugin_id: String,
    pub kind: PluginKind,
    pub risk_tier: PluginRiskTier,
    pub status: PluginLifecycleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lkg_version: Option<String>,
    #[serde(default)]
    pub staged_versions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draining_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_started_ms: Option<u64>,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_receipt: Option<RehearsalReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RehearsalProjectRoute {
    pub project_id: String,
    pub plugin_id: String,
    pub candidate_version: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistryState {
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginEntryState>,
    #[serde(default)]
    pub rehearsal_routes: BTreeMap<String, RehearsalProjectRoute>,
    #[serde(default)]
    pub updated_at_ms: u64,
}
```

### 2.2 Sidecar Newline-Delimited JSON-RPC 2.0 Wire Protocol

Framing: UTF-8 single-line JSON terminated by `\n` (NDJSON) over either:
- **UDS (`SidecarUds`)**: Kernel passes `--socket <path>` and env `HA_PLUGIN_SOCKET=<path>`, `HA_PLUGIN_ID`, `HA_PLUGIN_VERSION`, `HA_PLUGIN_DATA_DIR`, `HA_PLUGIN_REHEARSAL_MODE` (`"production"` | `"loopback_mock"` | `"dry_run_sink"`). Sidecar binds UDS (mode `0600`) and accepts Kernel client connection.
- **Stdio (`SidecarStdio`)**: Kernel writes requests to child `stdin`, reads responses/notifications from child `stdout`, and captures child `stderr` for diagnostics.

#### Wire Types (`crates/ha-types/src/plugin.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcRequest {
    pub jsonrpc: String, // "2.0"
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcResponse {
    pub jsonrpc: String, // "2.0"
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SidecarRpcError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarRpcNotification {
    pub jsonrpc: String, // "2.0"
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarHealthReply {
    pub ok: bool,
    pub plugin_id: String,
    pub version: String,
    pub protocol_version: u32,
    #[serde(default)]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}
```

#### Standard RPC Methods

| Category | Method | Direction | Purpose |
| --- | --- | --- | --- |
| Lifecycle (Required) | `plugin.health` | Kernel → Sidecar | Startup handshake and periodic liveness check; must return `SidecarHealthReply` within `health_timeout_ms` with matching `pluginId`, `version`, and `protocolVersion == 1`. |
| Lifecycle (Required) | `plugin.shutdown` | Kernel → Sidecar | Graceful stop after in-flight drain completes (`{ "reason": "drain_complete" \| "rollback" \| "daemon_exit" }`). Sidecar flushes and exits `0`; Kernel sends `SIGKILL` only after grace timeout. |
| Execution Backend | `backend.prepare_turn`, `backend.stream_step`, `backend.steer`, `backend.abort`, `backend.clear_session`, `backend.list_models`, `backend.fetch_usage`, `backend.probe_model` | Kernel → Sidecar | Maps 1:1 to `ExecutionBackend` contract; streaming deltas arrive via `SidecarRpcNotification` (`backend.stream_delta`, `backend.tool_event`). |
| Edge Gateway | `gateway.status`, `gateway.start`, `gateway.stop`, `gateway.send`, `gateway.pair_qr`, `gateway.pair_code`, `gateway.select_bot`, `gateway.remove_bot` | Kernel → Sidecar | Maps to `EdgeGatewayPlugin`; inbound events push via `SidecarRpcNotification` (`gateway.inbound`). In rehearsal mode (`loopback_mock` / `dry_run_sink`), outbound sends record into local rehearsal sink without calling external APIs. |
| External Tool | `tool.execute` | Kernel → Sidecar | `{ "toolName", "arguments", "taskId", "role", "workspaceCwd" }` → `{ "ok", "output", "error" }`. |
| Patrol | `patrol.trigger`, `patrol.probe_health`, `patrol.list`, `patrol.reconcile` | Kernel → Sidecar | Maps to `PatrolPlugin` contract. |

Standard JSON-RPC error codes: `-32600` Invalid Request, `-32601` Method Not Found, `-32602` Invalid Params, `-32001` Plugin Timeout, `-32002` Plugin Draining (rejects new work), `-32003` Rehearsal Isolation Violation.

---

## 3. Decision 3 — Isolated Rehearsal Architecture

No candidate plugin version (`vNext`) may touch production projects or production external channels before passing deterministic end-to-end rehearsal.

### 3.1 Dual-Version Side-by-Side Execution

`SidecarHost` (`crates/ha-runtime/src/plugin_host/sidecar.rs`) keys live sidecar instances by `(plugin_id: String, version: String)`:
- Production slot: `(plugin_id, vCurrent)` serves all normal projects.
- Candidate slot: `(plugin_id, vNext)` spawns concurrently alongside `vCurrent` with its own UDS/stdio pipes, isolated data/session directory, and independent in-flight atomic counter (`Arc<AtomicUsize>`).

### 3.2 Dedicated Rehearsal Sub-Agent Project

When rehearsal starts for `(plugin_id, ver)`:
1. Kernel binds a synthetic isolated project ID: `rehearsal:<plugin-id>:<ver>`.
2. Workspace isolation: ephemeral Git worktree created under `/Volumes/extension/playground/humanagent/rehearsal-<plugin-id>-<ver>` (never mutating user repositories or main worktree; cleaned up on rehearsal completion via RAII).
3. Session & state isolation: plugin session files and temp artifacts live exclusively under `~/.humanagent/plugins/rehearsals/<plugin-id>/<ver>/sessions/`.
4. External-side-effect isolation: `EdgeGateway` plugins (`qqbot`) and any plugin declaring external network side effects are launched with `HA_PLUGIN_REHEARSAL_MODE=loopback_mock` (or `dry_run_sink`), verifying protocol encode/decode, inbound routing, and outbound receipt emission against a local loopback harness without contacting Tencent QQ servers or messaging real users.

### 3.3 Project-Scoped Routing Table (`PLUGIN_ROUTING_DECISION_TABLE`)

`crates/ha-runtime/src/plugin_host/routing.rs` stores `RehearsalProjectRoute` mappings (`project_id -> (plugin_id, candidate_version)`) and resolves every plugin call strictly via `@table:decisions` `PLUGIN_ROUTING_DECISION_TABLE` in `crates/ha-operators/src/fsm/plugin_lifecycle_fsm_op.rs`:

| `has_rehearsal_route` | `candidate_healthy` | `active_healthy` | `PluginRouteTarget` |
| --- | --- | --- | --- |
| `true` | `true` | `*` | `RehearsalCandidate` (`vNext`) |
| `true` | `false` | `*` | `FailClosedUnavailable` (never silently fall back to `vCurrent` inside a rehearsal project!) |
| `false` | `*` | `true` | `ActiveSlot` (`vCurrent`) |
| `false` | `*` | `false` | `FailClosedUnavailable` |

Production projects (`has_rehearsal_route = false`) are strictly isolated from `vNext` until promotion. Rehearsal projects (`has_rehearsal_route = true`) fail closed if `vNext` crashes or fails health checks, guaranteeing no false-positive rehearsal pass from silent fallback.

### 3.4 Version-Bound `RehearsalReceipt`

Upon completion of the deterministic rehearsal suite, Kernel writes an immutable receipt to `~/.humanagent/plugins/rehearsals/<receipt_id>.json` and attaches it to `PluginEntryState::last_receipt`.

A receipt is valid for promoting `(plugin_id, candidate_version)` **if and only if**:
- `receipt.plugin_id == plugin_id`
- `receipt.version == candidate_version`
- `receipt.rehearsal_project_id == format!("rehearsal:{plugin_id}:{candidate_version}")`
- `receipt.deterministic_checks_passed == true`
- `receipt.e2e_task_passed == true`
- `receipt.crash_count == 0`
- `receipt.error_count == 0`

---

## 4. Decision 4 — Deterministic Rehearsal Gate, Risk-Tiered Promotion Authority & Graceful Drain

### 4.1 Zero Model Self-Grading

Promotion eligibility is computed purely by deterministic Kernel checks and `appsdk_table_engine` decision tables. An agent's self-reported text claim ("looks good") is never accepted as verification evidence.

### 4.2 Default Risk Tier Table (`default_risk_tier_for_kind`)

| `PluginKind` | Default Minimum `PluginRiskTier` | Promotion Authority (after valid `RehearsalReceipt`) |
| --- | --- | --- |
| `Skill`, `Prompt`, `WasmOperator` | `Low` | Auto-promote into `Observing` window |
| `Tool`, `Patrol`, `ExecutionBackend` | `Medium` | Auto-promote into `Observing` window |
| `EdgeGateway` (`qqbot`), privileged external channels | `High` | **Requires explicit human confirmation** |
| Kernel binary (`humanagent-rs`) OTA | `Kernel` | **Requires explicit human confirmation** (Staged Drain OTA) |

A manifest may raise its `risk_tier` above the kind default (e.g., a privileged `Tool` declaring `High`), but `validate_plugin_manifest` rejects any manifest attempting to lower `risk_tier` below its kind floor.

### 4.3 `@table:decisions` `PLUGIN_PROMOTION_AUTHORITY_TABLE`

Evaluated over `[receipt_valid, is_high_risk_or_kernel, human_confirmed]` via `appsdk_table_engine` (`FlagRow` / `FlagRowPolicy`):

| `receipt_valid` | `is_high_risk_or_kernel` | `human_confirmed` | `PluginPromotionDecision` |
| --- | --- | --- | --- |
| `false` | `*` | `*` | `RejectMissingRehearsal` (Fail-Closed) |
| `true` | `false` | `*` | `AutoPromote` |
| `true` | `true` | `false` | `RequiresHumanApproval` |
| `true` | `true` | `true` | `AutoPromote` |

### 4.4 `@table:decisions` `PLUGIN_OBSERVATION_VERDICT_TABLE`

After Graceful Drain completes, `vNext` enters `Observing` (default observation window: `300_000 ms` / 5 min for runtime plugins; circuit breaker threshold: `3` consecutive failures). Evaluated over `[circuit_tripped, window_elapsed, has_errors]`:

| `circuit_tripped` | `window_elapsed` | `has_errors` | `PluginObservationVerdict` |
| --- | --- | --- | --- |
| `true` | `*` | `*` | `AutoRollbackToLkg` |
| `false` | `true` | `false` | `PromoteToLkg` |
| `false` | `true` | `true` | `AutoRollbackToLkg` |
| `false` | `false` | `*` | `ContinueObserving` |

### 4.5 Graceful Drain Hot-Swap Protocol

```mermaid
sequenceDiagram
    participant K as Kernel PluginHost
    participant V1 as Sidecar vCurrent (LKG)
    participant V2 as Sidecar vNext (Candidate)
    participant P as Production Task

    Note over K,V2: vNext passed rehearsal (RehearsalReceipt bound)
    K->>K: Transition ReadyToPromote -> Draining
    K->>K: Swap active_version = vNext, draining_version = vCurrent
    P->>K: New RPC request
    K->>V2: Route new calls immediately to vNext
    Note over K,V1: Existing in-flight RPCs continue on vCurrent
    V1-->>K: In-flight RPCs finish (inflight AtomicUsize -> 0)
    K->>K: Notify wakes drain_and_stop(vCurrent, drain_timeout_ms)
    K->>V1: plugin.shutdown { reason: "drain_complete" }
    V1-->>K: Exit 0 (version bundle retained on disk as instant LKG)
    K->>K: Transition Draining -> Observing (start watchdog)
    alt Observation healthy & window elapsed
        K->>K: ConfirmLkg -> Lkg (vNext becomes new LKG)
    else Circuit breaker tripped or fatal error
        K->>V1: Respawn retained LKG vCurrent
        K->>K: Rollback -> RolledBack / Lkg restored
        K->>V2: drain_and_stop(vNext)
    end
```

Key drain invariants:
- `SidecarInstance` tracks active requests via `in_flight: Arc<AtomicUsize>` with an RAII guard that decrements and calls `drain_notify.notify_waiters()` on both normal return and error/cancellation.
- `drain_and_stop(plugin_id, version, timeout)` marks the slot draining (rejecting new dispatches with `-32002`), waits for `in_flight == 0` up to `timeout`, sends `plugin.shutdown`, waits briefly for clean exit, and force-kills only on timeout.
- `vCurrent`'s directory under `~/.humanagent/plugins/<plugin_id>/versions/<vCurrent>/` is **never deleted** on promotion; rollback re-spawns it immediately from disk.

---

## 5. Decision 5 — Audited Upgrade & Backup Hardening

All six audited upgrade/backup defects on `origin/main` are resolved in Phase 1 Track A (`crates/ha-operators/src/ota_op.rs`, `crates/ha-server/src/daemon/{ota_upgrade,lkg_rollback,service_install,mod}.rs`, `crates/ha-server/src/main.rs`, `crates/ha-server/src/routes/{query_table,resource_op}.rs`, and `crates/ha-config/src/{op_contract_table,route_permission_table}.rs`).

### 5.1 Paired Release & LKG Layout (`binary + ui/ + plugins-lock.json`)

Extend `LkgBackupEntry` (in `crates/ha-operators/src/ota_op.rs`) and `DaemonReleaseEntry` (in `crates/ha-server/src/daemon/ota_upgrade.rs`) with backward-compatible optional fields:

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub ui_dir: Option<String>,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub plugins_lock_path: Option<String>,
#[serde(default, skip_serializing_if = "Option::is_none")]
pub state_snapshot_dir: Option<String>,
```

Directory structure under `~/.humanagent/releases/`:
- `releases/<release_id>/humanagent-rs` — executable binary
- `releases/<release_id>/ui/` — paired validated UI bundle archived from `pending.ui_dir` or active `ui_root`
- `releases/<release_id>/plugins-lock.json` — snapshot of active/LKG plugin versions from `~/.humanagent/plugins/state.json` (when present)
- `releases/lkg/<release_id>/{humanagent-rs, ui/, plugins-lock.json}` — pinned LKG set (strictly latest `LKG_MAX_BACKUPS = 2`)
- `releases/state-snapshots/<release_id>/{manifest.json, ...}` — pre-upgrade control-plane snapshots (bounded by `STATE_SNAPSHOT_MAX_KEEP = 5`)
- `releases/upgrade-pending-verify.json` — armed post-upgrade boot watchdog state

### 5.2 Pre-Upgrade Lightweight Control-Plane Snapshot (WAL Untouched)

Pure static file list in `crates/ha-operators/src/ota_op.rs`:

```rust
pub const CONTROL_PLANE_SNAPSHOT_FILES: &[&str] = &[
    "config.toml",
    "workspaces.json",
    "node.json",
    "plugins/state.json",
    "overrides/state.json",
    "evolution/tech_master/state.json",
    "bugs.jsonl",
    "tickets.jsonl",
];
```

Before `apply_pending_release` and `stage_and_activate_release`:
1. Atomically copy every existing file from `CONTROL_PLANE_SNAPSHOT_FILES` into `releases/state-snapshots/<release_id>/` preserving relative subpaths.
2. Atomically write `releases/state-snapshots/<release_id>/manifest.json` (`releaseId`, `createdAt`, `copiedFiles`, `skippedMissingFiles`).
3. Prune oldest snapshot directories beyond `STATE_SNAPSHOT_MAX_KEEP = 5`.
4. **Hard Invariant**: NEVER copy, truncate, move, or rewind `~/.humanagent/tasks/` Append-Only WAL journals or cold `.pack.jsonl` archives.

### 5.3 macOS Rollback & Reverse-Rollback Fix

`rollback_to_lkg_release`, `rollback_daemon_release`, and `reverse_rollback_release` in `crates/ha-server/src/daemon/lkg_rollback.rs`:
1. Accept `ui_root: Option<&Path>` (or paired helper) and when the target release or LKG entry has a valid `ui_dir`, atomically restore it into `ui_root` via `sync_ui_root_from_dir(ui_root, src_ui)`.
2. On macOS (`cfg!(target_os = "macos")`, with an injectable callback or explicit test env opt-out only for hermetic unit tests): invoke `ensure_macos_app_bundle(&target_binary)` and `sync_macos_plist_tuning_on_disk()` **before** returning/restarting so `~/Applications/HumanAgent.app/Contents/MacOS/humanagent-rs` is updated and Apple-codesigned (`codesign --verify --strict --deep`) with the rolled-back binary.

### 5.4 Armed Post-Upgrade Short-Window Auto-Rollback Watchdog

Extend `OTA_POLICY_TABLE` (`crates/ha-operators/src/ota_op.rs`):
- `POST_UPGRADE_WATCHDOG_WINDOW_SECS: u64 = 90`
- `POST_UPGRADE_WATCHDOG_CRASH_THRESHOLD: usize = 3`
- `STATE_SNAPSHOT_MAX_KEEP: usize = 5`

Pure table-driven decision function `evaluate_post_upgrade_watchdog(...)` (`@table:decisions` `POST_UPGRADE_WATCHDOG_TABLE` over `[is_armed, within_window, crash_threshold_reached]`):
- `[false, *, *]` → `Disarmed`
- `[true, true, true]` → `TriggerRealRollback`
- `[true, true, false]` → `RecordBootAttempt`
- `[true, false, *]` → `WindowExpiredDisarm`

Runtime flow:
1. **Arm**: `apply_pending_release` atomically writes `releases/upgrade-pending-verify.json` (`releaseId`, `armedAtEpoch`, `previousReleaseId`, `crashTimestamps: []`).
2. **Boot Evaluation**: Early in `run_serve` (`crates/ha-server/src/main.rs`), after acquiring `runtime.lock`, call `check_and_trigger_post_upgrade_watchdog(&cfg.data_root, &ui_root)`.
   - Appends current epoch to `crash_timestamps`, retains timestamps within `90s`, evaluates `evaluate_post_upgrade_watchdog`.
   - On `TriggerRealRollback` (`>= 3` boots in `90s` without disarming): executes **real** (non-dry-run) rollback to verified LKG (or `previous`), restoring paired binary + `ui/` + macOS `HumanAgent.app` codesign, removes `upgrade-pending-verify.json`, appends audit line to `releases/disaster-recovery.log`, releases `runtime.lock`, and triggers daemon restart.
3. **Healthy Boot Disarm**: Immediately after `TcpListener::bind(&bind_addr)` succeeds and `KernelRuntime` + router initialization finishes in `run_serve`, call `confirm_post_upgrade_boot_healthy(&cfg.data_root)` to remove `releases/upgrade-pending-verify.json`.
4. Existing long-window `check_and_trigger_startup_disaster_recovery` (30 starts in 300s) remains as the secondary catastrophe guard.

### 5.5 Release & Snapshot GC + Governance API Exposure

- Call `prune_historical_releases(data_root, DEFAULT_KEEP_RECENT_RELEASES)` on both `stage_pending_release` and `stage_and_activate_release_inner`, protecting `current`, `previous`, all `lkg_backups`, `rollback_state.from_release_id`, and `pending_release`.
- Call `prune_state_snapshots(data_root, STATE_SNAPSHOT_MAX_KEEP)` whenever creating a control-plane snapshot.
- Register in `crates/ha-server/src/routes/query_table.rs` (`readonly_query`, already covered by `ROUTE_PERMISSION_MATRIX_TABLE` row `("human", "http_query", "daemon.*")`):
  - `daemon.releases` → returns `list_daemon_releases` enriched with per-release `uiDir`, `pluginsLockPath`, `stateSnapshotDir`, `lkgBackups`, `stateSnapshots`, and `upgradeVerifyPending`.
  - `daemon.snapshots` → lists `releases/state-snapshots/` manifests.
- Register in `crates/ha-server/src/routes/resource_op.rs` AND `crates/ha-config/src/op_contract_table.rs::HTTP_UI_OP_CONTRACT_TABLE` (`human_ui_only`, covered by `("human", "http_api", "daemon.*")`):
  - `daemon.rollback` (optional `targetReleaseId`, `reason`)
  - `daemon.reverse_rollback`
  - `daemon.lkg_promote`

---

## 6. Decision 6 — Single SSOT `~/.humanagent/plugins/` Registry & Unified `PLUGIN_LIFECYCLE_FSM`

### 6.1 Authoritative Directory Layout (`~/.humanagent/plugins/`)

```text
~/.humanagent/plugins/
├── state.json                                  # Atomic PluginRegistryState (SSOT)
├── run/
│   └── <plugin_id>-<version>.sock              # Ephemeral UDS sockets (mode 0600, cleaned on stop)
├── rehearsals/
│   ├── <receipt_id>.json                       # Immutable version-bound RehearsalReceipt
│   └── <plugin_id>/<version>/sessions/         # Isolated rehearsal plugin sessions
└── <plugin_id>/
    └── versions/
        └── <version>/
            ├── plugin.manifest.json            # Canonical PluginManifest
            ├── <entrypoint>                    # Binary / script / SKILL.md / prompt.md / module.wasm
            └── ...                             # Bundled assets / deterministic smoke tests
```

Sole authoritative writer: `crates/ha-runtime/src/plugin_host/registry.rs`, committing `state.json` via `ha_types::atomic_fs::atomic_write_str`.

### 6.2 Unified `PLUGIN_LIFECYCLE_FSM` (`crates/ha-operators/src/fsm/plugin_lifecycle_fsm_op.rs`)

```mermaid
stateDiagram-v2
    [*] --> Staged
    Staged --> Rehearsing: BeginRehearsal
    Staged --> Quarantined: Quarantine

    Rehearsing --> ReadyToPromote: RehearsalPassed
    Rehearsing --> Staged: RehearsalFailed
    Rehearsing --> Quarantined: Quarantine

    ReadyToPromote --> Draining: Promote
    ReadyToPromote --> Rehearsing: BeginRehearsal
    ReadyToPromote --> Quarantined: Quarantine

    Draining --> Observing: DrainCompleted
    Draining --> RolledBack: Rollback
    Draining --> Quarantined: Quarantine

    Observing --> Lkg: ConfirmLkg
    Observing --> RolledBack: TripCircuit
    Observing --> RolledBack: Rollback
    Observing --> Quarantined: Quarantine

    Lkg --> Rehearsing: BeginRehearsal
    Lkg --> RolledBack: Rollback
    Lkg --> Quarantined: Quarantine

    RolledBack --> Rehearsing: BeginRehearsal
    RolledBack --> Quarantined: Quarantine

    Quarantined --> Staged: BeginRehearsal
```

#### `@table:transitions` `PLUGIN_LIFECYCLE_TRANSITIONS`

`PluginLifecycleOp`: `BeginRehearsal`, `RehearsalPassed`, `RehearsalFailed`, `Promote`, `DrainCompleted`, `ConfirmLkg`, `Rollback`, `TripCircuit`, `Quarantine`.

| `from` | `op` | `to` |
| --- | --- | --- |
| `Staged` | `BeginRehearsal` | `Rehearsing` |
| `Staged` | `Quarantine` | `Quarantined` |
| `Rehearsing` | `RehearsalPassed` | `ReadyToPromote` |
| `Rehearsing` | `RehearsalFailed` | `Staged` |
| `Rehearsing` | `Quarantine` | `Quarantined` |
| `ReadyToPromote` | `Promote` | `Draining` |
| `ReadyToPromote` | `BeginRehearsal` | `Rehearsing` |
| `ReadyToPromote` | `Quarantine` | `Quarantined` |
| `Draining` | `DrainCompleted` | `Observing` |
| `Draining` | `Rollback` | `RolledBack` |
| `Draining` | `Quarantine` | `Quarantined` |
| `Observing` | `ConfirmLkg` | `Lkg` |
| `Observing` | `TripCircuit` | `RolledBack` |
| `Observing` | `Rollback` | `RolledBack` |
| `Observing` | `Quarantine` | `Quarantined` |
| `Lkg` | `BeginRehearsal` | `Rehearsing` |
| `Lkg` | `Rollback` | `RolledBack` |
| `Lkg` | `Quarantine` | `Quarantined` |
| `RolledBack` | `BeginRehearsal` | `Rehearsing` |
| `RolledBack` | `Quarantine` | `Quarantined` |
| `Quarantined` | `BeginRehearsal` | `Staged` |

All undeclared `(from, op)` pairs fail closed via `table_evaluate_transition` / `appsdk_table_engine` with zero side effects.

### 6.3 Legacy `hot_override` Compatibility Import & Unification

- **Phase 1 (`crates/ha-runtime/src/plugin_host/compat_import.rs`)**: One-time idempotent read-only import of `~/.humanagent/overrides/state.json` entries (`skill`, `prompt`, `tool`) into `~/.humanagent/plugins/state.json` using deterministic plugin IDs (`override.<kind>.<id>`), mapping `HotOverrideKind::{Skill, Prompt, Tool}` → `PluginKind::{Skill, Prompt, Tool}`, `HotOverrideStatus::Active` → `PluginLifecycleStatus::Lkg`, `Verifying` → `Observing`, `CircuitBroken | RolledBack` → `RolledBack`, `Disabled` → `Staged`. Legacy `~/.humanagent/overrides/` files are **never deleted or mutated** by the importer.
- **Phase 2**: Redirect `tech_master.override_*` tools to `PluginHost` under the hood and retire the parallel `hot_override` persistence path once parity is verified.

### 6.4 `plugin.*` Tool & Governance Surface (TechMaster / Authorized RSI Agents)

Exposed via `OPERATION_CONTRACT_TABLE` (`ToolGroupId::Evolution`, roles: `TECH_MASTER | SUB_TECH_MASTER | CEO` with `ROUTE_PERMISSION_MATRIX_TABLE` rows for `("any", "kernel_tool", "plugin.*")`, `("human", "http_query", "plugin.*")`, `("human", "http_api", "plugin.*")`):

| Operation | Channel | Access | Purpose |
| --- | --- | --- | --- |
| `plugin.list` / `plugin.inspect` | `kernel_tool`, `http_query` | Readonly | Inspect `PluginRegistryState`, active/LKG/staged versions, live sidecar health, active rehearsal routes, and latest `RehearsalReceipt`. |
| `plugin.stage` | `kernel_tool`, `http_api` | TechMaster / Human | Validate `PluginManifest`, copy bundle into `~/.humanagent/plugins/<id>/versions/<ver>/`, register as `Staged`. |
| `plugin.rehearse` | `kernel_tool`, `http_api` | TechMaster / Human | Transition to `Rehearsing`, spawn `vNext` sidecar (if Sidecar transport), bind `rehearsal:<id>:<ver>`, execute deterministic checks & smoke task, record `RehearsalReceipt`, transition to `ReadyToPromote` or `Staged`. |
| `plugin.promote` | `kernel_tool`, `http_api` | TechMaster (Low/Med) / Human (High/Kernel) | Evaluate `PLUGIN_PROMOTION_AUTHORITY_TABLE`; on `AutoPromote`, transition `ReadyToPromote -> Draining -> Observing` via Graceful Drain. |
| `plugin.rollback` | `kernel_tool`, `http_api` | TechMaster / Human | Instant rollback to `lkg_version`, respawn LKG sidecar, drain failed version. |
| `plugin.quarantine` | `kernel_tool`, `http_api` | TechMaster / Human | Isolate poison-pill plugin version (`Quarantined`) and stop its sidecar. |

---

## 7. Decision 7 — Two-Phase Delivery Plan & Verification Gates

### 7.1 Phase 1: Foundation & Hardening (Current Sprint)

| Track | Branch / Worktree | Exclusive Owned Files | Deliverables |
| --- | --- | --- | --- |
| **Milestone 0 (`@architect`)** | `feat/rsi-arch-spec-20261226` | `docs/architecture/rsi-plugin-and-upgrade-backup.md` | Canonical spec locking all 7 decisions, types, tables, and JSON-RPC schema. |
| **Track A (`@upgrade-hardener`)** | `feat/rsi-upgrade-backup-20261226` | `crates/ha-operators/src/ota_op.rs`, `crates/ha-server/src/daemon/{ota_upgrade,lkg_rollback,service_install,mod}.rs`, `crates/ha-server/src/main.rs`, `crates/ha-server/src/routes/{query_table,resource_op}.rs`, `crates/ha-config/src/{op_contract_table,route_permission_table}.rs` | Paired binary+UI+`plugins-lock.json` releases/LKG; macOS `HumanAgent.app` re-bundle & codesign on rollback/reverse-rollback; pre-upgrade control-plane snapshot (WAL untouched); armed 3-in-90s real auto-rollback watchdog + healthy boot disarm; release & snapshot GC; `daemon.{releases,snapshots,rollback,reverse_rollback,lkg_promote}` APIs. |
| **Track B1 (`@plugin-core`)** | `feat/rsi-plugin-core-20261226` | `crates/ha-types/src/{plugin.rs,lib.rs}`, `crates/ha-operators/src/fsm/{plugin_lifecycle_fsm_op.rs,mod.rs}`, `crates/ha-runtime/src/plugin_host/{mod,registry,sidecar,routing,compat_import}.rs`, `crates/ha-runtime/src/lib.rs` | Unified plugin ontology, `PLUGIN_LIFECYCLE_TRANSITIONS` + 3 PDP decision tables, `PluginHost` registry, dual-version UDS/stdio JSON-RPC `SidecarHost` with Graceful Drain & RAII Drop, project-scoped routing, idempotent `overrides/` compatibility import, and live mock sidecar E2E tests. |
| **Integration (`@verifier`)** | `feat/rsi-phase1-integration-20261226` | Merge glue (`Cargo.toml`, `lib.rs`, `mod.rs`) | Clean merge of all 3 Phase 1 branches, full architectural + empirical verification gates. |

### 7.2 Phase 2: Sidecar Extraction, Full Rehearsal E2E & Partial Plugin OTA

1. **Sidecar Extraction**: Extract `crates/ha-plugins/src/{agy_backend,pi_backend,qqbot,patrol_jobs}` into standalone Sidecar binaries (`ha-plugin-agy`, `ha-plugin-pi`, `ha-plugin-qqbot`, `ha-plugin-patrol`) communicating over `SidecarUds` JSON-RPC 2.0 while keeping `ha-runtime/src/plugins.rs` traits as thin Sidecar RPC proxies.
2. **Wasmtime Sandbox Track**: Wire `WasmSandbox` execution for `PluginKind::WasmOperator` with deterministic fuel/memory limits.
3. **`hot_override` Convergence**: Route `tech_master.override_*` operations directly into `PluginHost` and retire duplicate `overrides/` write paths after migration parity is proven.
4. **Rehearsal Sub-Agent Project E2E**: Wire `plugin.*` tools into `OPERATION_CONTRACT_TABLE` and automate TechMaster's full loop (`stage` → ephemeral worktree `rehearsal:<id>:<ver>` → deterministic E2E receipt → `promote` → `Observing` → `Lkg` / auto-rollback).
5. **Partial Plugin OTA**: Extend `scripts/stage-ota-release.sh --plugin <id>` to build, stage, rehearse, and hot-swap a single plugin bundle without touching or restarting `humanagent-rs`.

### 7.3 Mandatory Verification Gates

Every Phase 1 and Phase 2 integration branch must pass all gates before merge to `main`:

1. `python3 scripts/tools/table_tool.py check-standard --root . --strict`
2. `python3 scripts/tools/table_tool.py audit --root . --live --check-code --strict`
3. `node scripts/chip-freeze-gate.mjs` (zero edits to frozen `crates/ha-operators/src/subjects/*.rs`)
4. `appsdk verify .`
5. `cargo test --workspace` (including real subprocess mock sidecar dual-version + graceful drain tests and paired UI/macOS rollback/3-in-90s watchdog tests)
6. `cargo build --bin humanagent-rs && bash .agents/skills/verify-humanagent/scripts/verify-humanagent.sh self-proof --bin <built-bin>`
