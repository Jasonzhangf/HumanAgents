import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync } from 'node:fs';
import { join, resolve } from 'node:path';

const projectRoot = resolve(process.cwd());
const manifestPath = join(projectRoot, 'packages', 'code-intel', 'Cargo.toml');
const targetDir = join(projectRoot, 'packages', 'code-intel', 'target');
const binName = process.platform === 'win32' ? 'humanagent-code-intel.exe' : 'humanagent-code-intel';
const builtBin = join(targetDir, 'release', binName);
const outBinDir = join(projectRoot, 'packages', 'kernel', 'dist', 'bin');
const outBin = join(outBinDir, binName);

if (existsSync(manifestPath)) {
  execFileSync('cargo', ['build', '--release', '--manifest-path', manifestPath, '--target-dir', targetDir], {
    cwd: projectRoot,
    stdio: 'inherit',
  });
  mkdirSync(outBinDir, { recursive: true });
  copyFileSync(builtBin, outBin);
  if (process.platform !== 'win32') chmodSync(outBin, 0o755);
}
