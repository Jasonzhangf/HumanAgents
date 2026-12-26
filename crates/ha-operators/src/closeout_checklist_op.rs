//! Zero-I/O table-driven pre-closeout checklist policy and fault-tolerant
//! closeout metadata (`learned`, `note`, `closeoutChecklist`) extractor.
//!
//! Design invariant: checklist validation is strictly fault-tolerant.
//! Any non-empty checklist value (bool, `0`/`1`, `"yes"`/`"no"`/`"n/a"`,
//! partial object, snake_case keys, or `false` booleans) counts as provided
//! and always allows stopping. Missing checklists trigger at most ONE gentle
//! nudge per `owner_epoch`, and only on non-exempt `succeeded` terminal
//! closeouts that executed write or external side-effect tools.

use ha_types::{CloseoutChecklist, CloseoutMetadata, JournalEntry};
use pipeline_runtime::operators::lut::contains_key;
use serde_json::{Number, Value};
use std::collections::BTreeMap;

/// Journal event emitted once when the 1-shot pre-closeout reminder fires.
pub const PRE_CLOSE_PROMPTED_EVENT_KIND: &str = "turn.pre_close_prompted";

/// Exact tool names treated as write/external side-effect operations.
pub const SIDE_EFFECT_TOOLS: &[(&str, ())] = &[
    ("write_file", ()),
    ("edit_file", ()),
    ("fs.multi_edit", ()),
    ("fs.regex_replace", ()),
    ("exec_command", ()),
    ("exec.run", ()),
    ("remote.exec", ()),
    ("browser.op", ()),
    ("cua.action", ()),
    ("cua.click", ()),
    ("cua.type", ()),
    ("cua.key", ()),
    ("cua.scroll", ()),
    ("cua.drag", ()),
    ("mcp.call", ()),
    ("qqbot.send", ()),
    ("ota.release", ()),
];

/// Tool name prefixes treated as external side-effect operations.
pub const SIDE_EFFECT_TOOL_PREFIXES: &[&str] = &["cua."];

/// `exec.op` actions that are strictly read-only inspection.
pub const READONLY_EXEC_OP_ACTIONS: &[(&str, ())] = &[
    ("status", ()),
    ("logs", ()),
    ("list", ()),
];

/// Role suffixes / subagent role names exempt from pre-closeout nudges.
pub const NON_NUDGED_ROLE_KEYS: &[(&str, ())] = &[
    ("memory", ()),
    ("patrol", ()),
    ("reviewer", ()),
    ("auditor", ()),
];

/// Delivery outcomes exempt from pre-closeout nudges.
pub const NON_NUDGED_DELIVERY_OUTCOMES: &[(&str, ())] = &[
    ("handed_off", ()),
    ("investigated_only", ()),
];

const LEARNED_KEYS: &[&str] = &["learned", "lesson", "lessons"];
const NOTE_KEYS: &[&str] = &["note", "notes", "cleanupNote"];
const CHECKLIST_KEYS: &[&str] = &["closeoutChecklist", "closeout_checklist", "checklist"];

const FALSE_BOOL_TOKENS: &[(&str, ())] = &[
    ("false", ()),
    ("0", ()),
    ("no", ()),
    ("n", ()),
    ("off", ()),
];

