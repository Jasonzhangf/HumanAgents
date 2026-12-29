//! Daemon-side persistent UI navigation and layout state (`<data_root>/ui-state.json`).
//!
//! Shared across Web, macOS Desktop, iOS, Android, and HarmonyOS shells so closing and
//! reopening any client restores the exact active project, session, agent mode, and folds
//! without relying on browser `localStorage`.

use crate::workspace::write_file_atomic;
use crate::KernelRuntime;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const UI_STATE_FILENAME: &str = "ui-state.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistedUiState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_agent_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub active_session_by_agent: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_center_tab: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tech_master_mode_agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expanded_history_projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expanded_folds: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collapsed_folds: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_sidebar_collapsed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Partial update patch sent by clients on `op=save_ui_state`.
/// Omitted fields remain untouched; present fields replace their stored value.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistedUiStatePatch {
    pub active_project_id: Option<String>,
    pub active_agent_key: Option<String>,
    pub active_session_id: Option<String>,
    pub active_session_by_agent: Option<BTreeMap<String, String>>,
    pub active_center_tab: Option<String>,
    pub tech_master_mode_agents: Option<Vec<String>>,
    pub expanded_history_projects: Option<Vec<String>>,
    pub expanded_folds: Option<Vec<String>>,
    pub collapsed_folds: Option<Vec<String>>,
    pub left_sidebar_collapsed: Option<bool>,
}

fn is_transient_fold_key(key: &str) -> bool {
    key == "composer_more" || key.starts_with("proj_menu:")
}

fn normalize_sorted_dedup(values: Vec<String>, drop_transient_folds: bool) -> Vec<String> {
    let mut out: Vec<String> = values
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && (!drop_transient_folds || !is_transient_fold_key(s)))
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn ui_state_path(data_root: &Path) -> PathBuf {
    data_root.join(UI_STATE_FILENAME)
}

pub fn load_ui_state(data_root: &Path) -> PersistedUiState {
    let path = ui_state_path(data_root);
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => return PersistedUiState::default(),
    };
    serde_json::from_str::<PersistedUiState>(&raw).unwrap_or_default()
}

pub fn apply_ui_state_patch(state: &mut PersistedUiState, patch: PersistedUiStatePatch) {
    if let Some(pid) = patch.active_project_id {
        let trimmed = pid.trim();
        state.active_project_id = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(ak) = patch.active_agent_key {
        let trimmed = ak.trim();
        state.active_agent_key = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(sid) = patch.active_session_id {
        let trimmed = sid.trim();
        state.active_session_id = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(map) = patch.active_session_by_agent {
        state.active_session_by_agent = map
            .into_iter()
            .filter_map(|(k, v)| {
                let ck = k.trim().to_string();
                let cv = v.trim().to_string();
                (!ck.is_empty() && !cv.is_empty()).then_some((ck, cv))
            })
            .collect();
    }
    if let Some(tab) = patch.active_center_tab {
        let trimmed = tab.trim();
        state.active_center_tab = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(agents) = patch.tech_master_mode_agents {
        state.tech_master_mode_agents = normalize_sorted_dedup(agents, false);
    }
    if let Some(hist) = patch.expanded_history_projects {
        state.expanded_history_projects = normalize_sorted_dedup(hist, false);
    }
    if let Some(expanded) = patch.expanded_folds {
        state.expanded_folds = normalize_sorted_dedup(expanded, true);
    }
    if let Some(collapsed) = patch.collapsed_folds {
        state.collapsed_folds = normalize_sorted_dedup(collapsed, true);
    }
    if let Some(collapsed) = patch.left_sidebar_collapsed {
        state.left_sidebar_collapsed = Some(collapsed);
    }
    state.updated_at = Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
}

pub fn save_ui_state_atomic(data_root: &Path, state: &PersistedUiState) -> Result<(), String> {
    let encoded = serde_json::to_string_pretty(state)
        .map_err(|e| format!("serialize ui-state failed: {e}"))?;
    write_file_atomic(&ui_state_path(data_root), &encoded)
        .map_err(|e| format!("write ui-state failed: {e}"))
}

impl KernelRuntime {
    pub fn get_ui_state(&self) -> PersistedUiState {
        self.ui_state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn save_ui_state(&self, patch: PersistedUiStatePatch) -> Result<PersistedUiState, String> {
        let next = {
            let mut guard = self.ui_state.write().unwrap_or_else(|e| e.into_inner());
            let mut candidate = guard.clone();
            apply_ui_state_patch(&mut candidate, patch);
            save_ui_state_atomic(&self.config.data_root, &candidate)?;
            *guard = candidate.clone();
            candidate
        };
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_state_partial_merge_filters_transient_folds_and_roundtrips() {
        let base = if std::path::Path::new("/Volumes/extension/tmp/humanagent").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let tmp = base.join(format!("ui-state-unit-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let mut st = PersistedUiState::default();
        apply_ui_state_patch(
            &mut st,
            PersistedUiStatePatch {
                active_project_id: Some("proj-4c3a9f85".into()),
                active_agent_key: Some("proj-4c3a9f85:explicit".into()),
                active_session_id: Some("main".into()),
                active_session_by_agent: Some(BTreeMap::from([
                    ("proj-4c3a9f85:explicit".into(), "sess-2".into()),
                ])),
                tech_master_mode_agents: Some(vec![
                    "proj-4c3a9f85:explicit".into(),
                    "proj-4c3a9f85:explicit".into(),
                ]),
                expanded_folds: Some(vec![
                    "space_proj:proj-4c3a9f85".into(),
                    "proj_menu:proj-4c3a9f85".into(),
                    "composer_more".into(),
                ]),
                collapsed_folds: Some(vec!["live_plan:task-1".into()]),
                left_sidebar_collapsed: Some(true),
                ..Default::default()
            },
        );
        save_ui_state_atomic(&tmp, &st).unwrap();

        let mut loaded = load_ui_state(&tmp);
        assert_eq!(loaded.active_project_id.as_deref(), Some("proj-4c3a9f85"));
        assert_eq!(loaded.active_agent_key.as_deref(), Some("proj-4c3a9f85:explicit"));
        assert_eq!(loaded.tech_master_mode_agents, vec!["proj-4c3a9f85:explicit"]);
        assert_eq!(loaded.expanded_folds, vec!["space_proj:proj-4c3a9f85"]);
        assert_eq!(loaded.collapsed_folds, vec!["live_plan:task-1"]);
        assert_eq!(loaded.left_sidebar_collapsed, Some(true));

        // Partial patch only replaces supplied fields.
        apply_ui_state_patch(
            &mut loaded,
            PersistedUiStatePatch {
                active_center_tab: Some("board".into()),
                tech_master_mode_agents: Some(vec![]),
                ..Default::default()
            },
        );
        save_ui_state_atomic(&tmp, &loaded).unwrap();

        let reloaded = load_ui_state(&tmp);
        assert_eq!(reloaded.active_project_id.as_deref(), Some("proj-4c3a9f85"));
        assert_eq!(reloaded.active_center_tab.as_deref(), Some("board"));
        assert!(reloaded.tech_master_mode_agents.is_empty());
        assert_eq!(reloaded.left_sidebar_collapsed, Some(true));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
