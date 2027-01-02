//! Declarative bundle format for `mini-daemon` zero-logic kernel hot-reloading.
//!
//! Default bundle is embedded in code (`default_embedded_bundle()`) and overlaid at runtime
//! from `~/.humanagent/declarative/` via `ArcSwap<DeclarativeBundle>`.

use crate::tunables_sse::BedrockTunables;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Declarative reasoning DAG configuration consumed by the kernel turn runner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningDagConfig {
    pub graph_id: String,
    pub graph_version: String,
    pub default_backend_plugin: String,
    #[serde(default)]
    pub fallback_backend_plugins: Vec<String>,
    pub compact_threshold_percent: u8,
    pub max_output_tokens: usize,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ReasoningDagConfig {
    fn default() -> Self {
        Self {
            graph_id: "推理回合执行图".to_string(),
            graph_version: "1.0.0".to_string(),
            default_backend_plugin: "plugin-http-llm".to_string(),
            fallback_backend_plugins: vec!["plugin-agy".to_string()],
            compact_threshold_percent: 80,
            max_output_tokens: 8_192,
            extra: BTreeMap::new(),
        }
    }
}

/// Declarative policy table override entry loaded from `~/.humanagent/declarative/policies.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyTableOverride {
    pub table_id: String,
    pub enabled: bool,
    #[serde(default)]
    pub rules: Vec<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Role-scoped static prompt slices (BP1-BP4 KV-cache prefix pinned).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RolePromptSpec {
    pub role: String,
    pub system_prefix: String,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Complete immutable declarative bundle swapped atomically via `ArcSwap`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativeBundle {
    pub bundle_id: String,
    pub schema_version: String,
    pub revision: u64,
    #[serde(default)]
    pub reasoning_dag: ReasoningDagConfig,
    #[serde(default)]
    pub tunables: BedrockTunables,
    #[serde(default)]
    pub policy_overrides: BTreeMap<String, PolicyTableOverride>,
    #[serde(default)]
    pub role_prompts: BTreeMap<String, RolePromptSpec>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Partial overlay deserialized from `~/.humanagent/declarative/*.json` and merged onto defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativeOverlay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_dag: Option<ReasoningDagConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunables: Option<BedrockTunables>,
    #[serde(default)]
    pub policy_overrides: BTreeMap<String, PolicyTableOverride>,
    #[serde(default)]
    pub role_prompts: BTreeMap<String, RolePromptSpec>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl DeclarativeBundle {
    /// Merge an overlay from `~/.humanagent/declarative/` into a new immutable bundle.
    pub fn apply_overlay(&self, overlay: DeclarativeOverlay) -> Self {
        let mut next = self.clone();
        if let Some(id) = overlay.bundle_id {
            next.bundle_id = id;
        }
        if let Some(rev) = overlay.revision {
            next.revision = rev;
        }
        if let Some(dag) = overlay.reasoning_dag {
            next.reasoning_dag = dag;
        }
        if let Some(tunables) = overlay.tunables {
            next.tunables = tunables;
        }
        for (k, v) in overlay.policy_overrides {
            next.policy_overrides.insert(k, v);
        }
        for (k, v) in overlay.role_prompts {
            next.role_prompts.insert(k, v);
        }
        for (k, v) in overlay.extra {
            next.extra.insert(k, v);
        }
        next
    }
}

/// Returns the default embedded declarative bundle used before any disk overlay is applied.
/// Populates all 9 canonical roles from `MINI_PROMPT_ROLE_COMPOSITION_TABLE`.
pub fn default_embedded_bundle() -> DeclarativeBundle {
    let role_prompts: BTreeMap<String, RolePromptSpec> = appsdk_table_engine::matching(
        crate::prompt_table::MINI_PROMPT_ROLE_COMPOSITION_TABLE,
        |_| true,
    )
    .map(|row| {
        let system_prefix = crate::prompt_table::compile_role_prompt(row.role_id)
            .unwrap_or_else(|| row.title.to_string());
        (
            row.role_id.to_string(),
            RolePromptSpec {
                role: row.role_id.to_string(),
                system_prefix,
                allowed_tools: row.allowed_tools.iter().map(|s| (*s).to_string()).collect(),
                read_only: row.read_only,
                extra: BTreeMap::new(),
            },
        )
    })
    .collect();

    DeclarativeBundle {
        bundle_id: "mini-daemon-embedded-v1-full-prompts".to_string(),
        schema_version: "1.0.0".to_string(),
        revision: 1,
        reasoning_dag: ReasoningDagConfig::default(),
        tunables: BedrockTunables::default(),
        policy_overrides: BTreeMap::new(),
        role_prompts,
        extra: BTreeMap::new(),
    }
}