pub const PRE_CLOSE_NUDGE_MESSAGE: &str = "Quick closeout check before finishing this succeeded turn (you ran write/exec/external tools): 1) goalsDone — are all requested goals complete? 2) verified — were changes/outputs verified (or true if N/A)? 3) resourcesCleaned — were temp files, background processes, worktrees, or ad-hoc resources created in this turn cleaned up (or true if none)? If anything remains, finish or clean it now; otherwise re-call `turn.end` / `task.close` with `closeoutChecklist: {\"goalsDone\": true, \"verified\": true, \"resourcesCleaned\": true}` (optional `learned` and `note` are also persisted to the checkpoint).";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreCloseChecklistGateInput {
    pub is_synthetic_delegated_close: bool,
    pub is_terminal_closeout: bool,
    pub outcome_is_succeeded: bool,
    pub role_exempt: bool,
    pub delivery_outcome_exempt: bool,
    pub had_side_effect_tools: bool,
    pub checklist_provided: bool,
    pub already_prompted_this_epoch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreCloseChecklistDecision {
    Allow,
    NudgeOnce { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateAction {
    Allow,
    NudgeOnce,
}

struct PreCloseGateRow {
    #[allow(dead_code)]
    id: &'static str,
    matches: fn(&PreCloseChecklistGateInput) -> bool,
    action: GateAction,
}

// @table:decisions id=closeout_checklist_op.pre_close_gate object=PreCloseChecklistGate hit=ordered
const PRE_CLOSE_CHECKLIST_GATE_TABLE: &[PreCloseGateRow] = &[
    PreCloseGateRow {
        id: "allow_synthetic_delegated_close",
        matches: |i| i.is_synthetic_delegated_close,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_non_terminal_or_non_succeeded",
        matches: |i| !i.is_terminal_closeout || !i.outcome_is_succeeded,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_exempt_role_or_delivery",
        matches: |i| i.role_exempt || i.delivery_outcome_exempt,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_no_side_effect_tools",
        matches: |i| !i.had_side_effect_tools,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_checklist_provided",
        matches: |i| i.checklist_provided,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_already_prompted_this_epoch",
        matches: |i| i.already_prompted_this_epoch,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "nudge_once_default",
        matches: |_| true,
        action: GateAction::NudgeOnce,
    },
];

/// Evaluates whether the current closeout call should proceed immediately or emit
/// a single gentle reminder to confirm `closeoutChecklist`.
pub fn evaluate_pre_close_checklist_gate(
    input: &PreCloseChecklistGateInput,
) -> PreCloseChecklistDecision {
    let rows: Vec<&PreCloseGateRow> = PRE_CLOSE_CHECKLIST_GATE_TABLE.iter().collect();
    let action = appsdk_table_engine::decide(
        &rows,
        appsdk_table_engine::Mode::Ordered,
        |row| (row.matches)(input),
        |row| Ok(row.action),
    )
    .ok()
    .and_then(|mut hits| hits.drain(..).next())
    .unwrap_or(GateAction::Allow);

    match action {
        GateAction::Allow => PreCloseChecklistDecision::Allow,
        GateAction::NudgeOnce => PreCloseChecklistDecision::NudgeOnce {
            message: PRE_CLOSE_NUDGE_MESSAGE.to_string(),
        },
    }
}

/// Returns true if a role key (e.g. `agent_key` suffix or `SubagentRole` name) is exempt.
pub fn is_role_exempt(role_key: &str) -> bool {
    let normalized = role_key.trim().to_ascii_lowercase();
    contains_key(NON_NUDGED_ROLE_KEYS, &normalized.as_str()).unwrap_or(false)
}

/// Returns true if a delivery outcome string is exempt from pre-closeout nudges.
pub fn is_delivery_outcome_exempt(outcome: Option<&str>) -> bool {
    match outcome {
        Some(raw) => {
            let normalized = raw.trim().to_ascii_lowercase();
            contains_key(NON_NUDGED_DELIVERY_OUTCOMES, &normalized.as_str()).unwrap_or(false)
        }
        None => false,
    }
}

fn first_present<'a>(map: &'a BTreeMap<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|k| map.get(*k).filter(|v| !v.is_null()))
}

fn extract_tolerant_text(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Array(arr) => {
            let parts: Vec<String> = arr
                .iter()
                .filter_map(|item| match item {
                    Value::String(s) => {
                        let t = s.trim();
                        if t.is_empty() { None } else { Some(t.to_string()) }
                    }
                    Value::Null => None,
                    other => serde_json::to_string(other).ok(),
                })
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("; "))
            }
        }
        other => serde_json::to_string(other)
            .ok()
            .filter(|s| !s.trim().is_empty()),
    }
}

fn parse_tolerant_bool_str(raw: &str) -> bool {
    let normalized = raw.trim().to_ascii_lowercase();
    !contains_key(FALSE_BOOL_TOKENS, &normalized.as_str()).unwrap_or(false)
}

fn parse_tolerant_bool_num(n: &Number) -> bool {
    n.as_i64()
        .map(|v| v != 0)
        .or_else(|| n.as_f64().map(|v| v != 0.0))
        .unwrap_or(true)
}

fn parse_tolerant_bool_value(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => parse_tolerant_bool_num(n),
        Value::String(s) => parse_tolerant_bool_str(s),
        _ => true,
    }
}

