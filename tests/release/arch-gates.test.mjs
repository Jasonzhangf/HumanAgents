import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');

function walkFiles(dir, exts, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    if (ent.name === 'target' || ent.name === 'node_modules' || ent.name === 'dist') continue;
    const p = path.join(dir, ent.name);
    if (ent.isDirectory()) walkFiles(p, exts, out);
    else if (exts.some((ext) => ent.name.endsWith(ext))) out.push(p);
  }
  return out;
}

function stripRustTests(src) {
  const idx = src.indexOf('#[cfg(test)]');
  return idx >= 0 ? src.slice(0, idx) : src;
}

function stripCfgTestItems(src) {
  let out = '';
  let i = 0;
  while (i < src.length) {
    const marker = src.indexOf('#[cfg(test)]', i);
    if (marker < 0) {
      out += src.slice(i);
      break;
    }
    out += src.slice(i, marker);
    let j = marker + '#[cfg(test)]'.length;
    let depth = 0;
    let sawBrace = false;
    while (j < src.length) {
      const ch = src[j];
      if (ch === '/' && src[j + 1] === '/') {
        const nl = src.indexOf('\n', j);
        j = nl < 0 ? src.length : nl + 1;
        continue;
      }
      if (ch === '"') {
        j += 1;
        while (j < src.length && src[j] !== '"') {
          j += src[j] === '\\' ? 2 : 1;
        }
        j += 1;
        continue;
      }
      if (ch === '{') {
        depth += 1;
        sawBrace = true;
      } else if (ch === '}') {
        depth -= 1;
        if (sawBrace && depth === 0) {
          j += 1;
          break;
        }
      } else if (ch === ';' && !sawBrace) {
        j += 1;
        break;
      }
      j += 1;
    }
    i = j;
  }
  return out;
}

function stripLineComments(src) {
  return src.split('\n').filter((line) => !line.trimStart().startsWith('//')).join('\n');
}

test('gate_no_hardcoded_identities: crates/ business code, prompts, and UI have no raw gp-mvp, 全局 MVP 总控, or :role suffix literals outside ha-types', () => {
  const rsFiles = walkFiles(path.join(ROOT, 'crates'), ['.rs']);
  const violations = [];
  for (const file of rsFiles) {
    const rel = path.relative(ROOT, file).replace(/\\/g, '/');
    if (rel.startsWith('crates/ha-types/src/')) continue;
    if (/^crates\/[^/]+\/tests\//.test(rel) || rel.endsWith('_tests.rs')) continue;
    const prod = stripRustTests(fs.readFileSync(file, 'utf8'));
    const lines = prod.split('\n');
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      if (line.trimStart().startsWith('//')) continue;
      if (/"gp-mvp(:ceo)?"/.test(line) || /:(explicit|implicit|memory|ceo)"/.test(line) || /全局 MVP 总控/.test(line)) {
        if ((rel === 'crates/ha-runtime/src/workspace.rs' || rel === 'crates/ha-runtime/src/workspace/registry.rs') && /p\.name == "全局 MVP 总控"/.test(line)) continue;
        violations.push(`${rel}:${i + 1}: ${line.trim()}`);
      }
    }
  }
  const promptFiles = walkFiles(path.join(ROOT, 'crates/ha-config/prompts'), ['.md']);
  for (const file of promptFiles) {
    const rel = path.relative(ROOT, file);
    const content = fs.readFileSync(file, 'utf8');
    if (/gp-mvp/i.test(content) || /全局 MVP 总控/.test(content)) {
      violations.push(`${rel}: forbidden legacy prototype string (gp-mvp / 全局 MVP 总控)`);
    }
  }
  const uiFiles = walkFiles(path.join(ROOT, 'docs/ui'), ['.js']);
  for (const file of uiFiles) {
    const rel = path.relative(ROOT, file);
    const content = fs.readFileSync(file, 'utf8');
    if (/gp-mvp/i.test(content) || /全局 MVP 总控/.test(content)) {
      violations.push(`${rel}: forbidden legacy prototype string (gp-mvp / 全局 MVP 总控)`);
    }
  }
  assert.deepEqual(violations, [], `Found raw identity/role suffix or legacy prototype literals:\n${violations.join('\n')}`);
});

test('gate_ui_server_route_parity: every /api/ endpoint in docs/ui/api/client.js and crates/ production HTTP callers is registered in ha-server', () => {
  const clientSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/api/client.js'), 'utf8');
  const serverSrc = stripRustTests(fs.readFileSync(path.join(ROOT, 'crates/ha-server/src/lib.rs'), 'utf8'));
  const resourceOpSrc = stripRustTests(fs.readFileSync(path.join(ROOT, 'crates/ha-server/src/routes/resource_op.rs'), 'utf8'));
  const queryTableSrc = stripRustTests(fs.readFileSync(path.join(ROOT, 'crates/ha-server/src/routes/query_table.rs'), 'utf8'));

  const validOpResources = new Set(
    [...resourceOpSrc.matchAll(/op_row\(\s*"([^."]+)\.[^"]+"/g)].map((m) => m[1]),
  );
  const validQueryResources = new Set(
    [...queryTableSrc.matchAll(/q_row\(\s*"([^."]+)\.[^"]+"/g)].map((m) => m[1]),
  );

  const normalize = (p) => p
    .replace(/\$\{[^}]*\?[^}]*\}?$/g, '')
    .split('?')[0]
    .replace(/\$\{qs\}$/, '')
    .replace(/\$\{[^}]+\}/g, '{}')
    .replace(/\{[^}*]+\}/g, '{}')
    .replace(/\{\*[^}]+\}/g, '{*}')
    .replace(/\/+$/, '');

  const routeTableMatch = serverSrc.match(/pub static HTTP_PROTOCOL_ROUTE_TABLE:\s*&\[HttpRouteRow\]\s*=\s*&\[([\s\S]*?)\n\];/);
  assert.ok(routeTableMatch, 'crates/ha-server/src/lib.rs must define HTTP_PROTOCOL_ROUTE_TABLE');
  const outsideRouteTableSrc = serverSrc.replace(routeTableMatch[0], '');
  const outsideApiLiterals = [...outsideRouteTableSrc.matchAll(/"(\/api\/[^"]+)"/g)].map((m) => m[1]);
  assert.deepEqual(
    outsideApiLiterals,
    [],
    `crates/ha-server/src/lib.rs must not mount or hardcode /api/ routes outside HTTP_PROTOCOL_ROUTE_TABLE: ${outsideApiLiterals.join(', ')}`,
  );

  const rawServerPatterns = [...routeTableMatch[1].matchAll(/"(\/api\/[^"]+)"/g)].map((m) => normalize(m[1]));
  const splitSegs = (p) => p.split('/').filter(Boolean);
  const parsedServerRoutes = rawServerPatterns.map(splitSegs);

  const matchesServerRoute = (normPath) => {
    const proxyMatch = normPath.match(/^(\/api\/nodes\/[^/]+\/proxy)(\/api\/.+)$/);
    if (proxyMatch) {
      return matchesServerRoute(`${proxyMatch[1]}/probe`) && matchesServerRoute(proxyMatch[2]);
    }
    const segs = splitSegs(normPath);
    if (segs[0] === 'api' && segs[1] === 'op' && segs.length === 4 && segs[2] !== '{}') {
      if (!validOpResources.has(segs[2])) return false;
    }
    if (segs[0] === 'api' && segs[1] === 'query' && segs.length === 4 && segs[2] !== '{}') {
      if (!validQueryResources.has(segs[2])) return false;
    }
    return parsedServerRoutes.some((pat) => {
      for (let i = 0; i < pat.length; i += 1) {
        if (pat[i] === '{*}') return segs.length >= pat.length;
        if (i >= segs.length) return false;
        if (pat[i] === '{}') continue;
        if (pat[i] !== segs[i]) return false;
      }
      return segs.length === pat.length;
    });
  };

  // Negative self-proofs: drifted routes, ablated legacy duplicates, and unregistered op resources must fail closed
  for (const forbiddenRoute of [
    '/api/agents/comm',
    '/api/agents/global%3Aceo/comm',
    '/api/op/nonexistent_resource/123',
    '/api/bugs/{}/reopen',
    '/api/bugs/{}/update',
    '/api/tasks/{}/close',
    '/api/tasks/{}/stop',
    '/api/tasks/{}/resume',
    '/api/tasks/{}/reopen',
    '/api/tasks/{}/audit',
    '/api/tasks/{}/approval',
    '/api/tasks/{}/approval/audit',
  ]) {
    assert.equal(matchesServerRoute(forbiddenRoute), false, `route ${forbiddenRoute} must not be registered`);
  }

  const missing = [];
  const clientMatches = [...clientSrc.matchAll(/['"`](\/api\/[^'"`]+)['"`]/g)].map((m) => m[1]);
  for (const raw of clientMatches) {
    const norm = normalize(raw);
    if (!matchesServerRoute(norm)) missing.push(`docs/ui/api/client.js: ${raw} (normalized: ${norm})`);
  }

  // Scan all Rust production HTTP callers in ha-runtime and ha-server
  const rustProdFiles = [
    ...walkFiles(path.join(ROOT, 'crates/ha-runtime/src'), ['.rs']),
    ...walkFiles(path.join(ROOT, 'crates/ha-server/src'), ['.rs']),
  ];
  for (const file of rustProdFiles) {
    const rel = path.relative(ROOT, file).replace(/\\/g, '/');
    if (rel === 'crates/ha-server/src/lib.rs' || rel.endsWith('_tests.rs')) continue;
    const prod = stripRustTests(fs.readFileSync(file, 'utf8'));
    const lines = prod.split('\n');
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      const trimmed = line.trimStart();
      if (trimmed.startsWith('//') || trimmed.includes(':3333/api/')) continue;
      for (const m of line.matchAll(/"(?:https?:\/\/[^"/]+|\{[^}]+\})?(\/api\/[^"\s`]+)"/g)) {
        const raw = m[1];
        if (raw === '/api/' || raw.endsWith('/proxy')) continue;
        const norm = normalize(raw);
        if (!matchesServerRoute(norm)) {
          missing.push(`${rel}:${i + 1}: ${raw} (normalized: ${norm})`);
        }
      }
    }
  }

  assert.deepEqual(missing, [], `Found /api/ callers missing from ha-server route table:\n${missing.join('\n')}`);
});

