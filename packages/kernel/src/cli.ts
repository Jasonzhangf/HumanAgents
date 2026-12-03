import { appendFileSync, mkdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createFakeModelStreamer, resolveKernelConfig } from './config-loader.js';
import { createKernelHttpServer } from './http-router.js';
import { TaskRunner } from './runner.js';

function readArg(args: readonly string[], flag: string): string | undefined {
  const idx = args.indexOf(flag);
  return idx >= 0 ? args[idx + 1] : undefined;
}

export function formatCliError(error: unknown, _argv?: readonly string[]): string {
  return error instanceof Error ? error.stack ?? error.message : String(error);
}

function createRunnerFromArgs(
  argv: readonly string[],
  opts?: { readonly skipRecovery?: boolean },
): { runner: TaskRunner; uiRoot: string; port: number; host: string; logsRoot: string; sandboxSummary: string } {
  const uiRoot = resolve(readArg(argv, '--ui-root') ?? process.env.HUMANAGENT_UI_ROOT ?? resolve(process.cwd(), 'docs', 'ui'));
  const portArg = readArg(argv, '--port');
  const cfg = resolveKernelConfig({
    dataRoot: readArg(argv, '--data-root'),
    rccBaseUrl: readArg(argv, '--rcc-url'),
    model: readArg(argv, '--model'),
    provider: readArg(argv, '--provider'),
    port: portArg !== undefined && portArg !== '' && !Number.isNaN(Number(portArg)) ? Number(portArg) : undefined,
    host: readArg(argv, '--host'),
  });
  const workspaceFlag = readArg(argv, '--workspace');
  const workspaceRoot = resolve(workspaceFlag ?? cfg.agentCwd);
  const runner = new TaskRunner({
    dataRoot: cfg.dataRoot,
    logsRoot: cfg.logsRoot,
    workspaceRoot,
    maxConcurrent: cfg.maxConcurrentTasks,
    contextWindowTokens: cfg.contextWindowTokens,
    defaultProjectHighConcurrency: cfg.defaultProjectHighConcurrency,
    defaultProjectMaxConcurrency: cfg.defaultProjectMaxConcurrency,
    projectConcurrency: cfg.projectConcurrency,
    sandbox: cfg.sandbox,
    endpoints: { default: cfg.defaultEndpoint, ...cfg.endpoints },
    providers: cfg.providers,
    subagentDefaults: cfg.subagentDefaults,
    modelStreamer: cfg.providerMode === 'fake' ? createFakeModelStreamer() : undefined,
    skipRecovery: opts?.skipRecovery === true,
  });
  const sandboxSummary = `mode=${cfg.sandbox.mode} network=${cfg.sandbox.network}`;
  return { runner, uiRoot, port: cfg.port, host: cfg.host, logsRoot: cfg.logsRoot, sandboxSummary };
}

export function startKernelCli(argv = process.argv.slice(2)): void {
  const { runner, uiRoot, port, host, logsRoot, sandboxSummary } = createRunnerFromArgs(argv);
  runner.startPatrolLoop();
  const server = createKernelHttpServer(runner, { uiRoot });
  server.listen(port, host, () => {
    const addr = server.address();
    const boundPort = typeof addr === 'object' && addr ? addr.port : port;
    const line = `HumanAgent Kernel listening on http://${host}:${boundPort} [sandbox: ${sandboxSummary}]`;
    console.log(line);
    try {
      mkdirSync(logsRoot, { recursive: true });
      appendFileSync(join(logsRoot, `serve-${boundPort}.log`), `[${new Date().toISOString()}] ${line}\n`, 'utf8');
    } catch {
      // Ignore non-fatal log write failure.
    }
  });
}

export async function main(argv = process.argv.slice(2)): Promise<void> {
  const cmd = argv[0];
  if (cmd === '--help' || cmd === '-h' || cmd === 'help') {
    console.log('Usage: humanagent <serve|run|resume|stop|doctor|session inspect> [--port N] [--host HOST] [--workspace PATH] [--data-root PATH] [--provider rcc|fake] [--model NAME]');
    return;
  }
  if (cmd === 'doctor') {
    const portArg = readArg(argv, '--port');
    const cfg = resolveKernelConfig({
      dataRoot: readArg(argv, '--data-root'),
      rccBaseUrl: readArg(argv, '--rcc-url'),
      model: readArg(argv, '--model'),
      provider: readArg(argv, '--provider'),
      port: portArg !== undefined && portArg !== '' && !Number.isNaN(Number(portArg)) ? Number(portArg) : undefined,
      host: readArg(argv, '--host'),
    });
    console.log(JSON.stringify({ ok: true, kernel: '@humanagent/kernel', port: cfg.port, host: cfg.host, agentCwd: cfg.agentCwd, maxConcurrentTasks: cfg.maxConcurrentTasks, sandbox: cfg.sandbox, providerMode: cfg.providerMode, dataRoot: cfg.dataRoot, endpoint: cfg.defaultEndpoint }, null, 2));
    return;
  }
  if (!cmd || cmd === 'serve') {
    startKernelCli(argv);
    return;
  }
  const skipRecovery = cmd === 'stop' || (cmd === 'session' && argv[1] === 'inspect');
  const { runner } = createRunnerFromArgs(argv, { skipRecovery });
  if (cmd === 'run') {
    const directive = readArg(argv, '--directive') ?? argv.slice(1).find((a) => !a.startsWith('-')) ?? '';
    if (!directive) throw new Error('directive is required for run');
    const task = runner.createTask({ title: directive.slice(0, 60), directive, autoDispatch: true });
    while (['created', 'queued', 'running'].includes(runner.getTask(task.taskId)?.status ?? '')) {
      await new Promise((r) => setTimeout(r, 25));
    }
    console.log(JSON.stringify(runner.getTask(task.taskId), null, 2));
    return;
  }
  if (cmd === 'resume') {
    const taskId = readArg(argv, '--task') ?? argv[1];
    if (!taskId) throw new Error('taskId is required for resume');
    const input = readArg(argv, '--input');
    const task = input ? runner.appendInput(taskId, input) : (runner.enqueue(taskId), runner.getTask(taskId)!);
    console.log(JSON.stringify(task, null, 2));
    return;
  }
  if (cmd === 'stop') {
    const taskId = readArg(argv, '--task') ?? argv[1];
    if (!taskId) throw new Error('taskId is required for stop');
    console.log(JSON.stringify(await runner.stop(taskId), null, 2));
    return;
  }
  if (cmd === 'session' && argv[1] === 'inspect') {
    const taskId = readArg(argv, '--task') ?? argv[2];
    if (!taskId) {
      console.log(JSON.stringify({ tasks: runner.listTasks() }, null, 2));
      return;
    }
    console.log(JSON.stringify({ task: runner.getTask(taskId), journal: runner.readJournal(taskId), trace: runner.readTrace(taskId) }, null, 2));
    return;
  }
  startKernelCli(argv);
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main().catch((error) => {
    console.error(formatCliError(error));
    process.exitCode = 1;
  });
}
