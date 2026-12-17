import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const projectRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const graphDir = join(projectRoot, 'docs', 'dagpipe');
const graphs = existsSync(graphDir)
  ? readdirSync(graphDir).filter((file) => file.endsWith('.graph.json')).sort()
  : [];

if (graphs.length === 0) {
  execFileSync('cargo', ['test', '-p', 'ha-operators', 'subject_dagpipe_graphs_pass_in_memory_sese_topology'], {
    cwd: projectRoot,
    stdio: 'inherit',
  });
  console.log('validated in-memory compiler-backed S1-S11 DAGpipe graphs');
  process.exit(0);
}