test('gate_ui_architecture_and_semantics: UI is layered into api/state/operators/components/views without fetch outside api/client.js, suffix hardcoding, or decorative blue', async () => {
  const uiDir = path.join(ROOT, 'docs', 'ui');
  const requiredModules = [
    'api/client.js',
    'state/store.js',
    'operators/task-tree.js',
    'operators/checkpoint-view.js',
    'components/win-tree.js',
    'components/status-badge.js',
    'components/task-card.js',
    'components/workspace-modal.js',
    'views/task-history-view.js',
    'views/board-view.js',
    'views/project-overview.js',
    'views/global-dashboard.js',
    'views/memory-approvals.js',
    'views/debug-pane.js',
    'views/sidebar-view.js',
    'views/session-view.js',
    'views/inspector-panels.js',
    'dom-events.js',
  ];
  const missing = requiredModules.filter((m) => !fs.existsSync(path.join(uiDir, m)));
  assert.deepEqual(missing, [], `Missing required UI modules:\n${missing.join('\n')}`);

  let uiJsFiles = walkFiles(uiDir, ['.js']);
  try {
    const tracked = execFileSync('git', ['ls-files', '--', 'docs/ui'], { cwd: ROOT, encoding: 'utf8' })
      .split('\n')
      .map((s) => s.trim())
      .filter((s) => s.endsWith('.js'))
      .map((s) => path.join(ROOT, s))
      .filter((p) => fs.existsSync(p));
    if (tracked.length > 0) uiJsFiles = tracked;
  } catch {
    // Fallback to full filesystem walk outside a git checkout
  }

  for (const f of uiJsFiles) {
    const rel = path.relative(uiDir, f).replace(/\\/g, '/');
    const content = fs.readFileSync(f, 'utf8');
    if (rel !== 'api/client.js') {
      assert.equal(
        /\bfetch\s*\(/.test(content),
        false,
        `docs/ui/${rel} must not call fetch() directly; use api/client.js`,
      );
    }
    for (const forbidden of [':implicit', ':explicit', ':ceo', 'gp-mvp', '/tmp/workspace-']) {
      assert.equal(
        content.includes(forbidden),
        false,
        `docs/ui/${rel} must not hardcode "${forbidden}"`,
      );
    }
  }

  const appSrc = fs.readFileSync(path.join(uiDir, 'app.js'), 'utf8');
  const appLines = appSrc.split('\n').length;
  assert.ok(appLines <= 400, `docs/ui/app.js has ${appLines} lines; must be <= 400`);
  assert.equal(
    /\bfetch\s*\(/.test(appSrc),
    false,
    'docs/ui/app.js must not call fetch() directly; use api/client.js',
  );

  const css = fs.readFileSync(path.join(uiDir, 'styles.css'), 'utf8');
  const blueTokens = ['#38bdf8', '#7dd3fc', '#4da3ff', '#93c5fd'];
  const foundBlues = blueTokens.filter((tok) => css.includes(tok));
  assert.deepEqual(foundBlues, [], `Decorative blue tokens must not exist in styles.css: ${foundBlues.join(', ')}`);
  assert.equal(
    css.includes('prefers-color-scheme: light'),
    false,
    'styles.css must default strictly to dark theme (black bg + white text) and never flip to white-on-white light mode',
  );
  assert.ok(
    css.includes('color-scheme: dark;'),
    'styles.css :root must explicitly lock color-scheme: dark',
  );

  // Unit tests for UI operators
  const taskTree = await import(new URL('../../docs/ui/operators/task-tree.js', import.meta.url).href);
  assert.equal(taskTree.formatOwnerLabel('proj-1:explicit'), '显式 Agent');
  assert.equal(taskTree.formatOwnerLabel('proj-1:implicit'), '隐式编排 Agent');
  assert.equal(taskTree.formatOwnerLabel('x', '自定义名称'), '自定义名称');
  const hierarchy = taskTree.buildTaskHierarchy([
    { taskId: 't-root', status: 'running' },
    { taskId: 't-child', parentTaskId: 't-root', status: 'succeeded' },
  ]);
  assert.equal(hierarchy.roots.length, 1);
  assert.equal(hierarchy.childrenByParent.get('t-root')?.length, 1);

  const sorted = taskTree.sortNewestFirst([
    { id: 'old', updatedAt: '2026-12-01T10:00:00Z' },
    { id: 'new', updatedAt: '2026-12-05T09:00:00Z' },
    { id: 'mid', updatedAt: '2026-12-03T12:00:00Z' },
  ]);
  assert.deepEqual(sorted.map((x) => x.id), ['new', 'mid', 'old']);
  assert.ok(taskTree.formatTimelineTime('2026-12-01T08:30:00Z').length > 0);
  assert.equal(
    taskTree.formatAgentAddress({ machine: 'Jason', projectName: 'humanagent', agentName: 'CEO' }),
    'Jason.humanagent.CEO',
  );
  assert.equal(
    taskTree.resolveAgentAddress('proj-1:explicit', {
      clusterStatus: { nodeName: 'mac-studio' },
      workspaces: [{ name: 'ws', projects: [{ id: 'proj-1', name: 'humanagent', agents: [{ key: 'proj-1:explicit', name: '显式 Agent' }] }] }],
    }),
    'mac-studio.humanagent.显式 Agent',
  );
  const formattedInbox = taskTree.formatInboxBodyMarkdown('检查结果: {"ok":true,"anomalyIds":[]}');
  assert.ok(formattedInbox.includes('```json'));
  assert.ok(formattedInbox.includes('"ok": true'));
  const formattedBullets = taskTree.formatInboxBodyMarkdown('摘要： - task-a1b2c3 (Succeeded): ok。 - task-d4e5f6 (Succeeded): done');
  assert.ok(formattedBullets.includes('\n- task-a1b2c3'));
  assert.ok(formattedBullets.includes('\n- task-d4e5f6'));

  const apiMod = await import(new URL('../../docs/ui/api/client.js', import.meta.url).href);
  assert.equal(apiMod.buildDaemonUrl('/api/meta', 'http://100.64.0.1:10086/'), 'http://100.64.0.1:10086/api/meta');
  assert.equal(apiMod.buildDaemonUrl('/acp', ''), '/acp');

  const poolMod = await import(new URL('../../docs/ui/api/node-pool.js', import.meta.url).href);
  const callLog = [];
  const pool = poolMod.createNodePool({
    anchorBaseUrl: 'http://100.64.0.1:10086',
    clientFactory: (baseUrl) => ({
      requestJson: async (p) => {
        callLog.push(`${baseUrl}${p}`);
        if (baseUrl === 'http://100.64.0.1:10086' && p === '/api/nodes') {
          return {
            ok: true,
            selfNodeId: 'ceo-node',
            activeCeoNodeId: 'ceo-node',
            nodes: [
              { nodeId: 'ceo-node', isSelf: true, online: true, endpointUrl: 'http://100.64.0.1:10086' },
              { nodeId: 'worker-a', isSelf: false, online: true, endpointUrl: 'http://100.64.0.2:10086', proxyBase: '/api/nodes/worker-a/proxy' },
            ],
          };
        }
        if (baseUrl === 'http://100.64.0.2:10086') {
          throw new Error('ECONNREFUSED');
        }
        return { ok: true, from: baseUrl, path: p };
      },
      getDaemonMeta: async () => ({ ok: true }),
    }),
  });
  const nodes = await pool.discoverNodes();
  assert.equal(nodes.length, 2);
  assert.equal(pool.getNodeMode('ceo-node'), 'self');
  assert.equal(pool.getNodeMode('worker-a'), 'direct');
  // Unreachable direct IP automatically falls back to anchor proxy and caches proxy mode
  const res = await pool.requestNode('worker-a', '/api/meta');
  assert.equal(res.from, 'http://100.64.0.1:10086/api/nodes/worker-a/proxy');
  assert.equal(pool.getNodeMode('worker-a'), 'proxy');
  assert.ok(callLog.includes('http://100.64.0.2:10086/api/meta'));
  assert.ok(callLog.includes('http://100.64.0.1:10086/api/nodes/worker-a/proxy/api/meta'));
  pool.dispose();

  const ckptView = await import(new URL('../../docs/ui/operators/checkpoint-view.js', import.meta.url).href);
  assert.ok(ckptView.renderMarkdown('**hi**').includes('<strong>hi</strong>'));
  assert.ok(ckptView.renderExpandableMd('a'.repeat(250), 100).includes('<details'));

  const shellTool = await import(new URL('../../docs/ui/operators/shell-tool.js', import.meta.url).href);
  const rGit = shellTool.resolveToolDisplay('exec_command', { command: 'cd /repo && git -C /repo status -sb' });
  assert.equal(rGit.isShell, true);
  assert.equal(rGit.displayName, 'git status');
  assert.equal(rGit.parsed.tool, 'git');
  assert.equal(rGit.parsed.subcommand, 'status');
  assert.ok(!rGit.displayName.includes('exec_command'));
  const rRg = shellTool.resolveToolDisplay('exec_command', JSON.stringify({ command: '/opt/homebrew/bin/rg -n "foo" crates/ | head -n 5' }));
  assert.equal(rRg.displayName, 'rg → head');
  assert.deepEqual(rRg.parsed.flags, ['-n']);
  assert.deepEqual(rRg.parsed.args, ['foo', 'crates/']);
  assert.deepEqual(rRg.parsed.chain, ['rg', 'head']);
  const payload = shellTool.formatParsedShellPayload(rRg.parsed, rRg.rawCommand);
  assert.ok(payload.includes('工具: rg'));
  assert.ok(!payload.includes('exec_command'));

  // Cross-language zero-drift parity gate: shell-tool.js vs Rust shell_semantic.rs
  const rustShellSrc = stripRustTests(
    fs.readFileSync(path.join(ROOT, 'crates/ha-operators/src/tool_ops/shell_semantic.rs'), 'utf8'),
  );
  const parseStrList = (raw) => [...raw.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
  const readRustConstList = (constName) => {
    const m = rustShellSrc.match(new RegExp(`const\\s+${constName}\\s*:\\s*&\\[&str\\]\\s*=\\s*&\\[([\\s\\S]*?)\\];`));
    assert.ok(m, `shell_semantic.rs must define ${constName}`);
    return parseStrList(m[1]);
  };
  const namedFlagLists = {
    NPM_FAMILY_FLAGS: readRustConstList('NPM_FAMILY_FLAGS'),
    KUBE_DOCKER_FLAGS: readRustConstList('KUBE_DOCKER_FLAGS'),
  };
  const subCliBlock = rustShellSrc.match(/SHELL_SUBCOMMAND_CLI_TABLE[\s\S]*?=\s*&\[([\s\S]*?)\n\];/);
  assert.ok(subCliBlock, 'shell_semantic.rs must define SHELL_SUBCOMMAND_CLI_TABLE');
  const rustSubClis = [];
  const rustPreFlags = {};
  for (const m of subCliBlock[1].matchAll(/cli_spec\(\s*"([^"]+)"\s*,\s*(&\[[^\]]*\]|[A-Z0-9_]+)\s*,/g)) {
    const cli = m[1];
    const flagExpr = m[2].trim();
    rustSubClis.push(cli);
    const flags = flagExpr.startsWith('&[') ? parseStrList(flagExpr) : (namedFlagLists[flagExpr] || []);
    if (flags.length > 0) rustPreFlags[cli] = flags;
  }
  assert.deepEqual(shellTool.getShellGrammarSnapshot(), {
    wrapperTools: readRustConstList('SHELL_WRAPPER_TOOLS'),
    setupBuiltins: readRustConstList('SHELL_SETUP_BUILTINS'),
    subcommandClis: rustSubClis,
    preSubcommandValueFlags: rustPreFlags,
  });
});

test('gate_ci_single_truth: legacy TS dual-write packages are ablated and package.json routes test/ci to Rust + UI gates', () => {
  for (const legacyDir of ['packages/kernel', 'packages/app', 'packages/code-intel', 'tests/kernel']) {
    assert.equal(
      fs.existsSync(path.join(ROOT, legacyDir)),
      false,
      `Legacy dual-write directory ${legacyDir} must be ablated`,
    );
  }
  const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
  assert.ok(pkg.scripts?.test?.includes('test:rust'), 'pnpm test must run Rust workspace tests');
  assert.ok(pkg.scripts?.test?.includes('test:gates'), 'pnpm test must run arch gates');
  assert.ok(pkg.scripts?.test?.includes('test:ui:behavior'), 'pnpm test must run UI behavior tests');
  assert.ok(pkg.scripts?.['test:ui:design']?.includes('design-navigation-blackbox.mjs'), 'package.json must expose test:ui:design');
  assert.equal(pkg.scripts?.ci, 'node scripts/run-ci.mjs');
});

test('gate_ci_plan_is_engine_owned_on_help_affected_and_release_entries', () => {
  const help = spawnSync('node', ['scripts/run-ci.mjs', '--help'], {
    cwd: ROOT,
    encoding: 'utf8',
  });
  assert.equal(help.status, 0, help.stderr);
  assert.match(help.stdout, /Usage: node scripts\/run-ci\.mjs/);
  assert.doesNotMatch(help.stdout, /\[ci\] > /, '--help must exit before planning or executing CI');

  const runCi = fs.readFileSync(path.join(ROOT, 'scripts/run-ci.mjs'), 'utf8');
  const tempDir = fs.mkdtempSync(path.join(tmpdir(), 'humanagent-ci-plan-'));
  try {
    const entry = path.join(tempDir, 'run-ci.mjs');
    const runEntry = (source, args) => {
      fs.writeFileSync(entry, source);
      fs.copyFileSync(path.join(ROOT, 'scripts/table-engine.mjs'), path.join(tempDir, 'table-engine.mjs'));
      return spawnSync('node', [entry, ...args, '--project-root', ROOT], {
        cwd: ROOT,
        encoding: 'utf8',
      });
    };

    const linux = runEntry(runCi, ['--mode', 'full', '--platform', 'linux', '--dry-run']);
    assert.equal(linux.status, 0, linux.stderr);
    for (const step of ['test:rust', 'test:gates', 'dagpipe:validate', 'test:ui:syntax', 'test:ui:behavior', 'test:ui:design', 'e2e:mia:rust']) {
      assert.ok(linux.stdout.includes(step), `Linux release plan must include ${step}: ${linux.stdout}`);
    }
    assert.doesNotMatch(linux.stdout, /swift build|assembleDebug/, 'Linux release plan must not run platform-only clients');
    const changedRelease = runEntry(runCi.replace("'uiBehavior', 'uiDesign', 'mia'", "'uiBehavior', 'uiDesign'"),
      ['--full', '--platform', 'linux', '--dry-run']);
    assert.equal(changedRelease.status, 0, changedRelease.stderr);
    assert.doesNotMatch(changedRelease.stdout, /e2e:mia:rust/);
    assert.match(changedRelease.stdout, /test:gates/);
    assert.match(changedRelease.stdout, /test:ui:behavior/);
    assert.match(changedRelease.stdout, /test:ui:design/);

    const macos = runEntry(runCi, ['--mode', 'full', '--platform', 'macos', '--dry-run']);
    assert.equal(macos.status, 0, macos.stderr);
    assert.match(macos.stdout, /swift build -c release/);
    assert.doesNotMatch(macos.stdout, /test:rust|test:gates|dagpipe:validate|test:ui:behavior|test:ui:design|e2e:mia:rust/);

    const affected = runEntry(runCi, [
      '--dry-run', '--files', 'crates/ha-operators/src/context_op/budget.rs',
    ]);
    assert.equal(affected.status, 0, affected.stderr);
    assert.match(affected.stdout, /test:rust\(ha-operators,ha-runtime,ha-server\)/);
    assert.match(affected.stdout, /test:gates/);

    const alteredRule = runCi.replace(
      "when: { root: 'crates', module: name }, plan: ['gates', ...crates]",
      "when: { root: 'crates', module: name }, plan: ['rust']",
    );
    assert.notEqual(alteredRule, runCi, 'test fixture must alter exactly the affected module rule');
    const changedPlan = runEntry(alteredRule, [
      '--dry-run', '--files', 'crates/ha-operators/src/context_op/budget.rs',
    ]);
    assert.equal(changedPlan.status, 0, changedPlan.stderr);
    assert.match(changedPlan.stdout, /test:rust: pnpm run test:rust/);
    assert.doesNotMatch(changedPlan.stdout, /test:gates|test:rust\(ha-operators/);

    const ambiguousRule = runCi.replace(
      "decide({ mode: 'ordered', facts, rules: FILE_RULES })",
      "decide({ mode: 'unique', facts, rules: FILE_RULES })",
    );
    assert.notEqual(ambiguousRule, runCi, 'test fixture must switch the real entry to unique matching');
    const rejected = runEntry(ambiguousRule, ['--dry-run', '--files', 'crates/ha-runtime/src/lib.rs']);
    assert.notEqual(rejected.status, 0, 'ambiguous rules must fail closed');
    assert.match(rejected.stderr, /TABLE_RULE_AMBIGUOUS/);
    assert.doesNotMatch(rejected.stdout, /\[ci\] >/);
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
});

test('gate_runtime_boundaries_and_lock_safety: ha-server never penetrates ha-store and ha-runtime uses poison-safe state locks', () => {
  const serverRs = walkFiles(path.join(ROOT, 'crates', 'ha-server', 'src'), ['.rs']);
  const storeLeaks = [];
  for (const f of serverRs) {
    const prod = stripRustTests(fs.readFileSync(f, 'utf8'));
    if (/\bha_store\b|\.store\./.test(prod)) {
      storeLeaks.push(path.relative(ROOT, f));
    }
  }
  assert.deepEqual(storeLeaks, [], `ha-server must not access ha-store directly: ${storeLeaks.join(', ')}`);

  const runtimeRs = walkFiles(path.join(ROOT, 'crates', 'ha-runtime', 'src'), ['.rs']);
  const rawLockUnwraps = [];
  for (const f of runtimeRs) {
    const prod = stripRustTests(fs.readFileSync(f, 'utf8'));
    if (/state\.(read|write)\(\)\.unwrap\(\)/.test(prod)) {
      rawLockUnwraps.push(path.relative(ROOT, f));
    }
  }
  assert.deepEqual(
    rawLockUnwraps,
    [],
    `ha-runtime must use read_state()/write_state() instead of raw RwLock::unwrap(): ${rawLockUnwraps.join(', ')}`,
  );
});

function checkApprovalInboxNarrowHandler(memoryRsSrc) {
  const m = memoryRsSrc.match(/pub\s+async\s+fn\s+get_approvals_inbox\s*\(([\s\S]*?)\)\s*->/);
  if (!m) return ['missing get_approvals_inbox handler'];
  const params = m[1];
  const errs = [];
  if (/\bAppState\b/.test(params)) errs.push('get_approvals_inbox must not accept AppState');
  if (/\bKernelRuntime\b/.test(params)) errs.push('get_approvals_inbox must not accept KernelRuntime');
  if (/\bha_store\b/.test(params)) errs.push('get_approvals_inbox must not accept ha_store');
  if (!/ApprovalInboxQueryHandle/.test(params)) {
    errs.push('get_approvals_inbox must accept ApprovalInboxQueryHandle');
  }
  return errs;
}

function checkPureFoldNoIo(foldSrc) {
  const forbidden = [/\bstd::fs\b/, /\bstd::process\b/, /\bstd::net\b/, /\bSystemTime::now\b/, /\bInstant::now\b/];
  return forbidden.filter((re) => re.test(foldSrc)).map((re) => re.source);
}

function checkTicketLedgerUniqueOwner(fileMap) {
  const leaks = [];
  for (const [rel, src] of Object.entries(fileMap)) {
    if (rel === 'crates/ha-runtime/src/tickets.rs' || rel === 'crates/ha-runtime/src/storage.rs') continue;
    if (/tickets\.jsonl/.test(stripLineComments(src))) leaks.push(rel);
  }
  return leaks;
}

test('gate_stage1_and_stage2a_approval_inbox_narrow_port_and_negative_proofs', () => {
  // 1. Real codebase positive checks
  const memoryRs = stripRustTests(fs.readFileSync(path.join(ROOT, 'crates/ha-server/src/routes/memory.rs'), 'utf8'));
  assert.deepEqual(checkApprovalInboxNarrowHandler(memoryRs), []);

  const serverLib = stripRustTests(fs.readFileSync(path.join(ROOT, 'crates/ha-server/src/lib.rs'), 'utf8'));
  assert.ok(
    serverLib.includes('approval_inbox_query_handle()'),
    'ha-server/src/lib.rs must wire GET /api/approvals/inbox through approval_inbox_query_handle()',
  );

  const escalationMod = stripRustTests(
    fs.readFileSync(path.join(ROOT, 'crates/ha-runtime/src/escalation/mod.rs'), 'utf8'),
  );
  const kernelImplIdx = escalationMod.indexOf('impl KernelRuntime');
  assert.ok(kernelImplIdx >= 0, 'escalation/mod.rs must contain impl KernelRuntime');
  const kernelImplSrc = escalationMod.slice(kernelImplIdx);
  assert.equal(
    /pub\s+fn\s+list_approval_inbox\b/.test(kernelImplSrc),
    false,
    'KernelRuntime::list_approval_inbox must be pub(crate), not pub',
  );
  assert.ok(
    /pub\(crate\)\s+fn\s+list_approval_inbox\b/.test(kernelImplSrc),
    'KernelRuntime::list_approval_inbox must remain pub(crate) inside ha-runtime',
  );
  assert.equal(
    /pub\s+runtime\s*:/.test(escalationMod),
    false,
    'ApprovalInboxQueryHandle must not expose a public runtime field',
  );

  // Pure FSM crate/module zero-IO boundary: no direct filesystem, process, network, or wall-clock IO
  // anywhere in ha-operators/src/fsm production code (ticket fold behavioral equivalence & public API
  // are locked directly by ha-runtime Rust behavioral tests).
  const fsmIoViolations = [];
  for (const file of walkFiles(path.join(ROOT, 'crates/ha-operators/src/fsm'), ['.rs'])) {
    const rel = path.relative(ROOT, file).replace(/\\/g, '/');
    if (rel.endsWith('_tests.rs')) continue;
    const prod = stripLineComments(stripCfgTestItems(fs.readFileSync(file, 'utf8')));
    const bad = checkPureFoldNoIo(prod);
    if (bad.length > 0) fsmIoViolations.push(`${rel}: ${bad.join(', ')}`);
  }
  assert.deepEqual(fsmIoViolations, [], `ha-operators/src/fsm production modules must stay IO-free: ${fsmIoViolations.join('; ')}`);

  // Ticket ledger unique owner boundary: only tickets.rs (and storage.rs backup manifest) may reference tickets.jsonl
  const runtimeAndServerProd = {};
  for (const dir of ['crates/ha-runtime/src', 'crates/ha-server/src']) {
    for (const file of walkFiles(path.join(ROOT, dir), ['.rs'])) {
      const rel = path.relative(ROOT, file).replace(/\\/g, '/');
      if (rel.endsWith('_tests.rs')) continue;
      runtimeAndServerProd[rel] = stripCfgTestItems(fs.readFileSync(file, 'utf8'));
    }
  }
  assert.deepEqual(
    checkTicketLedgerUniqueOwner(runtimeAndServerProd),
    [],
    'tickets.jsonl must be owned exclusively by crates/ha-runtime/src/tickets.rs',
  );

  // 2. Stage 1 CI trigger & fail-closed checks
  const dryRules = execFileSync(
    'node',
    ['scripts/run-ci.mjs', '--dry-run', '--files', 'tests/release/arch-gates.test.mjs'],
    { cwd: ROOT, encoding: 'utf8' },
  );
  assert.ok(dryRules.includes('test:gates'), 'modifying arch-gates.test.mjs must trigger test:gates');

  const dryAppsdk = execFileSync(
    'node',
    ['scripts/run-ci.mjs', '--dry-run', '--files', '.appsdk/project.json'],
    { cwd: ROOT, encoding: 'utf8' },
  );
  assert.ok(dryAppsdk.includes('test:gates'), 'modifying .appsdk/project.json must trigger test:gates');

  let failedClosed = false;
  try {
    execFileSync(
      'node',
      ['scripts/run-ci.mjs', '--dry-run', '--base', '__nonexistent_ref_stage1_test__'],
      { cwd: ROOT, encoding: 'utf8', stdio: 'pipe' },
    );
  } catch (err) {
    failedClosed = err.status !== 0;
  }
  assert.equal(failedClosed, true, 'run-ci.mjs must fail closed when git diff base cannot be resolved');

  // 3. Negative self-proofs: prove validators reject real violations
  assert.ok(
    checkApprovalInboxNarrowHandler('pub async fn get_approvals_inbox(State(st): State<AppState>) -> Json<Value>').length > 0,
    'negative proof: wide AppState handler must be rejected',
  );
  assert.ok(
    checkPureFoldNoIo('pub fn fold_ticket_journal() { let _ = std::fs::read_to_string("x"); }').length > 0,
    'negative proof: std::fs inside pure fold must be rejected',
  );
  assert.ok(
    checkTicketLedgerUniqueOwner({ 'crates/ha-runtime/src/bypass.rs': 'let p = "tickets.jsonl";' }).length > 0,
    'negative proof: tickets.jsonl bypass outside tickets.rs must be rejected',
  );
});

test('gate_stage3_gateway_no_write_guard_and_node_pool_write_fallback_safety', async () => {
  const gwSrc = stripRustTests(fs.readFileSync(path.join(ROOT, 'crates/ha-runtime/src/gateway.rs'), 'utf8'));
  assert.equal(/ClusterWriteGuard/.test(gwSrc), false, 'gateway.rs must not expose ClusterWriteGuard');
  assert.equal(/impl\s+DerefMut/.test(gwSrc), false, 'gateway.rs must not expose DerefMut lock guards');
  assert.equal(/\bfn\s+write_cluster\b/.test(gwSrc), false, 'OrchestrationGateway must not expose write_cluster');
  assert.ok(
    /\bfn\s+publish_local_infra_state\b/.test(gwSrc),
    'OrchestrationGateway must expose explicit publish_local_infra_state command',
  );

  const poolMod = await import(new URL('../../docs/ui/api/node-pool.js', import.meta.url).href);
  assert.equal(poolMod.isReadOnlyNodeRequest('/api/meta', { method: 'GET' }), true);
  assert.equal(poolMod.isReadOnlyNodeRequest('/api/tasks', { method: 'POST' }), false);
  assert.equal(poolMod.isReadOnlyNodeRequest('/acp', { method: 'POST', acpMethod: 'tasks/list' }), true);
  assert.equal(poolMod.isReadOnlyNodeRequest('/acp', { method: 'POST', acpMethod: 'unknown/write' }), false);

  const calls = [];
  const pool = poolMod.createNodePool({
    anchorBaseUrl: 'http://100.64.0.1:10086',
    clientFactory: (baseUrl) => ({
      requestJson: async (p, opts = {}) => {
        calls.push({ baseUrl, path: p, method: opts.method || 'GET', headers: opts.headers || {} });
        if (baseUrl === 'http://100.64.0.1:10086' && p === '/api/nodes') {
          return {
            ok: true,
            selfNodeId: 'ceo-node',
            activeCeoNodeId: 'ceo-node',
            nodes: [
              { nodeId: 'ceo-node', isSelf: true, online: true, endpointUrl: 'http://100.64.0.1:10086' },
              { nodeId: 'worker-w', isSelf: false, online: true, endpointUrl: 'http://100.64.0.3:10086', proxyBase: '/api/nodes/worker-w/proxy' },
            ],
          };
        }
        if (baseUrl === 'http://100.64.0.3:10086') {
          throw new Error('ECONNRESET');
        }
        return { ok: true, via: baseUrl, headers: opts.headers || {} };
      },
      getDaemonMeta: async () => ({ ok: true }),
    }),
  });
  await pool.discoverNodes();

  // Normal write POST dropping direct connection must NOT auto-retry via anchor proxy
  let writeErr = null;
  try {
    await pool.requestNode('worker-w', '/api/tasks', { method: 'POST', body: '{}' });
  } catch (e) {
    writeErr = e;
  }
  assert.ok(writeErr && writeErr.unknownOutcome === true, 'dropped write must report unknownOutcome');
  const proxyWriteCalls = calls.filter((c) => c.baseUrl.includes('/proxy') && c.path === '/api/tasks');
  assert.equal(proxyWriteCalls.length, 0, 'normal write must trigger ZERO proxy retries');

  // Unknown ACP method dropping direct connection must NOT auto-retry via anchor proxy
  pool._directReachable.delete('worker-w');
  pool._clients.delete('worker-w');
  let acpErr = null;
  try {
    await pool.acpCall('worker-w', 'custom/mutate', { x: 1 });
  } catch (e) {
    acpErr = e;
  }
  assert.ok(acpErr && acpErr.unknownOutcome === true, 'dropped unknown ACP call must report unknownOutcome');
  const proxyAcpCalls = calls.filter((c) => c.baseUrl.includes('/proxy') && c.path === '/acp');
  assert.equal(proxyAcpCalls.length, 0, 'unknown ACP method must trigger ZERO proxy retries');

  // Read-only ACP method (ha/tasks.list) falls back to anchor proxy on network error
  pool._directReachable.delete('worker-w');
  pool._clients.delete('worker-w');
  const roAcpRes = await pool.acpCall('worker-w', 'ha/tasks.list', {});
  assert.equal(roAcpRes.ok, true);
  assert.ok(roAcpRes.via.includes('/proxy'), 'read-only ACP method must fall back to proxy');
  pool.dispose();
});

test('gate_sse_runtime_events_single_source_parity: ontology_table.rs RUNTIME_EVENTS_TABLE / RUNTIME_WINDOW_EVENTS_TABLE match ui-route-table.js 1-to-1', async () => {
  const ontologySrc = stripRustTests(
    fs.readFileSync(path.join(ROOT, 'crates/ha-config/src/ontology_table.rs'), 'utf8'),
  );
  const eventsBlock = ontologySrc.match(/pub static RUNTIME_EVENTS_TABLE:\s*&\[RuntimeEventRow\]\s*=\s*&\[([\s\S]*?)\];/);
  assert.ok(eventsBlock, 'ontology_table.rs must define RUNTIME_EVENTS_TABLE');

  const rustDeltaMap = {};
  const rowRe = /ev\(\s*"([^"]+)"[\s\S]*?(?:true|false)\s*,\s*(Some\("([^"]+)"\)|None)\s*,\s*"[^"]+"\s*\)/g;
  for (const m of eventsBlock[1].matchAll(rowRe)) {
    if (m[3]) rustDeltaMap[m[1]] = m[3];
  }
  assert.ok(Object.keys(rustDeltaMap).length >= 45, 'RUNTIME_EVENTS_TABLE must map SSE ui_delta_action entries');

  const winBlock = ontologySrc.match(/pub static RUNTIME_WINDOW_EVENTS_TABLE:\s*&\[\(&str,\s*&str\)\]\s*=\s*&\[([\s\S]*?)\];/);
  assert.ok(winBlock, 'ontology_table.rs must define RUNTIME_WINDOW_EVENTS_TABLE');
  const rustWinMap = {};
  for (const m of winBlock[1].matchAll(/\(\s*"([^"]+)"\s*,\s*"([^"]+)"\s*\)/g)) {
    rustWinMap[m[1]] = m[2];
  }

  const uiRoutes = await import(new URL('../../docs/ui/operators/ui-route-table.js', import.meta.url).href);
  assert.deepEqual(
    { ...uiRoutes.SSE_DELTA_ACTION_TABLE },
    rustDeltaMap,
    'SSE_DELTA_ACTION_TABLE in ui-route-table.js must match RUNTIME_EVENTS_TABLE in ontology_table.rs 1-to-1',
  );
  assert.deepEqual(
    { ...uiRoutes.SSE_WINDOW_EVENT_TABLE },
    rustWinMap,
    'SSE_WINDOW_EVENT_TABLE in ui-route-table.js must match RUNTIME_WINDOW_EVENTS_TABLE in ontology_table.rs 1-to-1',
  );
});

test('gate_ui_status_meta_single_source_parity: status_projection_op.rs *_UI_STATUS_META_TABLE matches op-table.js 1-to-1 and system.rs has zero hand-coded status maps', async () => {
  const systemSrc = stripRustTests(
    fs.readFileSync(path.join(ROOT, 'crates/ha-server/src/routes/system.rs'), 'utf8'),
  );
  assert.ok(
    systemSrc.includes('export_ui_status_schema_json()'),
    'system.rs must delegate UI status schema export to ha_operators::status_projection_op::export_ui_status_schema_json()',
  );
  for (const forbidden of ['"taskStatuses":', '"bugStatuses":', '"ticketStatuses":', '"designStatuses":', '"memoryStatuses":']) {
    assert.ok(
      !systemSrc.includes(forbidden),
      `system.rs must not hardcode duplicate ${forbidden} JSON literals`,
    );
  }

  const projSrc = stripRustTests(
    fs.readFileSync(path.join(ROOT, 'crates/ha-operators/src/status_projection_op.rs'), 'utf8'),
  );
  const opTable = await import(new URL('../../docs/ui/operators/op-table.js', import.meta.url).href);

  const extractBlock = (constName) => {
    const m = projSrc.match(new RegExp(`pub const ${constName}:\\s*&\\[[^\\]]+\\]\\s*=\\s*&\\[([\\s\\S]*?)\\];`));
    assert.ok(m, `status_projection_op.rs must define ${constName}`);
    return m[1];
  };
  const unescapeRustStr = (s) => s.replace(/\\"/g, '"').replace(/\\\\/g, '\\');

  // 1. Bug statuses 1-to-1 (dispatchable ablated: sole truth is availableOperations)
  const bugMap = {};
  for (const m of extractBlock('BUG_UI_STATUS_META_TABLE').matchAll(
    /BugUiStatusMetaRow\s*\{\s*key:\s*"([^"]+)",\s*pending:\s*(true|false),\s*closed:\s*(true|false),\s*label:\s*"([^"]+)"\s*,?\s*\}/g,
  )) {
    bugMap[m[1]] = { pending: m[2] === 'true', closed: m[3] === 'true', label: m[4] };
  }
  assert.ok(Object.keys(bugMap).length === 5, 'BUG_UI_STATUS_META_TABLE must cover all 5 BugStatus rows');
  assert.deepEqual(bugMap, { ...opTable.BUG_STATUS_META });

  // 2. Ticket statuses 1-to-1
  const ticketMap = {};
  for (const m of extractBlock('TICKET_UI_STATUS_META_TABLE').matchAll(
    /TicketUiStatusMetaRow\s*\{\s*key:\s*"([^"]+)",\s*done:\s*(true|false),\s*failed:\s*(true|false),\s*card_cls:\s*"([^"]+)",\s*label:\s*"([^"]+)",\s*badge_cls:\s*"([^"]+)"\s*,?\s*\}/g,
  )) {
    ticketMap[m[1]] = { done: m[2] === 'true', failed: m[3] === 'true', cardCls: m[4], label: m[5], badgeCls: m[6] };
  }
  assert.deepEqual(ticketMap, { ...opTable.TICKET_STATUS_META });

  // 3. Design statuses 1-to-1
  const designMap = {};
  for (const m of extractBlock('DESIGN_UI_STATUS_META_TABLE').matchAll(
    /DesignUiStatusMetaRow\s*\{\s*key:\s*"([^"]+)",\s*running:\s*(true|false),\s*waiting_human:\s*(true|false),\s*active:\s*(true|false),\s*cls:\s*"([^"]+)",\s*dot:\s*"((?:\\.|[^"\\])*)",\s*label:\s*"((?:\\.|[^"\\])*)",\s*btn_text:\s*"((?:\\.|[^"\\])*)"\s*,?\s*\}/g,
  )) {
    designMap[m[1]] = {
      running: m[2] === 'true',
      waitingHuman: m[3] === 'true',
      active: m[4] === 'true',
      cls: m[5],
      dot: unescapeRustStr(m[6]),
      label: unescapeRustStr(m[7]),
      btnText: unescapeRustStr(m[8]),
    };
  }
  assert.deepEqual(designMap, { ...opTable.DESIGN_STATUS_META });

  // 4. Memory statuses 1-to-1
  const memoryMap = {};
  for (const m of extractBlock('MEMORY_UI_STATUS_META_TABLE').matchAll(
    /MemoryUiStatusMetaRow\s*\{\s*key:\s*"([^"]+)",\s*pending:\s*(true|false),\s*approved:\s*(true|false),\s*rejected:\s*(true|false),\s*label:\s*"([^"]+)",\s*badge_cls:\s*"([^"]+)"\s*,?\s*\}/g,
  )) {
    memoryMap[m[1]] = {
      pending: m[2] === 'true',
      approved: m[3] === 'true',
      rejected: m[4] === 'true',
      label: m[5],
      badgeCls: m[6],
    };
  }
  assert.deepEqual(memoryMap, { ...opTable.MEMORY_STATUS_META });

  // 5. Task statuses 1-to-1 (including created.queued === false invariant)
  const taskMap = {};
  for (const m of extractBlock('TASK_UI_STATUS_META_TABLE').matchAll(/TaskUiStatusMetaRow\s*\{([\s\S]*?)\}/g)) {
    const body = m[1];
    const strField = (f) => {
      const fm = body.match(new RegExp(`\\b${f}:\\s*"((?:\\\\.|[^"\\\\])*)"`));
      assert.ok(fm, `missing ${f} in TaskUiStatusMetaRow`);
      return unescapeRustStr(fm[1]);
    };
    const optStrField = (f) => {
      const sm = body.match(new RegExp(`\\b${f}:\\s*Some\\("((?:\\\\.|[^"\\\\])*)"\\)`));
      return sm ? unescapeRustStr(sm[1]) : null;
    };
    const boolField = (f) => {
      const bm = body.match(new RegExp(`\\b${f}:\\s*(true|false)`));
      assert.ok(bm, `missing ${f} in TaskUiStatusMetaRow`);
      return bm[1] === 'true';
    };
    const key = strField('key');
    const row = {
      dot: strField('dot'),
      borderClass: strField('border_class'),
      terminalLabel: strField('terminal_label'),
      cardCls: strField('card_cls'),
      debugCls: strField('debug_cls'),
      shortLabel: strField('short_label'),
      sidebarLabel: strField('sidebar_label'),
      trackCls: strField('track_cls'),
      trackText: strField('track_text'),
      headerText: strField('header_text'),
      headerCls: strField('header_cls'),
      priorityHint: optStrField('priority_hint'),
      activeRun: boolField('active_run'),
      queued: boolField('queued'),
      live: boolField('live'),
      liveOrReview: boolField('live_or_review'),
      waitingOrBlocked: boolField('waiting_or_blocked'),
      reopenable: boolField('reopenable'),
      terminal: boolField('terminal'),
      modelSwitchable: boolField('model_switchable'),
    };
    const intCls = optStrField('internal_track_cls');
    const intTxt = optStrField('internal_track_text');
    const sidebarInternalLabel = optStrField('sidebar_internal_label');
    if (intCls !== null) row.internalTrackCls = intCls;
    if (intTxt !== null) row.internalTrackText = intTxt;
    if (sidebarInternalLabel !== null) row.sidebarInternalLabel = sidebarInternalLabel;
    taskMap[key] = row;
  }
  assert.equal(taskMap.created.queued, false, 'created task status must NOT be marked queued');
  assert.deepEqual(taskMap, { ...opTable.TASK_STATUS_META });
});

test('gate_ui_store_single_schema_and_sse_tables: UI_STORE_SCHEMA_TABLE owns store fields and SSE keeps static boundaries', async () => {
  const storeMod = await import(new URL('../../docs/ui/state/store.js', import.meta.url).href);
  assert.ok(Array.isArray(storeMod.UI_STORE_SCHEMA_TABLE) && storeMod.UI_STORE_SCHEMA_TABLE.length >= 60);
  const seenKeys = new Set();
  for (const col of storeMod.UI_STORE_SCHEMA_TABLE) {
    assert.ok(col.key && !seenKeys.has(col.key), `duplicate or empty UI_STORE_SCHEMA_TABLE key: ${col.key}`);
    assert.equal(typeof col.createDefault, 'function', `UI_STORE_SCHEMA_TABLE[${col.key}] must declare createDefault`);
    seenKeys.add(col.key);
  }
  const fresh = storeMod.createInitialUiStoreState();
  assert.deepEqual(Object.keys(fresh), Array.from(seenKeys));

  const appSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/app.js'), 'utf8');
  assert.ok(
    !appSrc.includes('Object.assign(state,'),
    'app.js must not monkey-patch state via Object.assign(state, ...); all store fields belong in UI_STORE_SCHEMA_TABLE',
  );

  const syncSrc = fs.readFileSync(path.join(ROOT, 'docs/ui/operators/runtime-sync.js'), 'utf8');
  assert.ok(
    !syncSrc.includes("deltaAction === 'patch_task'"),
    'runtime-sync.js must not branch on procedural if/else deltaAction chains',
  );

  // Enforce ZERO undeclared state.<prop> = ... mutations across all UI modules importing store.js state,
  // and ZERO raw domain `.status === '...'` / `.status !== '...'` bypasses outside op-table.js / status-selector.js.
  const walkDir = (dir, pred) => {
    const out = [];
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, ent.name);
      if (ent.isDirectory()) out.push(...walkDir(full, pred));
      else if (ent.isFile() && pred(full)) out.push(full);
    }
    return out;
  };
  const uiFiles = walkDir(path.join(ROOT, 'docs/ui'), (f) => f.endsWith('.js'));
  const undeclaredWrites = [];
  const rawStatusBypasses = [];
  for (const abs of uiFiles) {
    const rel = path.relative(ROOT, abs);
    const txt = fs.readFileSync(abs, 'utf8');
    if (/import\s*\{[^}]*\bstate\b[^}]*\}\s*from\s*['"][^'"]*state\/store\.js['"]/.test(txt)) {
      for (const m of txt.matchAll(/\bstate\.([A-Za-z_][A-Za-z0-9_]*)\s*=(?!=)/g)) {
        if (!seenKeys.has(m[1])) undeclaredWrites.push(`${rel}: state.${m[1]}`);
      }
    }
    if (rel !== 'docs/ui/operators/op-table.js' && rel !== 'docs/ui/operators/status-selector.js') {
      const lines = txt.split('\n');
      for (let i = 0; i < lines.length; i += 1) {
        const line = lines[i];
        const sm = line.match(/\.status\s*(?:===|!==)\s*['"]([a-z_]+)['"]/);
        if (sm && sm[1] !== 'fulfilled' && sm[1] !== 'rejected') {
          rawStatusBypasses.push(`${rel}:${i + 1}: ${line.trim()}`);
        }
      }
    }
  }
  assert.deepEqual(
    undeclaredWrites,
    [],
    `All global store mutations must be declared in UI_STORE_SCHEMA_TABLE, found undeclared writes: ${undeclaredWrites.join(', ')}`,
  );
  assert.deepEqual(
    rawStatusBypasses,
    [],
    `All domain status checks in UI must go through op-table.js / status-selector.js predicates, found raw checks: ${rawStatusBypasses.join(' | ')}`,
  );

  // Enforce single shared Base64 implementation in crates/ha-types/src/codec.rs (zero duplicate hand-rolled base64 encoders).
  const rustFiles = walkDir(path.join(ROOT, 'crates'), (f) => f.endsWith('.rs'));
  const dupBase64 = [];
  for (const abs of rustFiles) {
    const rel = path.relative(ROOT, abs);
    if (rel === 'crates/ha-types/src/codec.rs') continue;
    const prod = stripRustTests(fs.readFileSync(abs, 'utf8'));
    if (/\bfn\s+(?:encode_base64|base64_encode|base64url_encode|base64_decode|base64url_decode)\b/.test(prod)) {
      dupBase64.push(rel);
    }
  }
  assert.deepEqual(dupBase64, [], `Base64 codec must exist solely in ha-types::codec, found duplicates: ${dupBase64.join(', ')}`);
});

