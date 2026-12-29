use crate::KernelRuntime;
use crate::runtime_helpers::is_valid_date_slug;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Single unique owner for HumanAgent's unified runtime storage layout under `data_root`
/// (`~/.humanagent`), grouping memory, sessions, management truth, skills, and daily backups.
pub struct StorageLayout<'a> {
    root: &'a Path,
}

impl<'a> StorageLayout<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root }
    }

    pub fn memory_dir(&self) -> PathBuf {
        self.root.join("memory")
    }

    pub fn ontology_dir(&self) -> PathBuf {
        self.root.join("ontology")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    pub fn tech_master_evolution_dir(&self) -> PathBuf {
        self.root.join("evolution").join("tech_master")
    }

    pub fn hot_overrides_dir(&self) -> PathBuf {
        self.root.join("overrides")
    }

    pub fn chat_dir(&self) -> PathBuf {
        self.root.join("chat")
    }

    pub fn agents_dir(&self) -> PathBuf {
        self.root.join("agents")
    }

    pub fn daily_backups_root(&self) -> PathBuf {
        self.root.join("backups").join("daily")
    }

    pub fn daily_backup_dir(&self, date: &str) -> PathBuf {
        self.daily_backups_root().join(date)
    }

    pub fn management_files(&self) -> [&'static str; 13] {
        [
            "workspaces.json",
            "tickets.jsonl",
            "bugs.jsonl",
            "patrol-subscriptions.json",
            "patrol-jobs.json",
            "pending-timers.json",
            "mcp-event-subscriptions.json",
            "cluster-state.json",
            "connection-routes.json",
            "inference-pause.json",
            "config.toml",
            "runtime-settings.json",
            "AGENTS.md",
        ]
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<usize, String> {
    ha_types::atomic_fs::copy_dir_recursive(src, dst, true, false)
        .map_err(|e| format!("failed to copy dir {} -> {}: {e}", src.display(), dst.display()))
}

impl KernelRuntime {
    pub fn storage_layout(&self) -> StorageLayout<'_> {
        StorageLayout::new(&self.config.data_root)
    }

    /// Ensure the three parallel top-level directories (`memory/`, `ontology/`, `sessions/`) exist.
    pub fn ensure_storage_layout_dirs(&self) {
        let layout = self.storage_layout();
        if let Err(err) = ha_types::atomic_fs::ensure_dir(layout.memory_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all memory failed: {err}");
            }
        }
        if let Err(err) = ha_types::atomic_fs::ensure_dir(layout.ontology_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all ontology failed: {err}");
            }
        }
        if let Err(err) = ha_types::atomic_fs::ensure_dir(layout.sessions_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all sessions failed: {err}");
            }
        }
        if let Err(err) = self.ensure_user_habits_md_exists() {
            eprintln!("[ha-runtime][storage] ensure USER.md failed: {err}");
        }
        if let Err(err) = self.ensure_core_memory_md_exists() {
            eprintln!("[ha-runtime][storage] ensure memory.md failed: {err}");
        }
    }

    /// Ensure the three parallel top-level directories (`memory/`, `ontology/`, `sessions/`)
    /// and today's daily backup snapshot (`backups/daily/YYYY-MM-DD/`) exist under `data_root`
    /// when the active [`PowerTierProfile`] retains daily backups (`daily_backup_retention_days > 0`).
    pub fn ensure_today_daily_backup(&self) {
        self.ensure_storage_layout_dirs();
        if self.power_tier_profile().daily_backup_retention_days == 0 {
            return;
        }
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let today_dir = self.storage_layout().daily_backup_dir(&today);
        if !today_dir.join("manifest.json").exists() {
            if let Err(err) = self.run_daily_backup_for_date(&today) {
                eprintln!("[ha-runtime][storage] run_daily_backup_for_date failed: {err}");
            }
        }
    }

    /// Create or refresh today's unified daily backup snapshot (memory, skills, sessions, management).
    pub fn run_daily_backup(&self) -> Result<Value, String> {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        self.run_daily_backup_for_date(&today)
    }

    pub fn run_daily_backup_for_date(&self, date: &str) -> Result<Value, String> {
        if !is_valid_date_slug(date) {
            return Err(format!("invalid backup date format (expected YYYY-MM-DD): {date}"));
        }
        let layout = self.storage_layout();
        if let Err(err) = ha_types::atomic_fs::ensure_dir(layout.memory_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all memory failed: {err}");
            }
        }
        if let Err(err) = ha_types::atomic_fs::ensure_dir(layout.ontology_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all ontology failed: {err}");
            }
        }
        if let Err(err) = ha_types::atomic_fs::ensure_dir(layout.sessions_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all sessions failed: {err}");
            }
        }
        let target_dir = layout.daily_backup_dir(date);
        ha_types::atomic_fs::ensure_dir(&target_dir)
            .map_err(|e| format!("failed to create backup dir {}: {e}", target_dir.display()))?;

        let memory_files = copy_dir_recursive(&layout.memory_dir(), &target_dir.join("memory"))?;
        let ontology_files =
            copy_dir_recursive(&layout.ontology_dir(), &target_dir.join("ontology"))?;
        let skill_files = copy_dir_recursive(&layout.skills_dir(), &target_dir.join("skills"))?;
        let chat_files =
            copy_dir_recursive(&layout.chat_dir(), &target_dir.join("sessions").join("chat"))?;
        let agent_files = copy_dir_recursive(
            &layout.agents_dir(),
            &target_dir.join("sessions").join("agents"),
        )?;
        let tm_evo_files = copy_dir_recursive(
            &layout.tech_master_evolution_dir(),
            &target_dir.join("evolution").join("tech_master"),
        )?;

        let mgmt_dst = target_dir.join("management");
        ha_types::atomic_fs::ensure_dir(&mgmt_dst)
            .map_err(|e| format!("failed to create management backup dir: {e}"))?;
        let mut mgmt_files = 0usize;
        for name in layout.management_files() {
            let src = self.config.data_root.join(name);
            if src.is_file() {
                ha_types::atomic_fs::copy_file(&src, mgmt_dst.join(name))
                    .map_err(|e| format!("failed to backup management file {name}: {e}"))?;
                mgmt_files += 1;
            }
        }

        let manifest = json!({
            "date": date,
            "createdAt": chrono::Utc::now().to_rfc3339(),
            "backupDir": target_dir.display().to_string(),
            "layout": {
                "memory": "memory/",
                "ontology": "ontology/",
                "sessions": "sessions/",
                "skills": "skills/",
                "evolution/tech_master": "evolution/tech_master/",
                "management": "management/"
            },
            "counts": {
                "memory": memory_files,
                "ontology": ontology_files,
                "skills": skill_files,
                "chat": chat_files,
                "agents": agent_files,
                "techMasterEvolution": tm_evo_files,
                "management": mgmt_files,
                "total": memory_files + ontology_files + skill_files + chat_files + agent_files + tm_evo_files + mgmt_files
            }
        });
        let manifest_str = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("failed to serialize backup manifest: {e}"))?;
        ha_types::atomic_write_str(&target_dir.join("manifest.json"), &manifest_str)
            .map_err(|e| format!("failed to write backup manifest: {e}"))?;

        let retention = self
            .power_tier_profile()
            .daily_backup_retention_days
            .min(self.bedrock_tunables().storage_and_boot.daily_backup_retention_days);
        self.prune_old_daily_backups(retention);
        Ok(manifest)
    }

    fn prune_old_daily_backups(&self, keep: usize) {
        let root = self.storage_layout().daily_backups_root();
        let Ok(entries) = fs::read_dir(&root) else {
            return;
        };
        let mut dates: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                if !e.path().is_dir() {
                    return None;
                }
                let name = e.file_name().to_string_lossy().to_string();
                if is_valid_date_slug(&name) {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        dates.sort();
        if dates.len() <= keep {
            return;
        }
        let remove_count = dates.len() - keep;
        for old_date in dates.into_iter().take(remove_count) {
            if let Err(err) = ha_types::atomic_fs::remove_dir_all_if_exists(root.join(old_date)) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][storage] remove_dir_all failed: {err}");
                }
            }
        }
    }

    /// Builds the merged candidate storage nodes from self, peers, and manually registered nodes.
    pub fn storage_candidate_nodes(&self) -> Vec<ha_operators::storage_pool_op::StorageCandidateNode> {
        use ha_operators::node_registry_op::*;
        use ha_operators::storage_pool_op::StorageCandidateNode;
        let cluster = self.cluster_status();
        let mut out = Vec::new();
        let nicknames = self.load_node_nicknames();

        // Self node
        let self_manifest = self.local_capability_manifest();
        let self_merged = merge_node_detected_and_override(
            &cluster.local_node_id,
            &DetectedNodeFacts {
                display_name: nicknames
                    .get(&cluster.local_node_id)
                    .cloned()
                    .unwrap_or_else(|| cluster.local_node_id.clone()),
                os_hint: std::env::consts::OS.to_string(),
                online: true,
                has_human_agent: true,
                has_dev_workspace: self_manifest.services.contains(&NodeServiceKind::DevWorkspace),
                is_manual: false,
                manifest: Some(self_manifest),
                latency_ms: Some(0),
                last_probed_at_ms: None,
            },
            cluster.node_overrides.get(&cluster.local_node_id),
        );
        if self_merged.storage_spec.is_some() {
            out.push(StorageCandidateNode {
                node_id: self_merged.node_id,
                display_name: self_merged.display_name,
                online: self_merged.online,
                archived: self_merged.archived,
                storage_spec: self_merged.storage_spec,
            });
        }

        // Cluster peers
        for peer in cluster.peers.values() {
            let merged = merge_node_detected_and_override(
                &peer.node_id,
                &DetectedNodeFacts {
                    display_name: nicknames
                        .get(&peer.node_id)
                        .cloned()
                        .unwrap_or_else(|| peer.node_id.clone()),
                    os_hint: peer.os.clone(),
                    online: peer.online,
                    has_human_agent: true,
                    has_dev_workspace: !peer.projects.is_empty(),
                    is_manual: false,
                    manifest: peer.capability_manifest.clone(),
                    latency_ms: None,
                    last_probed_at_ms: Some(peer.last_seen_ms),
                },
                cluster.node_overrides.get(&peer.node_id),
            );
            if merged.storage_spec.is_some() {
                out.push(StorageCandidateNode {
                    node_id: merged.node_id,
                    display_name: merged.display_name,
                    online: merged.online,
                    archived: merged.archived,
                    storage_spec: merged.storage_spec,
                });
            }
        }

        // Manually registered Tier 0 nodes
        for manual in cluster.manual_nodes.values() {
            let merged = merge_node_detected_and_override(
                &manual.node_id,
                &DetectedNodeFacts {
                    display_name: manual.display_name.clone(),
                    os_hint: format!("{:?}", manual.platform),
                    online: manual.last_online,
                    has_human_agent: false,
                    has_dev_workspace: false,
                    is_manual: true,
                    manifest: Some(NodeCapabilityManifest {
                        platform: manual.platform,
                        suggested_node_type: Some(manual.node_type),
                        services: manual.services.clone(),
                        agent_tier: AgentTier::Tier0RemoteExecOnly,
                        storage_spec: manual.storage_spec.clone(),
                        probe_latency_ms: manual.last_latency_ms,
                        last_probed_at_ms: manual.last_probed_at_ms,
                    }),
                    latency_ms: manual.last_latency_ms,
                    last_probed_at_ms: manual.last_probed_at_ms,
                },
                cluster.node_overrides.get(&manual.node_id),
            );
            if merged.storage_spec.is_some() {
                out.push(StorageCandidateNode {
                    node_id: merged.node_id,
                    display_name: merged.display_name,
                    online: merged.online,
                    archived: merged.archived,
                    storage_spec: merged.storage_spec,
                });
            }
        }
        out
    }

    /// Resolves the default storage node using the 3-level Fail-Closed policy.
    pub fn resolve_default_storage(
        &self,
        project_id: Option<&str>,
    ) -> Result<
        ha_operators::storage_pool_op::StorageResolutionOutcome,
        ha_operators::storage_pool_op::StorageResolutionError,
    > {
        let policy = self.read_cluster().storage_routing.clone();
        let nodes = self.storage_candidate_nodes();
        ha_operators::storage_pool_op::resolve_default_storage_node(&policy, &nodes, project_id)
    }

    /// Returns a UI/API summary of the storage pool and Fail-Closed default resolution status.
    pub fn storage_pool_snapshot(&self, project_id: Option<&str>) -> Value {
        let policy = self.read_cluster().storage_routing.clone();
        let nodes = self.storage_candidate_nodes();
        let resolution =
            ha_operators::storage_pool_op::resolve_default_storage_node(&policy, &nodes, project_id);
        let (resolved_default, fail_closed_alert) = match resolution {
            Ok(outcome) => (serde_json::to_value(outcome).ok(), Value::Null),
            Err(err) => (
                None,
                serde_json::to_value(err).unwrap_or(Value::Null),
            ),
        };
        let storage_nodes: Vec<Value> = nodes
            .iter()
            .map(|n| {
                let is_global = policy.global_default_node_id.as_deref() == Some(n.node_id.as_str());
                json!({
                    "nodeId": n.node_id,
                    "displayName": n.display_name,
                    "online": n.online,
                    "archived": n.archived,
                    "isGlobalDefault": is_global,
                    "storageSpec": n.storage_spec,
                })
            })
            .collect();
        json!({
            "globalDefaultNodeId": policy.global_default_node_id,
            "projectOverrides": policy.project_overrides,
            "resolvedDefault": resolved_default,
            "failClosedAlert": fail_closed_alert,
            "nodes": storage_nodes,
        })
    }

    fn resolve_local_storage_path(
        &self,
        project_id: Option<&str>,
        rel_path: &str,
    ) -> Result<(ha_operators::storage_pool_op::StorageResolutionOutcome, PathBuf), String> {
        let resolved = self
            .resolve_default_storage(project_id)
            .map_err(|e| format!("storage_unavailable: {}", serde_json::to_string(&e).unwrap_or_default()))?;
        let base_hint = resolved
            .spec
            .mount_hint
            .as_deref()
            .or(resolved.spec.root_path.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "storage_mount_hint_missing".to_string())?;
        let clean_rel = rel_path.trim().trim_start_matches('/');
        if clean_rel.split('/').any(|seg| seg == "..") {
            return Err("invalid_storage_path".into());
        }
        let target = if clean_rel.is_empty() {
            PathBuf::from(base_hint)
        } else {
            PathBuf::from(base_hint).join(clean_rel)
        };
        Ok((resolved, target))
    }

    pub fn storage_list(&self, project_id: Option<&str>, rel_path: &str) -> Result<Value, String> {
        let (resolved, target) = self.resolve_local_storage_path(project_id, rel_path)?;
        let local_mount_available = target.exists();
        let transport = ha_operators::storage_pool_op::select_storage_transport(
            &ha_operators::storage_pool_op::StorageTransportFacts {
                local_mount_available,
                direct_protocol: resolved.spec.protocols.first().copied(),
                zterm_file_hub_available: true,
                mount_hint: resolved.spec.mount_hint.clone(),
            },
        );
        if !local_mount_available {
            return Ok(json!({
                "ok": false,
                "nodeId": resolved.node_id,
                "transport": transport,
                "error": "local_mount_unavailable",
            }));
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(&target).map_err(|e| e.to_string())?.flatten() {
            let meta = entry.metadata().ok();
            entries.push(json!({
                "name": entry.file_name().to_string_lossy(),
                "isDir": meta.as_ref().is_some_and(|m| m.is_dir()),
                "sizeBytes": meta.as_ref().map(|m| m.len()),
            }));
        }
        Ok(json!({
            "ok": true,
            "nodeId": resolved.node_id,
            "transport": transport,
            "entries": entries,
        }))
    }

    pub fn storage_stat(&self, project_id: Option<&str>, rel_path: &str) -> Result<Value, String> {
        let (resolved, target) = self.resolve_local_storage_path(project_id, rel_path)?;
        let meta = fs::metadata(&target).map_err(|e| e.to_string())?;
        Ok(json!({
            "ok": true,
            "nodeId": resolved.node_id,
            "path": rel_path,
            "isDir": meta.is_dir(),
            "sizeBytes": meta.len(),
        }))
    }

    pub fn storage_get(&self, project_id: Option<&str>, rel_path: &str) -> Result<Vec<u8>, String> {
        let (_resolved, target) = self.resolve_local_storage_path(project_id, rel_path)?;
        fs::read(&target).map_err(|e| e.to_string())
    }

    pub fn storage_put(
        &self,
        project_id: Option<&str>,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<Value, String> {
        let (resolved, target) = self.resolve_local_storage_path(project_id, rel_path)?;
        if !resolved.spec.writable {
            return Err("storage_node_read_only".into());
        }
        if let Some(parent) = target.parent() {
            ha_types::atomic_fs::ensure_dir(parent).map_err(|e| e.to_string())?;
        }
        ha_types::atomic_write_bytes(&target, bytes).map_err(|e| e.to_string())?;
        Ok(json!({
            "ok": true,
            "nodeId": resolved.node_id,
            "path": rel_path,
            "bytesWritten": bytes.len(),
        }))
    }
}

