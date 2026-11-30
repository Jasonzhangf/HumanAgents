import type {
  AgentCapabilities,
  AgentDriver,
  AgentMemoryContextInjectionPort,
  ExecutionRuntimePort,
  HarnessPlugin,
  HarnessPluginContext,
  HarnessPluginManifest,
  MemoryOperationsPort,
} from '../../contracts/src/index.js';

export const FIXED_HARNESS_KERNEL_PLUGIN_ID = 'humanagent.harness-kernel';

export type CordisHostState = 'loaded' | 'starting' | 'ready' | 'stopping' | 'stopped' | 'failed';
export type CordisHostPhase = 'manifest' | 'load' | 'register' | 'start' | 'readiness' | 'dispose';
export type CordisExtensionPlugin = HarnessPlugin;

export interface CordisHostManifest {
  readonly schemaVersion: 1;
  readonly plugins: readonly HarnessPluginManifest[];
}

export interface CordisHostSnapshot {
  readonly state: CordisHostState;
  readonly pluginIds: readonly string[];
  readonly capabilities: Readonly<Record<string, string>>;
  readonly startedPluginIds: readonly string[];
}

export interface CordisReadinessReport {
  readonly pluginId: string;
  readonly driverKind: string;
  readonly ready: true;
  readonly capabilities: readonly string[];
  readonly version: string;
}

export class CordisHostError extends Error {
  readonly code: string;
  readonly ownerId: string;
  readonly nextAction: string;
  readonly phase: CordisHostPhase;
  readonly cause?: unknown;

  constructor(
    code: string,
    message: string,
    input: {
      readonly ownerId: string;
      readonly nextAction: string;
      readonly phase: CordisHostPhase;
      readonly cause?: unknown;
    },
  ) {
    super(message, input.cause === undefined ? undefined : { cause: input.cause });
    this.name = 'CordisHostError';
    this.code = code;
    this.ownerId = input.ownerId;
    this.nextAction = input.nextAction;
    this.phase = input.phase;
    this.cause = input.cause;
  }
}

function fail(
  code: string,
  message: string,
  ownerId: string,
  phase: CordisHostPhase,
  nextAction: string,
  cause?: unknown,
): CordisHostError {
  return new CordisHostError(code, message, { ownerId, phase, nextAction, ...(cause === undefined ? {} : { cause }) });
}

function asHostError(error: unknown, fallback: { readonly code: string; readonly message: string; readonly ownerId: string; readonly nextAction: string; readonly phase: CordisHostPhase }): CordisHostError {
  if (error instanceof CordisHostError) return error;
  return fail(fallback.code, error instanceof Error ? error.message : fallback.message, fallback.ownerId, fallback.phase, fallback.nextAction, error);
}

function composeStaticPlugins(plugins: readonly HarnessPlugin[]): readonly HarnessPlugin[] {
  const byId = new Map<string, HarnessPlugin>();
  for (const plugin of plugins) {
    const id = plugin.manifest.pluginId;
    if (byId.has(id)) throw fail('plugin-duplicate-owner', `duplicate plugin owner: ${id}`, id, 'manifest', 'remove-duplicate-plugin');
    byId.set(id, plugin);
  }
  const ordered: HarnessPlugin[] = [];
  const visited = new Set<string>();
  const visit = (id: string): void => {
    if (visited.has(id)) return;
    const plugin = byId.get(id);
    if (!plugin) throw fail('plugin-dependency-missing', `missing plugin dependency: ${id}`, 'cordis-host', 'manifest', 'install-or-remove-dependency');
    visited.add(id);
    for (const dep of [...plugin.manifest.dependencies].sort()) visit(dep);
    ordered.push(plugin);
  };
  for (const id of [...byId.keys()].sort((a, b) => (a === FIXED_HARNESS_KERNEL_PLUGIN_ID ? -1 : b === FIXED_HARNESS_KERNEL_PLUGIN_ID ? 1 : a < b ? -1 : a > b ? 1 : 0))) {
    visit(id);
  }
  return ordered;
}

export function fixedHarnessKernelPlugin(): HarnessPlugin {
  return {
    manifest: {
      kind: 'humanagent.plugin',
      pluginId: FIXED_HARNESS_KERNEL_PLUGIN_ID,
      version: '1.0.0',
      apiVersion: 1,
      entry: 'builtin:humanagent.harness-kernel',
      dependencies: [],
      provides: ['harness.kernel'],
      consumes: [],
      permissions: [],
      digest: 'builtin:humanagent.harness-kernel:v1',
    },
    register(context) { context.registerCapability('harness.kernel'); },
  };
}

export class CordisHost {
  private state: CordisHostState = 'loaded';
  private readonly plugins: readonly HarnessPlugin[];
  private readonly capabilityOwners = new Map<string, string>();
  private readonly drivers = new Map<string, AgentDriver>();
  private readonly driverOwners = new Map<string, string>();
  private executionRuntimePort: ExecutionRuntimePort | undefined;
  private memoryOperations: MemoryOperationsPort | undefined;
  private memoryContextInjection: AgentMemoryContextInjectionPort | undefined;
  private readonly started: string[] = [];
  private lifecycleTail: Promise<void> = Promise.resolve();

