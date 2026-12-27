# Network Node Management Architecture (SSOT)

Status: Consensus Locked (4-Round `/grill-me`, 2026-12-27)
Scope: Control-plane roles, unified node registry, node taxonomy, multi-storage pool & default routing, 4-tier agent execution model, DevGroup virtual collaboration pools, and UI v2 Node Control Center.

## 1. Control-Plane Authority & Roles

- Single `ActiveCeo` per account: Only one node per account may hold `ActiveCeo` at any time. All other nodes are named `NodeMaster` (replacing the legacy `LocalPresident` term).
- Admin-Designated Authority (Zero Auto-Election):
  - New nodes join as `NodeMaster` by default and can operate autonomously.
  - The account administrator explicitly designates which node is `ActiveCeo` (single-machine bootstrap or UI `设为 Active CEO` action), monotonically incrementing `lease_epoch`.
  - Automatic lease-timeout self-election is permanently disabled (`LeaseTimeoutCheck` never promotes `NodeMaster` -> `ActiveCeo`).
  - Epoch fencing remains active: if an older `ActiveCeo` observes a heartbeat with `remote_epoch > current_epoch`, it immediately demotes to `NodeMaster`.
- Offline `NodeMaster` Autonomy & Write Gate:
  - When no `ActiveCeo` is online (or none is designated yet), a `NodeMaster` executes local projects, sessions, and tasks using its cached node directory and cached default storage routing.
  - Outbound cross-node reports are queued in `pending_outbox` for idempotent replay when `ActiveCeo` returns.
  - Global account-registry mutations (node overrides, manual Tier 0 registration, archiving, global/project default storage changes, DevGroup topology edits) are Fail-Closed on a `NodeMaster` whenever `ActiveCeo` is designated on another node.
- Rolling OTA Wire Compatibility:
  - Canonical wire values are `active_ceo` and `node_master`.
  - `serde(alias = "local_president")` and table alias entries remain accepted during rolling upgrades.

## 2. Unified Node Registry & Taxonomy

- Single Source of Truth: `ActiveCeo` (`cluster-state.json` + `ha.infra.sync.v1`) is the sole authoritative account-wide node registry, replicated read-only to `NodeMaster` peers.
- Dual Discovery Sources:
  1. Daemon nodes (`Tier 1..3`) self-report `NodeCapabilityManifest` on login and heartbeat (also mirrored into ZTerm app metadata).
  2. Non-daemon nodes (`Tier 0`: OpenWrt routers, NAS appliances, SSH-only VPS) are merged from ZTerm directory discovery plus explicit manual registration in the UI.
- Low-Frequency Probing: `ActiveCeo` (or a designated LAN observer `FullAgent`) probes Tier 0 nodes every 60s to refresh online status, latency, and storage capacity without mutating admin overrides.
- Layered Merge (`Detected` + `AdminOverride`):
  - `Detected` owns live telemetry: online state, metrics, latency, probed services, free storage capacity.
  - `AdminOverride` owns persistent intent: `node_type`, display note, pinned services, storage priority, DevGroup membership, archived flag.
  - Reconnecting nodes never overwrite admin overrides; offline nodes remain visible until explicitly archived.
- Node Taxonomy:
  - Single mutually-exclusive `NodeType`: `Storage` | `Router` | `Vps` | `Host` | `DevHost` | `Mobile`.
  - Attached `platform`: `macos` | `linux` | `windows` | `android` | `ios` | `harmony` | `openwrt` | `nas` | `unknown`.
  - Multi-valued `services`: `smb` | `sftp` | `webdav` | `s3` | `file_hub` | `ssh` | `zterm_exec` | `docker` | `gpu` | `browser` | `dev_workspace`.

## 3. Multi-Storage Pool & Default Routing

- Capability Contract (`StorageServiceSpec`): non-sensitive protocol endpoint, root path, mount hint, total/free capacity, read-write capability, priority integer.
- Credential Isolation: zero plaintext secrets enter `cluster-state.json` or `ha.infra.sync.v1`. Credentials live solely in `MachineVault` (`~/.humanagent/security/machine-vault.json`) with `credentialKind: "storage"`.
- 3-Level Default Storage Resolution:
  1. `Project Override` (explicit node binding for a project)
  2. `Global Default` (explicit account-wide default node)
  3. `Auto-Select` (only when neither override nor global default is configured: lowest priority integer online storage node, tie-broken by `node_id`).
- Fail-Closed Policy: If a configured Project Override or Global Default is offline or no longer storage-capable, resolution returns `ConfiguredDefaultOffline` instead of silently failing over to another node.
- Uniform Logical Operations & Transport Selector:
  - Operations: `storage.resolve_default`, `storage.list`, `storage.stat`, `storage.get`, `storage.put`.
  - Table-driven transport selector prefers `LocalMount` -> direct `Sftp`/`Webdav`/`S3`/`Smb` -> `ZtermFileHub`, returning `mount_hint` whenever POSIX path access is needed.

