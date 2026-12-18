// Shared UI test helper (U5): the frontend carries zero local status-table copy, so every
// rendering/behavior test must hydrate the backend projection first. The checked-in fixture is
// drift-guarded by `crates/ha-server/tests/ui_schema_fixture.rs`.
import { readFile } from 'node:fs/promises';
import { hydrateUiSchemaFromBackend } from '../../docs/ui/operators/op-table.js';

const UI_SCHEMA_FIXTURE = JSON.parse(
  await readFile(new URL('../fixtures/ui-schema.json', import.meta.url), 'utf8'),
);

hydrateUiSchemaFromBackend(UI_SCHEMA_FIXTURE);

export { UI_SCHEMA_FIXTURE };
