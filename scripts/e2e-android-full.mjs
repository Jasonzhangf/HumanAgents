#!/usr/bin/env node
/**
 * Unified 5-capability E2E verification script for HumanAgent Android (`ai.humanagent.remote`).
 * Verifies: (1) Shell (PRoot Alpine), (2) Local Storage, (3) Control App (A11y/Shizuku PDP),
 * (4) Browser Search (on-device WebView), and (5) Debug/Bridge Auth + Crash-Free Launch.
 *
 * Usage:
 *   node scripts/e2e-android-full.mjs [--serial emulator-5554] [--apk /path/to.apk] [--out /Volumes/extension/tmp/humanagent/android-e2e-...]
 */

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import process from 'node:process';

const PKG = 'ai.humanagent.remote';
const KERNEL_HOST_PORT = 18086;
const BRIDGE_HOST_PORT = 18088;

function parseArgs(argv) {
  const opts = { serial: '', apk: '', out: '' };
  for (let i = 0; i < argv.length; i += 1) {
    const k = argv[i];
    if (k === '--serial' && argv[i + 1]) opts.serial = argv[++i];
    else if (k === '--apk' && argv[i + 1]) opts.apk = argv[++i];
    else if (k === '--out' && argv[i + 1]) opts.out = argv[++i];
  }
  if (!opts.out) {
    const ts = new Date().toISOString().replace(/[:.]/g, '-');
    opts.out = `/Volumes/extension/tmp/humanagent/android-e2e-${ts}`;
  }
  return opts;
}

function adb(serial, args, opts = {}) {
  const full = serial ? ['-s', serial, ...args] : args;
  return execFileSync('adb', full, {
    encoding: opts.binary ? undefined : 'utf8',
    timeout: opts.timeoutMs ?? 60_000,
    maxBuffer: 20 * 1024 * 1024,
  });
}

function detectSerial() {
  const out = adb('', ['devices']).trim();
  const lines = out.split(/\r?\n/).slice(1);
  for (const line of lines) {
    const m = line.match(/^(\S+)\s+device$/);
    if (m) return m[1];
  }
  throw new Error(`No online adb device found:\n${out}`);
}

function httpJson(port, method, reqPath, body = null, headers = {}, timeoutMs = 30_000) {
  return new Promise((resolve, reject) => {
    const payload = body == null ? null : Buffer.from(JSON.stringify(body), 'utf8');
    const req = http.request(
      {
        hostname: '127.0.0.1',
        port,
        path: reqPath,
        method,
        timeout: timeoutMs,
        headers: {
          ...(payload ? { 'content-type': 'application/json', 'content-length': payload.length } : {}),
          ...headers,
        },
      },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let json = null;
          try {
            json = JSON.parse(text);
          } catch {
            // Leave raw text.
          }
          resolve({ status: res.statusCode ?? 0, text, json });
        });
      },
    );
    req.on('timeout', () => {
      req.destroy(new Error(`HTTP timeout ${method} ${reqPath}`));
    });
    req.on('error', reject);
    if (payload) req.write(payload);
    req.end();
  });
}

