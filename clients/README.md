# HumanAgent Multi-Client Architecture (`clients/`)

All HumanAgent clients share a single semantic source of truth and never duplicate business or scheduling logic:

- `crates/ha-client-core`: Shared Rust client semantics (`ClientPlatform`, `ClientMode`, `ClientCapabilities`, `EndpointProfile`, `ClientBootstrapPayload`, `BridgeCommand`, `normalize_daemon_url`).
- `docs/ui/`: Responsive UI served by `humanagent-rs` for Web, macOS, Android and HarmonyOS.
- `docs/ui/api/bridge.js`: Shared adapter for macOS, Android and HarmonyOS. The existing `clients/shared-bridge/bridge.js` entry point re-exports it.
- `clients/macos/`: Native macOS Swift app (`SwiftPM` + `WKWebView` + native menu bar + local `humanagent-rs` daemon health/restart + remote endpoint switcher). Sign & install globally via `clients/macos/scripts/install-mac.sh` -> `/Applications/HumanAgent.app`.
- `clients/android/`: Pure remote-UI Android Kotlin app (`Gradle` + `WebView` + remote endpoint manager + image/file chooser + back navigation + native notifications + zterm-style in-app OTA via `/updates/latest.json`). Never runs a local daemon (`remoteUiOnly: true`). Build & publish OTA to `~/.humanagent/updates/` via `clients/android/scripts/publish-ota.sh`.
- `clients/harmony/`: HarmonyOS Stage app with ArkWeb. It loads the selected HumanAgent node directly and exposes the native node picker through the shared UI. System Back follows Web history and opens the picker at the root, including on older nodes.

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
2. Inject `window.__HA_CLIENT_BOOTSTRAP__` matching `ha_client_core::ClientBootstrapPayload` (`protocolVersion: 1`).
3. Expose a native bridge handler accepting JSON `BridgeCommand` payloads (`notify`, `switchEndpoint`, `openEndpointPicker`, `openExternal`, `restartLocalDaemon`).
4. Load the target `humanagent-rs` endpoint URL; all views, SSE streams, diffs, approvals, and media previews work identically without duplicating UI logic.
