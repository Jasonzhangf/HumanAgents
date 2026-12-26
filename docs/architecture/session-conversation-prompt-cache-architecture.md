# Session / Conversation ID Layering, Dynamic Slot Lease Pool & Four-Protocol Prompt Cache Architecture

Status: Approved consensus (`/grill-me` Q1–Q4, 2026-12-25)  
Memory anchor: `~/.humanagent/memory/projects/proj-787818a8.md` (`mem-kv-cache-id-slot-pool-architecture`)

## 1. Empirical Baseline & Problem Statement

Measured from live `~/.humanagent/stats/usage.jsonl` prior to this change:

| Role / Slice | 1st-Call KV Hit Rate | Volume & Concurrency |
| --- | ---: | --- |
| `explicit/interaction` | 0.5% | 11 tasks, 17K median input |
| `implicit/orchestration` | 12.9% | 83 tasks, peak 6 concurrent / 25 RPM |
| `subagent/auditor` | 23.5% | 23 tasks |
| `subagent/worker` | 30.9% | 1,001 tasks, peak 9 concurrent / 39 RPM, 785 mins >= 15 RPM |
| `subagent/reviewer` | 31.6% | 46 tasks, peak 3 concurrent |

Inter-step gaps: P50 = 12s, P90 = 46s, gaps > 5m = 80..137.

Root causes on `origin/main`:
1. `session_id`, `conversation_id`, and `prompt_cache_key` were conflated, preventing hot cache slot reuse across sequential tasks while risking cross-request collision under concurrency.
2. `x-codex-turn-state` lived only in a per-turn stack-local `ModelCodecSession`, losing sticky affinity on every `turn.end`/wakeup and slot handoff.
3. `CodexResponses` sent a fixed `session_id` in `x-client-request-id` instead of a fresh per-request UUID, and `session-id` did not track `prompt_cache_key`.
4. `OpenAiChat` omitted `prompt_cache_key` in the body; `Anthropic` omitted affinity headers.
5. `static_prompt.rs` placed `role_*.md` before `Global AGENTS.md` and `Project AGENTS.md`, breaking cross-role Byte-0 prefix sharing.

## 2. Three-ID Layering Schema

| Field | Format | Scope | Purpose |
| --- | --- | --- | --- |
| `conversation_id` | `ha-conv-<root_task_id>` | Entire root task tree (`Explicit`, spawned `Implicit`, all child `Worker`/`Reviewer`/`Auditor`) | End-to-end lineage and upstream thread correlation |
| `session_id` | `ha-task-<task_id>` | Single task / subagent instance | Audit ledgers, single-task telemetry, concurrency isolation |
| `prompt_cache_key` | `ha-slot-<proj>-<role>-s<k>` (`<= 64` chars) | Active lease slot in `CacheSlotPoolState` | Upstream KV cache affinity & rate-bucket isolation |

Clamping rule for `build_slot_prompt_cache_key`:
- Always preserve the `"ha-slot-"` prefix, sanitized `<role>`, and `"-s<k>"` suffix intact.
- Truncate `<proj>` deterministically when the full key would exceed 64 characters.

## 3. Unified In-Memory `CacheSlotPoolState`

Owner module: `crates/ha-operators/src/cache_slot_op.rs` (zero I/O, policy tables live here — never in `ha-runtime` per `[G2]`).

- Pool key: `(project_scope, role_tag) -> BTreeMap<usize, SlotLease { task_id, last_active_ms }>`.
- Reverse index: `task_id -> (project_scope, role_tag, usize)`.
- Idle TTL constant: `SLOT_IDLE_TTL_SECS = 300` (5 minutes).
- State transitions:
  1. `acquire_or_renew(task_id, project_scope, role_tag, now_ms)`:
     - Evict expired leases (`now_ms.saturating_sub(last_active_ms) > SLOT_IDLE_TTL_SECS * 1000`) except when owned by `task_id`.
     - If `task_id` already holds a lease for `(project_scope, role_tag)`, refresh `last_active_ms = now_ms` and return `{ slot_index, cache_key, reused_existing: true }`.
     - Otherwise allocate the lowest non-negative free `usize` index `k`, record the lease, and return `ha-slot-<proj>-<role>-s<k>` with `reused_existing: false`.
  2. `release_task(task_id)`:
     - Immediately removes the lease on terminal task transitions (`Closed`, `Failed`, `Stopped`).
     - Freed slot `s<k>` is immediately eligible for the next same-project same-role task (hot reuse).
- Concurrency behavior:
  - Single-concurrency roles (`Explicit`, `Ceo`, `Patrol`, `Memory`) naturally reuse `s0`.
  - Concurrent `Implicit`, `Worker`, and `Reviewer` tasks hold distinct `s0..sN` slots while concurrently active, avoiding upstream ~15 req/min per-key overflow.
  - Short `Waiting` gaps (P50 = 12s, P90 = 46s) stay under the 5-minute TTL and retain their hot slot.

## 4. Persistent `StickyTurnStateTable` & `previous_response_id` Invariant

Owner module: `crates/ha-operators/src/cache_slot_op.rs`.

- Key tuple: `StickyTurnKey { endpoint_url, protocol, model, prompt_cache_key }`.
- Entry: `StickyTurnEntry { turn_state, updated_at_ms, ttl_ms }`.
- TTL policy table:
  - Default TTL: `600s` (10 min).
  - When `prompt_cache_retention == Some("24h")`: `86_400s` (24 h).
- Update & invalidation table:
  - HTTP `2xx` with non-empty `x-codex-turn-state`: upsert entry.
  - HTTP `2xx` without `x-codex-turn-state`: keep existing valid entry (until TTL expiry).
  - HTTP `4xx` / `5xx`, transport/SSE read error, or provider failover: invalidate entry for old key immediately.
