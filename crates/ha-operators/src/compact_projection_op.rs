// @chip:circuit-pure
//! Pure table-driven compact projection policies and JSON projection operators.
//! Centralizes compact defaults, limit/clamp bounds, char caps, stripped fields,
//! truncated fields, and array caps for `checkpoint.read`, `swarm.read`,
//! `swarm.list`, `swarm.board`, and `bug.search`.

use ha_types::{BugRecord, CheckpointData, TaskStatus, TicketRecord};
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::lut::{range_bucket_lut, RangeBucketRow};
use pipeline_runtime::operators::{mux, parse_gate};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Static per-operation compact projection protocol specification.
#[derive(Debug, Clone, Copy)]
pub struct CompactProjectionPolicy {
    pub key: &'static str,
    pub compact_default: bool,
    pub compact_limit_default: u64,
    pub compact_limit_min: u64,
    pub compact_limit_max: u64,
    pub full_limit_default: u64,
    pub full_limit_min: u64,
    pub full_limit_max: u64,
    pub transcript_limit_compact_default: u64,
    pub transcript_limit_compact_min: u64,
    pub transcript_limit_compact_max: u64,
    pub transcript_limit_full_default: u64,
    pub transcript_limit_full_min: u64,
    pub transcript_limit_full_max: u64,
    pub item_list_cap: usize,
    pub char_budget: usize,
    pub transcript_char_budget: usize,
    pub journal_str_max: usize,
    pub journal_arg_max: usize,
    pub stripped_fields: &'static [&'static str],
    pub truncated_fields: &'static [(&'static str, usize)],
    pub capped_arrays: &'static [(&'static str, usize, &'static str)],
    pub take_arrays_from_tail: bool,
}

const JOURNAL_TRUNCATED_FIELDS: &[&str] = &[
    "output", "text", "detail", "summary", "message", "error", "command", "content", "stdout",
    "stderr",
];