test('gate_sse_consumption: real controller consumes task and credential events and fences obsolete streams', { timeout: 3000 }, async (t) => {
  const { createRuntimeSyncController } = await import('../../docs/ui/operators/runtime-sync.js');
  const { createInitialUiStoreState } = await import('../../docs/ui/state/store.js');
  const globals = ['document', 'window', 'EventSource'].map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]);
  const streams = [];
  const calls = [];
  const windows = [];
  const modals = [];
  let url = 'http://node-a/api/events';
  let rendered;
  const renderDone = new Promise((resolve) => { rendered = resolve; });
  class Stream extends EventTarget {
    closed = false;
    close() { this.closed = true; }
    emit(kind, data) {
      const ev = new Event('update');
      ev.data = JSON.stringify({ kind, data });
      this.dispatchEvent(ev);
    }
  }
  try {
    globalThis.document = { hidden: false, getElementById: () => null, querySelector: () => null };
    globalThis.window = { dispatchEvent: (ev) => { windows.push(ev); } };
    globalThis.EventSource = Stream;
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const state = createInitialUiStoreState();
    state.viewMode = 'task';
    state.projId = 'sse-project';
    const task = { taskId: 'sse-task', projectId: 'sse-project', title: 'SSE updated task', status: 'running' };
    const controller = createRuntimeSyncController({
      state, buildDaemonUrl: () => url, els: {},
      apiClient: {
        openEventStream: (route) => { assert.equal(route, '/api/events'); const stream = new Stream(); streams.push(stream); return stream; },
        getTaskCompact: async (id) => { calls.push(id); return { task, tasksVersion: 7 }; },
        getStateSnapshot: async () => ({ unchanged: true }),
      },
      appRenderer: { schedule: async () => { rendered(); } },
      openVaultModal: (args) => { modals.push(args); },
    });
    controller.syncEventStreamTarget();
    streams[0].emit('unregistered.event', { taskId: 'ignored' });
    t.mock.timers.tick(1000);
    assert.deepEqual(calls, []);
    assert.deepEqual(modals, []);
    assert.deepEqual(windows, []);

    streams[0].emit('task.updated', { taskId: task.taskId });
    t.mock.timers.tick(1000);
    await renderDone;
    assert.deepEqual(calls, [task.taskId]);
    assert.deepEqual(state.tasks.find((item) => item.taskId === task.taskId), task);
    assert.equal(state.tasksVersion, 7);

    streams[0].emit('vault.credential_required', { deviceKey: 'node-a', machineName: 'Host A', username: 'user', credentialKind: 'sudo', reason: 'install' });
    assert.equal(modals.length, 1);
    assert.equal(modals[0].deviceKey, 'node-a');
    assert.equal(modals[0].reason, 'install');
    url = 'http://node-b/api/events';
    controller.syncEventStreamTarget();
    assert.equal(streams[0].closed, true);
    streams[0].emit('task.updated', { taskId: 'obsolete' });
    streams[0].emit('vault.credential_required', { deviceKey: 'obsolete' });
    t.mock.timers.tick(1000);
    assert.deepEqual(calls, [task.taskId]);
    assert.equal(modals.length, 1);
  } finally {
    streams.forEach((stream) => stream.close());
    t.mock.timers.reset();
    for (const [key, descriptor] of globals) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  }
});

