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
// ---- Wave 2: system integration (menu bar, notifications, hotkey, login item) ----

const statusItemSwift = read('clients/macos/Sources/HumanAgentMac/StatusItemController.swift');
const daemonMonitorSwift = read('clients/macos/Sources/HumanAgentMac/DaemonMonitor.swift');
const notificationSwift = read('clients/macos/Sources/HumanAgentMac/NotificationCenterBridge.swift');
const hotKeySwift = read('clients/macos/Sources/HumanAgentMac/HotKeyConfig.swift');
const hotKeyManagerSwift = read('clients/macos/Sources/HumanAgentMac/GlobalHotKeyManager.swift');
const loginItemSwift = read('clients/macos/Sources/HumanAgentMac/LoginItemManager.swift');
const shellStatusSwift = read('clients/macos/Sources/HumanAgentMac/ShellStatus.swift');

test('menu bar extra shows status dot, pending approvals and shell actions', () => {
  assert.ok(statusItemSwift.includes('NSStatusBar.system.statusItem'), 'menu bar item must use NSStatusBar');
  assert.ok(statusItemSwift.includes('dotImage'), 'menu bar item must render the status dot');
  assert.ok(statusItemSwift.includes('ShellStatusRules.approvalSummary'), 'menu bar menu must surface pending approval count');
  for (const action of ['打开 HumanAgent', '切换节点', '重启本机守护进程', '全局快捷键', '登录时自动启动', '退出 HumanAgent']) {
    assert.ok(statusItemSwift.includes(action), `menu bar menu must include "${action}"`);
  }
  assert.ok(shellStatusSwift.includes('待审批'), 'approval summary text must exist');
  assert.ok(daemonMonitorSwift.includes('/api/approvals/inbox'), 'pending approval count must come from /api/approvals/inbox');
  assert.ok(shellStatusSwift.includes('/api/approvals/inbox'), 'approval inbox endpoint must be documented in ShellStatus');
  assert.equal(appMain.includes('supportsNativeNotifications'), false, 'bootstrap capabilities belong to NativeBridge, not AppMain');
  assert.ok(nativeBridge.includes('supportsNativeNotifications'), 'bootstrap must advertise native notifications');
});

test('closing the main window hides it instead of quitting', () => {
  assert.ok(appMain.includes('func windowShouldClose'), 'main window must observe windowShouldClose');
  assert.ok(appMain.includes('window.orderOut(nil)'), 'windowShouldClose must hide the window');
  assert.ok(appMain.includes('windowShouldClose') && appMain.includes('return false'), 'windowShouldClose must refuse closing');
  assert.ok(appMain.includes('applicationShouldTerminateAfterLastWindowClosed'), 'App must override last-window-closed termination');
  assert.ok(appMain.includes('applicationShouldHandleReopen'), 'Dock click must reopen the main window');
  assert.ok(appMain.includes('NSApp.activate(ignoringOtherApps: true)'), 'showing the window must bring the App frontmost');
});

test('native notifications authorize, present in foreground and route clicks', () => {
  assert.ok(notificationSwift.includes('UNUserNotificationCenter.current()'), 'notifications must use UNUserNotificationCenter');
  assert.ok(notificationSwift.includes('requestAuthorization'), 'App must request notification authorization');
  assert.ok(notificationSwift.includes('willPresent'), 'foreground presentation delegate must exist');
  assert.ok(/\[\.banner,\s*\.list,\s*\.sound\]/.test(notificationSwift), 'foreground notifications must show banners');
  assert.ok(notificationSwift.includes('didReceive'), 'click routing delegate must exist');
  assert.ok(notificationSwift.includes('onRoute'), 'clicked notifications must route into the shell');
  assert.ok(nativeBridge.includes('["panel": "inbox"]'), 'approval notifications must route clicks to the inbox panel');
  assert.ok(appMain.includes('onCeoFloatingState'), 'UI syncCeoFloatingState must feed menu bar status');
  assert.ok(appMain.includes('daemonMonitor.onTransition'), 'daemon offline/online transitions must post notifications');
});

test('global hotkey defaults to option-command-H, is configurable and registered via Carbon', () => {
  assert.ok(hotKeySwift.includes('kVK_ANSI_H'), 'default hotkey key must be H');
  assert.ok(hotKeySwift.includes('cmdKey | optionKey'), 'default hotkey modifiers must be option+command');
  assert.ok(hotKeySwift.includes('ai.humanagent.mac.hotkey.keyCode'), 'hotkey key code must persist in UserDefaults');
  assert.ok(hotKeySwift.includes('ai.humanagent.mac.hotkey.modifiers'), 'hotkey modifiers must persist in UserDefaults');
  assert.ok(hotKeySwift.includes('ai.humanagent.mac.hotkey.enabled'), 'hotkey enable flag must persist in UserDefaults');
  assert.ok(hotKeyManagerSwift.includes('RegisterEventHotKey'), 'global hotkey must register through Carbon');
  assert.ok(appMain.includes('toggleMainWindow()'), 'hotkey must toggle the main window');
  const recorder = read('clients/macos/Sources/HumanAgentMac/HotKeyRecorder.swift');
  assert.ok(recorder.includes('NSEvent.addLocalMonitorForEvents'), 'hotkey recorder must capture the next key combination');
});