// @table:protocols id=compact_projection_op.policies object=CompactProjection protocol=compact_projection dir=lookup hit=unique
pub const COMPACT_PROJECTION_POLICY_TABLE: &[CompactProjectionPolicy] = &[
    CompactProjectionPolicy {
        key: "checkpoint.read",
        compact_default: true,
        compact_limit_default: 12,
        compact_limit_min: 1,
        compact_limit_max: 20,
        full_limit_default: 40,
        full_limit_min: 1,
        full_limit_max: 100,
        transcript_limit_compact_default: 12,
        transcript_limit_compact_min: 1,
        transcript_limit_compact_max: 20,
        transcript_limit_full_default: 40,
        transcript_limit_full_min: 1,
        transcript_limit_full_max: 100,
        item_list_cap: 5,
        char_budget: 5_500,
        transcript_char_budget: 5_500,
        journal_str_max: 400,
        journal_arg_max: 240,
        stripped_fields: &[],
        truncated_fields: &[("detail", 600)],
        capped_arrays: &[("fileChanges", 30, "fileChangesTotal")],
        take_arrays_from_tail: false,
    },
    CompactProjectionPolicy {
        key: "swarm.read",
        compact_default: true,
        compact_limit_default: 12,
        compact_limit_min: 1,
        compact_limit_max: 20,
        full_limit_default: 20,
        full_limit_min: 1,
        full_limit_max: 40,
        transcript_limit_compact_default: 12,
        transcript_limit_compact_min: 1,
        transcript_limit_compact_max: 20,
        transcript_limit_full_default: 20,
        transcript_limit_full_min: 1,
        transcript_limit_full_max: 40,
        item_list_cap: 8,
        char_budget: 10_600,
        transcript_char_budget: 3_000,
        journal_str_max: 300,
        journal_arg_max: 180,
        stripped_fields: &[
            "accountedDeliverySources",
            "availableOperations",
            "checkpoints",
            "proseUpdates",
        ],
        truncated_fields: &[("directive", 1_000), ("output", 1_000)],
        capped_arrays: &[("changedFiles", 30, "changedFilesTotal")],
        take_arrays_from_tail: false,
    },
    CompactProjectionPolicy {
        key: "swarm.list",
        compact_default: true,
        compact_limit_default: 15,
        compact_limit_min: 1,
        compact_limit_max: 25,
        full_limit_default: 40,
        full_limit_min: 1,
        full_limit_max: 200,
        transcript_limit_compact_default: 0,
        transcript_limit_compact_min: 0,
        transcript_limit_compact_max: 0,
        transcript_limit_full_default: 0,
        transcript_limit_full_min: 0,
        transcript_limit_full_max: 0,
        item_list_cap: 10,
        char_budget: 10_900,
        transcript_char_budget: 0,
        journal_str_max: 0,
        journal_arg_max: 0,
        stripped_fields: &["tasks"],
        truncated_fields: &[("title", 60), ("blockedReason", 100)],
        capped_arrays: &[("errorSlots", 5, "errorSlotTotal")],
        take_arrays_from_tail: false,
    },
    CompactProjectionPolicy {
        key: "swarm.board",
        compact_default: true,
        compact_limit_default: 20,
        compact_limit_min: 1,
        compact_limit_max: 50,
        full_limit_default: 20,
        full_limit_min: 1,
        full_limit_max: 50,
        transcript_limit_compact_default: 0,
        transcript_limit_compact_min: 0,
        transcript_limit_compact_max: 0,
        transcript_limit_full_default: 0,
        transcript_limit_full_min: 0,
        transcript_limit_full_max: 0,
        item_list_cap: 10,
        char_budget: 10_900,
        transcript_char_budget: 0,
        journal_str_max: 0,
        journal_arg_max: 0,
        stripped_fields: &[],
        truncated_fields: &[("text", 2_000), ("title", 80), ("parkedOn", 160)],
        capped_arrays: &[("roster", 25, "")],
        take_arrays_from_tail: true,
    },
    CompactProjectionPolicy {
        key: "bug.search",
        compact_default: true,
        compact_limit_default: 25,
        compact_limit_min: 1,
        compact_limit_max: 200,
        full_limit_default: 200,
        full_limit_min: 1,
        full_limit_max: 200,
        transcript_limit_compact_default: 0,
        transcript_limit_compact_min: 0,
        transcript_limit_compact_max: 0,
        transcript_limit_full_default: 0,
        transcript_limit_full_min: 0,
        transcript_limit_full_max: 0,
        item_list_cap: 5,
        char_budget: 10_900,
        transcript_char_budget: 0,
        journal_str_max: 0,
        journal_arg_max: 0,
        stripped_fields: &[],
        truncated_fields: &[("description", 300), ("resolution", 240)],
        capped_arrays: &[
            ("evidence", 3, "evidenceCount"),
            ("linkedTicketIds", 5, "linkedTicketCount"),
        ],
        take_arrays_from_tail: true,
    },
];

pub const SWARM_LIST_TICKET_CAP_MAX: usize = 8;
pub const SWARM_LIST_BUG_CAP_MAX: usize = 10;
pub const SWARM_LIST_SESSION_CAP_MAX: usize = 10;
pub const SWARM_LIST_ERROR_SLOT_CAP_MAX: usize = 5;
pub const SWARM_READ_CHILD_CHECKPOINT_SUMMARY_MAX: usize = 48;
pub const SWARM_READ_TRANSCRIPT_HARD_CEILING: usize = 11_400;
pub const SWARM_BOARD_MESSAGE_RESERVE_CHARS: usize = 64;
pub const SWARM_BOARD_MIN_CLIPPED_TEXT_CHARS: usize = 64;
pub const SWARM_BOARD_OVERFLOW_PAD_CHARS: usize = 16;
pub const COMPACT_CHECKPOINT_SUMMARY_MAX: usize = 240;
pub const COMPACT_TICKET_TITLE_MAX: usize = 60;
pub const COMPACT_BUG_TITLE_MAX: usize = 60;
pub const COMPACT_BUG_LINKED_TICKET_CAP: usize = 5;
pub const CHECKPOINT_COMPRESSED_FIELD_MAX: usize = 600;
pub const CHECKPOINT_COMPRESSED_FIELDS: &[&str] = &["process", "summary"];
pub const SWARM_READ_CHILD_STRIPPED_FIELDS: &[&str] = &["interactiveMode", "boardLane"];

