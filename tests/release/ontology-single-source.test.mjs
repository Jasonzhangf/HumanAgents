import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../..');

test('ui-schema ontology exports Board and ownership/coupling relations from the single tables', () => {
  const schema = JSON.parse(
    fs.readFileSync(path.join(repoRoot, 'tests/fixtures/ui-schema.json'), 'utf8'),
  );
  const { objects = [], relations = [] } = schema.ontology ?? {};

  const board = objects.find((row) => row.object === 'Board');
  assert.ok(board, 'ontology.objects must include Board');
  assert.equal(board.subjectId, 'S11_PROJECTION');
  assert.equal(board.owner, 'crates/ha-runtime/src/swarm_board.rs');
  assert.equal(board.stateful, false);

  assert.ok(
    relations.some((row) => row.id === 'workspace_owns_bug' && row.relation === 'owns'),
    'ontology.relations must include owns edges',
  );
  assert.ok(
    relations.some((row) => row.id === 'task_projects_to_board' && row.relation === 'projects_to'),
    'ontology.relations must include coupling projections',
  );
});

test('ontology compile helpers do not keep handwritten Board object/relation placeholders', () => {
  const src = fs.readFileSync(path.join(repoRoot, 'crates/ha-config/src/ontology_table.rs'), 'utf8');
  const objStart = src.indexOf('const fn compile_ha_object_rules');
  const relStart = src.indexOf('const fn compile_ha_relation_rules');
  const bufStart = src.indexOf('const HA_OBJECT_RULES_BUF');
  assert.ok(objStart > 0 && relStart > objStart && bufStart > relStart);

  const objBlock = src.slice(objStart, relStart);
  assert.match(objBlock, /ONTOLOGY_OBJECTS_TABLE\[0\]/);
  assert.doesNotMatch(objBlock, /"Board"/);

  const relBlock = src.slice(relStart, bufStart);
  assert.match(relBlock, /ONTOLOGY_RELATIONS_TABLE\[0\]/);
  assert.doesNotMatch(relBlock, /"Board"/);
});
