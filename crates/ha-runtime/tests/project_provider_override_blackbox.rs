use ha_config::{resolve_kernel_config, ConfigOverrides, SubagentDefaultConfig};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::provider_router::admit_provider_select;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, ProviderSelectMode,
    SubagentRole,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!("ha-proj-prov-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn boot_runtime(root: &std::path::Path) -> Arc<KernelRuntime> {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.to_path_buf()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

#[tokio::test]
async fn per_project_provider_overrides_isolate_routing_fallback_to_global_and_clear_cleanly() {
    let tmp = TempDirGuard::new("routing");
    let ws_a_dir = tmp.0.join("ws-a");
    let ws_b_dir = tmp.0.join("ws-b");
    let ws_c_dir = tmp.0.join("ws-c");
    std::fs::create_dir_all(&ws_a_dir).unwrap();
    std::fs::create_dir_all(&ws_b_dir).unwrap();
    std::fs::create_dir_all(&ws_c_dir).unwrap();

    // Seed config.toml with global providers, global defaults + role routing,
    // plus project-a concurrency + full provider override and project-c worker-only override.
    std::fs::write(
        tmp.0.join("config.toml"),
        r#"
[provider]
mode = "rcc"
defaultProvider = "global-resp"
defaultModel = "gpt-5.4"

[providers.global-resp]
kind = "http"
protocol = "responses"
baseUrl = "http://127.0.0.1:4444"
model = "gpt-5.4"
enabled = true

[providers.proj-anth]
kind = "http"
protocol = "anthropic"
baseUrl = "http://127.0.0.1:5555"
model = "claude-opus-4-6"
enabled = true

[providers.proj-worker-oai]
kind = "http"
protocol = "openai-chat"
baseUrl = "http://127.0.0.1:6666"
model = "qwen3-coder"
enabled = true

[subagents.worker]
provider = "global-resp"
model = "gpt-5.4"

[projects.alpha-ws]
high_concurrency = true
max_concurrency = 5
defaultProvider = "proj-anth"
defaultModel = "claude-opus-4-6"

[projects.gamma-ws.subagents.worker]
provider = "proj-worker-oai"
model = "qwen3-coder"
"#,
    )
    .unwrap();

    let rt = boot_runtime(&tmp.0);
    let ws_a = rt.create_workspace_with_machine(
        "alpha-ws",
        ws_a_dir.to_str().unwrap(),
        None,
        None,
    );
    let ws_b = rt.create_workspace_with_machine(
        "beta-ws",
        ws_b_dir.to_str().unwrap(),
        None,
        None,
    );
    let ws_c = rt.create_workspace_with_machine(
        "gamma-ws",
        ws_c_dir.to_str().unwrap(),
        None,
        None,
    );

    let pid_a = ws_a.projects[0].id.clone();
    let pid_b = ws_b.projects[0].id.clone();
    let pid_c = ws_c.projects[0].id.clone();

    let mk_task = |pid: &str, sub: Option<SubagentRole>| {
        let owner = if sub.is_some() {
            default_implicit_agent_for_project(pid)
        } else {
            default_explicit_agent_for_project(pid)
        };
        rt.create_task(
            TaskCreateInput {
                title: format!("test-{pid}"),
                directive: "check routing".into(),
                project_id: Some(pid.to_string()),
                creator_id: Some("user".into()),
                initial_owner: Some(owner.clone()),
                agent_key: Some(owner),
                subagent_role: sub,
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot
    };

    // 1. Project A (overridden via defaultProvider) routes BOTH explicit and worker to proj-anth
    let a_exp = mk_task(&pid_a, None);
    let a_wrk = mk_task(&pid_a, Some(SubagentRole::Worker));
    let sel_a_exp = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&a_exp),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    let sel_a_wrk = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&a_wrk),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    assert_eq!(sel_a_exp.selected_provider_id, "proj-anth");
    assert_eq!(sel_a_exp.selected_model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(sel_a_wrk.selected_provider_id, "proj-anth");
    assert_eq!(sel_a_wrk.selected_model.as_deref(), Some("claude-opus-4-6"));

    // Intake for project A explicit also uses proj-anth
    let sel_a_intake = admit_provider_select(
        &rt,
        ProviderSelectMode::Intake,
        None,
        Some(&default_explicit_agent_for_project(&pid_a)),
        None,
        None,
        true,
        false,
        false,
    )
    .unwrap();
    assert_eq!(sel_a_intake.selected_provider_id, "proj-anth");

    // 2. Project B (no override) keeps global-resp / gpt-5.4
    let b_exp = mk_task(&pid_b, None);
    let b_wrk = mk_task(&pid_b, Some(SubagentRole::Worker));
    let sel_b_exp = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&b_exp),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    let sel_b_wrk = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&b_wrk),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    assert_eq!(sel_b_exp.selected_provider_id, "global-resp");
    assert_eq!(sel_b_exp.selected_model.as_deref(), Some("gpt-5.4"));
    assert_eq!(sel_b_wrk.selected_provider_id, "global-resp");

    // 3. Project C (only worker role overridden) keeps explicit on global-resp, worker on proj-worker-oai
    let c_exp = mk_task(&pid_c, None);
    let c_wrk = mk_task(&pid_c, Some(SubagentRole::Worker));
    let sel_c_exp = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&c_exp),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    let sel_c_wrk = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&c_wrk),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    assert_eq!(sel_c_exp.selected_provider_id, "global-resp");
    assert_eq!(sel_c_wrk.selected_provider_id, "proj-worker-oai");
    assert_eq!(sel_c_wrk.selected_model.as_deref(), Some("qwen3-coder"));

    // 4. Live API update + clear preserves concurrency and reverts cleanly to global
    let mut role_ov = BTreeMap::new();
    role_ov.insert(
        "worker".into(),
        SubagentDefaultConfig {
            provider: Some("proj-worker-oai".into()),
            model: Some("qwen3-coder".into()),
            ..Default::default()
        },
    );
    let view = rt
        .update_project_provider_overrides(
            &pid_b,
            Some("proj-anth".into()),
            Some("claude-opus-4-6".into()),
            None,
            None,
            None,
            role_ov,
            false,
        )
        .unwrap();
    assert!(view["projectOverrides"][&pid_b].is_object());
    assert!(view["projects"].is_array());

    let sel_b_after_upd = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&b_wrk),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    assert_eq!(sel_b_after_upd.selected_provider_id, "proj-worker-oai");

    // Clear Project A override -> reverts to global AND keeps [projects.alpha-ws] concurrency
    let cleared_view = rt
        .update_project_provider_overrides(&pid_a, None, None, None, None, None, BTreeMap::new(), true)
        .unwrap();
    assert!(cleared_view["projectOverrides"].get(&pid_a).is_none());
    let sel_a_reverted = admit_provider_select(
        &rt,
        ProviderSelectMode::TaskTurn,
        Some(&a_exp),
        None,
        None,
        None,
        false,
        true,
        false,
    )
    .unwrap();
    assert_eq!(sel_a_reverted.selected_provider_id, "global-resp");

    let cfg_reloaded = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        ..Default::default()
    }));
    assert_eq!(cfg_reloaded.project_concurrency["alpha-ws"].max_concurrency, 5);
    assert!(cfg_reloaded.project_provider_overrides.get("alpha-ws").is_none());
    assert_eq!(
        cfg_reloaded
            .project_provider_overrides
            .get(&pid_b)
            .and_then(|o| o.default_provider.as_deref()),
        Some("proj-anth")
    );
}
