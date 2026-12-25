# HumanAgent Android Dual-Mode Mobile Architecture

Status: Accepted Baseline (2026-12-25)  
Scope: `clients/android`, `crates/ha-runtime`, `crates/ha-operators`, `crates/ha-config`, `crates/ha-server`, `crates/ha-ui`  
License Constraint: Clean-room MIT implementation. Do not copy source code from GPLv3 repositories (such as OpenMinis).

---

## 1. System Positioning & Symmetric Peer Topology

Upgrade `clients/android` (`ai.humanagent.remote`) in place into a unified Dual-Mode Android app that reuses the pure-Rust `ha-ui` WASM interface, CEO floating ball, edge-to-edge layout, and v1+v2+v3 signed OTA pipeline.

Every Android device running this app is an equal peer node in the HumanAgent cluster:
- Standalone on-device execution: runs the cross-compiled `humanagent-rs` Rust kernel (`aarch64-linux-android`) inside a dedicated `:kernel` ForegroundService process.
- Controlling remote nodes: switches seamlessly between `"This Phone (Local)"` and any remote Mac / VPS / Android node, and executes remote `zterm exec` directly via the built-in pure-Rust ZTerm Relay client without spawning an external CLI.
- Controlled by remote nodes: accepts inbound authorized tasks and virtual-screen operations over multi-path transport (`UDP P2P -> Tailscale -> ZTerm Relay -> LAN`) gated by dual-mode PDP policies.

```mermaid
flowchart TD
    UI["ha-ui WASM Shell (WebView + CEO Floating Ball)"]
    UI -->|HTTP / SSE 127.0.0.1:10086| Kernel
    UI -->|NativeBridge PROTOCOL_V1| Shell["Android Kotlin Shell + PiP Live View"]

    subgraph KernelProc["Android :kernel ForegroundService"]
        Kernel["humanagent-rs (libhumanagent_kernel.so)"]
        PDP["PDP Policy Tables (appsdk_table_engine)"]
        WAL["Append-Only WAL + Local BYOM / Remote RCC"]
        ZTerm["Pure-Rust ZTerm Relay + Cluster Transport"]
        Kernel --> PDP
        Kernel --> WAL
        Kernel --> ZTerm
    end

    Kernel -->|Local HTTP / MCP| VScreen["Built-in VirtualDisplay Engine (app_process)"]
    VScreen -->|Mode A: UID 2000| Shizuku["Shizuku / Sui + Wireless ADB 127.0.0.1"]
    VScreen -->|Mode B: UID 0| Root["Root su / Magisk / KernelSU"]
    VScreen -.->|Fallback| A11y["AccessibilityService (Display 0)"]

    Kernel -->|POSIX / Workspace| Storage["/storage/emulated/0 + PDP R/W Policy + DocumentsProvider"]
    Kernel -->|Bind Mount| PRoot["PRoot + Alpine Linux Rootfs (M4 On-Demand)"]
    Storage --> PRoot

    ZTerm <-->|"UDP P2P -> Tailscale -> ZTerm Relay -> LAN"| Peers["Remote Mac / VPS / Other Android Phones"]
```

---

## 2. Single-Owner Module Responsibilities

