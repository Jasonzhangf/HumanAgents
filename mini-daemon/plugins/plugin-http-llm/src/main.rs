//! Plane 2 — Execution Backend Sidecar: `plugin-http-llm`.
//!
//! Real OpenAI (`/v1/chat/completions`, `/v1/responses`) and Anthropic (`/v1/messages`)
//! streaming/non-streaming client with tools, cache hints, token usage, `/models` discovery,
//! health probing, and deterministic multi-turn scripted echo mode.

mod anthropic_cache;
mod client;
mod client_helpers;
mod codex_oauth;
mod echo;
mod sse_parser;
mod wire_tools;

use client::{discover_models, invoke_remote_llm, probe_provider};
use codex_oauth::{
    get_fresh_token, import_local_auth, now_epoch_ms, remove_token, status_view,
    CODEX_OAUTH_TOKEN_URL,
};
use echo::handle_echo_completion;
use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, opt_str, resolve_data_root, run_sidecar_server,
    FnSidecarService, RpcServiceError, SidecarCallContext, SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::path::Path;

fn oauth_status_json(provider_id: &str, view: &codex_oauth::CodexOAuthStatusView) -> Value {
    json!({
        "ok": true,
        "providerId": provider_id,
        "authorized": view.authorized,
        "expired": view.expired,
        "accountId": view.account_id,
        "email": view.email,
        "expiresAtMs": view.expires_at_ms,
        "source": view.source,
    })
}

fn oauth_provider_id(params: &Value) -> &str {
    opt_str(params, "providerId")
        .or_else(|| opt_str(params, "provider"))
        .unwrap_or("codex-oauth")
}

#[derive(Clone, Copy)]
enum HttpLlmMethod {
    ProviderList,
    OAuthStart,
    OAuthStatus,
    OAuthImportLocal,
    OAuthDisconnect,
    OAuthRefresh,
    DiscoverModels,
    ProbeProvider,
    LlmComplete,
    LlmStream,
}

