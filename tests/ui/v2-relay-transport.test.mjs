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
  assert.match(indexHtml, /id="ha-conn-sheet"/);
  assert.match(indexHtml, /id="ha-conn-pill"/);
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
        deviceName: 'Mac Studio',
        daemon: {
          hostId: 'ha-mac-studio',
          connected: true,
          endpoints: ['http://100.66.1.82:10086'],
          apps: [
            {
              appId: 'humanagent',
              status: 'online',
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
  assert.deepEqual(Array.from(hosts[0].endpoints), ['http://192.168.0.3:10086', 'http://100.66.1.82:10086']);
});
