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
            fallback_backend_plugins: vec!["plugin-pi".to_string(), "plugin-agy".to_string()],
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
pub fn default_embedded_bundle() -> DeclarativeBundle {
    let mut role_prompts = BTreeMap::new();
    role_prompts.insert(
        "explicit".to_string(),
        RolePromptSpec {
            role: "explicit".to_string(),
            system_prefix: "Front-Stage Interaction Coordinator: handle user requests directly or fan out bounded worker/verifier tasks.".to_string(),
            allowed_tools: vec![
                "read_file".to_string(),
                "read_image".to_string(),
                "write_file".to_string(),
                "edit_file".to_string(),
                "exec_command".to_string(),
                "swarm.spawn".to_string(),
                "swarm.send".to_string(),
                "swarm.stop".to_string(),
                "ask.user".to_string(),
                "user.reply".to_string(),
                "user.present".to_string(),
                "turn.end".to_string(),
            ],
            read_only: false,
            extra: BTreeMap::new(),
        },
    );
    role_prompts.insert(
        "worker".to_string(),
        RolePromptSpec {
            role: "worker".to_string(),
            system_prefix: "Bounded execution worker: complete assigned task inside workspace scope and conclude with verifiable evidence.".to_string(),
            allowed_tools: vec![
                "read_file".to_string(),
                "read_image".to_string(),
                "write_file".to_string(),
                "edit_file".to_string(),
                "exec_command".to_string(),
                "turn.end".to_string(),
            ],
            read_only: false,
            extra: BTreeMap::new(),
        },
    );
    role_prompts.insert(
        "reviewer".to_string(),
        RolePromptSpec {
            role: "reviewer".to_string(),
            system_prefix: "Independent read-only verifier: inspect deliverables and emit a deterministic ReviewReceipt.".to_string(),
            allowed_tools: vec![
                "read_file".to_string(),
                "read_image".to_string(),
                "code.op".to_string(),
                "turn.end".to_string(),
            ],
            read_only: true,
            extra: BTreeMap::new(),
        },
    );

    DeclarativeBundle {
        bundle_id: "mini-daemon-embedded-default".to_string(),
        schema_version: "1.0.0".to_string(),
        revision: 1,
        reasoning_dag: ReasoningDagConfig::default(),
        tunables: BedrockTunables::default(),
        policy_overrides: BTreeMap::new(),
        role_prompts,
        extra: BTreeMap::new(),
    }
}