// @table:decisions id=compact_projection_op.swarm_read_transcript_limits object=CompactProjection hit=unique
pub const SWARM_READ_TRANSCRIPT_LIMIT_BUCKETS: &[RangeBucketRow<usize, (usize, usize)>] = &[
    RangeBucketRow {
        min_incl: None,
        max_excl: Some(1_500),
        out: (200, 120),
    },
    RangeBucketRow {
        min_incl: Some(1_500),
        max_excl: None,
        out: (300, 180),
    },
];

// @table:decisions id=compact_projection_op.budget_step object=CompactProjection hit=unique
const BUDGET_STEP_TABLE: &[FlagRow<bool, 3>] = &[
    // [is_empty, exceeds_budget, allow_first_overflow] -> keep
    FlagRow {
        when: [IS, ANY, IS],
        out: true,
    },
    FlagRow {
        when: [IS, IS, NOT],
        out: false,
    },
    FlagRow {
        when: [IS, NOT, NOT],
        out: true,
    },
    FlagRow {
        when: [NOT, IS, ANY],
        out: false,
    },
    FlagRow {
        when: [NOT, NOT, ANY],
        out: true,
    },
];

const BUDGET_STEP_POLICY: FlagRowPolicy<'_, bool, 3> = FlagRowPolicy {
    rules: BUDGET_STEP_TABLE,
};

// @table:decisions id=compact_projection_op.child_keep object=CompactProjection hit=unique
const SWARM_CHILD_KEEP_TABLE: &[FlagRow<bool, 3>] = &[
    // [compact, is_terminal, under_cap] -> keep
    FlagRow {
        when: [NOT, ANY, ANY],
        out: true,
    },
    FlagRow {
        when: [IS, NOT, ANY],
        out: true,
    },
    FlagRow {
        when: [IS, IS, IS],
        out: true,
    },
    FlagRow {
        when: [IS, IS, NOT],
        out: false,
    },
];

const SWARM_CHILD_KEEP_POLICY: FlagRowPolicy<'_, bool, 3> = FlagRowPolicy {
    rules: SWARM_CHILD_KEEP_TABLE,
};

pub const SWARM_READ_TRANSCRIPT_EVENT_KINDS: &[&str] = &[
    "task.input",
    "model.text",
    "tool.call",
    "tool.result",
    "checkpoint",
    "checkpoint.saved",
    "checkpoint.rollback",
    "checkpoint.edited",
    "task.blocked",
];

/// Looks up the unique compact projection policy row for an operation name.
pub fn lookup_compact_projection_policy(
    op: &str,
) -> Result<&'static CompactProjectionPolicy, &'static str> {
    appsdk_table_engine::find_rule(COMPACT_PROJECTION_POLICY_TABLE, |row| row.key == op)?
        .ok_or("COMPACT_PROJECTION_POLICY_NOT_FOUND")
}

/// Resolves the clamped pagination/item limit from policy bounds.
pub fn resolve_projection_limit(
    policy: &CompactProjectionPolicy,
    compact: bool,
    requested: Option<u64>,
) -> usize {
    let (default_val, min_val, max_val) = mux::mux2(
        compact,
        (
            policy.compact_limit_default,
            policy.compact_limit_min,
            policy.compact_limit_max,
        ),
        (
            policy.full_limit_default,
            policy.full_limit_min,
            policy.full_limit_max,
        ),
    );
    requested.unwrap_or(default_val).clamp(min_val, max_val) as usize
}

