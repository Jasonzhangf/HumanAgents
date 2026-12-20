#![cfg(unix)]
use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::TaskStatus;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};

struct Root(PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
async fn agy_budget_precedes_cli_and_bounds_history_window() {
    let root = Root(std::env::temp_dir().join(format!("ha-agy-budget-{}", uuid::Uuid::new_v4())));
    fs::create_dir(&root.0).unwrap();
    let bin = root.0.join("agy");
    fs::write(
        &bin,
        r#"#!/bin/sh
echo "$@" >> "$0.args"
cat >> "$0.input"
case "$*" in
    *--conversation*)
        if [ ! -f "$0.retried" ]; then
            touch "$0.retried"
            echo '{"event":"result","result":{"status":"SUCCESS","response":"incomplete"}}'
            exit 1
        fi ;;
esac
echo '{"event":"result","conversation_id":"fixture","result":{"status":"SUCCESS","response":"done","usage":{"input_tokens":1234}}}'
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    // Only test in this process. No other task or service inherits this override.
    std::env::set_var("HUMANAGENT_AGY_BIN", &bin);
    for window in [64000, 4096, 48000] {
        let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.join(window.to_string())),
            provider: Some("rcc".into()),
            ..Default::default()
        }));
        cfg.context_window_tokens = window;
        let rt = KernelRuntime::new(cfg, true);
        let cwd = root.0.to_str().unwrap();
        let project = rt.create_workspace_with_machine("agy-budget", cwd, None, None).projects[0]
            .id
            .clone();
        let key = ha_types::default_explicit_agent_for_project(&project);
        rt.upsert_provider_pool_entry(ProviderPoolEntry {
            id: "test-agy".into(),
            kind: "agy".into(),
            label: None,
            enabled: true,
            protocol: None,
            base_url: None,
            api_key: None,
            profile: None,
            model: Some("gemini-test".into()),
            models: vec!["gemini-test".into()],
            headers: Default::default(),
            effort: None,
            prompt_mode: Some("humanagent".into()),
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: 30_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
        })
        .unwrap();
        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "budget".into(),
                    directive: "KEEP_GOAL".into(),
                    agent_key: Some(key.clone()),
                    creator_id: Some(key.clone()),
                    project_id: Some(project.clone()),
                    workspace_cwd: Some(cwd.into()),
                    provider_id: Some("test-agy".into()),
                    model_override: Some("gemini-test".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let id = &created.snapshot.task_id;
        let path = rt.store.journal_path(id);
        if window == 48000 {
            for n in 1..=350 {
                let data = serde_json::json!({"checkpointId":format!("c{n}"), "outcome":"succeeded",
                    "title":format!("title-{n}"), "summary":format!("summary-{n}"),
                    "detail":format!("proof-{n}!{}", "x".repeat(430)), "turnCount":n});
                rt.store
                    .append(&path, "checkpoint", serde_json::from_value(data).unwrap())
                    .unwrap();
            }
            rt.store
                .append(&path, "task.reopened", Default::default())
                .unwrap();
        }
        rt.enqueue(id).unwrap();
        let input = root.0.join("agy.input");
        tokio::time::timeout(Duration::from_secs(10), async {
            while !rt.get_task(id).unwrap().snapshot.status.is_terminal() {
                if window == 4096 && input.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "window={window} journal tail {:?}",
                rt.store
                    .replay(&path)
                    .iter()
                    .rev()
                    .take(5)
                    .map(|e| &e.kind)
                    .collect::<Vec<_>>()
            )
        });
        let events = rt.store.replay(&path);
        if window == 64000 {
            let next = rt
                .create_task(
                    TaskCreateInput {
                        title: "next".into(),
                        directive: "NEXT_GOAL".into(),
                        agent_key: Some(key.clone()),
                        creator_id: Some(key),
                        project_id: Some(project),
                        workspace_cwd: Some(cwd.into()),
                        provider_id: Some("test-agy".into()),
                        model_override: Some("gemini-test".into()),
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                while !rt
                    .get_task(&next.snapshot.task_id)
                    .unwrap()
                    .snapshot
                    .status
                    .is_terminal()
                {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap();
            let calls = fs::read_to_string(root.0.join("agy.args")).unwrap();
            assert_eq!(
                calls.matches("--conversation fixture").count(),
                2,
                "resume must survive a transient error"
            );
            let sent = fs::read_to_string(&input).unwrap();
            let inputs: Vec<_> = sent.lines().collect();
            assert_eq!(inputs.len(), 3);
            assert!(inputs[1].contains("NEXT_GOAL"));
            assert_eq!(inputs[1], inputs[2]);
            fs::remove_file(&input).unwrap();
        } else if window == 4096 {
            assert!(!input.exists(), "AGY launched before budget admission");
            assert_eq!(rt.get_task(id).unwrap().snapshot.status, TaskStatus::Failed);
            assert!(events
                .iter()
                .any(|e| e.data.get("code").and_then(|c| c.as_str()) == Some("context.budget")));
        } else {
            let sent = fs::read_to_string(&input).unwrap();
            assert!(sent.contains("KEEP_GOAL") && sent.contains("summary-250"));
            // `aaa6dceb4` (2026-12-16) set the default expanded window to `HISTORY.recent` rows, so
            // the prompt keeps only the newest ten checkpoint details and indexes the rest.
            assert!(!sent.contains("proof-340!") && sent.contains("proof-341!"));
            assert_eq!(sent.matches("proof-").count(), 10);
            // Detail is already bounded by the default window, so this prompt needs no fold receipt;
            // the pressure-fold receipt itself is covered by `context_budget` / `context_fold`.
            assert_eq!(
                events.iter().filter(|e| e.kind == "turn.compacted").count(),
                0
            );
        }
    }
}