/// Fault-tolerantly parses `closeoutChecklist` from any JSON value.
/// Returns `None` only when missing, `null`, empty string, empty array, or empty object.
pub fn parse_closeout_checklist_tolerant(val: &Value) -> Option<CloseoutChecklist> {
    match val {
        Value::Null => None,
        Value::Bool(b) => Some(CloseoutChecklist {
            goals_done: *b,
            verified: *b,
            resources_cleaned: *b,
        }),
        Value::Number(n) => {
            let b = parse_tolerant_bool_num(n);
            Some(CloseoutChecklist {
                goals_done: b,
                verified: b,
                resources_cleaned: b,
            })
        }
        Value::String(s) => {
            if s.trim().is_empty() {
                None
            } else {
                let b = parse_tolerant_bool_str(s);
                Some(CloseoutChecklist {
                    goals_done: b,
                    verified: b,
                    resources_cleaned: b,
                })
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                None
            } else {
                Some(CloseoutChecklist {
                    goals_done: true,
                    verified: true,
                    resources_cleaned: true,
                })
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                None
            } else {
                let goals_done = map
                    .get("goalsDone")
                    .or_else(|| map.get("goals_done"))
                    .map(parse_tolerant_bool_value)
                    .unwrap_or(true);
                let verified = map
                    .get("verified")
                    .map(parse_tolerant_bool_value)
                    .unwrap_or(true);
                let resources_cleaned = map
                    .get("resourcesCleaned")
                    .or_else(|| map.get("resources_cleaned"))
                    .map(parse_tolerant_bool_value)
                    .unwrap_or(true);
                Some(CloseoutChecklist {
                    goals_done,
                    verified,
                    resources_cleaned,
                })
            }
        }
    }
}

/// Fault-tolerantly extracts `learned`, `note`, and `closeoutChecklist` from tool arguments.
/// Never fails or returns an error.
pub fn extract_closeout_metadata(args: &BTreeMap<String, Value>) -> CloseoutMetadata {
    let learned = first_present(args, LEARNED_KEYS).and_then(extract_tolerant_text);
    let note = first_present(args, NOTE_KEYS).and_then(extract_tolerant_text);
    let closeout_checklist =
        first_present(args, CHECKLIST_KEYS).and_then(parse_closeout_checklist_tolerant);
    CloseoutMetadata {
        learned,
        note,
        closeout_checklist,
    }
}

