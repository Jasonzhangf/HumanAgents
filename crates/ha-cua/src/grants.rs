//! Durable per-application grant store (`$HA_CUA_HOME/grants.json`).

use crate::types::{AppGrantState, AppIdentity, CuaError, CuaErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedGrants {
    version: u32,
    grants: BTreeMap<String, AppGrantState>,
}

pub struct AppGrantStore {
    path: PathBuf,
    grants: BTreeMap<String, AppGrantState>,
}

impl AppGrantStore {
    pub fn load(home_dir: &Path) -> Result<Self, CuaError> {
        let path = home_dir.join("grants.json");
        if !path.exists() {
            return Ok(Self {
                path,
                grants: BTreeMap::new(),
            });
        }
        let raw = fs::read_to_string(&path).map_err(|err| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to read grant store {}: {err}", path.display()),
            )
        })?;
        let parsed: PersistedGrants = serde_json::from_str(&raw).map_err(|err| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to parse grant store {}: {err}", path.display()),
            )
        })?;
        Ok(Self {
            path,
            grants: parsed.grants,
        })
    }

    pub fn get(&self, id: &AppIdentity) -> AppGrantState {
        self.grants
            .get(&id.canonical_key)
            .copied()
            .unwrap_or(AppGrantState::Unset)
    }

    pub fn set(&mut self, id: &AppIdentity, state: AppGrantState) -> Result<(), CuaError> {
        match state {
            AppGrantState::Unset => {
                self.grants.remove(&id.canonical_key);
            }
            AppGrantState::Allowed | AppGrantState::Denied => {
                self.grants.insert(id.canonical_key.clone(), state);
            }
        }
        self.save()
    }

    pub fn list(&self) -> Vec<(String, AppGrantState)> {
        self.grants
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }

    fn save(&self) -> Result<(), CuaError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                CuaError::new(
                    CuaErrorCode::InternalError,
                    format!("Failed to create grant store dir {}: {err}", parent.display()),
                )
            })?;
        }
        let payload = PersistedGrants {
            version: 1,
            grants: self.grants.clone(),
        };
        let encoded = serde_json::to_string_pretty(&payload).map_err(|err| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to encode grant store: {err}"),
            )
        })?;
        let tmp_name = format!("grants.json.tmp.{}", std::process::id());
        let tmp_path = match self.path.parent() {
            Some(parent) => parent.join(tmp_name),
            None => PathBuf::from(tmp_name),
        };
        fs::write(&tmp_path, encoded).map_err(|err| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to write temp grant store {}: {err}", tmp_path.display()),
            )
        })?;
        fs::rename(&tmp_path, &self.path).map_err(|err| {
            CuaError::new(
                CuaErrorCode::InternalError,
                format!("Failed to commit grant store {}: {err}", self.path.display()),
            )
        })?;
        Ok(())
    }
}
