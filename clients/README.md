# HumanAgent Multi-Client Architecture (`clients/`)

All HumanAgent clients share a single semantic source of truth and never duplicate business or scheduling logic:

- `docs/ui/`: Pure-Rust WebAssembly UI V2 bundle (`index.html` + `ha_ui.wasm` + `styles.css` + `ui-version.json`, zero handwritten `.js` files) compiled from `crates/ha-ui` (`O01`..`O12` shared base operators + `MC01`..`MC10` micro-chips + `C1`..`C7` composite surface chips) and served offline/online across Web, macOS, iOS, Android, and HarmonyOS.
- `clients/shared-bridge/bridge.js`: Re-exports the single canonical protocol v1 bridge implementation from `docs/ui/api/bridge.js` (`window.__HA_CLIENT_BOOTSTRAP__`, `window.__HA_OPEN_CEO_DRAWER__`, `BridgeCommand`, `CLIENT_BRIDGE_PROTOCOL_VERSION`) so tests and native packaging share one implementation.
- `clients/macos/`: Single self-contained native macOS Swift app (`SwiftPM` + `WKWebView` + native menu bar). `/Applications/HumanAgent.app` bundles the host binary, the `humanagent-rs` helper (`Contents/Helpers/`) and the offline UI V2 bundle (`Contents/Resources/ui/v2/`). Launch probes `127.0.0.1:10086/api/health`: an already healthy daemon is reused, otherwise the App spawns its bundled helper (`serve --port 10086 --data-root ~/.humanagent --ui-root ~/.humanagent/ui`, seeding the UI root on first run); unreachable daemons fall back to the bundled offline first screen served over the private `ha-app://` scheme. Quitting prompts whether to stop the App-owned daemon. System integration: menu bar extra with status dot / pending approval count / node switch / daemon restart, closing the window hides it (Dock click or `⌥⌘H` reopens; hotkey configurable), native notifications with approval-click routing to the inbox panel, and `SMAppService` login item. Sign & install globally via `clients/macos/scripts/install-mac.sh` -> `/Applications/HumanAgent.app` (also migrates the legacy `ai.humanagent.daemon` LaunchAgent and `~/Applications/HumanAgent.app`). App OTA: `install-mac.sh` archives the signed bundle to `~/.humanagent/updates/HumanAgent-macOS-<version>.zip` and publishes `latest-macos.json` (`version`, `build`, `zipUrl` under `/updates/`, `sha256`, `notes`, `minSystemVersion`); the menu bar `检查更新…` action fetches the manifest from the active node with a `~/.humanagent/updates/latest-macos.json` fallback, stages the download only after SHA-256 + strict codesign + bundle-id/team/version verification, backs up the current app as LKG, swaps the bundle after explicit user confirmation, and arms a detached watchdog that rolls back to LKG and relaunches unless the new app confirms an online UI load within 20s.
- `clients/ios/`: Thin `< 130 LOC` iOS / iPadOS Swift shell (`SwiftPM` + `#000000` full-screen `WKWebView` + `PROTOCOL_V1` `IOSEndpointBridgeCore` + offline `OfflineUI/index.html` + `ha_ui.wasm` first-screen pairing fallback before connecting a Tailscale / LAN node).
- `clients/android/`: Pure remote-UI Android Kotlin app (`Gradle` + `WebView` + remote endpoint manager + image/file chooser + back navigation + native notifications + zterm-style in-app OTA via `/updates/latest.json`). Never runs a local daemon (`remoteUiOnly: true`). Build & publish OTA to `~/.humanagent/updates/` via `scripts/build-android-ota.sh`.
- `clients/harmony/`: HarmonyOS Stage app with ArkWeb + official `floatingBall` CEO quick capsule (`__HA_OPEN_CEO_DRAWER__`). Loads the selected HumanAgent node or offline `ha_ui.wasm` first-screen directly and exposes the native node picker through the shared UI.
- `scripts/sync-client-wasm-ui.mjs`: Verifies `< 350 KB` budget + zero handwritten `.js` files + SHA-256 asset manifest in `docs/ui/ui-version.json`, and syncs the offline `ha_ui.wasm` bundle into any native client `OfflineUI` resource directory (`--dest`).

## Build the unsigned HarmonyOS app on macOS

Use DevEco Studio 6.1.1 with the HarmonyOS API 24 SDK. Run the endpoint tests using Node 22.6 or later before switching to DevEco's bundled Node.

```sh
cd clients/harmony
node --experimental-strip-types --test tests/endpoint.test.mjs
test -f build-profile.json5 || cp build-profile.example.json5 build-profile.json5
export DEVECO_STUDIO_HOME=/Applications/DevEco-Studio.app/Contents
export JAVA_HOME="$DEVECO_STUDIO_HOME/jbr/Contents/Home"
export DEVECO_NODE_HOME="$DEVECO_STUDIO_HOME/tools/node"
export DEVECO_SDK_HOME="$DEVECO_STUDIO_HOME/sdk"
export PATH="$JAVA_HOME/bin:$DEVECO_NODE_HOME/bin:$DEVECO_STUDIO_HOME/tools/hvigor/bin:$DEVECO_SDK_HOME/default/openharmony/toolchains:$PATH"
hvigorw assembleHap --mode module -p module=entry@default -p product=default -p buildMode=debug --no-daemon
```

The unsigned profile produces `entry/build/default/outputs/default/entry-default-unsigned.hap`. Keep the project-root `build-profile.json5` local. The Stage module uses the versioned `entry/build-profile.json5`.

For a physical test device, open `clients/harmony` in DevEco Studio. In File → Project Structure → Signing Configs, configure automatic signing for the default product and bundle `ai.humanagent.mobile`. Apply the configuration, select the authorized device and run the entry module. Keep signing files out of Git.

On first launch, enter the address of a reachable HumanAgent node. A bare host uses HTTP on port 10086. An explicit URL such as `https://agent.example.com` keeps its own scheme and port. The app stores recent nodes on the device. The drawer on updated nodes offers switch and refresh actions. On older nodes use Back at the root to reopen the picker. This client requires a running node and does not install Android updates.

## Adding a New Client (e.g. `clients/ios/`, `clients/windows/`)

1. Add a peer directory under `clients/<platform>/`.
2. Inject `window.__HA_CLIENT_BOOTSTRAP__` matching the `clients/shared-bridge/bridge.js` protocol v1 bootstrap contract (`protocolVersion: 1`), and bundle `docs/ui/` (`index.html`, `ha_ui.wasm`, `styles.css`, `ui-version.json`) for offline first-screen pairing.
3. Expose a native bridge handler accepting JSON `BridgeCommand` payloads (`notify`, `switchEndpoint`, `openEndpointPicker`, `openExternal`, `restartLocalDaemon`).
4. Load the target `humanagent-rs` endpoint URL; all views, SSE streams, diffs, approvals, and media previews work identically without duplicating UI logic.
