// @chip:circuit-pure
//! Shared pure operators for CLI-backed execution backends (`agy`, `pi`).
//! All discrete rule tables are evaluated via `appsdk_table_engine` (`appsdk_table_engine`).

use crate::retry_op::RetryError;
use ha_types::ConsoleAgentRole;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliSessionScopeRule {
    pub is_design_agent: Option<bool>,
    pub has_parent_task: Option<bool>,
    pub has_subagent_role: Option<bool>,
    pub is_user_facing_role: Option<bool>,
    pub use_agent_scope: bool,
}

// @table:decisions object=CliSessionScopeRule module=cli_backend_op
pub const CLI_SESSION_SCOPE_TABLE: &[CliSessionScopeRule] = &[
    CliSessionScopeRule {
        is_design_agent: Some(true),
        has_parent_task: None,
        has_subagent_role: None,
        is_user_facing_role: None,
        use_agent_scope: true,
    },
    CliSessionScopeRule {
        is_design_agent: Some(false),
        has_parent_task: Some(false),
        has_subagent_role: Some(false),
        is_user_facing_role: Some(true),
        use_agent_scope: true,
    },
    CliSessionScopeRule {
        is_design_agent: None,
        has_parent_task: None,
        has_subagent_role: None,
        is_user_facing_role: None,
        use_agent_scope: false,
    },
];

pub fn should_use_agent_cli_session_scope(
    is_design_agent: bool,
    has_parent_task: bool,
    has_subagent_role: bool,
    role: ConsoleAgentRole,
) -> bool {
    let is_user_facing = crate::stats_op::is_user_facing_role(role);
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(
        &(CLI_SESSION_SCOPE_TABLE).iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            {
                m(r.is_design_agent, is_design_agent)
                    && m(r.has_parent_task, has_parent_task)
                    && m(r.has_subagent_role, has_subagent_role)
                    && m(r.is_user_facing_role, is_user_facing)
            }
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .expect("CLI session scope includes a catch-all row")
    .use_agent_scope
}

pub fn parse_cli_endpoint_marker(scheme: &str, url: &str) -> Option<(String, Option<String>)> {
    let prefix = format!("{scheme}://");
    let rest = url.trim().strip_prefix(&prefix)?;
    let (mode_raw, qs) = rest.split_once('?').unwrap_or((rest, ""));
    let prompt_mode = mode_raw
        .eq_ignore_ascii_case("native")
        .then(|| "native".to_string())
        .unwrap_or_else(|| "humanagent".to_string());
    let effort = qs.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == "effort" && !v.trim().is_empty()).then(|| v.trim().to_string())
    });
    Some((prompt_mode, effort))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliErrorMarkerRow {
    pub pattern: &'static str,
    pub case_insensitive_ascii: bool,
}

// @table:decisions object=CliErrorMarker module=cli_backend_op
pub const SHARED_CLI_NON_RETRYABLE_ERROR_MARKER_TABLE: &[CliErrorMarkerRow] = &[
    CliErrorMarkerRow {
        pattern: "invalid_api_key",
        case_insensitive_ascii: true,
    },
    CliErrorMarkerRow {
        pattern: "unauthorized",
        case_insensitive_ascii: true,
    },
    CliErrorMarkerRow {
        pattern: "authentication failed",
        case_insensitive_ascii: true,
    },
    CliErrorMarkerRow {
        pattern: "status 401",
        case_insensitive_ascii: true,
    },
    CliErrorMarkerRow {
        pattern: "status 403",
        case_insensitive_ascii: true,
    },
];

pub fn classify_cli_error_message(
    msg: &str,
    aborted: bool,
    backend_markers: &[CliErrorMarkerRow],
    non_retryable_code: &str,
    transient_code: &str,
) -> RetryError {
    const DISPOSITION_TABLE: &[(bool, bool, bool, bool)] = &[
        (true, true, false, false),
        (true, false, false, false),
        (false, true, true, false),
        (false, false, false, true),
    ];
    let lower = msg.to_ascii_lowercase();
    let matches_row = |row: &CliErrorMarkerRow| {
        row.case_insensitive_ascii
            .then(|| lower.contains(row.pattern))
            .unwrap_or_else(|| msg.contains(row.pattern))
    };
    let has_marker = appsdk_table_engine::decide(
        &(backend_markers).iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| (matches_row)(__r),
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .is_some()
        || appsdk_table_engine::decide(
            &(SHARED_CLI_NON_RETRYABLE_ERROR_MARKER_TABLE)
                .iter()
                .collect::<Vec<_>>(),
            appsdk_table_engine::Mode::Ordered,
            |__r| (matches_row)(__r),
            |__r| Ok(*__r),
        )
        .ok()
        .and_then(|__v| __v.into_iter().next())
        .is_some();
    let &(_, _, use_non_retryable, retryable) =
        appsdk_table_engine::find_rule(DISPOSITION_TABLE, |r| r.0 == aborted && r.1 == has_marker)
            .expect("unique table rule")
            .expect("one CLI error disposition per abort and marker state");
    let code = aborted
        .then_some("task.aborted")
        .or_else(|| use_non_retryable.then_some(non_retryable_code))
        .unwrap_or(transient_code);
    RetryError {
        code: code.into(),
        message: msg.into(),
        retryable,
    }
}
