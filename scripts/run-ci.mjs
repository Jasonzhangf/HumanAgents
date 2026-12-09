import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';

const CRATE_REVERSE_DEPS = {
  'ha-types': [
    'ha-types',
    'ha-config',
    'ha-store',
    'ha-code-intel',
    'ha-operators',
    'ha-runtime',
    'ha-server',
    'ha-client-core',
  ],
  'ha-config': ['ha-config', 'ha-operators', 'ha-runtime', 'ha-server'],
  'ha-store': ['ha-store', 'ha-operators', 'ha-runtime', 'ha-server'],
  'ha-code-intel': ['ha-code-intel', 'ha-operators', 'ha-runtime', 'ha-server'],
  'ha-operators': ['ha-operators', 'ha-runtime', 'ha-server'],
  'ha-runtime': ['ha-runtime', 'ha-server'],
  'ha-server': ['ha-server'],
  'ha-client-core': ['ha-client-core'],
};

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

function planAffectedCi(changedFiles, opts) {
  if (changedFiles.length === 0) return [];

  const affectedCrates = new Set();
  let runAllRust = false;
  let runGates = false;
  let runUiSyntax = false;
  let runDagpipe = false;
  let runE2eMia = false;
  let runMacos = false;
  let runAndroid = false;

  for (const file of changedFiles) {
    if (file === 'Cargo.toml' || file === 'Cargo.lock') {
      runAllRust = true;
      runGates = true;
    } else if (file.startsWith('crates/')) {
      const crateName = file.split('/')[1];
      const closure = CRATE_REVERSE_DEPS[crateName];
      if (closure) {
        for (const c of closure) affectedCrates.add(c);
      } else {
        runAllRust = true;
      }
      runGates = true;
    } else if (file.startsWith('docs/ui/') || file.startsWith('clients/shared-bridge/')) {
      runUiSyntax = true;
      runGates = true;
    } else if (file.startsWith('tests/release/') || file.startsWith('.appsdk/')) {
      runGates = true;
    } else if (file.startsWith('docs/dagpipe/') || file.startsWith('scripts/dagpipe-')) {
      runDagpipe = true;
      runGates = true;
    } else if (file.startsWith('clients/macos/')) {
      runMacos = true;
    } else if (file.startsWith('clients/android/')) {
      runAndroid = true;
    } else if (file === 'tests/e2e/mia-mvp-5-gates.mjs') {
      runE2eMia = true;
    } else if (file === 'package.json' || file === 'scripts/run-ci.mjs') {
      runGates = true;
      runUiSyntax = true;
      runDagpipe = true;
    }
  }

  const steps = [];
  if (runAllRust) {
    steps.push({ name: 'test:rust', cmd: 'pnpm', args: ['run', 'test:rust'] });
  } else if (affectedCrates.size > 0) {
    const pkgArgs = Array.from(affectedCrates).sort().flatMap((c) => ['-p', c]);
    steps.push({ name: `test:rust(${Array.from(affectedCrates).sort().join(',')})`, cmd: 'cargo', args: ['test', ...pkgArgs] });
  }
  if (runGates) steps.push({ name: 'test:gates', cmd: 'pnpm', args: ['run', 'test:gates'] });
  if (runDagpipe) steps.push({ name: 'dagpipe:validate', cmd: 'pnpm', args: ['run', 'dagpipe:validate'] });
  if (runUiSyntax) steps.push({ name: 'test:ui:syntax', cmd: 'pnpm', args: ['run', 'test:ui:syntax'] });
  if (runMacos) steps.push(buildMacosStep(opts.projectRoot, false));
  if (runAndroid) steps.push(buildAndroidStep(opts.projectRoot));
  if (runE2eMia) steps.push({ name: 'e2e:mia:rust', cmd: 'pnpm', args: ['run', 'e2e:mia:rust'] });

  return steps;
}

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
