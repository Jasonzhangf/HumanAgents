use crate::KernelRuntime;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

impl KernelRuntime {
    pub fn list_pending_memories(&self) -> Vec<Value> {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let entries = self.store.replay(&path);
        let mut removed = HashSet::new();
        let mut items: Vec<Value> = Vec::new();
        for e in entries {
            if matches!(e.kind.as_str(), "memory.approved" | "memory.removed") {
                if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                    removed.insert(id.to_string());
                }
            } else if e.kind == "memory.pending" {
                items.push(json!(e.data));
            }
        }
        items
            .into_iter()
            .filter(|v| {
                v.get("id")
                    .and_then(|i| i.as_str())
                    .map(|id| !removed.contains(id))
                    .unwrap_or(true)
            })
            .collect()
    }

    pub fn resolve_pending_memory(&self, id: &str, approved: bool) -> bool {
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let mut m = BTreeMap::new();
        m.insert("id".into(), Value::String(id.to_string()));
        let kind = if approved {
            "memory.approved"
        } else {
            "memory.removed"
        };
        self.store.append(&path, kind, m).is_ok()
    }

    pub fn remove_task_entry(&self, task_id: &str) -> bool {
        let mut st = self.state.write().unwrap();
        st.queue.retain(|id| id != task_id);
        st.active.remove(task_id);
        let existed = st.tasks.remove(task_id).is_some();
        let _ = std::fs::remove_dir_all(self.store.task_dir(task_id));
        existed
    }
}
