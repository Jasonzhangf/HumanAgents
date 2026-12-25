#!/usr/bin/env node
// Builds the React UI into docs/ui/v3 and stamps a content-derived 16-hex buildId into
// index.html + ui-version.json (bundleAssets manifest with byte sizes).
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';
import { build } from 'vite';

const WEB_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const ROOT = resolve(WEB_DIR, '..');
const OUT_DIR = join(ROOT, 'docs/ui/v3');
const MANIFEST = 'ui-version.json';

function listFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFiles(full));
    else if (entry.isFile()) out.push(full);
  }
  return out;
}

const toRel = (full) => relative(OUT_DIR, full).split(sep).join('/');

await build({ root: WEB_DIR, configFile: join(WEB_DIR, 'vite.config.ts'), logLevel: 'info' });

const beforeFiles = listFiles(OUT_DIR).map(toRel).sort();
const hash = createHash('sha256');
for (const rel of beforeFiles) {
  if (rel === MANIFEST) continue;
  hash.update(rel);
  hash.update(':');
  hash.update(readFileSync(join(OUT_DIR, rel)));
  hash.update('\n');
}
const buildId = hash.digest('hex').slice(0, 16);

const indexHtmlPath = join(OUT_DIR, 'index.html');
const template = readFileSync(indexHtmlPath, 'utf8');
if (!template.includes('__HA_UI_BUILD_ID__')) {
  throw new Error('index.html must retain the __HA_UI_BUILD_ID__ placeholder');
}
writeFileSync(indexHtmlPath, template.replaceAll('__HA_UI_BUILD_ID__', buildId));

const files = listFiles(OUT_DIR).map(toRel).sort().filter((rel) => rel !== MANIFEST);
const bundleAssets = {};
let totalGzip = 0;
for (const rel of files) {
  const bytes = statSync(join(OUT_DIR, rel)).size;
  bundleAssets[rel] = { bytes };
  totalGzip += gzipSync(readFileSync(join(OUT_DIR, rel))).length;
}
writeFileSync(
  join(OUT_DIR, MANIFEST),
  `${JSON.stringify(
    {
      uiVersion: '2.1.0-react',
      apiVersion: '1.1.0',
      compatibleApiRange: '>=1.0.0 <2.0.0',
      buildId,
      variant: 'next',
      bundleAssets,
    },
    null,
    2,
  )}\n`,
);
console.log(
  `[web-build] buildId=${buildId} files=${files.length} gzipTotal=${(totalGzip / 1024).toFixed(1)}KB -> ${OUT_DIR}`,
);
