---
name: client-signing-and-ota
description: "HumanAgent macOS and Android signing, safe-area layout, and non-violent OTA staging workflow."
disable-model-invocation: true
user-invocable: true
---

# Client Signing & OTA Workflow

Single source of truth for HumanAgent native client signing, Android edge-to-edge layout rules, and non-violent OTA staging.

## 1. macOS Signing & Installation

- Single entry point: `scripts/install-macos-signed.sh [--target all|mac-app|cua|daemon-ota]`.
- Covers `/Applications/HumanAgent.app`, `~/.humanagent/cua/app/HumanAgent CUA.app`, and Daemon OTA `~/Applications/HumanAgent.app`.
- Shared helper: `scripts/lib/macos-codesign.sh` aligned with `ha-operators` `resolve_macos_signing_identity`.
- Hard redline: never use ad-hoc signing (`codesign -s -`) or hand-assembled install commands; always verify a non-ad-hoc certificate chain.

## 2. Android Edge-to-Edge Safe Area

- `clients/android` must call `WindowCompat.setDecorFitsSystemWindows(window, false)` and `ViewCompat.setOnApplyWindowInsetsListener`.
- Apply `systemBars() | displayCutout()` for top/horizontal insets and `navigationBars() | ime()` for bottom insets; content must never overlap system bars or camera cutouts.
- Keep low-frequency actions (switch node, check update, refresh) inside the drawer footer via `HumanAgentAndroid`; do not add a permanent native top bar.

## 3. Android APK Signing & OTA Release

- Single entry point: `scripts/build-android-ota.sh`.
- Sign and verify with `apksigner sign --min-sdk-version 21 --v1-signing-enabled true --v2-signing-enabled true --v3-signing-enabled true` (must include `META-INF/*.RSA` so HarmonyOS/Huawei installers accept the certificate).
- Increment `versionCode` on every release and keep cache-busting download handling in `AppUpdater.kt` in sync.

## 4. Non-Violent Daemon OTA Staging

- Stage updates into `releases/pending/` via `scripts/stage-ota-release.sh` (or `humanagent-rs daemon stage` / `POST /api/daemon/update/stage`).
- Let the user trigger restart from the UI update banner; never run `humanagent-rs daemon restart` during routine development or multi-version builds (only when the user explicitly requests immediate restart, service is down, or during first-time setup).
- Newer staged releases overwrite pending; WiFi/wired clients auto-download in background, cellular clients do not.
