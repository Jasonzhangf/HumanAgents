pub mod daemon;
pub mod macos_tcc;
mod routes;

use axum::routing::{get, patch, post};
use axum::Router;
use ha_runtime::KernelRuntime;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<KernelRuntime>,
    pub ui_root: PathBuf,
}

pub fn build_router(runtime: Arc<KernelRuntime>, ui_root: PathBuf) -> Router {
    let state = AppState { runtime, ui_root };
    Router::new()
        .route("/api/health", get(routes::api::health))
        .route("/api/daemon/permissions", get(routes::api::get_daemon_permissions))
        .route("/api/daemon/permissions/activate", post(routes::api::post_daemon_permission_activate))
        .route("/api/daemon/permissions/complete", post(routes::api::post_daemon_permissions_complete))
        .route("/api/daemon/restart", post(routes::api::post_daemon_restart))
        .route("/api/cluster/status", get(routes::api::get_cluster_status))
        .route("/api/cluster/promote", post(routes::api::post_cluster_promote))
        .route("/api/cluster/envelope", post(routes::api::post_cluster_envelope))
        .route("/api/cluster/ticket/dispatch", post(routes::api::post_cluster_ticket_dispatch))
        .route("/api/cluster/ticket/receive", post(routes::api::post_cluster_ticket_receive))
        .route("/api/cluster/ticket/report", post(routes::api::post_cluster_ticket_report))
        .route("/api/liveness", get(routes::api::liveness))
        .route("/api/auth/session", get(routes::api::auth_session))
        .route("/api/runtime/status", get(routes::api::runtime_status))
        .route("/api/providers", get(routes::api::get_providers).post(routes::api::post_provider))
        .route("/api/providers/defaults", post(routes::api::post_provider_defaults))
        .route("/api/providers/discover-models", post(routes::api::post_provider_discover_models))
        .route("/api/providers/probe", post(routes::api::post_provider_probe))
        .route("/api/providers/{id}", axum::routing::delete(routes::api::delete_provider))
        .route("/api/providers/{id}/oauth/start", post(routes::api::post_provider_oauth_start))
        .route("/api/providers/{id}/oauth/import-local", post(routes::api::post_provider_oauth_import_local))
        .route("/api/providers/{id}/oauth", axum::routing::delete(routes::api::delete_provider_oauth))
        .route("/api/providers/{id}/quota", get(routes::api::get_provider_quota))
        .route("/api/stats/usage", get(routes::api::get_usage_stats))
        .route("/api/runtime/mode", post(routes::api::set_runtime_mode))
        .route(
            "/api/runtime/startup-gate",
            get(routes::api::get_startup_gate),
        )
        .route(
            "/api/runtime/startup-gate/resolve",
            post(routes::api::post_startup_gate_resolve),
        )
        .route("/api/dashboard", get(routes::api::runtime_status))
        .route("/api/scope/status", get(routes::api::scope_status))
        .route("/api/events", get(routes::api::sse_events))
        .route("/api/fs/dirs", get(routes::api::get_fs_dirs))
        .route("/api/workspaces", get(routes::api::get_workspaces).post(routes::api::post_workspace))
        .route(
            "/api/workspaces/{id}",
            patch(routes::api::patch_workspace).delete(routes::api::delete_workspace),
        )
        .route("/api/workspaces/{id}/projects", post(routes::api::post_workspace_project))
        .route(
            "/api/projects/{id}",
            patch(routes::api::patch_project).delete(routes::api::delete_project),
        )
        .route("/api/projects/{id}/overview", get(routes::api::get_project_overview))
        .route("/api/projects/{id}/concurrency", post(routes::api::set_project_concurrency))
        .route("/api/agents/{key}/state", get(routes::api::get_agent_state))
        .route("/api/agents/{key}/debug-context", get(routes::api::get_agent_debug_context))
        .route("/api/agents/{key}/runtime", post(routes::api::post_agent_runtime))
        .route("/api/agents/{key}/board", post(routes::api::post_agent_board))
        .route("/api/agents/{key}/tickets", post(routes::api::post_agent_ticket))
        .route("/api/agents/{key}/comm", post(routes::api::post_agent_comm))
        .route("/api/agents/{key}/paths", post(routes::api::post_agent_paths))
        .route("/api/agents/{key}/session/remove", post(routes::api::post_session_remove))
        .route("/api/agents/{key}/session/fork", post(routes::api::post_session_fork))
        .route("/api/agents/{key}/session/rerun", post(routes::api::post_session_rerun))
        .route("/api/memory/pending", get(routes::api::get_memory_pending))
        .route("/api/memory/{id}/approve", post(routes::api::post_memory_approve))
        .route("/api/memory/{id}/remove", post(routes::api::post_memory_remove))
        .route(
            "/api/memory/rejection-reflection/flush",
            post(routes::api::post_memory_rejection_reflection_flush),
        )
        .route("/api/backups/daily", get(routes::api::get_daily_backups))
        .route("/api/backups/daily/run", post(routes::api::post_daily_backup_run))
        .route(
            "/api/backups/daily/{date}/restore",
            post(routes::api::post_daily_backup_restore),
        )
        .route("/api/approvals", get(routes::api::get_approvals))
        .route("/api/approvals/inbox", get(routes::api::get_approvals_inbox))
        .route(
            "/api/approvals/inbox/resolve",
            post(routes::api::post_approvals_inbox_resolve),
        )
        .route("/api/checkpoints/search", get(routes::api::get_checkpoints_search))
        .route("/api/checkpoints/prune", post(routes::api::post_checkpoints_prune))
        .route("/api/tasks", get(routes::api::list_tasks).post(routes::api::create_task))
        .route("/api/tasks/archived", get(routes::api::get_archived_tasks))
        .route("/api/tasks/{id}", get(routes::api::get_task))
        .route("/api/tasks/{id}/remove", post(routes::api::post_task_remove))
        .route("/api/tasks/{id}/close", post(routes::api::post_task_close))
        .route("/api/tasks/{id}/detail/{detail_id}", get(routes::api::get_task_detail))
        .route("/api/tasks/{id}/archive", post(routes::api::post_task_archive))
        .route("/api/tasks/{id}/unarchive", post(routes::api::post_task_unarchive))
        .route("/api/tasks/{id}/approval", post(routes::api::post_task_approval))
        .route("/api/tasks/{id}/escalate", post(routes::api::post_task_escalate))
        .route("/api/tasks/{id}/stop", post(routes::api::stop_task))
        .route("/api/runtime/stop-all", post(routes::api::post_runtime_stop_all))
        .route("/api/runtime/stop-agent", post(routes::api::post_runtime_stop_agent))
        .route("/api/zterm/status", get(routes::api::get_zterm_status))
        .route("/api/zterm/machines", get(routes::api::get_zterm_machines))
        .route("/api/zterm/login", post(routes::api::post_zterm_login))
        .route("/api/zterm/logout", post(routes::api::post_zterm_logout))
        .route("/api/tasks/{id}/resume", post(routes::api::resume_task))
        .route("/api/tasks/{id}/start", post(routes::api::resume_task))
        .route("/api/tasks/{id}/steer", post(routes::api::steer_task))
        .route("/api/tasks/{id}/checkpoints", get(routes::api::get_checkpoints))
        .route("/api/tasks/{id}/checkpoints/{ckpt_id}/edit", post(routes::api::post_checkpoint_edit))
        .route("/api/tasks/{id}/checkpoints/{ckpt_id}/remove", post(routes::api::post_checkpoint_remove))
        .route("/api/tasks/{id}/journal", get(routes::api::get_journal))
        .route("/api/tasks/{id}/trace", get(routes::api::get_trace))
        .route("/api/chat", post(routes::api::post_chat))
        .route("/api/chat/history", get(routes::api::get_chat_history))
        .route("/", get(routes::ui::serve_index))
        .route("/app.js", get(routes::ui::serve_app_js))
        .route("/styles.css", get(routes::ui::serve_styles_css))
        .fallback(routes::ui::serve_ui_fallback)
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use serde_json::{json, Value};
    use std::fs;

    #[tokio::test]
    async fn serves_http_api_and_static_ui_end_to_end() {
        let dir = std::env::temp_dir().join(format!("ha-srv-test-{}", uuid::Uuid::new_v4().simple()));
        let ui_dir = dir.join("ui");
        fs::create_dir_all(&ui_dir).unwrap();
        fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let app = build_router(rt, ui_dir);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        let html = client.get(format!("{base}/")).send().await.unwrap().text().await.unwrap();
        assert!(html.contains("HumanAgent"));

        let status: Value = client.get(format!("{base}/api/runtime/status")).send().await.unwrap().json().await.unwrap();
        assert_eq!(status["engine"], "rust");
        assert_eq!(status["contextWindowTokens"], 262_144);
        assert_eq!(status["maxConcurrent"], 32);

        let created: Value = client
            .post(format!("{base}/api/tasks"))
            .json(&json!({ "title": "smoke", "directive": "hello rust" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tid = created["taskId"].as_str().unwrap().to_string();
        assert!(!tid.is_empty());

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let fetched: Value = client.get(format!("{base}/api/tasks/{tid}")).send().await.unwrap().json().await.unwrap();
        assert_eq!(fetched["task"]["status"], "succeeded");

        // Workspace & Project CRUD
        let ws_res: Value = client
            .post(format!("{base}/api/workspaces"))
            .json(&json!({ "name": "Demo WS", "cwd": dir.display().to_string() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let ws_id = ws_res["workspace"]["id"].as_str().unwrap().to_string();
        let ws_patch: Value = client
            .patch(format!("{base}/api/workspaces/{ws_id}"))
            .json(&json!({ "name": "Renamed WS" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ws_patch["workspace"]["name"], "Renamed WS");
        let proj_res: Value = client
            .post(format!("{base}/api/workspaces/{ws_id}/projects"))
            .json(&json!({ "name": "Sub Proj" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let proj_id = proj_res["id"].as_str().unwrap().to_string();
        let proj_patch: Value = client
            .patch(format!("{base}/api/projects/{proj_id}"))
            .json(&json!({ "name": "Renamed Proj" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(proj_patch["project"]["name"], "Renamed Proj");
        let proj_del = client.delete(format!("{base}/api/projects/{proj_id}")).send().await.unwrap();
        assert!(proj_del.status().is_success());
        let ws_del = client.delete(format!("{base}/api/workspaces/{ws_id}")).send().await.unwrap();
        assert!(ws_del.status().is_success());

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
