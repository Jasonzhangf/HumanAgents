//! Owns web-search planning, result extraction, and learned execution-route selection.
//! Re-exports query, extract, and routing helpers through this module.
//! Provides plans, browser scripts, and route-memory I/O; runtime callers execute searches.
mod extract;
mod query;
mod routing;

pub use extract::*;
pub use query::*;
pub use routing::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn ego_script_guarantees_finally_cleanup_and_html_extractor_works_zero_dep() {
        let script =
            build_ego_search_script("ha-search-test", "https://example.com", None, 10_000, true);
        assert!(
            script.contains("try {"),
            "script must wrap lifecycle in try"
        );
        assert!(
            script.contains("finally {"),
            "script must reclaim TaskSpace in finally"
        );
        assert!(script.contains("task.finish({ keep: [] })"));

        let sample_html = r#"
        <html>
          <head>
            <title>Rust &amp; Tokio Guide</title>
            <style>.hidden { display: none; }</style>
            <script>console.log("secret noise");</script>
          </head>
          <body>
            <!-- ignored comment -->
            <main>
              <h1>Async Rust</h1>
              <p>Tokio is an event-driven runtime for writing reliable async applications.</p>
              <a href="https://tokio.rs/tokio/tutorial">Tokio Official Tutorial</a>
              <a href="https://docs.rs/tokio">Tokio API Docs</a>
            </main>
          </body>
        </html>
        "#;
        let extracted = extract_readable_from_html(sample_html);
        assert_eq!(extracted.title, "Rust & Tokio Guide");
        assert!(extracted.text.contains("Tokio is an event-driven runtime"));
        assert!(!extracted.text.contains("secret noise"));
        assert!(!extracted.text.contains("display: none"));
        assert_eq!(extracted.links.len(), 2);
        assert_eq!(extracted.links[0].url, "https://tokio.rs/tokio/tutorial");
    }

    #[test]
    fn infers_intent_and_builds_openminis_fallback_chains() {
        assert_eq!(
            infer_search_intent("2026 Rust vs Go 性能对比分析"),
            SearchIntent::ZhDeep
        );
        assert_eq!(
            infer_search_intent("React 19 official docs"),
            SearchIntent::Web
        );
        assert_eq!(
            infer_search_intent("LLM benchmark comparison"),
            SearchIntent::Deep
        );

        let plan = build_search_plan("Rust async runtime", SearchIntent::Deep, None);
        let engines: Vec<SearchEngineId> = plan.iter().map(|s| s.engine).collect();
        assert_eq!(
            engines,
            vec![
                SearchEngineId::Perplexity,
                SearchEngineId::Metaso,
                SearchEngineId::Bing,
                SearchEngineId::Google,
                SearchEngineId::Brave,
            ]
        );
        assert!(plan[0].url.contains("Rust%20async%20runtime"));
    }

    #[test]
    fn detects_block_signs_and_enforces_two_of_four_success_criteria() {
        let blocked = evaluate_search_success(
            SearchEngineId::Google,
            "https://www.google.com/sorry/index",
            "Sorry...",
            "Our systems have detected unusual traffic from your computer network.",
            0,
        );
        assert!(!blocked.passed);
        assert!(blocked.blocked_reason.is_some());

        let empty = evaluate_search_success(
            SearchEngineId::Bing,
            "https://www.bing.com/",
            "Bing",
            "Sign in",
            0,
        );
        assert!(!empty.passed);

        let good_text =
            "Rust Tokio is an asynchronous runtime for the Rust programming language. ".repeat(4);
        let ok = evaluate_search_success(
            SearchEngineId::Google,
            "https://www.google.com/search?q=rust+tokio",
            "rust tokio - Google Search",
            &good_text,
            5,
        );
        assert!(ok.passed);
        assert!(ok.score >= 3);
    }

    #[test]
    fn learns_site_and_overseas_vps_memory_and_routes_directly_next_time() {
        let dir = std::env::temp_dir().join(format!("ha-search-mem-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let nodes = vec![
            OnlineRemoteNode {
                device_id: "coder2".into(),
                device_name: "coder2".into(),
                has_browser_bridge: false,
            },
            OnlineRemoteNode {
                device_id: "hk-vps".into(),
                device_name: "hk-vps".into(),
                has_browser_bridge: true,
            },
        ];

        // Initially no memory -> Local is tried first, hk-vps ranked above coder2
        let mut mem = load_search_route_memory(&dir);
        let initial_routes = plan_execution_routes("google.com", &mem, &nodes, None);
        assert_eq!(initial_routes[0], ExecutionRoute::Local);
        assert!(matches!(
            &initial_routes[1],
            ExecutionRoute::Remote { device_id, .. } if device_id == "hk-vps"
        ));

        // Local fails with timeout, then hk-vps succeeds -> persist memory
        record_local_network_failure(&mut mem, "google.com", "ERR_CONNECTION_TIMED_OUT", 1_000);
        record_remote_success(
            &mut mem,
            "google.com",
            "hk-vps",
            "hk-vps",
            "remote_browser",
            true,
            1_500,
        );
        save_search_route_memory(&dir, &mem).unwrap();

        // Reload from disk and verify both site memory and overseas VPS capability memory
        let reloaded = load_search_route_memory(&dir);
        let site = reloaded
            .sites
            .get("google.com")
            .expect("google.com recorded");
        assert!(site.requires_remote);
        assert_eq!(site.preferred_device.as_deref(), Some("hk-vps"));
        let vps = reloaded.vps_nodes.get("hk-vps").expect("hk-vps recorded");
        assert!(vps.overseas_capable);
        assert!(vps.verified_domains.contains(&"google.com".to_string()));

        // Next lookup for google.com routes directly to hk-vps FIRST
        let next_routes = plan_execution_routes("google.com", &reloaded, &nodes, None);
        assert!(matches!(
            &next_routes[0],
            ExecutionRoute::Remote { device_id, reason, .. }
            if device_id == "hk-vps" && reason == "memory_preferred_site_vps"
        ));
        assert_eq!(next_routes.last(), Some(&ExecutionRoute::Local));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_fallback_chain_remote_budget_and_content_length_tables_work() {
        assert_eq!(
            plan_local_fallback_chain(LocalFallbackMode::Search, true, true),
            vec![
                LocalFallbackKind::EgoBrowser,
                LocalFallbackKind::SystemChrome,
                LocalFallbackKind::HttpReader,
                LocalFallbackKind::DirectHttp,
            ]
        );
        assert_eq!(
            plan_local_fallback_chain(LocalFallbackMode::Search, false, false),
            vec![LocalFallbackKind::HttpReader, LocalFallbackKind::DirectHttp]
        );
        assert_eq!(
            plan_local_fallback_chain(LocalFallbackMode::FetchTier2, true, false),
            vec![LocalFallbackKind::EgoBrowser, LocalFallbackKind::DirectHttp]
        );

        assert_eq!(
            decide_remote_route_attempt(0),
            RemoteAttemptDecision::Attempt
        );
        assert_eq!(
            decide_remote_route_attempt(1),
            RemoteAttemptDecision::Attempt
        );
        assert_eq!(
            decide_remote_route_attempt(2),
            RemoteAttemptDecision::SkipBudgetExhausted
        );

        assert_eq!(
            validate_web_content_length(WebContentKind::HttpReader, &"a".repeat(79)),
            WebContentLengthVerdict::TooShort
        );
        assert_eq!(
            validate_web_content_length(WebContentKind::HttpReader, &"a".repeat(80)),
            WebContentLengthVerdict::Accept
        );
        assert_eq!(
            validate_web_content_length(WebContentKind::ExtractedPage, &"a".repeat(39)),
            WebContentLengthVerdict::TooShort
        );
        assert_eq!(
            validate_web_content_length(WebContentKind::ExtractedPage, &"a".repeat(40)),
            WebContentLengthVerdict::Accept
        );
    }
}
