//! Stage-boundary checkpoint saving, BP1–BP3 KV-Cache-safe in-turn folding,
//! and table-driven context-pressure advisories (`STAGE_CHECKPOINT_NUDGE_TABLE`).

use mini_config::{CheckpointData, MessageRole, ModelMessage};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageCheckpointNudgeLevel {
    None,
    Soft,
    Urgent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageCheckpointNudgeRule {
    pub min_pct: u8,
    pub max_pct: u8,
    pub min_steps_since_cp: usize,
    pub level: StageCheckpointNudgeLevel,
}

// @table:decisions object=StageCheckpointNudgeRule module=stage_checkpoint
pub const STAGE_CHECKPOINT_NUDGE_TABLE: &[StageCheckpointNudgeRule] = &[
    StageCheckpointNudgeRule {
        min_pct: 0,
        max_pct: 44,
        min_steps_since_cp: usize::MAX,
        level: StageCheckpointNudgeLevel::None,
    },
    StageCheckpointNudgeRule {
        min_pct: 45,
        max_pct: 64,
        min_steps_since_cp: 8,
        level: StageCheckpointNudgeLevel::Soft,
    },
    StageCheckpointNudgeRule {
        min_pct: 65,
        max_pct: 100,
        min_steps_since_cp: 4,
        level: StageCheckpointNudgeLevel::Urgent,
    },
];

/// Evaluate a tail-only, non-blocking context-stage checkpoint advisory via
/// `STAGE_CHECKPOINT_NUDGE_TABLE`. Returns `None` when below 45% or throttled.
pub fn maybe_stage_checkpoint_advisory(
    used_tokens: u64,
    win_tokens: u64,
    steps_since_cp: usize,
    steps_since_nudge: usize,
) -> Option<String> {
    if used_tokens == 0 {
        return None;
    }
    let denom = win_tokens.max(1);
    let pct = used_tokens.saturating_mul(100).div_ceil(denom).min(100) as u8;
    let pct_floor = ((used_tokens.saturating_mul(100)) / denom).min(100) as u8;
    let rule = appsdk_table_engine::find_rule(STAGE_CHECKPOINT_NUDGE_TABLE, |r| {
        pct_floor >= r.min_pct && pct_floor <= r.max_pct
    })
    .ok()
    .flatten()?;
    if rule.level == StageCheckpointNudgeLevel::None
        || steps_since_cp < rule.min_steps_since_cp
        || steps_since_nudge < rule.min_steps_since_cp
    {
        return None;
    }
    let used_k = used_tokens / 1000;
    let win_k = denom / 1000;
    let urgency = match rule.level {
        StageCheckpointNudgeLevel::Urgent => "URGENT",
        StageCheckpointNudgeLevel::Soft => "SOFT",
        StageCheckpointNudgeLevel::None => return None,
    };
    Some(format!(
        "[Context Stage Advisory] ({urgency}) Live context is ~{used_k}K/{win_k}K tokens ({pct}%), {steps_since_cp} steps since last checkpoint.\nWhen the current stage finishes, call checkpoint.op(op=\"save\", summary=\"...\", purpose=\"...\", process=\"...\", result=\"...\", keyFacts=[...], artifacts=[...]) to fold completed stage debt out of live context without losing memory."
    ))
}

/// Extract a foldable `CheckpointData` from a successful `checkpoint.op(op="save")` call.
/// Defaults `foldContext` to `true` when omitted.
pub fn extract_foldable_saved_checkpoint(
    args: &Value,
    tool_output: &Value,
) -> Option<CheckpointData> {
    if args.get("op").and_then(Value::as_str) != Some("save") {
        return None;
    }
    let fold_context = args
        .get("foldContext")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !fold_context {
        return None;
    }
    let cp_val = tool_output.get("checkpoint")?;
    serde_json::from_value::<CheckpointData>(cp_val.clone()).ok()
}

/// Render a structured `<stage-checkpoint-folded>` replacement message preserving
/// all durable fields (`purpose`, `summary`, `process`, `result`, `keyFacts`, `artifacts`).
pub fn format_folded_stage_checkpoint_message(cp: &CheckpointData) -> String {
    let mut parts = vec![format!(
        "<stage-checkpoint-folded checkpointId=\"{}\">",
        cp.checkpoint_id
    )];
    if let Some(ref c) = cp.compressed {
        if let Some(p) = c.purpose.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("Purpose: {p}"));
        }
        if !c.summary.trim().is_empty() {
            parts.push(format!("Summary: {}", c.summary.trim()));
        } else if !cp.summary.trim().is_empty() {
            parts.push(format!("Summary: {}", cp.summary.trim()));
        }
        if let Some(p) = c.process.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("Process: {p}"));
        }
        if let Some(r) = c.result.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("Result: {r}"));
        }
        if !c.key_facts.is_empty() {
            parts.push(format!("Key Facts: {}", c.key_facts.join("; ")));
        }
        if !c.artifacts.is_empty() {
            parts.push(format!("Artifacts: {}", c.artifacts.join(", ")));
        }
    } else if !cp.summary.trim().is_empty() {
        parts.push(format!("Summary: {}", cp.summary.trim()));
    }
    if !cp.detail.trim().is_empty() {
        parts.push(format!("Detail: {}", cp.detail.trim()));
    }
    parts.push(
        "Stage checkpoint persisted and prior working trajectory folded out of live context. Continue cleanly with the next stage."
            .to_string(),
    );
    parts.push("</stage-checkpoint-folded>".to_string());
    parts.join("\n")
}

