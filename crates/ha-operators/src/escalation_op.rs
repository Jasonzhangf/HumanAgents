use ha_types::{
    default_explicit_agent_for_project, is_global_project, sibling_agent_key, ApprovalKind,
    ConsoleAgentRole, DEFAULT_CEO_AGENT_KEY,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalNoticeTemplateRow {
    pub requires_human: bool,
    pub kind: ApprovalKind,
    pub prefix: &'static str,
    pub action_verb: &'static str,
}

// @table:protocols object=ApprovalNoticeTemplate module=escalation
pub const APPROVAL_NOTICE_TEMPLATE_TABLE: &[ApprovalNoticeTemplateRow] = &[
    ApprovalNoticeTemplateRow {
        requires_human: false,
        kind: ApprovalKind::Permission,
        prefix: "[Agent 内部权限申请 · 非人工]",
        action_verb: "请求授权",
    },
    ApprovalNoticeTemplateRow {
        requires_human: false,
        kind: ApprovalKind::Feedback,
        prefix: "[Agent 内部裁决 · 非人工]",
        action_verb: "请求确认",
    },
    ApprovalNoticeTemplateRow {
        requires_human: true,
        kind: ApprovalKind::Permission,
        prefix: "[需人类审批]",
        action_verb: "权限受阻待审批",
    },
    ApprovalNoticeTemplateRow {
        requires_human: true,
        kind: ApprovalKind::Feedback,
        prefix: "[需人类确认]",
        action_verb: "等待确认",
    },
];

pub fn format_approval_notice(
    requires_human: bool,
    kind: &ApprovalKind,
    requester_label: &str,
    approver_label: &str,
    task_title: &str,
    task_id: &str,
    reason: &str,
    opts_suffix: &str,
) -> String {
    let row = APPROVAL_NOTICE_TEMPLATE_TABLE
        .iter()
        .find(|r| r.requires_human == requires_human && &r.kind == kind)
        .expect("APPROVAL_NOTICE_TEMPLATE_TABLE must cover all (requires_human, ApprovalKind) pairs");
    format!(
        "{} {requester_label} → {approver_label}：任务「{task_title}」({task_id}) {}：{reason}{opts_suffix}",
        row.prefix, row.action_verb
    )
}

/// Extracts the root `tkt-...` identifier from arbitrary text (stripping any `.1`/`.2` sub-ticket suffix).
pub fn extract_ticket_id_from_text(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if &bytes[i..i + 4] == b"tkt-" {
            let mut end = i + 4;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_' | b'.'))
            {
                end += 1;
            }
            if end > i + 4 {
                let raw = &text[i..end];
                let root = raw.split('.').next().unwrap_or(raw);
                if root.len() > 4 {
                    return Some(root.to_string());
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    None
}

/// Strips a leading `Ticket [...] ` prefix for clean UI display titles.
pub fn clean_ticket_display_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Ticket [") {
        if let Some(idx) = rest.find(']') {
            let after = rest[idx + 1..].trim();
            if !after.is_empty() {
                return after.to_string();
            }
        }
    }
    trimmed.to_string()
}

/// Pure Explicit-First escalation chain builder:
/// - Non-explicit requesters (`:implicit` / `:memory`) always route FIRST to their Explicit Manager / CEO
///   with `requires_human = false`.
/// - Explicit / CEO requesters route directly to `human` (`requires_human = true`).
pub fn build_escalation_chain_for_origin(
    requested_by: &str,
    project_id: Option<&str>,
    origin: &str,
    _kind: &ApprovalKind,
) -> (Vec<String>, String, bool) {
    let mut chain: Vec<String> = Vec::new();
    let mut push_uniq = |s: String| {
        if !s.is_empty() && !chain.contains(&s) {
            chain.push(s);
        }
    };

    push_uniq(requested_by.to_string());
    if ConsoleAgentRole::from_agent_key(requested_by) == ConsoleAgentRole::Implicit {
        push_uniq(sibling_agent_key(requested_by, ConsoleAgentRole::Explicit));
    } else if let Some(proj) = project_id {
        if !is_global_project(proj) {
            push_uniq(default_explicit_agent_for_project(proj));
        }
    }
    push_uniq(origin.to_string());
    if origin != DEFAULT_CEO_AGENT_KEY {
        push_uniq(DEFAULT_CEO_AGENT_KEY.to_string());
    }
    push_uniq("human".to_string());

    let requester_role = ConsoleAgentRole::from_agent_key(requested_by);
    let (route_target, requires_human) = crate::fsm::resolve_escalation_route(
        requester_role,
        if matches!(requester_role, ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo) {
            crate::fsm::ApprovalTrigger::AskUser
        } else {
            crate::fsm::ApprovalTrigger::AskAgent
        },
    );
    let current_approver = match route_target {
        crate::fsm::ApprovalRouteTarget::Human => "human".to_string(),
        crate::fsm::ApprovalRouteTarget::GlobalCeo => DEFAULT_CEO_AGENT_KEY.to_string(),
        _ => {
            // Project-local Implicit/Memory/Patrol requesters route first to their OWN project's
            // Explicit Manager (never to a foreign project's origin initiator that lacks authority
            // over this workspace). Only global-scoped requesters fall back to origin / CEO.
            let requester_proj = project_id
                .filter(|p| !p.trim().is_empty() && !is_global_project(p))
                .or_else(|| {
                    let p = ha_types::project_id_from_agent_key(requested_by);
                    (!p.is_empty() && !is_global_project(p)).then_some(p)
                });
            if let Some(proj) = requester_proj {
                default_explicit_agent_for_project(proj)
            } else if ConsoleAgentRole::from_agent_key(origin) == ConsoleAgentRole::Explicit
                || origin == DEFAULT_CEO_AGENT_KEY
            {
                origin.to_string()
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        }
    };
    (chain, current_approver, requires_human)
}

/// Strictly passive pass-through normalizer for caller-supplied approval/feedback options.
/// Trims whitespace and deduplicates non-empty entries verbatim — NEVER fabricates default
/// clickable options or appends synthetic "其他" slots when the caller omitted them.
pub fn normalize_approval_options(_kind: &ApprovalKind, options: &[String]) -> Vec<String> {
    let mut opts: Vec<String> = Vec::new();
    for raw in options {
        let s = raw.trim();
        if !s.is_empty() && !opts.iter().any(|x| x == s) {
            opts.push(s.to_string());
        }
    }
    opts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_root_ticket_id_and_cleans_title() {
        assert_eq!(
            extract_ticket_id_from_text("Ticket [tkt-proj-a-0003.2] fix bug").as_deref(),
            Some("tkt-proj-a-0003")
        );
        assert_eq!(
            clean_ticket_display_title("Ticket [tkt-proj-a-0003] Fix bug"),
            "Fix bug"
        );
    }

    #[test]
    fn implicit_requester_routes_to_explicit_without_human_escalation() {
        let (chain, approver, req_human) = build_escalation_chain_for_origin(
            "proj-a:implicit",
            Some("proj-a"),
            "proj-a:explicit",
            &ApprovalKind::Permission,
        );
        assert_eq!(approver, "proj-a:explicit");
        assert!(!req_human);
        assert!(chain.contains(&"proj-a:explicit".to_string()));
        assert_eq!(chain.last().map(String::as_str), Some("human"));
    }

    #[test]
    fn explicit_and_ceo_requesters_route_directly_to_human_even_when_origin_is_ceo() {
        for (req_by, origin, kind) in [
            ("proj-a:explicit", DEFAULT_CEO_AGENT_KEY, ApprovalKind::Permission),
            ("proj-a:explicit", DEFAULT_CEO_AGENT_KEY, ApprovalKind::Feedback),
            ("proj-a:explicit", "proj-a:explicit", ApprovalKind::Permission),
            (DEFAULT_CEO_AGENT_KEY, DEFAULT_CEO_AGENT_KEY, ApprovalKind::Permission),
        ] {
            let (_chain, approver, req_human) =
                build_escalation_chain_for_origin(req_by, Some("proj-a"), origin, &kind);
            assert_eq!(approver, "human", "req_by={req_by} origin={origin} kind={kind:?}");
            assert!(req_human, "req_by={req_by} origin={origin} kind={kind:?}");
        }
    }

    #[test]
    fn feedback_options_are_strictly_passthrough_without_fabricated_defaults() {
        assert!(normalize_approval_options(&ApprovalKind::Feedback, &[]).is_empty());
        let opts = normalize_approval_options(
            &ApprovalKind::Feedback,
            &[
                " 方案 A ".to_string(),
                "".to_string(),
                "方案 A".to_string(),
                "方案 B".to_string(),
            ],
        );
        assert_eq!(opts, vec!["方案 A".to_string(), "方案 B".to_string()]);
    }
}
