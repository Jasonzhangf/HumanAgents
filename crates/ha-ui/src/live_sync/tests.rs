    use super::*;
    use serde_json::json;

    #[test]
    fn live_sync_clears_mock_seeds_hydrates_real_backend_and_dispatches_v1_parity_ops() {
        let mut store = UiV2AppStore::demo(1360);
        let boot = parse_client_bootstrap_value(&json!({
            "protocolVersion": 1,
            "platform": "ios",
            "mode": "remote-ui-only",
            "activeEndpoint": "100.88.14.22:10086",
            "capabilities": {
                "remoteUiOnly": true,
                "supportsEndpointSwitcher": true
            }
        }));
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_1"), Some(boot));
        assert!(store.live_sync_enabled);
        assert!(store.projects.is_empty());
        assert!(store.ceo_turns.is_empty());
        assert!(store.queued_prompts.is_empty());
        assert!(store.sse_store.tasks().is_empty());
        assert!(store.approval_items.is_empty());
        assert!(store.pending_http_effects.len() >= 11);

        store.pending_http_effects.clear();
        on_prompt_submitted(
            &mut store,
            "检查线上截图",
            None,
            &[("image/png".to_string(), "YWJj".to_string())],
            "steer",
            None,
        );
        assert_eq!(store.pending_http_effects.len(), 1);
        assert!(store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap()
            .contains("\"images\":[{\"mimeType\":\"image/png\",\"dataUrl\":\"data:image/png;base64,YWJj\"}]"));

        ingest_http_response(
            &mut store,
            "startup_gate",
            200,
            "application/json",
            r#"{"gate":{"paused":true,"reason":"重启风暴保护中"}}"#,
        );
        assert_eq!(
            store.startup_gate_reason.as_deref(),
            Some("重启风暴保护中")
        );
        store.pending_http_effects.clear();
        on_generic_backend_op(
            &mut store,
            "runtime",
            "global",
            "resolve_startup_gate",
            "true",
            "",
            "",
        );
        assert!(store.startup_gate_reason.is_none());
        assert_eq!(
            store.pending_http_effects[0].request.route_key,
            "runtime.resolve_startup_gate"
        );

        ingest_http_response(
            &mut store,
            "workspaces",
            200,
            "application/json",
            r#"{"globalProjects":[{"id":"global","name":"全局总控","agents":[{"key":"global:ceo","role":"ceo","name":"CEO"},{"key":"global:auditor","role":"auditor","name":"Auditor"}]}],"workspaces":[{"id":"ws-1","name":"ProdCore","cwd":"/srv/core","projects":[{"id":"core-api","name":"Core API","cwd":"/srv/core","agents":[{"key":"core-api:explicit","role":"explicit","name":"交互 Agent"},{"key":"core-api:implicit","role":"implicit","name":"隐式 Agent"}]}]}]}"#,
        );
        assert_eq!(store.workspaces.len(), 1);
        assert_eq!(store.projects.len(), 1);
        assert_eq!(store.projects[0].id, "core-api");

        ingest_http_response(
            &mut store,
            "chat:global:ceo",
            200,
            "application/json",
            r#"{"messages":[{"seq":10,"kind":"chat.message","data":{"role":"user","content":"报一下状态"}},{"seq":11,"kind":"chat.message","data":{"role":"assistant","content":"全部节点绿灯运行中"}}],"hasMoreBefore":true,"contextBudget":{"usedTokens":18400,"windowTokens":262144}}"#,
        );
        assert_eq!(store.ceo_turns.len(), 2);
        assert_eq!(store.ceo_turns[0].user_prompt, "报一下状态");
        assert_eq!(store.ceo_turns[1].user_prompt, "");
        assert_eq!(store.ceo_turns[1].assistant_markdown, "全部节点绿灯运行中");
        assert_eq!(store.chat_oldest_seq.get("global:ceo"), Some(&10));
        assert_eq!(store.chat_has_more.get("global:ceo"), Some(&true));

        ingest_http_response(
            &mut store,
            "chat_older:global:ceo",
            200,
            "application/json",
            r#"{"messages":[{"seq":4,"kind":"chat.message","data":{"role":"user","content":"早期对话"}},{"seq":5,"kind":"chat.message","data":{"role":"assistant","content":"早期回复"}}],"hasMoreBefore":false}"#,
        );
        assert_eq!(store.ceo_turns.len(), 4);
        assert_eq!(store.ceo_turns[0].user_prompt, "早期对话");
        assert_eq!(store.ceo_turns[2].user_prompt, "报一下状态");

        ingest_http_response(
            &mut store,
            "vault_list",
            200,
            "application/json",
            r#"{"entries":[{"deviceKey":"hk-vps","label":"香港 VPS","username":"root","hasSudoPassword":true,"hasSshPassword":true}]}"#,
        );
        assert_eq!(store.vault_entries.len(), 1);

        ingest_http_response(
            &mut store,
            "usage_stats",
            200,
            "application/json",
            r#"{"summary":{"totalTokens":125400,"inputTokens":90000,"outputTokens":35400,"calls":18,"avgLatencyMs":420,"cacheHitRate":74,"errorCalls":0},"byModel":[{"model":"gpt-5.3-codex","calls":12,"totalTokens":98000,"cacheHitRate":80}]}"#,
        );
        assert!(store.usage_kpis.is_some());
    }

    #[test]
    fn hydrate_workspaces_prefers_ws_name_for_primary_project_and_cleans_secondary() {
        let mut store = UiV2AppStore::new(392);
        ingest_http_response(
            &mut store,
            "workspaces",
            200,
            "application/json",
            r#"{"workspaces":[
                {"id":"ws-aitest","name":"AItest","cwd":"/Users/fanzhang/code/AItest","projects":[
                    {"id":"proj-9beca9c3","name":"ledger-service 公平性…","cwd":"/Users/fanzhang/code/AItest"},
                    {"id":"proj-sub","name":"exam 子项目","cwd":"/Users/fanzhang/code/AItest/exam"}
                ]},
                {"id":"ws-rc","name":"routecodex","cwd":"/Volumes/extension/worktrees/routecodex/routecodex","projects":[
                    {"id":"proj-rc","name":"routecodex 项目","cwd":"/Volumes/extension/worktrees/routecodex/routecodex"}
                ]},
                {"id":"ws-empty","name":"","cwd":"/srv/fallback-name","projects":[
                    {"id":"proj-empty","name":"   ","cwd":"/srv/fallback-name"}
                ]}
            ]}"#,
        );
        assert_eq!(store.projects.len(), 4);
        assert_eq!(store.projects[0].name, "AItest");
        assert_eq!(store.projects[1].name, "exam 子");
        assert_eq!(store.projects[2].name, "routecodex");
        assert_eq!(store.projects[3].name, "fallback-name");
    }

    #[test]
    fn tech_master_mode_submission_sets_agent_mode_only_for_interactive_agents() {
        let mut store = UiV2AppStore::demo(1360);
        let boot = parse_client_bootstrap_value(&json!({
            "protocolVersion": 1,
            "platform": "ios",
            "mode": "remote-ui-only",
            "activeEndpoint": "100.88.14.22:10086",
            "capabilities": { "remoteUiOnly": true }
        }));
        enable_live_sync_and_queue_hydration(&mut store, None, None, Some(boot));
        store.pending_http_effects.clear();
        store.active_agent_key = "global:ceo".to_string();
        store
            .apply_action(crate::store::UiV2Action::SubmitPrompt {
                text: "排查架构".into(),
                mode: None,
                agent_mode: Some("tech_master".into()),
            })
            .unwrap();
        assert_eq!(store.pending_http_effects.len(), 1);
        let body = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(body.contains("\"agentMode\":\"tech_master\""), "{body}");

        store.pending_http_effects.clear();
        store.active_agent_key = "p1:implicit".to_string();
        store
            .apply_action(crate::store::UiV2Action::SubmitPrompt {
                text: "普通执行".into(),
                mode: None,
                agent_mode: Some("tech_master".into()),
            })
            .unwrap();
        assert_eq!(store.pending_http_effects.len(), 1);
        let body = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(!body.contains("agentMode"), "{body}");
    }

    #[test]
    fn chat_progress_reply_stays_plain_while_task_conclusion_carries_outcome() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_1"), None);
        store.pending_http_effects.clear();
        ingest_http_response(
            &mut store,
            "chat:global:ceo",
            200,
            "application/json",
            r#"{"messages":[{"seq":1571,"kind":"chat.message","data":{"role":"assistant","content":"构建与烟测都通过了，但执行方还没完成安装与真实验收。","taskId":"task-e581ba90"}},{"seq":1580,"kind":"chat.message","data":{"role":"assistant","content":"本轮任务已按 stopped 结束。","taskId":"task-e581ba90","isTaskConclusion":true,"taskOutcome":"stopped"}}],"hasMoreBefore":false}"#,
        );
        let turns = &store.ceo_turns;
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].conclusion_outcome, None);
        assert_eq!(turns[1].conclusion_outcome.as_deref(), Some("stopped"));
    }

    #[test]
    fn reasoning_delta_sse_appends_stream_buffer_without_journal_refetch_and_final_reasoning_supersedes() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_1"), None);
        store.pending_http_effects.clear();
        ingest_sse_event(
            &mut store,
            "update",
            Some(1),
            r#"{"seq":1,"kind":"model.text","data":{"taskId":"task-stream","reasoningDelta":"第一步思考 "}}"#,
        );
        ingest_sse_event(
            &mut store,
            "update",
            Some(2),
            r#"{"seq":2,"kind":"model.text","data":{"taskId":"task-stream","reasoningDelta":"第二步思考"}}"#,
        );
        assert_eq!(
            store.task_live_reasoning_stream.get("task-stream").map(String::as_str),
            Some("第一步思考 第二步思考")
        );
        assert!(
            store.pending_http_effects.is_empty(),
            "reasoning delta must render from SSE without scheduling a journal refetch"
        );
        ingest_http_response(
            &mut store,
            "live_journal:task-stream",
            200,
            "application/json",
            r#"{"task":{"taskId":"task-stream","title":"流式思考","status":"running"},"journal":[{"kind":"model.reasoning","ts":"2026-12-24T00:00:00Z","data":{"text":"第一步思考 第二步思考"}}]}"#,
        );
        assert!(store.task_live_reasoning_stream.get("task-stream").is_none());
        assert_eq!(
            store.task_details.get("task-stream").map(|d| d.live_thinking.as_str()),
            Some("第一步思考 第二步思考")
        );
    }

    #[test]
    fn ask_user_journal_renders_structured_ask_steps_and_user_reply_prose_without_raw_tool_rows() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_ask"), None);
        store.pending_http_effects.clear();
        let payload = serde_json::json!({
            "task": {
                "taskId": "task-ask",
                "title": "《旧时》下一步",
                "status": "waiting"
            },
            "journal": [
                { "kind": "model.text", "ts": "2026-12-25T07:51:07Z", "data": { "text": "答复正文内容" } },
                { "kind": "tool.call", "ts": "2026-12-25T07:51:07Z", "data": { "name": "user.reply", "arguments": { "message": "答复正文内容" } } },
                { "kind": "tool.result", "ts": "2026-12-25T07:51:08Z", "data": { "name": "user.reply", "ok": true, "output": "{}" } },
                { "kind": "tool.call", "ts": "2026-12-25T07:51:08Z", "data": { "name": "ask.user", "arguments": {
                    "mode": "spec_confirm", "title": "《旧时》下一步", "question": "《旧时》下一步怎么走？我的建议是第一个。",
                    "options": ["改正文", "不改正文", "只补设计卡", "先别动"]
                } } },
                { "kind": "tool.result", "ts": "2026-12-25T07:51:08Z", "data": { "name": "ask.user", "ok": false, "output": "缺少必填的结构化要素：specSummary、executionPlan、acceptanceCriteria" } },
                { "kind": "tool.call", "ts": "2026-12-25T07:51:21Z", "data": { "name": "ask.user", "arguments": {
                    "mode": "spec_confirm", "title": "《旧时》下一步", "question": "《旧时》下一步怎么走？我的建议是第一个。",
                    "options": ["改正文", "不改正文", "只补设计卡", "先别动"],
                    "specSummary": "《旧时》当前状态说明", "executionPlan": "路径 A", "acceptanceCriteria": "验收标准"
                } } },
                { "kind": "tool.result", "ts": "2026-12-25T07:51:21Z", "data": { "name": "ask.user", "ok": true, "output": "{\"question\":\"[需求规格与开工确认] 《旧时》下一步怎么走？我的建议是第一个。\",\"options\":[\"改正文\",\"不改正文\",\"只补设计卡\",\"先别动\"]}" } },
                { "kind": "task.waiting", "ts": "2026-12-25T07:51:21Z", "data": {
                    "question": "[需求规格与开工确认] 《旧时》下一步怎么走？我的建议是第一个。\n\n1. 需求规格复述：《旧时》当前状态说明",
                    "options": [{ "label": "改正文" }, { "label": "不改正文" }, { "label": "只补设计卡" }, { "label": "先别动" }]
                } }
            ]
        });
        ingest_http_response(&mut store, "live_journal:task-ask", 200, "application/json", &payload.to_string());
        let detail = store.task_details.get("task-ask").expect("task detail hydrated");
        assert_eq!(detail.live_prose, "答复正文内容");
        assert!(
            !detail.live_steps.iter().any(|s| s.title.contains("user.reply") || s.title == "ask.user"),
            "raw tool names must not leak into session steps: {:?}",
            detail.live_steps
        );
        let ask_steps: Vec<_> = detail.live_steps.iter().filter(|s| s.kind == "ask_user").collect();
        assert_eq!(ask_steps.len(), 2);
        assert_eq!(ask_steps[0].status, "fail");
        assert!(ask_steps[0].title.contains("需求规格与开工确认"));
        assert!(ask_steps[0].detail.contains("缺少必填的结构化要素"));
        assert_eq!(ask_steps[1].status, "waiting");
        let ask = ask_steps[1].ask.as_ref().expect("structured ask payload");
        assert!(ask.question.contains("[需求规格与开工确认]"));
        assert_eq!(ask.options.len(), 4);
        assert!(
            !detail.live_steps.iter().any(|s| s.kind == "tool" && s.title.contains("执行工具调用")),
            "ask.user must not fall through generic tool parsing"
        );
    }

    #[test]
    fn refresh_live_state_resets_sse_cursor_so_post_restart_escalation_refreshes_approvals() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_restart"), None);
        store.pending_http_effects.clear();
        ingest_sse_event(
            &mut store,
            "update",
            Some(5000),
            r#"{"seq":5000,"kind":"task.updated","data":{"taskId":"task-old"}}"#,
        );
        store
            .apply_action(crate::store::UiV2Action::RefreshLiveState)
            .unwrap();
        store.pending_http_effects.clear();
        ingest_sse_event(
            &mut store,
            "update",
            Some(2),
            r#"{"seq":2,"kind":"task.escalation","data":{"taskId":"task-new","currentApprover":"human"}}"#,
        );
        assert!(
            store
                .pending_http_effects
                .iter()
                .any(|eff| eff.tag == "approvals" && eff.request.url.contains("api/approvals/inbox")),
            "post-restart low-seq task.escalation must refresh approvals inbox: {:?}",
            store.pending_http_effects.iter().map(|e| (&e.tag, &e.request.url)).collect::<Vec<_>>()
        );
    }
