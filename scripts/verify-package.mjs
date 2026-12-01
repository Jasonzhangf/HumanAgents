import { execFileSync, spawn } from 'node:child_process';
import { access, mkdtemp, mkdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { configuredReleaseVersion } from './release-version.mjs';

const projectRoot = process.cwd();
const releaseRoot = join(projectRoot, 'dist', 'release');
const releaseVersion = configuredReleaseVersion();
const packagePath = join(releaseRoot, `humanagent-cli-${releaseVersion}.tgz`);
const root = await mkdtemp(join(tmpdir(), 'humanagent-package-smoke-'));
const prefix = join(root, 'prefix');
const workspace = join(root, 'workspace');
const dataRoot = join(root, 'data');
await mkdir(workspace, { recursive: true });
execFileSync('npm', ['install', '--prefix', prefix, '--ignore-scripts', packagePath], { stdio: 'inherit' });
const cli = join(prefix, 'node_modules', '.bin', 'humanagent');
const hm = join(prefix, 'node_modules', '.bin', 'hm');
await access(hm);
execFileSync(hm, ['--help'], { stdio: 'inherit' });
execFileSync(cli, ['doctor', '--workspace', workspace, '--data-root', dataRoot, '--provider', 'fake'], { stdio: 'inherit' });
execFileSync(cli, ['run', '--workspace', workspace, '--data-root', dataRoot, '--provider', 'fake', '--directive', 'package smoke'], { stdio: 'inherit' });
execFileSync(cli, ['session', 'inspect', '--workspace', workspace, '--data-root', dataRoot], { stdio: 'inherit' });

const serve = spawn(cli, ['serve', '--provider', 'fake', '--workspace', workspace, '--data-root', dataRoot, '--port', '0'], {
  cwd: root,
  stdio: ['ignore', 'pipe', 'pipe'],
});
let output = '';
let errors = '';
serve.stdout.setEncoding('utf8');
serve.stderr.setEncoding('utf8');
serve.stdout.on('data', (chunk) => { output += chunk; });
serve.stderr.on('data', (chunk) => { errors += chunk; });
try {
  const baseUrl = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`package smoke serve did not start: ${errors}`)), 10000);
    serve.stdout.on('data', () => {
      const m = /http:\/\/127\.0\.0\.1:\d+/.exec(output);
      if (!m) return;
      clearTimeout(timer);
      resolve(m[0]);
    });
    serve.once('error', reject);
    serve.once('exit', (code) => {
      if (code !== null && code !== 0) reject(new Error(`package smoke serve exited ${code}: ${errors}`));
    });
  });

  const uiRes = await fetch(`${baseUrl}/`);
  if (uiRes.status !== 200) throw new Error(`package smoke UI route failed: / ${uiRes.status}`);
  const html = await uiRes.text();
  if (!html.includes('HumanAgent')) throw new Error('package smoke UI missing HumanAgent title');

  const chatRes = await fetch(`${baseUrl}/api/chat`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ input: 'package smoke task' }),
  });
  if (chatRes.status !== 200) throw new Error(`package smoke /api/chat failed: ${chatRes.status}`);

  const tasksRes = await fetch(`${baseUrl}/api/tasks`);
  if (tasksRes.status !== 200) throw new Error(`package smoke /api/tasks failed: ${tasksRes.status}`);
  const tasksJson = await tasksRes.json();
  if (!Array.isArray(tasksJson.tasks) || tasksJson.tasks.length < 1) {
    throw new Error('package smoke /api/tasks returned empty tasks');
  }
  console.log(JSON.stringify({ ok: true, releaseVersion, baseUrl, taskCount: tasksJson.tasks.length }, null, 2));
} finally {
  serve.kill('SIGTERM');
  await rm(root, { recursive: true, force: true });
}
