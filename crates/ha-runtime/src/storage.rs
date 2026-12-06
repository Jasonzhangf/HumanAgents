use crate::KernelRuntime;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const DAILY_BACKUP_RETENTION_DAYS: usize = 30;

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

    pub fn management_files(&self) -> [&'static str; 10] {
        [
            "workspaces.json",
            "tickets.jsonl",
            "bugs.jsonl",
            "patrol-subscriptions.json",
            "patrol-jobs.json",
            "pending-timers.json",
            "cluster-state.json",
            "config.toml",
            "runtime-settings.json",
            "AGENTS.md",
        ]
    }
}

fn is_valid_date_slug(date: &str) -> bool {
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<usize, String> {
    if !src.exists() {
        return Ok(0);
    }
    fs::create_dir_all(dst)
        .map_err(|e| format!("failed to create dir {}: {e}", dst.display()))?;
    let mut copied = 0usize;
    let entries = fs::read_dir(src)
        .map_err(|e| format!("failed to read dir {}: {e}", src.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".DS_Store" {
            continue;
        }
        let target = dst.join(&name);
        if path.is_dir() {
            copied += copy_dir_recursive(&path, &target)?;
        } else if path.is_file() {
            fs::copy(&path, &target).map_err(|e| {
                format!(
                    "failed to copy {} -> {}: {e}",
                    path.display(),
                    target.display()
                )
            })?;
            copied += 1;
        }
    }
    Ok(copied)
}

impl KernelRuntime {
    pub fn storage_layout(&self) -> StorageLayout<'_> {
        StorageLayout::new(&self.config.data_root)
    }

    /// Ensure the three parallel top-level directories (`memory/`, `ontology/`, `sessions/`)
    /// and today's daily backup snapshot (`backups/daily/YYYY-MM-DD/`) exist under `data_root`.
    pub fn ensure_today_daily_backup(&self) {
        let layout = self.storage_layout();
        let _ = fs::create_dir_all(layout.memory_dir());
        let _ = fs::create_dir_all(layout.ontology_dir());
        let _ = fs::create_dir_all(layout.sessions_dir());
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let today_dir = layout.daily_backup_dir(&today);
        if !today_dir.join("manifest.json").exists() {
            let _ = self.run_daily_backup_for_date(&today);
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
        let _ = fs::create_dir_all(layout.memory_dir());
        let _ = fs::create_dir_all(layout.ontology_dir());
        let _ = fs::create_dir_all(layout.sessions_dir());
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
                "management": "management/"
            },
            "counts": {
                "memory": memory_files,
                "ontology": ontology_files,
                "skills": skill_files,
                "chat": chat_files,
                "agents": agent_files,
                "management": mgmt_files,
                "total": memory_files + ontology_files + skill_files + chat_files + agent_files + mgmt_files
            }
        });
        let manifest_str = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("failed to serialize backup manifest: {e}"))?;
        fs::write(target_dir.join("manifest.json"), manifest_str)
            .map_err(|e| format!("failed to write backup manifest: {e}"))?;

        self.prune_old_daily_backups(DAILY_BACKUP_RETENTION_DAYS);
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
            let _ = fs::remove_dir_all(root.join(old_date));
        }
    }

    /// List available daily backup snapshots (newest first).
    pub fn list_daily_backups(&self) -> Vec<Value> {
        let root = self.storage_layout().daily_backups_root();
        let Ok(entries) = fs::read_dir(&root) else {
            return Vec::new();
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
        dates.reverse();

        dates
            .into_iter()
            .map(|date| {
                let dir = root.join(&date);
                let manifest_path = dir.join("manifest.json");
                if let Ok(raw) = fs::read_to_string(&manifest_path) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        return v;
                    }
                }
                json!({
                    "date": date,
                    "backupDir": dir.display().to_string()
                })
            })
            .collect()
    }

    /// Restore precious memory (`memory/`), ontology (`ontology/`), and skills (`skills/`)
    /// from a daily backup date (`YYYY-MM-DD`).
    pub fn restore_memory_from_daily_backup(&self, date: &str) -> Result<Value, String> {
        if !is_valid_date_slug(date) {
            return Err(format!("invalid backup date format (expected YYYY-MM-DD): {date}"));
        }
        let layout = self.storage_layout();
        let src_dir = layout.daily_backup_dir(date);
        if !src_dir.is_dir() {
            return Err(format!("daily backup not found for date {date}"));
        }
        let restored_memory =
            copy_dir_recursive(&src_dir.join("memory"), &layout.memory_dir())?;
        let restored_ontology =
            copy_dir_recursive(&src_dir.join("ontology"), &layout.ontology_dir())?;
        let restored_skills =
            copy_dir_recursive(&src_dir.join("skills"), &layout.skills_dir())?;
        Ok(json!({
            "ok": true,
            "date": date,
            "restoredMemoryFiles": restored_memory,
            "restoredOntologyFiles": restored_ontology,
            "restoredSkillFiles": restored_skills
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn daily_backup_unifies_memory_skills_sessions_management_and_restores() {
        let dir = std::env::temp_dir().join(format!(
            "ha-daily-backup-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // Seed parallel memory/, ontology/, sessions (chat), skills/, and management files
        fs::create_dir_all(dir.join("memory")).unwrap();
        fs::create_dir_all(dir.join("ontology")).unwrap();
        fs::write(
            dir.join("memory").join("user-preferences.md"),
            "- [已审批] 仅提交抽象共有行为规则\n",
        )
        .unwrap();
        fs::write(
            dir.join("ontology").join("core.md"),
            "唯一 owner 规则\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("skills").join("memory-curation")).unwrap();
        fs::write(
            dir.join("skills").join("memory-curation").join("SKILL.md"),
            "name: memory-curation\n",
        )
        .unwrap();
        rt.append_chat("user", "请重点关注 ontology 边界", Some("global:ceo"), None, &[]);
        fs::write(dir.join("AGENTS.md"), "# Global\n").unwrap();

        // 1. Run daily backup
        let manifest = rt.run_daily_backup_for_date("2026-12-04").unwrap();
        assert_eq!(manifest["date"], "2026-12-04");
        assert!(dir.join("backups/daily/2026-12-04/memory/user-preferences.md").exists());
        assert!(dir.join("backups/daily/2026-12-04/ontology/core.md").exists());
        assert!(dir.join("backups/daily/2026-12-04/skills/memory-curation/SKILL.md").exists());
        assert!(dir.join("backups/daily/2026-12-04/sessions/chat/global_ceo.jsonl").exists());
        assert!(dir.join("backups/daily/2026-12-04/management/AGENTS.md").exists());

        // 2. List backups
        let list = rt.list_daily_backups();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["date"], "2026-12-04");

        // 3. Simulate accidental loss of memory & ontology and restore from daily backup
        fs::remove_file(dir.join("memory").join("user-preferences.md")).unwrap();
        fs::remove_file(dir.join("ontology").join("core.md")).unwrap();
        let restored = rt.restore_memory_from_daily_backup("2026-12-04").unwrap();
        assert_eq!(restored["ok"], true);
        let recovered = fs::read_to_string(dir.join("memory").join("user-preferences.md")).unwrap();
        assert!(recovered.contains("仅提交抽象共有行为规则"));
        let recovered_onto = fs::read_to_string(dir.join("ontology").join("core.md")).unwrap();
        assert!(recovered_onto.contains("唯一 owner 规则"));

        // 4. Reject invalid date path traversal
        assert!(rt.restore_memory_from_daily_backup("../escape").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