  constructor(extensionPlugins: readonly CordisExtensionPlugin[]) {
    if (extensionPlugins.some((plugin) => plugin.manifest.pluginId === FIXED_HARNESS_KERNEL_PLUGIN_ID)) {
      throw fail('plugin-reserved-owner', `plugin owner is reserved: ${FIXED_HARNESS_KERNEL_PLUGIN_ID}`, FIXED_HARNESS_KERNEL_PLUGIN_ID, 'manifest', 'remove-reserved-plugin-owner');
    }
    this.plugins = composeStaticPlugins([fixedHarnessKernelPlugin(), ...extensionPlugins]);
    for (const plugin of this.plugins) {
      const ownerId = plugin.manifest.pluginId;
      for (const cap of plugin.manifest.provides) {
        const prior = this.capabilityOwners.get(cap);
        if (prior) throw fail('plugin-duplicate-capability-owner', `duplicate capability owner: ${cap} (${prior}, ${ownerId})`, 'cordis-host', 'manifest', 'retain-one-capability-owner');
        this.capabilityOwners.set(cap, ownerId);
      }
      const declared = new Set(plugin.manifest.provides);
      const declaredPerms = new Set(plugin.manifest.permissions);
      const registerCap = (cap: string): void => {
        if (!declared.has(cap)) throw fail('plugin-capability-undeclared', `plugin ${ownerId} registered undeclared capability: ${cap}`, ownerId, 'register', 'declare-capability-in-manifest');
      };
      const ctx: HarnessPluginContext = {
        registerCapability: registerCap,
        registerPermission: (perm) => {
          if (!declaredPerms.has(perm)) throw fail('plugin-permission-undeclared', `plugin ${ownerId} registered undeclared permission: ${perm}`, ownerId, 'register', 'declare-permission-in-manifest');
        },
        registerAgentDriver: (driver) => {
          registerCap('agent.driver');
          this.drivers.set(ownerId, driver);
          this.driverOwners.set(driver.kind, ownerId);
        },
        registerExecutionRuntimePort: (port) => { registerCap('provider.execution'); this.executionRuntimePort = port; },
        registerMemoryOperations: (port) => { registerCap('memory.operations'); this.memoryOperations = port; },
        registerAgentMemoryContextInjection: (port) => { registerCap('memory.context'); this.memoryContextInjection = port; },
      };
      try {
        plugin.register(ctx);
      } catch (error) {
        throw asHostError(error, { code: 'plugin-registration-failed', message: 'plugin registration failed', ownerId, nextAction: 'repair-plugin-registration', phase: 'register' });
      }
    }
  }

  async start(): Promise<CordisHostSnapshot> { return this.runLifecycle(() => this.performStart()); }
  async readiness(): Promise<readonly CordisReadinessReport[]> {
    return this.runLifecycle(async () => {
      try {
        return await this.performReadiness();
      } catch (error) {
        const failure = asHostError(error, { code: 'plugin-readiness-failed', message: 'provider readiness failed', ownerId: 'cordis-host', nextAction: 'restore-provider-readiness', phase: 'readiness' });
        if (this.state === 'ready') {
          this.state = 'failed';
          try { await this.disposeStarted(); } catch (disposeFailure) { throw fail('plugin-readiness-cleanup-failed', `${failure.message}; cleanup failed: ${disposeFailure instanceof Error ? disposeFailure.message : 'dispose failed'}`, 'cordis-host', 'readiness', 'repair-readiness-and-dispose-failures', [failure, disposeFailure]); }
        }
        throw failure;
      }
    });
  }
  async dispose(): Promise<CordisHostSnapshot> { return this.runLifecycle(() => this.performDispose()); }

  snapshot(): CordisHostSnapshot {
    return { state: this.state, pluginIds: this.plugins.map((plugin) => plugin.manifest.pluginId), capabilities: Object.fromEntries(this.capabilityOwners), startedPluginIds: [...this.started] };
  }
  getAgentDriver(kind?: string): AgentDriver {
    const driver = kind !== undefined ? this.drivers.get(this.driverOwners.get(kind) ?? '') : this.drivers.values().next().value;
    if (!driver) throw fail('plugin-agent-driver-missing', `agent driver is not registered${kind ? `: ${kind}` : ''}`, 'cordis-host', 'register', 'load-agent-driver-plugin');
    return driver;
  }
  getExecutionRuntimePort(): ExecutionRuntimePort { return this.requirePort(this.executionRuntimePort, 'execution runtime port'); }
  getMemoryOperations(): MemoryOperationsPort { return this.requirePort(this.memoryOperations, 'memory operations port'); }
  getAgentMemoryContextInjection(): AgentMemoryContextInjectionPort { return this.requirePort(this.memoryContextInjection, 'agent memory context injection port'); }
  assertLoadedPlugins(pluginIds: readonly string[]): void {
    const loaded = new Set(this.plugins.map((plugin) => plugin.manifest.pluginId));
    for (const pluginId of pluginIds) {
      if (!loaded.has(pluginId)) throw fail('plugin-required-not-loaded', `required plugin is not loaded: ${pluginId}`, pluginId, 'manifest', 'compose-the-required-plugin');
    }
  }

