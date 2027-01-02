//! Pure zero-I/O configuration, Ontology, Chip Registry, SemVer Compatibility,
//! Sidecar JSON-RPC wire types, Declarative Bundle, and Table Taxonomy v1 tables
//! for `mini-daemon`.

pub mod chip_registry;
pub mod compat;
pub mod declarative;
pub mod entities;
#[cfg(feature = "build-gate")]
pub mod gate_scanner;
pub mod ontology;
pub mod prompt_table;
pub mod prompt_triggers;
pub mod provider_config;
pub mod sidecar_proto;
pub mod storage_memory_policy;
pub mod tables;
pub mod tables_board_ticket;
pub mod tables_dispatch;
pub mod tunables_sse;
pub mod ui_schema;
pub mod xml_tool_codec;

pub use chip_registry::{lookup_chip, ChipRegistryRow, CHIP_REGISTRY};
pub use ui_schema::build_ha_ui_schema_value;
pub use compat::{
    CompatHandshake, CompatManifest, CompatNegotiationResult, CompatNegotiationStatus, SemVer,
    CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION, KERNEL_PROTOCOL_MAJOR,
    KERNEL_PROTOCOL_MINOR, KERNEL_VERSION,
};
pub use declarative::{
    default_embedded_bundle, DeclarativeBundle, DeclarativeOverlay, PolicyTableOverride,
    ReasoningDagConfig, RolePromptSpec,
};
pub use ontology::{mini_ontology, MINI_OBJECTS, MINI_RELATIONS};
pub use prompt_table::{
    allowed_tools_for_role_id, compile_role_prompt, is_global_bp1_role,
    is_terminal_complete_turn_end_status, lookup_prompt_item, lookup_prompt_role,
    role_includes_persona_profile, routed_skills_for_role_id, split_core_identity_and_role_body,
    MiniPromptRoleRow, MINI_PROMPT_ITEM_TABLE, MINI_PROMPT_KERNEL_TOKEN_TABLE,
    MINI_PROMPT_ROLE_COMPOSITION_TABLE, TURN_END_TERMINAL_STATUSES,
};
pub use prompt_triggers::{
    render_ontology_triggers_for_role, skill_trigger_hint, PromptOntologyTriggerRow,
    SkillOntologyTriggerRow, MINI_PROMPT_ONTOLOGY_TRIGGER_TABLE, MINI_SKILL_TRIGGER_TABLE,
};
pub use provider_config::*;
pub use sidecar_proto::{
    CordisFiberSnapshot, CordisFiberStatus, CordisScopeKind, PluginEntryState, PluginKind,
    PluginLifecycleStatus, PluginManifest, PluginRegistryState, PluginRiskTier, PluginTransport,
    RehearsalProjectRoute, RehearsalReceipt, SidecarHandlerMeta, SidecarHealthReply,
    SidecarRpcError, SidecarRpcNotification, SidecarRpcRequest, SidecarRpcResponse,
    UpgradeInboxEntry, UpgradeInboxState, UpgradeStatus, DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS,
    DEFAULT_PLUGIN_HEALTH_TIMEOUT_MS, JSONRPC_ERR_INTERNAL, JSONRPC_ERR_INVALID_PARAMS,
    JSONRPC_ERR_INVALID_REQUEST, JSONRPC_ERR_METHOD_NOT_FOUND, JSONRPC_ERR_PARSE,
    PLUGIN_PROTOCOL_VERSION, SIDECAR_RPC_ERR_DRAINING, SIDECAR_RPC_ERR_INCOMPATIBLE_VERSION,
    SIDECAR_RPC_ERR_REHEARSAL_ISOLATION, SIDECAR_RPC_ERR_TIMEOUT,
};
pub use storage_memory_policy::{
    is_core_memory_tag, is_interactive_chat_filename, lookup_storage_retention_rule,
    normalize_and_validate_memory_tags, StorageRetentionRule, CORE_MEMORY_TAGS,
    DEFAULT_BACKSTOP_DAYS, DEFAULT_RETENTION_DAYS, INTERACTIVE_MEMORY_ROLES,
    MAX_DOMAIN_MEMORY_TAGS, STORAGE_RETENTION_POLICY_TABLE,
};
pub use tables::*;
pub use tables_dispatch::{
    lookup_kv_rule, DispatchGuardPolicyRow, NnCodeOpSpec, SwarmRoleClass,
    DISPATCH_GUARD_POLICY_TABLE, LOCAL_EXEC_QUERY_OP_TABLE, NN_CODE_OP_TABLE,
    PLUGIN_RPC_TIMEOUT_TABLE, RETENTION_JOURNAL_KIND_TABLE, RETENTION_TERMINAL_STATUS_TABLE,
    SCHEDULE_OP_METHOD_TABLE, SWARM_ROLE_CLASS_TABLE, USER_REPLY_TOOL_TABLE,
    ZTERM_EXEC_METHOD_TABLE,
};
pub use xml_tool_codec::{
    build_known_tool_wire_map_from_manifest, extract_xml_tool_calls_from_text,
    potential_xml_tool_holdback_start, sanitize_user_visible_text, split_safe_stream_prefix,
    ExtractedGoalUpdate, XmlToolExtraction, MAX_PENDING_XML_TAG_BYTES,
};
