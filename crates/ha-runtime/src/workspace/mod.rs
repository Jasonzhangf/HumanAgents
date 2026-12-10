//! Owns runtime workspace and project registry management and settings persistence.
//! `registry` loads and projects registry state; `sync` handles project synchronization.
//! Bridges runtime state to files under the configured data root; configuration parsing
//! remains in `ha-config` and journal-backed task state remains in `ha-store`.
use crate::{AgentNode, KernelRuntime, ProjectNode, WorkspaceNode, WorkspaceRegistry};
use ha_config::KernelRuntimeConfig;
use ha_types::{
    AgentRuntimeStatus, KernelError, ProjectConcurrencyConfig, SandboxMode,
    DEFAULT_GLOBAL_PROJECT_ID,
};


mod registry;
mod sync;

#[derive(Debug, Clone)]
pub struct EffectivePermissionView {
    pub sandbox_mode: ha_types::SandboxMode,
    pub turbo_outside_workspace_write_allowed: bool,
    pub role_sandbox_unrestricted: bool,
    pub write_scope_extends_sandbox: bool,
    pub primary_path: Option<String>,
    pub registered_allowed_paths: Vec<String>,
    pub linked_git_worktrees: Vec<String>,
    pub effective_allowed_paths: Vec<String>,
    pub effective_sandbox: ha_types::SandboxConfig,
}
pub(crate) use registry::{
    load_or_init_workspaces, load_queued_prompts, load_runtime_settings, write_file_atomic,
};
#[cfg(test)]
mod tests {
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn upsert_synced_workspace_preserves_ids_and_is_idempotent() {
        let base = std::env::temp_dir().join(format!(
            "ha-ws-sync-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let data_root = base.join("data");
        let ws_dir = base.join("net-patrol");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);

        let ws1 = rt
            .upsert_synced_workspace(
                Some("ws-0041e223"),
                "net-patrol",
                &ws_dir.display().to_string(),
                Some("proj-d2dc3313"),
                Some("homewrt 网络巡检"),
                true,
            )
            .expect("first upsert should succeed");
        assert!(ws_dir.is_dir(), "create_if_missing should create directory");
        assert_eq!(ws1.id, "ws-0041e223");
        assert_eq!(ws1.projects.len(), 1);
        assert_eq!(ws1.projects[0].id, "proj-d2dc3313");
        assert_eq!(ws1.projects[0].name, "homewrt 网络巡检");
        assert!(rt.project_exists("proj-d2dc3313"));

        // Second upsert with same cwd/ids must be idempotent and not duplicate workspaces or projects.
        let ws2 = rt
            .upsert_synced_workspace(
                Some("ws-0041e223"),
                "net-patrol",
                &ws_dir.display().to_string(),
                Some("proj-d2dc3313"),
                Some("homewrt 网络巡检"),
                true,
            )
            .expect("second upsert should succeed");
        assert_eq!(ws2.id, "ws-0041e223");
        assert_eq!(ws2.projects.len(), 1);
        assert_eq!(rt.list_workspaces().workspaces.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn runtime_data_root_guard_blocks_internal_dirs_and_allows_external_projects() {
        let base = std::env::temp_dir().join(format!(
            "ha-ws-guard-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let data_root = base.join(".humanagent");
        let task_notes = data_root.join("task-notes");
        let external_proj = base.join("my-repo");
        std::fs::create_dir_all(&task_notes).unwrap();
        std::fs::create_dir_all(&external_proj).unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);

        assert!(rt.is_inside_runtime_data_root(&data_root.display().to_string()));
        assert!(rt.is_inside_runtime_data_root(&task_notes.display().to_string()));
        assert!(rt.is_inside_runtime_data_root(
            &data_root.join("nonexistent-notes/sub").display().to_string()
        ));
        assert!(!rt.is_inside_runtime_data_root(&external_proj.display().to_string()));

        let _ = std::fs::remove_dir_all(&base);
    }
}