test('gate_b6_build_rerun_and_single_design_dedup: build.rs self-watch, single JsonOpArgs/path-lock, single UI op mutation table, and single esc/timestamp helpers', async () => {
  // 1. Every build.rs using cargo:rerun-if-changed must also watch build.rs itself
  const buildRsPath = path.join(ROOT, 'crates/ha-config/build.rs');
  const buildRsSrc = fs.readFileSync(buildRsPath, 'utf8');
  assert.ok(
    buildRsSrc.includes('cargo:rerun-if-changed=build.rs'),
    'crates/ha-config/build.rs must emit cargo:rerun-if-changed=build.rs to prevent stale incremental OUT_DIR tables',
  );

  // 2. Single JsonOpArgs struct in crates/ha-types/src/op_args.rs (no duplicate struct ToolArgs / struct JsonOpArgs)
  //    and zero ad-hoc file-append/document OnceLock mutexes outside crates/ha-types/src/atomic_fs.rs
  const rsFiles = walkFiles(path.join(ROOT, 'crates'), ['.rs']);
  const dupArgStructs = [];
  const dupFileLocks = [];
  for (const abs of rsFiles) {
    const rel = path.relative(ROOT, abs).replace(/\\/g, '/');
    const prod = stripRustTests(fs.readFileSync(abs, 'utf8'));
    if (rel !== 'crates/ha-types/src/op_args.rs' && /\bstruct\s+(?:JsonOpArgs|ToolArgs)\b/.test(prod)) {
      dupArgStructs.push(rel);
    }
    if (rel !== 'crates/ha-types/src/atomic_fs.rs' && /\b(?:DOC_LOCKS|DISPATCH_LOG_LOCK|ERROR_INDEX_LOCK|USAGE_LEDGER_LOCK)\b/.test(prod)) {
      dupFileLocks.push(rel);
    }
  }
  assert.deepEqual(dupArgStructs, [], `JsonOpArgs must be defined solely in ha-types::op_args, found duplicates: ${dupArgStructs.join(', ')}`);
  assert.deepEqual(dupFileLocks, [], `Per-path file locks & JSONL appends must route through ha-types::atomic_fs, found duplicates: ${dupFileLocks.join(', ')}`);

  // 3. 100% of UI domain mutations live in API_OP_METHOD_TABLE (API_REST_METHOD_TABLE has zero PUT/PATCH/DELETE and only sendChat POST),
  //    and every [resource, op] in API_OP_METHOD_TABLE is declared in ha-config::HTTP_UI_OP_CONTRACT_TABLE
  const apiMod = await import(new URL('../../docs/ui/api/client.js', import.meta.url).href);
  const restWriteLeaks = apiMod.API_REST_METHOD_TABLE
    .filter(([, verb, pathSpec]) => !(verb === 'GET' || (verb === 'POST' && pathSpec === '/api/chat')))
    .map(([name, verb, pathSpec]) => `${name} (${verb} ${typeof pathSpec === 'function' ? '<fn>' : pathSpec})`);
  assert.deepEqual(
    restWriteLeaks,
    [],
    `All UI domain mutations must live in API_OP_METHOD_TABLE (POST /api/op/{resource}/{id}); found REST write leaks: ${restWriteLeaks.join(', ')}`,
  );

  const opContractSrc = stripRustTests(
    fs.readFileSync(path.join(ROOT, 'crates/ha-config/src/op_contract_table.rs'), 'utf8'),
  );
  const declaredHttpUiOps = new Set(
    [...opContractSrc.matchAll(/\bhttp_op\(\s*"([^"]+)"/g)].map((m) => m[1]),
  );
  const missingContracts = [];
  for (const [methodName, resource, , op] of apiMod.API_OP_METHOD_TABLE) {
    const key = `${resource}.${op}`;
    if (!declaredHttpUiOps.has(key)) {
      missingContracts.push(`${methodName} -> ${key}`);
    }
  }
  assert.deepEqual(
    missingContracts,
    [],
    `Every API_OP_METHOD_TABLE entry must exist in ha-config::HTTP_UI_OP_CONTRACT_TABLE; missing: ${missingContracts.join(', ')}`,
  );

  // 4. Single HTML-escape (`function esc`) implementation across docs/ui/ (solely in docs/ui/operators/op-table.js)
  const uiFiles = walkFiles(path.join(ROOT, 'docs/ui'), ['.js']);
  const dupEsc = [];
  for (const abs of uiFiles) {
    const rel = path.relative(ROOT, abs).replace(/\\/g, '/');
    if (rel === 'docs/ui/operators/op-table.js') continue;
    const txt = fs.readFileSync(abs, 'utf8');
    if (/\bfunction\s+(?:esc|escapeAttr|escapeHtml)\s*\(/.test(txt)) {
      dupEsc.push(rel);
    }
  }
  assert.deepEqual(dupEsc, [], `HTML escaping function must exist solely in docs/ui/operators/op-table.js, found duplicates: ${dupEsc.join(', ')}`);
});
