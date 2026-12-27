//! S10 Provider Routing (`S10_PROVIDER_ROUTING`, layer `L0Base`):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S10 subject:
//! - `S10_PROVIDER_SELECT`: `ValidateProviderSelectInput -> ResolveProviderEndpointPlan`
//!   -> `AdmittedProviderSelect`
//! - `S10_PROVIDER_FAILOVER`: `ValidateProviderFailoverScope -> AdjudicateProviderFailoverPlan`
//!   -> `AdmittedProviderFailover`
//!
//! All discrete decisions compose `provider_routing_op`, `provider_health_op`, and
//! `appsdk_table_engine::find_rule` tables. Zero IO and zero wall-clock/RNG side effects.

pub mod provider_routing_op;
pub mod provider_health_op;
pub mod retry_op;
pub(crate) mod first_response_timeout_op;


use crate::codex_oauth_op::CODEX_DEFAULT_BASE_URL;
use crate::fsm::ErrorKind;
use crate::provider_health_op::{
    resolve_ordered_fallback_chain, select_default_provider, CircuitState,
    DefaultProviderCandidateFact, ProviderHealthState,
};
use crate::provider_routing_op::{
    lookup_role_thinking_effort_policy, map_agy_thinking_effort,
    resolve_effective_thinking_effort_with_fallback, resolve_model_for_provider_entry,
    resolve_next_fallback_provider_spec, resolve_role_default_config,
};
use crate::retry_op::{
    compute_effective_retry_delay_ms, evaluate_provider_congestion_transition,
    ProviderCongestionSignal, ProviderCongestionState,
};
use appsdk_chip_compiler::compile_chips;
use ha_config::{
    canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig,
    DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
};
use ha_types::{
    AdmittedProviderFailover, AdmittedProviderSelect, ConsoleAgentRole,
    FallbackResolutionErrorAction, ProviderCandidateSpec, ProviderFailoverCandidate,
    ProviderFailoverMode, ProviderFailoverRequest, ProviderProtocol, ProviderRoutingContext,
    ProviderSelectMode, ProviderSelectRequest, ProviderSelectionSource, ProviderTransportMode,
    RoleRoutingSpec, ValidatedProviderFailover, ValidatedProviderSelect,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::collections::{BTreeMap, HashSet};

pub mod protocol;
pub mod policy;
pub mod select;
pub mod failover;
pub mod congestion;
pub mod transport;
pub mod primary_turn;

pub use protocol::*;
pub use policy::*;
pub use select::*;
pub use failover::*;
pub use congestion::*;
pub use transport::*;
pub use primary_turn::*;

