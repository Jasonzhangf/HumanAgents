# Maintenance, Hot-Reloadable `BedrockTunables` & Passive Health

The Tier 1 Sealed Bedrock binary (`// @evolution:slow-bedrock`) externalizes 76 live-wired numeric and override parameters into `BedrockTunables` (`crates/ha-types/src/bedrock_tunables.rs`). Tune runtime behavior via configuration before considering any binary change.

## 1. How to Update `BedrockTunables` (No Rebuild, No Restart)

- Read current values: `GET /api/query/runtime/bedrock_tunables`.
- Update from authenticated human UI (`human_ui_only`): `runtime.set_bedrock_tunables` (validated fail-closed by `ha_operators::bedrock_tunables_op::validate_bedrock_tunables_strict`).
- Reload edits made to `~/.humanagent/runtime-settings.json`: `runtime.reload_settings` (`human_ui_only`).
- Update self-source repository binding: `runtime.set_self_source_repo` (`human_ui_only`).
- Validation contract (`crates/ha-operators/src/bedrock_tunables_op.rs`, `// @chip:circuit-pure`):
  - Boot-time loading runs `clamp_bedrock_tunables` so partial or legacy `runtime-settings.json` files never brick startup.
  - HTTP writes run `validate_bedrock_tunables_strict` and reject out-of-range values or broken cross-field invariants (fail-closed).

## 2. All 76 Live-Wired `BedrockTunables` Fields (JSON `camelCase`)

### `context` (33 fields)

| Field | Default | Strict Range / Invariant |
| --- | --- | --- |
| `recentQuoteMaxChars` | `12000` | `0..=64000` |
| `summaryToolResultThresholdChars` | `2048` | `512..=16384` |
| `summaryToolResultHeadChars` | `1536` | `256..=12288` (`head + tail <= threshold`) |
| `summaryToolResultTailChars` | `448` | `128..=4096` (`head + tail <= threshold`) |
| `maxSummaryOmissions` | `3` | `1..=8` |
| `maxReadImageBytes` | `10485760` | `1048576..=52428800` |
| `toolFoldKeepRecent` | `4` | `1..=20` |
| `toolFoldSingleMinChars` | `1500` | `256..=16384` |
| `toolFoldBatchTriggerChars` | `28000` | `4000..=200000` |
| `toolFoldPreviewMaxChars` | `240` | `64..=2000` |
| `toolFoldCacheBlockAlignTokens` | `8192` | `0..=65536` (server `inputTokens`-anchored KV-cache block alignment; `0` disables alignment) |
| `toolOutputInlineDefaultChars` | `12000` | `2000..=64000` |
| `toolOutputInlineHighNoiseChars` | `8000` | `2000..=64000` (`<= default`) |
| `contextWatermarkSuggestOffsetPercent` | `30` | `10..=50` |
| `contextWatermarkUrgentOffsetPercent` | `13` | `5..=45` (`urgent < suggest`) |
| `outputReserveTokens` | `4096` | `1024..=65536` |
| `recentInputsCap` | `8` | `2..=64` |
| `diagnosisAnomalyCap` | `10` | `2..=50` |
| `diagnosisRunnableCap` | `8` | `2..=50` |
| `rotationShortSummaryChars` | `240` | `80..=1000` |
| `historyRecent` | `10` | `2..=50` |
| `historyDetailChars` | `1024` | `256..=8192` |
| `historyTitleChars` | `50` | `20..=160` |
| `historySummaryChars` | `240` | `80..=1024` |
| `inboxLimit` | `12` | `2..=64` |
| `intakeRecent` | `6` | `1..=32` |
| `intakeTasks` | `12` | `2..=64` |
| `abandonedBranchesCap` | `12` | `2..=50` |
| `thinkingBudgetLow` | `2048` | `0..=65536` |
| `thinkingBudgetMedium` | `8192` | `0..=65536` |
| `thinkingBudgetHigh` | `16384` | `0..=131072` |
| `thinkingBudgetMax` | `32768` | `0..=131072` |
| `promptSectionOverrides` | `{}` | max 32 entries, non-empty key, value `<= 16384` chars |

### `turnLoop` (19 fields)

