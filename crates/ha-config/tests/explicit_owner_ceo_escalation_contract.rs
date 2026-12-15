use ha_config::{builtin_skill_for_role, default_allowed_tools, role_system_prompt};
use ha_types::ConsoleAgentRole;

#[test]
fn compiled_explicit_and_ceo_prompts_enforce_sole_owner_and_resource_only_escalation() {
    let explicit = role_system_prompt(ConsoleAgentRole::Explicit);
    for clause in [
        "Sole Project Owner",
        "sole responsible owner",
        "CEO Escalation Boundary (Exhaust In-Scope Solutions First)",
        "Cannot contact `global:ceo` when",
        "Can contact `global:ceo` ONLY when",
        "Park Blocked Dependency & Keep Advancing",
        "exhausting all viable in-scope solutions",
        "resource, cross-scope, or external-authority blocker",
    ] {
        assert!(
            explicit.contains(clause),
            "Explicit compiled prompt missing CEO boundary clause: {clause}"
        );
    }

    let ceo = role_system_prompt(ConsoleAgentRole::Ceo);
    for clause in [
        "Project Ownership Boundary Enforcement",
        "sole responsible owner of its project",
        "briefly bounce it back",
    ] {
        assert!(
            ceo.contains(clause),
            "CEO compiled prompt missing ownership enforcement clause: {clause}"
        );
    }

    let skill = builtin_skill_for_role("ceo-explicit-routing", ConsoleAgentRole::Explicit);
    for clause in [
        "本项目唯一第一责任人与找 CEO 的严格边界",
        "什么情况严禁找 `global:ceo`",
        "什么情况允许找 `global:ceo`",
        "挂单与不停工原则",
        "CEO 退回原则",
    ] {
        assert!(
            skill.contains(clause),
            "ceo-explicit-routing skill missing boundary clause: {clause}"
        );
    }

    // Tool and permission tables intentionally remain unchanged.
    let explicit_tools = default_allowed_tools(ConsoleAgentRole::Explicit);
    assert!(explicit_tools.contains(&"ask.agent"));
    assert!(explicit_tools.contains(&"swarm.send"));
}
