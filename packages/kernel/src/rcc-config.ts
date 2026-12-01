import { existsSync, readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import type { BrainRole, ModelEndpointConfig } from './types.js';

export interface KernelRuntimeConfig {
  readonly dataRoot: string;
  readonly defaultEndpoint: ModelEndpointConfig;
  readonly endpoints: Readonly<Partial<Record<BrainRole, ModelEndpointConfig>>>;
}

export function resolveKernelConfig(overrides?: {
  readonly dataRoot?: string;
  readonly rccBaseUrl?: string;
  readonly model?: string;
}): KernelRuntimeConfig {
  const home = homedir();
  const dataRoot = overrides?.dataRoot ?? process.env.HUMANAGENT_HOME ?? join(home, '.humanagent');
  const rccBaseUrl = overrides?.rccBaseUrl ?? process.env.RCC_BASE_URL ?? 'http://127.0.0.1:4444';
  let model = overrides?.model ?? process.env.HUMANAGENT_MODEL ?? 'gpt-5.4';

  const rccConfigPath = join(home, '.rcc', 'config.json');
  if (existsSync(rccConfigPath)) {
    try {
      const parsed = JSON.parse(readFileSync(rccConfigPath, 'utf8')) as { defaultModel?: string };
      if (typeof parsed.defaultModel === 'string' && parsed.defaultModel.trim()) {
        model = parsed.defaultModel.trim();
      }
    } catch {
      // Ignore unreadable external RCC config; keep safe default.
    }
  }

  const defaultEndpoint: ModelEndpointConfig = {
    protocol: 'responses',
    baseUrl: rccBaseUrl,
    model,
    timeoutMs: 120_000,
  };

  return {
    dataRoot,
    defaultEndpoint,
    endpoints: {
      interaction: defaultEndpoint,
      orchestration: defaultEndpoint,
      execution: defaultEndpoint,
      review: { ...defaultEndpoint, protocol: 'anthropic' },
      memory: { ...defaultEndpoint, protocol: 'anthropic' },
    },
  };
}
