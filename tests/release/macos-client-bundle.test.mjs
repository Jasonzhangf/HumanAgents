import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = process.cwd();
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

const installScript = read('clients/macos/scripts/install-mac.sh');
const appMain = read('clients/macos/Sources/HumanAgentMac/AppMain.swift');
const nativeBridge = read('clients/macos/Sources/HumanAgentMac/NativeBridge.swift');
const daemonManager = read('clients/macos/Sources/HumanAgentMac/DaemonManager.swift');
const offlineHandler = read('clients/macos/Sources/HumanAgentMac/OfflineUISchemeHandler.swift');
const workflow = read('.github/workflows/macos-client.yml');

test('macOS single bundle packs the host app, bundled daemon helper and offline UI V2', () => {
  assert.ok(installScript.includes('Contents/Helpers/humanagent-rs'), 'install-mac.sh must bundle humanagent-rs under Contents/Helpers');
  assert.ok(installScript.includes('Contents/Resources/ui/v2'), 'install-mac.sh must bundle the offline UI V2 bundle');
  assert.ok(installScript.includes('sync-client-wasm-ui.mjs'), 'offline UI must come from the shared docs/ui/v2 sync script');
  assert.ok(installScript.includes('cargo build --release --bin humanagent-rs'), 'install-mac.sh must build the bundled daemon helper');
  assert.ok(installScript.includes('"$STAGE_APP/Contents/Helpers/humanagent-rs"'), 'bundled helper must be signed inside the staged bundle');
});

test('macOS Info.plist derives its version from package.json and carries daemon TCC usage strings', () => {
  assert.ok(installScript.includes("require('${REPO_ROOT}/package.json').version"), 'version must follow package.json');
  assert.equal(installScript.includes('MAC_VERSION:-0.2.3'), false, 'install-mac.sh must not hardcode the legacy 0.2.3 version');
  for (const key of [
    'NSAppleEventsUsageDescription',
    'NSDesktopFolderUsageDescription',
    'NSDocumentsFolderUsageDescription',
    'NSDownloadsFolderUsageDescription',
    'NSRemovableVolumesUsageDescription',
  ]) {
    assert.ok(installScript.includes(key), `Info.plist must keep ${key} for daemon TCC prompts`);
  }
});

test('install-mac.sh migrates the legacy launchd daemon install without dropping user data', () => {
  assert.ok(installScript.includes('ai.humanagent.daemon.plist'), 'legacy LaunchAgent plist must be handled');
  assert.ok(installScript.includes('launchctl bootout'), 'legacy LaunchAgent must be booted out');
  assert.ok(installScript.includes('rm -f "$LEGACY_PLIST"'), 'legacy plist must be removed');
  assert.ok(installScript.includes('$HOME/Applications/HumanAgent.app'), 'legacy daemon bundle path must be handled');
  assert.equal(installScript.includes('rm -rf "$HOME/.humanagent"'), false, '~/.humanagent data must never be removed');
  assert.ok(installScript.includes('HUMANAGENT_MAC_SKIP_LEGACY_MIGRATION'), 'migration needs an explicit skip switch for busy live daemons');
});

test('DaemonManager probes health first, spawns the bundled helper only when needed, and stops with SIGTERM', () => {
  assert.ok(daemonManager.includes('/api/health'), 'health probe must hit /api/health');
  assert.ok(daemonManager.includes('ensureLocalDaemon'), 'probe-first ensure entry point must exist');
  assert.ok(daemonManager.includes('["serve", "--port"'), 'daemon must be started with serve args');
  assert.ok(daemonManager.includes('proc.terminate()'), 'graceful stop must send SIGTERM before SIGKILL');
  assert.ok(daemonManager.includes('SIGKILL'), 'bounded drain must fall back to SIGKILL');
  assert.ok(daemonManager.includes('v2/ui-version.json'), 'fresh installs must seed ~/.humanagent/ui from the bundled UI');
});

test('offline first screen is served from the App bundle with a private scheme and wasm MIME', () => {
  assert.ok(offlineHandler.includes('WKURLSchemeHandler'), 'offline UI must be served by WKURLSchemeHandler');
  assert.ok(offlineHandler.includes('application/wasm'), 'ha_ui.wasm must be served with application/wasm');
  assert.ok(offlineHandler.includes('ha-app://offline/v2/index.html'), 'offline entry must use the private ha-app scheme');
  assert.ok(appMain.includes('setURLSchemeHandler'), 'webview configuration must register the offline scheme handler');
  assert.ok(appMain.includes('showOfflineFirstScreen'), 'App must fall back to the bundled offline first screen');
  assert.ok(appMain.includes('applicationShouldTerminate'), 'quit must prompt for the App-owned daemon');
});

test('bootstrap protocol v1 payload is JSON-serialized from a single Swift config', () => {
  assert.ok(nativeBridge.includes('bootstrapConfig(activeEndpoint:'), 'bootstrap must come from one config function');
  assert.ok(nativeBridge.includes('JSONSerialization.data'), 'bootstrap script must serialize the config as JSON');
});

test('macOS bundle ships a real AppIcon.icns wired into Info.plist', () => {
  const icns = fs.readFileSync(path.join(ROOT, 'clients/macos/Resources/AppIcon.icns'));
  assert.equal(icns.subarray(0, 4).toString('ascii'), 'icns', 'AppIcon.icns must be a real icns container');
  assert.ok(icns.length > 100_000, 'AppIcon.icns must include high-resolution icon representations');
  assert.ok(installScript.includes('Contents/Resources/AppIcon.icns'), 'install-mac.sh must copy AppIcon.icns into the bundle');
  assert.ok(installScript.includes('<key>CFBundleIconFile</key>'), 'Info.plist must declare CFBundleIconFile');
  assert.ok(installScript.includes('<string>AppIcon</string>'), 'CFBundleIconFile must point at AppIcon');
});

test('install-mac.sh refuses ad-hoc signing and always resolves a Keychain identity', () => {
  assert.ok(installScript.includes('ha_resolve_macos_sign_identity'), 'install-mac.sh must resolve a persistent Keychain identity');
  assert.equal(/codesign[^\n]*--sign\s+-/.test(installScript), false, 'install-mac.sh must never pass ad-hoc "-" to codesign');
  assert.ok(installScript.includes('ha_codesign_macos_app'), 'App must be signed through the shared strict signing helper');
  assert.ok(installScript.includes('codesign --verify --deep --strict'), 'install-mac.sh must verify the installed bundle strictly');
});

test('macOS client CI runs swift test in addition to swift build', () => {
  assert.ok(workflow.includes('swift build'), 'CI must still build');
  assert.ok(workflow.includes('swift test'), 'CI must run swift test');
});