/// Resolves the clamped transcript entry limit from policy bounds.
pub fn resolve_transcript_limit(
    policy: &CompactProjectionPolicy,
    compact: bool,
    requested: Option<u64>,
) -> usize {
    let (default_val, min_val, max_val) = mux::mux2(
        compact,
        (
            policy.transcript_limit_compact_default,
            policy.transcript_limit_compact_min,
            policy.transcript_limit_compact_max,
        ),
        (
            policy.transcript_limit_full_default,
            policy.transcript_limit_full_min,
            policy.transcript_limit_full_max,
        ),
    );
    requested.unwrap_or(default_val).clamp(min_val, max_val) as usize
}

/// Resolves `(journal_str_max, journal_arg_max)` for `swarm.read` from remaining transcript budget.
pub fn resolve_swarm_read_transcript_limits(budget: usize) -> (usize, usize) {
    range_bucket_lut(SWARM_READ_TRANSCRIPT_LIMIT_BUCKETS, budget).unwrap_or((300, 180))
}

/// Checks whether a journal entry kind belongs in `swarm.read`'s compact transcript.
pub fn is_swarm_read_transcript_kind(kind: &str) -> bool {
    SWARM_READ_TRANSCRIPT_EVENT_KINDS.contains(&kind)
}

/// Truncates a string to at most `max_chars` Unicode scalar values with `"..."` suffix.
pub fn truncate_field_str(value: &str, max_chars: usize) -> String {
    parse_gate::truncate_chars(value, max_chars, "...").0
}

fn truncate_object_field_in_place(obj: &mut Map<String, Value>, field: &str, max_chars: usize) {
    let clipped = obj
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| s.chars().count() > max_chars)
        .map(|s| truncate_field_str(s, max_chars));
    clipped.into_iter().for_each(|s| {
        obj.insert(field.into(), Value::String(s));
    });
}

fn strip_object_fields_in_place(obj: &mut Map<String, Value>, fields: &[&str]) {
    fields.iter().for_each(|field| {
        obj.remove(*field);
    });
}

fn cap_object_array_in_place(
    obj: &mut Map<String, Value>,
    field: &str,
    max_len: usize,
    count_field: &str,
    from_tail: bool,
) {
    let full_len_opt = obj
        .get_mut(field)
        .and_then(Value::as_array_mut)
        .and_then(|arr| {
            let full_len = arr.len();
            let over = full_len > max_len;
            over.then(|| {
                mux::mux2_lazy(
                    from_tail,
                    arr,
                    |a| {
                        a.drain(..full_len.saturating_sub(max_len));
                    },
                    |a| {
                        a.truncate(max_len);
                    },
                );
                full_len
            })
        });
    full_len_opt
        .filter(|_| !count_field.is_empty())
        .into_iter()
        .for_each(|full_len| {
            obj.insert(count_field.into(), Value::from(full_len));
        });
}

/// Applies all declarative strip, truncate, and array-cap rules from `policy` to a JSON object.
pub fn apply_compact_object_rules(obj: &mut Map<String, Value>, policy: &CompactProjectionPolicy) {
    strip_object_fields_in_place(obj, policy.stripped_fields);
    policy.truncated_fields.iter().for_each(|(field, max_chars)| {
        truncate_object_field_in_place(obj, field, *max_chars);
    });
    policy
        .capped_arrays
        .iter()
        .for_each(|(field, max_len, count_field)| {
            cap_object_array_in_place(obj, field, *max_len, count_field, policy.take_arrays_from_tail);
        });
}

/// Strips `modelTiming` and truncates standard journal string and argument fields in place.
pub fn compact_journal_entry_data(
    data: &mut BTreeMap<String, Value>,
    max_str_chars: usize,
    max_arg_chars: usize,
) {
    data.remove("modelTiming");
    JOURNAL_TRUNCATED_FIELDS.iter().for_each(|field| {
        let clipped = data
            .get(*field)
            .and_then(Value::as_str)
            .filter(|s| s.chars().count() > max_str_chars)
            .map(|s| truncate_field_str(s, max_str_chars));
        clipped.into_iter().for_each(|s| {
            data.insert((*field).into(), Value::String(s));
        });
    });
    data.get_mut("arguments")
        .and_then(Value::as_object_mut)
        .into_iter()
        .for_each(|arg_map| {
            arg_map.values_mut().for_each(|v| {
                let clipped = v
                    .as_str()
                    .filter(|s| s.chars().count() > max_arg_chars)
                    .map(|s| truncate_field_str(s, max_arg_chars));
                clipped.into_iter().for_each(|s| {
                    *v = Value::String(s);
                });
            });
        });
}