/// Fold completed stage messages out of live context while strictly preserving:
/// - `messages[0]` (System BP1)
/// - all contiguous leading `MessageRole::User` prefix messages (BP3 refs + root directive)
/// - when `checkpoint_only_batch == false`, the current assistant message + matching tool replies.
pub fn fold_messages_after_stage_checkpoint(
    messages: &mut Vec<ModelMessage>,
    batch_start_idx: usize,
    checkpoint_only_batch: bool,
    cp: &CheckpointData,
) -> bool {
    let mut stable_prefix_end = 1usize;
    while stable_prefix_end < messages.len()
        && messages[stable_prefix_end].role == MessageRole::User
    {
        stable_prefix_end += 1;
    }
    let stable_prefix_end = stable_prefix_end.max(2).min(messages.len());
    let folded_msg = ModelMessage {
        role: MessageRole::User,
        content: format_folded_stage_checkpoint_message(cp),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        extra: BTreeMap::new(),
    };
    if checkpoint_only_batch {
        if messages.len() <= stable_prefix_end {
            return false;
        }
        messages.splice(stable_prefix_end.., std::iter::once(folded_msg));
        return true;
    }
    if batch_start_idx <= stable_prefix_end || batch_start_idx >= messages.len() {
        return false;
    }
    messages.splice(stable_prefix_end..batch_start_idx, std::iter::once(folded_msg));
    true
}

/// Compact per-turn checkpoint folding & nudge tracker keeping `turn_loop.rs` concise.
#[derive(Debug, Default)]
pub struct TurnCheckpointState {
    steps_since_cp: usize,
    steps_since_nudge: usize,
    folded_next_step: bool,
    pending_fold_cp: Option<CheckpointData>,
}

pub struct StageFoldTargets<'a> {
    pub compacted_cp_id: &'a mut Option<String>,
    pub last_input_tokens: &'a mut u64,
    pub last_compacted_msg_len: &'a mut Option<usize>,
}

impl TurnCheckpointState {
    pub fn take_folded_flag(&mut self) -> bool {
        std::mem::take(&mut self.folded_next_step)
    }

    pub fn reset_steps(&mut self) {
        self.steps_since_cp = 0;
        self.steps_since_nudge = 0;
    }

    pub fn capture_saved(&mut self, args: &Value, tool_output: &Value) {
        if let Some(cp) = extract_foldable_saved_checkpoint(args, tool_output) {
            self.pending_fold_cp = Some(cp);
        }
    }

