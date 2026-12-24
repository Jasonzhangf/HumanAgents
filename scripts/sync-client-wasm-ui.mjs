#!/usr/bin/env node
/**
 * Syncs and verifies the Pure-Rust WebAssembly UI V2 offline first-screen bundle
 * (`docs/ui/v2/{index.html, styles.css, ha_ui.wasm, ui-version.json}`) across Web (`/v2/`),
 * macOS, iOS, Android, and HarmonyOS host target directories without modifying V1 (`docs/ui/`).
 *
 * Usage:
 *   node scripts/sync-client-wasm-ui.mjs --check
 *   node scripts/sync-client-wasm-ui.mjs --write-manifest
 *   node scripts/sync-client-wasm-ui.mjs --dest /path/to/bundle/OfflineUI
 */

import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';

const ROOT = path.resolve(import.meta.dirname, '..');
const UI_V2_DIR = path.join(ROOT, 'docs', 'ui', 'v2');
const CORE_ASSETS = ['index.html', 'styles.css', 'ha_ui.wasm'];
const UI_BUILD_PLACEHOLDER = '__HA_UI_BUILD_ID__';
const UI_BUILD_META_RE = /<meta\s+name=["']ha-ui-build-id["']\s+content=["'][^"']*["']\s*\/?>/i;

export function normalizeIndexForBuildHash(raw) {
  if (!UI_BUILD_META_RE.test(raw)) return raw;
  return raw.replace(UI_BUILD_META_RE, `<meta name="ha-ui-build-id" content="${UI_BUILD_PLACEHOLDER}" />`);
}

export function injectIndexBuildId(raw, buildId) {
  const tag = `<meta name="ha-ui-build-id" content="${buildId}" />`;
  if (UI_BUILD_META_RE.test(raw)) return raw.replace(UI_BUILD_META_RE, tag);
  return raw.replace(/(<meta\s+charset=["'][^"']+["']\s*\/?>)/i, `$1\n  ${tag}`);
}

function statAsset(filePath) {
  return {
    bytes: fs.statSync(filePath).size,
  };
}

function walkFiles(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) walkFiles(full, out);
    else out.push(full);
  }
  return out;
}

export function computeWasmUiBundleReport(rootDir = ROOT) {
  const uiDir = path.join(rootDir, 'docs', 'ui', 'v2');
  const allFiles = walkFiles(uiDir).map((f) => path.relative(uiDir, f).split(path.sep).join('/'));
  const strayJs = allFiles.filter((f) => f.endsWith('.js') || f.endsWith('.mjs'));
  if (strayJs.length > 0) {
    throw new Error(`docs/ui/v2 must contain zero handwritten JS files; found: ${strayJs.join(', ')}`);
  }

  const assets = {};
  for (const rel of CORE_ASSETS) {
    const full = path.join(uiDir, rel);
    if (!fs.existsSync(full)) {
      throw new Error(`missing required UI V2 WASM bundle file: docs/ui/v2/${rel}`);
    }
    assets[rel] = statAsset(full);
  }

  const wasmBytes = assets['ha_ui.wasm'].bytes;
  if (wasmBytes < 50_000) {
    throw new Error(`docs/ui/v2/ha_ui.wasm (${wasmBytes}B) is unexpectedly truncated (<50KB)`);
  }

  const versionFile = path.join(uiDir, 'ui-version.json');
  if (!fs.existsSync(versionFile)) {
    throw new Error('missing docs/ui/v2/ui-version.json');
  }
  const versionMeta = JSON.parse(fs.readFileSync(versionFile, 'utf8'));
  const hash = crypto.createHash('sha256');
  for (const rel of CORE_ASSETS) {
    hash.update(rel);
    hash.update('\0');
    const raw = fs.readFileSync(path.join(uiDir, rel));
    if (rel === 'index.html') {
      const normalized = normalizeIndexForBuildHash(raw.toString('utf8'));
      const meta = normalized.match(new RegExp(`<meta name="ha-ui-build-id" content="([^"]+)" />`));
      if (!meta || meta[1] !== UI_BUILD_PLACEHOLDER) {
        throw new Error('docs/ui/v2/index.html must declare <meta name="ha-ui-build-id" content="__HA_UI_BUILD_ID__" /> placeholder');
      }
      hash.update(normalized);
    } else {
      hash.update(raw);
    }
  }
  return {
    uiVersion: versionMeta.uiVersion,
    apiVersion: versionMeta.apiVersion,
    compatibleApiRange: versionMeta.compatibleApiRange,
    buildId: hash.digest('hex').slice(0, 16),
    assets,
  };
}

export function syncBundleToDirectory(destDir, rootDir = ROOT) {
  const report = computeWasmUiBundleReport(rootDir);
  const uiDir = path.join(rootDir, 'docs', 'ui', 'v2');
  fs.mkdirSync(destDir, { recursive: true });
  for (const rel of [...CORE_ASSETS, 'ui-version.json']) {
    fs.copyFileSync(path.join(uiDir, rel), path.join(destDir, rel));
  }
  return report;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const args = process.argv.slice(2);
  const report = computeWasmUiBundleReport(ROOT);
  const destIdx = args.indexOf('--dest');
  if (destIdx >= 0 && args[destIdx + 1]) {
    const target = path.resolve(args[destIdx + 1]);
    syncBundleToDirectory(target, ROOT);
    console.log(JSON.stringify({ ok: true, syncedTo: target, ...report }, null, 2));
  } else if (args.includes('--write-manifest')) {
    const indexHtmlPath = path.join(UI_V2_DIR, 'index.html');
    const versionPath = path.join(UI_V2_DIR, 'ui-version.json');
    const current = JSON.parse(fs.readFileSync(versionPath, 'utf8'));
    const rawIndex = fs.readFileSync(indexHtmlPath, 'utf8');
    fs.writeFileSync(indexHtmlPath, injectIndexBuildId(rawIndex, report.buildId), 'utf8');
    const updatedReport = computeWasmUiBundleReport(ROOT);
    const next = {
      uiVersion: current.uiVersion || '2.0.0-wasm',
      apiVersion: current.apiVersion || '1.1.0',
      compatibleApiRange: current.compatibleApiRange || '>=1.0.0 <2.0.0',
      buildId: updatedReport.buildId,
      bundleAssets: updatedReport.assets,
    };
    fs.writeFileSync(versionPath, `${JSON.stringify(next, null, 2)}\n`, 'utf8');
    console.log(JSON.stringify({ ok: true, updated: 'docs/ui/v2/ui-version.json', ...updatedReport }, null, 2));
  } else {
    console.log(JSON.stringify({ ok: true, mode: 'check', ...report }, null, 2));
  }
}
