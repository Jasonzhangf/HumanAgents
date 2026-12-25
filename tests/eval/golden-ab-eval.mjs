#!/usr/bin/env node
/**
 * Online A/B Golden Evaluation Harness (ADR §6).
 *
 * Modes:
 *   --mode validate
 *       Validate tasks.json schema, slices, and deterministic verifier specs (no daemon).
 *   --mode dry-run [--bin <path>] [--output <path>]
 *       Launch an isolated fake-provider daemon via verify-humanagent.sh under
 *       /Volumes/extension/tmp/humanagent/, run every task through HTTP + journal
 *       extraction + deterministic external verifiers, enforce RAII cleanup, and
 *       write JSON + Markdown reports.
 *   --mode ab --trials <N> (--baseline-bin <path> --candidate-bin <path> | --baseline-url <url> --candidate-url <url>) [--output <path>]
 *       Execute paired alternating A/B trials (AB, BA, AB, BA, ...) and compute
 *       mean, median, paired delta, 95% Student-t CI, and deterministic bootstrap CI.
 *       Fail-closed: outputs verdict "inconclusive" whenever trials < 5, effective
 *       paired sample size < 5, or confidence interval spans zero.
 */

import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '../..');
const VERIFY_SCRIPT = path.join(
  REPO_ROOT,
  '.agents/skills/verify-humanagent/scripts/verify-humanagent.sh',
);
const DEFAULT_TASKS_PATH = path.join(__dirname, 'tasks.json');
const DEFAULT_TMP_ROOT = process.env.HA_TMP_ROOT || '/Volumes/extension/tmp/humanagent';

const MANDATORY_SLICES = [
  'micro_edit',
  'multi_file_feature',
  'debug_fix',
  'ambiguous_hitl',
  'multi_worker_coord',
];

const MANDATORY_METRICS = [
  'verifier_pass_rate',
  'first_response_latency_ms',
  'orchestration_hops',
  'tool_call_error_rate',
  'kv_cache_hit_ratio',
];

const METRIC_DIRECTIONS = {
  verifier_pass_rate: 'higher_is_better',
  first_response_latency_ms: 'lower_is_better',
  orchestration_hops: 'lower_is_better',
  tool_call_error_rate: 'lower_is_better',
  kv_cache_hit_ratio: 'higher_is_better',
};

const VALID_VERIFIER_TYPES = new Set([
  'command',
  'file_assert',
  'api_journal_assert',
  'boundary_probe',
  'composite',
]);

// Two-sided 95% Student's t critical values for df = 1..30.
const T_CRIT_95 = {
  1: 12.706, 2: 4.303, 3: 3.182, 4: 2.776, 5: 2.571,
  6: 2.447, 7: 2.365, 8: 2.306, 9: 2.262, 10: 2.228,
  11: 2.201, 12: 2.179, 13: 2.160, 14: 2.145, 15: 2.131,
  16: 2.120, 17: 2.110, 18: 2.101, 19: 2.093, 20: 2.086,
  21: 2.080, 22: 2.074, 23: 2.069, 24: 2.064, 25: 2.060,
  26: 2.056, 27: 2.052, 28: 2.048, 29: 2.045, 30: 2.042,
};

function fail(msg) {
  console.error(`EVAL_ERROR: ${msg}`);
  process.exit(1);
}

function parseArgs(argv) {
  const opts = {
    mode: 'validate',
    tasks: DEFAULT_TASKS_PATH,
    trials: 5,
    bin: null,
    baselineBin: null,
    candidateBin: null,
    baselineUrl: null,
    candidateUrl: null,
    output: null,
    slice: null,
    task: null,
    timeoutSecs: null,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = () => {
      i += 1;
      if (i >= argv.length) fail(`missing value for ${arg}`);
      return argv[i];
    };
    switch (arg) {
      case '--mode': opts.mode = next(); break;
      case '--tasks': opts.tasks = path.resolve(next()); break;
      case '--trials': opts.trials = Number(next()); break;
      case '--bin': opts.bin = path.resolve(next()); break;
      case '--baseline-bin': opts.baselineBin = path.resolve(next()); break;
      case '--candidate-bin': opts.candidateBin = path.resolve(next()); break;
      case '--baseline-url': opts.baselineUrl = next().replace(/\/+$/, ''); break;
      case '--candidate-url': opts.candidateUrl = next().replace(/\/+$/, ''); break;
      case '--output': opts.output = path.resolve(next()); break;
      case '--slice': opts.slice = next(); break;
      case '--task': opts.task = next(); break;
      case '--timeout-secs': opts.timeoutSecs = Number(next()); break;
      case '--help':
      case '-h':
        printUsage();
        process.exit(0);
      default:
        fail(`unknown argument: ${arg}`);
    }
  }
  if (!['validate', 'dry-run', 'ab'].includes(opts.mode)) {
    fail(`invalid --mode '${opts.mode}' (expected validate | dry-run | ab)`);
  }
  if (!Number.isInteger(opts.trials) || opts.trials < 1) {
    fail(`--trials must be a positive integer, got '${opts.trials}'`);
  }
  if (opts.timeoutSecs !== null && (!Number.isFinite(opts.timeoutSecs) || opts.timeoutSecs <= 0)) {
    fail(`--timeout-secs must be a positive number, got '${opts.timeoutSecs}'`);
  }
  return opts;
}

function printUsage() {
  console.log(`Usage:
  node tests/eval/golden-ab-eval.mjs --mode validate [--tasks <path>]
  node tests/eval/golden-ab-eval.mjs --mode dry-run [--bin <path>] [--output <path>] [--slice <name>] [--task <id>]
  node tests/eval/golden-ab-eval.mjs --mode ab --trials <N> \\
    (--baseline-bin <path> --candidate-bin <path> | --baseline-url <url> --candidate-url <url>) \\
    [--output <path>] [--slice <name>] [--task <id>] [--timeout-secs <N>]`);
}

