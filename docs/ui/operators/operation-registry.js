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
