import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync, realpathSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { decide } from './table-engine.mjs';

function parseArgs(argv) {
  const opts = {
    mode: 'affected',
    base: process.env.CI_BASE_REF || null,
    projectRoot: process.cwd(),
    files: null,
    withRcc: false,
    dryRun: false,
    help: false,
    legacy: false,
    platform: 'all',
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--full' || arg === '--release') opts.mode = 'full';
    else if (arg === '--legacy') opts.legacy = true;
    else if (arg === '--mode' && argv[i + 1]) opts.mode = argv[++i];
    else if (arg === '--base' && argv[i + 1]) opts.base = argv[++i];
    else if (arg === '--project-root' && argv[i + 1]) opts.projectRoot = argv[++i];
    else if (arg === '--files' && argv[i + 1]) opts.files = argv[++i].split(',').map((s) => s.trim()).filter(Boolean);
    else if (arg === '--with-rcc') opts.withRcc = true;
    else if (arg === '--dry-run') opts.dryRun = true;
    else if (arg === '--platform' && argv[i + 1]) opts.platform = argv[++i];
    else if (arg === '--help' || arg === '-h') opts.help = true;
  }
  opts.projectRoot = resolve(opts.projectRoot);
  return opts;
}

function gitLinesStrict(projectRoot, args) {
  const out = execFileSync('git', args, { cwd: projectRoot, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
  return out.split('\n').map((s) => s.trim()).filter(Boolean);
}

function detectChangedFiles(projectRoot, baseRef) {
  try {
    gitLinesStrict(projectRoot, ['rev-parse', '--is-inside-work-tree']);
  } catch (err) {
    throw new Error(`unable to verify git worktree at ${projectRoot}: ${err.message}`);
  }
  const changed = new Set([
    ...gitLinesStrict(projectRoot, ['diff', '--name-only', 'HEAD']),
    ...gitLinesStrict(projectRoot, ['ls-files', '--others', '--exclude-standard']),
  ]);
  if (baseRef) {
    try {
      for (const f of gitLinesStrict(projectRoot, ['diff', '--name-only', `${baseRef}...HEAD`])) changed.add(f);
    } catch (err) {
      throw new Error(`unable to diff against base ref "${baseRef}": ${err.message}`);
    }
  }
  if (changed.size === 0) {
    try {
      for (const f of gitLinesStrict(projectRoot, ['diff', '--name-only', 'HEAD~1..HEAD'])) changed.add(f);
    } catch (err) {
      throw new Error(`unable to determine changed files from HEAD~1..HEAD: ${err.message}`);
    }
  }
  return Array.from(changed).sort();
}

function findGradleBin() {
  if (process.env.GRADLE_BIN && existsSync(process.env.GRADLE_BIN)) return process.env.GRADLE_BIN;
  const distDir = join(homedir(), '.gradle/wrapper/dists/gradle-8.14.3-bin');
  if (existsSync(distDir)) {
    try {
      const found = execFileSync('find', [distDir, '-name', 'gradle', '-path', '*/bin/gradle'], {
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'ignore'],
      })
        .split('\n')
        .map((s) => s.trim())
        .find(Boolean);
      if (found) return found;
    } catch {
      // fall through to PATH lookup
    }
  }
  try {
    return execFileSync('which', ['gradle'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim() || null;
  } catch {
    return null;
  }
}

function hasCommand(cmd) {
  try {
    execFileSync('which', [cmd], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

function buildAndroidStep(projectRoot) {
  const androidHome = process.env.ANDROID_HOME || join(homedir(), 'Library/Android/sdk');
  const javaHome = process.env.JAVA_HOME || '/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home';
  const gradleBin = findGradleBin();
  if (!gradleBin || !existsSync(androidHome)) {
    return {
      name: 'android:skip',
      skipReason: 'gradle or ANDROID_HOME not found',
    };
  }
  return {
    name: 'android:assembleDebug',
    cmd: gradleBin,
    args: [':app:assembleDebug', '--offline', '--no-daemon', '--console=plain'],
    cwd: join(projectRoot, 'clients/android'),
    env: { ...process.env, ANDROID_HOME: androidHome, JAVA_HOME: javaHome },
  };
}

function buildMacosStep(projectRoot, release) {
  if (!release && !hasCommand('swift')) {
    return { name: 'macos:skip', skipReason: 'swift not found' };
  }
  return {
    name: release ? 'macos:build-release' : 'macos:build',
    cmd: 'swift',
    args: release ? ['build', '-c', 'release'] : ['build'],
    cwd: join(projectRoot, 'clients/macos'),
  };
}

function buildAppsdkVerifyStep(projectRoot) {
  if (!hasCommand('appsdk')) {
    return { name: 'appsdk:skip', skipReason: 'appsdk not found' };
  }
  return {
    name: 'appsdk:verify',
    cmd: 'appsdk',
    args: ['verify', '.'],
    cwd: projectRoot,
  };
}

function findTableAuditTool(projectRoot) {
  const candidates = [
    process.env.TABLE_TOOL_PATH,
    join(projectRoot, 'scripts/tools/table_tool.py'),
    join(homedir(), '.agents/skills/table-driven-architecture/scripts/table_tool.py'),
    join(projectRoot, '.agents/skills/table-driven-architecture/scripts/table_tool.py'),
  ].filter(Boolean);
  return candidates.find((candidate) => existsSync(candidate)) || null;
}

function buildTableAuditStep(projectRoot) {
  const tool = findTableAuditTool(projectRoot);
  if (!tool) {
    return {
      name: 'tableAudit:missing-tool',
      cmd: 'node',
      args: ['-e', "console.error('table_tool.py not found (set TABLE_TOOL_PATH)'); process.exit(1)"],
      cwd: projectRoot,
    };
  }
  return {
    name: 'tableAudit:strict',
    cmd: 'python3',
    args: [tool, 'audit', '--root', '.', '--live', '--check-code', '--strict'],
    cwd: projectRoot,
  };
}

function buildChipDocsDriftStep(projectRoot) {
  return {
    name: 'chipDocsDrift',
    cmd: 'node',
    args: ['scripts/check-chip-docs-drift.mjs'],
    cwd: projectRoot,
  };
}

function buildChipFreezeGateStep(projectRoot, baseRef) {
  // CI always checks a committed candidate range, never an unstaged fallback.
  const args = ['scripts/chip-freeze-gate.mjs', '--base', baseRef || 'HEAD~1'];
  return {
    name: 'chipFreezeGate',
    cmd: 'node',
    args,
    cwd: projectRoot,
  };
}

function deriveCrateReverseDeps() {
  const cratesDir = resolve(fileURLToPath(new URL('..', import.meta.url)), 'crates');
  const manifests = new Map();
  for (const entry of readdirSync(cratesDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const manifest = join(cratesDir, entry.name, 'Cargo.toml');
    if (!existsSync(manifest)) continue;
    const text = readFileSync(manifest, 'utf8');
    const deps = new Set();
    for (const line of text.split(/\r?\n/)) {
      const match = line.match(/^\s*(ha-[a-z0-9-]+)\s*=/);
      if (match && match[1] !== entry.name) deps.add(match[1]);
    }
    manifests.set(entry.name, deps);
  }
  const reverse = {};
  for (const name of manifests.keys()) {
    const affected = new Set([name]);
    let grew = true;
    while (grew) {
      grew = false;
      for (const [crate, deps] of manifests) {
        if (!affected.has(crate) && [...affected].some((dep) => deps.has(dep))) {
          affected.add(crate);
          grew = true;
        }
      }
    }
    reverse[name] = [...affected].sort((a, b) => {
        const order = ['ha-types', 'ha-config', 'ha-store', 'ha-compile-gate', 'ha-operators', 'ha-runtime', 'ha-plugins', 'ha-ui', 'ha-cua', 'ha-server'];
        const ai = order.indexOf(a); const bi = order.indexOf(b);
        return (ai === -1 ? 999 : ai) - (bi === -1 ? 999 : bi);
    });
  }
  return reverse;
}

const CRATE_REVERSE_DEPS = deriveCrateReverseDeps();
export const FILE_RULES = [
  { when: { root: 'mini-daemon' }, plan: ['miniDaemonGov', 'miniDaemonTest', 'gates'] },
  { when: { file: 'scripts/mini-cutover-gate.py' }, plan: ['gates'] },
  { when: { file: 'scripts/stage-ota-release.sh' }, plan: ['gates'] },
  { when: { file: 'scripts/deploy-remote-node.sh' }, plan: ['gates'] },
  { when: { file: 'Cargo.toml' }, plan: ['rust', 'gates'] },
  { when: { file: 'Cargo.lock' }, plan: ['rust', 'gates'] },
  { when: { file: 'crates/ha-operators/build.rs' }, plan: ['mutation'] },
  { when: { file: 'crates/ha-runtime/tests/compile_gate_contract.rs' }, plan: ['mutation'] },
  { when: { file: 'scripts/tools/compile_gate_mutation_check.py' }, plan: ['mutation'] },
  ...Object.entries(CRATE_REVERSE_DEPS).map(([name, crates]) => ({
    when: { root: 'crates', module: name },
    plan: ['gates', ...crates, ...(name === 'ha-ui' ? ['uiDesign', 'uiV2E2E'] : []), ...(name === 'ha-types' ? ['contract'] : []), ...(['ha-operators', 'ha-runtime', 'ha-server'].includes(name) ? ['verifySelfProof'] : [])],
  })),
  { when: { root: 'crates' }, plan: ['rust', 'gates'] },
  { when: { directory: 'docs/ui' }, plan: ['ui', 'uiBehavior', 'uiDesign', 'uiV2E2E', 'gates'] },
  { when: { file: 'docs/chip-netlist.md' }, plan: ['gates'] },
  { when: { file: 'docs/chip-diagrams.md' }, plan: ['gates'] },
  { when: { directory: 'scripts/tools' }, plan: ['gates', 'tableAudit', 'toolingHooks'] },
  { when: { root: '.githooks' }, plan: ['gates', 'toolingHooks'] },
  { when: { scriptPrefix: 'scripts/chip-' }, plan: ['gates', 'toolingHooks'] },
  { when: { file: '.agents/skills/verify-humanagent/scripts/tooling-hooks.test.mjs' }, plan: ['gates', 'toolingHooks'] },
  { when: { file: 'tests/release/chip-netlist-chain.test.mjs' }, plan: ['gates', 'toolingHooks'] },
  { when: { directory: 'clients/shared-bridge' }, plan: ['ui', 'uiBehavior', 'contract', 'gates'] },
  { when: { subdir: 'clients/harmony/tests' }, plan: ['contract'] },
  { when: { root: 'web' }, plan: ['contract'] },
  { when: { file: 'scripts/ts-contract-export.mjs' }, plan: ['contract'] },
  { when: { directory: 'tests/ui' }, plan: ['ui', 'uiBehavior'] },
  { when: { directory: 'tests/release' }, plan: ['gates'] },
  { when: { root: '.appsdk' }, plan: ['gates', 'appsdkVerify'] },
  { when: { subdir: '.agents/skills/verify-humanagent' }, plan: ['appsdkVerify', 'verifySelfProof'] },
  { when: { file: 'scripts/install-appsdk-cli.py' }, plan: ['gates'] },
  { when: { file: 'scripts/release-gate.sh' }, plan: ['gates'] },
  { when: { file: 'scripts/quality-gates.mjs' }, plan: ['gates'] },
  { when: { file: 'scripts/clippy-gate.mjs' }, plan: ['gates'] },
  { when: { file: 'scripts/lib/tmp-root.sh' }, plan: ['gates'] },
  { when: { directory: 'clients/macos' }, plan: ['macos'] },
  { when: { directory: 'clients/android' }, plan: ['android'] },
  { when: { directory: 'tests/e2e' }, plan: ['uiV2E2E'] },
  { when: { file: 'package.json' }, plan: ['gates', 'ui', 'uiBehavior', 'uiV2E2E'] },
  { when: { file: 'scripts/run-ci.mjs' }, plan: ['gates', 'appsdkVerify', 'ui', 'uiBehavior'] },
  { when: { file: 'scripts/table-engine.mjs' }, plan: ['gates'] },
  { when: { file: 'scripts/install-appsdk-table-engine.py' }, plan: ['gates'] },
  { when: { file: 'scripts/chip-freeze-gate.mjs' }, plan: ['gates'] },
  { when: { file: 'scripts/check-chip-docs-drift.mjs' }, plan: ['gates'] },
  { when: { file: 'scripts/install-ci-tools.sh' }, plan: ['gates'] },
  { when: { directory: '.github/workflows' }, plan: ['gates'] },
  { when: {}, plan: [] },
];

const MINI_DEFAULT_LINUX = ['miniDaemonGov', 'miniDaemonTest', 'gates', 'tableAudit', 'chipDocsDrift', 'chipFreezeGate', 'appsdkVerify', 'ui', 'uiBehavior', 'uiDesign', 'contract', 'uiV2E2E', 'verifySelfProof', 'mutation', 'toolingHooks'];
const LEGACY_LINUX = ['rust', 'gates', 'tableAudit', 'chipDocsDrift', 'chipFreezeGate', 'appsdkVerify', 'ui', 'uiBehavior', 'uiDesign', 'contract', 'uiV2E2E', 'verifySelfProof', 'mutation', 'toolingHooks'];
const STEPS = [
  { when: { full: true, legacy: false, platform: 'linux' }, plan: MINI_DEFAULT_LINUX },
  { when: { full: true, legacy: true, platform: 'linux' }, plan: LEGACY_LINUX },
  { when: { full: true, platform: 'macos' }, plan: ['macos'] },
  { when: { full: true, legacy: false, platform: 'all' }, plan: [...MINI_DEFAULT_LINUX, 'macos', 'android'] },
  { when: { full: true, legacy: true, platform: 'all' }, plan: [...LEGACY_LINUX, 'macos', 'android'] },
  ...['linux', 'all'].map(platform => ({ when: { full: true, platform, withRcc: true }, plan: ['rcc'] })),
  { when: { full: false, miniDaemonGov: true }, plan: ['miniDaemonGov'] },
  { when: { full: false, miniDaemonTest: true }, plan: ['miniDaemonTest'] },
  { when: { full: false, rust: true }, plan: ['rust'] },
  { when: { full: false, rust: false, packages: true }, plan: ['packages'] },
  { when: { full: false, gates: true }, plan: ['quality', 'tableAudit', 'chipDocsDrift', 'chipFreezeGate'] },
  { when: { full: true, platform: 'linux' }, plan: ['quality', 'clippy'] },
  { when: { full: true, platform: 'all' }, plan: ['quality', 'clippy'] },
  ...['gates', 'appsdkVerify', 'ui', 'uiBehavior', 'uiDesign', 'verifySelfProof', 'uiV2E2E', 'mutation', 'macos', 'android', 'contract', 'toolingHooks'].map(plan => ({ when: { full: false, [plan]: true }, plan })),
  // An empty plan is a valid result for documentation-only changes.
  { when: { full: false }, plan: [] },
];

function planCi(changedFiles, opts) {
  const featureSuites = process.env.CI || process.env.GITHUB_ACTIONS
    ? ['scripts/chip-feature-ci.test.mjs']
    : ['scripts/chip-feature-gate.test.mjs', 'scripts/chip-feature-hook.test.mjs'];
  const full = opts.mode === 'full';
  const flags = new Set();
  for (const file of changedFiles) {
    const [root, module = '', sub = ''] = file.split('/');
    const facts = {
      file,
      root,
      module,
      directory: [root, module].join('/'),
      subdir: sub ? [root, module, sub].join('/') : '',
      scriptPrefix: file.slice(0, file.indexOf('-') + 1),
    };
    for (const flag of decide({ mode: 'ordered', facts, rules: FILE_RULES })) flags.add(flag);
  }
  const crates = [...flags].filter(flag => flag.startsWith('ha-')).sort();
  const facts = {
    full, legacy: Boolean(opts.legacy), platform: opts.platform, withRcc: opts.withRcc,
    miniDaemonGov: flags.has('miniDaemonGov'), miniDaemonTest: flags.has('miniDaemonTest'),
    rust: flags.has('rust'), packages: crates.length > 0,
    gates: flags.has('gates'), appsdkVerify: flags.has('appsdkVerify'), 
    ui: flags.has('ui'), uiBehavior: flags.has('uiBehavior'), uiDesign: flags.has('uiDesign'),
    contract: flags.has('contract'), toolingHooks: flags.has('toolingHooks'),
    verifySelfProof: flags.has('verifySelfProof'), uiV2E2E: flags.has('uiV2E2E'), mutation: flags.has('mutation'),
    macos: flags.has('macos'), android: flags.has('android'),
  };
  const pnpm = name => ({ name, cmd: 'pnpm', args: ['run', name] });
  const operators = {
    miniDaemonGov: () => ({ name: 'mini-daemon:governance', cmd: 'bash', args: ['mini-daemon/scripts/check-governance.sh'], cwd: opts.projectRoot }),
    miniDaemonTest: () => ({ name: 'mini-daemon:test', cmd: 'cargo', args: ['test', '--manifest-path', 'mini-daemon/Cargo.toml', '--workspace', '--lib', '--bins', '--tests'], cwd: opts.projectRoot }),
    rust: () => pnpm('test:rust'),
    packages: () => ({ name: `test:rust(${crates.join(',')})`, cmd: 'cargo', args: ['test', ...crates.flatMap(c => ['-p', c])] }),
    gates: () => pnpm('test:gates'),
    quality: () => ({ name: 'quality-gates', cmd: 'node', args: ['scripts/quality-gates.mjs'] }),
    clippy: () => ({ name: 'clippy-gate', cmd: 'node', args: ['scripts/clippy-gate.mjs'] }),
    tableAudit: () => buildTableAuditStep(opts.projectRoot),
    chipDocsDrift: () => buildChipDocsDriftStep(opts.projectRoot),
    chipFreezeGate: () => buildChipFreezeGateStep(opts.projectRoot, opts.base),
    toolingHooks: () => ({ name: 'tooling:hooks', cmd: 'node', args: ['--test', '.agents/skills/verify-humanagent/scripts/tooling-hooks.test.mjs', ...featureSuites, 'tests/release/chip-netlist-chain.test.mjs'] }),
    appsdkVerify: () => buildAppsdkVerifyStep(opts.projectRoot),
    ui: () => pnpm('test:ui:syntax'),
    uiBehavior: () => pnpm('test:ui:behavior'),
    uiDesign: () => pnpm('test:ui:design'),
    contract: () => pnpm('verify:contract'),
    uiV2E2E: () => pnpm('e2e:ui:v2'),
    macos: () => buildMacosStep(opts.projectRoot, full),
    android: () => buildAndroidStep(opts.projectRoot),
    verifySelfProof: () => pnpm('verify:self-proof'),
    mutation: () => pnpm('verify:mutation'),
    rcc: () => ({ name: 'e2e:real-rcc', cmd: 'node', args: ['tests/e2e/mia-mvp-real-rcc.mjs'] }),
  };
  return decide({ mode: 'all', facts, rules: STEPS }).flat().map(name => operators[name]());
}

export function planAffectedCi(changedFiles, options = {}) {
  return planCi(changedFiles, {
    mode: 'affected',
    platform: 'all',
    withRcc: false,
    projectRoot: process.cwd(),
    ...options,
  });
}

function runCi() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    console.log([
      'Usage: node scripts/run-ci.mjs [--full|--release] [--legacy] [--base REF] [--files PATH,...]',
      '       [--platform linux|macos|all] [--with-rcc] [--dry-run]',
      'Affected plans use changed files; full plans default to mini-daemon + shared UI/contract/gate checks (--legacy runs legacy crates/ha-* workspace tests).',
      'The AppSDK Table Engine selects each CI plan. --dry-run prints the plan without running steps.',
    ].join('\n'));
    process.exit(0);
  }
  let changedFiles = [];
  if (opts.mode !== 'full') {
    if (opts.files !== null) {
      changedFiles = opts.files;
    } else {
      try {
        changedFiles = detectChangedFiles(opts.projectRoot, opts.base);
      } catch (err) {
        console.error(`[ci] error: ${err.message}; refusing to treat empty plan as pass.`);
        process.exit(1);
      }
    }
  }
  const steps = planCi(changedFiles, opts);

  console.log(`[ci] mode=${opts.mode}${opts.dryRun ? ' (dry-run)' : ''}`);
  if (opts.mode !== 'full') {
    console.log(`[ci] changed files (${changedFiles.length}): ${changedFiles.slice(0, 10).join(', ')}${changedFiles.length > 10 ? ', ...' : ''}`);
  }
  if (steps.length === 0) {
    console.log('[ci] no affected CI modules detected; skipping.');
    return;
  }
  for (const step of steps) {
    if (step.skipReason) {
      console.log(`[ci] skip ${step.name}: ${step.skipReason}`);
      continue;
    }
    console.log(`[ci] > ${step.name}: ${step.cmd} ${step.args.join(' ')}`);
    if (!opts.dryRun) {
      execFileSync(step.cmd, step.args, {
        cwd: step.cwd || opts.projectRoot,
        env: step.env || process.env,
        stdio: 'inherit',
      });
    }
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === realpathSync(process.argv[1])) runCi();
