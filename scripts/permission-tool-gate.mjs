#!/usr/bin/env node
// Hard Git & CI blacklist gate for handwritten permission / tool-routing logic (G11 + G1).
//
// Mirrors `crates/ha-compile-gate/src/lib.rs` (comment + `#[cfg(test)]` stripping) and
// additionally asserts that the compile-time G11 gates themselves have not been removed.
//
// Usage:
//   node scripts/permission-tool-gate.mjs --staged
//   node scripts/permission-tool-gate.mjs --base origin/main
//   node scripts/permission-tool-gate.mjs --all
//   node scripts/permission-tool-gate.mjs --files a.rs,b.rs

import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const SCRIPT_REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');

const REQUIRED_COMPILE_GATE_FILES = [
  'crates/ha-compile-gate/src/lib.rs',
  'crates/ha-runtime/build.rs',
  'crates/ha-plugins/build.rs',
  'crates/ha-server/build.rs',
  'crates/ha-operators/build.rs',
  'mini-daemon/crates/mini-config/src/gate_scanner.rs',
  'mini-daemon/crates/mini-config/build.rs',
  'mini-daemon/crates/mini-operators/build.rs',
  'mini-daemon/crates/mini-store/build.rs',
  'mini-daemon/crates/mini-rollback/build.rs',
  'mini-daemon/crates/mini-skeleton/build.rs',
  'mini-daemon/plugins/common/build.rs',
  'mini-daemon/plugins/plugin-agy/build.rs',
  'mini-daemon/plugins/plugin-browser/build.rs',
  'mini-daemon/plugins/plugin-cua/build.rs',
  'mini-daemon/plugins/plugin-http-llm/build.rs',
  'mini-daemon/plugins/plugin-mcp/build.rs',
  'mini-daemon/plugins/plugin-patrol/build.rs',
  'mini-daemon/plugins/plugin-qqbot/build.rs',
  'mini-daemon/plugins/plugin-zterm/build.rs',
];

const SCAN_ROOTS = [
  'crates/ha-runtime/src',
  'crates/ha-plugins/src',
  'crates/ha-server/src',
  'crates/ha-operators/src',
  'mini-daemon/crates/mini-config/src',
  'mini-daemon/crates/mini-operators/src',
  'mini-daemon/crates/mini-store/src',
  'mini-daemon/crates/mini-rollback/src',
  'mini-daemon/crates/mini-skeleton/src',
  'mini-daemon/plugins',
];

