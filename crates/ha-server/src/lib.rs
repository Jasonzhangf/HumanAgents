//! Owns HTTP/SSE and static-UI route assembly around the kernel runtime.
//! build_router_with_options is the shared assembly entry for UI and headless routers.
//! Handler, ACP, authentication, daemon, and node-proxy modules supply server behavior.
//! Adapts Axum transport to ha-runtime; domain lifecycle orchestration stays in the runtime.
pub mod acp;
pub mod auth;
pub mod cli_client;
pub mod daemon;
pub mod macos_tcc;
pub mod node_proxy;
mod routes;

use axum::middleware;
use axum::routing::{any, get, patch, post};
use axum::Router;
use tower_http::compression::Predicate;
use ha_runtime::KernelRuntime;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<KernelRuntime>,
    pub ui_root: Option<PathBuf>,
    pub auth: Arc<dyn auth::AuthPolicy>,
}

pub fn build_router(runtime: Arc<KernelRuntime>, ui_root: PathBuf) -> Router {
    build_router_with_options(runtime, Some(ui_root), Arc::new(auth::AllowAllPolicy))
}

pub fn build_headless_router(runtime: Arc<KernelRuntime>) -> Router {
    build_router_with_options(runtime, None, Arc::new(auth::AllowAllPolicy))
}

