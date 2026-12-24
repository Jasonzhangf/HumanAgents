#!/usr/bin/env node
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const globalBin = join(homedir(), '.local/bin/chip-netlist');
const fallbackTool = join(root, 'scripts/tools/chip-netlist.py');
const tool = process.env.CHIP_NETLIST_PATH || (existsSync(globalBin) ? globalBin : fallbackTool);
if (!existsSync(tool)) {
  console.error(`chip-netlist tool not found: ${tool} (set CHIP_NETLIST_PATH)`);
  process.exit(1);
}

function runTool(args) {
  const result = spawnSync('python3', [tool, ...args, '--root', root], {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.status !== 0) {
    console.error(`chip-netlist ${args.join(' ')} failed (${result.status})`);
    console.error(result.stderr || result.stdout);
    process.exit(1);
  }
  return result.stdout;
}

function normalize(text) {
  return `${text
    .replace(/\r\n/g, '\n')
    .replace(/^- Repo: .*$/m, '- Repo: .')
    .trimEnd()}\n`;
}

const checks = [
  {
    file: 'docs/chip-netlist.md',
    generated: runTool(['table']),
  },
  {
    file: 'docs/chip-diagrams.md',
    generated: runTool(['render', '--view', 'all']),
  },
];

let failed = false;
for (const check of checks) {
  const path = join(root, check.file);
  const current = existsSync(path) ? readFileSync(path, 'utf8') : '';
  if (normalize(current) !== normalize(check.generated)) {
    console.error(`[chip-docs-drift] ${check.file} is stale; regenerate with scripts/check-chip-docs-drift.mjs --write`);
    failed = true;
  }
}
if (process.argv.includes('--write')) {
  for (const check of checks) {
    const { writeFileSync } = await import('node:fs');
    writeFileSync(join(root, check.file), normalize(check.generated));
  }
  console.log('[chip-docs-drift] wrote docs/chip-netlist.md and docs/chip-diagrams.md');
  process.exit(0);
}
if (failed) process.exit(1);
console.log('[chip-docs-drift] docs/chip-netlist.md and docs/chip-diagrams.md are in sync');
