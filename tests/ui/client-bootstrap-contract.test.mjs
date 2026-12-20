/**
 * Cross-client bootstrap protocol v1 contract adherence across Web/WASM, macOS, Android, and HarmonyOS.
 */

import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const WORKTREE_ROOT = process.cwd();

test('cross-client bootstrap protocol v1 contract adherence', () => {
  // 1. Shared bridge & WASM index host (clients/shared-bridge/bridge.js + docs/ui/index.html)
  const sharedBridgePath = path.join(WORKTREE_ROOT, 'clients/shared-bridge/bridge.js');
  const sharedBridgeContent = fs.readFileSync(sharedBridgePath, 'utf8');
  assert.match(sharedBridgeContent, /CLIENT_BRIDGE_PROTOCOL_VERSION\s*=\s*1/, 'Shared bridge must specify protocolVersion = 1');
  assert.match(sharedBridgeContent, /__HA_CLIENT_BOOTSTRAP__/, 'Shared bridge must reference window.__HA_CLIENT_BOOTSTRAP__');

  const webIndexContent = fs.readFileSync(path.join(WORKTREE_ROOT, 'docs/ui/index.html'), 'utf8');
  assert.match(webIndexContent, /__HA_CLIENT_BOOTSTRAP__/, 'docs/ui/index.html must wire window.__HA_CLIENT_BOOTSTRAP__');
  assert.match(webIndexContent, /ha_ui\.wasm/, 'docs/ui/index.html must boot ha_ui.wasm');

  // 2. macOS native bridge (clients/macos/Sources/HumanAgentMac/NativeBridge.swift)
  const macBridgePath = path.join(WORKTREE_ROOT, 'clients/macos/Sources/HumanAgentMac/NativeBridge.swift');
  const macContent = fs.readFileSync(macBridgePath, 'utf8');
  assert.match(macContent, /protocolVersion["']?\s*[:=]\s*1/, 'macOS native bridge must declare protocolVersion 1');
  assert.match(macContent, /platform:\s*"macos"/, 'macOS native bridge must specify platform macos');
  assert.match(macContent, /activeEndpoint/, 'macOS native bridge must include activeEndpoint');
  assert.match(macContent, /10086/, 'macOS native bridge must reference port 10086');

  // 3. Android endpoint store & bridge (clients/android/app/src/main/java/ai/humanagent/remote/)
  const androidStorePath = path.join(WORKTREE_ROOT, 'clients/android/app/src/main/java/ai/humanagent/remote/EndpointStore.kt');
  const androidBridgePath = path.join(WORKTREE_ROOT, 'clients/android/app/src/main/java/ai/humanagent/remote/NativeBridge.kt');
  const androidStoreContent = fs.readFileSync(androidStorePath, 'utf8');
  const androidBridgeContent = fs.readFileSync(androidBridgePath, 'utf8');
  assert.match(androidStoreContent, /DEFAULT_PORT\s*=\s*10086/, 'Android EndpointStore must define default port 10086');
  assert.match(androidBridgeContent, /protocolVersion["']?\s*[:=]\s*1/, 'Android native bridge must declare protocolVersion 1');
  assert.match(androidBridgeContent, /platform["']?\s*:\s*"android"/, 'Android native bridge must specify platform android');
  assert.match(androidBridgeContent, /activeEndpoint/, 'Android native bridge must include activeEndpoint');

  // 4. Harmony client bootstrap (clients/harmony/entry/src/main/ets/client/)
  const harmonyBootstrapPath = path.join(WORKTREE_ROOT, 'clients/harmony/entry/src/main/ets/client/bootstrap.ts');
  const harmonyEndpointPath = path.join(WORKTREE_ROOT, 'clients/harmony/entry/src/main/ets/client/endpoint.ts');
  const harmonyBootstrapContent = fs.readFileSync(harmonyBootstrapPath, 'utf8');
  const harmonyEndpointContent = fs.readFileSync(harmonyEndpointPath, 'utf8');
  assert.match(harmonyBootstrapContent, /protocolVersion:\s*1/, 'Harmony bootstrap must declare protocolVersion 1');
  assert.match(harmonyBootstrapContent, /platform:\s*"harmony"/, 'Harmony bootstrap must specify platform harmony');
  assert.match(harmonyBootstrapContent, /activeEndpoint/, 'Harmony bootstrap must include activeEndpoint');
  assert.match(harmonyEndpointContent, /10086/, 'Harmony endpoint normalizer must reference port 10086');
});