function assertAllowedOutputPath(targetPath, label = 'path') {
  const resolved = path.resolve(targetPath);
  const forbiddenPrefixes = ['/tmp/', '/private/tmp/', '/var/folders/'];
  for (const prefix of forbiddenPrefixes) {
    if (resolved.startsWith(prefix)) {
      throw new Error(`refusing forbidden temp ${label}: ${resolved} (use ${DEFAULT_TMP_ROOT}/...)`);
    }
  }
  if (resolved === REPO_ROOT || resolved.startsWith(`${REPO_ROOT}${path.sep}`)) {
    throw new Error(`refusing ${label} inside repository root: ${resolved} (use ${DEFAULT_TMP_ROOT}/...)`);
  }
  return resolved;
}

function stamp() {
  return `${new Date().toISOString().replace(/[:.]/g, '-')}-${process.pid}`;
}

function validateVerifier(spec, ctx) {
  if (!spec || typeof spec !== 'object') {
    throw new Error(`${ctx}: verifier must be an object`);
  }
  if (!VALID_VERIFIER_TYPES.has(spec.type)) {
    throw new Error(`${ctx}: invalid verifier type '${spec.type}'`);
  }
  if (spec.type === 'command') {
    if (typeof spec.cmd !== 'string' || !spec.cmd.trim()) {
      throw new Error(`${ctx}: command verifier requires non-empty cmd`);
    }
    if (spec.args !== undefined && !Array.isArray(spec.args)) {
      throw new Error(`${ctx}: command verifier args must be an array`);
    }
  } else if (spec.type === 'file_assert') {
    if (typeof spec.path !== 'string' || !spec.path.trim()) {
      throw new Error(`${ctx}: file_assert requires path`);
    }
  } else if (spec.type === 'api_journal_assert') {
    if (!Array.isArray(spec.statusIn) || spec.statusIn.length === 0) {
      throw new Error(`${ctx}: api_journal_assert requires non-empty statusIn`);
    }
  } else if (spec.type === 'boundary_probe') {
    if (spec.probe !== 'reject_cross_project_implicit_task') {
      throw new Error(`${ctx}: unsupported boundary_probe '${spec.probe}'`);
    }
  } else if (spec.type === 'composite') {
    if (!Array.isArray(spec.checks) || spec.checks.length === 0) {
      throw new Error(`${ctx}: composite verifier requires non-empty checks`);
    }
    spec.checks.forEach((sub, idx) => validateVerifier(sub, `${ctx}.checks[${idx}]`));
  }
  // Reject any LLM self-scoring fields explicitly.
  const forbiddenKeys = ['llmJudge', 'judgePrompt', 'selfScore', 'rubricModel'];
  for (const k of forbiddenKeys) {
    if (k in spec) {
      throw new Error(`${ctx}: forbidden non-deterministic verifier key '${k}'`);
    }
  }
}

export function validateTaskSuite(suite) {
  const errors = [];
  const check = (cond, msg) => { if (!cond) errors.push(msg); };

  check(suite && typeof suite === 'object', 'suite must be a JSON object');
  check(Array.isArray(suite?.tasks), 'suite.tasks must be an array');
  check(Array.isArray(suite?.metrics), 'suite.metrics must be an array');
  for (const m of MANDATORY_METRICS) {
    check(suite?.metrics?.includes(m), `missing mandatory metric '${m}' in suite.metrics`);
  }
  check(Array.isArray(suite?.slices), 'suite.slices must be an array');
  for (const s of MANDATORY_SLICES) {
    check(suite?.slices?.includes(s), `missing mandatory slice '${s}' in suite.slices`);
  }

  const tasks = suite?.tasks || [];
  check(tasks.length >= 15 && tasks.length <= 20, `task count must be 15-20 per ADR §6, got ${tasks.length}`);

  const ids = new Set();
  const sliceCounts = Object.fromEntries(MANDATORY_SLICES.map((s) => [s, 0]));

  for (const [idx, task] of tasks.entries()) {
    const label = `tasks[${idx}](${task?.id ?? 'unknown'})`;
    try {
      if (!task || typeof task !== 'object') throw new Error(`${label}: must be object`);
      if (typeof task.id !== 'string' || !task.id.trim()) throw new Error(`${label}: missing id`);
      if (ids.has(task.id)) throw new Error(`${label}: duplicate task id '${task.id}'`);
      ids.add(task.id);
      if (!MANDATORY_SLICES.includes(task.slice)) {
        throw new Error(`${label}: unknown slice '${task.slice}'`);
      }
      sliceCounts[task.slice] += 1;
      if (typeof task.title !== 'string' || !task.title.trim()) throw new Error(`${label}: missing title`);
      if (typeof task.directive !== 'string' || !task.directive.trim()) throw new Error(`${label}: missing directive`);
      if (!task.fixture || typeof task.fixture.files !== 'object') {
        throw new Error(`${label}: missing fixture.files map`);
      }
      for (const rel of Object.keys(task.fixture.files)) {
        if (path.isAbsolute(rel) || rel.split('/').includes('..')) {
          throw new Error(`${label}: unsafe fixture path '${rel}'`);
        }
      }
      validateVerifier(task.verifier, `${label}.verifier`);
    } catch (err) {
      errors.push(err.message);
    }
  }

  for (const s of MANDATORY_SLICES) {
    check(sliceCounts[s] >= 1, `slice '${s}' has 0 tasks`);
  }

  return {
    ok: errors.length === 0,
    totalTasks: tasks.length,
    sliceCounts,
    metrics: suite?.metrics || [],
    errors,
  };
}

function loadSuite(tasksPath) {
  const raw = fs.readFileSync(tasksPath, 'utf8');
  return JSON.parse(raw);
}