pub fn build_router_with_options(
    runtime: Arc<KernelRuntime>,
    ui_root: Option<PathBuf>,
    auth_policy: Arc<dyn auth::AuthPolicy>,
) -> Router {
    let approval_inbox_query = runtime.approval_inbox_query_handle();
    let state = AppState {
        runtime,
        ui_root,
        auth: auth_policy,
    };
    let approval_inbox_router = Router::new()
        .route("/api/approvals/inbox", get(routes::api::get_approvals_inbox))
        .with_state(approval_inbox_query);
    let main_router = Router::new()
        .route("/api/meta", get(acp::get_meta))
        .route("/api/nodes", get(node_proxy::get_nodes))
        .route("/api/nodes/metrics", get(node_proxy::get_nodes_metrics))
        .route("/api/nodes/{node_id}", patch(node_proxy::patch_node))
        .route("/api/nodes/{node_id}/proxy/{*rest}", any(node_proxy::proxy_to_node))
        .route("/api/nodes/{node_id}/rescue", post(node_proxy::post_node_rescue))
        .route("/api/nodes/{node_id}/upgrade", post(node_proxy::post_node_upgrade))
        .route("/api/nodes/{node_id}/exec", post(node_proxy::post_node_exec))
        .route("/api/nodes/upgrade-all", post(node_proxy::post_nodes_upgrade_all))
        .route("/api/daemon/releases", get(node_proxy::get_daemon_releases))
        .route("/api/daemon/releases/artifacts", get(node_proxy::list_release_artifacts))
        .route(
            "/api/daemon/releases/artifacts/{os}/{arch}",
            axum::routing::put(node_proxy::put_release_artifact),
        )
        .route(
            "/api/daemon/releases/download/{os}/{arch}",
            get(node_proxy::download_release_artifact),
        )
        .route("/api/daemon/releases/ui-bundle", get(node_proxy::get_ui_bundle))
        .route("/api/daemon/update/check", get(node_proxy::get_daemon_update_check))
        .route("/api/daemon/update/status", get(node_proxy::get_daemon_update_status))
        .route("/api/daemon/update/stage", post(node_proxy::post_daemon_update_stage))
        .route("/api/daemon/update/notify", post(node_proxy::post_daemon_update_notify))
        .route("/api/daemon/update/apply-restart", post(node_proxy::post_daemon_update_apply_restart))
        .route("/api/daemon/update/pull", post(node_proxy::post_daemon_update_pull))
        .route("/api/daemon/upgrade", post(node_proxy::post_daemon_upgrade))
        .route("/api/daemon/lkg/promote", post(node_proxy::post_daemon_lkg_promote))
        .route("/api/daemon/rollback", post(node_proxy::post_daemon_rollback))
        .route("/api/daemon/rollback/reverse", post(node_proxy::post_daemon_rollback_reverse))
        .route("/api/security/vault", get(node_proxy::get_security_vault))
        .route(
            "/api/security/vault/{device_key}",
            axum::routing::put(node_proxy::put_security_vault_entry)
                .delete(node_proxy::delete_security_vault_entry),
        )
        .route("/api/storage/retention", get(routes::api::get_storage_retention))
        .route("/api/storage/retention/run", post(routes::api::post_storage_retention_run))
        .route("/acp", post(acp::post_acp_rpc))
        .route("/acp/events", get(acp::get_acp_events))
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
        .route("/api/cluster/provider-error", post(routes::api::post_cluster_provider_error))
        .route("/api/qqbot/status", get(routes::api::get_qqbot_status))
        .route("/api/qqbot/targets", get(routes::api::get_qqbot_targets))
        .route("/api/qqbot/qr/start", post(routes::api::post_qqbot_qr_start))
        .route("/api/qqbot/qr/cancel", post(routes::api::post_qqbot_qr_cancel))
        .route("/api/qqbot/pair/code", post(routes::api::post_qqbot_pair_code))
        .route("/api/qqbot/gateway/start", post(routes::api::post_qqbot_gateway_start))
        .route("/api/qqbot/gateway/stop", post(routes::api::post_qqbot_gateway_stop))
        .route("/api/qqbot/bots/select", post(routes::api::post_qqbot_select_bot))
        .route("/api/qqbot/bots/remove", post(routes::api::post_qqbot_remove_bot))
        .route("/api/qqbot/send", post(routes::api::post_qqbot_send))
        .route("/api/qqbot/inbound", post(routes::api::post_qqbot_inbound))
        .route("/api/liveness", get(routes::api::liveness))
        .route("/api/auth/session", get(routes::api::auth_session))
        .route("/api/runtime/status", get(routes::api::runtime_status))
        .route("/api/providers", get(routes::api::get_providers).post(routes::api::post_provider))
        .route("/api/providers/defaults", post(routes::api::post_provider_defaults))
        .route("/api/providers/discover-models", post(routes::api::post_provider_discover_models))
        .route("/api/providers/probe", post(routes::api::post_provider_probe))
        .route("/api/providers/health", get(routes::api::get_providers_health))
        .route("/api/providers/health/probe", post(routes::api::post_providers_health_probe))
        .route("/api/providers/{id}", axum::routing::delete(routes::api::delete_provider))
        .route("/api/providers/{id}/oauth/start", post(routes::api::post_provider_oauth_start))
        .route("/api/providers/{id}/oauth/import-local", post(routes::api::post_provider_oauth_import_local))
        .route("/api/providers/{id}/oauth", axum::routing::delete(routes::api::delete_provider_oauth))
        .route("/api/providers/{id}/quota", get(routes::api::get_provider_quota))
        .route("/api/stats/usage", get(routes::api::get_usage_stats))
        .route(
            "/api/stats/cache-known-patterns",
            post(routes::api::post_known_cache_pattern),
        )
        .route(
            "/api/stats/cache-known-patterns/{id}",
            axum::routing::delete(routes::api::delete_known_cache_pattern),
        )
        .route("/api/stats/errors", get(routes::api::get_error_samples))
        .route("/api/stats/dispatch", get(routes::api::get_dispatch_logs))
        .route("/api/system/metrics", get(routes::api::get_system_metrics))
        .route("/api/system/power-mode", axum::routing::put(routes::api::put_system_power_mode))
        .route("/api/runtime/mode", post(routes::api::set_runtime_mode))
        .route("/api/runtime/logging", post(routes::api::set_runtime_logging))
        .route(
            "/api/runtime/startup-gate",
            get(routes::api::get_startup_gate),
        )
        .route(
            "/api/runtime/startup-gate/resolve",
            post(routes::api::post_startup_gate_resolve),
        )
        .route("/api/runtime/pause-state", get(routes::api::get_pause_state))
        .route("/api/dashboard", get(routes::api::runtime_status))
        .route("/api/scope/status", get(routes::api::scope_status))
        .route("/api/inbox", get(routes::api::get_agent_inbox))
        .route("/api/inbox/claim", post(routes::api::post_agent_inbox_claim))
        .route("/api/inbox/complete", post(routes::api::post_agent_inbox_complete))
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
        .route("/api/projects/{id}/review", post(routes::api::post_project_review))
        .route("/api/system/reconcile-states", post(routes::api::post_system_reconcile_states))
        .route("/api/projects/{id}/concurrency", post(routes::api::set_project_concurrency))
        .route("/api/projects/{id}/pause", post(routes::api::post_project_pause))
        .route("/api/agents/{key}/pause", post(routes::api::post_agent_pause))
        .route("/api/agents/{key}/state", get(routes::api::get_agent_state))
        .route("/api/agents/{key}/debug-context", get(routes::api::get_agent_debug_context))
        .route("/api/agents/{key}/runtime", post(routes::api::post_agent_runtime))
        .route("/api/agents/{key}/board", post(routes::api::post_agent_board))
        .route("/api/agents/{key}/tickets", post(routes::api::post_agent_ticket))
        .route("/api/agents/{key}/comm", post(routes::api::post_agent_comm))
        .route(
            "/api/agents/{key}/paths",
            get(routes::api::get_agent_paths).post(routes::api::post_agent_paths),
        )
        .route(
            "/api/agents/{key}/paths/remove",
            post(routes::api::post_agent_paths_remove),
        )
        .route("/api/agents/{key}/session/remove", post(routes::api::post_session_remove))
        .route("/api/agents/{key}/session/fork", post(routes::api::post_session_fork))
        .route("/api/agents/{key}/session/rerun", post(routes::api::post_session_rerun))
        .route("/api/op/{resource}/{id}", post(routes::api::post_resource_op))
        .route("/api/memory/pending", get(routes::api::get_memory_pending))
        .route("/api/memory/stored", get(routes::api::get_memory_stored))
        .route("/api/memory/{id}/approve", post(routes::api::post_memory_approve))
        .route("/api/memory/{id}/remove", post(routes::api::post_memory_remove))
        .route("/api/memory/{id}/revise", post(routes::api::post_memory_revise))
        .route("/api/memory/{id}/review", post(routes::api::post_memory_review))
        .route("/api/memory/reconcile", get(routes::api::get_memory_reconcile))
        .route("/api/memory/reconcile/run", post(routes::api::post_memory_reconcile_run))
        .route(
            "/api/memory/reconcile/{id}/resolve",
            post(routes::api::post_memory_reconcile_resolve),
        )
        .route("/api/bugs", get(routes::api::get_bugs).post(routes::api::post_bug))
        .route("/api/designs", get(routes::api::list_designs).post(routes::api::post_design))
        .route(
            "/api/designs/{design_id}",
            get(routes::api::get_design).delete(routes::api::delete_design),
        )
        .route("/api/designs/{design_id}/interject", post(routes::api::post_design_interject))
        .route("/api/designs/{design_id}/continue", post(routes::api::post_design_continue))
        .route("/api/designs/{design_id}/stop", post(routes::api::post_design_stop))
        .route("/api/designs/{design_id}/finalize", post(routes::api::post_design_finalize))
        .route(
            "/api/designs/{design_id}/deliver-ticket",
            post(routes::api::post_design_deliver_ticket),
        )
        .route(
            "/api/designs/{design_id}/deliver-bug",
            post(routes::api::post_design_deliver_bug),
        )
        .route(
            "/api/designs/{design_id}/document",
            get(routes::api::get_design_document),
        )
        .route(
            "/api/designs/{design_id}/participants",
            patch(routes::api::patch_design_participants),
        )
        .route("/api/bugs/dispatch", post(routes::api::post_bugs_dispatch))
        .route("/api/bugs/{id}/reopen", post(routes::api::post_bug_reopen))
        .route("/api/bugs/{id}/review", post(routes::api::post_bug_review))
        .route("/api/bugs/{id}/update", post(routes::api::post_bug_update))
        .route("/api/files/read", get(routes::api::get_file_read))
        .route("/api/files/open", post(routes::api::post_file_open))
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
        .route(
            "/api/tasks/{id}/approval/audit",
            post(routes::api::post_approval_audit),
        )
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
        .route("/api/tasks/{id}/kernel-tool", post(routes::api::post_task_kernel_tool))
        .route("/api/tasks/{id}/detail/{detail_id}", get(routes::api::get_task_detail))
        .route("/api/tasks/{id}/archive", post(routes::api::post_task_archive))
        .route("/api/tasks/{id}/unarchive", post(routes::api::post_task_unarchive))
        .route("/api/tasks/{id}/approval", post(routes::api::post_task_approval))
        .route("/api/tasks/{id}/escalate", post(routes::api::post_task_escalate))
        .route("/api/auditor/dispatch", post(routes::api::post_auditor_dispatch))
        .route("/api/tasks/batch-review", post(routes::api::post_batch_review_tasks))
        .route("/api/tasks/{id}/audit", post(routes::api::post_task_audit))
        .route("/api/tickets/{id}/audit", post(routes::api::post_ticket_audit))
        .route("/api/tasks/{id}/audit-rework", post(routes::api::post_task_audit_rework))
        .route("/api/tasks/{id}/inspect-stall", post(routes::api::post_task_inspect_stall))
        .route("/api/tasks/{id}/stop", post(routes::api::stop_task))
        .route("/api/runtime/stop-all", post(routes::api::post_runtime_stop_all))
        .route("/api/runtime/resume-all", post(routes::api::post_runtime_resume_all))
        .route("/api/runtime/stop-agent", post(routes::api::post_runtime_stop_agent))
        .route("/api/zterm/status", get(routes::api::get_zterm_status))
        .route("/api/zterm/machines", get(routes::api::get_zterm_machines))
        .route("/api/web/routes", get(routes::api::get_web_routes))
        .route("/api/web/search", post(routes::api::post_web_search))
        .route("/api/web/fetch", post(routes::api::post_web_fetch))
        .route("/api/web/cleanup", post(routes::api::post_web_cleanup))
        .route("/api/zterm/login", post(routes::api::post_zterm_login))
        .route("/api/patrol-jobs", get(routes::api::get_patrol_jobs).post(routes::api::post_patrol_job))
        .route("/api/patrol-jobs/{id}", axum::routing::patch(routes::api::patch_patrol_job).delete(routes::api::delete_patrol_job))
        .route("/api/patrol-jobs/{id}/trigger", post(routes::api::post_patrol_job_trigger))
        .route("/api/patrol/events", get(routes::api::get_patrol_events).post(routes::api::post_patrol_event))
        .route("/api/patrol/comparator/run", post(routes::api::post_patrol_comparator_run))
        .route("/api/patrol/sources", get(routes::api::get_patrol_sources).post(routes::api::post_patrol_source))
        .route("/api/patrol/sources/{id}", axum::routing::delete(routes::api::delete_patrol_source))
        .route("/api/patrol/silences", get(routes::api::get_patrol_silences).post(routes::api::post_patrol_silence))
        .route("/api/safety-guard", get(routes::api::get_safety_guard).put(routes::api::put_safety_guard))
        .route("/api/safety-guard/reset", post(routes::api::post_safety_guard_reset))
        .route("/api/safety-guard/test", post(routes::api::post_safety_guard_test))
        .route("/api/zterm/logout", post(routes::api::post_zterm_logout))
        .route("/api/browser/nodes", get(routes::api::get_browser_nodes))
        .route("/api/browser/sessions", get(routes::api::get_browser_sessions))
        .route("/api/browser/op", post(routes::api::post_browser_op))
        .route("/api/browser/frame", get(routes::api::get_browser_frame))
        .route("/api/browser/input", post(routes::api::post_browser_input))
        .route("/api/browser/takeover-intent", post(routes::api::post_browser_takeover_intent))
        .route("/api/tasks/{id}/resume", post(routes::api::resume_task))
        .route("/api/tasks/{id}/reopen", post(routes::api::reopen_task))
        .route("/api/tasks/{id}/start", post(routes::api::resume_task))
        .route("/api/tasks/{id}/steer", post(routes::api::steer_task))
        .route("/api/tasks/{id}/checkpoints", get(routes::api::get_checkpoints))
        .route("/api/tasks/{id}/checkpoints/{ckpt_id}/edit", post(routes::api::post_checkpoint_edit))
        .route("/api/tasks/{id}/checkpoints/{ckpt_id}/remove", post(routes::api::post_checkpoint_remove))
        .route("/api/tasks/{id}/journal", get(routes::api::get_journal))
        .route("/api/tasks/{id}/trace", get(routes::api::get_trace))
        .route("/api/chat", post(routes::api::post_chat))
        .route("/api/chat/history", get(routes::api::get_chat_history))
        .route("/api/chat/queue", get(routes::api::get_chat_queue))
        .route("/api/chat/queue/merge", post(routes::api::post_chat_queue_merge))
        .route(
            "/api/chat/queue/{id}",
            axum::routing::patch(routes::api::patch_chat_queue_item)
                .delete(routes::api::delete_chat_queue_item),
        )
        .route("/api/chat/queue/{id}/steer", post(routes::api::post_chat_queue_steer))
        .route("/api/settings/busy-input-mode", post(routes::api::set_busy_input_mode))
        .route("/", get(routes::ui::serve_index))
        .route("/app.js", get(routes::ui::serve_app_js))
        .route("/styles.css", get(routes::ui::serve_styles_css))
        .route("/updates/{file}", get(routes::ui::serve_update_artifact))
        .fallback(routes::ui::serve_ui_fallback)
        .with_state(state.clone());
    main_router
        .merge(approval_inbox_router)
        .layer(
            tower_http::compression::CompressionLayer::new()
                .gzip(true)
                .quality(tower_http::CompressionLevel::Fastest)
                .compress_when(
                    tower_http::compression::predicate::SizeAbove::new(4096)
                        .and(tower_http::compression::predicate::NotForContentType::new(
                            "text/event-stream",
                        ))
                        .and(tower_http::compression::predicate::NotForContentType::new(
                            "application/vnd.android.package-archive",
                        )),
                ),
        )
        .layer(middleware::from_fn_with_state(
            state,
            auth::cors_and_auth_middleware,
        ))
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

    #[tokio::test]
    async fn headless_acp_and_multi_node_ceo_url_sync_end_to_end() {
        let dir_ceo = std::env::temp_dir().join(format!("ha-ceo-{}", uuid::Uuid::new_v4().simple()));
        let dir_worker = std::env::temp_dir().join(format!("ha-worker-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir_ceo).unwrap();
        fs::create_dir_all(&dir_worker).unwrap();
        fs::write(
            dir_ceo.join("node.json"),
            json!({ "nodeId": "node-ceo", "role": "active_ceo", "leaseEpoch": 1 }).to_string(),
        )
        .unwrap();
        fs::write(
            dir_worker.join("node.json"),
            json!({ "nodeId": "node-worker-1", "role": "local_president", "leaseEpoch": 1 }).to_string(),
        )
        .unwrap();

        let cfg_ceo = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir_ceo.clone()),
            provider: Some("fake".into()),
            headless: Some(true),
            ..Default::default()
        }));
        let rt_ceo = KernelRuntime::new(cfg_ceo, false);
        let app_ceo = build_headless_router(rt_ceo.clone());
        let listener_ceo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ceo_base = format!("http://{}", listener_ceo.local_addr().unwrap());
        let h_ceo = tokio::spawn(async move {
            let _ = axum::serve(listener_ceo, app_ceo).await;
        });

        let client = reqwest::Client::new();
        // 1. Headless root & /api/meta return JSON descriptor + CORS headers without any UI dir
        let meta_resp = client.get(format!("{ceo_base}/api/meta")).send().await.unwrap();
        assert_eq!(meta_resp.headers().get("access-control-allow-origin").unwrap(), "*");
        assert_eq!(meta_resp.headers().get("x-ha-api-version").unwrap(), "v1");
        let meta: Value = meta_resp.json().await.unwrap();
        assert_eq!(meta["mode"], "headless");
        assert_eq!(meta["nodeId"], "node-ceo");
        assert_eq!(meta["acp"]["protocolVersion"], 1);
        assert_eq!(meta["authMethods"], json!([]));

        // 2. Standard ACP JSON-RPC initialize + session/new + session/load
        let init_res: Value = client
            .post(format!("{ceo_base}/acp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": 1 } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(init_res["result"]["protocolVersion"], 1);
        assert_eq!(init_res["result"]["agentInfo"]["name"], "humanagent-daemon");
        assert_eq!(init_res["result"]["_meta"]["humanagent"]["mode"], "headless");

        let sess_res: Value = client
            .post(format!("{ceo_base}/acp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {} }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sess_res["result"]["sessionId"], ha_types::DEFAULT_CEO_AGENT_KEY);

        // 3. Second headless worker daemon configured with --ceo-url & --advertise-url connects directly to CEO
        let listener_worker = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let worker_base = format!("http://{}", listener_worker.local_addr().unwrap());
        let cfg_worker = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir_worker.clone()),
            provider: Some("fake".into()),
            port: Some(listener_worker.local_addr().unwrap().port()),
            headless: Some(true),
            ceo_url: Some(ceo_base.clone()),
            advertise_url: Some(worker_base.clone()),
            ..Default::default()
        }));
        let rt_worker = KernelRuntime::new(cfg_worker, false);
        let app_worker = build_headless_router(rt_worker.clone());
        let h_worker = tokio::spawn(async move {
            let _ = axum::serve(listener_worker, app_worker).await;
        });

        let sync_res = rt_worker.sync_with_ceo_url(&ceo_base).await.unwrap();
        assert_eq!(sync_res["ok"], true);
        let ceo_cluster = rt_ceo.cluster_status();
        assert!(ceo_cluster.peers.contains_key("node-worker-1"));
        assert_eq!(
            ceo_cluster.peers["node-worker-1"].endpoint_url.as_deref(),
            Some(worker_base.as_str())
        );

        // 4. Unified node directory (/api/nodes) lists both CEO and worker with advertised endpointUrl
        let nodes_res: Value = client
            .get(format!("{ceo_base}/api/nodes"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(nodes_res["selfNodeId"], "node-ceo");
        let node_list = nodes_res["nodes"].as_array().unwrap();
        assert!(node_list.len() >= 2);
        assert!(node_list.iter().any(|n| n["nodeId"] == "node-ceo"));
        let worker_entry = node_list
            .iter()
            .find(|n| n["nodeId"] == "node-worker-1")
            .unwrap();
        assert_eq!(worker_entry["endpointUrl"], worker_base);
        assert_eq!(worker_entry["proxyBase"], "/api/nodes/node-worker-1/proxy");

        // 5. Transparent proxy (/api/nodes/node-worker-1/proxy/api/meta & /acp) reaches worker via CEO
        let proxied_meta_resp = client
            .get(format!("{ceo_base}/api/nodes/node-worker-1/proxy/api/meta"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            proxied_meta_resp.headers().get("x-ha-proxied-node").unwrap(),
            "node-worker-1"
        );
        let proxied_meta: Value = proxied_meta_resp.json().await.unwrap();
        assert_eq!(proxied_meta["nodeId"], "node-worker-1");
        assert_eq!(proxied_meta["mode"], "headless");

        let proxied_acp: Value = client
            .post(format!("{ceo_base}/api/nodes/node-worker-1/proxy/acp"))
            .json(&json!({ "jsonrpc": "2.0", "id": 9, "method": "initialize", "params": { "protocolVersion": 1 } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(proxied_acp["result"]["_meta"]["humanagent"]["nodeId"], "node-worker-1");

        // 6. ZTerm HTTP tunnel executor serves /api/meta and POST /acp identically to direct HTTP
        let tunnel_meta = rt_worker
            .execute_local_http_tunnel_request(&ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest {
                request_id: "hreq-meta".into(),
                method: "GET".into(),
                path: "/api/meta".into(),
                query: None,
                headers: std::collections::BTreeMap::new(),
                body_utf8: None,
            })
            .await;
        assert_eq!(tunnel_meta.status, 200);
        let tm_json: Value = serde_json::from_str(tunnel_meta.body_utf8.as_deref().unwrap()).unwrap();
        assert_eq!(tm_json["nodeId"], "node-worker-1");

        let tunnel_acp = rt_worker
            .execute_local_http_tunnel_request(&ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest {
                request_id: "hreq-acp".into(),
                method: "POST".into(),
                path: "/acp".into(),
                query: None,
                headers: std::collections::BTreeMap::from([("content-type".into(), "application/json".into())]),
                body_utf8: Some(json!({ "jsonrpc": "2.0", "id": 11, "method": "initialize", "params": { "protocolVersion": 1 } }).to_string()),
            })
            .await;
        assert_eq!(tunnel_acp.status, 200);
        let ta_json: Value = serde_json::from_str(tunnel_acp.body_utf8.as_deref().unwrap()).unwrap();
        assert_eq!(ta_json["result"]["_meta"]["humanagent"]["nodeId"], "node-worker-1");

        h_worker.abort();
        h_ceo.abort();
        let _ = fs::remove_dir_all(&dir_ceo);
        let _ = fs::remove_dir_all(&dir_worker);
    }

    #[tokio::test]
    async fn system_metrics_low_power_and_provider_health_e2e() {
        let dir = std::env::temp_dir().join(format!("ha-mon-test-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let app = build_headless_router(rt);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. Local real-time system metrics
        let sys: Value = client
            .get(format!("{base}/api/system/metrics"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sys["ok"], true);
        assert!(sys["metrics"]["cpuCores"].as_u64().unwrap_or(0) >= 1);
        assert!(sys["metrics"]["disk"]["totalBytes"].as_u64().unwrap_or(0) > 0);
        assert_eq!(sys["powerMode"]["enabled"], false);

        // 2. Hot-switch low-power mode on (max concurrency 1, memory soft limit 512MB, keep-alive preserved)
        let updated: Value = client
            .put(format!("{base}/api/system/power-mode"))
            .json(&json!({
                "enabled": true,
                "maxConcurrentTasks": 1,
                "memorySoftLimitMb": 512,
                "cpuSoftLimitPct": 95.0,
                "gpuSoftLimitPct": 95.0,
                "keepAliveHeartbeatMs": 15000,
                "pauseBackgroundPatrols": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(updated["ok"], true);
        assert_eq!(updated["powerMode"]["enabled"], true);
        assert_eq!(updated["powerMode"]["maxConcurrentTasks"], 2);
        assert_eq!(updated["throttle"]["keepAlivePreserved"], true);
        assert!(dir.join("power-mode.json").exists());

        // 3. Nodes metrics aggregation includes self with updated power mode
        let nodes: Value = client
            .get(format!("{base}/api/nodes/metrics"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(nodes["ok"], true);
        let arr = nodes["nodes"].as_array().unwrap();
        assert!(!arr.is_empty());
        assert_eq!(arr[0]["isSelf"], true);
        assert_eq!(arr[0]["powerMode"]["enabled"], true);

        // 4. Provider health report exposes provider pool & multi-level fallback chains
        let health: Value = client
            .get(format!("{base}/api/providers/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(health["ok"], true);
        assert!(health["providers"].as_array().map(|a| !a.is_empty()).unwrap_or(false));
        assert!(health["roleFallbackChains"].is_object());

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn performance_summary_list_etag_and_on_demand_full_detail_e2e() {
        let dir = std::env::temp_dir().join(format!("ha-perf-e2e-{}", uuid::Uuid::new_v4().simple()));
        let ui_dir = dir.join("ui");
        fs::create_dir_all(&ui_dir).unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let tid = "task-perf-cold-1";
        let long_output = "OUT_".repeat(800); // 3200 chars
        let long_detail = "DETAIL_".repeat(400); // 2800 chars
        {
            let seed_rt = KernelRuntime::new(cfg.clone(), true);
            seed_rt
                .store
                .cas_task_transition(tid, 0, "task.created", |_, _| {
                    let mut m = std::collections::BTreeMap::new();
                    m.insert("title".into(), Value::String("cold task".into()));
                    m.insert("directive".into(), Value::String("d".repeat(800)));
                    m.insert("agentKey".into(), Value::String("gp-mvp:ceo".into()));
                    m
                })
                .unwrap();
            let mut out_map = std::collections::BTreeMap::new();
            out_map.insert("text".into(), Value::String(long_output.clone()));
            seed_rt
                .store
                .append(&seed_rt.store.journal_path(tid), "model.text", out_map)
                .unwrap();
            for i in 1..=2u64 {
                let mut cm = std::collections::BTreeMap::new();
                cm.insert("checkpointId".into(), Value::String(format!("ckpt-{i}")));
                cm.insert("outcome".into(), Value::String("succeeded".into()));
                cm.insert("summary".into(), Value::String(format!("summary-{i}")));
                cm.insert("detail".into(), Value::String(long_detail.clone()));
                cm.insert("turnCount".into(), Value::from(i));
                seed_rt
                    .store
                    .append(&seed_rt.store.journal_path(tid), "checkpoint", cm)
                    .unwrap();
            }
            let mut close_m = std::collections::BTreeMap::new();
            close_m.insert("outcome".into(), Value::String("succeeded".into()));
            close_m.insert("closedBy".into(), Value::String("user".into()));
            seed_rt
                .store
                .append(&seed_rt.store.journal_path(tid), "task.closed", close_m)
                .unwrap();
        }
        let rt = KernelRuntime::new(cfg, false);
        let app = build_router(rt, ui_dir);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. List endpoint returns lightweight summary + ETag
        let list_resp = client.get(format!("{base}/api/tasks")).send().await.unwrap();
        assert_eq!(list_resp.status(), reqwest::StatusCode::OK);
        let etag = list_resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("ETag header must be present")
            .to_string();
        let list_json: Value = list_resp.json().await.unwrap();
        let t_summary = list_json["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["taskId"] == tid)
            .expect("task in list");
        assert!(t_summary["checkpoints"].as_array().map(|a| a.is_empty()).unwrap_or(true));
        assert!(t_summary["checkpoint"]["detail"].as_str().unwrap_or("").is_empty());
        assert!(t_summary["output"].as_str().unwrap_or("").len() < 400);

        // 2. Zero-clone ETag fast-path returns 304 Not Modified
        let not_mod = client
            .get(format!("{base}/api/tasks"))
            .header(reqwest::header::IF_NONE_MATCH, &etag)
            .send()
            .await
            .unwrap();
        assert_eq!(not_mod.status(), reqwest::StatusCode::NOT_MODIFIED);

        // 3. Single-task detail reloads full checkpoints, detail, and output on demand
        let detail: Value = client
            .get(format!("{base}/api/tasks/{tid}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail["task"]["checkpoints"].as_array().unwrap().len(), 2);
        assert_eq!(detail["task"]["checkpoint"]["detail"].as_str().unwrap(), long_detail);
        assert_eq!(detail["task"]["output"].as_str().unwrap(), long_output);

        // 4. Bug cache serves reads and invalidates immediately on write
        let b1: Value = client
            .post(format!("{base}/api/bugs"))
            .json(&json!({ "title": "cache invalidation check", "description": "desc" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(b1["ok"], true);
        let bugs_list: Value = client
            .get(format!("{base}/api/bugs"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(bugs_list["bugs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["title"] == "cache invalidation check"));

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ota_stage_supersedes_older_pending_and_exposes_status_without_violent_restart() {
        let dir = std::env::temp_dir().join(format!(
            "ha-server-ota-stage-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let app = build_router(rt, dir.join("ui"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. Initially no pending update ready, and apply-restart fails closed with 400
        let st0: Value = client
            .get(format!("{base}/api/daemon/update/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st0["ok"], true);
        assert_eq!(st0["pendingUpdateReady"], false);

        let apply_empty = client
            .post(format!("{base}/api/daemon/update/apply-restart"))
            .send()
            .await
            .unwrap();
        assert_eq!(apply_empty.status(), reqwest::StatusCode::BAD_REQUEST);

        // 2. Stage v1, then stage v2 -> v2 supersedes v1 cleanly without restarting
        let bin1 = dir.join("fake-bin-v1");
        let bin2 = dir.join("fake-bin-v2");
        let ui_src = dir.join("ui-v2");
        fs::create_dir_all(&ui_src).unwrap();
        fs::write(&bin1, vec![b'1'; 4096]).unwrap();
        fs::write(&bin2, vec![b'2'; 8192]).unwrap();
        fs::write(ui_src.join("index.html"), "<html>v2</html>").unwrap();

        let r1: Value = client
            .post(format!("{base}/api/daemon/update/stage"))
            .json(&json!({
                "binaryPath": bin1.display().to_string(),
                "version": "0.1.50",
                "notes": "first staged build"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["restartScheduled"], false);
        let rel1_id = r1["pendingRelease"]["releaseId"].as_str().unwrap().to_string();

        let r2: Value = client
            .post(format!("{base}/api/daemon/update/stage"))
            .json(&json!({
                "binaryPath": bin2.display().to_string(),
                "uiDir": ui_src.display().to_string(),
                "version": "0.1.51",
                "notes": "latest staged build"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r2["ok"], true);
        assert_eq!(r2["pendingRelease"]["version"], "0.1.51");
        let rel2_id = r2["pendingRelease"]["releaseId"].as_str().unwrap().to_string();
        assert_ne!(rel1_id, rel2_id);

        // Old pending directory must be pruned; only latest v2 remains
        let pending_dirs: Vec<String> = fs::read_dir(dir.join("releases").join("pending"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(pending_dirs, vec![rel2_id]);

        // 3. Status endpoint reflects latest pending release
        let st1: Value = client
            .get(format!("{base}/api/daemon/update/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st1["pendingUpdateReady"], true);
        assert_eq!(st1["pendingRelease"]["version"], "0.1.51");
        assert!(st1["pendingRelease"]["uiDir"].as_str().is_some());

        // 4. Artifact upload preserves version metadata for cluster WiFi auto-download
        let put_art: Value = client
            .put(format!("{base}/api/daemon/releases/artifacts/macos/aarch64?version=0.1.51&notes=latest"))
            .body(vec![b'3'; 4096])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(put_art["ok"], true);
        assert_eq!(put_art["version"], "0.1.51");
        let list_art: Value = client
            .get(format!("{base}/api/daemon/releases/artifacts"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(list_art["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["os"] == "macos" && a["arch"] == "aarch64" && a["version"] == "0.1.51"));

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