## 4. 4-Tier Agent Execution Model (Phase 2)

- `Tier 0: RemoteExecOnly` — no local agent; controlled via ZTerm / SSH / API (OpenWrt, NAS, constrained VPS).
- `Tier 1: ThinAgent` — same-binary `humanagent-rs --mode thin-agent` (heartbeat, bounded tools, storage/port bridge; zero local heavy LLM orchestration). Mobile clients (`clients/{android,ios,harmony}`) join as `Tier 1`.
- `Tier 2: FullAgent` — full `humanagent-rs` `NodeMaster` with local workspaces and contexts.
- `Tier 3: DevClusterMember` — `FullAgent` participating in one or more `DevGroup` pools.
- Platform-tier eligibility PDP table caps allowed tiers per platform (e.g., `openwrt`: 0..1, `android`/`ios`/`harmony`: 1, desktop/server hosts: 0..3).
- Safety Gates: Deploying to Tier 0 requires explicit confirmation. Demoting Tier 2/3 requires Lease-Safe Drain (wait for or hand off in-flight `Task` leases; never kill running tasks).

## 5. DevGroup Virtual Pools & Cross-Group Collaboration (Phase 3)

- `DevGroup` is a virtual capability and routing pool overlaid on nodes and projects. One node may belong to multiple groups; each group declares responsibilities, capability tags, and a coordinator.
- Peer groups perceive each other's roles, online members, toolchains, and load through the cluster directory.
- Cross-Group Execution Contract:
  - One initiator (`ActiveCeo` or lead group coordinator) holds the root `Task` Single-Owner Lease and opens a shared `SwarmBoard` pinning interface contracts and milestones.
  - Collaborating groups receive cross-machine `Ticket`s and return `DeliveryOutcome` + `ReviewReceipt`.
  - The root `Task` may close only after all required groups pass acceptance.

## 6. UI v2 Node Control Center & Phased Delivery

3-area CQRS pure-projection control center inside the `nodes` center panel:
1. Account Control Banner (`Active CEO` status, explicit designate control, `Active CEO` / `Node Master` badges) + subview switcher (`节点总览` / `存储池与默认路由` / `开发组拓扑`).
2. Overview Subview: `NodeType` / `Platform` / `AgentTier` filter pills, grouped node inventory with capability badges and default-storage star, inline Tier 0 manual registration form, and Node Inspector panel (Detected vs Override details, designate CEO, edit override, set default storage, probe now, archive).
3. Storage Pool & DevGroup Subviews: storage pool health/capacity/Fail-Closed banner + Global Default & Project Override bindings; DevGroup topology & Phase 3 eligible `DevHost` inventory.

### Vertical Slices
- Phase 1 (this branch): `ActiveCeo` / `NodeMaster` migration + auto-election disabled + unified registry (`Detected` + `AdminOverride`) + 60s Tier 0 probe + `StorageServiceSpec` / 3-level default routing / `MachineVault` `storage` kind / logical storage ops + server APIs + UI v2 Node Control Center (Overview / Inspector / Storage Pool / DevGroup placeholder).
- Phase 2: `humanagent-rs --mode thin-agent`, platform-tier eligibility PDP table, Lease-Safe Drain deploy/tier transitions, UI tier dispatch controls.
- Phase 3: `DevGroup` directory, cross-group `Ticket`/`SwarmBoard`/`ReviewReceipt` fan-out, UI topology & group dispatch.

## 7. Single-Owner Crate Map

| Responsibility | Single Owner |
| --- | --- |
| Cluster lease FSM & cross-machine ticket FSM | `crates/ha-operators/src/fsm/cluster_lease_fsm_op.rs` |
| Cluster wire types, epoch fencing & envelopes | `crates/ha-operators/src/cluster_op.rs` |
| Node role wire aliases & lease tick policy table | `crates/ha-operators/src/runtime_policy_tables.rs` |
| Node registry ontology, layered merge & write gate | `crates/ha-operators/src/node_registry_op.rs` |
| Storage pool resolution & transport selector | `crates/ha-operators/src/storage_pool_op.rs` |
| Credential vault (`storage` secret isolation) | `crates/ha-operators/src/vault_op.rs` |
| Cluster runtime sync, probes & local storage I/O | `crates/ha-runtime/src/cluster/`, `crates/ha-runtime/src/storage.rs` |
| HTTP ops, route permissions & enriched `/api/nodes` | `crates/ha-config/`, `crates/ha-server/` |
| UI v2 pure projection & thin event delegation | `crates/ha-ui/`, `docs/ui/v2/index.html` |