// @table:protocols object=HttpLlmMethod module=plugin_http_llm dir=in protocol=plugin_http_llm
const HTTP_LLM_METHOD_TABLE: &[(&str, HttpLlmMethod)] = &[
    ("provider.list", HttpLlmMethod::ProviderList),
    ("oauth.start", HttpLlmMethod::OAuthStart),
    ("provider.oauth_start", HttpLlmMethod::OAuthStart),
    ("oauth.status", HttpLlmMethod::OAuthStatus),
    ("oauth.import_local", HttpLlmMethod::OAuthImportLocal),
    ("provider.oauth_import_local", HttpLlmMethod::OAuthImportLocal),
    ("oauth.disconnect", HttpLlmMethod::OAuthDisconnect),
    ("provider.oauth_disconnect", HttpLlmMethod::OAuthDisconnect),
    ("oauth.refresh", HttpLlmMethod::OAuthRefresh),
    ("provider.discover_models", HttpLlmMethod::DiscoverModels),
    ("provider.probe", HttpLlmMethod::ProbeProvider),
    ("provider.health_probe", HttpLlmMethod::ProbeProvider),
    ("llm.complete", HttpLlmMethod::LlmComplete),
    ("llm.stream", HttpLlmMethod::LlmStream),
];

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let Some((_, action)) = plugin_common::find_rule(HTTP_LLM_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("http-llm method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-http-llm", method));
    };

    match action {
        HttpLlmMethod::ProviderList => Ok(json!({
            "providers": [
                { "id": "echo", "protocol": "hermetic-echo", "streaming": true, "tools": true, "models": ["echo-v1"] },
                { "id": "openai", "protocol": "openai-chat-completions", "streaming": true, "tools": true, "models": ["gpt-4o-mini", "gpt-4.1"] },
                { "id": "openai-responses", "protocol": "openai-responses", "streaming": true, "tools": true, "models": ["gpt-4.1", "o4-mini"] },
                { "id": "codex-oauth", "protocol": "codex-responses", "streaming": true, "tools": true, "models": ["gpt-5.4", "gpt-5.4-mini"] },
                { "id": "anthropic", "protocol": "anthropic-messages", "streaming": true, "tools": true, "models": ["claude-sonnet-4-20250514"] },
            ],
            "pluginVersion": version,
            "rehearsalMode": ctx.rehearsal_mode,
        })),
        HttpLlmMethod::OAuthStart => {
            let pid = oauth_provider_id(&params);
            let data_root = resolve_data_root(&params);
            let view = status_view(&data_root, pid, now_epoch_ms());
            let mut resp = oauth_status_json(pid, &view);
            resp["nextAction"] = json!("oauth.import_local");
            resp["localAuthPath"] = json!("~/.codex/auth.json");
            resp["guidance"] = json!(
                "Browser PKCE is not started in headless sidecar mode. Run `codex login` locally and call `oauth.import_local` (or `provider.oauth_import_local`) to import `~/.codex/auth.json`."
            );
            Ok(resp)
        }
        HttpLlmMethod::OAuthStatus => {
            let pid = oauth_provider_id(&params);
            let data_root = resolve_data_root(&params);
            let view = status_view(&data_root, pid, now_epoch_ms());
            Ok(oauth_status_json(pid, &view))
        }
        HttpLlmMethod::OAuthImportLocal => {
            let pid = oauth_provider_id(&params);
            let data_root = resolve_data_root(&params);
            let local_path = opt_str(&params, "localAuthPath").map(Path::new);
            let view = import_local_auth(&data_root, pid, local_path)
                .map_err(RpcServiceError::internal)?;
            Ok(oauth_status_json(pid, &view))
        }
        HttpLlmMethod::OAuthDisconnect => {
            let pid = oauth_provider_id(&params);
            let data_root = resolve_data_root(&params);
            let removed = remove_token(&data_root, pid).map_err(RpcServiceError::internal)?;
            Ok(json!({
                "ok": true,
                "providerId": pid,
                "removed": removed,
                "authorized": false,
            }))
        }
        HttpLlmMethod::OAuthRefresh => {
            let pid = oauth_provider_id(&params);
            let data_root = resolve_data_root(&params);
            let token_url = opt_str(&params, "tokenUrl").unwrap_or(CODEX_OAUTH_TOKEN_URL);
            let client = reqwest::Client::new();
            let tok = get_fresh_token(&client, &data_root, pid, token_url, true)
                .await
                .map_err(RpcServiceError::internal)?;
            Ok(oauth_status_json(pid, &tok.status_view(now_epoch_ms())))
        }
        HttpLlmMethod::DiscoverModels => {
            if is_hermetic_mode(&params, ctx) {
                Ok(json!({ "ok": true, "provider": "echo", "models": ["echo-v1"], "mode": "echo" }))
            } else {
                discover_models(&params).await
            }
        }
        HttpLlmMethod::ProbeProvider => {
            if is_hermetic_mode(&params, ctx) {
                Ok(json!({ "ok": true, "provider": "echo", "httpStatus": 200, "latencyMs": 0, "mode": "echo" }))
            } else {
                probe_provider(&params).await
            }
        }
        HttpLlmMethod::LlmComplete => {
            if is_hermetic_mode(&params, ctx) {
                Ok(handle_echo_completion(&params, version, false))
            } else {
                invoke_remote_llm(&params, false, version).await
            }
        }
        HttpLlmMethod::LlmStream => {
            if is_hermetic_mode(&params, ctx) {
                Ok(handle_echo_completion(&params, version, true))
            } else {
                invoke_remote_llm(&params, true, version).await
            }
        }
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-http-llm",
        "0.1.0",
        PluginKind::ExecutionBackend,
        PluginRiskTier::Medium,
        vec![
            "llm.complete",
            "llm.stream",
            "provider.list",
            "provider.discover_models",
            "provider.probe",
            "provider.health_probe",
            "oauth.start",
            "oauth.status",
            "oauth.import_local",
            "oauth.disconnect",
            "oauth.refresh",
            "provider.oauth_start",
            "provider.oauth_import_local",
            "provider.oauth_disconnect",
            "llm.echo",
        ],
        vec![
            "llm.complete",
            "llm.stream",
            "provider.list",
            "provider.discover_models",
            "provider.probe",
            "provider.health_probe",
            "oauth.start",
            "oauth.status",
            "oauth.import_local",
            "oauth.disconnect",
            "oauth.refresh",
            "provider.oauth_start",
            "provider.oauth_import_local",
            "provider.oauth_disconnect",
        ],
    );
    let version = meta.version.clone();
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        Box::pin(async move { handle_method(method, params, ctx, &ver).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::{with_stream_notifier, DrainController};
    use sse_parser::parse_sse_stream;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn echo_scripted_multiturn_tool_call_and_inline_trigger() {
        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        };
        let step1 = handle_method(
            "llm.stream",
            json!({
                "provider": "echo",
                "tools": [{ "name": "write_file" }, { "name": "turn.end" }],
                "messages": [{ "role": "user", "content": "please [[tool:write_file:{\"path\":\"a.txt\",\"content\":\"hi\"}]]" }]
            }),
            &ctx,
            "1.0.0",
        )
        .await
        .expect("step1");
        assert_eq!(step1["stopReason"].as_str(), Some("tool_use"));
        assert_eq!(step1["toolCalls"][0]["name"].as_str(), Some("write_file"));
        assert_eq!(step1["toolCalls"][0]["arguments"]["path"].as_str(), Some("a.txt"));

        let step2 = handle_method(
            "llm.stream",
            json!({
                "provider": "echo",
                "tools": [{ "name": "write_file" }, { "name": "turn.end" }],
                "messages": [
                    { "role": "user", "content": "please [[tool:write_file:{\"path\":\"a.txt\",\"content\":\"hi\"}]]" },
                    { "role": "assistant", "content": "" },
                    { "role": "tool", "content": "wrote 2 bytes" }
                ]
            }),
            &ctx,
            "1.0.0",
        )
        .await
        .expect("step2");
        assert_eq!(step2["toolCalls"][0]["name"].as_str(), Some("turn.end"));
        assert!(step2["text"].as_str().unwrap().contains("wrote 2 bytes"));
    }

    #[test]
    fn parses_openai_and_anthropic_sse_tool_deltas_and_usage() {
        let openai = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"x.rs\\\"}\"}}]}}]}\n\n",
            "data: {\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"prompt_tokens_details\":{\"cached_tokens\":4}}}\n\n",
            "data: [DONE]\n"
        );
        let parsed = parse_sse_stream(openai, "openai-chat-completions");
        assert_eq!(parsed["text"].as_str(), Some("Hi "));
        assert_eq!(parsed["reasoning"].as_str(), Some("think "));
        assert_eq!(parsed["toolCalls"][0]["name"].as_str(), Some("read_file"));
        assert_eq!(parsed["toolCalls"][0]["arguments"]["path"].as_str(), Some("x.rs"));
        assert_eq!(parsed["usage"]["cacheReadTokens"].as_u64(), Some(4));

        let anth = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":8}}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"fs.op\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"op\\\":\\\"ls\\\"}\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":7}}\n\n"
        );
        let parsed_a = parse_sse_stream(anth, "anthropic-messages");
        assert_eq!(parsed_a["stopReason"].as_str(), Some("tool_use"));
        assert_eq!(parsed_a["toolCalls"][0]["arguments"]["op"].as_str(), Some("ls"));
        assert_eq!(parsed_a["usage"]["inputTokens"].as_u64(), Some(12));
        assert_eq!(parsed_a["usage"]["cacheReadTokens"].as_u64(), Some(8));
        assert_eq!(parsed_a["usage"]["outputTokens"].as_u64(), Some(7));
    }

    #[test]
    fn parses_responses_sse_and_allows_local_empty_api_key() {
        let local = client::resolve_provider(
            &json!({
                "provider": "rcc-responses",
                "protocol": "openai-responses",
                "baseUrl": "http://127.0.0.1:4444",
                "model": "auto"
            }),
            true,
        )
        .expect("local provider without apiKey should succeed");
        assert_eq!(local.base_url, "http://127.0.0.1:4444");
        assert!(local.api_key.is_empty());

        if std::env::var_os("OPENAI_API_KEY").is_none() {
            assert!(client::resolve_provider(
                &json!({
                    "provider": "openai",
                    "protocol": "openai-responses",
                    "baseUrl": "https://api.openai.com/v1"
                }),
                true,
            )
            .is_err());
        }

        let sse = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hel\"}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"lo\"}\n\n",
            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_9\",\"name\":\"read_file\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.done\",\"output_index\":0,\"call_id\":\"call_9\",\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":9,\"output_tokens\":4}}}\n\n"
        );
        let parsed = parse_sse_stream(sse, "openai-responses");
        assert_eq!(parsed["text"].as_str(), Some("Hello"));
        assert_eq!(parsed["stopReason"].as_str(), Some("tool_use"));
        assert_eq!(parsed["toolCalls"][0]["id"].as_str(), Some("call_9"));
        assert_eq!(parsed["toolCalls"][0]["name"].as_str(), Some("read_file"));
        assert_eq!(parsed["toolCalls"][0]["arguments"]["path"].as_str(), Some("a.rs"));
        assert_eq!(parsed["usage"]["inputTokens"].as_u64(), Some(9));
        assert_eq!(parsed["usage"]["outputTokens"].as_u64(), Some(4));
    }

    #[tokio::test]
    async fn incremental_sse_emits_first_notification_before_response_finishes() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock SSE server");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut req_buf = [0u8; 4096];
            match sock.read(&mut req_buf).await {
                Ok(_) => {}
                Err(err) => panic!("mock server read error: {err}"),
            }
            let headers = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Cache-Control: no-cache\r\n",
                "Connection: close\r\n\r\n"
            );
            sock.write_all(headers.as_bytes()).await.expect("write headers");
            sock.write_all(b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think1\"}}]}\n\n")
                .await
                .expect("write reasoning chunk");
            sock.write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"chunk1 \"}}]}\n\n")
                .await
                .expect("write chunk1");
            sock.flush().await.expect("flush chunk1");

            tokio::time::sleep(Duration::from_millis(160)).await;

            sock.write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"chunk2\"}}]}\n\n")
                .await
                .expect("write chunk2");
            sock.write_all(b"data: {\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":6,\"prompt_tokens_details\":{\"cached_tokens\":3}}}\n\n")
                .await
                .expect("write usage");
            sock.write_all(b"data: [DONE]\n\n").await.expect("write done");
            sock.flush().await.expect("flush done");
        });

        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let started = Instant::now();
        let receiver = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(ev) = rx.recv().await {
                seen.push((started.elapsed().as_millis() as u64, ev));
            }
            seen
        });

        let params = json!({
            "provider": "local-mock",
            "protocol": "openai-chat-completions",
            "baseUrl": format!("http://{addr}"),
            "model": "mock-1",
            "messages": [{ "role": "user", "content": "hi" }],
        });
        let result = with_stream_notifier(tx, invoke_remote_llm(&params, true, "0.1.6"))
            .await
            .expect("invoke_remote_llm stream");
        let finished_ms = started.elapsed().as_millis() as u64;

        server.await.expect("mock server join");
        let seen = receiver.await.expect("receiver join");

        assert!(seen.len() >= 3, "expected reasoning + chunk1 + chunk2 notifications, got {seen:?}");
        let (first_ms, first_ev) = &seen[0];
        let (second_ms, second_ev) = &seen[1];
        assert_eq!(first_ev["kind"].as_str(), Some("reasoning"));
        assert_eq!(first_ev["delta"].as_str(), Some("think1"));
        assert_eq!(second_ev["kind"].as_str(), Some("text"));
        assert_eq!(second_ev["delta"].as_str(), Some("chunk1 "));
        assert!(
            finished_ms.saturating_sub(*first_ms) >= 100,
            "first notification ({first_ms}ms) must arrive well before completion ({finished_ms}ms)"
        );
        assert!(
            finished_ms.saturating_sub(*second_ms) >= 100,
            "chunk1 notification ({second_ms}ms) must arrive well before completion ({finished_ms}ms)"
        );

        assert_eq!(result["text"].as_str(), Some("chunk1 chunk2"));
        assert_eq!(result["reasoning"].as_str(), Some("think1"));
        assert_eq!(result["usage"]["inputTokens"].as_u64(), Some(11));
        assert_eq!(result["usage"]["outputTokens"].as_u64(), Some(6));
        assert_eq!(result["usage"]["cacheReadTokens"].as_u64(), Some(3));
        assert_eq!(result["usage"]["cacheWriteTokens"].as_u64(), Some(0));
        let ttft = result["ttftMs"].as_u64().expect("ttftMs");
        let dur = result["durationMs"].as_u64().expect("durationMs");
        assert!(ttft < dur, "expected ttftMs ({ttft}) < durationMs ({dur})");
    }

    #[tokio::test]
    async fn sse_stream_longer_than_idle_timeout_succeeds_when_chunks_keep_arriving() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind slow-healthy mock SSE server");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut req_buf = [0u8; 4096];
            let _ = sock.read(&mut req_buf).await.expect("read req");
            let headers = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Cache-Control: no-cache\r\n",
                "Connection: close\r\n\r\n"
            );
            sock.write_all(headers.as_bytes()).await.expect("headers");
            for i in 0..5 {
                tokio::time::sleep(Duration::from_millis(60)).await;
                let msg = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":\"c{i}\"}}}}]}}\n\n"
                );
                sock.write_all(msg.as_bytes()).await.expect("write chunk");
                sock.flush().await.expect("flush chunk");
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
            sock.write_all(b"data: [DONE]\n\n").await.expect("done");
            sock.flush().await.expect("flush done");
        });

        let params = json!({
            "provider": "local-slow-healthy",
            "protocol": "openai-chat-completions",
            "baseUrl": format!("http://{addr}"),
            "model": "mock-slow",
            "timeoutMs": 150,
            "messages": [{ "role": "user", "content": "stream long" }],
        });
        let result = invoke_remote_llm(&params, true, "0.1.10")
            .await
            .expect("total >300ms stream must succeed under 150ms idle timeout");
        server.await.expect("server join");
        assert_eq!(result["text"].as_str(), Some("c0c1c2c3c4"));
    }

    #[tokio::test]
    async fn sse_prefill_after_200_headers_uses_first_token_timeout_and_emits_heartbeats() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind prefill-delay mock SSE server");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut req_buf = [0u8; 4096];
            let _ = sock.read(&mut req_buf).await.expect("read req");
            let headers = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Cache-Control: no-cache\r\n",
                "Connection: close\r\n\r\n"
            );
            sock.write_all(headers.as_bytes()).await.expect("headers");
            sock.flush().await.expect("flush headers");
            tokio::time::sleep(Duration::from_millis(220)).await;
            let msg = "data: {\"choices\":[{\"delta\":{\"content\":\"prefill-ok\"}}]}\n\ndata: [DONE]\n\n";
            sock.write_all(msg.as_bytes()).await.expect("write chunk");
            sock.flush().await.expect("flush chunk");
        });

        let params = json!({
            "provider": "local-prefill-slow",
            "protocol": "openai-chat-completions",
            "baseUrl": format!("http://{addr}"),
            "model": "mock-local",
            "timeoutMs": 120,
            "firstTokenTimeoutMs": 450,
            "messages": [{ "role": "user", "content": "slow prefill after 200" }],
        });
        let result = client::invoke_remote_llm_inner(
            &params,
            true,
            "0.1.10",
            Duration::from_millis(40),
            Duration::from_millis(40),
        )
        .await
        .expect("prefill > timeoutMs must succeed under firstTokenTimeoutMs with heartbeats");
        server.await.expect("server join");
        assert_eq!(result["text"].as_str(), Some("prefill-ok"));
    }

    #[tokio::test]
    async fn codex_responses_sends_required_headers_and_decodes_tools() {
        let tmp = std::path::PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-http-llm-codex-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("clean stale tmp");
        }
        codex_oauth::save_token_atomic_0600(
            &tmp,
            "codex-test",
            &codex_oauth::CodexOAuthToken {
                access_token: "codex_access_tok".to_string(),
                refresh_token: "codex_refresh_tok".to_string(),
                expires_at_ms: now_epoch_ms() + 3_600_000,
                account_id: Some("acct_codex_9".to_string()),
                email: Some("codex@example.com".to_string()),
                source: Some("local-codex-auth".to_string()),
            },
        )
        .expect("seed token");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 32768];
            let n = sock.read(&mut buf).await.expect("read");
            let raw = String::from_utf8_lossy(&buf[..n]).to_string();
            let sse = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"codex-ok\"}\n\n",
                "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"fs__op\"}}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":3},\"output\":[{\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"fs__op\",\"arguments\":\"{\\\"op\\\":\\\"list\\\"}\"}]}}\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
            raw
        });

        let res = invoke_remote_llm(
            &json!({
                "provider": "codex-test",
                "providerId": "codex-test",
                "protocol": "codex-responses",
                "baseUrl": format!("http://{addr}"),
                "dataRoot": tmp.display().to_string(),
                "model": "gpt-5.4",
                "tools": [{ "name": "fs.op" }],
                "messages": [{ "role": "user", "content": "list files" }],
            }),
            false,
            "0.2.0",
        )
        .await
        .expect("codex-responses call");
        let raw_req = server.await.expect("server join");
        let req_lower = raw_req.to_ascii_lowercase();
        assert!(raw_req.starts_with("POST /codex/responses "));
        assert!(req_lower.contains("authorization: bearer codex_access_tok"));
        assert!(req_lower.contains("chatgpt-account-id: acct_codex_9"));
        assert!(req_lower.contains("openai-beta: responses=experimental"));
        assert!(req_lower.contains("originator: codex_cli_rs"));
        let req_body: Value = serde_json::from_str(raw_req.split("\r\n\r\n").nth(1).unwrap_or("{}")).expect("body json");
        assert_eq!(req_body["store"].as_bool(), Some(false));
        assert_eq!(req_body["stream"].as_bool(), Some(true));
        assert_eq!(req_body["tools"][0]["name"].as_str(), Some("fs__op"));
        assert_eq!(res["text"].as_str(), Some("codex-ok"));
        assert_eq!(res["toolCalls"][0]["name"].as_str(), Some("fs.op"));
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }

    #[tokio::test]
    async fn sse_unexpected_eof_tolerated_only_after_response_completed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            // Request 1: chunked transfer with response.completed, closed WITHOUT terminating 0\r\n\r\n chunk.
            let (mut s1, _) = listener.accept().await.expect("accept 1");
            let mut buf = [0u8; 4096];
            s1.read(&mut buf).await.expect("read 1");
            let sse_done = concat!(
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done-ok\"}\n\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n"
            );
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            let frame = format!("{:x}\r\n{sse_done}\r\n", sse_done.len());
            s1.write_all(head.as_bytes()).await.expect("write head 1");
            s1.write_all(frame.as_bytes()).await.expect("write frame 1");
            s1.flush().await.expect("flush 1");
            drop(s1);

            // Request 2: chunked transfer truncated mid-stream WITHOUT response.completed / [DONE].
            let (mut s2, _) = listener.accept().await.expect("accept 2");
            s2.read(&mut buf).await.expect("read 2");
            let sse_partial = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"half\"}\n\n";
            let frame2 = format!("{:x}\r\n{sse_partial}\r\n", sse_partial.len());
            s2.write_all(head.as_bytes()).await.expect("write head 2");
            s2.write_all(frame2.as_bytes()).await.expect("write frame 2");
            s2.flush().await.expect("flush 2");
            drop(s2);
        });

        let params = json!({
            "provider": "local-eof",
            "protocol": "openai-responses",
            "baseUrl": format!("http://{addr}"),
            "model": "gpt-eof",
            "messages": [{ "role": "user", "content": "hi" }],
        });
        let ok_res = invoke_remote_llm(&params, true, "0.2.0")
            .await
            .expect("unexpected EOF after response.completed must succeed");
        assert_eq!(ok_res["text"].as_str(), Some("done-ok"));
        assert_eq!(ok_res["streamCompleted"].as_bool(), Some(true));

        let err = invoke_remote_llm(&params, true, "0.2.0")
            .await
            .expect_err("mid-stream EOF without response.completed must error");
        assert!(
            err.message.to_ascii_lowercase().contains("unexpected eof")
                || err.message.to_ascii_lowercase().contains("sse read failed"),
            "unexpected error: {err}"
        );
        server.await.expect("server join");
    }

    #[tokio::test]
    async fn tool_call_only_sse_and_slow_headers_emit_heartbeats() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 4096];
            sock.read(&mut buf).await.expect("read req");
            // Delay initial response headers long enough for header heartbeat to fire.
            tokio::time::sleep(Duration::from_millis(80)).await;
            let headers = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Cache-Control: no-cache\r\n",
                "Connection: close\r\n\r\n"
            );
            sock.write_all(headers.as_bytes()).await.expect("write headers");
            sock.write_all(b"data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"tc_hb\",\"name\":\"fs__op\"}}\n\n")
                .await
                .expect("write item added");
            sock.flush().await.expect("flush item added");

            // Emit only tool-call argument deltas (zero text/reasoning deltas).
            for part in ["{\\\"op\\\":", "\\\"list\\\"", "}"] {
                tokio::time::sleep(Duration::from_millis(55)).await;
                let frame = format!(
                    "data: {{\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{part}\"}}\n\n"
                );
                sock.write_all(frame.as_bytes()).await.expect("write arg delta");
                sock.flush().await.expect("flush arg delta");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            sock.write_all(b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":6,\"output_tokens\":4}}}\n\n")
                .await
                .expect("write completed");
            sock.flush().await.expect("flush completed");
        });

        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let collector = tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(ev) = rx.recv().await {
                seen.push(ev);
            }
            seen
        });

        let params = json!({
            "provider": "local-tool-hb",
            "protocol": "openai-responses",
            "baseUrl": format!("http://{addr}"),
            "model": "gpt-hb",
            "timeoutMs": 200,
            "tools": [{ "name": "fs.op" }],
            "messages": [{ "role": "user", "content": "list" }],
        });
        let res = with_stream_notifier(
            tx,
            client::invoke_remote_llm_inner(
                &params,
                true,
                "0.2.15",
                Duration::from_millis(35),
                Duration::from_millis(35),
            ),
        )
        .await
        .expect("tool-call-only stream must succeed under short idle timeout");
        server.await.expect("server join");
        let seen = collector.await.expect("collector join");

        let hb_count = seen
            .iter()
            .filter(|ev| ev.get("kind").and_then(Value::as_str) == Some("heartbeat"))
            .count();
        assert!(
            hb_count >= 2,
            "expected heartbeats during slow headers and tool-call-only deltas, got {seen:?}"
        );
        assert_eq!(res["toolCalls"][0]["name"].as_str(), Some("fs.op"));
        assert_eq!(res["toolCalls"][0]["arguments"]["op"].as_str(), Some("list"));
    }

    #[tokio::test]
    async fn provider_and_oauth_aliases_route_cleanly() {
        let tmp = std::path::PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-http-llm-aliases-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("clean stale tmp");
        }
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let auth_file = tmp.join("auth.json");
        std::fs::write(
            &auth_file,
            json!({
                "tokens": { "access_token": "tok_alias", "refresh_token": "rt_alias", "account_id": "acct_alias" }
            })
            .to_string(),
        )
        .expect("write auth");

        let ctx = SidecarCallContext {
            rehearsal_mode: Some("hermetic".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        let dr = tmp.display().to_string();

        for method in ["oauth.start", "provider.oauth_start"] {
            let started = handle_method(method, json!({ "providerId": "codex-a", "dataRoot": dr }), &ctx, "0.2.15")
                .await
                .expect(method);
            assert_eq!(started["ok"].as_bool(), Some(true));
            assert_eq!(started["nextAction"].as_str(), Some("oauth.import_local"));
            assert!(started["guidance"].as_str().unwrap().contains("codex login"));
        }

        let probe = handle_method("provider.health_probe", json!({ "provider": "echo" }), &ctx, "0.2.15")
            .await
            .expect("provider.health_probe");
        assert_eq!(probe["ok"].as_bool(), Some(true));

        let imported = handle_method(
            "provider.oauth_import_local",
            json!({ "providerId": "codex-a", "dataRoot": dr, "localAuthPath": auth_file.display().to_string() }),
            &ctx,
            "0.2.15",
        )
        .await
        .expect("provider.oauth_import_local");
        assert_eq!(imported["authorized"].as_bool(), Some(true));
        assert_eq!(imported["accountId"].as_str(), Some("acct_alias"));

        let disconnected = handle_method(
            "provider.oauth_disconnect",
            json!({ "providerId": "codex-a", "dataRoot": dr }),
            &ctx,
            "0.2.15",
        )
        .await
        .expect("provider.oauth_disconnect");
        assert_eq!(disconnected["removed"].as_bool(), Some(true));
        assert_eq!(disconnected["authorized"].as_bool(), Some(false));

        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