test('login item uses SMAppService and Window menu exposes the main window', () => {
  assert.ok(loginItemSwift.includes('SMAppService.mainApp'), 'login item must use SMAppService.mainApp');
  assert.ok(loginItemSwift.includes('.register()'), 'login item must register via SMAppService');
  assert.ok(loginItemSwift.includes('.unregister()'), 'login item must unregister via SMAppService');
  assert.ok(appMain.includes('NSMenu(title: "Window")'), 'App must provide a Window menu');
  assert.ok(appMain.includes('显示 HumanAgent 主窗口'), 'Window menu must reopen the main window');
});
// ---- Wave 3: unified App OTA (manifest, checksum, codesign, staging, LKG rollback) ----

const updateSwift = read('clients/macos/Sources/HumanAgentMac/MacUpdate.swift');
const updateManagerSwift = read('clients/macos/Sources/HumanAgentMac/MacUpdateManager.swift');

test('install-mac.sh publishes latest-macos.json with sha256 next to the OTA zip', () => {
  assert.ok(installScript.includes('LATEST_MACOS_JSON="$UPDATES_DIR/latest-macos.json"'), 'install-mac.sh must publish latest-macos.json');
  assert.ok(installScript.includes('shasum -a 256 "$MAC_ZIP"'), 'install-mac.sh must compute sha256 of the OTA zip');
  assert.ok(installScript.includes('"/updates/$(basename "$MAC_ZIP")"'), 'zipUrl must point at the node /updates/ route');
  assert.ok(installScript.includes('"version": version'), 'manifest must record the app version');
  assert.ok(installScript.includes('"sha256": sha256'), 'manifest must record the zip sha256');
});

test('OTA manifest is served from node /updates/ with local ~/.humanagent/updates fallback', () => {
  assert.ok(updateManagerSwift.includes('/updates/latest-macos.json'), 'manifest must be fetched from /updates/latest-macos.json');
  assert.ok(updateManagerSwift.includes('latest-macos.json'), 'local manifest fallback must exist');
  assert.ok(updateManagerSwift.includes('loadLocalManifest'), 'local fallback loader must exist');
  assert.ok(updateManagerSwift.includes('defaultUpdatesDir'), 'updates dir must default to ~/.humanagent/updates');
  assert.ok(updateManagerSwift.includes('.humanagent/updates'), 'updates dir must point at ~/.humanagent/updates');
  assert.ok(updateManagerSwift.includes('HA_UPDATES_DIR'), 'updates dir override for tests/smoke must be supported');
});

test('OTA verifies sha256, strict codesign and non-adhoc Apple authority before staging', () => {
  assert.ok(updateManagerSwift.includes('SHA256Verifier.sha256Hex'), 'OTA must hash the downloaded zip');
  assert.ok(updateManagerSwift.includes('checksumMismatch'), 'sha256 mismatch must be rejected');
  assert.ok(updateManagerSwift.includes('--verify", "--deep", "--strict'), 'staged app must pass strict codesign verify');
  assert.ok(updateSwift.includes('isAdHoc'), 'adhoc signatures must be detected');
  assert.ok(updateSwift.includes('ad-hoc signature is forbidden'), 'adhoc staged bundles must be rejected');
  assert.ok(updateSwift.includes('ai.humanagent.mac'), 'bundle identifier must match ai.humanagent.mac');
  assert.ok(updateSwift.includes('TeamIdentifier='), 'TeamIdentifier must be parsed from codesign -dv output');
  assert.ok(updateSwift.includes('Apple Development'), 'Apple signing authority chain must be required');
  assert.ok(updateManagerSwift.includes('verifyStagedApp'), 'staged app verification entry point must exist');
});

test('OTA stages, backs up LKG, swaps with user confirmation and rolls back unless confirmed healthy', () => {
  assert.ok(updateManagerSwift.includes('lkg/HumanAgent.app'), 'LKG bundle must be backed up under updates/lkg/');
  assert.ok(updateManagerSwift.includes('backupFailed'), 'LKG backup failure must abort install');
  assert.ok(updateManagerSwift.includes('watchdogScript'), 'watchdog rollback script must exist');
  assert.ok(updateManagerSwift.includes('"confirmed"'), 'update state must record confirmed flag');
  assert.ok(updateManagerSwift.includes('confirmPendingUpdateIfCurrentBundle'), 'relaunched app must confirm health');
  assert.ok(appMain.includes('checkForUpdates'), 'menu bar check-for-updates action must be wired');
  assert.ok(appMain.includes('promptInstall'), 'found update must prompt user before downloading');
  assert.ok(appMain.includes('confirmInstall'), 'downloaded update must prompt user before replacing the app');
  assert.ok(appMain.includes('installStagedUpdate'), 'install flow must call the update manager');
  assert.ok(appMain.includes('confirmPendingUpdateIfCurrentBundle'), 'online UI load must confirm the pending update');
  assert.ok(appMain.includes('isRelaunchingForUpdate'), 'update relaunch must bypass the quit confirmation prompt');
  assert.ok(appMain.includes('onCheckUpdate = {'), 'status item must expose 检查更新…');
  assert.equal(appMain.includes('onCheckUpdate = nil'), false, 'check update menu item must not stay hidden');
});
