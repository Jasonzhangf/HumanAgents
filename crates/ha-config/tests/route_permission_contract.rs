use ha_config::{
    authorize_route_permission, authorize_route_permission_in, route_permission_target_matches,
    RoutePermissionRow, ROUTE_PERMISSION_DENIED,
};

#[test]
fn permission_matrix_allows_known_channels_and_prefix_targets() {
    for (actor, channel, target) in [
        ("human", "http_api", "task.stop"),
        ("human", "http_query", "task.detail"),
        ("any", "kernel_tool", "swarm.spawn"),
        ("http_client", "http_gateway", "/api/health"),
        ("external_acp", "acp_jsonrpc", "session/prompt"),
        ("cluster_peer", "zterm_envelope", "ZTERM_HTTP_REQ_TOPIC"),
    ] {
        let row = authorize_route_permission(actor, channel, target)
            .unwrap_or_else(|err| panic!("expected allow for {actor}/{channel}/{target}, got {err}"));
        assert_eq!(row.actor, actor);
        assert_eq!(row.channel, channel);
        assert_eq!(row.effect, "allow");
    }
    assert!(route_permission_target_matches("task.*", "task.stop"));
    assert!(!route_permission_target_matches("task.*", "taskx.stop"));
}

#[test]
fn permission_matrix_denies_unknown_and_cross_channel_targets() {
    for (actor, channel, target) in [
        ("human", "http_api", "unknown_resource.op"),
        ("human", "http_api", "taskx.stop"),
        ("cluster_peer", "http_api", "task.stop"),
        ("human", "acp_jsonrpc", "session/prompt"),
        ("http_client", "http_gateway", "/api/not-a-route"),
    ] {
        assert_eq!(
            authorize_route_permission(actor, channel, target),
            Err(ROUTE_PERMISSION_DENIED),
            "expected deny for {actor}/{channel}/{target}"
        );
    }
}

#[test]
fn explicit_deny_effect_and_ambiguous_rules_are_not_silently_allowed() {
    let rows = [
        RoutePermissionRow {
            actor: "human",
            channel: "http_api",
            target: "task.*",
            effect: "deny",
            guard: "explicit_deny",
        },
        RoutePermissionRow {
            actor: "human",
            channel: "http_api",
            target: "bug.*",
            effect: "allow",
            guard: "g1",
        },
        RoutePermissionRow {
            actor: "human",
            channel: "http_api",
            target: "bug.*",
            effect: "allow",
            guard: "g2",
        },
    ];
    assert_eq!(
        authorize_route_permission_in(&rows, "human", "http_api", "task.stop"),
        Err(ROUTE_PERMISSION_DENIED)
    );
    assert_eq!(
        authorize_route_permission_in(&rows, "human", "http_api", "bug.create"),
        Err("TABLE_RULE_AMBIGUOUS")
    );
}