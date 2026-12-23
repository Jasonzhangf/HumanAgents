use ha_config::{
    lookup_role_turn_budget, RoleBudgetEnforcement, DEFAULT_CHECKPOINT_INTERVAL_STEPS,
    DEFAULT_CONTEXT_WINDOW_TOKENS, DEFAULT_MAX_OUTPUT_TOKENS, ROLE_TURN_BUDGET_POLICY_TABLE,
};
use ha_operators::context_op::budget::{Action, Budget, Stage};
use ha_operators::tool_ops::vdag_op::{plan_vdag_topological_waves, VdagNodeSpec};
use ha_types::{ModelEndpointConfig, ProviderProtocol};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn runtime_enforces_only_standard_context_and_max_token_limits_without_artificial_request_caps() {
    // 1. Role turn budgets must never impose artificial tool/request count caps or hard truncation.
    for row in ROLE_TURN_BUDGET_POLICY_TABLE {
        assert_eq!(
            row.max_tool_calls,
            usize::MAX,
            "role `{}` must not impose artificial max_tool_calls request cap",
            row.role
        );
        assert_eq!(
            row.soft_warn_at,
            usize::MAX,
            "role `{}` must not emit artificial soft_warn_at request budget warnings",
            row.role
        );
        assert_eq!(
            row.enforcement,
            RoleBudgetEnforcement::Soft,
            "role `{}` must not hard-truncate requests via RoleBudgetEnforcement::Hard",
            row.role
        );
    }
    assert_eq!(
        lookup_role_turn_budget("reviewer", Some("reviewer"), None).max_tool_calls,
        usize::MAX
    );
    assert_eq!(
        lookup_role_turn_budget("explicit", None, Some("qa")).max_tool_calls,
        usize::MAX
    );
    assert_eq!(
        lookup_role_turn_budget("explicit", None, Some("micro_edit")).max_tool_calls,
        usize::MAX
    );

    // 2. Step-interval checkpoint rotation must be disabled (0) by default so only context window tokens govern compaction.
    assert_eq!(
        DEFAULT_CHECKPOINT_INTERVAL_STEPS, 0,
        "DEFAULT_CHECKPOINT_INTERVAL_STEPS must be 0 so checkpoint rotation depends solely on context window token usage"
    );

    // 3. Single-turn vdag.exec must not reject >16-node graphs with an artificial node cap.
    let large_graph: Vec<VdagNodeSpec> = (0..24)
        .map(|i| VdagNodeSpec {
            id: format!("n{i}"),
            tool: "fs.op".to_string(),
            args: json!({"action": "read", "path": format!("f{i}.rs")}),
            depends_on: if i == 0 {
                Vec::new()
            } else {
                vec![format!("n{}", i - 1)]
            },
            when: None,
            continue_on_error: false,
        })
        .collect();
    let waves = plan_vdag_topological_waves(&large_graph)
        .expect("vdag.exec must admit >16 nodes without artificial node ceiling");
    assert_eq!(waves.len(), 24);

    // 4. Standard context window limit and max_tokens limit remain strictly active.
    assert_eq!(DEFAULT_CONTEXT_WINDOW_TOKENS, 262_144);
    assert_eq!(DEFAULT_MAX_OUTPUT_TOKENS, 32_768);
    let ep = ModelEndpointConfig {
        protocol: ProviderProtocol::Responses,
        base_url: String::new(),
        api_key: None,
        model: "gpt-test".to_string(),
        extra_headers: BTreeMap::new(),
        reasoning_effort: None,
        timeout_ms: None,
        first_response_timeout_ms: 90_000,
        max_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
    };
    let budget = Budget::new(DEFAULT_CONTEXT_WINDOW_TOKENS, &ep, &[]);
    assert!(budget.trigger > 0 && budget.limit >= budget.trigger);
    assert_eq!(budget.decide(Stage::Live, 1_024), Action::Send);
    assert!(budget.require_final(budget.trigger + 1).is_err());
}
