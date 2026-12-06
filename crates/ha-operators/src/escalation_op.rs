use ha_types::{
    default_explicit_agent_for_project, is_global_project, sibling_agent_key, ApprovalKind,
    ConsoleAgentRole, DEFAULT_CEO_AGENT_KEY,
};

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
    kind: &ApprovalKind,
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
    let is_explicit_or_ceo = matches!(
        requester_role,
        ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
    );
    let (current_approver, requires_human) = if is_explicit_or_ceo {
        match kind {
            ApprovalKind::Permission => {
                if origin == DEFAULT_CEO_AGENT_KEY {
                    (DEFAULT_CEO_AGENT_KEY.to_string(), true)
                } else {
                    (origin.to_string(), true)
                }
            }
            ApprovalKind::Feedback => (origin.to_string(), true),
        }
    } else {
        // Project-local Implicit/Memory requesters MUST route first to their OWN project's
        // Explicit Manager (never to a foreign project's origin initiator that lacks authority
        // over this workspace). Only global-scoped requesters fall back to origin / CEO.
        let requester_proj = project_id
            .filter(|p| !p.trim().is_empty() && !is_global_project(p))
            .or_else(|| {
                let p = ha_types::project_id_from_agent_key(requested_by);
                (!p.is_empty() && !is_global_project(p)).then_some(p)
            });
        let manager_target = if let Some(proj) = requester_proj {
            default_explicit_agent_for_project(proj)
        } else if ConsoleAgentRole::from_agent_key(origin) == ConsoleAgentRole::Explicit
            || origin == DEFAULT_CEO_AGENT_KEY
        {
            origin.to_string()
        } else {
            DEFAULT_CEO_AGENT_KEY.to_string()
        };
        (manager_target, false)
    };
    (chain, current_approver, requires_human)
}

/// Normalizes user-facing approval / feedback options, ensuring feedback requests always
/// provide default actions and a trailing custom-input option.
pub fn normalize_approval_options(kind: &ApprovalKind, options: &[String]) -> Vec<String> {
    if *kind == ApprovalKind::Feedback {
        let mut opts: Vec<String> = Vec::new();
        for raw in options {
            let s = raw.trim();
            if !s.is_empty() && !opts.iter().any(|x| x == s) {
                opts.push(s.to_string());
            }
        }
        if opts.is_empty() {
            opts.extend([
                "确认并继续".to_string(),
                "需要调整方案".to_string(),
                "暂停或关闭该任务".to_string(),
            ]);
        }
        let has_custom = opts
            .last()
            .map(|s| s.contains("自定义") || s.starts_with("其他"))
            .unwrap_or(false);
        if !has_custom {
            opts.push("其他（自定义补充说明）".to_string());
        }
        opts
    } else {
        options
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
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
    fn feedback_options_include_defaults_and_custom_slot() {
        let opts = normalize_approval_options(&ApprovalKind::Feedback, &[]);
        assert_eq!(opts.len(), 4);
        assert!(opts.last().unwrap().contains("自定义"));
    }
}