    pub fn after_tool_batch(
        &mut self,
        messages: &mut Vec<ModelMessage>,
        batch_start_idx: usize,
        checkpoint_only_batch: bool,
        win_tokens: u64,
        targets: StageFoldTargets<'_>,
    ) {
        if let Some(cp) = self.pending_fold_cp.take() {
            if fold_messages_after_stage_checkpoint(
                messages,
                batch_start_idx,
                checkpoint_only_batch,
                &cp,
            ) {
                *targets.compacted_cp_id = Some(cp.checkpoint_id);
                *targets.last_input_tokens = 0;
                *targets.last_compacted_msg_len = None;
                self.reset_steps();
                self.folded_next_step = true;
            }
            return;
        }
        self.steps_since_cp += 1;
        self.steps_since_nudge += 1;
        if let Some(adv) = maybe_stage_checkpoint_advisory(
            *targets.last_input_tokens,
            win_tokens,
            self.steps_since_cp,
            self.steps_since_nudge,
        ) {
            if let Some(last) = messages.last_mut().filter(|m| m.role == MessageRole::Tool) {
                last.content.push_str("\n\n");
                last.content.push_str(&adv);
                self.steps_since_nudge = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mini_config::{
        CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointKind, CompressedCheckpoint,
        ModelToolCall,
    };
    use serde_json::json;

    fn mk_msg(role: MessageRole, content: &str, tool_call_id: Option<&str>) -> ModelMessage {
        ModelMessage {
            role,
            content: content.to_string(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: tool_call_id.map(str::to_string),
            extra: BTreeMap::new(),
        }
    }

    fn mk_cp() -> CheckpointData {
        CheckpointData {
            checkpoint_id: "cp-stage-1".to_string(),
            summary: "Completed stage 1 audit".to_string(),
            detail: String::new(),
            created_at: "2027-01-02T00:00:00Z".to_string(),
            turn_count: 12,
            parent_checkpoint_id: None,
            kind: CheckpointKind::AgentSave,
            compaction_status: CheckpointCompactionStatus::Compacted,
            branch_status: CheckpointBranchStatus::Active,
            journal_from_seq: None,
            journal_to_seq: None,
            tags: vec!["agent_save".to_string()],
            compressed: Some(CompressedCheckpoint {
                summary: "Completed stage 1 audit".to_string(),
                purpose: Some("Audit runtime".to_string()),
                process: Some("Inspected logs and code".to_string()),
                result: Some("Root cause isolated".to_string()),
                key_facts: vec!["BP1 pinned".to_string(), "3 bugs found".to_string()],
                artifacts: vec!["src/turn_loop.rs".to_string()],
                extra: BTreeMap::new(),
            }),
            recovery_state: None,
            policy_version: None,
            tool_schema_version: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn advisory_table_respects_bands_and_throttle() {
        assert!(maybe_stage_checkpoint_advisory(0, 262_144, 20, 20).is_none());
        assert!(maybe_stage_checkpoint_advisory(100_000, 262_144, 20, 20).is_none());
        // 50% -> Soft (min 8 steps)
        assert!(maybe_stage_checkpoint_advisory(131_072, 262_144, 7, 7).is_none());
        let soft = maybe_stage_checkpoint_advisory(131_072, 262_144, 8, 8).expect("soft nudge");
        assert!(soft.contains("SOFT") && soft.contains("checkpoint.op"));
        assert!(maybe_stage_checkpoint_advisory(131_072, 262_144, 9, 3).is_none());
        // 70% -> Urgent (min 4 steps)
        assert!(maybe_stage_checkpoint_advisory(187_480, 262_144, 3, 3).is_none());
        let urgent = maybe_stage_checkpoint_advisory(187_480, 262_144, 4, 4).expect("urgent nudge");
        assert!(urgent.contains("URGENT") && urgent.contains("checkpoint.op"));
    }

    #[test]
    fn fold_preserves_bp1_bp3_prefix_and_handles_parallel_tool_batches() {
        let cp = mk_cp();
        let mut only_msgs = vec![
            mk_msg(MessageRole::System, "SYS_BP1", None),
            mk_msg(MessageRole::User, "MEM_BP3", None),
            mk_msg(MessageRole::User, "DIRECTIVE_BP3", None),
            mk_msg(MessageRole::Assistant, "old step", None),
            mk_msg(MessageRole::Tool, "old tool out", Some("t0")),
            mk_msg(MessageRole::Assistant, "", None),
            mk_msg(MessageRole::Tool, "saved", Some("t1")),
        ];
        assert!(fold_messages_after_stage_checkpoint(&mut only_msgs, 5, true, &cp));
        assert_eq!(only_msgs.len(), 4);
        assert_eq!(only_msgs[0].content, "SYS_BP1");
        assert_eq!(only_msgs[1].content, "MEM_BP3");
        assert_eq!(only_msgs[2].content, "DIRECTIVE_BP3");
        assert!(only_msgs[3].content.contains("<stage-checkpoint-folded checkpointId=\"cp-stage-1\">"));
        assert!(only_msgs[3].content.contains("BP1 pinned"));
        assert!(only_msgs[3].content.contains("src/turn_loop.rs"));

        let mut par_assistant = mk_msg(MessageRole::Assistant, "parallel", None);
        par_assistant.tool_calls = vec![
            ModelToolCall { id: "c1".into(), name: "checkpoint.op".into(), arguments: json!({}), extra: BTreeMap::new() },
            ModelToolCall { id: "c2".into(), name: "read_file".into(), arguments: json!({}), extra: BTreeMap::new() },
        ];
        let mut par_msgs = vec![
            mk_msg(MessageRole::System, "SYS_BP1", None),
            mk_msg(MessageRole::User, "DIRECTIVE_BP3", None),
            mk_msg(MessageRole::Assistant, "old assistant", None),
            mk_msg(MessageRole::Tool, "old result", Some("old1")),
            par_assistant,
            mk_msg(MessageRole::Tool, "cp saved", Some("c1")),
            mk_msg(MessageRole::Tool, "file contents", Some("c2")),
        ];
        assert!(fold_messages_after_stage_checkpoint(&mut par_msgs, 4, false, &cp));
        assert_eq!(par_msgs.len(), 6);
        assert_eq!(par_msgs[0].content, "SYS_BP1");
        assert_eq!(par_msgs[1].content, "DIRECTIVE_BP3");
        assert!(par_msgs[2].content.contains("<stage-checkpoint-folded"));
        assert_eq!(par_msgs[3].tool_calls.len(), 2);
        assert_eq!(par_msgs[4].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(par_msgs[5].tool_call_id.as_deref(), Some("c2"));
    }
}
