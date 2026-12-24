import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const CSS = fs.readFileSync(path.join(ROOT, 'docs', 'ui', 'v2', 'styles.css'), 'utf8');

test('V2 sidebar keeps explicit project -> role -> task -> child-task progression', () => {
  assert.ok(
    CSS.includes('.ha-ui-v2-shell.v1-replica .ha-space-index .proj-node.expanded > .ws-peeks{display:none}'),
    'expanded project must not show flat running peeks ahead of role sections',
  );
  assert.ok(
    CSS.includes('.ha-ui-v2-shell.v1-replica .ha-space-index .proj-children.tree-children{\n  margin-left:8px;padding-left:14px;'),
    'project children must carry a visible indentation and guide rail',
  );
  assert.ok(
    CSS.includes('.ha-ui-v2-shell.v1-replica .ha-space-index .tree-branch.agent-row-wrap > .agent-row-line .rail-role-btn{'),
    'role headers must be styled as distinct section headers',
  );
  assert.ok(
    CSS.includes('.ha-ui-v2-shell.v1-replica .ha-space-index .tree-branch .tree-children .tree-children{\n  margin-left:8px;padding-left:14px;'),
    'nested child-task levels must indent deeper than the role task level',
  );
  assert.ok(
    CSS.includes('.ha-ui-v2-shell.v1-replica .ha-space-index .tree-branch.agent-row-wrap > .tree-children > .tree-branch > .node-row .role-tag{display:none}'),
    'direct tasks under a role header must not duplicate the role chip',
  );
});