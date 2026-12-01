#!/usr/bin/env node
export { formatCliError, main, startKernelCli } from '../../kernel/src/cli.js';
import { formatCliError, main } from '../../kernel/src/cli.js';

if (import.meta.url === `file://${process.argv[1]}`) {
  main().catch((error) => {
    console.error(formatCliError(error));
    process.exitCode = 1;
  });
}
