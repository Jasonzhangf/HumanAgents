//! Typed HumanAgent zero-clone bridge over `inference-budget-chip@0.1.0` (`appsdk-chip-wasm/v1`).

use super::runtime::{SealedChipHost, WasmChipError};
use ha_types::{MessageRole, ModelEndpointConfig, ModelMessage, ProviderProtocol, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

pub const BUDGET_CHIP_ID: &str = "inference-budget-chip";
pub const BUDGET_CHIP_VERSION: &str = "0.1.0";

pub static BUDGET_CHIP_HOST: SealedChipHost =
    SealedChipHost::new(BUDGET_CHIP_ID, BUDGET_CHIP_VERSION);

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetPolicyTable {
    pub window_tokens: usize,
    pub threshold_percent: usize,
    pub output_reserve_tokens: usize,
    pub thinking_reserve_tokens: usize,
    pub rotation_interval_steps: usize,
    pub keep_recent_steps: usize,
    pub per_message_overhead: usize,
    pub image_tokens: usize,
    pub reject_code: String,
    pub reject_prefix: Option<String>,
    pub fail_closed_on_reject: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetStage {
    Live,
    Folded,
    Auxiliary,
    Final,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetAction {
    Send,
    Fold,
    RotateCheckpoint,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationReason {
    ContextThresholdExceeded,
    PeriodicStepInterval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RotationDecision {
    NormalStep,
    SummaryCheckpoint(RotationReason),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct TokenCursor {
    #[serde(default)]
    pub scanned_len: usize,
    #[serde(default)]
    pub running_tokens: usize,
    #[serde(default)]
    pub frozen_tokens: usize,
    #[serde(default)]
    pub frozen_scanned_len: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetToolCallRef<'a> {
    pub call_id: &'a str,
    pub name: &'a str,
    pub arguments: &'a BTreeMap<String, Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetMessageRef<'a> {
    pub role: &'static str,
    pub content: &'a str,
    pub image_count: usize,
    pub tool_calls: Vec<BudgetToolCallRef<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<&'a str>,
}

impl<'a> BudgetMessageRef<'a> {
    pub const fn text(role: &'static str, content: &'a str) -> Self {
        Self {
            role,
            content,
            image_count: 0,
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetToolSchemaRef<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub parameters: &'a Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetEvalInputRef<'a> {
    pub stage: BudgetStage,
    pub cursor: TokenCursor,
    pub force_rescan: bool,
    pub frozen_len: usize,
    pub steps_since_checkpoint: usize,
    pub new_fold_boundary: usize,
    pub tools_tokens: Option<usize>,
    pub tools: Vec<BudgetToolSchemaRef<'a>>,
    pub messages: Vec<BudgetMessageRef<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transient_prompt: Option<BudgetMessageRef<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    Send,
    FoldHistory,
    RotateCheckpoint,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BudgetStepPlan {
    pub action: PlanAction,
    pub estimated_tokens: usize,
    pub trigger: usize,
    pub limit: usize,
    pub next_cursor: TokenCursor,
    #[serde(default)]
    pub new_boundary: Option<usize>,
    #[serde(default)]
    pub retain_from_idx: Option<usize>,
    #[serde(default)]
    pub reason: Option<RotationReason>,
    #[serde(default)]
    pub reject_code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

pub(crate) const ANTHROPIC_THINKING_BUDGET_RULES: &[(&str, Option<u64>)] = &[
    ("off", None),
    ("none", None),
    ("disabled", None),
    ("low", Some(2048)),
    ("medium", Some(8192)),
    ("med", Some(8192)),
    ("high", Some(16384)),
    ("max", Some(32768)),
    ("xhigh", Some(32768)),
];

/// HumanAgent cold thinking token reserve table for Anthropic Claude models.
pub fn ha_thinking_reserve_tokens(endpoint: &ModelEndpointConfig) -> usize {
    if endpoint.protocol != ProviderProtocol::Anthropic
        || !endpoint.model.to_ascii_lowercase().contains("claude")
    {
        return 0;
    }
    let Some(effort) = endpoint.reasoning_effort.as_deref() else {
        return 0;
    };
    let trimmed = effort.trim();
    appsdk_table_engine::find_rule(ANTHROPIC_THINKING_BUDGET_RULES, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .ok()
    .flatten()
    .and_then(|r| r.1)
    .map_or(0, |b| b as usize)
}

pub fn ha_budget_policy(
    window_tokens: usize,
    threshold_percent: usize,
    thinking_reserve_tokens: usize,
    rotation_interval_steps: usize,
    keep_recent_steps: usize,
    fail_closed_on_reject: bool,
) -> BudgetPolicyTable {
    BudgetPolicyTable {
        window_tokens: window_tokens.max(1),
        threshold_percent: threshold_percent.clamp(50, 95),
        output_reserve_tokens: 4096,
        thinking_reserve_tokens,
        rotation_interval_steps,
        keep_recent_steps,
        per_message_overhead: 16,
        image_tokens: 2048,
        reject_code: "context.budget".to_string(),
        reject_prefix: None,
        fail_closed_on_reject,
    }
}

pub fn model_message_to_budget_ref(msg: &ModelMessage) -> BudgetMessageRef<'_> {
    BudgetMessageRef {
        role: match msg.role {
            MessageRole::System => "system",
            MessageRole::User => "user",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
        },
        content: &msg.content,
        image_count: msg.images.len(),
        tool_calls: msg
            .tool_calls
            .iter()
            .map(|tc| BudgetToolCallRef {
                call_id: &tc.call_id,
                name: &tc.name,
                arguments: &tc.arguments,
            })
            .collect(),
        tool_call_id: msg.tool_call_id.as_deref(),
    }
}

pub fn tool_def_to_budget_ref(tool: &ToolDefinition) -> BudgetToolSchemaRef<'_> {
    BudgetToolSchemaRef {
        name: &tool.name,
        description: &tool.description,
        parameters: &tool.parameters,
    }
}

pub fn eval_budget_wasm(
    policy: &BudgetPolicyTable,
    input: &BudgetEvalInputRef<'_>,
) -> Result<BudgetStepPlan, WasmChipError> {
    BUDGET_CHIP_HOST.eval_json(policy, input)
}

fn estimator_policy_bytes() -> &'static [u8] {
    static POLICY_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    POLICY_BYTES
        .get_or_init(|| {
            serde_json::to_vec(&BudgetPolicyTable {
                window_tokens: 1_000_000_000,
                threshold_percent: 100,
                output_reserve_tokens: 0,
                thinking_reserve_tokens: 0,
                rotation_interval_steps: 0,
                keep_recent_steps: 20,
                per_message_overhead: 16,
                image_tokens: 2048,
                reject_code: "context.budget".to_string(),
                reject_prefix: None,
                fail_closed_on_reject: false,
            })
            .expect("static estimator policy serializes")
        })
        .as_slice()
}

fn text_only_estimator_policy_bytes() -> &'static [u8] {
    static POLICY_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    POLICY_BYTES
        .get_or_init(|| {
            serde_json::to_vec(&BudgetPolicyTable {
                window_tokens: 1_000_000_000,
                threshold_percent: 100,
                output_reserve_tokens: 0,
                thinking_reserve_tokens: 0,
                rotation_interval_steps: 0,
                keep_recent_steps: 20,
                per_message_overhead: 0,
                image_tokens: 0,
                reject_code: "context.budget".to_string(),
                reject_prefix: None,
                fail_closed_on_reject: false,
            })
            .expect("static text estimator policy serializes")
        })
        .as_slice()
}

fn eval_with_cached_policy(
    table_bytes: &[u8],
    input: &BudgetEvalInputRef<'_>,
) -> Result<BudgetStepPlan, WasmChipError> {
    let input_bytes =
        serde_json::to_vec(input).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    let out_bytes = BUDGET_CHIP_HOST.eval_bytes(table_bytes, &input_bytes)?;
    serde_json::from_slice(&out_bytes).map_err(|e| WasmChipError::Codec(e.to_string()))
}

pub fn estimate_text_tokens_wasm(text: &str) -> Result<usize, WasmChipError> {
    if text.is_empty() {
        return Ok(0);
    }
    let plan = eval_with_cached_policy(
        text_only_estimator_policy_bytes(),
        &BudgetEvalInputRef {
            stage: BudgetStage::Live,
            cursor: TokenCursor::default(),
            force_rescan: true,
            frozen_len: 0,
            steps_since_checkpoint: 0,
            new_fold_boundary: 0,
            tools_tokens: Some(0),
            tools: Vec::new(),
            messages: vec![BudgetMessageRef::text("user", text)],
            transient_prompt: None,
        },
    )?;
    Ok(plan.estimated_tokens)
}

pub fn estimate_tools_tokens_wasm(tools: &[ToolDefinition]) -> Result<usize, WasmChipError> {
    if tools.is_empty() {
        return Ok(0);
    }
    static TOOLS_CACHE: OnceLock<Mutex<HashMap<Vec<u8>, usize>>> = OnceLock::new();
    let wire_tools: Vec<BudgetToolSchemaRef<'_>> = tools.iter().map(tool_def_to_budget_ref).collect();
    let cache_key =
        serde_json::to_vec(&wire_tools).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    let cache = TOOLS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(&tokens) = guard.get(&cache_key) {
            return Ok(tokens);
        }
    }
    let plan = eval_with_cached_policy(
        estimator_policy_bytes(),
        &BudgetEvalInputRef {
            stage: BudgetStage::Live,
            cursor: TokenCursor::default(),
            force_rescan: true,
            frozen_len: 0,
            steps_since_checkpoint: 0,
            new_fold_boundary: 0,
            tools_tokens: None,
            tools: wire_tools,
            messages: Vec::new(),
            transient_prompt: None,
        },
    )?;
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 128 {
            guard.clear();
        }
        guard.insert(cache_key, plan.estimated_tokens);
    }
    Ok(plan.estimated_tokens)
}

pub fn estimate_messages_tokens_wasm(
    tools_tokens: usize,
    messages: &[ModelMessage],
    prompt: Option<&ModelMessage>,
) -> Result<usize, WasmChipError> {
    if messages.is_empty() && prompt.is_none() {
        return Ok(tools_tokens);
    }
    let plan = eval_with_cached_policy(
        estimator_policy_bytes(),
        &BudgetEvalInputRef {
            stage: BudgetStage::Live,
            cursor: TokenCursor::default(),
            force_rescan: true,
            frozen_len: 0,
            steps_since_checkpoint: 0,
            new_fold_boundary: 0,
            tools_tokens: Some(tools_tokens),
            tools: Vec::new(),
            messages: messages.iter().map(model_message_to_budget_ref).collect(),
            transient_prompt: prompt.map(model_message_to_budget_ref),
        },
    )?;
    Ok(plan.estimated_tokens)
}

pub fn compute_budget_bounds_wasm(policy: &BudgetPolicyTable) -> Result<(usize, usize), WasmChipError> {
    static BOUNDS_CACHE: OnceLock<Mutex<HashMap<Vec<u8>, (usize, usize)>>> = OnceLock::new();
    let cache_key =
        serde_json::to_vec(policy).map_err(|e| WasmChipError::Codec(e.to_string()))?;
    let cache = BOUNDS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(&bounds) = guard.get(&cache_key) {
            return Ok(bounds);
        }
    }
    let plan = eval_budget_wasm(
        policy,
        &BudgetEvalInputRef {
            stage: BudgetStage::Live,
            cursor: TokenCursor::default(),
            force_rescan: true,
            frozen_len: 0,
            steps_since_checkpoint: 0,
            new_fold_boundary: 0,
            tools_tokens: Some(0),
            tools: Vec::new(),
            messages: Vec::new(),
            transient_prompt: None,
        },
    )?;
    let bounds = (plan.trigger, plan.limit);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 128 {
            guard.clear();
        }
        guard.insert(cache_key, bounds);
    }
    Ok(bounds)
}

pub fn decide_checkpoint_rotation_wasm(
    action: BudgetAction,
    steps_since_checkpoint: usize,
    interval_steps: usize,
) -> Result<RotationDecision, WasmChipError> {
    let (stage, tools_tokens) = match action {
        BudgetAction::RotateCheckpoint => (BudgetStage::Folded, 10_000),
        BudgetAction::Send => (BudgetStage::Folded, 1),
        BudgetAction::Fold | BudgetAction::Reject => return Ok(RotationDecision::NormalStep),
    };
    let policy = BudgetPolicyTable {
        window_tokens: 1_000,
        threshold_percent: 50,
        output_reserve_tokens: 0,
        thinking_reserve_tokens: 0,
        rotation_interval_steps: interval_steps,
        keep_recent_steps: 0,
        per_message_overhead: 1,
        image_tokens: 0,
        reject_code: "context.budget".to_string(),
        reject_prefix: None,
        fail_closed_on_reject: false,
    };
    let plan = eval_budget_wasm(
        &policy,
        &BudgetEvalInputRef {
            stage,
            cursor: TokenCursor::default(),
            force_rescan: true,
            frozen_len: 0,
            steps_since_checkpoint,
            new_fold_boundary: 0,
            tools_tokens: Some(tools_tokens),
            tools: Vec::new(),
            messages: vec![BudgetMessageRef::text("assistant", "")],
            transient_prompt: None,
        },
    )?;
    Ok(match (plan.action, plan.reason) {
        (PlanAction::RotateCheckpoint, Some(reason)) => {
            RotationDecision::SummaryCheckpoint(reason)
        }
        _ => RotationDecision::NormalStep,
    })
}