/// Compacts a single checkpoint JSON object for `checkpoint.read` using policy limits.
pub fn compact_checkpoint_entry_json(val: &mut Value, policy: &CompactProjectionPolicy) {
    val.as_object_mut().into_iter().for_each(|obj| {
        obj.remove("workspaceFingerprint")
            .filter(|fp| !fp.is_null())
            .into_iter()
            .for_each(|_| {
                obj.insert("hasWorkspaceFingerprint".into(), Value::Bool(true));
            });
        policy.truncated_fields.iter().for_each(|(field, max_chars)| {
            truncate_object_field_in_place(obj, field, *max_chars);
        });
        obj.get_mut("compressed")
            .and_then(Value::as_object_mut)
            .into_iter()
            .for_each(|comp| {
                CHECKPOINT_COMPRESSED_FIELDS.iter().for_each(|field| {
                    truncate_object_field_in_place(comp, field, CHECKPOINT_COMPRESSED_FIELD_MAX);
                });
                policy
                    .capped_arrays
                    .iter()
                    .for_each(|(field, max_len, count_field)| {
                        cap_object_array_in_place(comp, field, *max_len, count_field, false);
                    });
            });
    });
}

/// Projects a compact checkpoint summary JSON object.
pub fn compact_checkpoint_json(ckpt: &Option<CheckpointData>) -> Value {
    ckpt.as_ref().map_or(Value::Null, |c| {
        json!({
            "checkpointId": c.checkpoint_id,
            "outcome": c.outcome,
            "turnCount": c.turn_count,
            "summary": truncate_field_str(&c.summary, COMPACT_CHECKPOINT_SUMMARY_MAX),
            "createdAt": c.created_at,
        })
    })
}

/// Projects a compact ticket JSON object.
pub fn compact_ticket_json(t: &TicketRecord) -> Value {
    json!({
        "ticketId": t.ticket_id,
        "title": truncate_field_str(&t.title, COMPACT_TICKET_TITLE_MAX),
        "status": t.status,
        "kind": t.kind,
        "assigneeAgentKey": t.assignee_agent_key,
        "linkedTaskId": t.linked_task_id,
        "updatedAt": t.updated_at,
    })
}

/// Projects a compact bug JSON object with bounded tail `linkedTicketIds`.
pub fn compact_bug_json(b: &BugRecord) -> Value {
    let linked_len = b.linked_ticket_ids.len();
    let mut val = json!({
        "bugId": b.bug_id,
        "title": truncate_field_str(&b.title, COMPACT_BUG_TITLE_MAX),
        "status": b.status,
        "severity": b.severity,
        "updatedAt": b.updated_at,
    });
    (linked_len > 0).then_some(()).into_iter().for_each(|_| {
        let tail = &b.linked_ticket_ids[linked_len.saturating_sub(COMPACT_BUG_LINKED_TICKET_CAP)..];
        val.as_object_mut().into_iter().for_each(|obj| {
            obj.insert("linkedTicketIds".into(), Value::from(tail));
            (linked_len > COMPACT_BUG_LINKED_TICKET_CAP)
                .then_some(())
                .into_iter()
                .for_each(|_| {
                    obj.insert("linkedTicketCount".into(), Value::from(linked_len));
                });
        });
    });
    val
}

/// Strips compact-excluded fields from a projected `swarm.read` child item.
pub fn strip_swarm_read_child_fields(obj: &mut Map<String, Value>) {
    strip_object_fields_in_place(obj, SWARM_READ_CHILD_STRIPPED_FIELDS);
}