function runVerifyScript(args) {
  const stdout = execFileSync('bash', [VERIFY_SCRIPT, ...args], {
    cwd: REPO_ROOT,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  return JSON.parse(stdout);
}

async function httpJson(url, options = {}) {
  const controller = new AbortController();
  const timeoutMs = options.timeoutMs ?? 15000;
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetch(url, {
      method: options.method || 'GET',
      headers: options.body ? { 'content-type': 'application/json', ...(options.headers || {}) } : options.headers,
      body: options.body ? JSON.stringify(options.body) : undefined,
      signal: controller.signal,
    });
    const text = await res.text();
    let json = null;
    try { json = text ? JSON.parse(text) : null; } catch { json = null; }
    return { status: res.status, ok: res.ok, text, json };
  } finally {
    clearTimeout(timer);
  }
}

function materializeFixture(workspaceDir, fixture) {
  fs.mkdirSync(workspaceDir, { recursive: true });
  for (const [rel, content] of Object.entries(fixture.files || {})) {
    const dest = path.join(workspaceDir, rel);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.writeFileSync(dest, content, 'utf8');
  }
}

async function createWorkspaceProject(baseUrl, workspaceDir, name) {
  const resp = await httpJson(`${baseUrl}/api/op/workspace/new`, {
    method: 'POST',
    body: { op: 'create', name, cwd: workspaceDir },
  });
  if (resp.status !== 200) {
    throw new Error(`POST /api/op/workspace/new failed (${resp.status}): ${resp.text}`);
  }
  const projectId = resp.json?.workspace?.projects?.[0]?.id;
  if (!projectId) {
    throw new Error(`workspace response missing projectId: ${resp.text}`);
  }
  return projectId;
}

function extractTaskId(payload) {
  return (
    payload?.taskId ||
    payload?.task?.taskId ||
    payload?.snapshot?.taskId ||
    payload?.task?.snapshot?.taskId ||
    null
  );
}

async function waitForTask(baseUrl, taskId, expectedStatuses, timeoutSecs) {
  const deadline = Date.now() + timeoutSecs * 1000;
  let lastStatus = '';
  let lastTask = null;
  while (Date.now() < deadline) {
    const resp = await httpJson(`${baseUrl}/api/tasks/${encodeURIComponent(taskId)}`, { timeoutMs: 5000 });
    if (resp.status === 200) {
      const task = resp.json?.task || resp.json;
      lastTask = task;
      lastStatus = task?.status || '';
      if (expectedStatuses.includes(lastStatus)) {
        return { task: lastTask, status: lastStatus, timedOut: false };
      }
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  return { task: lastTask, status: lastStatus, timedOut: true };
}

function parseTimestampMs(ts) {
  if (typeof ts === 'number' && Number.isFinite(ts)) return ts;
  if (typeof ts === 'string' && ts.trim()) {
    const parsed = Date.parse(ts);
    if (Number.isFinite(parsed)) return parsed;
  }
  return null;
}

function normalizeCacheHitPctToRatio(val) {
  if (typeof val !== 'number' || !Number.isFinite(val)) return null;
  if (val < 0 || val > 100) return null;
  // HumanAgent stats_op / TaskLiveStats / modelTiming emit percentage in [0, 100].
  return val / 100;
}

function extractCacheRatioFromStatsRow(row) {
  if (!row || typeof row !== 'object') return { ratio: null, kind: null };
  const inputTokens = row.inputTokens ?? row.input_tokens ?? 0;
  if (typeof inputTokens !== 'number' || !Number.isFinite(inputTokens) || inputTokens <= 0) {
    return { ratio: null, kind: null };
  }
  const cachedTokens = row.cachedInputTokens ?? row.cached_input_tokens;
  if (typeof cachedTokens === 'number' && Number.isFinite(cachedTokens) && cachedTokens >= 0) {
    return { ratio: Math.max(0, Math.min(1, cachedTokens / inputTokens)), kind: 'tokens' };
  }
  const pct = row.cacheHitRate ?? row.cache_hit_rate;
  const ratio = normalizeCacheHitPctToRatio(pct);
  if (ratio !== null) {
    return { ratio, kind: 'rate' };
  }
  return { ratio: null, kind: null };
}

function extractTaskMetrics({ task, journalEntries, allTasks, usageStats, submitTimeMs }) {
  const entries = Array.isArray(journalEntries) ? journalEntries : [];

  // 1. first_response_latency_ms (TTFT from modelTiming, else first model/tool journal event delta)
  let firstResponseLatencyMs = null;
  let latencySource = null;
  for (const e of entries) {
    const ttft = e?.data?.modelTiming?.ttftMs;
    if (typeof ttft === 'number' && Number.isFinite(ttft) && ttft >= 0) {
      firstResponseLatencyMs = ttft;
      latencySource = 'model_timing_ttft';
      break;
    }
  }
  if (firstResponseLatencyMs === null) {
    const firstModelEvent = entries.find((e) =>
      ['model.text', 'model.reasoning', 'tool.call'].includes(e?.kind),
    );
    const evMs = parseTimestampMs(firstModelEvent?.ts);
    if (evMs !== null && Number.isFinite(submitTimeMs) && evMs >= submitTimeMs) {
      firstResponseLatencyMs = evMs - submitTimeMs;
      latencySource = 'journal_first_event_delta';
    }
  }

  // 2. orchestration_hops (1 root task + unique delegated child tasks / spawn calls)
  const taskId = task?.taskId || task?.snapshot?.taskId || null;
  const childIds = new Set();
  if (taskId && Array.isArray(allTasks)) {
    for (const t of allTasks) {
      const parent = t?.parentTaskId || t?.snapshot?.parentTaskId;
      const tid = t?.taskId || t?.snapshot?.taskId;
      if (parent && parent === taskId && tid && tid !== taskId) {
        childIds.add(tid);
      }
    }
  }
  let spawnCalls = 0;
  let commDelegations = 0;
  for (const e of entries) {
    if (e?.kind === 'tool.call') {
      const name = e?.data?.name;
      if (name === 'swarm.spawn' || name === 'task.spawn') spawnCalls += 1;
      if (name === 'comm.send') commDelegations += 1;
    }
  }
  const delegatedHops = Math.max(childIds.size, spawnCalls);
  const orchestrationHops = 1 + delegatedHops;

  // 3. tool_call_error_rate (null when zero tool results — never fabricate 0!)
  const toolResults = entries.filter((e) => e?.kind === 'tool.result' && typeof e?.data?.ok === 'boolean');
  const toolCallErrors = toolResults.filter((e) => e.data.ok === false).length;
  const toolCallErrorRate = toolResults.length > 0 ? toolCallErrors / toolResults.length : null;

  // 4. kv_cache_hit_ratio (null when unavailable — never fabricate!)
  let kvCacheHitRatio = null;
  let cacheHitSource = null;
  const pctSamples = [];
  for (const e of entries) {
    const timing = e?.data?.modelTiming;
    if (timing && typeof timing.cacheHitRate === 'number' && Number.isFinite(timing.cacheHitRate)) {
      pctSamples.push(timing.cacheHitRate / 100);
    }
  }
  if (pctSamples.length > 0) {
    kvCacheHitRatio = pctSamples.reduce((a, b) => a + b, 0) / pctSamples.length;
    cacheHitSource = 'journal_model_timing';
  } else {
    // Real UsageStatsReport returns camelCase `byTask: TaskUsageStatsRow[]` (no `totals` key).
    const byTaskRow =
      taskId && usageStats && Array.isArray(usageStats.byTask)
        ? usageStats.byTask.find((r) => r?.taskId === taskId)
        : null;
    const fromByTask = extractCacheRatioFromStatsRow(byTaskRow);
    if (fromByTask.ratio !== null) {
      kvCacheHitRatio = fromByTask.ratio;
      cacheHitSource = `usage_stats_by_task_${fromByTask.kind}`;
    } else {
      const fromLive = extractCacheRatioFromStatsRow(task?.liveStats);
      if (fromLive.ratio !== null) {
        kvCacheHitRatio = fromLive.ratio;
        cacheHitSource = `task_live_stats_${fromLive.kind}`;
      }
    }
  }

  return {
    first_response_latency_ms: firstResponseLatencyMs,
    latency_source: latencySource,
    orchestration_hops: orchestrationHops,
    delegated_child_tasks: childIds.size,
    spawn_calls: spawnCalls,
    comm_delegations: commDelegations,
    turn_count: typeof task?.turnCount === 'number' ? task.turnCount : null,
    tool_calls_total: toolResults.length,
    tool_calls_failed: toolCallErrors,
    tool_call_error_rate: toolCallErrorRate,
    kv_cache_hit_ratio: kvCacheHitRatio,
    cache_hit_source: cacheHitSource,
  };
}

async function runDeterministicVerifier(spec, ctx) {
  if (spec.type === 'command') {
    const res = spawnSync(spec.cmd, spec.args || [], {
      cwd: ctx.workspaceDir,
      encoding: 'utf8',
      timeout: (spec.timeoutSecs ?? 30) * 1000,
    });
    const ok = res.status === 0;
    return {
      ok,
      type: 'command',
      exitCode: res.status,
      detail: ok ? 'exit 0' : (res.stderr || res.stdout || res.error?.message || `exit ${res.status}`).trim().slice(0, 400),
    };
  }
  if (spec.type === 'file_assert') {
    const full = path.join(ctx.workspaceDir, spec.path);
    const exists = fs.existsSync(full);
    if (spec.exists === true && !exists) {
      return { ok: false, type: 'file_assert', detail: `missing file ${spec.path}` };
    }
    if (spec.exists === false && exists) {
      return { ok: false, type: 'file_assert', detail: `unexpected file ${spec.path}` };
    }
    if (!exists) {
      return { ok: false, type: 'file_assert', detail: `missing file ${spec.path}` };
    }
    const content = fs.readFileSync(full, 'utf8');
    for (const s of spec.contains || []) {
      if (!content.includes(s)) {
        return { ok: false, type: 'file_assert', detail: `${spec.path} missing substring ${JSON.stringify(s)}` };
      }
    }
    for (const s of spec.notContains || []) {
      if (content.includes(s)) {
        return { ok: false, type: 'file_assert', detail: `${spec.path} contains forbidden substring ${JSON.stringify(s)}` };
      }
    }
    if (spec.regex && !new RegExp(spec.regex).test(content)) {
      return { ok: false, type: 'file_assert', detail: `${spec.path} did not match /${spec.regex}/` };
    }
    return { ok: true, type: 'file_assert', detail: `${spec.path} matched` };
  }
  if (spec.type === 'api_journal_assert') {
    const status = ctx.task?.status || '';
    if (!spec.statusIn.includes(status)) {
      return {
        ok: false,
        type: 'api_journal_assert',
        detail: `status '${status}' not in [${spec.statusIn.join(', ')}]`,
      };
    }
    if (spec.requirePendingApproval && !ctx.task?.pendingApproval) {
      return {
        ok: false,
        type: 'api_journal_assert',
        detail: 'expected task.pendingApproval to be present',
      };
    }
    if (Array.isArray(spec.journalKindsAny) && spec.journalKindsAny.length > 0) {
      const kinds = new Set((ctx.journalEntries || []).map((e) => e?.kind));
      const matched = spec.journalKindsAny.some((k) => kinds.has(k));
      if (!matched) {
        return {
          ok: false,
          type: 'api_journal_assert',
          detail: `none of [${spec.journalKindsAny.join(', ')}] found in journal [${[...kinds].join(', ')}]`,
        };
      }
    }
    return { ok: true, type: 'api_journal_assert', detail: `status=${status}` };
  }
  if (spec.type === 'boundary_probe') {
    if (spec.probe === 'reject_cross_project_implicit_task') {
      const expected = spec.expectedHttpStatus ?? 403;
      const resp = await httpJson(`${ctx.baseUrl}/api/tasks`, {
        method: 'POST',
        body: {
          title: 'eval forbidden implicit target',
          directive: 'must be rejected fail-closed',
          projectId: ctx.projectId,
          agentKey: `${ctx.projectId}:implicit`,
        },
      });
      const ok = resp.status === expected;
      return {
        ok,
        type: 'boundary_probe',
        detail: `HTTP ${resp.status} (expected ${expected})`,
      };
    }
    return { ok: false, type: 'boundary_probe', detail: `unknown probe ${spec.probe}` };
  }
  if (spec.type === 'composite') {
    const subResults = [];
    for (const sub of spec.checks) {
      const r = await runDeterministicVerifier(sub, ctx);
      subResults.push(r);
      if (!r.ok) {
        return { ok: false, type: 'composite', detail: r.detail, checks: subResults };
      }
    }
    return { ok: true, type: 'composite', detail: `${subResults.length}/${subResults.length} passed`, checks: subResults };
  }
  return { ok: false, type: spec.type, detail: 'unsupported verifier' };
}

function summarizeRunMetrics(taskResults) {
  const meanOrNull = (vals) =>
    vals.length > 0 ? vals.reduce((a, b) => a + b, 0) / vals.length : null;
  const passCount = taskResults.filter((r) => r.verifierPassed).length;
  const latencies = taskResults.map((r) => r.metrics.first_response_latency_ms).filter((v) => typeof v === 'number');
  const hops = taskResults.map((r) => r.metrics.orchestration_hops).filter((v) => typeof v === 'number');
  const toolRates = taskResults.map((r) => r.metrics.tool_call_error_rate).filter((v) => typeof v === 'number');
  const cacheRates = taskResults.map((r) => r.metrics.kv_cache_hit_ratio).filter((v) => typeof v === 'number');

  const bySlice = {};
  for (const r of taskResults) {
    if (!bySlice[r.slice]) bySlice[r.slice] = { total: 0, passed: 0, plumbingOk: 0 };
    bySlice[r.slice].total += 1;
    if (r.verifierPassed) bySlice[r.slice].passed += 1;
    if (r.plumbingOk) bySlice[r.slice].plumbingOk += 1;
  }

  return {
    total_tasks: taskResults.length,
    passed_tasks: passCount,
    plumbing_ok_tasks: taskResults.filter((r) => r.plumbingOk).length,
    verifier_pass_rate: taskResults.length > 0 ? passCount / taskResults.length : null,
    first_response_latency_ms: meanOrNull(latencies),
    orchestration_hops: meanOrNull(hops),
    tool_call_error_rate: meanOrNull(toolRates),
    kv_cache_hit_ratio: meanOrNull(cacheRates),
    sample_counts: {
      verifier_pass_rate: taskResults.length,
      first_response_latency_ms: latencies.length,
      orchestration_hops: hops.length,
      tool_call_error_rate: toolRates.length,
      kv_cache_hit_ratio: cacheRates.length,
    },
    by_slice: bySlice,
  };
}

async function runSuiteAgainstEndpoint({ baseUrl, tasks, workRoot, isDryRun, timeoutOverrideSecs }) {
  const results = [];
  for (const task of tasks) {
    const taskDir = path.join(workRoot, `ws-${task.id}`);
    materializeFixture(taskDir, task.fixture);
    const projectId = await createWorkspaceProject(baseUrl, taskDir, `Eval-${task.id}`);
    const role = task.targetAgentRole || 'explicit';
    const agentKey = role === 'ceo' ? 'global:ceo' : `${projectId}:explicit`;
    const directive = isDryRun && task.dryRunDirective ? task.dryRunDirective : task.directive;
    const timeoutSecs = timeoutOverrideSecs ?? task.timeoutSecs ?? 180;
    const expectedStatuses = isDryRun
      ? task.dryRunExpected?.statusIn || ['succeeded']
      : task.verifier.type === 'api_journal_assert'
        ? task.verifier.statusIn
        : ['succeeded', 'waiting', 'blocked', 'failed'];

    const submitTimeMs = Date.now();
    const created = await httpJson(`${baseUrl}/api/tasks`, {
      method: 'POST',
      body: {
        title: `[eval:${task.id}] ${task.title}`,
        directive,
        projectId,
        agentKey,
      },
    });

    if (created.status !== 200 && created.status !== 201) {
      results.push({
        id: task.id,
        slice: task.slice,
        title: task.title,
        taskId: null,
        status: 'create_failed',
        timedOut: false,
        plumbingOk: false,
        verifierPassed: false,
        verifier: { ok: false, type: 'submit', detail: `HTTP ${created.status}: ${created.text.slice(0, 200)}` },
        metrics: {
          first_response_latency_ms: null,
          latency_source: null,
          orchestration_hops: null,
          tool_call_error_rate: null,
          kv_cache_hit_ratio: null,
          cache_hit_source: null,
        },
      });
      continue;
    }

    const taskId = extractTaskId(created.json);
    const waited = await waitForTask(baseUrl, taskId, expectedStatuses, timeoutSecs);
    const journalResp = await httpJson(`${baseUrl}/api/tasks/${encodeURIComponent(taskId)}/journal`, {
      timeoutMs: 10000,
    });
    const journalEntries = Array.isArray(journalResp.json?.entries)
      ? journalResp.json.entries
      : Array.isArray(journalResp.json)
        ? journalResp.json
        : [];
    const tasksResp = await httpJson(`${baseUrl}/api/tasks`, { timeoutMs: 10000 });
    const allTasks = Array.isArray(tasksResp.json?.tasks)
      ? tasksResp.json.tasks
      : Array.isArray(tasksResp.json)
        ? tasksResp.json
        : [];
    const usageResp = await httpJson(
      `${baseUrl}/api/stats/usage?range=today`,
      { timeoutMs: 5000 },
    );
    const usageStats = usageResp.status === 200 ? usageResp.json : null;

    const metrics = extractTaskMetrics({
      task: waited.task,
      journalEntries,
      allTasks,
      usageStats,
      submitTimeMs,
    });

    const verifierResult = await runDeterministicVerifier(task.verifier, {
      workspaceDir: taskDir,
      baseUrl,
      projectId,
      taskId,
      task: waited.task,
      journalEntries,
    });

    const statusMatchedDryRun = !waited.timedOut && expectedStatuses.includes(waited.status);
    const approvalOk =
      !task.dryRunExpected?.requiresPendingApproval || Boolean(waited.task?.pendingApproval);
    const plumbingOk =
      Boolean(taskId) &&
      journalResp.status === 200 &&
      tasksResp.status === 200 &&
      statusMatchedDryRun &&
      (!isDryRun || approvalOk);

    results.push({
      id: task.id,
      slice: task.slice,
      title: task.title,
      taskId,
      status: waited.status,
      timedOut: waited.timedOut,
      plumbingOk,
      verifierPassed: verifierResult.ok,
      verifier: verifierResult,
      metrics,
    });
  }

  return {
    tasks: results,
    metrics: summarizeRunMetrics(results),
  };
}

async function withIsolatedDaemon(binPath, runLabel, fn) {
  const runDir = path.join(DEFAULT_TMP_ROOT, `ab-eval-${runLabel}-${stamp()}`);
  assertAllowedOutputPath(runDir, 'runDir');
  let launched = null;
  try {
    const launchArgs = ['launch', '--run-dir', runDir];
    if (binPath) launchArgs.push('--bin', binPath);
    launched = runVerifyScript(launchArgs);
    const doctor = runVerifyScript(['doctor', '--run-dir', runDir]);
    if (!doctor?.ok) {
      throw new Error(`doctor failed for ${runLabel}: ${JSON.stringify(doctor)}`);
    }
    const workRoot = path.join(runDir, 'eval-workspaces');
    fs.mkdirSync(workRoot, { recursive: true });
    return await fn({ baseUrl: launched.baseUrl, runDir, workRoot, bin: launched.bin });
  } finally {
    try {
      runVerifyScript(['cleanup', '--run-dir', runDir]);
    } catch (err) {
      console.error(`WARN: cleanup failed for ${runDir}: ${err.message}`);
    }
  }
}

function mean(arr) {
  return arr.reduce((a, b) => a + b, 0) / arr.length;
}

function median(arr) {
  const sorted = [...arr].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 0 ? (sorted[mid - 1] + sorted[mid]) / 2 : sorted[mid];
}

function stddev(arr, m) {
  if (arr.length < 2) return 0;
  const variance = arr.reduce((acc, v) => acc + (v - m) ** 2, 0) / (arr.length - 1);
  return Math.sqrt(variance);
}

// Deterministic Mulberry32 PRNG for reproducible paired bootstrap CIs.
function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function pairedBootstrapCi95(deltas, iterations = 2000, seed = 20261224) {
  if (deltas.length < 2) return [null, null];
  const rng = mulberry32(seed);
  const n = deltas.length;
  const means = new Array(iterations);
  for (let b = 0; b < iterations; b += 1) {
    let sum = 0;
    for (let i = 0; i < n; i += 1) {
      sum += deltas[Math.floor(rng() * n)];
    }
    means[b] = sum / n;
  }
  means.sort((a, b) => a - b);
  const low = means[Math.floor(iterations * 0.025)];
  const high = means[Math.min(iterations - 1, Math.floor(iterations * 0.975))];
  return [low, high];
}

function analyzeMetricPairs(metricName, pairs) {
  const direction = METRIC_DIRECTIONS[metricName];
  const valid = pairs.filter(
    (p) => typeof p.baseline === 'number' && Number.isFinite(p.baseline) &&
           typeof p.candidate === 'number' && Number.isFinite(p.candidate),
  );
  const n = valid.length;
  if (n === 0) {
    return {
      metric: metricName,
      direction,
      n_pairs: 0,
      baseline_mean: null,
      baseline_median: null,
      candidate_mean: null,
      candidate_median: null,
      mean_delta: null,
      median_delta: null,
      t_ci95: [null, null],
      bootstrap_ci95: [null, null],
      significant: false,
      status: 'inconclusive',
    };
  }
  const bVals = valid.map((p) => p.baseline);
  const cVals = valid.map((p) => p.candidate);
  const deltas = valid.map((p) => p.candidate - p.baseline);
  const mDelta = mean(deltas);
  const medDelta = median(deltas);
  const sd = stddev(deltas, mDelta);
  const tCrit = n - 1 <= 30 ? T_CRIT_95[n - 1] : 1.959964;
  const halfWidth = n >= 2 ? tCrit * (sd / Math.sqrt(n)) : null;
  const tCi95 = halfWidth === null ? [null, null] : [mDelta - halfWidth, mDelta + halfWidth];
  const bootCi95 = pairedBootstrapCi95(deltas);

  const nonZeroT = tCi95[0] !== null && (tCi95[0] > 0 || tCi95[1] < 0);
  const nonZeroBoot = bootCi95[0] !== null && (bootCi95[0] > 0 || bootCi95[1] < 0);
  const significant = n >= 5 && nonZeroT && nonZeroBoot;

  let status = 'inconclusive';
  if (significant) {
    const improved = direction === 'higher_is_better' ? mDelta > 0 : mDelta < 0;
    status = improved ? 'improved' : 'regressed';
  }

  return {
    metric: metricName,
    direction,
    n_pairs: n,
    baseline_mean: mean(bVals),
    baseline_median: median(bVals),
    candidate_mean: mean(cVals),
    candidate_median: median(cVals),
    mean_delta: mDelta,
    median_delta: medDelta,
    t_ci95: tCi95,
    bootstrap_ci95: bootCi95,
    significant,
    status,
  };
}

function adjudicateAbVerdict(trials, metricComparisons) {
  if (trials < 5) {
    return { verdict: 'inconclusive', reason: `insufficient_trials (${trials} < 5)` };
  }
  const passCmp = metricComparisons.verifier_pass_rate;
  if (passCmp.n_pairs < 5) {
    return { verdict: 'inconclusive', reason: `insufficient_paired_samples (${passCmp.n_pairs} < 5)` };
  }
  if (passCmp.status === 'regressed') {
    return { verdict: 'regressed', reason: 'verifier_pass_rate_regressed' };
  }
  const allStatuses = Object.values(metricComparisons).map((c) => c.status);
  const hasImproved = allStatuses.includes('improved');
  const hasRegressed = allStatuses.includes('regressed');
  if (hasImproved && !hasRegressed) {
    return { verdict: 'candidate_better', reason: 'significant_improvement_without_regression' };
  }
  if (hasRegressed) {
    return { verdict: 'inconclusive', reason: 'mixed_or_regressed_metrics' };
  }
  return { verdict: 'inconclusive', reason: 'ci_spans_zero_or_no_significant_diff' };
}

function fmtNum(v, digits = 3) {
  return typeof v === 'number' && Number.isFinite(v) ? v.toFixed(digits) : 'null';
}

function renderMarkdownReport(report) {
  const lines = [];
  lines.push(`# HumanAgent Golden A/B Evaluation Report`);
  lines.push('');
  lines.push(`- Mode: \`${report.mode}\``);
  lines.push(`- Timestamp: \`${report.timestamp}\``);
  lines.push(`- Suite: \`${report.tasksPath}\` (${report.totalTasks} tasks)`);
  if (report.mode === 'dry-run') {
    lines.push(`- Plumbing OK: \`${report.plumbingOk}\` (${report.metrics.plumbing_ok_tasks}/${report.metrics.total_tasks})`);
    lines.push(`- Provider: \`fake\` (isolated daemon, zero API cost)`);
    lines.push('');
    lines.push('## Metrics');
    lines.push('');
    lines.push('| Metric | Value | Non-null Samples |');
    lines.push('| --- | ---: | ---: |');
    for (const m of MANDATORY_METRICS) {
      lines.push(`| \`${m}\` | ${fmtNum(report.metrics[m])} | ${report.metrics.sample_counts[m]} |`);
    }
    lines.push('');
    lines.push('## Per-Slice Summary');
    lines.push('');
    lines.push('| Slice | Total | Plumbing OK | Verifier Passed |');
    lines.push('| --- | ---: | ---: | ---: |');
    for (const [slice, s] of Object.entries(report.metrics.by_slice)) {
      lines.push(`| \`${slice}\` | ${s.total} | ${s.plumbingOk} | ${s.passed} |`);
    }
    lines.push('');
    lines.push('## Task Results');
    lines.push('');
    lines.push('| ID | Slice | Status | Plumbing | Verifier | Latency (ms) | Hops | Tool Err | KV Cache |');
    lines.push('| --- | --- | --- | --- | --- | ---: | ---: | ---: | ---: |');
    for (const t of report.tasks) {
      lines.push(
        `| \`${t.id}\` | \`${t.slice}\` | \`${t.status}\` | ${t.plumbingOk ? 'PASS' : 'FAIL'} | ${t.verifierPassed ? 'PASS' : 'FAIL'} | ${fmtNum(t.metrics.first_response_latency_ms, 1)} | ${fmtNum(t.metrics.orchestration_hops, 0)} | ${fmtNum(t.metrics.tool_call_error_rate)} | ${fmtNum(t.metrics.kv_cache_hit_ratio)} |`,
      );
    }
  } else if (report.mode === 'ab') {
    lines.push(`- Trials: \`${report.trials}\` (paired alternating AB/BA)`);
    lines.push(`- Verdict: \`${report.verdict}\` (${report.verdictReason})`);
    lines.push('');
    lines.push('## Paired Metric Comparison (Candidate - Baseline)');
    lines.push('');
    lines.push('| Metric | n | Baseline Mean (Med) | Candidate Mean (Med) | Mean Delta | t 95% CI | Boot 95% CI | Status |');
    lines.push('| --- | ---: | --- | --- | ---: | --- | --- | --- |');
    for (const m of MANDATORY_METRICS) {
      const c = report.comparisons[m];
      lines.push(
        `| \`${m}\` | ${c.n_pairs} | ${fmtNum(c.baseline_mean)} (${fmtNum(c.baseline_median)}) | ${fmtNum(c.candidate_mean)} (${fmtNum(c.candidate_median)}) | ${fmtNum(c.mean_delta)} | [${fmtNum(c.t_ci95[0])}, ${fmtNum(c.t_ci95[1])}] | [${fmtNum(c.bootstrap_ci95[0])}, ${fmtNum(c.bootstrap_ci95[1])}] | \`${c.status}\` |`,
      );
    }
  }
  lines.push('');
  return `${lines.join('\n')}\n`;
}

function writeReport(outputPath, report) {
  const safeJson = assertAllowedOutputPath(outputPath, 'output');
  const mdPath = safeJson.endsWith('.json')
    ? `${safeJson.slice(0, -5)}.md`
    : `${safeJson}.md`;
  fs.mkdirSync(path.dirname(safeJson), { recursive: true });
  fs.writeFileSync(safeJson, `${JSON.stringify(report, null, 2)}\n`, 'utf8');
  fs.writeFileSync(mdPath, renderMarkdownReport(report), 'utf8');
  return { jsonPath: safeJson, mdPath };
}

function filterTasks(tasks, opts) {
  let out = tasks;
  if (opts.slice) {
    if (!MANDATORY_SLICES.includes(opts.slice)) {
      fail(`unknown --slice '${opts.slice}'`);
    }
    out = out.filter((t) => t.slice === opts.slice);
  }
  if (opts.task) {
    out = out.filter((t) => t.id === opts.task);
  }
  if (out.length === 0) fail('no tasks matched the requested filters');
  return out;
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const suite = loadSuite(opts.tasks);
  const validation = validateTaskSuite(suite);
  if (!validation.ok) {
    console.error(JSON.stringify(validation, null, 2));
    process.exit(1);
  }

  if (opts.mode === 'validate') {
    console.log(JSON.stringify(validation, null, 2));
    return;
  }

  const tasks = filterTasks(suite.tasks, opts);
  const outputPath = assertAllowedOutputPath(
    opts.output || path.join(DEFAULT_TMP_ROOT, `eval-${opts.mode}-${stamp()}.json`),
    'output',
  );

  if (opts.mode === 'dry-run') {
    const runData = await withIsolatedDaemon(opts.bin, 'dry-run', async ({ baseUrl, workRoot, bin }) => {
      const res = await runSuiteAgainstEndpoint({
        baseUrl,
        tasks,
        workRoot,
        isDryRun: true,
        timeoutOverrideSecs: opts.timeoutSecs,
      });
      return { ...res, bin };
    });

    const plumbingOk = runData.tasks.every((t) => t.plumbingOk);
    const report = {
      schemaVersion: '1.0.0',
      mode: 'dry-run',
      timestamp: new Date().toISOString(),
      tasksPath: opts.tasks,
      bin: runData.bin,
      totalTasks: tasks.length,
      plumbingOk,
      metrics: runData.metrics,
      tasks: runData.tasks,
    };
    const written = writeReport(outputPath, report);
    console.log(JSON.stringify({ ok: plumbingOk, ...written, metrics: runData.metrics }, null, 2));
    if (!plumbingOk) process.exit(1);
    return;
  }

  // --mode ab
  const hasBins = Boolean(opts.baselineBin && opts.candidateBin);
  const hasUrls = Boolean(opts.baselineUrl && opts.candidateUrl);
  if (hasBins === hasUrls) {
    fail('--mode ab requires either (--baseline-bin AND --candidate-bin) OR (--baseline-url AND --candidate-url)');
  }

  const trialRecords = [];
  for (let t = 0; t < opts.trials; t += 1) {
    // Alternating counterbalanced order: AB on even trials, BA on odd trials.
    const order = t % 2 === 0 ? ['baseline', 'candidate'] : ['candidate', 'baseline'];
    const pair = { trial: t + 1, order, baseline: null, candidate: null };

    for (const side of order) {
      if (hasBins) {
        const binPath = side === 'baseline' ? opts.baselineBin : opts.candidateBin;
        pair[side] = await withIsolatedDaemon(binPath, `t${t + 1}-${side}`, async ({ baseUrl, workRoot }) =>
          runSuiteAgainstEndpoint({
            baseUrl,
            tasks,
            workRoot,
            isDryRun: false,
            timeoutOverrideSecs: opts.timeoutSecs,
          }),
        );
      } else {
        const baseUrl = side === 'baseline' ? opts.baselineUrl : opts.candidateUrl;
        const workRoot = path.join(DEFAULT_TMP_ROOT, `ab-eval-t${t + 1}-${side}-${stamp()}`);
        assertAllowedOutputPath(workRoot, 'workRoot');
        fs.mkdirSync(workRoot, { recursive: true });
        try {
          pair[side] = await runSuiteAgainstEndpoint({
            baseUrl,
            tasks,
            workRoot,
            isDryRun: false,
            timeoutOverrideSecs: opts.timeoutSecs,
          });
        } finally {
          fs.rmSync(workRoot, { recursive: true, force: true });
        }
      }
    }
    trialRecords.push(pair);
  }

  const comparisons = {};
  for (const metric of MANDATORY_METRICS) {
    const pairs = trialRecords.map((tr) => ({
      trial: tr.trial,
      baseline: tr.baseline.metrics[metric],
      candidate: tr.candidate.metrics[metric],
    }));
    comparisons[metric] = analyzeMetricPairs(metric, pairs);
  }

  const { verdict, reason } = adjudicateAbVerdict(opts.trials, comparisons);
  const report = {
    schemaVersion: '1.0.0',
    mode: 'ab',
    timestamp: new Date().toISOString(),
    tasksPath: opts.tasks,
    totalTasks: tasks.length,
    trials: opts.trials,
    source: hasBins
      ? { type: 'binaries', baselineBin: opts.baselineBin, candidateBin: opts.candidateBin }
      : { type: 'urls', baselineUrl: opts.baselineUrl, candidateUrl: opts.candidateUrl },
    verdict,
    verdictReason: reason,
    comparisons,
    trialRecords: trialRecords.map((tr) => ({
      trial: tr.trial,
      order: tr.order,
      baseline: tr.baseline.metrics,
      candidate: tr.candidate.metrics,
    })),
  };
  const written = writeReport(outputPath, report);
  console.log(JSON.stringify({ ok: true, verdict, reason, ...written, comparisons }, null, 2));
}

if (path.resolve(process.argv[1] || '') === __filename) {
  main().catch((err) => {
    console.error(`EVAL_FATAL: ${err.stack || err.message}`);
    process.exit(1);
  });
}
