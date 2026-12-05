# HumanAgent Multi-Client Architecture (`clients/`)

All HumanAgent clients share a single semantic source of truth and never duplicate business or scheduling logic:

- `crates/ha-client-core`: Shared Rust client semantics (`ClientPlatform`, `ClientMode`, `ClientCapabilities`, `EndpointProfile`, `ClientBootstrapPayload`, `BridgeCommand`, `normalize_daemon_url`).
- `docs/ui/`: Unified responsive UI served by `humanagent-rs` (consumed directly by Web, macOS shell, and Android remote-UI shell).
- `clients/shared-bridge/bridge.js`: Thin JS <-> Native bridge adapter that normalizes macOS (`window.webkit.messageHandlers.humanagent`) and Android (`window.HumanAgentAndroid`) behind one `window.__HA_CLIENT__` API.
- `clients/macos/`: Native macOS Swift app (`SwiftPM` + `WKWebView` + native menu bar + local `humanagent-rs` daemon health/restart + remote endpoint switcher). Sign & install globally via `clients/macos/scripts/install-mac.sh` -> `/Applications/HumanAgent.app`.
- `clients/android/`: Pure remote-UI Android Kotlin app (`Gradle` + `WebView` + remote endpoint manager + image/file chooser + back navigation + native notifications + zterm-style in-app OTA via `/updates/latest.json`). Never runs a local daemon (`remoteUiOnly: true`). Build & publish OTA to `~/.humanagent/updates/` via `clients/android/scripts/publish-ota.sh`.

## Adding a New Client (e.g. `clients/ios/`, `clients/windows/`)

1. Add a peer directory under `clients/<platform>/`.
2. Inject `window.__HA_CLIENT_BOOTSTRAP__` matching `ha_client_core::ClientBootstrapPayload` (`protocolVersion: 1`).
3. Expose a native bridge handler accepting JSON `BridgeCommand` payloads (`notify`, `switchEndpoint`, `openEndpointPicker`, `openExternal`, `restartLocalDaemon`).
4. Load the target `humanagent-rs` endpoint URL; all views, SSE streams, diffs, approvals, and media previews work identically without duplicating UI logic.
