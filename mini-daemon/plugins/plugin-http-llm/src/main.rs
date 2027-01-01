//! Plane 2 — Execution Backend Sidecar: `plugin-http-llm`.
//!
//! Real OpenAI (`/v1/chat/completions`, `/v1/responses`) and Anthropic (`/v1/messages`)
//! streaming/non-streaming client with tools, cache hints, token usage, `/models` discovery,
//! health probing, and deterministic multi-turn scripted echo mode.

mod client;
mod echo;
mod sse_parser;
mod wire_tools;

use client::{discover_models, invoke_remote_llm, probe_provider};
use echo::handle_echo_completion;
use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_hermetic_mode, run_sidecar_server, FnSidecarService, RpcServiceError,
    SidecarCallContext, SidecarTransportConfig,
};
use serde_json::{json, Value};

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    match method {
        "provider.list" => Ok(json!({
            "providers": [
                { "id": "echo", "protocol": "hermetic-echo", "streaming": true, "tools": true, "models": ["echo-v1"] },
                { "id": "openai", "protocol": "openai-chat-completions", "streaming": true, "tools": true, "models": ["gpt-4o-mini", "gpt-4.1"] },
                { "id": "openai-responses", "protocol": "openai-responses", "streaming": true, "tools": true, "models": ["gpt-4.1", "o4-mini"] },
                { "id": "anthropic", "protocol": "anthropic-messages", "streaming": true, "tools": true, "models": ["claude-sonnet-4-20250514"] },
            ],
            "pluginVersion": version,
            "rehearsalMode": ctx.rehearsal_mode,
        })),
        "provider.discover_models" => {
            if is_hermetic_mode(&params, ctx) {
                Ok(json!({ "ok": true, "provider": "echo", "models": ["echo-v1"], "mode": "echo" }))
            } else {
                discover_models(&params).await
            }
        }
        "provider.probe" => {
            if is_hermetic_mode(&params, ctx) {
                Ok(json!({ "ok": true, "provider": "echo", "httpStatus": 200, "latencyMs": 0, "mode": "echo" }))
            } else {
                probe_provider(&params).await
            }
        }
        "llm.complete" => {
            if is_hermetic_mode(&params, ctx) {
                Ok(handle_echo_completion(&params, version, false))
            } else {
                invoke_remote_llm(&params, false, version).await
            }
        }
        "llm.stream" => {
            if is_hermetic_mode(&params, ctx) {
                Ok(handle_echo_completion(&params, version, true))
            } else {
                invoke_remote_llm(&params, true, version).await
            }
        }
        other => Err(RpcServiceError::method_not_found("plugin-http-llm", other)),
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
            "llm.echo",
        ],
        vec![
            "llm.complete",
            "llm.stream",
            "provider.list",
            "provider.discover_models",
            "provider.probe",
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
}
