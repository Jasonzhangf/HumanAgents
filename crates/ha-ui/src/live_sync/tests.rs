    use super::*;
    use crate::store::WorkspaceProjectEntry;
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
            r#"{"rangeKey":"last_week","timezone":"Asia/Shanghai","summary":{"totalTokens":125400,"inputTokens":90000,"outputTokens":35400,"cachedInputTokens":66600,"calls":18,"avgLatencyMs":420,"cacheHitRate":74,"errorCalls":1},"timeSeries":[{"label":"12-25","totalTokens":45000,"calls":6,"errors":0},{"label":"12-26","totalTokens":80400,"calls":12,"errors":1}],"byModel":[{"model":"gpt-5.3-codex","calls":12,"totalTokens":98000,"cacheHitRate":80}],"byProject":[{"projectId":"p1","projectName":"HumanAgent","calls":18,"totalTokens":125400,"cacheHitRate":74}],"byWorkRole":[{"key":"worker","label":"执行 Worker","calls":14,"totalTokens":100000,"cacheHitRate":76}],"byTask":[{"taskId":"t1","taskTitle":"实现统计页","workRoleLabel":"Worker","totalTokens":62000,"cacheHitRate":78}],"cacheAnomalies":{"status":"warning","activeAlerts":[{"targetLabel":"gpt-5.3-codex","currentHitRate":40,"baselineHitRate":78,"severity":"warning","summary":"缓存命中下降 38 点"}]}}"#,
        );
        let kpi = store.usage_kpis.as_ref().expect("usage_kpis populated");
        assert_eq!(kpi.range_key, "last_week");
        assert_eq!(kpi.timezone, "Asia/Shanghai");
        assert_eq!(kpi.time_series.len(), 2);
        assert_eq!(kpi.time_series[1].height_pct, 100);
        assert_eq!(kpi.by_model_rows.len(), 1);
        assert_eq!(kpi.by_project_rows.len(), 1);
        assert_eq!(kpi.by_role_rows.len(), 1);
        assert_eq!(kpi.by_task_rows.len(), 1);
        assert_eq!(kpi.cache_anomaly_status, "warning");
        assert_eq!(kpi.cache_anomaly_rows.len(), 1);

        // Verify SetStatsRange / SetStatsScope / SetStatsBreakdownTab / RefreshStats
        store.live_sync_enabled = true;
        store.active_project_id = "proj-usage".to_string();
        store.scene = crate::ops::PrimaryScene::ProjectExplicitSession;
        store.pending_http_effects.clear();
        store
            .apply_action(crate::store::UiV2Action::SetStatsRange {
                range: "last_week".into(),
            })
            .unwrap();
        assert_eq!(store.stats_range, "last_week");
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.request.url.ends_with("api/stats/usage?range=last_week")));
        store.pending_http_effects.clear();
        store
            .apply_action(crate::store::UiV2Action::SetStatsScope {
                scope: "project".into(),
            })
            .unwrap();
        assert_eq!(store.stats_scope, "project");
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.request.url.ends_with("api/stats/usage?range=last_week&projectId=proj-usage")));
        store.pending_http_effects.clear();
        store
            .apply_action(crate::store::UiV2Action::SetStatsBreakdownTab {
                tab: "anomaly".into(),
            })
            .unwrap();
        assert_eq!(store.stats_breakdown_tab, "anomaly");
        assert!(store.pending_http_effects.is_empty());
        store
            .apply_action(crate::store::UiV2Action::RefreshStats)
            .unwrap();
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.request.url.ends_with("api/stats/usage?range=last_week&projectId=proj-usage")));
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

    #[test]
    fn refresh_live_state_preserves_authoritative_projection_while_resetting_version_watermark() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_proj"), None);
        store.pending_http_effects.clear();
        ingest_http_response(
            &mut store,
            "state_snapshot",
            200,
            "application/json",
            r#"{"tasksVersion":50,"projection":{"tasksVersion":50,"agents":{"global:ceo":{"runtimeStatus":"busy"}},"projects":{}}}"#,
        );
        assert!(store.authoritative_projection.is_some());
        assert_eq!(store.authoritative_projection_version, 50);

        store
            .apply_action(crate::store::UiV2Action::RefreshLiveState)
            .unwrap();
        assert!(
            store.authoritative_projection.is_some(),
            "RefreshLiveState must keep existing authoritative_projection visible while reconnecting"
        );
        assert_eq!(
            store.authoritative_projection_version, 0,
            "RefreshLiveState must reset version watermark so post-restart snapshots are accepted"
        );

        ingest_http_response(
            &mut store,
            "state_snapshot",
            200,
            "application/json",
            r#"{"tasksVersion":3,"projection":{"tasksVersion":3,"agents":{"global:ceo":{"runtimeStatus":"idle"}},"projects":{}}}"#,
        );
        assert_eq!(store.authoritative_projection_version, 3);
        assert_eq!(
            store.agent_runtime_status.get("global:ceo").copied(),
            Some(ha_types::AgentRuntimeStatus::Idle)
        );
    }

    #[test]
    fn queue_session_hydration_skips_loading_flag_for_already_loaded_slot() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_slot"), None);
        store.live_hydrating = false;
        let ak = store.active_agent_key.clone();
        let slot_key = store.active_session_slot_key();
        store.chat_loaded_slots.insert(slot_key.clone());
        store.chat_loading_slots.clear();
        store.pending_http_effects.clear();

        queue_session_hydration(&mut store, &ak);
        assert!(
            !store.chat_loading_slots.contains(&slot_key),
            "already-loaded chat slot must not re-enter loading state on background refresh"
        );
        assert!(!store.is_active_chat_loading());
    }

    #[test]
    fn live_waiting_ask_card_is_deduplicated_and_resolve_ask_user_clears_optimistically() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_live_ask"), None);
        store.pending_http_effects.clear();
        ingest_http_response(
            &mut store,
            "workspaces",
            200,
            "application/json",
            r#"{"workspaces":[{"id":"ws-1","name":"novel","cwd":"/tmp/novel","projects":[{"id":"proj-1","name":"novel","cwd":"/tmp/novel","agents":[{"key":"proj-1:explicit","role":"explicit","name":"交互 Agent"}]}]}]}"#,
        );
        store.active_project_id = "proj-1".to_string();
        store.active_agent_key = "proj-1:explicit".to_string();
        store.scene = crate::PrimaryScene::ProjectExplicitSession;

        let snap = serde_json::json!({
            "activeTasks": [{
                "taskId": "task-x",
                "title": "共创进化界面目标",
                "directive": "align",
                "projectId": "proj-1",
                "agentKey": "proj-1:explicit",
                "ownerEpoch": 2,
                "status": "waiting",
                "stage": "waiting_user",
                "waitingQuestion": "需要确认吗？",
                "pendingAsk": { "question": "需要确认吗？", "options": ["选项A", "选项B"] },
                "pendingApproval": {
                    "approvalId": "apr-x",
                    "kind": "feedback",
                    "reason": "需要确认吗？",
                    "requestedBy": "proj-1:explicit",
                    "originInitiator": "proj-1:explicit",
                    "currentApprover": "human",
                    "escalationChain": ["proj-1:explicit", "human"],
                    "requiresHuman": true,
                    "createdAt": "2026-12-25T00:00:00Z"
                },
                "createdAt": "2026-12-25T00:00:00Z",
                "updatedAt": "2026-12-25T00:01:00Z"
            }],
            "tasksVersion": 10
        });
        ingest_http_response(
            &mut store,
            "state_snapshot",
            200,
            "application/json",
            &snap.to_string(),
        );
        let appr = serde_json::json!({
            "tickets": [{
                "ticketKey": "task-x",
                "projectId": "proj-1",
                "projectName": "novel",
                "issuedBy": "proj-1:explicit",
                "originInitiator": "proj-1:explicit",
                "items": [{
                    "taskId": "task-x",
                    "approvalId": "apr-x",
                    "projectId": "proj-1",
                    "kind": "feedback",
                    "title": "共创进化界面目标",
                    "reason": "需要确认吗？",
                    "options": ["选项A", "选项B"],
                    "requiresHuman": true,
                    "currentApprover": "human"
                }]
            }]
        });
        ingest_http_response(
            &mut store,
            "approvals",
            200,
            "application/json",
            &appr.to_string(),
        );
        let detail = serde_json::json!({
            "task": {
                "taskId": "task-x",
                "title": "共创进化界面目标",
                "status": "waiting",
                "waitingQuestion": "需要确认吗？",
                "pendingAsk": { "question": "需要确认吗？", "options": ["选项A", "选项B"] }
            },
            "journal": [
                { "kind": "tool.call", "ts": "2026-12-25T00:00:01Z", "data": { "name": "user.reply", "arguments": { "message": "我整理好了" } } },
                { "kind": "tool.call", "ts": "2026-12-25T00:00:02Z", "data": { "name": "ask.user", "arguments": { "mode": "spec_confirm", "question": "需要确认吗？", "options": ["选项A", "选项B"] } } },
                { "kind": "task.waiting", "ts": "2026-12-25T00:00:02Z", "data": { "question": "需要确认吗？", "options": [{ "label": "选项A" }, { "label": "选项B" }] } }
            ]
        });
        ingest_http_response(
            &mut store,
            "live_journal:task-x",
            200,
            "application/json",
            &detail.to_string(),
        );
        store.pending_http_effects.clear();

        let html = crate::chips::render_app_shell_chip(&store).unwrap();
        assert_eq!(
            html.matches(r#"data-ask-custom-submit="task-task-x""#).count(),
            1,
            "waiting task must render only ONE inline ask custom submit button"
        );

        store
            .apply_action(crate::store::UiV2Action::ResolveAskUser {
                turn_id: "task-task-x".to_string(),
                chosen_option: "自定义方案".to_string(),
            })
            .unwrap();
        assert!(
            store.pending_http_effects.iter().any(|eff| eff.request.method == crate::ops::HttpMethod::Post
                && eff.request.url.contains("/api/op/task/task-x")
                && eff
                    .request
                    .body_json
                    .as_deref()
                    .is_some_and(|b| b.contains("\"op\":\"approve\"") && b.contains("自定义方案"))),
            "resolve_ask_user must queue POST /api/op/task/task-x approve: {:?}",
            store
                .pending_http_effects
                .iter()
                .map(|e| (&e.tag, &e.request.url, &e.request.body_json))
                .collect::<Vec<_>>()
        );
        assert!(store.approval_items.is_empty(), "approval_items cleared optimistically");
        let task_after = store.sse_store.get_task("task-x").expect("task still in store");
        assert!(task_after.pending_ask.is_none());
        assert!(task_after.pending_approval.is_none());
        assert_eq!(task_after.status, ha_types::TaskStatus::Running);
        assert!(
            store
                .task_details
                .get("task-x")
                .is_none_or(|d| d.waiting_question.is_none()),
            "task_details waiting_question cleared optimistically"
        );
        let html_after = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(
            !html_after.contains(r#"data-ask-custom-submit="task-task-x""#),
            "ask custom submit button must disappear immediately after resolve_ask_user"
        );
    }

    #[test]
    fn chat_history_url_includes_active_tasks_only_and_task_limit() {
        let with_sid = chat_history_url("proj-48522357:explicit", Some("main"), 15);
        assert!(with_sid.contains("agentKey=proj-48522357%3Aexplicit"));
        assert!(with_sid.contains("sessionId=main"));
        assert!(with_sid.contains("limit=15"));
        assert!(with_sid.contains("activeTasksOnly=true"));
        assert!(with_sid.contains("taskLimit=12"));

        let without_sid = chat_history_url("proj-48522357:explicit", None, 15);
        assert!(without_sid.contains("activeTasksOnly=true"));
        assert!(without_sid.contains("taskLimit=12"));
        assert!(!without_sid.contains("sessionId="));
    }

    #[test]
    fn live_chat_loading_error_retry_and_out_of_order_session_guard() {
        let mut store = UiV2AppStore::demo(390);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_chat"), None);
        store.pending_http_effects.clear();
        ingest_http_response(
            &mut store,
            "workspaces",
            200,
            "application/json",
            r#"{"workspaces":[{"id":"ws-1","name":"FIClash","cwd":"/tmp/fi","projects":[{"id":"proj-fi","name":"FIClash","cwd":"/tmp/fi","agents":[{"key":"proj-fi:explicit","role":"explicit","name":"交互 Agent"}]}]}]}"#,
        );
        // Selecting project starts chat loading and must NOT show "暂无对话消息" prematurely.
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "proj-fi".to_string(),
            })
            .unwrap();
        assert!(!store.live_hydrating);
        assert!(store.is_active_chat_loading());
        let loading_html = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(loading_html.contains("正在加载会话历史..."));
        assert!(!loading_html.contains("当前会话暂无对话消息"));

        // Network timeout (status_code=0) shows explicit error + retry button instead of empty lie.
        ingest_http_response(
            &mut store,
            "chat:proj-fi:explicit",
            0,
            "text/plain",
            "timeout",
        );
        assert!(!store.is_active_chat_loading());
        assert_eq!(store.active_chat_error(), Some("网络波动或请求超时"));
        let err_html = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(err_html.contains("会话历史加载失败"));
        assert!(err_html.contains("retry-chat-history"));
        assert!(!err_html.contains("当前会话暂无对话消息"));

        // Retry clears error and re-queues chat:<ak>.
        store.pending_http_effects.clear();
        store
            .apply_action(crate::store::UiV2Action::RetryChatHistory)
            .unwrap();
        assert!(store.is_active_chat_loading());
        assert!(store.active_chat_error().is_none());
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "chat:proj-fi:explicit"
                && e.request.url.contains("activeTasksOnly=true")));

        // HTTP 502 also records an error.
        ingest_http_response(
            &mut store,
            "chat:proj-fi:explicit",
            502,
            "application/json",
            r#"{"error":"bad gateway"}"#,
        );
        assert_eq!(store.active_chat_error(), Some("bad gateway"));

        // Switch to a sub-session, then receive an out-of-order response for "main":
        // active_session_id must stay on "sess-new".
        store
            .apply_action(crate::store::UiV2Action::SelectChatSession {
                agent_key: "proj-fi:explicit".to_string(),
                session_id: "sess-new".to_string(),
            })
            .unwrap();
        ingest_http_response(
            &mut store,
            "chat:proj-fi:explicit",
            200,
            "application/json",
            r#"{"sessionId":"main","messages":[{"seq":1,"kind":"chat.message","data":{"role":"assistant","content":"旧主会话消息"}}]}"#,
        );
        assert_eq!(store.active_session_id, "sess-new");

        // Switch back to main: cached turns appear and loading/error are cleared.
        store
            .apply_action(crate::store::UiV2Action::SelectChatSession {
                agent_key: "proj-fi:explicit".to_string(),
                session_id: "main".to_string(),
            })
            .unwrap();
        ingest_http_response(
            &mut store,
            "chat:proj-fi:explicit",
            200,
            "application/json",
            r#"{"sessionId":"main","messages":[{"seq":1,"kind":"chat.message","data":{"role":"assistant","content":"旧主会话消息"}}]}"#,
        );
        assert!(!store.is_active_chat_loading());
        assert!(store.active_chat_error().is_none());
        let ok_html = crate::chips::render_app_shell_chip(&store).unwrap();
        assert!(ok_html.contains("旧主会话消息"));
    }

    #[test]
    fn sse_chat_event_for_other_agent_refreshes_its_session_list() {
        let mut store = UiV2AppStore::new(1280);
        store.live_sync_enabled = true;
        store.active_agent_key = "global:ceo".to_string();
        store.active_session_id = "main".to_string();
        store.pending_http_effects.clear();

        ingest_sse_event(
            &mut store,
            "chat.message",
            Some(42),
            r#"{"agentKey":"humanagent:tech_master","sessionId":"sess-remote-tm","content":"hello"}"#,
        );

        assert!(
            store.pending_http_effects.iter().any(|e| {
                e.tag == "agent_sessions:humanagent:tech_master"
                    && e.request
                        .url
                        .contains("agent/sessions?agentKey=humanagent%3Atech_master")
            }),
            "expected agent_sessions refresh for non-active TechMaster agent, got: {:?}",
            store
                .pending_http_effects
                .iter()
                .map(|e| (&e.tag, &e.request.url))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn tech_master_mode_auto_syncs_and_isolates_provider_model_scopes() {
        use crate::store::{
            ProjectProviderOverrideState, ProviderPoolOption, RoleRoutingSlot, UiV2Action,
            UiV2ProviderScope,
        };
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_tm_1"), None);
        store.pending_http_effects.clear();
        store.provider_pool = vec![
            ProviderPoolOption {
                id: "p1".into(),
                label: "Provider One".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m1".into(), "m1-alt".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "p2".into(),
                label: "Provider Two".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m2".into(), "m2-tm".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "p1".into();
        store.default_model_id = "m1".into();
        store.role_routing.insert(
            "ceo".into(),
            RoleRoutingSlot {
                provider: "p1".into(),
                model: "m1-alt".into(),
                ..Default::default()
            },
        );
        store.role_routing.insert(
            "tech_master".into(),
            RoleRoutingSlot {
                provider: "p2".into(),
                model: "m2".into(),
                ..Default::default()
            },
        );

        // 1. Project explicit toggles TechMaster ON -> inherits global tech_master (p2/m2).
        store.active_project_id = "proj-tm".into();
        store.active_agent_key = "proj-tm:explicit".into();
        store.sync_active_provider_model_from_scope();
        assert_eq!(store.resolve_active_provider_scope(), UiV2ProviderScope::Project);
        assert_eq!(store.provider_model.active_provider, "Provider One");
        assert_eq!(store.provider_model.active_model, "m1");

        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_model.active_provider, "Provider Two");
        assert_eq!(store.provider_model.active_model, "m2");
        assert_eq!(store.provider_ui_picker_provider, "p2");

        // 2. Project override for tech_master wins and survives toggle off/on.
        store.project_provider_overrides.insert(
            "proj-tm".into(),
            ProjectProviderOverrideState {
                default_provider: "p1".into(),
                default_model: "m1".into(),
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        provider: "p2".into(),
                        model: "m2-tm".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );
        store.sync_active_provider_model_from_scope();
        assert_eq!(store.provider_model.active_provider, "Provider Two");
        assert_eq!(store.provider_model.active_model, "m2-tm");

        // Toggle OFF restores project normal model (p1/m1).
        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: false })
            .unwrap();
        assert_eq!(store.provider_model.active_provider, "Provider One");
        assert_eq!(store.provider_model.active_model, "m1");

        // Switching directly to :tech_master agent also activates ProjectTechMaster scope.
        store.active_agent_key = "proj-tm:tech_master".into();
        store.sync_active_provider_model_from_scope();
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_model.active_model, "m2-tm");

        // Selecting a model in ProjectTechMaster writes ONLY subagent_defaults.tech_master
        // and preserves project defaultProvider/defaultModel.
        store.pending_http_effects.clear();
        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider",
            "p1",
            "set_session_model",
            "m1-alt",
            "",
            "",
        );
        let ov = store.project_provider_overrides.get("proj-tm").unwrap();
        assert_eq!(ov.default_provider, "p1");
        assert_eq!(ov.default_model, "m1");
        assert_eq!(ov.subagent_defaults["tech_master"].provider, "p1");
        assert_eq!(ov.subagent_defaults["tech_master"].model, "m1-alt");
        let op_body = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(op_body.contains("\"projectId\":\"proj-tm\""), "{op_body}");
        assert!(op_body.contains("\"defaultProvider\":\"p1\""), "{op_body}");
        assert!(op_body.contains("\"defaultModel\":\"m1\""), "{op_body}");
        assert!(op_body.contains("\"tech_master\""), "{op_body}");
        assert!(op_body.contains("\"m1-alt\""), "{op_body}");
        assert!(
            op_body.contains("\"syncOpenSessionAgentKey\":\"proj-tm:tech_master\""),
            "{op_body}"
        );

        // Submitting prompt on proj-tm:explicit with tech_master mode sends agentMode + chosen providerId/modelOverride.
        store.pending_http_effects.clear();
        store.active_agent_key = "proj-tm:explicit".into();
        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        store
            .apply_action(UiV2Action::SubmitPrompt {
                text: "排查内核".into(),
                mode: None,
                agent_mode: None,
            })
            .unwrap();
        let chat_body = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "chat_send")
            .expect("chat_send effect queued")
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(chat_body.contains("\"agentMode\":\"tech_master\""), "{chat_body}");
        assert!(chat_body.contains("\"providerId\":\"p1\""), "{chat_body}");
        assert!(chat_body.contains("\"modelOverride\":\"m1-alt\""), "{chat_body}");

        // 3. CEO toggles TechMaster ON -> GlobalTechMaster (p2/m2), toggles OFF -> CEO (p1/m1-alt).
        store.active_project_id = "global".into();
        store.active_agent_key = "global:ceo".into();
        store.sync_active_provider_model_from_scope();
        assert_eq!(store.resolve_active_provider_scope(), UiV2ProviderScope::Ceo);
        assert_eq!(store.provider_model.active_model, "m1-alt");

        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::GlobalTechMaster
        );
        assert_eq!(store.provider_model.active_provider, "Provider Two");
        assert_eq!(store.provider_model.active_model, "m2");

        // Selecting a model in GlobalTechMaster writes ONLY role_routing.tech_master (no defaultProvider/routingScope).
        store.pending_http_effects.clear();
        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider",
            "p2",
            "set_session_model",
            "m2-tm",
            "",
            "",
        );
        assert_eq!(store.role_routing["ceo"].provider, "p1");
        assert_eq!(store.role_routing["ceo"].model, "m1-alt");
        assert_eq!(store.role_routing["tech_master"].provider, "p2");
        assert_eq!(store.role_routing["tech_master"].model, "m2-tm");
        let global_op = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(global_op.contains("\"subagentDefaults\""), "{global_op}");
        assert!(global_op.contains("\"tech_master\""), "{global_op}");
        assert!(global_op.contains("\"m2-tm\""), "{global_op}");
        assert!(
            global_op.contains("\"syncOpenSessionAgentKey\":\"global:ceo\""),
            "{global_op}"
        );
        assert!(!global_op.contains("\"defaultProvider\""), "{global_op}");
        assert!(!global_op.contains("\"routingScope\""), "{global_op}");

        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: false })
            .unwrap();
        assert_eq!(store.provider_model.active_provider, "Provider One");
        assert_eq!(store.provider_model.active_model, "m1-alt");
    }

    #[test]
    fn hydrate_task_preserves_tech_master_agent_key_over_attributed_explicit() {
        let raw = json!({
            "taskId": "task-tm-live",
            "projectId": "proj-787818a8",
            "attributedProjectId": "proj-787818a8",
            "attributedAgentKey": "proj-787818a8:explicit",
            "agentKey": "proj-787818a8:tech_master",
            "title": "HumanAgent 可升级能力审计与方向建议",
            "status": "running",
            "ownerEpoch": 1,
            "createdAt": "2026-12-27T07:30:00Z",
            "updatedAt": "2026-12-27T07:30:00Z"
        });
        let snap = project_task_snapshot_value(&raw).expect("parse task snapshot");
        assert_eq!(snap.agent_key.as_deref(), Some("proj-787818a8:tech_master"));
        assert_eq!(crate::ops::resolve_task_role_badge(&snap).1, "交互");

        let mut store = UiV2AppStore::new(1280);
        let detail_json = json!({
            "task": {
                "taskId": "task-tm-live",
                "attributedAgentKey": "proj-787818a8:explicit",
                "snapshot": {
                    "taskId": "task-tm-live",
                    "agentKey": "proj-787818a8:tech_master",
                    "status": "running",
                    "title": "HumanAgent 可升级能力审计与方向建议"
                }
            }
        });
        hydrate_task_detail(&mut store, "task-tm-live", &detail_json);
        let detail = store.task_details.get("task-tm-live").expect("hydrated detail");
        assert_eq!(detail.agent_key.as_deref(), Some("proj-787818a8:tech_master"));
    }

    #[test]
    fn set_session_effort_updates_store_and_emits_scoped_defaults_payload() {
        let mut store = UiV2AppStore::demo(1280);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_eff_1"), None);
        store.active_project_id = "global".into();
        store.active_agent_key = "global:ceo".into();
        store.sync_active_provider_model_from_scope();
        store.pending_http_effects.clear();

        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider",
            "",
            "set_session_effort",
            "xhigh",
            "",
            "",
        );
        assert_eq!(store.provider_model.active_effort, "xhigh");
        assert_eq!(store.provider_model.effective_effort, "xhigh");
        let ceo_op = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:provider.set_defaults")
            .expect("expected op:provider.set_defaults")
            .request
            .body_json
            .as_deref()
            .unwrap_or("")
            .to_string();
        assert!(ceo_op.contains("\"routingScope\":\"ceo\""), "{ceo_op}");
        assert!(ceo_op.contains("\"effort\":\"xhigh\""), "{ceo_op}");

        // Clearing back to default emits explicit empty effort string for backend clearing.
        store.pending_http_effects.clear();
        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider",
            "",
            "set_session_effort",
            "",
            "",
            "",
        );
        assert_eq!(store.provider_model.active_effort, "");
        let clear_op = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:provider.set_defaults")
            .expect("expected op:provider.set_defaults")
            .request
            .body_json
            .as_deref()
            .unwrap_or("")
            .to_string();
        assert!(clear_op.contains("\"effort\":\"\""), "{clear_op}");

        // Spawn worker defaults to medium and persists independently via set_worker_effort.
        assert_eq!(store.provider_model.effective_worker_effort, "medium");
        store.pending_http_effects.clear();
        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider",
            "",
            "set_worker_effort",
            "low",
            "",
            "",
        );
        assert_eq!(store.provider_model.worker_effort, "low");
        assert_eq!(store.provider_model.effective_worker_effort, "low");
        let worker_op = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:provider.set_defaults")
            .expect("expected op:provider.set_defaults for worker effort")
            .request
            .body_json
            .as_deref()
            .unwrap_or("")
            .to_string();
        assert!(worker_op.contains("\"worker\""), "{worker_op}");
        assert!(worker_op.contains("\"effort\":\"low\""), "{worker_op}");
    }

    fn seed_stale_approval_item(store: &mut UiV2AppStore, task_id: &str, project_id: &str) {
        store.approval_items.push(ApprovalInboxItem {
            id: task_id.to_string(),
            project_id: project_id.to_string(),
            project_name: "NNAnything".to_string(),
            ticket_id: task_id.to_string(),
            issued_by: format!("{project_id}:explicit"),
            origin_initiator: format!("{project_id}:explicit"),
            is_ceo_initiated: false,
            kind_tag: "[请示确认]".to_string(),
            title: "待审批测试任务".to_string(),
            reason: "请确认是否继续".to_string(),
            options: vec!["批准".to_string(), "拒绝".to_string()],
            reviewer_hint: String::new(),
        });
    }

    #[test]
    fn stale_approval_whitebox_sse_task_updated_decision_clears_local_approval_and_refreshes_inbox() {
        let mut store = UiV2AppStore::demo(390);
        store.live_sync_enabled = true;
        store.sse_store.reset_stream_cursor();
        seed_stale_approval_item(&mut store, "task-456e2f08", "proj-cb4a27fd");
        store.pending_http_effects.clear();

        let payload = json!({
            "taskId": "task-456e2f08",
            "decision": "approved"
        });
        ingest_sse_event(&mut store, "task.updated", Some(10), &payload.to_string());

        assert!(
            !store.approval_items.iter().any(|it| it.id == "task-456e2f08"),
            "SSE task.updated with decision must prune resolved task from approval_items"
        );
        assert!(
            store.pending_http_effects.iter().any(|eff| eff.tag == "approvals"),
            "SSE task.updated with decision must queue api/approvals/inbox refresh, got tags: {:?}",
            store.pending_http_effects.iter().map(|e| e.tag.as_str()).collect::<Vec<_>>()
        );
        assert!(
            store.pending_http_effects.iter().any(|eff| eff.tag == "state_snapshot"),
            "SSE task.updated with decision must queue state_snapshot refresh, got tags: {:?}",
            store.pending_http_effects.iter().map(|e| e.tag.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn stale_approval_whitebox_synthesized_approvals_suppresses_items_no_longer_waiting_in_sse_store() {
        let mut store = UiV2AppStore::demo(390);
        seed_stale_approval_item(&mut store, "task-456e2f08", "proj-cb4a27fd");
        seed_stale_approval_item(&mut store, "task-not-yet-loaded", "proj-cb4a27fd");
        seed_stale_approval_item(&mut store, "task-still-waiting", "proj-cb4a27fd");

        let running_snap: ha_types::TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-456e2f08",
            "projectId": "proj-cb4a27fd",
            "agentKey": "proj-cb4a27fd:explicit",
            "title": "已恢复运行任务",
            "directive": "run",
            "ownerEpoch": 3,
            "status": "running",
            "createdAt": "2026-12-28T08:00:00Z",
            "updatedAt": "2026-12-28T09:00:00Z"
        }))
        .unwrap();
        let waiting_snap: ha_types::TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-still-waiting",
            "projectId": "proj-cb4a27fd",
            "agentKey": "proj-cb4a27fd:explicit",
            "title": "仍在等待审批任务",
            "directive": "ask",
            "ownerEpoch": 2,
            "status": "waiting",
            "waitingQuestion": "请确认",
            "pendingAsk": {
                "question": "请确认",
                "multiSelect": false,
                "askedBy": "proj-cb4a27fd:explicit",
                "options": [{ "label": "确认" }]
            },
            "createdAt": "2026-12-28T08:00:00Z",
            "updatedAt": "2026-12-28T09:00:00Z"
        }))
        .unwrap();
        let _ = store.sse_store.upsert_task_snapshot(None, running_snap);
        let _ = store.sse_store.upsert_task_snapshot(None, waiting_snap);

        let list = store.synthesized_and_inbox_approvals();
        assert!(
            !list.iter().any(|it| it.id == "task-456e2f08"),
            "approval_items entry whose authoritative snapshot is running must be suppressed"
        );
        assert!(
            list.iter().any(|it| it.id == "task-not-yet-loaded"),
            "approval_items entry not yet present in sse_store must be preserved"
        );
        assert!(
            list.iter().any(|it| it.id == "task-still-waiting"),
            "approval_items entry still requiring human decision must be preserved"
        );
    }

    #[test]
    fn stale_approval_whitebox_stale_approve_http_400_clears_local_state_and_reconciles() {
        let mut store = UiV2AppStore::demo(390);
        store.live_sync_enabled = true;
        seed_stale_approval_item(&mut store, "task-456e2f08", "proj-cb4a27fd");
        store.pending_http_effects.clear();

        ingest_http_response(
            &mut store,
            "op:task.approve:task-456e2f08",
            400,
            "application/json",
            &json!({ "error": "当前任务未处于等待/阻塞审批态" }).to_string(),
        );

        assert!(
            store.remote_flags.status_error_notice.is_none(),
            "stale approve HTTP 400 must not leave status_error_notice: {:?}",
            store.remote_flags.status_error_notice
        );
        assert!(
            store
                .remote_flags
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("已处理") || s.contains("同步")),
            "stale approve HTTP 400 must show calm reconciliation notice: {:?}",
            store.remote_flags.status_notice
        );
        assert!(
            !store.approval_items.iter().any(|it| it.id == "task-456e2f08"),
            "stale approve HTTP 400 must prune task from approval_items"
        );
        let tags: Vec<&str> = store
            .pending_http_effects
            .iter()
            .map(|e| e.tag.as_str())
            .collect();
        assert!(
            tags.contains(&"approvals")
                && tags.contains(&"runtime_status")
                && tags.contains(&"state_snapshot"),
            "stale approve HTTP 400 must queue approvals + runtime_status + state_snapshot refresh, got: {tags:?}"
        );
    }

    #[test]
    fn stale_approval_whitebox_error_notice_clears_on_dismiss_project_switch_and_subsequent_success() {
        let mut store = UiV2AppStore::demo(390);
        store.live_sync_enabled = true;

        ingest_http_response(
            &mut store,
            "op:task.stop:task-xyz",
            500,
            "application/json",
            &json!({ "error": "内部调度异常" }).to_string(),
        );
        let err = store
            .remote_flags
            .status_error_notice
            .as_deref()
            .expect("genuine 500 must set status_error_notice");
        assert!(
            !err.contains("op:task.stop:task-xyz") && !err.contains("op:"),
            "status_error_notice must not leak raw internal tag: {err}"
        );
        assert!(err.contains("内部调度异常"), "error detail must remain readable: {err}");

        store
            .apply_action(crate::store::UiV2Action::BackendOp {
                resource: "client".to_string(),
                target_id: "notice".to_string(),
                op: "dismiss".to_string(),
                arg1: String::new(),
                arg2: String::new(),
                arg3: String::new(),
            })
            .expect("client:notice:dismiss should succeed");
        assert!(store.remote_flags.status_error_notice.is_none());

        // Error clears on switching project/workspace.
        ingest_http_response(
            &mut store,
            "op:task.stop:task-xyz",
            500,
            "application/json",
            &json!({ "error": "内部调度异常" }).to_string(),
        );
        assert!(store.remote_flags.status_error_notice.is_some());
        store
            .apply_action(crate::store::UiV2Action::SelectProject {
                project_id: "proj-48522357".to_string(),
            })
            .expect("SelectProject should succeed");
        assert!(
            store.remote_flags.status_error_notice.is_none(),
            "switching project must clear stale status_error_notice"
        );

        // Error clears on subsequent successful user op.
        ingest_http_response(
            &mut store,
            "op:task.stop:task-xyz",
            500,
            "application/json",
            &json!({ "error": "内部调度异常" }).to_string(),
        );
        assert!(store.remote_flags.status_error_notice.is_some());
        ingest_http_response(
            &mut store,
            "op:task.resume:task-abc",
            200,
            "application/json",
            &json!({ "ok": true }).to_string(),
        );
        assert!(
            store.remote_flags.status_error_notice.is_none(),
            "subsequent successful user op must clear status_error_notice"
        );
    }

    fn seed_picker_race_store() -> UiV2AppStore {
        let mut store = UiV2AppStore::new(1280);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_tm_picker"), None);
        store.live_hydrating = false;
        store.projects.push(WorkspaceProjectEntry {
            id: "proj-tm".into(),
            name: "humanagent".into(),
            raw_name: "humanagent".into(),
            workspace_id: "ws-1".into(),
            workspace_group: "ws-1".into(),
            host_id: "local".into(),
            cwd: "/tmp/proj-tm".into(),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 4,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 10,
            auto_dispatch_cooldown_secs: 300,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: "proj-tm:explicit".into(),
            is_self_source: true,
            agents: Vec::new(),
        });
        store.provider_pool = vec![
            ProviderPoolOption {
                id: "p1".into(),
                label: "codex-oauth".into(),
                kind: "codex-oauth".into(),
                protocol: "responses".into(),
                base_url: String::new(),
                enabled: true,
                max_tokens: 32768,
                models: vec!["gpt-5.4".into(), "gpt-6.2-sol".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "p_bottom".into(),
                label: "rcc-responses".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: String::new(),
                enabled: true,
                max_tokens: 32768,
                models: vec!["auto".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "p_bottom".into();
        store.default_model_id = "auto".into();
        store.role_routing.insert(
            "tech_master".into(),
            RoleRoutingSlot {
                provider: "p_bottom".into(),
                model: "auto".into(),
                ..Default::default()
            },
        );
        store.active_project_id = "proj-tm".into();
        store.active_agent_key = "proj-tm:explicit".into();
        store.sync_active_provider_model_from_scope();
        store
    }

    #[test]
    fn model_picker_browsing_survives_sse_and_providers_hydration_without_jumping_to_default() {
        use crate::store::{UiV2Action, UiV2ProviderScope};
        let mut store = seed_picker_race_store();
        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_ui_picker_provider, "p_bottom");

        // Open ModelPicker drawer -> initializes cursor once to active provider.
        store
            .apply_action(UiV2Action::Route {
                action_key: "nav.drawer.model_picker".into(),
            })
            .unwrap();
        assert!(store.is_provider_picker_browsing());
        assert_eq!(store.provider_ui_picker_provider, "p_bottom");

        // User clicks `p1` (top provider) in the left column.
        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider_ui",
            "p1",
            "select_picker_provider",
            "",
            "",
            "",
        );
        assert_eq!(store.provider_ui_picker_provider, "p1");

        // Background GET api/providers and SSE runtime_status arrive while user is browsing.
        let pool_json = json!([
            { "id": "p1", "label": "codex-oauth", "kind": "codex-oauth", "protocol": "responses", "enabled": true, "models": ["gpt-5.4", "gpt-6.2-sol"] },
            { "id": "p_bottom", "label": "rcc-responses", "kind": "http", "protocol": "responses", "enabled": true, "models": ["auto"] }
        ]);
        let stale_providers_body = json!({
            "defaultProvider": "p_bottom",
            "defaultModel": "auto",
            "pool": pool_json,
            "subagentDefaults": {
                "tech_master": { "provider": "p_bottom", "model": "auto" }
            },
            "projectOverrides": {}
        })
        .to_string();
        ingest_http_response(
            &mut store,
            "providers_config",
            200,
            "application/json",
            &stale_providers_body,
        );
        assert_eq!(
            store.provider_ui_picker_provider, "p1",
            "providers_config hydration must not jump picker back to bottom default"
        );

        let rt_body = json!({
            "defaultProvider": "p_bottom",
            "defaultModel": "auto",
            "providers": pool_json,
            "activeTasks": []
        })
        .to_string();
        ingest_http_response(
            &mut store,
            "runtime_status",
            200,
            "application/json",
            &rt_body,
        );
        assert_eq!(
            store.provider_ui_picker_provider, "p1",
            "SSE runtime_status hydration must not jump picker back to bottom default"
        );

        // User selects `p1 / gpt-5.4` for ProjectTechMaster.
        store.pending_http_effects.clear();
        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider",
            "p1",
            "set_session_model",
            "gpt-5.4",
            "",
            "",
        );
        assert_eq!(store.provider_config_writes_in_flight, 1);
        assert_eq!(store.provider_model.active_model, "gpt-5.4");
        assert!(store.provider_model.project_override_enabled);
        let ov = store.project_provider_overrides.get("proj-tm").unwrap();
        assert_eq!(ov.subagent_defaults["tech_master"].provider, "p1");
        assert_eq!(ov.subagent_defaults["tech_master"].model, "gpt-5.4");
        assert!(
            store
                .pending_http_effects
                .iter()
                .any(|e| e.tag == "op:provider.set_defaults")
        );

        // Stale GET api/providers returns BEFORE op:provider.set_defaults ack -> must NOT clobber!
        ingest_http_response(
            &mut store,
            "providers_config",
            200,
            "application/json",
            &stale_providers_body,
        );
        assert_eq!(store.provider_config_writes_in_flight, 1);
        assert_eq!(store.provider_model.active_model, "gpt-5.4");
        let ov_after_stale = store.project_provider_overrides.get("proj-tm").unwrap();
        assert_eq!(ov_after_stale.subagent_defaults["tech_master"].provider, "p1");
        assert_eq!(ov_after_stale.subagent_defaults["tech_master"].model, "gpt-5.4");

        // Final op:provider.set_defaults 200 OK ack arrives with persisted project override.
        let persisted_body = json!({
            "defaultProvider": "p_bottom",
            "defaultModel": "auto",
            "pool": pool_json,
            "subagentDefaults": {
                "tech_master": { "provider": "p_bottom", "model": "auto" }
            },
            "projectOverrides": {
                "proj-tm": {
                    "subagentDefaults": {
                        "tech_master": { "provider": "p1", "model": "gpt-5.4" }
                    }
                }
            }
        })
        .to_string();
        ingest_http_response(
            &mut store,
            "op:provider.set_defaults",
            200,
            "application/json",
            &persisted_body,
        );
        assert_eq!(store.provider_config_writes_in_flight, 0);
        assert_eq!(store.provider_model.active_model, "gpt-5.4");
        assert!(store.provider_model.project_override_enabled);
        assert_eq!(store.provider_ui_picker_provider, "p1");
    }

    #[test]
    fn settings_inline_picker_browsing_survives_sse_hydration() {
        let mut store = seed_picker_race_store();
        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider_ui",
            "model",
            "open_cell",
            "tech_master",
            "p_bottom",
            "",
        );
        assert!(store.is_provider_picker_browsing());
        assert_eq!(store.provider_ui_picker_provider, "p_bottom");

        super::generic_ops::on_generic_backend_op(
            &mut store,
            "provider_ui",
            "p1",
            "select_picker_provider",
            "",
            "",
            "",
        );
        assert_eq!(store.provider_ui_picker_provider, "p1");

        let rt_body = json!({
            "defaultProvider": "p_bottom",
            "defaultModel": "auto",
            "activeTasks": []
        })
        .to_string();
        ingest_http_response(
            &mut store,
            "runtime_status",
            200,
            "application/json",
            &rt_body,
        );
        assert_eq!(
            store.provider_ui_picker_provider, "p1",
            "Settings inline model picker must not jump back to default on SSE hydration"
        );
    }

    #[test]
    fn toggle_project_override_does_not_bounce_or_wipe_sibling_overrides() {
        use crate::store::{ProjectProviderOverrideState, UiV2Action};
        let mut store = seed_picker_race_store();
        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        assert!(!store.provider_model.project_override_enabled);

        // Inheriting global default: toggling queues NO HTTP write and shows guidance notice.
        store.pending_http_effects.clear();
        store
            .apply_action(UiV2Action::ToggleProjectOverride)
            .unwrap();
        assert!(store.pending_http_effects.is_empty());
        assert!(
            store
                .remote_flags
                .status_notice
                .as_deref()
                .is_some_and(|s| s.contains("直接点选"))
        );

        // Unrelated effort override alone must NOT light up model override toggle.
        store.project_provider_overrides.insert(
            "proj-tm".into(),
            ProjectProviderOverrideState {
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        effort: "medium".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );
        store.sync_active_provider_model_from_scope();
        assert!(!store.provider_model.project_override_enabled);

        // Clearing TechMaster model override preserves `tech_master.effort` AND project `default_provider`.
        store.project_provider_overrides.insert(
            "proj-tm".into(),
            ProjectProviderOverrideState {
                default_provider: "p1".into(),
                default_model: "gpt-5.4".into(),
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        provider: "p1".into(),
                        model: "gpt-6.2-sol".into(),
                        effort: "high".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );
        store.sync_active_provider_model_from_scope();
        assert!(store.provider_model.project_override_enabled);
        store.pending_http_effects.clear();
        store
            .apply_action(UiV2Action::ToggleProjectOverride)
            .unwrap();
        let ov = store.project_provider_overrides.get("proj-tm").unwrap();
        assert_eq!(ov.default_provider, "p1");
        assert_eq!(ov.default_model, "gpt-5.4");
        assert_eq!(ov.subagent_defaults["tech_master"].provider, "");
        assert_eq!(ov.subagent_defaults["tech_master"].model, "");
        assert_eq!(ov.subagent_defaults["tech_master"].effort, "high");
        assert!(
            store
                .pending_http_effects
                .iter()
                .any(|e| e.tag == "op:provider.set_defaults")
        );
    }

    #[test]
    fn hydrates_scheduled_patrol_and_timer_counts_separately_and_marks_archived_notice() {
        let mut store = UiV2AppStore::new(1280);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_sched"), None);
        store.live_hydrating = false;

        hydrate_patrol_array(
            &mut store,
            &[
                json!({"jobId": "p1", "name": "enabled-global", "projectId": "global", "enabled": true}),
                json!({"jobId": "p2", "name": "disabled-global", "projectId": "global", "enabled": false}),
                json!({"jobId": "p3", "name": "enabled-news", "projectId": "proj-news", "enabled": true}),
            ],
        );
        hydrate_pending_timers(
            &mut store,
            &[
                json!({"timerId": "t1", "projectId": "global", "holderAgent": "global:ceo"}),
                json!({"timerId": "t2", "holderAgent": "proj-news:explicit"}),
            ],
        );
        assert_eq!(store.project_scheduled_count("global"), 2);
        assert_eq!(store.project_scheduled_count("proj-news"), 2);
        assert_eq!(store.project_scheduled_count("proj-empty"), 0);

        store.sessions_by_agent.insert(
            "proj-news:explicit".into(),
            vec![crate::store::ChatSessionSummary {
                session_id: "main".into(),
                title: "新闻主会话".into(),
                is_main: true,
                is_sub_session: false,
                has_live_task: false,
                accepts_external_ingress: true,
                last_message_preview: String::new(),
                updated_at: "2026-12-28T10:00:00Z".into(),
                archived: false,
            }],
        );
        ingest_http_response(
            &mut store,
            "op:agent.session_archive:proj-news:explicit",
            200,
            "application/json",
            &json!({"ok": true, "archivedSessionId": "main", "nextSessionId": "main"}).to_string(),
        );
        assert!(store.sessions_by_agent["proj-news:explicit"][0].archived);
        assert_eq!(store.remote_flags.status_notice.as_deref(), Some("会话已归档"));
    }

    #[test]
    fn ui_state_hydration_restores_before_and_after_workspaces_and_syncs_model() {
        use crate::store::{
            ProjectProviderOverrideState, ProviderPoolOption, RoleRoutingSlot, UiV2ProviderScope,
        };
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_ui_1"), None);
        assert!(store.pending_http_effects.iter().any(|e| e.tag == "ui_state"));
        store.pending_http_effects.clear();

        store.provider_pool = vec![
            ProviderPoolOption {
                id: "p1".into(),
                label: "Provider One".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m1".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "p2".into(),
                label: "Provider Two".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:10000".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m2-tm".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "p1".into();
        store.default_model_id = "m1".into();
        store.project_provider_overrides.insert(
            "proj-ntework".into(),
            ProjectProviderOverrideState {
                default_provider: "p1".into(),
                default_model: "m1".into(),
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        provider: "p2".into(),
                        model: "m2-tm".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );

        // Case A: ui_state arrives BEFORE workspaces.
        ingest_http_response(
            &mut store,
            "ui_state",
            200,
            "application/json",
            &json!({
                "ok": true,
                "state": {
                    "activeProjectId": "proj-ntework",
                    "activeAgentKey": "proj-ntework:explicit",
                    "activeSessionId": "sess-saved",
                    "activeSessionByAgent": { "proj-ntework:explicit": "sess-saved" },
                    "activeCenterTab": "session",
                    "techMasterModeAgents": ["proj-ntework:explicit"],
                    "expandedHistoryProjects": ["proj-ntework"],
                    "expandedFolds": ["space_proj:proj-ntework", "composer_more"],
                    "collapsedFolds": ["live_plan:task-1"],
                    "leftSidebarCollapsed": true
                }
            })
            .to_string(),
        );
        assert!(store.ui_state_hydrated);
        assert_eq!(store.active_project_id, "proj-ntework");
        assert_eq!(store.active_agent_key, "proj-ntework:explicit");
        assert_eq!(store.active_session_id, "sess-saved");
        assert!(store.tech_master_mode_agents.contains("proj-ntework:explicit"));
        assert!(store.expanded_history_projects.contains("proj-ntework"));
        assert!(store.folds.is_open("space_proj:proj-ntework"));
        assert!(!store.folds.is_open("composer_more"));
        assert!(!store.folds.is_open_or("live_plan:task-1", true));
        assert!(store.drawer.left_sidebar_collapsed);
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_model.active_model, "m2-tm");
        assert!(
            store
                .pending_http_effects
                .iter()
                .any(|e| e.tag.starts_with("agent_state:proj-ntework:explicit")),
            "ui_state before workspaces must queue session hydration for restored agent"
        );

        // Workspaces arrive afterward and preserve restored project & mode.
        ingest_http_response(
            &mut store,
            "workspaces",
            200,
            "application/json",
            &json!({
                "workspaces": [{
                    "id": "ws-1",
                    "name": "Main",
                    "cwd": "/srv/main",
                    "projects": [
                        { "id": "proj-other", "name": "Other", "cwd": "/srv/other" },
                        { "id": "proj-ntework", "name": "ntework", "cwd": "/srv/ntework" }
                    ]
                }]
            })
            .to_string(),
        );
        assert_eq!(store.active_project_id, "proj-ntework");
        assert_eq!(store.active_agent_key, "proj-ntework:explicit");
    }

    #[test]
    fn ui_state_save_coalesces_rapid_mutations_and_drops_transient_folds() {
        use crate::store::UiV2Action;
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_ui_2"), None);
        store.pending_http_effects.clear();
        store.ui_state_hydrated = true;

        // Transient popover folds do not trigger a save.
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "proj_menu:proj-a".into(),
            })
            .unwrap();
        assert!(store.pending_http_effects.is_empty());

        // Multiple rapid structural mutations coalesce into a single save_ui_state effect.
        store
            .apply_action(UiV2Action::ToggleFold {
                fold_key: "space_proj:proj-a".into(),
            })
            .unwrap();
        store
            .apply_action(UiV2Action::ToggleProjectHistoryExpand {
                project_id: "proj-a".into(),
            })
            .unwrap();
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "proj-b".into(),
            })
            .unwrap();

        let saves: Vec<_> = store
            .pending_http_effects
            .iter()
            .filter(|e| e.tag == "op:runtime.save_ui_state")
            .collect();
        assert_eq!(saves.len(), 1, "rapid UI mutations must coalesce to one save");
        let body: Value = serde_json::from_str(saves[0].request.body_json.as_deref().unwrap()).unwrap();
        assert_eq!(body["op"], "save_ui_state");
        assert_eq!(body["activeProjectId"], "proj-b");
        assert_eq!(body["expandedHistoryProjects"], json!(["proj-a"]));
        let expanded = body["expandedFolds"].as_array().unwrap();
        assert!(expanded.iter().any(|v| v == "space_proj:proj-a"));
        assert!(!expanded.iter().any(|v| v == "proj_menu:proj-a"));

        // Preserves existing error banner when background save finishes.
        store.remote_flags.status_error_notice = Some("保留其他错误".into());
        ingest_http_response(
            &mut store,
            "op:runtime.save_ui_state",
            200,
            "application/json",
            r#"{"ok":true}"#,
        );
        assert_eq!(
            store.remote_flags.status_error_notice.as_deref(),
            Some("保留其他错误")
        );
    }

    #[test]
    fn tech_master_mode_survives_project_switch_and_legacy_tech_master_navigation() {
        use crate::store::{
            ProjectProviderOverrideState, ProviderPoolOption, RoleRoutingSlot, UiV2Action,
            UiV2ProviderScope,
        };
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_tm_switch"), None);
        store.pending_http_effects.clear();
        store.ui_state_hydrated = true;

        store.provider_pool = vec![
            ProviderPoolOption {
                id: "p-exp".into(),
                label: "Explicit".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m-exp".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "p-tm".into(),
                label: "TechMaster".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:10000".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m-tm".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "p-exp".into();
        store.default_model_id = "m-exp".into();
        store.project_provider_overrides.insert(
            "proj-a".into(),
            ProjectProviderOverrideState {
                default_provider: "p-exp".into(),
                default_model: "m-exp".into(),
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        provider: "p-tm".into(),
                        model: "m-tm".into(),
                        effort: "medium".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );

        // Select proj-a, turn TechMaster ON.
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "proj-a".into(),
            })
            .unwrap();
        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        assert!(store.is_tech_master_mode_active());
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_model.active_model, "m-tm");
        assert_eq!(store.provider_model.active_effort, "medium");

        // Switch to proj-b -> NOT TechMaster.
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "proj-b".into(),
            })
            .unwrap();
        assert!(!store.is_tech_master_mode_active());
        assert_eq!(store.provider_model.active_model, "m-exp");

        // Return to proj-a via SelectProject -> STILL TechMaster!
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "proj-a".into(),
            })
            .unwrap();
        assert!(store.is_tech_master_mode_active());
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_model.active_model, "m-tm");
        assert_eq!(
            store.resolved_active_provider_id_and_model(),
            Some(("p-tm".into(), "m-tm".into()))
        );

        // Return to proj-a via SelectChatSession -> STILL TechMaster!
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "proj-b".into(),
            })
            .unwrap();
        store
            .apply_action(UiV2Action::SelectChatSession {
                agent_key: "proj-a:explicit".into(),
                session_id: "main".into(),
            })
            .unwrap();
        assert!(store.is_tech_master_mode_active());
        assert_eq!(store.provider_model.active_model, "m-tm");

        // Legacy :tech_master session click normalizes into canonical :explicit key.
        store
            .apply_action(UiV2Action::SelectChatSession {
                agent_key: "proj-c:tech_master".into(),
                session_id: "main".into(),
            })
            .unwrap();
        assert!(store.tech_master_mode_agents.contains("proj-c:explicit"));
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "proj-b".into(),
            })
            .unwrap();
        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "proj-c".into(),
            })
            .unwrap();
        assert!(store.is_tech_master_mode_active());
    }

    #[test]
    fn boot_url_route_never_overwrites_ui_state_and_restores_tech_master_prefs() {
        use crate::store::{
            ProjectProviderOverrideState, ProviderPoolOption, RoleRoutingSlot, UiV2Action,
            UiV2ProviderScope,
        };
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_boot_url"), None);
        store.pending_http_effects.clear();

        store.provider_pool = vec![
            ProviderPoolOption {
                id: "p-exp".into(),
                label: "Explicit".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m-exp".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "p-tm".into(),
                label: "TechMaster".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:10000".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m-tm".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "p-exp".into();
        store.default_model_id = "m-exp".into();
        store.project_provider_overrides.insert(
            "proj-url".into(),
            ProjectProviderOverrideState {
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        provider: "p-tm".into(),
                        model: "m-tm".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );

        store
            .apply_action(UiV2Action::ApplyBootUrlRoute {
                project_id: "proj-url".into(),
                agent_key: "proj-url:explicit".into(),
                session_id: "main".into(),
                panel_tab: String::new(),
                drill_task_id: String::new(),
            })
            .unwrap();
        assert!(store.ui_state_url_pinned);
        assert!(!store.ui_state_user_navigated);
        assert!(!store.ui_state_user_mutated_prefs);
        assert!(
            !store
                .pending_http_effects
                .iter()
                .any(|e| e.tag == "op:runtime.save_ui_state"),
            "ApplyBootUrlRoute must NEVER overwrite daemon ui-state.json"
        );

        // Daemon ui_state arrives later with saved TechMaster mode and a different last project.
        ingest_http_response(
            &mut store,
            "ui_state",
            200,
            "application/json",
            &json!({
                "ok": true,
                "state": {
                    "activeProjectId": "proj-other",
                    "activeAgentKey": "proj-other:explicit",
                    "techMasterModeAgents": ["proj-url:tech_master"],
                    "expandedHistoryProjects": ["proj-url"],
                    "leftSidebarCollapsed": true
                }
            })
            .to_string(),
        );
        // URL-pinned project is preserved, AND TechMaster pref + provider route ARE restored!
        assert_eq!(store.active_project_id, "proj-url");
        assert_eq!(store.active_agent_key, "proj-url:explicit");
        assert!(store.tech_master_mode_agents.contains("proj-url:explicit"));
        assert!(store.is_tech_master_mode_active());
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_model.active_model, "m-tm");
        assert!(store.expanded_history_projects.contains("proj-url"));
        assert!(store.drawer.left_sidebar_collapsed);
    }

    #[test]
    fn single_entry_provider_mutations_preserve_effort_and_isolate_ceo_scope() {
        use crate::provider_routing::{
            apply_provider_route_mutation, ProviderMutationTarget, ProviderRouteMutation,
        };
        use crate::store::ProviderPoolOption;
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_single_prov"), None);
        store.pending_http_effects.clear();
        store.provider_pool = vec![
            ProviderPoolOption {
                id: "global-p".into(),
                label: "Global".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["global-m".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "ceo-p".into(),
                label: "CEO".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:5555".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["ceo-m".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "global-p".into();
        store.default_model_id = "global-m".into();
        store.active_project_id = "global".into();
        store.active_agent_key = "global:ceo".into();

        // Setting CEO effort must NOT leak global-p/global-m into CEO override payload!
        let outcome = apply_provider_route_mutation(
            &mut store,
            ProviderRouteMutation::SetEffort {
                target: ProviderMutationTarget::ActiveSession,
                effort: "high".into(),
            },
        );
        sync_provider_persist_plan(&mut store, outcome.persist);
        let body_str = store
            .pending_http_effects
            .last()
            .unwrap()
            .request
            .body_json
            .as_deref()
            .unwrap();
        let body: Value = serde_json::from_str(body_str).unwrap();
        assert_eq!(body["routingScope"], "ceo");
        assert_eq!(body["defaultProvider"], "", "{body}");
        assert_eq!(body["defaultModel"], "", "{body}");
        assert_eq!(body["subagentDefaults"]["ceo"]["effort"], "high");

        // Setting then clearing CEO model emits explicit empty strings while preserving CEO effort.
        store.pending_http_effects.clear();
        let set_model = apply_provider_route_mutation(
            &mut store,
            ProviderRouteMutation::SetModel {
                target: ProviderMutationTarget::ActiveSession,
                provider_id: "ceo-p".into(),
                model: "ceo-m".into(),
            },
        );
        sync_provider_persist_plan(&mut store, set_model.persist);
        let body_set: Value = serde_json::from_str(
            store
                .pending_http_effects
                .last()
                .unwrap()
                .request
                .body_json
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body_set["routingScope"], "ceo");
        assert_eq!(body_set["defaultProvider"], "ceo-p");
        assert_eq!(body_set["defaultModel"], "ceo-m");
        assert_eq!(body_set["subagentDefaults"]["ceo"]["effort"], "high");

        store.pending_http_effects.clear();
        let clear_model = apply_provider_route_mutation(
            &mut store,
            ProviderRouteMutation::ClearModel {
                target: ProviderMutationTarget::ActiveSession,
            },
        );
        sync_provider_persist_plan(&mut store, clear_model.persist);
        let body_clear: Value = serde_json::from_str(
            store
                .pending_http_effects
                .last()
                .unwrap()
                .request
                .body_json
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body_clear["routingScope"], "ceo");
        assert_eq!(body_clear["defaultProvider"], "");
        assert_eq!(body_clear["defaultModel"], "");
        assert_eq!(body_clear["subagentDefaults"]["ceo"]["effort"], "high");

        // Clearing CEO effort sends explicit empty string so daemon actually clears it.
        store.pending_http_effects.clear();
        let clear_eff = apply_provider_route_mutation(
            &mut store,
            ProviderRouteMutation::SetEffort {
                target: ProviderMutationTarget::ActiveSession,
                effort: "default".into(),
            },
        );
        sync_provider_persist_plan(&mut store, clear_eff.persist);
        let body2: Value = serde_json::from_str(
            store
                .pending_http_effects
                .last()
                .unwrap()
                .request
                .body_json
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body2["subagentDefaults"]["ceo"]["effort"], "");
    }

    #[test]
    fn reconciles_tech_master_mode_from_live_task_so_composer_matches_running_model() {
        use crate::store::{
            ProjectProviderOverrideState, ProviderPoolOption, RoleRoutingSlot, UiV2Action,
            UiV2ProviderScope,
        };
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_reconcile_tm"), None);
        store.live_hydrating = false;
        store.provider_pool = vec![
            ProviderPoolOption {
                id: "rcc-responses".into(),
                label: "rcc-responses".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["auto".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "rcc-10000".into(),
                label: "rcc-10000".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:10000".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["deepseek-tm".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "rcc-responses".into();
        store.default_model_id = "auto".into();
        store.project_provider_overrides.insert(
            "proj-93fbbb9c".into(),
            ProjectProviderOverrideState {
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        provider: "rcc-10000".into(),
                        model: "deepseek-tm".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );
        store.active_project_id = "proj-93fbbb9c".into();
        store.active_agent_key = "proj-93fbbb9c:explicit".into();
        store.sync_active_provider_model_from_scope();
        assert!(!store.is_tech_master_mode_active());
        assert_eq!(store.provider_model.active_model, "auto");

        let runtime_payload = json!({
            "activeTasks": [{
                "taskId": "task-tm-live",
                "title": "live tm",
                "directive": "diag",
                "projectId": "proj-93fbbb9c",
                "agentKey": "proj-93fbbb9c:explicit",
                "sessionId": "main",
                "interactiveMode": "tech_master",
                "status": "running",
                "ownerEpoch": 1,
                "createdAt": "2026-12-29T00:00:00Z",
                "updatedAt": "2026-12-29T00:00:00Z"
            }]
        });
        hydrate_runtime_and_tasks(&mut store, &runtime_payload);
        assert!(store.is_tech_master_mode_active());
        assert_eq!(
            store.resolve_active_provider_scope(),
            UiV2ProviderScope::ProjectTechMaster
        );
        assert_eq!(store.provider_model.active_model, "deepseek-tm");

        // Explicit manual toggle back to normal must NOT be snapped back by subsequent hydration.
        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: false })
            .unwrap();
        assert!(!store.is_tech_master_mode_active());
        hydrate_runtime_and_tasks(&mut store, &runtime_payload);
        assert!(!store.is_tech_master_mode_active());
        assert_eq!(store.provider_model.active_model, "auto");
    }

    #[test]
    fn model_picker_manager_and_worker_bundle_mutations_emit_single_exit_payloads() {
        use crate::provider_routing::{
            apply_provider_route_mutation, resolve_active_provider_route, ProviderRouteMutation,
        };
        use crate::store::{
            ProjectProviderOverrideState, ProviderPoolOption, RoleRoutingSlot, UiV2Action,
        };
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_bundle_picker"), None);
        store.pending_http_effects.clear();
        store.provider_pool = vec![
            ProviderPoolOption {
                id: "p1".into(),
                label: "p1".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:4444".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m1".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
            ProviderPoolOption {
                id: "p2".into(),
                label: "p2".into(),
                kind: "http".into(),
                protocol: "responses".into(),
                base_url: "http://127.0.0.1:10000".into(),
                enabled: true,
                max_tokens: 32_768,
                models: vec!["m2".into()],
                effort: String::new(),
                healthy: true,
                quota_note: "ok".into(),
                ..Default::default()
            },
        ];
        store.default_provider_id = "p1".into();
        store.default_model_id = "m1".into();
        store.active_project_id = "proj-b".into();
        store.active_agent_key = "proj-b:explicit".into();
        store.project_provider_overrides.insert(
            "proj-b".into(),
            ProjectProviderOverrideState {
                subagent_defaults: std::collections::BTreeMap::from([(
                    "tech_master".into(),
                    RoleRoutingSlot {
                        provider: "p2".into(),
                        model: "m2".into(),
                        ..Default::default()
                    },
                )]),
                ..Default::default()
            },
        );
        store
            .apply_action(UiV2Action::SetTechMasterMode { enabled: true })
            .unwrap();
        let initial = resolve_active_provider_route(&store);
        assert!(initial.worker_follows_manager);
        assert_eq!(initial.worker_provider_id, "p2");
        assert_eq!(initial.worker_model, "m2");

        // Set worker effort for TechMaster scope -> writes tech_master_worker.effort.
        store.pending_http_effects.clear();
        let eff_out = apply_provider_route_mutation(
            &mut store,
            ProviderRouteMutation::SetWorkerEffort {
                effort: "low".into(),
            },
        );
        sync_provider_persist_plan(&mut store, eff_out.persist);
        let eff_body: Value = serde_json::from_str(
            store
                .pending_http_effects
                .last()
                .unwrap()
                .request
                .body_json
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            eff_body["subagentDefaults"]["tech_master_worker"]["effort"],
            "low"
        );

        // Pin fixed worker model -> preserves effort, emits syncOpenSessionAgentKey.
        store.pending_http_effects.clear();
        let fix_out = apply_provider_route_mutation(
            &mut store,
            ProviderRouteMutation::SetWorkerModel {
                provider_id: "p1".into(),
                model: "m1".into(),
            },
        );
        sync_provider_persist_plan(&mut store, fix_out.persist);
        let after_fix = resolve_active_provider_route(&store);
        assert!(!after_fix.worker_follows_manager);
        assert_eq!(after_fix.worker_provider_id, "p1");
        assert_eq!(after_fix.worker_model, "m1");
        assert_eq!(after_fix.effective_worker_effort, "low");
        let fix_body: Value = serde_json::from_str(
            store
                .pending_http_effects
                .last()
                .unwrap()
                .request
                .body_json
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fix_body["projectId"], "proj-b");
        assert_eq!(
            fix_body["subagentDefaults"]["tech_master_worker"]["provider"],
            "p1"
        );
        assert_eq!(
            fix_body["subagentDefaults"]["tech_master_worker"]["model"],
            "m1"
        );
        assert_eq!(
            fix_body["subagentDefaults"]["tech_master_worker"]["effort"],
            "low"
        );
        assert_eq!(fix_body["syncOpenSessionAgentKey"], "proj-b:explicit");

        // Switch worker back to follow manager -> preserves effort and snaps back to p2/m2.
        store.pending_http_effects.clear();
        let follow_out = apply_provider_route_mutation(
            &mut store,
            ProviderRouteMutation::FollowManagerWorkerModel,
        );
        sync_provider_persist_plan(&mut store, follow_out.persist);
        let after_follow = resolve_active_provider_route(&store);
        assert!(after_follow.worker_follows_manager);
        assert_eq!(after_follow.worker_provider_id, "p2");
        assert_eq!(after_follow.worker_model, "m2");
        assert_eq!(after_follow.effective_worker_effort, "low");
        let follow_body: Value = serde_json::from_str(
            store
                .pending_http_effects
                .last()
                .unwrap()
                .request
                .body_json
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            follow_body["subagentDefaults"]["tech_master_worker"]["effort"],
            "low"
        );
        assert_eq!(
            follow_body["subagentDefaults"]["tech_master_worker"]
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or(""),
            ""
        );

        // SSE task.updated with model immediately updates live telemetry card.
        ingest_sse_event(
            &mut store,
            "task.updated",
            Some(99),
            &json!({
                "kind": "task.updated",
                "data": {
                    "taskId": "task-live-1",
                    "providerId": "p2",
                    "model": "m2",
                    "reason": "live_routing_epoch_switch"
                }
            })
            .to_string(),
        );
        assert_eq!(store.task_live_telemetry["task-live-1"].model, "m2");
    }

    #[test]
    fn power_mode_toggle_sends_tier_and_syncs_from_http_and_sse() {
        let mut store = UiV2AppStore::demo(1280);
        store.live_sync_enabled = true;
        store.live_base_url = "http://127.0.0.1:10086".into();
        store.remote_flags.low_power_mode = false;

        // Toggle ON -> sends enabled=true and tier=low_power
        store
            .apply_action(crate::store::UiV2Action::ToggleRemoteFlag {
                flag: "low_power".into(),
            })
            .unwrap();
        assert!(store.remote_flags.low_power_mode);
        let eff_on = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:system.set_power_mode")
            .expect("set_power_mode effect must be queued");
        let body_on = eff_on.request.body_json.as_deref().unwrap_or("");
        assert!(
            body_on.contains("\"enabled\":true") && body_on.contains("\"tier\":\"low_power\""),
            "expected enabled=true & tier=low_power, got: {body_on}"
        );
        store.pending_http_effects.clear();

        // HTTP response syncs authoritative enabled=false state
        let resp = r#"{"ok":true,"powerMode":{"enabled":false,"tier":"normal"}}"#;
        ingest_http_response(
            &mut store,
            "op:system.set_power_mode",
            200,
            "application/json",
            resp,
        );
        assert!(!store.remote_flags.low_power_mode);
        assert!(store
            .remote_flags
            .status_notice
            .as_deref()
            .is_some_and(|s| s.contains("正常全速")));
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "nodes_metrics"));
        store.pending_http_effects.clear();

        // Toggle OFF->ON->OFF verifies normal tier payload
        store.remote_flags.low_power_mode = true;
        store
            .apply_action(crate::store::UiV2Action::ToggleRemoteFlag {
                flag: "low_power".into(),
            })
            .unwrap();
        let eff_off = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "op:system.set_power_mode")
            .expect("set_power_mode off effect must be queued");
        let body_off = eff_off.request.body_json.as_deref().unwrap_or("");
        assert!(
            body_off.contains("\"enabled\":false") && body_off.contains("\"tier\":\"normal\""),
            "expected enabled=false & tier=normal, got: {body_off}"
        );
        store.pending_http_effects.clear();

        // SSE system.power_mode updates low_power_mode live
        ingest_sse_event(
            &mut store,
            "system.power_mode",
            Some(101),
            &json!({
                "kind": "system.power_mode",
                "data": {
                    "powerMode": { "enabled": true, "tier": "low_power" }
                }
            })
            .to_string(),
        );
        assert!(store.remote_flags.low_power_mode);
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.tag == "nodes_metrics"));
    }

    #[test]
    fn hydrate_task_detail_matches_parallel_tool_results_by_call_id() {
        let mut store = UiV2AppStore::demo(1280);
        let detail_json = json!({
            "task": {
                "taskId": "task-par-tools",
                "snapshot": {
                    "taskId": "task-par-tools",
                    "agentKey": "proj-x:worker",
                    "status": "succeeded",
                    "stage": "closed",
                    "title": "并行工具调用回执匹配"
                }
            },
            "journal": [
                {
                    "seq": 1,
                    "kind": "tool.call",
                    "ts": "2026-12-30T08:00:01Z",
                    "data": { "callId": "c1", "name": "plan.update", "arguments": { "steps": [] } }
                },
                {
                    "seq": 2,
                    "kind": "tool.call",
                    "ts": "2026-12-30T08:00:01Z",
                    "data": { "callId": "c2", "name": "read_file", "arguments": { "path": "a.rs" } }
                },
                {
                    "seq": 3,
                    "kind": "tool.result",
                    "ts": "2026-12-30T08:00:02Z",
                    "data": { "callId": "c1", "name": "plan.update", "ok": true, "output": "ok" }
                },
                {
                    "seq": 4,
                    "kind": "tool.result",
                    "ts": "2026-12-30T08:00:02Z",
                    "data": { "callId": "c2", "name": "read_file", "ok": true, "output": "contents" }
                }
            ]
        });
        hydrate_task_detail(&mut store, "task-par-tools", &detail_json);
        let detail = store.task_details.get("task-par-tools").expect("detail");
        assert!(
            detail.live_steps.iter().all(|s| s.status != "running"),
            "no live_step may stay running after matched parallel results: {:?}",
            detail.live_steps
        );
        assert_eq!(detail.live_steps.len(), 2);
        assert_eq!(detail.live_steps[0].status, "ok");
        assert_eq!(detail.live_steps[1].status, "ok");
    }

    #[test]
    fn hydrate_task_detail_settles_unmatched_running_steps_on_terminal_task() {
        let mut store = UiV2AppStore::demo(1280);
        let detail_json = json!({
            "task": {
                "taskId": "task-unclosed-tool",
                "snapshot": {
                    "taskId": "task-unclosed-tool",
                    "agentKey": "proj-x:worker",
                    "status": "failed",
                    "stage": "closed",
                    "title": "未闭合工具调用终态收口",
                    "planSteps": [
                        { "id": "s1", "title": "更新计划", "status": "in_progress" }
                    ]
                }
            },
            "journal": [
                {
                    "seq": 1,
                    "kind": "tool.call",
                    "ts": "2026-12-30T08:00:01Z",
                    "data": { "callId": "c1", "name": "plan.update", "arguments": { "steps": [] } }
                }
            ]
        });
        hydrate_task_detail(&mut store, "task-unclosed-tool", &detail_json);
        let detail = store.task_details.get("task-unclosed-tool").expect("detail");
        assert!(
            detail.live_steps.iter().all(|s| s.status != "running"),
            "terminal task must settle unmatched running live_steps: {:?}",
            detail.live_steps
        );
        assert!(
            detail.plan_steps.iter().all(|(st, _)| st != "in_progress"),
            "terminal task must not expose in_progress plan_steps: {:?}",
            detail.plan_steps
        );
    }

    #[test]
    fn project_entry_hydrates_tail_only_and_preserves_older_history_on_live_refresh() {
        let mut store = UiV2AppStore::demo(1280);
        clear_demo_seeds_for_live_mode(&mut store);
        store.live_sync_enabled = true;
        store.active_project_id = "proj-tail".to_string();
        store.active_agent_key = "proj-tail:explicit".to_string();
        store.active_session_id = "main".to_string();
        store.active_center_tab = "session".to_string();
        store.drawer.drawer_open = false;
        store.pending_http_effects.clear();

        on_project_selected(&mut store, "proj-tail", "proj-tail:explicit");
        let tags: Vec<&str> = store
            .pending_http_effects
            .iter()
            .map(|e| e.tag.as_str())
            .collect();
        assert_eq!(
            tags.first().copied(),
            Some("chat:proj-tail:explicit"),
            "chat tail must be queued first on project entry, got: {tags:?}"
        );
        let chat_url = &store.pending_http_effects[0].request.url;
        assert!(
            chat_url.contains("limit=15"),
            "initial chat request must fetch bounded tail limit=15: {chat_url}"
        );
        let state_ef = store
            .pending_http_effects
            .iter()
            .find(|e| e.tag == "agent_state:proj-tail:explicit")
            .expect("agent_state effect must be queued");
        assert!(
            state_ef.request.url.contains("completedLimit=0")
                && state_ef.request.url.contains("includeInbox=false")
                && state_ef.request.url.contains("includeTickets=false"),
            "project entry agent_state must stay slim, got: {}",
            state_ef.request.url
        );
        assert!(
            !tags.iter().any(|t| t.starts_with("debug_ctx:")),
            "debug_ctx must not be eagerly fetched when ContextLayers drawer is closed: {tags:?}"
        );
        assert!(
            !tags.iter().any(|t| t.starts_with("design:")),
            "design list must not be eagerly fetched on session tab: {tags:?}"
        );
        assert!(
            !tags.iter().any(|t| t.starts_with("swarm_board:")),
            "swarm_board must not be eagerly fetched on session tab: {tags:?}"
        );

        let mk_msgs = |from: u64, to: u64| -> Vec<Value> {
            (from..=to)
                .map(|seq| {
                    json!({
                        "seq": seq,
                        "kind": "chat.message",
                        "ts": format!("2026-12-30T10:00:{:02}Z", seq % 60),
                        "data": { "role": "assistant", "content": format!("msg-{seq}") }
                    })
                })
                .collect()
        };

        ingest_http_response(
            &mut store,
            "chat:proj-tail:explicit",
            200,
            "application/json",
            &json!({ "sessionId": "main", "messages": mk_msgs(101, 115), "hasMoreBefore": true }).to_string(),
        );
        let slot_key = ha_types::effective_session_slot_key("proj-tail:explicit", Some("main"));
        assert_eq!(store.session_turns.get(&slot_key).map(Vec::len), Some(15));
        assert_eq!(store.chat_oldest_seq.get(&slot_key), Some(&101));

        for (from, to) in [(86, 100), (71, 85), (56, 70)] {
            ingest_http_response(
                &mut store,
                "chat_older:proj-tail:explicit",
                200,
                "application/json",
                &json!({ "sessionId": "main", "messages": mk_msgs(from, to), "hasMoreBefore": true }).to_string(),
            );
        }
        let turns = store.session_turns.get(&slot_key).expect("turns");
        assert_eq!(turns.len(), 60, "on-demand older history must retain all 60 loaded turns");
        assert_eq!(turns.first().and_then(|t| t.seq), Some(56));
        assert_eq!(store.chat_oldest_seq.get(&slot_key), Some(&56));

        ingest_http_response(
            &mut store,
            "chat:proj-tail:explicit",
            200,
            "application/json",
            &json!({ "sessionId": "main", "messages": mk_msgs(102, 116), "hasMoreBefore": true }).to_string(),
        );
        let turns = store.session_turns.get(&slot_key).expect("turns after live refresh");
        assert_eq!(turns.len(), 61, "live SSE tail refresh must preserve loaded older turns");
        assert_eq!(turns.first().and_then(|t| t.seq), Some(56));
        assert_eq!(turns.last().and_then(|t| t.seq), Some(116));
        assert_eq!(store.chat_oldest_seq.get(&slot_key), Some(&56));

        on_project_selected(&mut store, "proj-tail", "proj-tail:explicit");
        let turns = store.session_turns.get(&slot_key).expect("turns after re-entry");
        assert_eq!(
            turns.len(),
            SESSION_INITIAL_TAIL_LIMIT,
            "re-entering project must trim cached turns back to bottom tail"
        );
        assert_eq!(turns.first().and_then(|t| t.seq), Some(102));
        assert_eq!(turns.last().and_then(|t| t.seq), Some(116));
        assert_eq!(store.chat_oldest_seq.get(&slot_key), Some(&102));
        assert_eq!(store.chat_has_more.get(&slot_key), Some(&true));
    }

    #[test]
    fn boot_hydration_is_slim_and_defers_non_critical_panels() {
        let mut store = UiV2AppStore::new(1360);
        enable_live_sync_and_queue_hydration(&mut store, Some("http://127.0.0.1:10086"), None, None);
        let tags: Vec<&str> = store.pending_http_effects.iter().map(|e| e.tag.as_str()).collect();
        let urls: Vec<&str> = store.pending_http_effects.iter().map(|e| e.request.url.as_str()).collect();
        for forbidden in [
            "bugs",
            "memory",
            "providers_config",
            "nodes",
            "nodes_metrics",
            "skills",
            "mcp_servers",
            "mcp_candidates",
            "plugin_list",
            "plugin_receipts",
            "upgrade_inbox",
            "cordis_graph",
            "bedrock_health",
            "bedrock_tunables",
            "safety_guard",
            "daemon_permissions",
            "qqbot_status",
        ] {
            assert!(
                !tags.contains(&forbidden),
                "boot hydration must defer `{forbidden}` until user opens it; got tags={tags:?}"
            );
        }
        assert!(urls.iter().any(|u| u.contains("/api/workspaces?summary=true")), "urls={urls:?}");
        assert!(urls.iter().any(|u| u.contains("/api/runtime/status?includeTasks=false")), "urls={urls:?}");
        assert!(urls.iter().any(|u| u.contains("limit=15&includeArchived=false")), "urls={urls:?}");
        assert!(urls.iter().any(|u| u.contains("activeLimit=60")), "urls={urls:?}");
    }

    #[test]
    fn state_snapshot_uses_since_version_and_short_circuits_unchanged() {
        let mut store = UiV2AppStore::new(1360);
        enable_live_sync_and_queue_hydration(&mut store, Some("http://127.0.0.1:10086"), None, None);
        store.pending_http_effects.clear();
        ingest_http_response(
            &mut store,
            "state_snapshot",
            200,
            "application/json",
            &json!({
                "ok": true,
                "unchanged": false,
                "tasksVersion": 42,
                "activeTasks": [{
                    "taskId": "task-inc-1",
                    "title": "Active Task",
                    "status": "running",
                    "agentKey": "global:ceo",
                    "ownerEpoch": 1
                }],
                "activeIntakes": []
            })
            .to_string(),
        );
        assert_eq!(store.sse_store.last_tasks_version(), 42);
        assert!(store.sse_store.get_task("task-inc-1").is_some());
        assert!(state_snapshot_url(&store, 60).contains("sinceVersion=42"));

        ingest_http_response(
            &mut store,
            "state_snapshot",
            200,
            "application/json",
            &json!({ "ok": true, "unchanged": true, "tasksVersion": 42 }).to_string(),
        );
        assert!(
            store.sse_store.get_task("task-inc-1").is_some(),
            "unchanged snapshot must not wipe cached tasks"
        );
    }

    #[test]
    fn agent_state_tracks_since_version_per_agent_key() {
        let mut store = UiV2AppStore::new(1360);
        enable_live_sync_and_queue_hydration(&mut store, Some("http://127.0.0.1:10086"), None, None);
        store.pending_http_effects.clear();
        // Global tasks version is already 50 from snapshot
        store.sse_store.reconcile_active_tasks(Some(50), Vec::new());

        let first_a = agent_state_slim_url(&store, "proj-a:explicit");
        assert!(
            !first_a.contains("sinceVersion="),
            "first visit to proj-a must omit sinceVersion even when global tasksVersion=50; got {first_a}"
        );
        assert!(first_a.contains("includeBoard=false"));
        assert!(first_a.contains("includeScope=false"));

        ingest_http_response(
            &mut store,
            "agent_state:proj-a:explicit",
            200,
            "application/json",
            &json!({
                "ok": true,
                "unchanged": false,
                "agentKey": "proj-a:explicit",
                "tasksVersion": 50,
                "sandboxMode": "turbo",
                "allowedPaths": ["/tmp/proj-a"]
            })
            .to_string(),
        );
        assert_eq!(store.agent_state_hydrated_version.get("proj-a:explicit"), Some(&50));
        assert_eq!(store.agent_sandbox_mode, "turbo");
        assert!(agent_state_slim_url(&store, "proj-a:explicit").contains("sinceVersion=50"));

        // Switching to a brand new project must still fetch full slim state without sinceVersion
        let first_b = agent_state_slim_url(&store, "proj-b:explicit");
        assert!(
            !first_b.contains("sinceVersion="),
            "first visit to proj-b must omit sinceVersion; got {first_b}"
        );

        // Unchanged response for proj-a preserves previously hydrated fields
        ingest_http_response(
            &mut store,
            "agent_state:proj-a:explicit",
            200,
            "application/json",
            &json!({
                "ok": true,
                "unchanged": true,
                "agentKey": "proj-a:explicit",
                "tasksVersion": 50
            })
            .to_string(),
        );
        assert_eq!(store.agent_sandbox_mode, "turbo");
        assert_eq!(store.allowed_paths, vec!["/tmp/proj-a".to_string()]);
    }

    #[test]
    fn chat_history_incremental_appends_delta_and_replaces_optimistic_bubble() {
        let mut store = UiV2AppStore::new(1360);
        enable_live_sync_and_queue_hydration(&mut store, Some("http://127.0.0.1:10086"), None, None);
        store.active_agent_key = "global:ceo".to_string();
        store.active_session_id = "main".to_string();
        store.pending_http_effects.clear();

        let slot_key = ha_types::effective_session_slot_key("global:ceo", Some("main"));
        ingest_http_response(
            &mut store,
            "chat:global:ceo",
            200,
            "application/json",
            &json!({
                "sessionId": "main",
                "incremental": false,
                "latestSeq": 20,
                "hasMoreBefore": true,
                "messages": [
                    { "seq": 19, "ts": "2026-12-31T10:00:00Z", "data": { "role": "user", "content": "hi" } },
                    { "seq": 20, "ts": "2026-12-31T10:00:05Z", "data": { "role": "assistant", "content": "hello" } }
                ],
                "tasks": []
            })
            .to_string(),
        );
        assert_eq!(store.chat_latest_seq.get(&slot_key), Some(&20));
        assert_eq!(store.chat_oldest_seq.get(&slot_key), Some(&19));
        assert_eq!(store.chat_has_more.get(&slot_key), Some(&true));

        let next_url = chat_history_incremental_url(&store, "global:ceo", Some("main"), 15);
        assert!(next_url.contains("sinceSeq=20"), "got {next_url}");
        assert!(next_url.contains("includeTasks=false"), "got {next_url}");

        // Inject an optimistic bubble as submit_prompt does
        store.session_turns.get_mut(&slot_key).unwrap().push(ConversationTurnEntry {
            turn_id: "turn-user-99".to_string(),
            seq: None,
            user_prompt: "follow up".to_string(),
            timestamp_label: "刚刚".to_string(),
            tool_traces: Vec::new(),
            assistant_markdown: String::new(),
            deliverables: Vec::new(),
            pending_ask: None,
            conclusion_outcome: None,
            conclusion_title: String::new(),
            conclusion_summary: String::new(),
        });

        ingest_http_response(
            &mut store,
            "chat:global:ceo",
            200,
            "application/json",
            &json!({
                "sessionId": "main",
                "incremental": true,
                "latestSeq": 22,
                "hasMoreBefore": false,
                "messages": [
                    { "seq": 21, "ts": "2026-12-31T10:01:00Z", "data": { "role": "user", "content": "follow up" } },
                    { "seq": 22, "ts": "2026-12-31T10:01:05Z", "data": { "role": "assistant", "content": "done" } }
                ],
                "tasks": []
            })
            .to_string(),
        );
        let turns = store.session_turns.get(&slot_key).unwrap();
        assert_eq!(turns.len(), 4, "optimistic turn-user-99 must be replaced, not duplicated: {turns:?}");
        assert!(!turns.iter().any(|t| t.turn_id.starts_with("turn-user-")));
        assert_eq!(store.chat_latest_seq.get(&slot_key), Some(&22));
        assert_eq!(store.chat_oldest_seq.get(&slot_key), Some(&19));
        assert_eq!(store.chat_has_more.get(&slot_key), Some(&true));
    }

    #[test]
    fn live_task_journal_uses_incremental_seq_and_merges_steps() {
        let mut store = UiV2AppStore::new(1360);
        enable_live_sync_and_queue_hydration(&mut store, Some("http://127.0.0.1:10086"), None, None);
        store.pending_http_effects.clear();

        let initial_url = live_task_journal_url(&store, "task-j1");
        assert!(initial_url.contains("journalLimit=40"));
        assert!(initial_url.contains("includeTrace=false"));
        assert!(initial_url.contains("taskCompact=true"));
        assert!(!initial_url.contains("journalSinceSeq="));

        ingest_http_response(
            &mut store,
            "live_journal:task-j1",
            200,
            "application/json",
            &json!({
                "task": { "taskId": "task-j1", "title": "J1", "status": "running", "ownerEpoch": 1 },
                "journalIncremental": false,
                "journalLatestSeq": 5,
                "journal": [
                    { "seq": 5, "ts": "2026-12-31T10:00:00Z", "kind": "tool.call", "data": { "callId": "c1", "name": "read_file", "arguments": { "path": "a.rs" } } }
                ],
                "trace": []
            })
            .to_string(),
        );
        assert_eq!(store.task_journal_latest_seq.get("task-j1"), Some(&5));
        assert!(live_task_journal_url(&store, "task-j1").contains("journalSinceSeq=5"));
        assert_eq!(store.task_details["task-j1"].live_steps.len(), 1);

        ingest_http_response(
            &mut store,
            "live_journal:task-j1",
            200,
            "application/json",
            &json!({
                "task": { "taskId": "task-j1", "title": "J1", "status": "running", "ownerEpoch": 1 },
                "journalIncremental": true,
                "journalLatestSeq": 6,
                "journal": [
                    { "seq": 6, "ts": "2026-12-31T10:00:02Z", "kind": "tool.result", "data": { "callId": "c1", "name": "read_file", "ok": true, "output": "ok" } }
                ],
                "trace": []
            })
            .to_string(),
        );
        assert_eq!(store.task_journal_latest_seq.get("task-j1"), Some(&6));
        assert_eq!(store.task_details["task-j1"].live_steps.len(), 1);
        assert_eq!(store.task_details["task-j1"].live_steps[0].status, "ok");
    }

    #[test]
    fn lazy_triggers_fetch_panels_providers_archived_sessions_and_skills_on_demand() {
        use crate::store::UiV2Action;
        let mut store = UiV2AppStore::new(1360);
        enable_live_sync_and_queue_hydration(&mut store, Some("http://127.0.0.1:10086"), None, None);
        store.projects.push(WorkspaceProjectEntry {
            id: "proj-lz".to_string(),
            name: "Lazy".to_string(),
            raw_name: "Lazy".to_string(),
            workspace_id: "ws-lz".to_string(),
            workspace_group: "ws".to_string(),
            host_id: "local".to_string(),
            cwd: "/tmp/lazy".to_string(),
            pinned: false,
            paused: false,
            high_concurrency: false,
            max_concurrency: 2,
            berserk_mode: false,
            auto_dispatch_bugs_enabled: false,
            auto_dispatch_idle_threshold: 10,
            auto_dispatch_cooldown_secs: 60,
            running_count: 0,
            alert_count: 0,
            explicit_agent_key: "proj-lz:explicit".to_string(),
            is_self_source: false,
            agents: Vec::new(),
        });

        for (panel, expected_tag) in [
            ("bugs", "bugs"),
            ("memory", "memory"),
            ("nodes", "nodes"),
            ("providers", "providers_config"),
        ] {
            store.pending_http_effects.clear();
            on_panel_opened(&mut store, panel);
            assert!(
                store.pending_http_effects.iter().any(|e| e.tag == expected_tag),
                "opening panel `{panel}` must lazily fetch `{expected_tag}`"
            );
        }

        store.pending_http_effects.clear();
        store.provider_pool.clear();
        let _ = store.apply_action(UiV2Action::Route {
            action_key: "nav.drawer.model_picker".to_string(),
        });
        assert!(store.pending_http_effects.iter().any(|e| e.tag == "providers_config"));

        store.pending_http_effects.clear();
        let _ = store.apply_action(UiV2Action::ToggleProjectHistoryExpand {
            project_id: "proj-lz".to_string(),
        });
        assert!(store
            .pending_http_effects
            .iter()
            .any(|e| e.request.url.contains("includeArchived=true")));

        store.pending_http_effects.clear();
        store.slash_skills.clear();
        let _ = store.apply_action(UiV2Action::ComposerInput { text: "/".to_string() });
        assert!(store.pending_http_effects.iter().any(|e| e.tag == "skills"));
    }

    #[test]
    fn on_prompt_submitted_uses_auto_when_unbound_and_steer_only_when_bound() {
        let mut store = UiV2AppStore::demo(1360);
        enable_live_sync_and_queue_hydration(&mut store, None, Some("tok_mode"), None);

        store.pending_http_effects.clear();
        on_prompt_submitted(&mut store, "unbound default", None, &[], "steer", None);
        let body = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(body.contains("\"mode\":\"auto\""), "{body}");

        store.pending_http_effects.clear();
        on_prompt_submitted(&mut store, "unbound queue", None, &[], "queue", None);
        let body = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(body.contains("\"mode\":\"queue\""), "{body}");

        let target = TargetTaskRef {
            mode: "reply".to_string(),
            task_id: "task-bound-1".to_string(),
            title: "Bound".to_string(),
        };
        store.pending_http_effects.clear();
        on_prompt_submitted(&mut store, "bound steer", Some(&target), &[], "steer", None);
        let body = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(body.contains("\"taskId\":\"task-bound-1\""), "{body}");
        assert!(body.contains("\"mode\":\"steer\""), "{body}");

        store.pending_http_effects.clear();
        on_prompt_submitted(&mut store, "bound queue", Some(&target), &[], "queue", None);
        let body = store.pending_http_effects[0]
            .request
            .body_json
            .as_deref()
            .unwrap();
        assert!(body.contains("\"mode\":\"queue\""), "{body}");
    }