| Domain | Single Owner | Responsibility |
| --- | --- | --- |
| Android OS platform adapter | `crates/ha-runtime/src/platform/unix.rs` | `/system/bin/sh` default shell (with optional `HA_PROOT_SHELL` override hook for M4) and `/proc/meminfo` memory probe on `target_os = "android"` |
| Storage R/W PDP policy | `crates/ha-operators/src/android_storage_policy_op.rs` | Declarative policy table enforcing workspace R/W, external storage read-only-by-default with explicit writable allowlist, and hard-deny rules for `/Android/data` and `/Android/obb` unless Root |
| Pure-Rust ZTerm protocol | `crates/ha-operators/src/zterm_bridge_op.rs` & `crates/ha-runtime/src/zterm_bridge.rs` | Account login/refresh/me, directory listing, `appId: "humanagent"` registration/heartbeat, direct remote `zterm exec` over Relay/HTTP/WS (desktop CLI fallback retained) |
| Multi-path cluster transport | `crates/ha-runtime/src/cluster/transport.rs` | Automated routing `UDP P2P -> Tailscale -> ZTerm Relay -> LAN` for bidirectional control across 4G/5G NAT |
| Mobile device & VirtualDisplay PDP | `crates/ha-operators/src/mobile_device_op.rs` | Dual-mode controlled security policy (`DailyDriver` vs `SpareUnattended`), hard-blocked payment/banking/lockscreen/factory-reset table, conflict-guard & takeover state transitions |
| Tool/Route contracts | `crates/ha-config` (`op_contract_table.rs`, `route_permission_table.rs`) | Registers storage policy, BYOM provider, ZTerm, and `device.*` / `vscreen.*` operations under the single PDP gate |
| Android kernel lifecycle & storage shell | `clients/android` (`LocalKernelService.kt`, `StoragePermissionManager.kt`, `HumanAgentDocumentsProvider.kt`) | Launches `libhumanagent_kernel.so` in `:kernel` process, monitors `/api/health`, requests `MANAGE_EXTERNAL_STORAGE`, exposes workspace artifacts via `DocumentsProvider` |
| Dual-channel VirtualDisplay engine | `clients/android` (`vscreen/` + `Shizuku` / Wireless ADB / `su` + `AccessibilityService`) | Clean-room `app_process` VirtualDisplay server exposing local HTTP/MCP contract, hybrid observation, Display 0 conflict guard, and PiP takeover overlay |
| PRoot Alpine Linux sandbox (M4) | `clients/android` (`proot/`) | On-demand download/checksum/extract of PRoot + Alpine aarch64 rootfs, bind-mounting workspace and `/storage/emulated/0` strictly under PDP storage rules |
| Cross-client UI & bridge contract | `crates/ha-ui` (`client_bridge_op.rs` + chips/store) | `"This Phone (Local)"` + remote node switcher, storage R/W policy view, dual-source BYOM / RCC settings, ZTerm target picker, VirtualDisplay live preview & takeover panel (`< 350 KB` WASM, zero handwritten `.js`) |

---

## 3. Eleven Settled Architectural Decisions

1. **In-Place Dual-Mode Upgrade**: Evolve `clients/android` directly; upgrade `NativeBridge` from `remoteUiOnly: true` to `mode: "local-host-and-ui"`, `canHostLocalDaemon: true`, `remoteUiOnly: false`. Always pin `"This Phone (Local)"` (`http://127.0.0.1:10086`) as the default built-in endpoint while keeping remote endpoint switching, CEO floating ball, edge-to-edge safe areas, and OTA updater.
2. **True Cross-Compiled Rust Kernel**: Cross-compile `humanagent-rs` to `aarch64-linux-android` (NDK 28, API 26) and package it as `clients/android/app/src/main/jniLibs/arm64-v8a/libhumanagent_kernel.so` with `android:extractNativeLibs="true"` and `useLegacyPackaging = true` to satisfy Android 10+ W^X SELinux rules. Spawn from `applicationInfo.nativeLibraryDir` inside `android:process=":kernel"` ForegroundService with `HOME=<filesDir>` and `--data-root <filesDir>/humanagent`. Guard `mimalloc` with `#[cfg(not(target_os = "android"))]` if incompatible with Bionic; prefer `--no-default-features` if `wasm-jit` (`wasmtime/cranelift`) blocks cross-compilation or bloats APK size.
3. **Dual Privilege Channels**: Share one VirtualDisplay daemon protocol across two bootstrap paths:
   - Mode A (Standard non-root, UID 2000): Shizuku / Sui binder detection first + built-in Wireless ADB `127.0.0.1` self-pair/connect fallback; `AccessibilityService` on Display 0 as final fallback when privileged channels are unavailable.
   - Mode B (Root, UID 0): `su` / Magisk / KernelSU launch with boot-completed auto-start for unattended spare phones.