- `ModelCodecSession` accepts an initial external `turn_state: Option<String>` and exposes updated/invalidated state back to `ha-runtime` so `x-codex-turn-state` survives `turn.end`, wakeup, and slot handoff.
- `previous_response_id` remains disabled (`None`) across all protocols to preserve full compatibility with local Checkpoints, Steering, Codex `store: false`, and multi-provider failover.

## 5. System Prompt Prefix Layering & Cross-Role Boundary

- Role-scoped `tools[]` and action enum masking remain strictly unchanged (`Invalid Action Masking` preserved).
- `system` block assembly order (`crates/ha-operators/src/subjects/s5_turn_context_plan/context_op/static_prompt.rs`):
  1. `core_identity` (frozen across all roles & projects; Byte 0)
  2. `Global AGENTS.md` (shared across all roles & projects; Anthropic BP1 covers blocks 1 + 2)
  3. `## Workspace Instructions Precedence` + `Project AGENTS.md` (shared across all roles in the same project; BP1 -> BP2 split boundary)
  4. `role_specific_body` (e.g. `role_explicit.md`, `role_worker.md`)
  5. `## Available Skills` (`routed_skills`) + `local_browser_env` + `## Workspace Skills`
- `static_prompt.rs` stays `// @chip:circuit-pure` (zero raw `if`/`else`/`match`/`for`/`while`) and obeys `chip-change-gate` because it is indexed in `docs/chip-netlist.md`.

## 6. Four-Protocol Wire Matrix & Provider Config Knobs

Optional `ProviderPoolEntry` and `ModelEndpointConfig` fields (camelCase serde, all `#[serde(default, skip_serializing_if = "Option::is_none")]`):
- `send_prompt_cache_key: Option<bool>` (default `true` for `OpenAiChat`; per-provider opt-out for strict 3rd-party gateways).
- `prompt_cache_retention: Option<String>` (default `None`; opt-in e.g. `"24h"`).
- `anthropic_cache_ttl: Option<String>` (default `None` -> 5m ephemeral; opt-in `"1h"`).

`ModelRequest` adds:
- `conversation_id: Option<String>`.

| Protocol | Headers | Body |
| --- | --- | --- |
| `Responses` (`/v1/responses`) | `session-id`=`session_id`, `x-session-id`=`session_id`, `x-conversation-id`=`conversation_id`, `x-routecodex-session-id`=`cache_key` (fb `session_id`), `x-codex-turn-state`=sticky | `prompt_cache_key`=`cache_key`, `previous_response_id`: omitted/`None`, opt-in `prompt_cache_retention` |
| `CodexResponses` (`/codex/responses`) | `session-id`=`cache_key` (fb `session_id`), `thread-id`=`conversation_id` (fb `session_id`), `x-client-request-id`=fresh per-request UUIDv4, `x-codex-turn-state`=sticky | `prompt_cache_key`=`cache_key`, `store: false`, `previous_response_id`: omitted/`None` |
| `OpenAiChat` (`/v1/chat/completions`) | `session-id`=`session_id`, `x-session-id`=`session_id`, `x-conversation-id`=`conversation_id`, `x-routecodex-session-id`=`cache_key` (fb `session_id`) | `prompt_cache_key`=`cache_key` (default ON unless `send_prompt_cache_key == Some(false)`), opt-in `prompt_cache_retention` |
| `Anthropic` (`/v1/messages`) | `x-session-id`=`session_id`, `x-conversation-id`=`conversation_id`, `x-routecodex-session-id`=`cache_key` (fb `session_id`) | BP1–BP4 `cache_control: {"type":"ephemeral"}`, opt-in `"ttl":"1h"` when `anthropic_cache_ttl == Some("1h")` |

Caller-supplied `extra_headers` take precedence over generated headers.

## 7. Swarm Ownership & Verification Checklist

- `wire-config`: `ha-types/src/provider.rs`, `ha-config/src/schema.rs`, `ha-config/src/loader/*`, `ha-runtime/src/provider_router.rs`, `ha-operators/src/wasm_chips/{wire_encode,native_wire_encode}.rs`, `ha-operators/tests/{wire_protocol,wasm_chips_blackbox}.rs`.
- `slot-sticky`: `ha-operators/src/cache_slot_op.rs`, `ha-operators/src/lib.rs`, `ha-operators/src/{codec_responses,codec_transport}.rs`, `ha-runtime/src/lib.rs`, `ha-runtime/src/turn_loop/stream/{mod,http_sse}.rs`, `ha-runtime/src/task_lifecycle/transitions.rs`, `ha-runtime/tests/kv_cache_multi_agent_blackbox.rs`.
- `prefix-layer`: `ha-config/src/skills.rs`, `ha-operators/src/subjects/s5_turn_context_plan/context_op/static_prompt.rs`, `ha-runtime/src/turn_loop/context.rs`, `ha-operators/tests/global_agents_md_injection_whitebox.rs`, `chip-change-gate` receipt.
- `verifier` (`gemini-4-neon-high`): full diff audit + isolated cargo target tests (`ha-types`, `ha-config`, `ha-operators`, `ha-runtime`, `ha-server`) + `appsdk verify .` + `chip-change-gate check` on committed `HEAD`.

## 8. Non-Goals / Hard Boundaries

- Do not modify upstream RCC.
- Do not unify role-scoped `tools[]` or weaken `Invalid Action Masking`.
- Do not enable `previous_response_id`.
- Do not run `humanagent-rs daemon restart`; release via `scripts/stage-ota-release.sh` (Staged Drain OTA).
