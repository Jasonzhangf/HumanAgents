/**
 * Frontend consumer for the backend Operation & Event Registry
 * (`/api/system/ui-schema.operationRegistry`). Single source for canonical operation ids,
 * aliases, surfaces, and runtime events.
 */
const OPERATION_REGISTRY_TABLE = {
  hydrated: false,
  byId: new Map(),
  aliases: new Map(),
  events: [],
  httpGatewayRoutes: [],
  toolLabels: new Map(),
  fileIoKinds: new Map(),
  toolSummaryKinds: new Map(),
  cliCommands: [],
  cliBugOps: [],
};

export function hydrateOperationRegistryFromSchema(registry) {
  if (!registry || typeof registry !== 'object' || !Array.isArray(registry.operations)) return false;
  const byId = new Map();
  const aliases = new Map();
  for (const op of registry.operations) {
    if (!op || typeof op.id !== 'string' || !op.id) continue;
    byId.set(op.id, op);
    for (const alias of Array.isArray(op.aliases) ? op.aliases : []) {
      if (typeof alias === 'string' && alias) aliases.set(alias, op.id);
    }
  }
  OPERATION_REGISTRY_TABLE.byId = byId;
  OPERATION_REGISTRY_TABLE.aliases = aliases;
  OPERATION_REGISTRY_TABLE.events = Array.isArray(registry.events) ? registry.events : [];
  OPERATION_REGISTRY_TABLE.httpGatewayRoutes = Array.isArray(registry.httpGatewayRoutes) ? registry.httpGatewayRoutes : [];
  OPERATION_REGISTRY_TABLE.cliCommands = Array.isArray(registry.cliCommands) ? registry.cliCommands : [];
  OPERATION_REGISTRY_TABLE.cliBugOps = Array.isArray(registry.cliBugOps) ? registry.cliBugOps : [];
  OPERATION_REGISTRY_TABLE.toolLabels = new Map();
  OPERATION_REGISTRY_TABLE.fileIoKinds = new Map();
  OPERATION_REGISTRY_TABLE.toolSummaryKinds = new Map();
  for (const row of Array.isArray(registry.toolDisplay) ? registry.toolDisplay : []) {
    if (!row || typeof row.name !== 'string' || !row.name) continue;
    if (typeof row.label === 'string' && row.label) OPERATION_REGISTRY_TABLE.toolLabels.set(row.name, row.label);
    if (typeof row.fileIoKind === 'string' && row.fileIoKind) OPERATION_REGISTRY_TABLE.fileIoKinds.set(row.name, row.fileIoKind);
    if (typeof row.summaryKind === 'string' && row.summaryKind) OPERATION_REGISTRY_TABLE.toolSummaryKinds.set(row.name, row.summaryKind);
  }
  OPERATION_REGISTRY_TABLE.hydrated = true;
  return true;
}

export function isOperationRegistryHydrated() {
  return OPERATION_REGISTRY_TABLE.hydrated;
}

export function resolveRegisteredOperationId(nameOrAlias) {
  const raw = String(nameOrAlias || '').trim();
  if (!raw) return '';
  if (OPERATION_REGISTRY_TABLE.byId.has(raw)) return raw;
  return OPERATION_REGISTRY_TABLE.aliases.get(raw) || '';
}

export function lookupRegisteredOperation(nameOrAlias) {
  const id = resolveRegisteredOperationId(nameOrAlias);
  return id ? OPERATION_REGISTRY_TABLE.byId.get(id) || null : null;
}

export function listRegisteredOperations() {
  return Array.from(OPERATION_REGISTRY_TABLE.byId.values());
}

export function listRegisteredEvents() {
  return OPERATION_REGISTRY_TABLE.events.slice();
}

export function listRegisteredHttpGatewayRoutes() {
  return OPERATION_REGISTRY_TABLE.httpGatewayRoutes.slice();
}

export function lookupRegisteredToolLabel(nameOrAlias) {
  const raw = String(nameOrAlias || '').trim();
  if (!raw) return '';
  const canonical = resolveRegisteredOperationId(raw) || raw;
  return OPERATION_REGISTRY_TABLE.toolLabels.get(canonical) || OPERATION_REGISTRY_TABLE.toolLabels.get(raw) || '';
}

export function lookupRegisteredFileIoKind(nameOrAlias) {
  const raw = String(nameOrAlias || '').trim();
  if (!raw) return '';
  const canonical = resolveRegisteredOperationId(raw) || raw;
  return OPERATION_REGISTRY_TABLE.fileIoKinds.get(canonical) || OPERATION_REGISTRY_TABLE.fileIoKinds.get(raw) || '';
}

export function lookupRegisteredToolSummaryKind(nameOrAlias) {
  const raw = String(nameOrAlias || '').trim();
  if (!raw) return '';
  const canonical = resolveRegisteredOperationId(raw) || raw;
  return OPERATION_REGISTRY_TABLE.toolSummaryKinds.get(canonical) || OPERATION_REGISTRY_TABLE.toolSummaryKinds.get(raw) || '';
}

export function listRegisteredCliCommands() {
  return OPERATION_REGISTRY_TABLE.cliCommands.slice();
}

export function listRegisteredCliBugOps() {
  return OPERATION_REGISTRY_TABLE.cliBugOps.slice();
}