/// Filters `swarm.read` children via the declarative `SWARM_CHILD_KEEP_TABLE`.
pub fn select_swarm_read_children<T>(
    kids: Vec<(T, TaskStatus)>,
    compact: bool,
    max_terminal: usize,
) -> Vec<(T, TaskStatus)> {
    kids.into_iter()
        .fold((Vec::new(), 0usize), |(kept, terminal_kept), (item, status)| {
            let is_terminal = status.is_terminal();
            let under_cap = terminal_kept < max_terminal;
            let keep = SWARM_CHILD_KEEP_POLICY
                .decide([compact, is_terminal, under_cap])
                .unwrap_or(false);
            let next_terminal = terminal_kept.saturating_add(usize::from(keep && is_terminal));
            let kept = mux::mux2_lazy(
                keep,
                (kept, item),
                |(mut k, it)| {
                    k.push((it, status));
                    k
                },
                |(k, _)| k,
            );
            (kept, next_terminal)
        })
        .0
}

/// Greedily packs values within `budget` characters using `BUDGET_STEP_TABLE`,
/// preserving chronological order when `keep_newest` is true.
pub fn select_char_budgeted_values(
    items: Vec<Value>,
    budget: usize,
    keep_newest: bool,
    base_chars_with_first_ceiling: Option<(usize, usize)>,
    item_size_fn: impl Fn(&Value) -> usize,
) -> Vec<Value> {
    let ordered: Vec<Value> = mux::mux2_lazy(
        keep_newest,
        items,
        |mut v| {
            v.reverse();
            v
        },
        |v| v,
    );
    let (mut kept, _, _) = ordered.into_iter().fold(
        (Vec::new(), 0usize, false),
        |(acc, used, stopped), val| {
            let item_chars = item_size_fn(&val);
            let exceeds = used.saturating_add(item_chars) > budget;
            let allow_first = base_chars_with_first_ceiling.map_or(true, |(base, ceiling)| {
                base.saturating_add(item_chars) <= ceiling
            });
            let can_take = !stopped
                && BUDGET_STEP_POLICY
                    .decide([acc.is_empty(), exceeds, allow_first])
                    .unwrap_or(false);
            let next_used = mux::mux2(can_take, used.saturating_add(item_chars), used);
            let next_stopped = stopped || !can_take;
            let acc = mux::mux2_lazy(
                can_take,
                (acc, val),
                |(mut a, v)| {
                    a.push(v);
                    a
                },
                |(a, _)| a,
            );
            (acc, next_used, next_stopped)
        },
    );
    keep_newest.then_some(()).into_iter().for_each(|_| {
        kept.reverse();
    });
    kept
}

/// Estimates pretty JSON character cost matching legacy `swarm.read`/`swarm.board` accounting.
pub fn estimate_pretty_json_item_chars(val: &Value) -> usize {
    serde_json::to_string_pretty(val)
        .map(|s| s.chars().count() + s.lines().count() * 4 + 2)
        .unwrap_or(0)
}

/// Estimates compact JSON character cost matching legacy `checkpoint.read` accounting.
pub fn estimate_compact_json_item_chars(val: &Value) -> usize {
    serde_json::to_string(val)
        .map(|s| s.chars().count())
        .unwrap_or(0)
}

/// Clips the single oversized `swarm.board` message `"text"` field so it fits within `msg_budget`.
pub fn clip_oversized_board_message_text(msg: &mut Value, item_chars: usize, msg_budget: usize) {
    (item_chars > msg_budget)
        .then_some(())
        .into_iter()
        .for_each(|_| {
            msg.as_object_mut().into_iter().for_each(|m_obj| {
                let clipped = m_obj.get("text").and_then(Value::as_str).map(|text| {
                    let excess = item_chars.saturating_sub(msg_budget);
                    let max_text = text
                        .chars()
                        .count()
                        .saturating_sub(excess.saturating_add(SWARM_BOARD_OVERFLOW_PAD_CHARS))
                        .max(SWARM_BOARD_MIN_CLIPPED_TEXT_CHARS);
                    truncate_field_str(text, max_text)
                });
                clipped.into_iter().for_each(|s| {
                    m_obj.insert("text".into(), Value::String(s));
                });
            });
        });
}
