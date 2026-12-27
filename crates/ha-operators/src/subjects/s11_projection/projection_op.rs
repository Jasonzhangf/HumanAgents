use ha_types::{
    display_name_for_agent_key, CheckpointData, ConsoleAgentRole, JournalEntry, TaskSnapshot,
};
use serde_json::{json, Value};

pub fn truncate_chars_with_suffix(s: &str, max_chars: usize, suffix: &str) -> String {
    match s.char_indices().nth(max_chars) {
        None => s.to_string(),
        Some((byte_idx, _)) => {
            let mut out = String::with_capacity(byte_idx + suffix.len());
            out.push_str(&s[..byte_idx]);
            out.push_str(suffix);
            out
        }
    }
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    truncate_chars_with_suffix(s, max_chars, "…(truncated)")
}

pub fn compact_checkpoint(mut ckpt: CheckpointData) -> CheckpointData {
    ckpt.title = truncate_chars(&ckpt.title, 50);
    ckpt.summary = truncate_chars(&ckpt.summary, 300);
    ckpt.detail.clear();
    ckpt.detail.shrink_to_fit();
    ckpt.lookup_history.clear();
    ckpt.lookup_history.shrink_to_fit();
    ckpt.recovery_state = None;
    if let Some(ref mut comp) = ckpt.compressed {
        comp.summary = truncate_chars(&comp.summary, 300);
        comp.purpose = None;
        comp.process = None;
        comp.result = comp.result.as_deref().map(|r| truncate_chars(r, 400));
        comp.key_facts.clear();
        comp.key_facts.shrink_to_fit();
        comp.artifacts.clear();
        comp.artifacts.shrink_to_fit();
        comp.file_changes.truncate(32);
        for fc in &mut comp.file_changes {
            fc.diff = None;
        }
        comp.file_changes.shrink_to_fit();
    }
    ckpt
}

pub fn compact_snapshot_for_list(snap: &mut TaskSnapshot) {
    snap.directive = truncate_chars(&snap.directive, 240);
    snap.output = truncate_chars(&snap.output, 300);
    if let Some(ref note) = snap.progress_note {
        snap.progress_note = Some(truncate_chars(note, 200));
    }
    snap.images.clear();
    if snap.plan_steps.len() > 8 {
        snap.plan_steps.truncate(8);
    }
    for step in &mut snap.plan_steps {
        step.title = truncate_chars(&step.title, 120);
        step.previous_title = None;
    }
    let latest_ckpt = snap
        .checkpoint
        .take()
        .or_else(|| snap.checkpoints.pop())
        .map(compact_checkpoint);
    snap.checkpoint = latest_ckpt;
    snap.checkpoints.clear();
}

pub fn enrich_task_projection_json(mut v: Value, snap: &TaskSnapshot) -> Value {
    let is_live = snap.status.is_live();
    let is_terminal = snap.status.is_terminal();
    let owner_key = snap
        .current_owner
        .as_deref()
        .or(snap.agent_key.as_deref())
        .unwrap_or("");
    let owner_role = ConsoleAgentRole::from_agent_key(owner_key);
    let owner_display_name = display_name_for_agent_key(owner_key);
    if let Some(obj) = v.as_object_mut() {
        obj.insert("isLive".into(), Value::Bool(is_live));
        obj.insert("isTerminal".into(), Value::Bool(is_terminal));
        obj.insert("ownerRole".into(), json!(owner_role));
        obj.insert("ownerDisplayName".into(), Value::String(owner_display_name));
        obj.entry("boardLane".to_string())
            .or_insert_with(|| json!(crate::fsm::classify_board_lane(snap)));
    }
    v
}

pub fn truncate_json_strings(val: &Value, max_chars: usize) -> Value {
    match val {
        Value::String(s) => Value::String(truncate_chars(s, max_chars)),
        Value::Array(arr) => {
            let take_n = arr.len().min(8);
            let skip = arr.len().saturating_sub(take_n);
            Value::Array(
                arr.iter()
                    .skip(skip)
                    .map(|v| truncate_json_strings(v, max_chars))
                    .collect(),
            )
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if k == "layers" && v.is_array() {
                    let arr = v.as_array().unwrap();
                    let compact: Vec<Value> = arr
                        .iter()
                        .take(5)
                        .map(|item| truncate_json_strings(item, 300))
                        .collect();
                    out.insert(k.clone(), Value::Array(compact));
                } else {
                    out.insert(k.clone(), truncate_json_strings(v, max_chars));
                }
            }
            Value::Object(out)
        }
        _ => val.clone(),
    }
}

pub fn compact_debug_request(entry: &JournalEntry, is_active: bool) -> Value {
    if !is_active {
        let d = &entry.data;
        return json!({
            "seq": entry.seq,
            "ts": entry.ts,
            "kind": entry.kind,
            "data": {
                "requestId": d.get("requestId"),
                "taskId": d.get("taskId"),
                "agentKey": d.get("agentKey"),
                "phase": d.get("phase"),
                "model": d.get("model"),
                "userPreview": d.get("userPreview").and_then(|v| v.as_str()).map(|s| truncate_chars(s, 80)),
                "response": {
                    "usage": d.get("response").and_then(|r| r.get("usage")),
                    "cacheHitRate": d.get("response").and_then(|r| r.get("cacheHitRate")),
                }
            }
        });
    }
    truncate_json_strings(&json!(entry), 500)
}
