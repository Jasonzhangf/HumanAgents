use ha_config::*;

#[test]
fn auditor_role_has_no_task_context() {
    for role in [
        include_str!("../prompts/items/role_auditor.md"),
        include_str!(concat!(env!("OUT_DIR"), "/compiled_prompts/auditor.md")),
    ] {
        assert!(!role.contains("audit_context"));
        assert!(!role.contains("{{"));
    }
}

#[test]
fn s2_bug_automation_templates_render_without_inline_directives() {
    let source = include_str!("../../ha-operators/src/subjects/s2_bug_automation.rs");
    let mut calls = source.split("let directive = render_audit_prompt(").skip(1);
    for (template, marker, keys) in [
        (
            PROJECT_AUTO_AUDIT_PROMPT_TEMPLATE,
            "Run an architecture conformance and core defect audit",
            "project_name project_id active_bug_count threshold",
        ),
        (
            BUG_REVIEW_PROMPT_TEMPLATE,
            "[Bug Deep Audit · Read-Only Auditor]",
            "bug_id title status tickets_line resolution description evidence_block focus_line",
        ),
        (
            PROJECT_CODE_REVIEW_PROMPT_TEMPLATE,
            "[Recent Commits Architecture & Redundancy Review · Read-Only Reviewer]",
            "pid cwd focus_line",
        ),
        (
            STANDALONE_TASK_AUDIT_PROMPT_TEMPLATE,
            "Run Zero-Trust Evidence Verification on the completed standalone task",
            "task_id title proj cwd orig_directive summary files_block extra_focus",
        ),
        (
            TICKET_AUDIT_PROMPT_TEMPLATE,
            "Run Zero-Trust Evidence Verification on the resolved collaboration Ticket",
            "ticket_id title status proj cwd desc resolution extra_focus",
        ),
        (
            AUDIT_REWORK_PROMPT_TEMPLATE,
            "The user reviewed the independent deep-audit report",
            "audit_id orig_title bug_anchor_line report user_note",
        ),
    ] {
        assert!(!source.contains(marker), "{marker}");
        let call = calls
            .next()
            .expect("S2 directive")
            .split_once("    );")
            .expect("end of call")
            .0;
        let params: Vec<_> = keys
            .split_whitespace()
            .map(|key| {
                assert!(call.contains(&format!(r#"("{key}","#)), "{key}");
                (key, key)
            })
            .collect();
        let rendered = render_audit_prompt(template, &params);
        assert!(rendered.contains(marker));
        assert!(!rendered.contains("{{"));
        for (key, _) in params {
            assert!(template.contains(&format!("{{{{{key}}}}}")));
            assert!(rendered.contains(key));
        }
    }
}

#[test]
fn interpolated_text_is_literal() {
    assert_eq!(
        render_audit_prompt("{{a}}{{b}}", &[("a", "{{b}}"), ("b", "x")]),
        "{{b}}x"
    );
}

#[test]
#[should_panic(expected = "missing audit prompt binding: project_name")]
fn missing_binding_fails() {
    render_audit_prompt(PROJECT_AUTO_AUDIT_PROMPT_TEMPLATE, &[]);
}