| Field | Default | Strict Range / Invariant |
| --- | --- | --- |
| `antiSpinWindowMs` | `120000` | `10000..=600000` |
| `antiSpinMaxStarts` | `6` | `3..=30` |
| `maxEmptyResponseRetries` | `5` | `1..=10` |
| `maxTransientRetries` | `10` | `1..=20` |
| `transientRetriesBeforeFailover` | `3` | `1..=20` (`<= maxTransientRetries`) |
| `maxConsecutiveToolFailures` | `3` | `2..=10` |
| `minFittedOutputTokens` | `1024` | `256..=8192` |
| `outputCapSafetyMarginTokens` | `1024` | `256..=16384` |
| `roleStepReminderThreshold` | `10` | `3..=50` |
| `repeatToolGentleThreshold` | `3` | `2..=19` (`< detailed`) |
| `repeatToolDetailedThreshold` | `5` | `3..=20` |
| `workerReadonlyGentleThreshold` | `10` | `5..=49` (`< detailed`) |
| `workerReadonlyDetailedThreshold` | `16` | `6..=50` |
| `notificationCoalesceWindowMs` | `60000` | `0..=600000` |
| `maxLiveImplicitSessionsPerProject` | `8` | `1..=64` |
| `sseReasoningFlushMs` | `120` | `30..=1000` |
| `errorStormMaxKeys` | `256` | `32..=4096` |
| `errorStormBreakerStreak` | `8` | `3..=30` |
| `errorStormHeartbeatMs` | `60000` | `5000..=600000` |

### `pluginHost` (12 fields)

| Field | Default | Strict Range / Invariant |
| --- | --- | --- |
| `observationWindowMs` | `300000` | `10000..=3600000` |
| `observingFailureThreshold` | `3` | `1..=50` |
| `healthyVersionRetention` | `3` | `1..=20` |
| `defaultDrainTimeoutMs` | `15000` | `100..=300000` |
| `defaultHealthTimeoutMs` | `5000` | `100..=60000` |
| `defaultRpcTimeoutMs` | `30000` | `1000..=300000` |
| `sidecarShutdownRpcTimeoutMs` | `250` | `50..=10000` |
| `sidecarUdsPollIntervalMs` | `20` | `5..=500` |
| `wasmOperatorFuelLimit` | `2000000` | `10000..=100000000` |
| `wasmMaxIoBytes` | `262144` | `4096..=16777216` |
| `rehearsalLatencySampleCap` | `512` | `32..=10000` |
| `upgradeTargetCategoryOverrides` | `{}` | value in `low_risk_plugin \| high_risk_plugin \| kernel_ota`; cannot downgrade `kernel_ota` |

### `storageAndBoot` (12 fields)

| Field | Default | Strict Range / Invariant |
| --- | --- | --- |
| `autoArchiveAfterDays` | `7` | `1..=365` |
| `dailyBackupRetentionDays` | `30` | `1..=90` |
| `debugLogLimitMb` | `100` | `10..=2048` |
| `compactionCadenceHours` | `24` | `1..=168` |
| `snapshotCacheCapacity` | `2048` | `64..=16384` |
| `seqCacheCapacity` | `4096` | `128..=32768` |
| `checkpointIndexBatchSize` | `100` | `10..=500` |
| `startupStormWindowSecs` | `300` | `30..=3600` |
| `startupStormThreshold` | `10` | `3..=50` |
| `poisonPillCrashThreshold` | `3` | `1..=20` |
| `poisonPillRetryThreshold` | `10` | `1..=50` |
| `gracefulRestartMaxWaitMs` | `15000` | `100..=60000` |

## 3. Passive Bedrock Health Monitoring (`bedrock.health`)

Query `GET /api/query/bedrock/health` (read-only; never mutates state or restarts the daemon).

Fields in `BedrockHealthSnapshot`:
- `kvCachePrefixHitRatePct` — KV-cache prefix reuse rate across recent turns.
- `compactionTriggerCount` — context-pressure rotations fired.
- `turnStallOrTimeoutCount` — stalls/timeouts recorded.
- `bootRecoveryQuarantineCount` — tasks placed under `Poison Pill Quarantine` by `boot_recovery`.
- `leaseEpochConflictCount` — `owner_epoch` fencing conflicts detected.
- `observingPluginsCount` — dynamic plugins currently inside their `observationWindowMs` post-promote window.
- `sealedBedrockVersion` — active sealed baseline from `~/.humanagent/releases/bedrock/bedrock.json`.
- `healthy`, `anomalies[]`, `capturedAtMs`.

## 4. Plugin Lifecycle Hygiene & LKG Retention

- Immutable version storage: `~/.humanagent/plugins/<id>/versions/<ver>/` rejects overwriting existing directories.
- Observation sweep: plugins in `Observing` promote to `Lkg` after `observationWindowMs` elapses without hitting `observingFailureThreshold`; circuit trips trigger automatic LIFO rollback to `Lkg` (`PLUGIN_OBSERVATION_VERDICT_TABLE`).
- Retention pruning: `plan_lkg_retention_pruning` always keeps `active`, `lkg`, and the newest `healthyVersionRetention` (default `3`) unique healthy versions.
- Manual rollback: `plugin.rollback(pluginId="...", reason="...")` immediately drains the failed version and restores `lkg_version` without restarting `humanagent-rs`.
- Bedrock rollback: restore the sealed binary in `~/.humanagent/releases/bedrock/` (`bedrock.json`) or use the LKG OTA release via Settings UI (`动态插件与自进化` / OTA panel).
