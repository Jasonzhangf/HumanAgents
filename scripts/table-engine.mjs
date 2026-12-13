import { spawnSync } from 'node:child_process';
import { homedir } from 'node:os';
import { join } from 'node:path';

const TABLE_ENGINE_BIN = process.env.TABLE_ENGINE_BIN || join(homedir(), '.cargo/bin/appsdk-table-engine');

// Public Node boundary for the shared Table Engine v1. The CLI takes no flags;
// send one complete { mode?, facts, rules } JSON request on stdin. Matching,
// priority, ambiguity, and guards stay in Rust.
export function decide(request) {
  const result = spawnSync(TABLE_ENGINE_BIN, [], {
    input: JSON.stringify(request),
    encoding: 'utf8',
    maxBuffer: 1024 * 1024,
  });

  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error((result.stderr || 'TABLE_ENGINE_FAILED').trim());
  }
  return JSON.parse(result.stdout);
}