async function waitForHealth(port, reqPath, maxMs = 45_000) {
  const deadline = Date.now() + maxMs;
  while (Date.now() < deadline) {
    try {
      const r = await httpJson(port, 'GET', reqPath, null, {}, 5_000);
      if (r.status === 200) return r;
    } catch {
      // Retry while starting.
    }
    await new Promise((r) => setTimeout(r, 800));
  }
  throw new Error(`Timed out waiting for 127.0.0.1:${port}${reqPath}`);
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const serial = opts.serial || detectSerial();
  fs.mkdirSync(opts.out, { recursive: true });

  const checks = [];
  const record = (name, ok, detail) => {
    checks.push({ name, ok: Boolean(ok), detail });
    const tag = ok ? 'PASS' : 'FAIL';
    console.log(`[${tag}] ${name}: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}`);
  };

  let forwarded = false;
  try {
    if (opts.apk) {
      adb(serial, ['install', '-r', '-t', opts.apk], { timeoutMs: 120_000 });
      record('apk_install', true, opts.apk);
    }

    adb(serial, ['logcat', '-c']);
    adb(serial, ['shell', 'am', 'start', '-W', '-n', `${PKG}/.MainActivity`]);
    adb(serial, ['forward', `tcp:${KERNEL_HOST_PORT}`, 'tcp:10086']);
    adb(serial, ['forward', `tcp:${BRIDGE_HOST_PORT}`, 'tcp:10088']);
    forwarded = true;

    const kernelHealth = await waitForHealth(KERNEL_HOST_PORT, '/api/health');
    record('kernel_health', kernelHealth.status === 200, kernelHealth.json ?? kernelHealth.text.slice(0, 160));

    const bridgeHealth = await waitForHealth(BRIDGE_HOST_PORT, '/health');
    record('bridge_health', bridgeHealth.status === 200 && bridgeHealth.json?.ok === true, bridgeHealth.json);

    const debugInfo = await httpJson(BRIDGE_HOST_PORT, 'GET', '/debug/info');
    record('bridge_debug_info', debugInfo.status === 200 && debugInfo.json?.debug === true, {
      status: debugInfo.status,
      versionName: debugInfo.json?.versionName,
      versionCode: debugInfo.json?.versionCode,
      sandboxInstalled: debugInfo.json?.sandboxInstalled,
    });

    const unauthBridge = await httpJson(BRIDGE_HOST_PORT, 'GET', '/browser/status');
    record('bridge_auth_fail_closed', unauthBridge.status === 401, { status: unauthBridge.status });

    // 1. Shell (PRoot Alpine)
    const sbStatus = await httpJson(KERNEL_HOST_PORT, 'GET', '/api/android/sandbox/status');
    record('shell_sandbox_status', sbStatus.status === 200 && sbStatus.json?.installed === true, {
      installed: sbStatus.json?.installed,
      enabled: sbStatus.json?.enabled,
      alpineVersion: sbStatus.json?.alpineVersion,
    });

    const sbExec = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/sandbox/exec', {
      command: 'uname -m && cat /etc/alpine-release',
      timeoutSecs: 20,
    });
    const sbOut = String(sbExec.json?.stdout ?? '');
    record(
      'shell_proot_exec',
      sbExec.status === 200 && sbExec.json?.ok === true && sbOut.includes('aarch64') && sbOut.includes('3.21.3'),
      { status: sbExec.status, shellMode: sbExec.json?.shellMode, durationMs: sbExec.json?.durationMs, stdout: sbOut.trim() },
    );

    // 2. Local Storage
    const stPolicy = await httpJson(KERNEL_HOST_PORT, 'GET', '/api/android/storage-policy');
    record('storage_policy', stPolicy.status === 200 && stPolicy.json?.ok !== false, {
      status: stPolicy.status,
      readOnlyByDefault: stPolicy.json?.readOnlyByDefault ?? stPolicy.json?.config?.readOnlyByDefault,
    });

    const stUsage = await httpJson(KERNEL_HOST_PORT, 'GET', '/api/android/storage/usage');
    record('storage_usage', stUsage.status === 200 && stUsage.json?.ok === true, {
      status: stUsage.status,
      workspaceBytes: stUsage.json?.workspaceBytes,
    });

    const stDeny = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/storage/list', {
      path: '/storage/emulated/0/Android/data',
    });
    record('storage_restricted_deny', stDeny.status === 403, { status: stDeny.status, error: stDeny.json?.error });

    // 3. Control App (A11y + PDP)
    const a11yStatus = await httpJson(KERNEL_HOST_PORT, 'GET', '/api/android/a11y/status');
    const a11yConnected = Boolean(a11yStatus.json?.connected);
    record('control_a11y_status', a11yStatus.status === 200, {
      connected: a11yConnected,
      shizukuReady: a11yStatus.json?.shizukuReady,
    });

    const alipayDeny = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/a11y/action', {
      action: 'click',
      packageName: 'com.eg.android.AlipayGphone',
      x: 100,
      y: 100,
    });
    record('control_payment_hard_deny', alipayDeny.status === 403, { status: alipayDeny.status, error: alipayDeny.json?.error ?? alipayDeny.json?.reason });

    const badAction = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/a11y/action', {
      action: 'rm_rf',
    });
    record('control_unknown_action_reject', badAction.status === 400, { status: badAction.status, error: badAction.json?.error ?? badAction.json?.reason });

    if (a11yConnected) {
      await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/a11y/action', {
        action: 'launch_app',
        packageName: 'com.android.settings',
      });
      await new Promise((r) => setTimeout(r, 1200));
      const obs = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/a11y/action', { action: 'observe_tree' });
      const shot = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/a11y/action', { action: 'screenshot' });
      await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/a11y/action', { action: 'global_action', key: 'home' });
      record('control_a11y_live_roundtrip', obs.status === 200 && shot.status === 200, {
        nodes: obs.json?.nodeCount ?? obs.json?.nodes?.length,
        screenshotBytes: String(shot.json?.screenshotBase64 ?? shot.json?.screenshotJpegBase64 ?? '').length,
      });
    } else {
      record('control_a11y_live_roundtrip', true, 'skipped (accessibility service not enabled on device)');
    }

    // 4. Browser Search
    const brStatus = await httpJson(KERNEL_HOST_PORT, 'GET', '/api/android/browser/status');
    record('browser_status', brStatus.status === 200 && brStatus.json?.ok === true, {
      tabCount: brStatus.json?.tabCount,
    });

    const brSearch = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/browser/search', {
      query: 'Rust programming language',
      engine: 'bing',
      maxResults: 5,
    }, {}, 40_000);
    record(
      'browser_search_bing',
      brSearch.status === 200 && brSearch.json?.ok === true && Number(brSearch.json?.resultsCount ?? 0) >= 1,
      { status: brSearch.status, resultsCount: brSearch.json?.resultsCount },
    );

    const brNav = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/browser/op', {
      action: 'navigate',
      url: 'https://example.com',
    }, {}, 40_000);
    const brRead = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/browser/op', { action: 'get_readable' }, {}, 20_000);
    const brText = String(brRead.json?.text ?? '');
    record(
      'browser_navigate_readable',
      brNav.status === 200 && brRead.status === 200 && (brText.includes('Example Domain') || brText.includes('documentation examples')),
      { url: brRead.json?.url, title: brRead.json?.title, textLen: brText.length },
    );

    const brShot = await httpJson(KERNEL_HOST_PORT, 'POST', '/api/android/browser/op', { action: 'screenshot' }, {}, 20_000);
    const shotB64 = String(brShot.json?.screenshotBase64 ?? brShot.json?.screenshotJpegBase64 ?? '');
    record('browser_screenshot', brShot.status === 200 && shotB64.length > 500, { bytes: shotB64.length });

    // Capture device screenshot & check crash logcat
    adb(serial, ['shell', 'am', 'start', '-n', `${PKG}/.MainActivity`]);
    await new Promise((r) => setTimeout(r, 800));
    const png = adb(serial, ['exec-out', 'screencap', '-p'], { binary: true });
    const screenPath = path.join(opts.out, 'screen.png');
    fs.writeFileSync(screenPath, png);
    record('device_screenshot', png.length > 1000, { screenPath, bytes: png.length });

    const crashLog = adb(serial, ['logcat', '-d', '-b', 'crash']);
    const hasFatal = crashLog.includes(`Process: ${PKG}`) || crashLog.includes('FATAL EXCEPTION');
    record('crash_free_logcat', !hasFatal, { hasFatal });

    const allOk = checks.every((c) => c.ok);
    const receipt = {
      ok: allOk,
      serial,
      timestamp: new Date().toISOString(),
      outDir: opts.out,
      checks,
    };
    const receiptPath = path.join(opts.out, 'e2e-receipt.json');
    fs.writeFileSync(receiptPath, `${JSON.stringify(receipt, null, 2)}\n`);
    console.log(JSON.stringify({ OVERALL_E2E_OK: allOk, receiptPath, passed: checks.filter((c) => c.ok).length, total: checks.length }));
    process.exitCode = allOk ? 0 : 1;
  } finally {
    if (forwarded) {
      try { adb(serial, ['forward', '--remove', `tcp:${KERNEL_HOST_PORT}`]); } catch { /* ignore */ }
      try { adb(serial, ['forward', '--remove', `tcp:${BRIDGE_HOST_PORT}`]); } catch { /* ignore */ }
    }
  }
}

main().catch((err) => {
  console.error('E2E_FATAL:', err);
  process.exit(1);
});
