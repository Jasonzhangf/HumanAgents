use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::Stream;
use ha_runtime::KernelRuntime;
use ha_types::ImageAttachment;
use serde::Deserialize;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<KernelRuntime>,
    pub ui_root: PathBuf,
}

pub fn build_router(runtime: Arc<KernelRuntime>, ui_root: PathBuf) -> Router {
    let state = AppState { runtime, ui_root };
    Router::new()
        .route("/api/health", get(health))
        .route("/api/liveness", get(liveness))
        .route("/api/auth/session", get(auth_session))
        .route("/api/runtime/status", get(runtime_status))
        .route("/api/dashboard", get(runtime_status))
        .route("/api/scope/status", get(scope_status))
        .route("/api/events", get(sse_events))
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route("/api/tasks/{id}", get(get_task))
        .route("/api/tasks/{id}/stop", post(stop_task))
        .route("/api/tasks/{id}/steer", post(steer_task))
        .route("/api/tasks/{id}/checkpoints", get(get_checkpoints))
        .route("/api/tasks/{id}/journal", get(get_journal))
        .route("/api/projects/{id}/concurrency", post(set_project_concurrency))
        .route("/api/chat", post(post_chat))
        .route("/", get(serve_index))
        .route("/app.js", get(serve_app_js))
        .route("/styles.css", get(serve_styles_css))
        .with_state(state)
}

async fn health(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "engine": "rust",
        "tasks": st.runtime.list_tasks(None).len(),
    }))
}

async fn liveness(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.runtime_status())
}

async fn auth_session() -> Json<Value> {
    Json(json!({ "authenticated": true, "local": true }))
}

async fn runtime_status(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.runtime_status())
}

#[derive(Deserialize)]
struct ScopeQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

async fn scope_status(State(st): State<AppState>, Query(q): Query<ScopeQuery>) -> Json<Value> {
    let agent = q.agent_key.as_deref().unwrap_or("gp-mvp:ceo");
    Json(st.runtime.scope_status(agent, q.project_id.as_deref()))
}

async fn sse_events(
    State(st): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.runtime.subscribe_events();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(val) => Some(Ok(Event::default().event("update").data(val.to_string()))),
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[derive(Deserialize)]
struct ListTasksQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
}

async fn list_tasks(State(st): State<AppState>, Query(q): Query<ListTasksQuery>) -> Json<Value> {
    Json(json!({ "tasks": st.runtime.list_tasks(q.project_id.as_deref()) }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateTaskBody {
    title: Option<String>,
    directive: String,
    project_id: Option<String>,
    agent_key: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    write_scope: Vec<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

async fn create_task(
    State(st): State<AppState>,
    Json(body): Json<CreateTaskBody>,
) -> Response {
    let title = body
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| body.directive.chars().take(60).collect());
    match st.runtime.create_task(
        ha_operators::task_ops::TaskCreateInput {
            title,
            directive: body.directive,
            project_id: body.project_id,
            agent_key: body.agent_key,
            depends_on: body.depends_on,
            write_scope: body.write_scope,
            images: body.images,
            ..Default::default()
        },
        true,
    ) {
        Ok(task) => (StatusCode::CREATED, Json(json!(task))).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn get_task(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => Json(json!(t)).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
struct StopBody {
    reason: Option<String>,
}

async fn stop_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<StopBody>>,
) -> Response {
    let reason = body.and_then(|b| b.0.reason).unwrap_or_else(|| "operator-stop".into());
    match st.runtime.stop_task(&id, &reason).await {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::NOT_FOUND, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
struct SteerBody {
    directive: String,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

async fn steer_task(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<SteerBody>,
) -> Response {
    match st.runtime.steer_task(&id, &body.directive, body.images).await {
        Ok(t) => Json(json!(t)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

async fn get_checkpoints(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Response {
    match st.runtime.get_task(&id) {
        Some(t) => {
            let layers = st.runtime.store.get_checkpoint_index_layers(&id);
            Json(json!({
                "taskId": id,
                "checkpoints": t.snapshot.checkpoints,
                "indexLayers": layers,
            }))
            .into_response()
        }
        None => (StatusCode::NOT_FOUND, Json(json!({ "error": "unknown task" }))).into_response(),
    }
}

async fn get_journal(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let entries = st.runtime.store.replay(&st.runtime.store.journal_path(&id));
    Json(json!({ "taskId": id, "entries": entries }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConcurrencyBody {
    high_concurrency: Option<bool>,
    max_concurrency: Option<usize>,
}

async fn set_project_concurrency(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ConcurrencyBody>,
) -> Json<Value> {
    let updated = st
        .runtime
        .set_project_concurrency(&id, body.high_concurrency, body.max_concurrency);
    Json(json!({
        "projectId": id,
        "concurrency": updated,
        "globalMaxConcurrency": st.runtime.config.max_concurrent_tasks,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatBody {
    input: Option<String>,
    text: Option<String>,
    agent_key: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

async fn post_chat(State(st): State<AppState>, Json(body): Json<ChatBody>) -> Response {
    let raw_text = body.input.or(body.text).unwrap_or_default().trim().to_string();
    let text = if raw_text.is_empty() && !body.images.is_empty() {
        "请分析我附上的图片".to_string()
    } else {
        raw_text
    };
    if text.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "input or images is required" }))).into_response();
    }
    if let Some(tid) = body.task_id.as_deref() {
        if let Ok(t) = st.runtime.steer_task(tid, &text, body.images.clone()).await {
            return Json(json!({ "decision": { "kind": "steered", "taskId": tid }, "task": t })).into_response();
        }
    }
    match st.runtime.create_task(
        ha_operators::task_ops::TaskCreateInput {
            title: text.chars().take(60).collect(),
            directive: text,
            agent_key: body.agent_key,
            images: body.images,
            ..Default::default()
        },
        true,
    ) {
        Ok(t) => Json(json!({ "decision": { "kind": "dispatch" }, "task": t })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

fn serve_static(ui_root: &PathBuf, file: &str, content_type: &'static str) -> Response {
    match fs::read(ui_root.join(file)) {
        Ok(bytes) => ([(header::CONTENT_TYPE, content_type)], bytes).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn serve_index(State(st): State<AppState>) -> Response {
    serve_static(&st.ui_root, "index.html", "text/html; charset=utf-8")
}

async fn serve_app_js(State(st): State<AppState>) -> Response {
    serve_static(&st.ui_root, "app.js", "application/javascript; charset=utf-8")
}

async fn serve_styles_css(State(st): State<AppState>) -> Response {
    serve_static(&st.ui_root, "styles.css", "text/css; charset=utf-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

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
        assert_eq!(fetched["status"], "succeeded");

        handle.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
