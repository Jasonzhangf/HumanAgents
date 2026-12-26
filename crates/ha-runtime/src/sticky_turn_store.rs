use ha_operators::cache_slot_op::{StickyTurnAction, StickyTurnKey, StickyTurnStateTable};
use ha_store::TypedStateTable;
use ha_types::ProviderProtocol;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) const STICKY_TURN_STATES_FILE: &str = "sticky-turn-states.json";
pub(crate) const MAX_PERSISTED_STICKY_ENTRIES: usize = 512;
pub(crate) const STICKY_PERSIST_REFRESH_INTERVAL_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedStickyTurnRecord {
    endpoint_url: String,
    protocol: ProviderProtocol,
    model: String,
    prompt_cache_key: String,
    turn_state: String,
    updated_at_ms: u64,
    ttl_ms: u64,
}

/// Persistent write-through store wrapping `StickyTurnStateTable`.
/// Keeps hot reads strictly in RAM and flushes atomically on state changes
/// or after `STICKY_PERSIST_REFRESH_INTERVAL_MS` so restarts/OTA preserve
/// upstream sticky `x-codex-turn-state` affinity without per-step disk churn.
pub(crate) struct StickyTurnStateStore {
    table: StickyTurnStateTable,
    persisted: BTreeMap<StickyTurnKey, (String, u64, u64)>,
    state_table: TypedStateTable<Vec<PersistedStickyTurnRecord>>,
}

impl StickyTurnStateStore {
    pub(crate) fn load(data_root: &Path, now_ms: u64) -> Self {
        let state_table =
            TypedStateTable::<Vec<PersistedStickyTurnRecord>>::new(data_root.join(STICKY_TURN_STATES_FILE));
        let mut table = StickyTurnStateTable::default();
        let mut persisted = BTreeMap::new();

        let loaded = match state_table.read_optional() {
            Ok(Some(records)) => records,
            Ok(None) => Vec::new(),
            Err(err) => {
                eprintln!(
                    "[ha-runtime][sticky-turn] failed to load {}: {err}",
                    state_table.path().display()
                );
                Vec::new()
            }
        };

        let mut live: Vec<PersistedStickyTurnRecord> = loaded
            .into_iter()
            .filter(|rec| {
                !rec.turn_state.trim().is_empty()
                    && now_ms.saturating_sub(rec.updated_at_ms) <= rec.ttl_ms
            })
            .collect();
        live.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        live.truncate(MAX_PERSISTED_STICKY_ENTRIES);

        for rec in live {
            let trimmed = rec.turn_state.trim().to_string();
            let key = StickyTurnKey {
                endpoint_url: rec.endpoint_url,
                protocol: rec.protocol,
                model: rec.model,
                prompt_cache_key: rec.prompt_cache_key,
            };
            // Preserve the original `updated_at_ms` so remaining TTL survives restarts accurately.
            table.put(key.clone(), trimmed.clone(), rec.ttl_ms, rec.updated_at_ms);
            persisted.insert(key, (trimmed, rec.updated_at_ms, rec.ttl_ms));
        }

        Self {
            table,
            persisted,
            state_table,
        }
    }

    pub(crate) fn get(&self, key: &StickyTurnKey, now_ms: u64) -> Option<&str> {
        self.table.get(key, now_ms)
    }

    pub(crate) fn put(
        &mut self,
        key: StickyTurnKey,
        turn_state: String,
        ttl_ms: u64,
        now_ms: u64,
    ) {
        self.table
            .put(key.clone(), turn_state.clone(), ttl_ms, now_ms);
        let trimmed = turn_state.trim();
        if trimmed.is_empty() {
            if self.persisted.remove(&key).is_some() {
                self.flush_locked(now_ms);
            }
            return;
        }
        let should_flush = match self.persisted.get(&key) {
            Some((prev_val, prev_updated_ms, prev_ttl_ms)) => {
                prev_val != trimmed
                    || *prev_ttl_ms != ttl_ms
                    || now_ms.saturating_sub(*prev_updated_ms) >= STICKY_PERSIST_REFRESH_INTERVAL_MS
            }
            None => true,
        };
        if should_flush {
            self.persisted
                .insert(key, (trimmed.to_string(), now_ms, ttl_ms));
            self.flush_locked(now_ms);
        }
    }

