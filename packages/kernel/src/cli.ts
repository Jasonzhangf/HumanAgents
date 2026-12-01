import { resolve } from 'node:path';
import { createKernelHttpServer } from './http-router.js';
import { resolveKernelConfig } from './rcc-config.js';
import { TaskRunner } from './runner.js';

function readArg(args: readonly string[], flag: string): string | undefined {
  const idx = args.indexOf(flag);
  return idx >= 0 ? args[idx + 1] : undefined;
}

export function startKernelCli(argv = process.argv.slice(2)): void {
  const port = Number(readArg(argv, '--port') ?? process.env.PORT ?? 4310);
  const workspaceRoot = resolve(readArg(argv, '--workspace') ?? process.cwd());
  const uiRoot = resolve(readArg(argv, '--ui-root') ?? resolve(process.cwd(), 'docs', 'ui'));
  const cfg = resolveKernelConfig({
    dataRoot: readArg(argv, '--data-root'),
    rccBaseUrl: readArg(argv, '--rcc-url'),
    model: readArg(argv, '--model'),
  });

  const runner = new TaskRunner({
    dataRoot: cfg.dataRoot,
    workspaceRoot,
    endpoints: { default: cfg.defaultEndpoint, ...cfg.endpoints },
  });

  const server = createKernelHttpServer(runner, { uiRoot });
  server.listen(port, '127.0.0.1', () => {
    const addr = server.address();
    const boundPort = typeof addr === 'object' && addr ? addr.port : port;
    console.log(`HumanAgent Kernel listening on http://127.0.0.1:${boundPort}`);
  });
}

if (import.meta.url === `file://${process.argv[1]}`) {
  startKernelCli();
}