fn is_side_effect_tool_call(name: &str, arguments: Option<&Value>) -> bool {
    if contains_key(SIDE_EFFECT_TOOLS, &name).unwrap_or(false) {
        return true;
    }
    if SIDE_EFFECT_TOOL_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return true;
    }
    if name == "exec.op" {
        let action = arguments
            .and_then(|v| v.get("action"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        return match action.as_deref() {
            Some(act) => !contains_key(READONLY_EXEC_OP_ACTIONS, &act).unwrap_or(false),
            None => true,
        };
    }
    false
}

/// Scans journal entries back to the most recent `"checkpoint"` entry to detect whether
/// this turn executed any write or external side-effect tool.
pub fn has_side_effect_tool_since_last_checkpoint(
    entries: &[JournalEntry],
    turn_file_changes_nonempty: bool,
) -> bool {
    if turn_file_changes_nonempty {
        return true;
    }
    entries
        .iter()
        .rev()
        .take_while(|e| e.kind != "checkpoint")
        .filter(|e| e.kind == "tool.call")
        .any(|e| {
            let Some(name) = e.data.get("name").and_then(Value::as_str) else {
                return false;
            };
            is_side_effect_tool_call(name, e.data.get("arguments"))
        })
}

/// True if the task journal already recorded a pre-closeout reminder for `owner_epoch`.
pub fn already_prompted_for_epoch(entries: &[JournalEntry], owner_epoch: u64) -> bool {
    entries.iter().any(|e| {
        e.kind == PRE_CLOSE_PROMPTED_EVENT_KIND
            && e.data.get("ownerEpoch").and_then(Value::as_u64) == Some(owner_epoch)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool_call_entry(seq: u64, name: &str, arguments: Value) -> JournalEntry {
        JournalEntry {
            seq,
            ts: "2026-12-26T00:00:00Z".into(),
            kind: "tool.call".into(),
            data: BTreeMap::from([
                ("name".into(), Value::String(name.into())),
                ("arguments".into(), arguments),
            ]),
        }
    }

    fn base_gate_input() -> PreCloseChecklistGateInput {
        PreCloseChecklistGateInput {
            is_synthetic_delegated_close: false,
            is_terminal_closeout: true,
            outcome_is_succeeded: true,
            role_exempt: false,
            delivery_outcome_exempt: false,
            had_side_effect_tools: true,
            checklist_provided: false,
            already_prompted_this_epoch: false,
        }
    }

    #[test]
    fn parses_closeout_checklist_tolerantly() {
        assert_eq!(parse_closeout_checklist_tolerant(&Value::Null), None);
        assert_eq!(parse_closeout_checklist_tolerant(&json!("")), None);
        assert_eq!(parse_closeout_checklist_tolerant(&json!({})), None);
        assert_eq!(parse_closeout_checklist_tolerant(&json!([])), None);

        assert_eq!(
            parse_closeout_checklist_tolerant(&json!({
                "goalsDone": true,
                "verified": true,
                "resourcesCleaned": false
            })),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: false,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!({
                "goals_done": 1,
                "verified": 0,
                "resources_cleaned": "yes"
            })),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: false,
                resources_cleaned: true,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!({
                "verified": "n/a"
            })),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!(true)),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!("no")),
            Some(CloseoutChecklist {
                goals_done: false,
                verified: false,
                resources_cleaned: false,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!(1)),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
    }

    #[test]
    fn extracts_learned_note_and_aliases_tolerantly() {
        let mut args = BTreeMap::new();
        args.insert("learned".into(), json!(["use origin/main", "  ", "avoid /tmp"]));
        args.insert("cleanupNote".into(), json!("  temp worktree removed  "));
        args.insert("closeout_checklist".into(), json!({ "goalsDone": "yes" }));
        let meta = extract_closeout_metadata(&args);
        assert_eq!(meta.learned.as_deref(), Some("use origin/main; avoid /tmp"));
        assert_eq!(meta.note.as_deref(), Some("temp worktree removed"));
        assert_eq!(
            meta.closeout_checklist,
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
    }

    #[test]
    fn gate_matrix_enforces_single_nudge_only_for_eligible_side_effect_closeout() {
        assert!(matches!(
            evaluate_pre_close_checklist_gate(&base_gate_input()),
            PreCloseChecklistDecision::NudgeOnce { .. }
        ));

        let mut i = base_gate_input();
        i.checklist_provided = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.already_prompted_this_epoch = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.had_side_effect_tools = false;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.is_synthetic_delegated_close = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.is_terminal_closeout = false;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.outcome_is_succeeded = false;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.role_exempt = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.delivery_outcome_exempt = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);
    }

    #[test]
    fn detects_side_effect_tools_and_exec_op_actions_since_last_checkpoint() {
        let readonly_entries = vec![
            tool_call_entry(1, "write_file", json!({ "path": "a.rs" })),
            JournalEntry {
                seq: 2,
                ts: "2026-12-26T00:00:01Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::new(),
            },
            tool_call_entry(3, "read_file", json!({ "path": "a.rs" })),
            tool_call_entry(4, "exec.op", json!({ "action": "status" })),
        ];
        assert!(!has_side_effect_tool_since_last_checkpoint(&readonly_entries, false));
        assert!(has_side_effect_tool_since_last_checkpoint(&readonly_entries, true));

        let mut write_entries = readonly_entries;
        write_entries.push(tool_call_entry(5, "exec.op", json!({ "action": "run", "command": "ls" })));
        assert!(has_side_effect_tool_since_last_checkpoint(&write_entries, false));

        let cua_entries = vec![tool_call_entry(1, "cua.hotkey", json!({}))];
        assert!(has_side_effect_tool_since_last_checkpoint(&cua_entries, false));
    }

    #[test]
    fn checks_prompted_epoch_marker() {
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-26T00:00:00Z".into(),
            kind: PRE_CLOSE_PROMPTED_EVENT_KIND.into(),
            data: BTreeMap::from([("ownerEpoch".into(), json!(7))]),
        }];
        assert!(already_prompted_for_epoch(&entries, 7));
        assert!(!already_prompted_for_epoch(&entries, 8));
    }
}