    pub(crate) fn invalidate(&mut self, key: &StickyTurnKey, now_ms: u64) -> Option<String> {
        let removed_ram = self.table.invalidate(key);
        let removed_disk = self.persisted.remove(key).is_some();
        if removed_disk {
            self.flush_locked(now_ms);
        }
        removed_ram
    }

    pub(crate) fn apply_action(
        &mut self,
        key: StickyTurnKey,
        action: StickyTurnAction,
        turn_state_update: Option<&str>,
        ttl_ms: u64,
        now_ms: u64,
    ) {
        match action {
            StickyTurnAction::Keep => {}
            StickyTurnAction::Invalidate => {
                drop(self.invalidate(&key, now_ms));
            }
            StickyTurnAction::Upsert => {
                if let Some(val) = turn_state_update {
                    self.put(key, val.to_string(), ttl_ms, now_ms);
                }
            }
        }
    }

    fn flush_locked(&mut self, now_ms: u64) {
        self.persisted
            .retain(|_, (_, updated_at_ms, ttl_ms)| now_ms.saturating_sub(*updated_at_ms) <= *ttl_ms);

        if self.persisted.len() > MAX_PERSISTED_STICKY_ENTRIES {
            let mut by_age: Vec<(u64, StickyTurnKey)> = self
                .persisted
                .iter()
                .map(|(key, (_, updated_at_ms, _))| (*updated_at_ms, key.clone()))
                .collect();
            by_age.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let evict_count = self.persisted.len() - MAX_PERSISTED_STICKY_ENTRIES;
            for (_, evict_key) in by_age.into_iter().take(evict_count) {
                self.persisted.remove(&evict_key);
                drop(self.table.invalidate(&evict_key));
            }
        }

        let records: Vec<PersistedStickyTurnRecord> = self
            .persisted
            .iter()
            .map(|(key, (turn_state, updated_at_ms, ttl_ms))| PersistedStickyTurnRecord {
                endpoint_url: key.endpoint_url.clone(),
                protocol: key.protocol,
                model: key.model.clone(),
                prompt_cache_key: key.prompt_cache_key.clone(),
                turn_state: turn_state.clone(),
                updated_at_ms: *updated_at_ms,
                ttl_ms: *ttl_ms,
            })
            .collect();

        if let Err(err) = self.state_table.write(&records) {
            eprintln!(
                "[ha-runtime][sticky-turn] failed to persist {}: {err}",
                self.state_table.path().display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let dir = PathBuf::from("/Volumes/extension/tmp/humanagent/tests").join(format!(
                "{tag}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            ha_store::ensure_dir_exists(&dir).expect("create temp test dir");
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            if let Err(err) = ha_store::remove_dir_all_if_exists(&self.0) {
                eprintln!("[sticky-turn-test] cleanup failed for {}: {err}", self.0.display());
            }
        }
    }

    fn key(slot: &str) -> StickyTurnKey {
        StickyTurnKey {
            endpoint_url: "http://127.0.0.1:5555/v1".into(),
            protocol: ProviderProtocol::Responses,
            model: "auto".into(),
            prompt_cache_key: slot.into(),
        }
    }

    #[test]
    fn persists_and_reloads_non_expired_entries_and_prunes_expired() {
        let tmp = TempRoot::new("sticky-reload");
        let base_ms = 1_700_000_000_000u64;
        let ttl_ms = 600_000u64;

        let mut store = StickyTurnStateStore::load(&tmp.0, base_ms);
        store.put(key("slot-valid"), "state-valid".into(), ttl_ms, base_ms);
        store.put(key("slot-expired"), "state-old".into(), 10_000, base_ms);

        // Advance past slot-expired TTL but within slot-valid TTL.
        let reload_ms = base_ms + 20_000;
        let reloaded = StickyTurnStateStore::load(&tmp.0, reload_ms);
        assert_eq!(reloaded.get(&key("slot-valid"), reload_ms), Some("state-valid"));
        assert_eq!(reloaded.get(&key("slot-expired"), reload_ms), None);
        // Verify original updated_at_ms was preserved (not reset to reload_ms).
        assert_eq!(reloaded.get(&key("slot-valid"), base_ms + ttl_ms + 1), None);
    }

    #[test]
    fn invalidate_persists_removal_and_keep_skips_disk_write() {
        let tmp = TempRoot::new("sticky-invalidate");
        let base_ms = 1_700_000_000_000u64;
        let file_path = tmp.0.join(STICKY_TURN_STATES_FILE);

        let mut store = StickyTurnStateStore::load(&tmp.0, base_ms);
        store.apply_action(
            key("slot-a"),
            StickyTurnAction::Upsert,
            Some("tok-a"),
            600_000,
            base_ms,
        );
        let before = std::fs::read_to_string(&file_path).expect("read persisted file");
        let before_mtime = std::fs::metadata(&file_path)
            .expect("stat persisted file")
            .modified()
            .expect("mtime");

        std::thread::sleep(std::time::Duration::from_millis(20));
        store.apply_action(
            key("slot-a"),
            StickyTurnAction::Keep,
            Some("tok-ignored"),
            600_000,
            base_ms + 1_000,
        );
        let after_keep = std::fs::read_to_string(&file_path).expect("read persisted file");
        let after_keep_mtime = std::fs::metadata(&file_path)
            .expect("stat persisted file")
            .modified()
            .expect("mtime");
        assert_eq!(after_keep, before);
        assert_eq!(after_keep_mtime, before_mtime);

        // Same value before refresh interval does not rewrite disk either.
        store.apply_action(
            key("slot-a"),
            StickyTurnAction::Upsert,
            Some("tok-a"),
            600_000,
            base_ms + 5_000,
        );
        assert_eq!(
            std::fs::metadata(&file_path)
                .expect("stat persisted file")
                .modified()
                .expect("mtime"),
            before_mtime
        );

        store.apply_action(
            key("slot-a"),
            StickyTurnAction::Invalidate,
            None,
            600_000,
            base_ms + 6_000,
        );
        let reloaded = StickyTurnStateStore::load(&tmp.0, base_ms + 7_000);
        assert_eq!(reloaded.get(&key("slot-a"), base_ms + 7_000), None);
    }

    #[test]
    fn caps_persisted_entries_to_max_bound() {
        let tmp = TempRoot::new("sticky-cap");
        let base_ms = 1_700_000_000_000u64;
        let total = MAX_PERSISTED_STICKY_ENTRIES + 20;

        let mut store = StickyTurnStateStore::load(&tmp.0, base_ms);
        for i in 0..total {
            store.put(
                key(&format!("slot-{i:04}")),
                format!("tok-{i:04}"),
                600_000,
                base_ms + i as u64,
            );
        }

        let reloaded = StickyTurnStateStore::load(&tmp.0, base_ms + total as u64);
        assert_eq!(reloaded.persisted.len(), MAX_PERSISTED_STICKY_ENTRIES);
        assert_eq!(reloaded.get(&key("slot-0000"), base_ms + total as u64), None);
        assert_eq!(reloaded.get(&key("slot-0019"), base_ms + total as u64), None);
        assert_eq!(
            reloaded.get(&key("slot-0020"), base_ms + total as u64),
            Some("tok-0020")
        );
        let newest_slot = format!("slot-{:04}", total - 1);
        let newest_tok = format!("tok-{:04}", total - 1);
        assert_eq!(
            reloaded.get(&key(&newest_slot), base_ms + total as u64),
            Some(newest_tok.as_str())
        );
    }
}