4. **Built-In VirtualDisplay Engine (Single APK + MCP Compatible)**: Implement a clean-room `app_process` VirtualDisplay service inside `clients/android` inspired by mature community patterns (`android-virtual-screen`, `agent-vscreen`, `ai-background-screen`). Expose a standard local HTTP/MCP contract (`vscreen.create`, `vscreen.destroy`, `vscreen.launch_app`, `vscreen.observe`, `vscreen.act`) so local/remote agents drive it uniformly and external `agent-vscreen` endpoints remain compatible.
5. **Hybrid Perception & Display 0 Conflict Guard**: Prefer UI node tree inspection on the target `displayId` (low latency, low token cost); capture compressed JPEG/PNG screenshots on demand for custom-drawn apps (WeChat/Flutter/games) or visual checks (routed to VLM or external `nn-vision`). Before every action, verify Display 0 foreground package name; if the user is actively using the same package on Display 0, pause and report conflict rather than stealing focus.
6. **Pure-Rust ZTerm Relay & Bidirectional `zterm exec`**: Move ZTerm Account Center auth, device directory, `appId: "humanagent"` registration/heartbeat, and remote `zterm exec` into pure Rust (`ha-operators` / `ha-runtime`) aligned with `docs/architecture/zterm-cross-machine-relay-design.md`. Connect to `UDP P2P -> Tailscale -> ZTerm Relay -> LAN` multi-path transport so phones on 4G/5G NAT can execute `zterm exec` on remote machines and also accept inbound peer requests.
7. **Bridged Android Storage + PDP Policy**: Request `MANAGE_EXTERNAL_STORAGE` for direct POSIX access to `/storage/emulated/0` (Download, Documents, DCIM, etc.) shared by both `humanagent-rs` Workspaces and M4 PRoot sandboxes. Enforce declarative PDP rules: app private workspace is R/W; external storage defaults to read-only with an explicit user-managed writable directory allowlist; `/Android/data` and `/Android/obb` are denied unless Root. Expose `<filesDir>/humanagent` artifacts via `HumanAgentDocumentsProvider`.
8. **Dual-Source Model Providers**: Support encrypted on-device BYOM (API keys, custom OpenAI-compatible endpoints, OAuth) so phones run completely offline from PCs, plus one-click reuse of remote RCC / cluster model routing when connected.
9. **Dual-Mode Controlled Security PDP**:
   - `DailyDriver` mode (default): same-account peers get read-only observation by default; write/VirtualDisplay actions show floating PiP live preview; payment, banking, OTP, and system permission screens auto-pause for human confirmation or takeover.
   - `SpareUnattended` mode: same-account paired peers execute autonomously, while PDP still hard-blocks payment, banking, lockscreen/keyguard, factory reset, and device-admin wipe packages/actions.
10. **Strict Compile-Gate & Single-Writer Compliance**: Place all new `*_TABLE` definitions in `crates/ha-operators` (or `crates/ha-config` for route/op contracts) queried via `appsdk_table_engine`. Do not add unregistered tables in `ha-runtime` or `ha-server`, do not relax `build.rs` gates, do not touch frozen chips under `crates/ha-operators/src/subjects/*.rs`, and keep `docs/ui/` WASM `< 350 KB` with zero handwritten `.js` files.
11. **Four-Stage Vertical Delivery**: Execute strictly M1 -> M2 -> M3 -> M4 with live arm64 Android emulator empirical proofs (`emulator-5554`, `emulator-5556`) and `appsdk verify .` passing at every milestone gate.

---

## 4. Storage Policy PDP Specification

| Path Scope | Default Mode | Override Rule |
| --- | --- | --- |
| `<filesDir>/humanagent/**` (App private workspace & WAL) | Read/Write | Always allowed for local kernel |
| `/storage/emulated/0/Android/data/**`, `/Android/obb/**` | Denied | Allowed only when privileged Root mode is explicitly enabled |
| `/storage/emulated/0/**` (Download, Documents, DCIM, etc.) | Read-Only | Read/Write only when canonical path matches user-authorized writable allowlist |
| Path traversal (`..`) or symlink escaping allowlist | Denied | Fail-Closed |

---

## 5. Controlled Security PDP Specification

| Action / Package Class | `DailyDriver` | `SpareUnattended` |
| --- | --- | --- |
| Read-only observation (`vscreen.observe` status/tree) | Allow (same account) | Allow (same account) |
| Standard app `vscreen.create/launch/act` | Allow with PiP indicator | Allow unattended |
| Display 0 same-package conflict | Pause & notify | Pause & notify |
| Sensitive OTP / system permission dialog | Pause -> HITL confirm | Pause -> notify / confirm |
| Payment / banking / lockscreen / factory reset / device-admin wipe | Hard-Deny | Hard-Deny |

