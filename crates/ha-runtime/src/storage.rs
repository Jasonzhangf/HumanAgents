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
        if let Err(err) = fs::create_dir_all(layout.memory_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all memory failed: {err}");
            }
        }
        if let Err(err) = fs::create_dir_all(layout.ontology_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all ontology failed: {err}");
            }
        }
        if let Err(err) = fs::create_dir_all(layout.sessions_dir()) {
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
        if let Err(err) = fs::create_dir_all(layout.memory_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all memory failed: {err}");
            }
        }
        if let Err(err) = fs::create_dir_all(layout.ontology_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all ontology failed: {err}");
            }
        }
        if let Err(err) = fs::create_dir_all(layout.sessions_dir()) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][storage] create_dir_all sessions failed: {err}");
            }
        }
        let target_dir = layout.daily_backup_dir(date);
        fs::create_dir_all(&target_dir)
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
        fs::create_dir_all(&mgmt_dst)
            .map_err(|e| format!("failed to create management backup dir: {e}"))?;
        let mut mgmt_files = 0usize;
        for name in layout.management_files() {
            let src = self.config.data_root.join(name);
            if src.is_file() {
                fs::copy(&src, mgmt_dst.join(name))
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
            if let Err(err) = fs::remove_dir_all(root.join(old_date)) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][storage] remove_dir_all failed: {err}");
                }
            }
        }
    }

}

