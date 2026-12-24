use ha_server::cli_client::{ensure_explicit_only_target, resolve_project_target, ExternalProjectInfo};

fn project(project_id: &str, name: &str, workspace: &str, cwd: &str) -> ExternalProjectInfo {
    ExternalProjectInfo {
        project_id: project_id.to_string(),
        name: name.to_string(),
        workspace: workspace.to_string(),
        cwd: cwd.to_string(),
        explicit_agent_key: ha_types::default_explicit_agent_for_project(project_id),
        runtime_status: "running".to_string(),
        live_task_count: 0,
    }
}

fn fixtures() -> Vec<ExternalProjectInfo> {
    vec![
        project("proj-alpha", "Alpha Console", "ws-alpha", "/Volumes/extension/code/alpha"),
        project("proj-beta", "Beta Worker Hub", "ws-beta", "/Volumes/extension/code/beta"),
    ]
}

#[test]
fn cli_rejects_noncanonical_and_internal_targets() {
    for target in ["implicit", "memory", "worker", "proj:", "proj:explicit:extra", "proj:implicit", "global:memory", "proj:worker"] {
        assert!(ensure_explicit_only_target(target).is_err(), "accepted {target}");
    }
    for target in ["proj:explicit", "global:ceo"] {
        assert_eq!(ensure_explicit_only_target(target), Ok(()));
    }
}

/// `BUG-0062`: the entry layer must never decide the target shape by scanning for `':'`.
/// Every bare role alias has to be refused as an agent target, including aliases that only exist
/// in the display-role table (`worker`) and internal console roles (`implicit` / `memory`).
#[test]
fn cli_rejects_every_bare_role_alias_as_agent_target() {
    for target in [
        "implicit",
        "memory",
        "worker",
        "patrol",
        "auditor",
        "reviewer",
        "Implicit",
        "WORKER",
    ] {
        assert!(ensure_explicit_only_target(target).is_err(), "accepted bare alias {target}");
    }
}

#[test]
fn cli_project_selector_keeps_working_for_names_and_paths() {
    let projects = fixtures();

    // Project selectors (name / projectId / cwd / workspace) are NOT agent targets.
    for (target, expected) in [
        ("proj-alpha", "proj-alpha"),
        ("Alpha Console", "proj-alpha"),
        ("ws-alpha", "proj-alpha"),
        ("/Volumes/extension/code/alpha/", "proj-alpha"),
        ("proj-beta", "proj-beta"),
        ("Beta Worker Hub", "proj-beta"),
        ("/Volumes/extension/code/beta", "proj-beta"),
    ] {
        let found = resolve_project_target(&projects, target)
            .unwrap_or_else(|err| panic!("project selector {target} rejected: {err}"));
        assert_eq!(found.project_id, expected, "selector {target} resolved wrong project");
    }

    // Explicit agent keys still resolve to their own project.
    let found = resolve_project_target(&projects, "proj-alpha:explicit")
        .expect("proj-alpha:explicit must resolve");
    assert_eq!(found.project_id, "proj-alpha");
}

#[test]
fn cli_project_selector_rejects_bare_role_aliases_without_colon() {
    let projects = fixtures();
    for target in ["implicit", "memory", "worker", "patrol", "auditor"] {
        let err = resolve_project_target(&projects, target)
            .err()
            .unwrap_or_else(|| panic!("bare alias {target} resolved to a project"));
        assert!(
            err.contains("外部 CLI 边界拒绝"),
            "unexpected rejection message for {target}: {err}"
        );
    }
    for target in ["proj-alpha:implicit", "proj-alpha:memory", "global:memory", ":implicit", "proj-alpha:"] {
        assert!(
            resolve_project_target(&projects, target).is_err(),
            "internal or malformed agent key {target} resolved to a project"
        );
    }
}