---

## 6. Local VirtualDisplay HTTP / MCP Contract

All privileged channels (Shizuku/ADB UID 2000, Root UID 0, external `agent-vscreen` adapter) expose the same contract over authenticated loopback HTTP/MCP:
- `vscreen.create`: `{ width, height, dpi, name }` -> `{ displayId, surfaceReady }`
- `vscreen.destroy`: `{ displayId }` -> `{ ok }`
- `vscreen.launch_app`: `{ displayId, packageName, activity? }` -> `{ ok, conflictPaused, foregroundDisplay0 }`
- `vscreen.observe`: `{ displayId, includeTree, includeScreenshot, maxWidth?, quality? }` -> `{ displayId, packageName, display0Package, uiTree?, screenshotJpegBase64? }`
- `vscreen.act`: `{ displayId, action: tap|swipe|text|keyevent, args }` -> `{ ok, conflictPaused, blockedReason? }`

---

## 7. Milestones & Empirical Verification Gates

- **M1 — Standalone On-Device Rust Kernel + Storage Bridge + Dual-Source BYOM + Local/Remote UI**
  - Cross-compile `humanagent-rs` (`aarch64-linux-android`) into `libhumanagent_kernel.so` via `scripts/build-android-kernel.sh`.
  - Launch inside `LocalKernelService` (`:kernel`), expose `HumanAgentDocumentsProvider`, request `MANAGE_EXTERNAL_STORAGE`, update `NativeBridge` + `EndpointStore` + `ha-ui` (`"This Phone (Local)"` + storage policy + BYOM/RCC UI).
  - Gate: `appsdk verify .`, `cargo test`, v1+v2+v3 signed APK installed on `emulator-5554`, `127.0.0.1:10086/api/health` responds `200`, WAL created in app `filesDir`, `/storage/emulated/0/Download` readable, unauthorized write denied by PDP, allowlisted write succeeds.

- **M2 — Pure-Rust ZTerm Relay Client + Remote `zterm exec` + Bidirectional Peer**
  - Pure-Rust ZTerm Account Center / Relay / directory / direct `zterm exec` in `ha-operators` + `ha-runtime`, integrated into `cluster/transport.rs`.
  - `ha-ui` ZTerm login/status & target-machine selector for `zterm exec`.
  - Gate: `appsdk verify .`, Rust tests, APK deployed to both `emulator-5554` and `emulator-5556`, peer discovery and bidirectional remote command execution proven live.

- **M3 — Dual-Channel VirtualDisplay Engine + Hybrid Perception + Conflict Guard + Security PDP**
  - Clean-room `app_process` VirtualDisplay server (Shizuku/Sui+Wireless ADB UID 2000, Root `su` UID 0, Accessibility fallback), PiP live preview & takeover overlay.
  - `mobile_device_op.rs` PDP tables, `device.*`/`vscreen.*` contracts in `ha-config` + `ha-runtime/src/dispatch/`, `ha-ui` remote live preview & security mode toggle.
  - Gate: `appsdk verify .`, APK on `emulator-5554` & `emulator-5556`, prove (1) app launched on VirtualDisplay while Display 0 stays on another app, (2) opening same app on Display 0 triggers conflict pause, (3) sensitive package triggers PDP block, (4) `emulator-5554` remotely drives `emulator-5556`'s VirtualDisplay.

- **M4 — On-Demand PRoot + Alpine Linux Sandbox + Bridged Storage**
  - Clean-room on-demand PRoot + Alpine aarch64 rootfs manager with checksum verification, PDP-enforced `/storage/emulated/0` bind-mounts, `HA_PROOT_SHELL` routing in `unix.rs`, `ha-ui` install/status panel.
  - Gate: `appsdk verify .`, full `cargo test`, `scripts/build-android-ota.sh` v1+v2+v3 signing verification, offline emulator test running a Python/shell script inside PRoot reading `/mnt/sdcard/Download` and writing output to an authorized directory.