export function normalizeRel(rel) {
  return String(rel || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
}

export function stripCommentsAndCfgTest(src) {
  let out = '';
  let i = 0;
  let blockDepth = 0;
  let inLineComment = false;
  let inString = false;
  let escaped = false;
  const len = src.length;

  while (i < len) {
    const ch = src[i];
    const next = i + 1 < len ? src[i + 1] : '';
    if (inLineComment) {
      if (ch === '\n') {
        inLineComment = false;
        out += '\n';
      }
      i += 1;
      continue;
    }
    if (blockDepth > 0) {
      if (ch === '/' && next === '*') {
        blockDepth += 1;
        i += 2;
        continue;
      }
      if (ch === '*' && next === '/') {
        blockDepth -= 1;
        i += 2;
        continue;
      }
      out += ch === '\n' ? '\n' : ' ';
      i += 1;
      continue;
    }
    if (inString) {
      out += ch;
      if (escaped) {
        escaped = false;
      } else if (ch === '\\') {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      i += 1;
      continue;
    }
    if (ch === '/' && next === '/') {
      inLineComment = true;
      i += 2;
      continue;
    }
    if (ch === '/' && next === '*') {
      blockDepth = 1;
      i += 2;
      continue;
    }
    if (ch === '"') {
      inString = true;
      out += ch;
      i += 1;
      continue;
    }
    out += ch;
    i += 1;
  }

  const prod = [];
  for (const line of out.split(/\r?\n/)) {
    if (line.trimStart().startsWith('#[cfg(test)]')) break;
    prod.push(line);
  }
  return prod.join('\n');
}

function collectStatementWindow(lines, startIdx, maxLines) {
  let buf = '';
  const end = Math.min(startIdx + maxLines, lines.length);
  for (let i = startIdx; i < end; i += 1) {
    buf += `${lines[i]} `;
    if (lines[i].includes(';')) break;
  }
  return buf;
}

function compactWs(s) {
  return s.replace(/\s+/g, '');
}

const G11A_PATTERNS = [
  ['call.name=="', 'call.name == "..."'],
  ['call.name!="', 'call.name != "..."'],
  ['tool_name=="', 'tool_name == "..."'],
  ['tool_name!="', 'tool_name != "..."'],
  ['op_name=="', 'op_name == "..."'],
  ['op_name!="', 'op_name != "..."'],
  ['row.name=="', 'row.name == "..."'],
  ['row.name!="', 'row.name != "..."'],
  ['matchcall.name.as_str()', 'match call.name.as_str()'],
  ['matchctx.call.name.as_str()', 'match ctx.call.name.as_str()'],
  ['matchtool_name.as_str()', 'match tool_name.as_str()'],
  ['matchop_name.as_str()', 'match op_name.as_str()'],
  ['matches!(call.name', 'matches!(call.name, ...)'],
  ['matches!(ctx.call.name', 'matches!(ctx.call.name, ...)'],
  ['matches!(tool_name', 'matches!(tool_name, ...)'],
  ['matches!(op_name', 'matches!(op_name, ...)'],
];

const G11B_PATTERNS = [
  ['allowed_roots', 'allowed_roots'],
  ['".ssh"', '".ssh"'],
  ['".aws"', '".aws"'],
  ['".gnupg"', '".gnupg"'],
  ['"~/.ssh"', '"~/.ssh"'],
  ['"~/.aws"', '"~/.aws"'],
  ['"~/.gnupg"', '"~/.gnupg"'],
  ['拒绝越界路径', '拒绝越界路径'],
  ['仅允许工作区', '仅允许工作区'],
];

const G11C_LINE_PATTERNS = [
  ['letis_ceo=', 'let is_ceo = ...'],
  ['letis_explicit=', 'let is_explicit = ...'],
  ['letis_orchestrator=', 'let is_orchestrator = ...'],
  ['is_tech_master_role(', 'is_tech_master_role(...)'],
  ['RoleSurfaceMask::', 'RoleSurfaceMask::...'],
];

const G11C_WINDOW_PATTERNS = [
  ['==ConsoleAgentRole::', '== ConsoleAgentRole::...'],
  ['!=ConsoleAgentRole::', '!= ConsoleAgentRole::...'],
  ['==ha_types::ConsoleAgentRole::', '== ha_types::ConsoleAgentRole::...'],
  ['!=ha_types::ConsoleAgentRole::', '!= ha_types::ConsoleAgentRole::...'],
  ['==Some(SubagentRole::', '== Some(SubagentRole::...)'],
  ['!=Some(SubagentRole::', '!= Some(SubagentRole::...)'],
  ['==Some(ha_types::SubagentRole::', '== Some(ha_types::SubagentRole::...)'],
  ['!=Some(ha_types::SubagentRole::', '!= Some(ha_types::SubagentRole::...)'],
];

export function verifyCompileGateIntegrity(root = SCRIPT_REPO_ROOT) {
  const failures = [];
  for (const rel of REQUIRED_COMPILE_GATE_FILES) {
    const abs = resolve(root, rel);
    if (!existsSync(abs)) {
      failures.push(`[G11-INTEGRITY] missing compile gate file: ${rel}`);
      continue;
    }
    const text = readFileSync(abs, 'utf8');
    if (rel === 'crates/ha-compile-gate/src/lib.rs') {
      for (const fnName of [
        'contains_handwritten_tool_name_branch',
        'contains_handwritten_path_permission_bypass',
        'contains_handwritten_role_permission_branch',
      ]) {
        if (!text.includes(`pub fn ${fnName}`)) {
          failures.push(`[G11-INTEGRITY] ${rel}: missing scanner function \`${fnName}\``);
        }
      }
    } else if (rel === 'mini-daemon/crates/mini-config/src/gate_scanner.rs') {
      if (!text.includes('fn contains_manual_table_scan')) {
        failures.push(`[G11-INTEGRITY] ${rel}: missing scanner function \`contains_manual_table_scan\``);
      }
    } else if (rel.startsWith('mini-daemon/') && rel.endsWith('/build.rs')) {
      if (!text.includes('enforce_crate_gate')) {
        failures.push(`[G11-INTEGRITY] ${rel}: missing \`enforce_crate_gate\` enforcement`);
      }
    } else if (!text.includes('COMPILE_GATE_VIOLATION [G11]')) {
      failures.push(`[G11-INTEGRITY] ${rel}: missing \`COMPILE_GATE_VIOLATION [G11]\` enforcement`);
    }
  }
  return failures;
}

export function scanRustFile(relPath, content) {
  const rel = normalizeRel(relPath);
  if (
    !rel.endsWith('.rs') ||
    rel.includes('/tests/') ||
    rel.endsWith('/tests.rs') ||
    rel.endsWith('_tests.rs') ||
    rel.endsWith('/build.rs') ||
    rel.endsWith('/gate_scanner.rs')
  ) {
    return [];
  }
  const inRuntime = rel.startsWith('crates/ha-runtime/src/');
  const inRuntimeDispatch = rel.startsWith('crates/ha-runtime/src/dispatch/');
  const inPlugins = rel.startsWith('crates/ha-plugins/src/');
  const inServer = rel.startsWith('crates/ha-server/src/');
  const inOps = rel.startsWith('crates/ha-operators/src/');
  const inOpsToolOps = rel.startsWith('crates/ha-operators/src/tool_ops/');
  const inMiniAll =
    rel.startsWith('mini-daemon/crates/') || rel.startsWith('mini-daemon/plugins/');
  const inMiniSkeletonOrPlugins =
    rel.startsWith('mini-daemon/crates/mini-skeleton/src/') ||
    rel.startsWith('mini-daemon/plugins/');
  if (!inRuntime && !inPlugins && !inServer && !inOps && !inMiniAll) {
    return [];
  }

  const violations = [];
  const prod = stripCommentsAndCfgTest(content);
  const lines = prod.split(/\r?\n/);

  for (let idx = 0; idx < lines.length; idx += 1) {
    const line = lines[idx];
    const lineNo = idx + 1;

    // G1: forbid manual table scans in any scanned crate.
    // Legacy crates/ha-* retain the original `_TABLE` + find/find_map/any contract so
    // frozen legacy chips are not retroactively broken; mini-daemon enforces the expanded rule set.
    if (inMiniAll) {
      if (
        line.includes('_TABLE') ||
        line.includes('_RULES') ||
        line.includes('_PERMISSIONS') ||
        line.includes('_TRANSITIONS')
      ) {
        const compactWin = compactWs(collectStatementWindow(lines, idx, 4));
        let hasManualScan = false;
        for (const suffix of ['_TABLE', '_RULES', '_PERMISSIONS', '_TRANSITIONS']) {
          for (const meth of [
            '.iter().find(',
            '.iter().find_map(',
            '.iter().any(',
            '.iter().position(',
            '.iter().filter(',
          ]) {
            if (compactWin.includes(`${suffix}${meth}`)) {
              hasManualScan = true;
              break;
            }
          }
          if (hasManualScan) break;
        }
        if (hasManualScan) {
          violations.push(
            `[G1] ${rel}:${lineNo}: manual table scan is forbidden; use appsdk_table_engine::find_rule.`,
          );
        }
      }
    } else if (line.includes('_TABLE')) {
      const compactWin = compactWs(collectStatementWindow(lines, idx, 4));
      if (
        compactWin.includes('_TABLE.iter().find(') ||
        compactWin.includes('_TABLE.iter().find_map(') ||
        compactWin.includes('_TABLE.iter().any(')
      ) {
        violations.push(
          `[G1] ${rel}:${lineNo}: manual table scan is forbidden; use appsdk_table_engine::find_rule.`,
        );
      }
    }

    // G11a: runtime, plugins, server, operators/tool_ops, mini-skeleton, and mini-daemon plugins
    if (inRuntime || inPlugins || inServer || inOpsToolOps || inMiniSkeletonOrPlugins) {
      const win = collectStatementWindow(lines, idx, 3);
      const compactWin = compactWs(win);
      for (const [pat, label] of G11A_PATTERNS) {
        if (compactWin.includes(pat)) {
          violations.push(
            `[G11a] ${rel}:${lineNo}: handwritten tool-name branch \`${label}\` is forbidden; use ha_operators::fsm::tool_permission_policy_op tables.`,
          );
          break;
        }
      }
    }

    // G11b: runtime, plugins, server, mini-skeleton, and mini-daemon plugins
    // (excludes mini-operators which owns the canonical sensitive-path permission gate operator)
    if (inRuntime || inPlugins || inServer || inMiniSkeletonOrPlugins) {
      for (const [pat, label] of G11B_PATTERNS) {
        if (line.includes(pat)) {
          violations.push(
            `[G11b] ${rel}:${lineNo}: handwritten path/permission bypass \`${label}\` is forbidden; use unified S5ToolSandboxPlan / check_read_path_boundary.`,
          );
          break;
        }
      }
    }

    // G11c: runtime/dispatch, plugins, server, mini-skeleton, and mini-daemon plugins
    if (inRuntimeDispatch || inPlugins || inServer || inMiniSkeletonOrPlugins) {
      const compactLine = compactWs(line);
      let hit = '';
      for (const [pat, label] of G11C_LINE_PATTERNS) {
        if (compactLine.includes(pat)) {
          hit = label;
          break;
        }
      }
      if (!hit) {
        const compactWin = compactWs(collectStatementWindow(lines, idx, 3));
        for (const [pat, label] of G11C_WINDOW_PATTERNS) {
          if (compactWin.includes(pat)) {
            hit = label;
            break;
          }
        }
        if (
          !hit &&
          compactWin.includes('matches!(') &&
          (compactWin.includes('ConsoleAgentRole::') || compactWin.includes('SubagentRole::'))
        ) {
          hit = 'matches!(..., ConsoleAgentRole/SubagentRole::...)';
        }
      }
      if (hit) {
        violations.push(
          `[G11c] ${rel}:${lineNo}: handwritten role/permission branch \`${hit}\` is forbidden; query TOOL_CAPABILITY_PERMISSION_TABLE or domain PDP table.`,
        );
      }
    }
  }
  return violations;
}

function walkRustFiles(dirAbs, root, out = []) {
  if (!existsSync(dirAbs)) return out;
  for (const name of readdirSync(dirAbs)) {
    if (name === 'target' || name === 'node_modules' || name.startsWith('.')) continue;
    const full = resolve(dirAbs, name);
    const st = statSync(full);
    if (st.isDirectory()) {
      walkRustFiles(full, root, out);
    } else if (name.endsWith('.rs')) {
      out.push(normalizeRel(relative(root, full)));
    }
  }
  return out;
}

function collectTargetFiles(root, opts) {
  if (opts.files.length > 0) {
    return Array.from(new Set(opts.files.map(normalizeRel).filter(Boolean)));
  }
  if (opts.all) {
    const out = [];
    for (const relRoot of SCAN_ROOTS) walkRustFiles(resolve(root, relRoot), root, out);
    return out.sort();
  }
  const diffArgs = opts.base
    ? ['diff', '--name-only', '--diff-filter=ACMR', `${opts.base}...HEAD`]
    : ['diff', '--cached', '--name-only', '--diff-filter=ACMR'];
  const res = spawnSync('git', diffArgs, { cwd: root, encoding: 'utf8' });
  if (res.status !== 0 || !res.stdout) return [];
  return Array.from(new Set(res.stdout.split('\n').map(normalizeRel).filter(Boolean)));
}

function readCandidateContent(root, rel, staged) {
  if (staged) {
    const show = spawnSync('git', ['show', `:${rel}`], { cwd: root, encoding: 'utf8' });
    if (show.status === 0) return show.stdout;
  }
  const abs = resolve(root, rel);
  if (!existsSync(abs)) return null;
  return readFileSync(abs, 'utf8');
}

export function runPermissionToolGate({
  root = SCRIPT_REPO_ROOT,
  staged = false,
  base = '',
  all = false,
  files = [],
  skipIntegrity = false,
} = {}) {
  const violations = skipIntegrity ? [] : verifyCompileGateIntegrity(root);
  const targets = collectTargetFiles(root, { staged, base, all, files });
  const useStagedIndex = staged && files.length === 0 && !base && !all;
  for (const rel of targets) {
    const content = readCandidateContent(root, rel, useStagedIndex);
    if (content === null) continue;
    violations.push(...scanRustFile(rel, content));
  }
  return { ok: violations.length === 0, scannedCount: targets.length, violations };
}

function parseCliArgs(argv) {
  const opts = { root: process.cwd(), staged: false, base: '', all: false, files: [], skipIntegrity: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--root' && argv[i + 1]) opts.root = resolve(argv[++i]);
    else if (arg === '--staged') opts.staged = true;
    else if (arg === '--all') opts.all = true;
    else if (arg === '--base' && argv[i + 1]) opts.base = argv[++i];
    else if (arg === '--files' && argv[i + 1]) {
      opts.files = argv[++i].split(',').map((s) => s.trim()).filter(Boolean);
    } else if (arg === '--skip-integrity') {
      opts.skipIntegrity = true;
    }
  }
  return opts;
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  const opts = parseCliArgs(process.argv.slice(2));
  const result = runPermissionToolGate(opts);
  if (!result.ok) {
    console.error(`[permission-tool-gate] BLOCKED: ${result.violations.length} violation(s):`);
    for (const v of result.violations) console.error(`  - ${v}`);
    process.exit(1);
  }
  console.log(`[permission-tool-gate] ok (${result.scannedCount} file(s) scanned)`);
}
