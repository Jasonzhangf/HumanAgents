#!/usr/bin/env node
// Regenerates the read-only TypeScript contract under `web/src/contract/generated`
// from the Rust `ha-types` definitions that opt into `ts-rs` behind the `ts-export` feature.
//
//   node scripts/ts-contract-export.mjs     # export bindings
//
// Drift is checked by `pnpm run verify:contract` (re-export + `git diff --exit-code`).

import { execFileSync } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const OUT_DIR = join(ROOT, 'web', 'src', 'contract', 'generated');

mkdirSync(OUT_DIR, { recursive: true });

execFileSync(
  'cargo',
  ['test', '-p', 'ha-types', '--features', 'ts-export', 'export_bindings'],
  {
    cwd: ROOT,
    stdio: 'inherit',
    env: { ...process.env, TS_RS_EXPORT_DIR: OUT_DIR },
  },
);
console.log(`[contract] exported TypeScript bindings to ${OUT_DIR}`);