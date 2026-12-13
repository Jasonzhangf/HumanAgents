import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { decide } from './table-engine.mjs';

function parseArgs(argv) {
  const opts = {
    mode: 'affected',
    base: process.env.CI_BASE_REF || null,
    projectRoot: process.cwd(),
    files: null,
    withRcc: false,
    dryRun: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--full' || arg === '--release') opts.mode = 'full';
    else if (arg === '--mode' && argv[i + 1]) opts.mode = argv[++i];
    else if (arg === '--base' && argv[i + 1]) opts.base = argv[++i];
    else if (arg === '--project-root' && argv[i + 1]) opts.projectRoot = argv[++i];
    else if (arg === '--files' && argv[i + 1]) opts.files = argv[++i].split(',').map((s) => s.trim()).filter(Boolean);
    else if (arg === '--with-rcc') opts.withRcc = true;
    else if (arg === '--dry-run') opts.dryRun = true;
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
  if (!hasCommand('swift')) {
    return { name: 'macos:skip', skipReason: 'swift not found' };
  }
  return {
    name: release ? 'macos:build-release' : 'macos:build',
    cmd: 'swift',
    args: release ? ['build', '-c', 'release'] : ['build'],
    cwd: join(projectRoot, 'clients/macos'),
  };
}

function planFullCi(opts) {
  const steps = [
    { name: 'test:rust', cmd: 'pnpm', args: ['run', 'test:rust'] },
    { name: 'test:gates', cmd: 'pnpm', args: ['run', 'test:gates'] },
    { name: 'dagpipe:validate', cmd: 'pnpm', args: ['run', 'dagpipe:validate'] },
    { name: 'test:ui:syntax', cmd: 'pnpm', args: ['run', 'test:ui:syntax'] },
    { name: 'e2e:mia:rust', cmd: 'pnpm', args: ['run', 'e2e:mia:rust'] },
    buildMacosStep(opts.projectRoot, true),
    buildAndroidStep(opts.projectRoot),
  ];
  if (opts.withRcc) {
    steps.push({ name: 'e2e:real-rcc', cmd: 'node', args: ['tests/e2e/mia-mvp-real-rcc.mjs'] });
  }
  return steps;
}

// Each declaration maps path facts to the complete affected checks. `ordered`
// is intentional: the first matching row is the declared path priority.
export const AFFECTED_CI_RULES = [
  { when: { path: 'Cargo.toml' }, plan: { rustAll: true, gates: true } },
  { when: { path: 'Cargo.lock' }, plan: { rustAll: true, gates: true } },
  { when: { path: 'package.json' }, plan: { gates: true, uiSyntax: true, dagpipe: true } },
  { when: { path: 'scripts/run-ci.mjs' }, plan: { gates: true, uiSyntax: true, dagpipe: true } },
  { when: { first: '.github' }, plan: { gates: true } },
  { when: { first: 'crates', second: 'ha-types' }, plan: { rustPackages: ['ha-types', 'ha-config', 'ha-store', 'ha-code-intel', 'ha-operators', 'ha-runtime', 'ha-server', 'ha-client-core'], gates: true } },
  { when: { first: 'crates', second: 'ha-config' }, plan: { rustPackages: ['ha-config', 'ha-operators', 'ha-runtime', 'ha-server'], gates: true } },
  { when: { first: 'crates', second: 'ha-store' }, plan: { rustPackages: ['ha-store', 'ha-operators', 'ha-runtime', 'ha-server'], gates: true } },
  { when: { first: 'crates', second: 'ha-code-intel' }, plan: { rustPackages: ['ha-code-intel', 'ha-operators', 'ha-runtime', 'ha-server'], gates: true } },
  { when: { first: 'crates', second: 'ha-operators' }, plan: { rustPackages: ['ha-operators', 'ha-runtime', 'ha-server'], gates: true } },
  { when: { first: 'crates', second: 'ha-runtime' }, plan: { rustPackages: ['ha-runtime', 'ha-server'], gates: true } },
  { when: { first: 'crates', second: 'ha-server' }, plan: { rustPackages: ['ha-server'], gates: true } },
  { when: { first: 'crates', second: 'ha-client-core' }, plan: { rustPackages: ['ha-client-core'], gates: true } },
  { when: { first: 'crates' }, plan: { rustAll: true, gates: true } },
  { when: { first: 'docs', second: 'ui' }, plan: { uiSyntax: true, gates: true } },
  { when: { first: 'clients', second: 'shared-bridge' }, plan: { uiSyntax: true, gates: true } },
  { when: { first: 'tests', second: 'release' }, plan: { gates: true } },
  { when: { first: '.appsdk' }, plan: { gates: true } },
  { when: { first: 'docs', second: 'dagpipe' }, plan: { dagpipe: true, gates: true } },
  { when: { first: 'scripts', namePrefix: 'dagpipe' }, plan: { dagpipe: true, gates: true } },
  { when: { first: 'clients', second: 'macos' }, plan: { macos: true } },
  { when: { first: 'clients', second: 'android' }, plan: { android: true } },
  { when: { path: 'tests/e2e/mia-mvp-5-gates.mjs' }, plan: { e2eMia: true } },
  { when: {}, plan: {} },
];

function pathFacts(file) {
  const segments = file.split('/');
  const basename = segments.at(-1) || '';
  return {
    path: file,
    first: segments[0] || '',
    second: segments[1] || '',
    namePrefix: basename.split('-')[0],
  };
}

export function planAffectedCi(changedFiles, opts) {
  if (changedFiles.length === 0) return [];

  const selected = changedFiles.map((file) => decide({
    mode: 'ordered',
    facts: pathFacts(file),
    rules: AFFECTED_CI_RULES,
  }));
  const affectedCrates = new Set(selected.flatMap((plan) => plan.rustPackages || []));
  const runAllRust = selected.some((plan) => plan.rustAll);
  const runGates = selected.some((plan) => plan.gates);
  const runUiSyntax = selected.some((plan) => plan.uiSyntax);
  const runDagpipe = selected.some((plan) => plan.dagpipe);
  const runE2eMia = selected.some((plan) => plan.e2eMia);
  const runMacos = selected.some((plan) => plan.macos);
  const runAndroid = selected.some((plan) => plan.android);

  const steps = [];
  if (runAllRust) {
    steps.push({ name: 'test:rust', cmd: 'pnpm', args: ['run', 'test:rust'] });
  } else if (affectedCrates.size > 0) {
    const crates = Array.from(affectedCrates).sort();
    const pkgArgs = crates.flatMap((c) => ['-p', c]);
    steps.push({ name: `test:rust(${crates.join(',')})`, cmd: 'cargo', args: ['test', ...pkgArgs] });
  }
  if (runGates) steps.push({ name: 'test:gates', cmd: 'pnpm', args: ['run', 'test:gates'] });
  if (runDagpipe) steps.push({ name: 'dagpipe:validate', cmd: 'pnpm', args: ['run', 'dagpipe:validate'] });
  if (runUiSyntax) steps.push({ name: 'test:ui:syntax', cmd: 'pnpm', args: ['run', 'test:ui:syntax'] });
  if (runMacos) steps.push(buildMacosStep(opts.projectRoot, false));
  if (runAndroid) steps.push(buildAndroidStep(opts.projectRoot));
  if (runE2eMia) steps.push({ name: 'e2e:mia:rust', cmd: 'pnpm', args: ['run', 'e2e:mia:rust'] });

  return steps;
}

function runCi() {
  const opts = parseArgs(process.argv.slice(2));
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
  const steps = opts.mode === 'full' ? planFullCi(opts) : planAffectedCi(changedFiles, opts);

  console.log(`[ci] mode=${opts.mode}${opts.dryRun ? ' (dry-run)' : ''}`);
  if (opts.mode !== 'full') {
    console.log(`[ci] changed files (${changedFiles.length}): ${changedFiles.slice(0, 10).join(', ')}${changedFiles.length > 10 ? ', ...' : ''}`);
  }

  if (steps.length === 0) {
    console.log('[ci] no affected CI modules detected; skipping.');
    process.exit(0);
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

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) runCi();
