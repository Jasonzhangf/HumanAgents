import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const indexHtml = fs.readFileSync(new URL('../../docs/ui/v2/index.html', import.meta.url), 'utf8');

test('UI V2 host shell includes virtual offline origin, ZTerm Relay transport, heartbeat watchdog, and native lifecycle API', () => {
  assert.match(indexHtml, /function isBundledOfflineOrigin\(/);
  assert.match(indexHtml, /humanagent\.localhost/);
  assert.match(indexHtml, /const ZTermRelayClient = \{/);
  assert.match(indexHtml, /\/api\/auth\/login/);
  assert.match(indexHtml, /\/api\/directory\?appId=humanagent/);
  assert.match(indexHtml, /\/ws\/client\?token=/);
  assert.match(indexHtml, /type:\s*'ha-http-req'/);
  assert.match(indexHtml, /type:\s*'ha-sse-sub'/);
  assert.match(indexHtml, /eventName === 'heartbeat'/);
  assert.match(indexHtml, /STREAM_STALE_TIMEOUT_MS = 22000/);
  assert.match(indexHtml, /window\.__HA_NATIVE_LIFECYCLE__ = \{/);
  assert.match(indexHtml, /notifyForegroundResume/);
  assert.match(indexHtml, /notifyNetworkChange/);
  assert.match(indexHtml, /id="ha-machine-modal"/);
  assert.doesNotMatch(indexHtml, /id="ha-conn-pill"/);
  assert.match(indexHtml, /id="ha-machine-login-view"/);
  assert.match(indexHtml, /id="ha-machine-list-view"/);
  assert.match(indexHtml, /id="ha-login-use-local"/);
  assert.match(indexHtml, /function supportsLocalMachine\(/);
  assert.match(indexHtml, /function selectMachine\(/);
  assert.match(indexHtml, /BOOT_OFFLINE_FALLBACK_MS = 3000/);
  assert.match(indexHtml, /id="ha-boot-placeholder"/);
  assert.match(indexHtml, /id="ha-boot-open-conn"/);
  assert.match(indexHtml, /const fetchUiBuildId = async \(timeoutMs = 2000\) => \{[\s\S]*?AbortController/);
  assert.match(indexHtml, /async function bootUiV2\(\) \{\s*bindConnSheetControls\(\);/);
  assert.match(indexHtml, /async function runHarmonyRelayUiOta\(/);
  assert.match(indexHtml, /action:\s*'uiOtaBegin'/);
  assert.match(indexHtml, /action:\s*'uiOtaChunk'/);
  assert.match(indexHtml, /action:\s*'uiOtaCommit'/);
  assert.match(indexHtml, /action:\s*'getUiOtaStatus'/);
  assert.match(indexHtml, /window\.HumanAgentHarmony[\s\S]*?action:\s*'checkUiBundleUpdate'/);
  assert.match(indexHtml, /openMachineSwitcher:/);
  assert.match(indexHtml, /openLoginModal:/);
});

test('UI V2 inline module script parses cleanly and ZTerm Relay directory extractor filters humanagent hosts', () => {
  const match = indexHtml.match(/<script type="module">([\s\S]*?)<\/script>/);
  assert.ok(match, 'module script block must exist in docs/ui/v2/index.html');
  // Strip ESM-only import.meta so vm.Script can syntax-check the full module body cleanly.
  const checkable = match[1].replace(/import\.meta\.url/g, "'http://humanagent.localhost/index.html'");
  assert.doesNotThrow(() => new vm.Script(checkable, { filename: 'docs/ui/v2/index.html' }));

  const fnMatch = match[1].match(/function extractHaHostsFromDirectory\(dir\) \{[\s\S]*?\n    \}/);
  assert.ok(fnMatch, 'extractHaHostsFromDirectory must exist');
  const normMatch = match[1].match(/function normalizeBaseUrl\(raw\) \{[\s\S]*?\n    \}/);
  assert.ok(normMatch, 'normalizeBaseUrl must exist');
  const ctx = { URL, Set, Array, String, Boolean };
  vm.createContext(ctx);
  vm.runInContext(`${normMatch[0]}\n${fnMatch[0]}\nglobalThis.__extract = extractHaHostsFromDirectory;`, ctx);

  const hosts = ctx.__extract({
    devices: [
      {
        deviceName: 'Plain ZTerm mac-studio',
        daemon: {
          hostId: 'mac-studio',
          presence: { connected: true, lastSeenAt: '2026-12-30T00:00:00Z' },
          endpoints: [
            { id: 'ep-z', kind: 'lan', host: '192.168.0.3', port: 9999, authRequired: true, lastSeenAt: '2026-12-30T00:00:00Z' },
          ],
          apps: [{ appId: 'humanagent', status: 'online', capabilities: [] }],
        },
      },
      {
        deviceName: 'Mac Studio',
        daemon: {
          hostId: 'ha-mac-studio',
          presence: { connected: true, lastSeenAt: '2026-12-30T00:00:00Z' },
          endpoints: [
            { id: 'ep-ts', kind: 'tailscale', host: '100.66.1.82', port: 10086, wsUrl: 'http://100.66.1.82:10086', authRequired: false, lastSeenAt: '2026-12-30T00:00:00Z' },
            { id: 'ep-lan', kind: 'lan', host: '192.168.0.3', port: 10086, authRequired: false, lastSeenAt: '2026-12-30T00:00:00Z' },
          ],
          apps: [
            {
              appId: 'humanagent',
              status: 'online',
              protocolVersion: 1,
              capabilities: ['ha.http-tunnel.v1', 'ha.sse-resume.v1', 'ha.ota-range.v1'],
              metadata: {
                relayHostId: 'ha-mac-studio',
                candidateEndpoints: ['http://192.168.0.3:10086', 'http://100.66.1.82:10086'],
              },
            },
          ],
        },
      },
      {
        deviceName: 'Plain ZTerm Only',
        daemon: {
          hostId: 'mac-other',
          connected: true,
          apps: [{ appId: 'zterm', status: 'online' }],
        },
      },
    ],
  });
  assert.equal(hosts.length, 1);
  assert.equal(hosts[0].hostId, 'ha-mac-studio');
  assert.equal(hosts[0].hostName, 'Mac Studio');
  assert.equal(hosts[0].online, true);
  assert.deepEqual(Array.from(hosts[0].endpoints), ['http://192.168.0.3:10086', 'http://100.66.1.82:10086']);

  // Verify resumable download, 4001 refresh, and Android Relay config mirroring exist
  assert.match(indexHtml, /async downloadResumable\(/);
  assert.match(indexHtml, /Number\(ev\.code\) === 4001/);
  assert.match(indexHtml, /window\.HumanAgentAndroid/);
  assert.match(indexHtml, /downloadRelayOtaApk:/);
});
