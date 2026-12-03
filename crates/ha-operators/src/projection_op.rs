use ha_types::{
    display_name_for_agent_key, CheckpointData, ConsoleAgentRole, JournalEntry, TaskSnapshot,
};
use serde_json::{json, Value};

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("…(truncated)");
    out
}

pub fn compact_checkpoint(mut ckpt: CheckpointData) -> CheckpointData {
    ckpt.title = truncate_chars(&ckpt.title, 50);
    ckpt.summary = truncate_chars(&ckpt.summary, 600);
    ckpt.detail = truncate_chars(&ckpt.detail, 1_500);
    ckpt.recovery_state = None;
    if let Some(ref mut comp) = ckpt.compressed {
        comp.summary = truncate_chars(&comp.summary, 600);
        comp.purpose = comp.purpose.as_deref().map(|p| truncate_chars(p, 300));
        comp.process = comp.process.as_deref().map(|p| truncate_chars(p, 600));
        comp.result = comp.result.as_deref().map(|r| truncate_chars(r, 1_200));
        comp.key_facts.truncate(6);
        for f in &mut comp.key_facts {
            *f = truncate_chars(f, 160);
        }
        comp.artifacts.truncate(6);
        comp.file_changes.truncate(12);
        for fc in &mut comp.file_changes {
            fc.diff = fc.diff.as_deref().map(|d| truncate_chars(d, 800));
        }
    }
    ckpt
}

pub fn compact_snapshot_for_list(snap: &mut TaskSnapshot) {
    snap.directive = truncate_chars(&snap.directive, 600);
    snap.output = truncate_chars(&snap.output, 1_200);
    snap.images.clear();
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
