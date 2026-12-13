//! Ordered presentation policy. Storage, prompt loading and inbox IO stay in the runtime.
use ha_types::{MessageRole, ModelMessage, TaskStage, TaskStatus};

/// A decision for one inference request. Never a layer of resumable history.
pub enum TransientPrompt {
    ExitContract(&'static str),
    EmptyResponse(&'static str),
    ToolFailure(String),
}

impl TransientPrompt {
    pub fn message(&self) -> ModelMessage {
        let text = match self {
            Self::ExitContract(text) | Self::EmptyResponse(text) => *text,
            Self::ToolFailure(text) => text.as_str(),
        };
        ModelMessage {
            role: MessageRole::User,
            content: text.to_owned(),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        }
    }

    /// Only project into an outgoing copy, after any history compaction.
    pub fn attach(
        &self,
        mut messages: Vec<ModelMessage>,
        budget: &super::budget::Budget,
    ) -> Result<Vec<ModelMessage>, crate::retry_op::RetryError> {
        use super::budget::{Action, Stage};
        messages.push(self.message());
        let tokens = budget.tokens(&messages);
        if budget.decide(Stage::Final, tokens) != Action::Send {
            return Err(crate::retry_op::RetryError {
                code: "context.budget".into(),
                message: format!(
                    "含临时提醒的预计输入 {tokens} tokens，未低于触发线 {}",
                    budget.trigger
                ),
                retryable: false,
            });
        }
        Ok(messages)
    }
}

pub struct HistoryPolicy {
    pub recent: usize,
    pub detail_chars: usize,
    pub title_chars: usize,
    pub summary_chars: usize,
}

pub const HISTORY: HistoryPolicy = HistoryPolicy {
    recent: 100,
    detail_chars: 1024,
    title_chars: 50,
    summary_chars: 240,
};

#[derive(Clone, Copy)]
pub enum HistoryDetail {
    ErrorTitle,
    Summary,
    Expanded,
}

pub fn history_detail(outcome: &str, folded: bool) -> HistoryDetail {
    use HistoryDetail::*;
    const VISIBILITY: [[HistoryDetail; 2]; 2] = [[Expanded, Summary], [ErrorTitle, ErrorTitle]];
    VISIBILITY[usize::from(outcome == "failed")][usize::from(folded)]
}

/// Only committed fold events advance this boundary. A 100-row search index,
/// an ordinary append or a restart must never move it. Replay removals as of
/// the event, so a later deletion cannot promote an old summary back to detail.
pub const FOLD_EVENT: &str = "turn.compacted";

pub fn folded_ids(entries: &[ha_types::JournalEntry]) -> std::collections::HashSet<&str> {
    use std::collections::HashSet;
    let Some(index) = entries.iter().rposition(|e| e.kind == FOLD_EVENT) else {
        return HashSet::new();
    };
    let history = &entries[..index];
    if let Some(anchor) = entries[index].data.get("historyThroughId") {
        // Locate the original event even if its checkpoint has since been removed.
        let Some(id) = anchor.as_str() else {
            return HashSet::new();
        };
        let mut ids = HashSet::new();
        for entry in history.iter().filter(|e| e.kind == "checkpoint") {
            if let Some(key) = entry.data.get("checkpointId").and_then(|v| v.as_str()) {
                ids.insert(key);
                if key == id {
                    return ids;
                }
            }
        }
        return HashSet::new();
    }
    // Legacy receipts do not have an explicit cursor.
    let mut removed = HashSet::new();
    history
        .iter()
        .rev()
        .filter_map(|e| {
            let id = e.data.get("checkpointId")?.as_str()?;
            match e.kind.as_str() {
                "checkpoint.removed" => {
                    removed.insert(id);
                    None
                }
                "checkpoint"
                    if !removed.contains(id) && e.data.get("outcome")?.as_str()? != "rollback" =>
                {
                    Some(id)
                }
                _ => None,
            }
        })
        .skip(HISTORY.recent)
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Layer {
    System,
    Memory,
    Persona,
    Directive,
    Checkpoints,
    Active,
    Followup,
    Executor,
    Provider,
    Inbox,
    Diagnosis,
    Swarm,
    IntakeReference,
    IntakeInput,
}

use Layer::*;

#[derive(Clone, Copy, PartialEq)]
pub enum InputSource {
    Input,
    Wake,
    Provider,
}

pub fn input_source(kind: &str) -> Option<InputSource> {
    const INPUTS: &[(&str, InputSource)] = &[
        ("task.input", InputSource::Input),
        ("task.stall_self_wake", InputSource::Wake),
        ("provider.escalation", InputSource::Provider),
    ];
    INPUTS.iter().find(|r| r.0 == kind).map(|r| r.1)
}

pub fn completion_boundary(entry: &ha_types::JournalEntry) -> Option<bool> {
    const BOUNDARIES: &[(&str, bool)] = &[
        ("task.started", false),
        ("task.closed", true),
        ("task.failed", true),
        ("checkpoint.rollback", true),
    ];
    if entry.kind == "checkpoint" {
        let outcome = entry.data.get("outcome")?.as_str()?;
        return crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE
            .iter()
            .any(|row| row.outcome == outcome)
            .then_some(true);
    }
    BOUNDARIES.iter().find(|r| r.0 == entry.kind).map(|r| r.1)
}

#[derive(Clone, Copy)]
pub struct LayerRule {
    pub layer: Layer,
    pub role: MessageRole,
    pub dedup_tail: usize,
}

const fn user(layer: Layer, dedup_tail: usize) -> LayerRule {
    LayerRule {
        layer,
        role: MessageRole::User,
        dedup_tail,
    }
}

const SYSTEM: LayerRule = LayerRule {
    layer: System,
    role: MessageRole::System,
    dedup_tail: 0,
};

// @table:decisions object=ContextLayer module=context kind=assembly
pub const TURN_LAYERS: &[LayerRule] = &[
    SYSTEM,
    user(Memory, 0),
    user(Persona, 0),
    user(Directive, 0),
    user(Checkpoints, 0),
    user(Active, 0),
    user(Followup, 0),
    user(Executor, 8),
    user(Provider, 8),
    user(Inbox, 8),
    user(Diagnosis, 0),
    user(Swarm, 8),
];
pub const INTAKE_LAYERS: &[LayerRule] = &[SYSTEM, user(IntakeReference, 0), user(IntakeInput, 0)];

/// Only a live tail can contain native assistant/tool messages. The table orders
/// the remaining layers and assigns roles, regardless of collection order.
#[derive(Default)]
pub struct Layers(std::collections::BTreeMap<Layer, ModelMessage>);

impl Layers {
    pub fn put(&mut self, key: Layer, content: String, images: Vec<ha_types::ImageAttachment>) {
        self.0.insert(
            key,
            ModelMessage {
                role: MessageRole::User,
                content,
                images,
                tool_calls: vec![],
                tool_call_id: None,
            },
        );
    }

    pub fn compose(
        &mut self,
        rules: &[LayerRule],
        mut live: Vec<ModelMessage>,
    ) -> Vec<ModelMessage> {
        let mut messages = Vec::new();
        for rule in rules {
            if rule.layer == Active {
                messages.append(&mut live);
            } else if let Some(mut message) = self.0.remove(&rule.layer) {
                message.role = rule.role;
                if !messages
                    .iter()
                    .rev()
                    .take(rule.dedup_tail)
                    .any(|old| *old == message)
                {
                    messages.push(message);
                }
            }
        }
        messages
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resume {
    Rebuild,
    Refresh,
    Continue,
}

/// Keep the unfinished assistant/tool suffix when only the frozen inputs changed.
/// Completed turns are represented by their committed checkpoints.
pub fn resume(
    identity_matches: bool,
    status: TaskStatus,
    stage: Option<TaskStage>,
    archived: bool,
    completed: bool,
    prefix_matches: bool,
) -> Resume {
    use Resume::*;
    const RESUME: &[(bool, bool, Resume)] = &[
        (false, false, Rebuild),
        (false, true, Rebuild),
        (true, false, Refresh),
        (true, true, Continue),
    ];
    let active = identity_matches
        && !archived
        && !completed
        && stage != Some(TaskStage::Closed)
        && !status.is_terminal();
    RESUME
        .iter()
        .find(|(ok, same, _)| (*ok, *same) == (active, prefix_matches))
        .expect("exhaustive resume policy")
        .2
}

pub const RECENT_INPUTS: usize = 8;
pub const INBOX_LIMIT: usize = 12;
pub const INBOX_BODY_CHARS: usize = 300;
pub const INTAKE_RECENT: usize = 6;
pub const INTAKE_TASKS: usize = 12;
pub const INTAKE_CHARS: usize = 240;

pub fn turn_sections() -> (&'static [LayerRule], &'static [LayerRule]) {
    TURN_LAYERS.split_at(
        TURN_LAYERS
            .iter()
            .position(|r| r.layer == Active)
            .expect("live boundary"),
    )
}