  private requirePort<T>(value: T | undefined, label: string): T {
    if (value === undefined) throw fail('plugin-required-port-missing', `${label} is not registered`, 'cordis-host', 'register', 'load-required-plugin');
    return value;
  }

  private async performStart(): Promise<CordisHostSnapshot> {
    if (this.state === 'ready') return this.snapshot();
    if (this.state !== 'loaded' && this.state !== 'stopped') throw fail('plugin-host-state-invalid', `host cannot start from ${this.state}`, 'cordis-host', 'start', 'create-new-host-or-dispose');
    this.state = 'starting';
    this.started.length = 0;
    try {
      for (const plugin of this.plugins) {
        this.started.push(plugin.manifest.pluginId);
        if (plugin.start) {
          try { await plugin.start(); } catch (error) { throw asHostError(error, { code: 'plugin-start-failed', message: 'plugin start failed', ownerId: plugin.manifest.pluginId, nextAction: 'repair-plugin-start', phase: 'start' }); }
        }
      }
      await this.performReadiness();
      this.state = 'ready';
      return this.snapshot();
    } catch (error) {
      const failure = asHostError(error, { code: 'plugin-start-failed', message: 'host start failed', ownerId: 'cordis-host', nextAction: 'repair-plugin-start', phase: 'start' });
      this.state = 'failed';
      try { await this.disposeStarted(); } catch (disposeFailure) { throw fail('plugin-start-cleanup-failed', `${failure.message}; cleanup failed: ${disposeFailure instanceof Error ? disposeFailure.message : 'dispose failed'}`, 'cordis-host', 'start', 'repair-start-and-dispose-failures', [failure, disposeFailure]); }
      throw failure;
    }
  }

  private async performReadiness(): Promise<readonly CordisReadinessReport[]> {
    if (this.state !== 'starting' && this.state !== 'ready') throw fail('plugin-host-not-started', `host is not started: ${this.state}`, 'cordis-host', 'readiness', 'start-host-before-readiness');
    const reports: CordisReadinessReport[] = [];
    for (const [pluginId, driver] of this.drivers.entries()) {
      let capabilities: AgentCapabilities;
      try { capabilities = await driver.capabilities(); } catch (error) { throw asHostError(error, { code: 'plugin-readiness-failed', message: 'provider readiness failed', ownerId: pluginId, nextAction: 'restore-provider-readiness', phase: 'readiness' }); }
      if (!capabilities || capabilities.driverKind !== driver.kind || !Array.isArray(capabilities.capabilities) || capabilities.capabilities.length === 0 || !capabilities.version?.trim()) {
        throw fail('plugin-readiness-failed', `agent driver ${driver.kind} reported invalid readiness`, pluginId, 'readiness', 'restore-provider-readiness');
      }
      reports.push({ pluginId, driverKind: driver.kind, ready: true, capabilities: [...capabilities.capabilities], version: capabilities.version });
    }
    return reports;
  }

  private async performDispose(): Promise<CordisHostSnapshot> {
    if (this.state === 'stopped') return this.snapshot();
    this.state = 'stopping';
    try { await this.disposeStarted(); } catch (error) { this.state = 'failed'; throw error; }
    this.state = 'stopped';
    return this.snapshot();
  }

  private async disposeStarted(): Promise<void> {
    const byId = new Map(this.plugins.map((plugin) => [plugin.manifest.pluginId, plugin] as const));
    const failures: CordisHostError[] = [];
    for (const pluginId of [...this.started].reverse()) {
      const plugin = byId.get(pluginId);
      if (!plugin) continue;
      try {
        if (plugin.dispose) await plugin.dispose();
        const index = this.started.lastIndexOf(pluginId);
        if (index >= 0) this.started.splice(index, 1);
      } catch (error) {
        failures.push(asHostError(error, { code: 'plugin-dispose-failed', message: 'plugin dispose failed', ownerId: pluginId, nextAction: 'retry-plugin-dispose', phase: 'dispose' }));
      }
    }
    if (failures.length === 1) throw failures[0];
    if (failures.length > 1) throw fail('plugin-dispose-failed', failures.map((failure) => failure.message).join('; '), 'cordis-host', 'dispose', 'retry-plugin-dispose', failures);
  }

  private runLifecycle<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.lifecycleTail.then(operation);
    this.lifecycleTail = result.then(() => undefined, () => undefined);
    return result;
  }
}

export function createCordisHost(extensionPlugins: readonly CordisExtensionPlugin[]): CordisHost { return new CordisHost(extensionPlugins); }
