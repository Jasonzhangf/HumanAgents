//! Pure runtime policy tables sunk from `ha-runtime` into the zero-IO operator layer.
//! Runtime modules keep only IO/state binding and look up decisions here.

use appsdk_table_engine::find_rule;
use ha_types::{
    AgentNode, AgentRuntimeStatus, ConsoleAgentRole, ManagedExecKind, ManagedExecStatus, MessageRole,
    PatrolScheduleKind, SubagentRole,
};
use crate::cluster_op::ClusterNodeRole;
use crate::browser_bridge_op::{
    BrowserControlMode, BrowserTakeoverIntentAction, GateAction, RemoteWindowInputGateMode,
};
use crate::fsm::{
    AgentSessionTaskScopeMode, ClusterRoleState, CrossMachineTicketOp, EvolutionStatus,
    HotOverrideKind, PromptOverrideMode,
};
use crate::subjects::s9_edge_channels::{BrowserControlPlanMode, BrowserTakeoverPlanAction};
use crate::subjects::s7_stall_deadlock_plan::HumanTimeoutEscalationStage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterLeaseTickAction {
    PromoteLocalToActiveCeo,
    BroadcastCeoHeartbeat,
    SendInfraSyncToActiveCeo,
    Noop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterLeaseTickFacts {
    pub role: ClusterNodeRole,
    pub lease_should_elect: bool,
    pub has_configured_ceo_url: bool,
    pub has_active_ceo_node: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterLeaseTickRule {
    pub role: ClusterNodeRole,
    pub lease_should_elect: Option<bool>,
    pub has_configured_ceo_url: Option<bool>,
    pub has_active_ceo_node: Option<bool>,
    pub action: ClusterLeaseTickAction,
}

// @table:decisions object=ClusterLeaseTick module=cluster-lease
pub const CLUSTER_LEASE_TICK_TABLE: &[ClusterLeaseTickRule] = &[
    ClusterLeaseTickRule {
        role: ClusterNodeRole::ActiveCeo,
        lease_should_elect: None,
        has_configured_ceo_url: None,
        has_active_ceo_node: None,
        action: ClusterLeaseTickAction::BroadcastCeoHeartbeat,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(false),
        has_active_ceo_node: None,
        action: ClusterLeaseTickAction::PromoteLocalToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(true),
        has_active_ceo_node: Some(true),
        action: ClusterLeaseTickAction::SendInfraSyncToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(true),
        has_active_ceo_node: Some(false),
        action: ClusterLeaseTickAction::Noop,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(false),
        has_configured_ceo_url: None,
        has_active_ceo_node: Some(true),
        action: ClusterLeaseTickAction::SendInfraSyncToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(false),
        has_configured_ceo_url: None,
        has_active_ceo_node: Some(false),
        action: ClusterLeaseTickAction::Noop,
    },
];

pub fn evaluate_cluster_lease_tick_with_rules(
    rules: &[ClusterLeaseTickRule],
    facts: ClusterLeaseTickFacts,
) -> Result<ClusterLeaseTickAction, &'static str> {
    find_rule(rules, |rule| {
        rule.role == facts.role
            && rule
                .lease_should_elect
                .is_none_or(|expected| expected == facts.lease_should_elect)
            && rule
                .has_configured_ceo_url
                .is_none_or(|expected| expected == facts.has_configured_ceo_url)
            && rule
                .has_active_ceo_node
                .is_none_or(|expected| expected == facts.has_active_ceo_node)
    })?
    .map(|rule| rule.action)
    .ok_or("TABLE_NO_MATCH")
}

/// Shared persistence scope policy for external CLI sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtCliSessionPolicy {
    Reusable,
    Isolated,
}

// @table:decisions object=ExtCliSessionPolicy module=ext_cli_common
pub const EXT_CLI_SESSION_POLICY_TABLE: &[(bool, ExtCliSessionPolicy)] = &[
    (false, ExtCliSessionPolicy::Reusable),
    (true, ExtCliSessionPolicy::Isolated),
];

pub fn ext_cli_session_policy(has_transient_prompt: bool) -> ExtCliSessionPolicy {
    find_rule(EXT_CLI_SESSION_POLICY_TABLE, |r| r.0 == has_transient_prompt)
        .expect("EXT_CLI_SESSION_POLICY_TABLE rules must be disjoint")
        .expect("EXT_CLI_SESSION_POLICY_TABLE must be exhaustive")
        .1
}

// ---------------------------------------------------------------------------
// Workspace registry default agents, legacy naming and forbidden-role tables.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSeedScope {
    Global,
    Project,
}

#[derive(Debug, Clone, Copy)]
pub struct DefaultAgentSeedRow {
    pub scope: AgentSeedScope,
    pub role: &'static str,
    pub project_role: Option<ConsoleAgentRole>,
    pub singleton_key: Option<&'static str>,
    pub name: &'static str,
    pub report_channel: &'static str,
    pub ensure_missing: bool,
}

// @table:decisions object=DefaultAgentSeed module=workspace_registry
pub const DEFAULT_AGENT_SEED_TABLE: &[DefaultAgentSeedRow] = &[
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Global,
        role: "ceo",
        project_role: Some(ConsoleAgentRole::Ceo),
        singleton_key: None,
        name: "CEO",
        report_channel: "全局控制台",
        ensure_missing: false,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Global,
        role: "implicit",
        project_role: Some(ConsoleAgentRole::Implicit),
        singleton_key: None,
        name: "后台编排",
        report_channel: "CEO 内部执行队列",
        ensure_missing: true,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Global,
        role: "auditor",
        project_role: Some(ConsoleAgentRole::Auditor),
        singleton_key: None,
        name: "深度审计 Auditor",
        report_channel: "独立审计会话",
        ensure_missing: true,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Global,
        role: "tech_master",
        project_role: Some(ConsoleAgentRole::TechMaster),
        singleton_key: None,
        name: "技术大师 TechMaster",
        report_channel: "独立技术攻坚会话",
        ensure_missing: true,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Global,
        role: "patrol",
        project_role: None,
        singleton_key: Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY),
        name: "全局巡检 Agent",
        report_channel: "全局双轨巡检通道",
        ensure_missing: true,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Global,
        role: "memory",
        project_role: None,
        singleton_key: Some(ha_types::DEFAULT_GLOBAL_MEMORY_AGENT_KEY),
        name: "记忆 Agent",
        report_channel: "全局串行记忆队列",
        ensure_missing: true,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Project,
        role: "explicit",
        project_role: Some(ConsoleAgentRole::Explicit),
        singleton_key: None,
        name: "交互 Agent",
        report_channel: "工作区主会话",
        ensure_missing: false,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Project,
        role: "implicit",
        project_role: Some(ConsoleAgentRole::Implicit),
        singleton_key: None,
        name: "后台编排",
        report_channel: "内部执行队列",
        ensure_missing: false,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Project,
        role: "auditor",
        project_role: Some(ConsoleAgentRole::Auditor),
        singleton_key: None,
        name: "深度审计 Auditor",
        report_channel: "独立审计会话",
        ensure_missing: true,
    },
    DefaultAgentSeedRow {
        scope: AgentSeedScope::Project,
        role: "tech_master",
        project_role: Some(ConsoleAgentRole::TechMaster),
        singleton_key: None,
        name: "技术大师 TechMaster",
        report_channel: "独立技术攻坚会话",
        ensure_missing: true,
    },
];

impl DefaultAgentSeedRow {
    pub fn agent_key(&self, project_id: &str) -> String {
        match self.project_role {
            Some(role) => ha_types::agent_key_for_project(project_id, role),
            None => self.singleton_key.unwrap_or_default().to_string(),
        }
    }

    pub fn to_agent_node(&self, project_id: &str) -> AgentNode {
        AgentNode {
            key: self.agent_key(project_id),
            role: self.role.into(),
            name: self.name.into(),
            live: true,
            runtime_status: Some(AgentRuntimeStatus::Idle),
            live_task_count: 0,
            report_channel: self.report_channel.into(),
        }
    }
}

struct LegacyAgentNameAliasRow {
    role: &'static str,
    legacy_name: &'static str,
    canonical_name: &'static str,
}

// @table:decisions object=LegacyAgentNameAlias module=workspace_registry
const LEGACY_AGENT_NAME_ALIAS_TABLE: &[LegacyAgentNameAliasRow] = &[
    LegacyAgentNameAliasRow { role: "explicit", legacy_name: "显式 Agent", canonical_name: "交互 Agent" },
    LegacyAgentNameAliasRow { role: "implicit", legacy_name: "隐式 Agent", canonical_name: "后台编排" },
    LegacyAgentNameAliasRow { role: "implicit", legacy_name: "隐式编排 Agent", canonical_name: "后台编排" },
    LegacyAgentNameAliasRow { role: "implicit", legacy_name: "隐式编排", canonical_name: "后台编排" },
    LegacyAgentNameAliasRow { role: "implicit", legacy_name: "隐式 Leader", canonical_name: "后台编排" },
    LegacyAgentNameAliasRow { role: "auditor", legacy_name: "Auditor", canonical_name: "深度审计 Auditor" },
];

// @table:decisions object=LegacyGlobalProjectName module=workspace_registry
const LEGACY_GLOBAL_PROJECT_NAME_TABLE: &[(&str, &str)] = &[
    ("全局 MVP 总控", ha_types::DEFAULT_GLOBAL_PROJECT_NAME),
    ("全局总控", ha_types::DEFAULT_GLOBAL_PROJECT_NAME),
];

const LEGACY_GLOBAL_MIGRATION_ROLE_TABLE: &[&str] = &["ceo", "implicit", "memory", "patrol"];

const PROJECT_FORBIDDEN_AGENT_ROLE_TABLE: &[&str] = &["memory", "patrol"];

pub fn default_agent_nodes_for_project(project_id: &str, is_global: bool) -> Vec<AgentNode> {
    let scope = if is_global { AgentSeedScope::Global } else { AgentSeedScope::Project };
    DEFAULT_AGENT_SEED_TABLE
        .iter()
        .filter(|row| row.scope == scope)
        .map(|row| row.to_agent_node(project_id))
        .collect()
}

pub fn reconcile_default_agents(
    agents: &mut Vec<AgentNode>,
    project_id: &str,
    is_global: bool,
) -> bool {
    let mut changed = false;
    if !is_global {
        let before = agents.len();
        agents.retain(|a| {
            !PROJECT_FORBIDDEN_AGENT_ROLE_TABLE.contains(&a.role.as_str())
                && !ha_types::is_global_bg_singleton_agent_key(&a.key)
        });
        if agents.len() != before {
            changed = true;
        }
    }
    let scope = if is_global { AgentSeedScope::Global } else { AgentSeedScope::Project };
    for seed in DEFAULT_AGENT_SEED_TABLE.iter().filter(|row| row.scope == scope) {
        let key = seed.agent_key(project_id);
        if let Some(existing) = agents.iter_mut().find(|a| a.key == key || a.role == seed.role) {
            if let Some(alias) = find_rule(LEGACY_AGENT_NAME_ALIAS_TABLE, |row| {
                row.role == seed.role && row.legacy_name == existing.name
            })
            .expect("LEGACY_AGENT_NAME_ALIAS_TABLE must be conflict-free")
            {
                existing.name = alias.canonical_name.into();
                changed = true;
            }
        } else if seed.ensure_missing {
            agents.push(seed.to_agent_node(project_id));
            changed = true;
        }
    }
    changed
}

pub fn canonical_global_project_name(name: &str) -> Option<&'static str> {
    find_rule(LEGACY_GLOBAL_PROJECT_NAME_TABLE, |row| row.0 == name)
        .expect("LEGACY_GLOBAL_PROJECT_NAME_TABLE must be conflict-free")
        .map(|row| row.1)
}

pub fn legacy_global_migration_role_suffixes() -> &'static [&'static str] {
    LEGACY_GLOBAL_MIGRATION_ROLE_TABLE
}

// ---------------------------------------------------------------------------
// Chat session default/placeholder title table.
// ---------------------------------------------------------------------------

// @table:decisions object=ChatSessionDefaultTitle module=chat_sessions
const CHAT_SESSION_DEFAULT_TITLE_TABLE: &[(Option<bool>, Option<bool>, &str)] = &[
    (Some(true), None, "主会话"),
    (Some(false), Some(true), "子会话"),
    (Some(false), Some(false), "新会话"),
];

pub fn default_chat_session_title(is_main: bool, is_sub_session: bool) -> &'static str {
    let refs = CHAT_SESSION_DEFAULT_TITLE_TABLE.iter().collect::<Vec<_>>();
    let row = appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |(main, sub, _)| {
            main.map_or(true, |v| v == is_main) && sub.map_or(true, |v| v == is_sub_session)
        },
        |row| Ok(*row),
    )
    .expect("CHAT_SESSION_DEFAULT_TITLE_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("CHAT_SESSION_DEFAULT_TITLE_TABLE covers every session kind");
    row.2
}

const CHAT_SESSION_PLACEHOLDER_TITLE_TABLE: &[&str] = &["", "主会话", "子会话", "新会话", "默认会话"];

pub fn is_placeholder_chat_session_title(title: &str) -> bool {
    CHAT_SESSION_PLACEHOLDER_TITLE_TABLE.contains(&title.trim())
}

// ---------------------------------------------------------------------------
// Swarm board member role tag table.
// ---------------------------------------------------------------------------

// @table:decisions object=SwarmMemberRoleTag module=swarm_board
const SWARM_MEMBER_ROLE_TAG_TABLE: &[(Option<SubagentRole>, &str)] = &[
    (Some(SubagentRole::Worker), "worker"),
    (Some(SubagentRole::Reviewer), "reviewer"),
    (Some(SubagentRole::Auditor), "auditor"),
    (Some(SubagentRole::TechMaster), "tech_master"),
    (None, "lead"),
];

pub fn swarm_member_role_tag(subagent_role: Option<SubagentRole>) -> &'static str {
    find_rule(SWARM_MEMBER_ROLE_TAG_TABLE, |(role, _)| *role == subagent_role)
        .expect("SWARM_MEMBER_ROLE_TAG_TABLE must be conflict-free")
        .expect("SWARM_MEMBER_ROLE_TAG_TABLE covers every subagent role")
        .1
}

// ---------------------------------------------------------------------------
// Embedded ego-browser operation and human-input script tables.
// ---------------------------------------------------------------------------

struct EgoBrowserOpScriptRow {
    op: &'static str,
    needs_page: bool,
    body: &'static str,
}

// @table:decisions object=EgoBrowserOpScript module=browser_bridge
const EGO_BROWSER_OP_SCRIPT_TABLE: &[EgoBrowserOpScriptRow] = &[
    EgoBrowserOpScriptRow {
        op: "close",
        needs_page: false,
        body: r#"if (page) { await page.close(); } await task.finish({ keep: [] }); return { close: true };"#,
    },
    EgoBrowserOpScriptRow {
        op: "open",
        needs_page: true,
        body: r#"if (targetUrl) { await page.goto(targetUrl, { timeout: timeoutMs }); } return { snapshot: await page.snapshot() };"#,
    },
    EgoBrowserOpScriptRow {
        op: "navigate",
        needs_page: true,
        body: r#"if (targetUrl) { await page.goto(targetUrl, { timeout: timeoutMs }); } return { snapshot: await page.snapshot() };"#,
    },
    EgoBrowserOpScriptRow {
        op: "snapshot",
        needs_page: true,
        body: r#"return { snapshot: await page.snapshot() };"#,
    },
    EgoBrowserOpScriptRow {
        op: "click",
        needs_page: true,
        body: r#"if (!selector) throw new Error("click requires selector"); await page.click(selector, { timeout: timeoutMs }); return { snapshot: await page.snapshot() };"#,
    },
    EgoBrowserOpScriptRow {
        op: "fill",
        needs_page: true,
        body: r#"if (!selector) throw new Error("fill requires selector"); await page.fill(selector, fillText ?? "", { timeout: timeoutMs }); return { snapshot: await page.snapshot() };"#,
    },
    EgoBrowserOpScriptRow {
        op: "extract",
        needs_page: true,
        body: r#"if (evalScript) { const res = await page.evaluate(evalScript); return { text: typeof res === "string" ? res : JSON.stringify(res) }; } return { text: await page.evaluate(() => document.body ? document.body.innerText.slice(0, 16000) : "") };"#,
    },
    EgoBrowserOpScriptRow {
        op: "screenshot",
        needs_page: true,
        body: r#"if (shotPath) { await page.screenshot({ path: shotPath }); return { screenshotPath: shotPath }; } await page.screenshot(); return {};"#,
    },
    EgoBrowserOpScriptRow {
        op: "wait",
        needs_page: true,
        body: r#"if (selector) { await page.waitForSelector(selector, { timeout: timeoutMs }); } else if (targetUrl) { await page.waitForURL(targetUrl, { timeout: timeoutMs }); } else { await page.waitForTimeout(Math.min(timeoutMs, 10000)); } return { snapshot: await page.snapshot() };"#,
    },
];

pub fn build_ego_handlers_js() -> String {
    EGO_BROWSER_OP_SCRIPT_TABLE
        .iter()
        .map(|row| {
            format!(
                "  {:?}: {{ needsPage: {}, run: async (ctx) => {{ const {{ page, task, targetUrl, selector, fillText, evalScript, timeoutMs, shotPath }} = ctx; {} }} }},",
                row.op, row.needs_page, row.body
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct BrowserHumanInputScriptRow {
    kind: &'static str,
    body: &'static str,
}

// @table:decisions object=BrowserHumanInputScript module=browser_bridge
const BROWSER_HUMAN_INPUT_SCRIPT_TABLE: &[BrowserHumanInputScriptRow] = &[
    BrowserHumanInputScriptRow {
        kind: "click",
        body: r#"await page.mouse.click(ev.x, ev.y, { button: ev.button || "left", clickCount: ev.clickCount || 1 });"#,
    },
    BrowserHumanInputScriptRow {
        kind: "move",
        body: r#"await page.mouse.move(ev.x, ev.y);"#,
    },
    BrowserHumanInputScriptRow {
        kind: "wheel",
        body: r#"await page.mouse.move(ev.x, ev.y); await page.mouse.wheel(ev.deltaX || 0, ev.deltaY || 0);"#,
    },
    BrowserHumanInputScriptRow {
        kind: "insert_text",
        body: r#"await page.keyboard.insertText(ev.text || "");"#,
    },
    BrowserHumanInputScriptRow {
        kind: "key",
        body: r#"await page.keyboard.press(ev.key || "Enter");"#,
    },
    BrowserHumanInputScriptRow {
        kind: "navigate",
        body: r#"await page.goto(ev.url, { timeout: 20000 });"#,
    },
    BrowserHumanInputScriptRow {
        kind: "back",
        body: r#"await page.evaluate(() => history.back());"#,
    },
    BrowserHumanInputScriptRow {
        kind: "forward",
        body: r#"await page.evaluate(() => history.forward());"#,
    },
    BrowserHumanInputScriptRow {
        kind: "reload",
        body: r#"await page.reload({ timeout: 20000 });"#,
    },
];

pub fn build_human_input_handlers_js() -> String {
    BROWSER_HUMAN_INPUT_SCRIPT_TABLE
        .iter()
        .map(|row| format!("  {:?}: async (page, ev) => {{ {} }},", row.kind, row.body))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Agent task project-scope policy table.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTaskProjectScopePolicy {
    GlobalProject,
    None,
    ProjectFromKey,
    KeyPrefix,
}

#[derive(Debug, Clone, Copy)]
struct AgentTaskProjectScopeRule {
    role: Option<ConsoleAgentRole>,
    mode: Option<AgentSessionTaskScopeMode>,
    policy: AgentTaskProjectScopePolicy,
}

// @table:decisions object=AgentTaskProjectScope module=workspace_tables
const AGENT_TASK_PROJECT_SCOPE_TABLE: &[AgentTaskProjectScopeRule] = &[
    AgentTaskProjectScopeRule {
        role: Some(ConsoleAgentRole::Ceo),
        mode: None,
        policy: AgentTaskProjectScopePolicy::GlobalProject,
    },
    AgentTaskProjectScopeRule {
        role: Some(ConsoleAgentRole::Memory),
        mode: None,
        policy: AgentTaskProjectScopePolicy::None,
    },
    AgentTaskProjectScopeRule {
        role: Some(ConsoleAgentRole::Patrol),
        mode: None,
        policy: AgentTaskProjectScopePolicy::None,
    },
    AgentTaskProjectScopeRule {
        role: None,
        mode: Some(AgentSessionTaskScopeMode::ProjectHub),
        policy: AgentTaskProjectScopePolicy::ProjectFromKey,
    },
    AgentTaskProjectScopeRule {
        role: None,
        mode: None,
        policy: AgentTaskProjectScopePolicy::KeyPrefix,
    },
];

pub fn resolve_agent_task_scoped_project(
    agent_key: &str,
    mode: AgentSessionTaskScopeMode,
) -> Option<String> {
    let role = ConsoleAgentRole::from_agent_key(agent_key);
    let policy = appsdk_table_engine::decide(
        AGENT_TASK_PROJECT_SCOPE_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.role.is_none_or(|expected| expected == role)
                && r.mode.is_none_or(|expected| expected == mode)
        },
        |r| Ok(r.policy),
    )
    .expect("AGENT_TASK_PROJECT_SCOPE_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("AGENT_TASK_PROJECT_SCOPE_TABLE is total");
    match policy {
        AgentTaskProjectScopePolicy::GlobalProject => Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
        AgentTaskProjectScopePolicy::None => None,
        AgentTaskProjectScopePolicy::ProjectFromKey => Some(ha_types::project_id_from_agent_key(agent_key).to_string()),
        AgentTaskProjectScopePolicy::KeyPrefix => agent_key.split_once(':').map(|(p, _)| p.to_string()),
    }
}

// ---------------------------------------------------------------------------
// Provider discovery/probe/quota kind classification table.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderDiscoveryKind {
    CodexOAuth,
    Agy,
    Pi,
    Http,
}

struct ProviderDiscoveryKindRule {
    aliases: &'static [&'static str],
    kind: ProviderDiscoveryKind,
}

// @table:decisions object=ProviderDiscoveryKind module=provider_discovery
const PROVIDER_DISCOVERY_KIND_TABLE: &[ProviderDiscoveryKindRule] = &[
    ProviderDiscoveryKindRule { aliases: &["codex-oauth", "codex"], kind: ProviderDiscoveryKind::CodexOAuth },
    ProviderDiscoveryKindRule { aliases: &["agy"], kind: ProviderDiscoveryKind::Agy },
    ProviderDiscoveryKindRule { aliases: &["pi"], kind: ProviderDiscoveryKind::Pi },
    ProviderDiscoveryKindRule { aliases: &["http"], kind: ProviderDiscoveryKind::Http },
];

pub fn resolve_provider_discovery_kind(raw: &str) -> ProviderDiscoveryKind {
    let normalized = raw.trim().to_ascii_lowercase();
    find_rule(PROVIDER_DISCOVERY_KIND_TABLE, |rule| {
        rule.aliases.iter().any(|alias| *alias == normalized)
    })
    .expect("PROVIDER_DISCOVERY_KIND_TABLE aliases must be unique")
    .map(|rule| rule.kind)
    .unwrap_or(ProviderDiscoveryKind::Http)
}

// ---------------------------------------------------------------------------
// Runtime swarm role display labels and patrol schedule kind aliases.
// ---------------------------------------------------------------------------

struct SwarmRoleDisplayLabelRule {
    subagent_role: Option<SubagentRole>,
    console_role: Option<ConsoleAgentRole>,
    label: &'static str,
}

// @table:decisions object=SwarmRoleDisplayLabel module=runtime_policy_tables
const SWARM_ROLE_DISPLAY_LABEL_TABLE: &[SwarmRoleDisplayLabelRule] = &[
    SwarmRoleDisplayLabelRule {
        subagent_role: Some(SubagentRole::Worker),
        console_role: None,
        label: "worker",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: Some(SubagentRole::Reviewer),
        console_role: None,
        label: "reviewer",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: Some(SubagentRole::Auditor),
        console_role: None,
        label: "auditor",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: Some(SubagentRole::TechMaster),
        console_role: None,
        label: "tech_master",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Ceo),
        label: "leader",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Explicit),
        label: "leader",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Implicit),
        label: "lead",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Patrol),
        label: "patrol",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Memory),
        label: "memory",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::Auditor),
        label: "auditor",
    },
    SwarmRoleDisplayLabelRule {
        subagent_role: None,
        console_role: Some(ConsoleAgentRole::TechMaster),
        label: "tech_master",
    },
];

pub fn resolve_swarm_role_display_label(
    console_role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
) -> &'static str {
    find_rule(SWARM_ROLE_DISPLAY_LABEL_TABLE, |rule| {
        rule.subagent_role == subagent_role
            && rule.console_role.is_none_or(|expected| expected == console_role)
    })
    .expect("SWARM_ROLE_DISPLAY_LABEL_TABLE must be conflict-free")
    .expect("SWARM_ROLE_DISPLAY_LABEL_TABLE covers every runtime role combination")
    .label
}

struct PatrolScheduleKindAliasRule {
    aliases: &'static [&'static str],
    kind: PatrolScheduleKind,
}

// @table:decisions object=PatrolScheduleKindAlias module=patrol
const PATROL_SCHEDULE_KIND_ALIAS_TABLE: &[PatrolScheduleKindAliasRule] = &[
    PatrolScheduleKindAliasRule {
        aliases: &["daily", "cron", "fixed_time"],
        kind: PatrolScheduleKind::Daily,
    },
    PatrolScheduleKindAliasRule {
        aliases: &["interval"],
        kind: PatrolScheduleKind::Interval,
    },
];

pub fn parse_patrol_schedule_kind(raw: &str) -> PatrolScheduleKind {
    let normalized = raw.trim().to_ascii_lowercase();
    find_rule(PATROL_SCHEDULE_KIND_ALIAS_TABLE, |rule| {
        rule.aliases.iter().any(|alias| *alias == normalized)
    })
    .expect("PATROL_SCHEDULE_KIND_ALIAS_TABLE aliases must be unique")
    .map(|rule| rule.kind)
    .unwrap_or(PatrolScheduleKind::Interval)
}

// ---------------------------------------------------------------------------
// Cluster node role wire/alias mapping.
// ---------------------------------------------------------------------------

struct ClusterNodeRoleRule {
    role: ClusterNodeRole,
    fsm_role: ClusterRoleState,
    wire: &'static str,
    aliases: &'static [&'static str],
}

// @table:decisions object=ClusterNodeRole module=runtime_policy_tables
const CLUSTER_NODE_ROLE_TABLE: &[ClusterNodeRoleRule] = &[
    ClusterNodeRoleRule {
        role: ClusterNodeRole::ActiveCeo,
        fsm_role: ClusterRoleState::ActiveCeo,
        wire: "active_ceo",
        aliases: &["active_ceo"],
    },
    ClusterNodeRoleRule {
        role: ClusterNodeRole::LocalPresident,
        fsm_role: ClusterRoleState::LocalPresident,
        wire: "local_president",
        aliases: &["local_president"],
    },
];

pub fn parse_cluster_node_role(raw: Option<&str>) -> ClusterNodeRole {
    let raw = raw.unwrap_or("");
    find_rule(CLUSTER_NODE_ROLE_TABLE, |rule| {
        rule.aliases.iter().any(|alias| *alias == raw)
    })
    .expect("CLUSTER_NODE_ROLE_TABLE aliases must be unique")
    .map(|rule| rule.role)
    .unwrap_or(ClusterNodeRole::ActiveCeo)
}

pub fn cluster_node_role_wire(role: ClusterNodeRole) -> &'static str {
    find_rule(CLUSTER_NODE_ROLE_TABLE, |rule| rule.role == role)
        .expect("CLUSTER_NODE_ROLE_TABLE rules must be disjoint")
        .expect("CLUSTER_NODE_ROLE_TABLE covers every cluster node role")
        .wire
}

pub fn cluster_node_role_to_fsm(role: ClusterNodeRole) -> ClusterRoleState {
    find_rule(CLUSTER_NODE_ROLE_TABLE, |rule| rule.role == role)
        .expect("CLUSTER_NODE_ROLE_TABLE rules must be disjoint")
        .expect("CLUSTER_NODE_ROLE_TABLE covers every cluster node role")
        .fsm_role
}

pub fn cluster_node_role_from_fsm(fsm_role: ClusterRoleState) -> ClusterNodeRole {
    find_rule(CLUSTER_NODE_ROLE_TABLE, |rule| rule.fsm_role == fsm_role)
        .expect("CLUSTER_NODE_ROLE_TABLE fsm roles must be disjoint")
        .expect("CLUSTER_NODE_ROLE_TABLE covers every cluster fsm role")
        .role
}

struct ClusterTicketReportStatusRule {
    alias: &'static str,
    op: CrossMachineTicketOp,
}

// @table:decisions object=ClusterTicketReportStatus module=runtime_policy_tables
const CLUSTER_TICKET_REPORT_STATUS_TABLE: &[ClusterTicketReportStatusRule] = &[
    ClusterTicketReportStatusRule {
        alias: "completed",
        op: CrossMachineTicketOp::Complete,
    },
    ClusterTicketReportStatusRule {
        alias: "blocked",
        op: CrossMachineTicketOp::Block,
    },
    ClusterTicketReportStatusRule {
        alias: "pending",
        op: CrossMachineTicketOp::Block,
    },
];

pub fn parse_cluster_ticket_report_op(raw: &str) -> Option<CrossMachineTicketOp> {
    let normalized = raw.trim().to_ascii_lowercase();
    find_rule(CLUSTER_TICKET_REPORT_STATUS_TABLE, |rule| {
        rule.alias == normalized
    })
    .expect("CLUSTER_TICKET_REPORT_STATUS_TABLE aliases must be unique")
    .map(|rule| rule.op)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HumanTimeoutEscalationStageRule {
    pub stage: HumanTimeoutEscalationStage,
    pub stage_label: &'static str,
    pub inbox_prefix: &'static str,
    pub wake_source: &'static str,
}

// @table:decisions object=HumanTimeoutEscalationStageRule module=runtime_policy_tables
const HUMAN_TIMEOUT_ESCALATION_STAGE_TABLE: &[HumanTimeoutEscalationStageRule] = &[
    HumanTimeoutEscalationStageRule {
        stage: HumanTimeoutEscalationStage::PrincipleCheckOrNotifyUser,
        stage_label: "first_principle_check",
        inbox_prefix: "交互超时核对用户原则",
        wake_source: "human_wait_timeout_ceo",
    },
    HumanTimeoutEscalationStageRule {
        stage: HumanTimeoutEscalationStage::SecondTimeoutAutonomousDecision,
        stage_label: "second_autonomous_decision",
        inbox_prefix: "交互二次超时自行抉择",
        wake_source: "human_wait_second_timeout_ceo",
    },
];

pub fn human_timeout_escalation_stage_rule(
    stage: HumanTimeoutEscalationStage,
) -> &'static HumanTimeoutEscalationStageRule {
    find_rule(HUMAN_TIMEOUT_ESCALATION_STAGE_TABLE, |rule| rule.stage == stage)
        .expect("HUMAN_TIMEOUT_ESCALATION_STAGE_TABLE stages must be unique")
        .expect("HUMAN_TIMEOUT_ESCALATION_STAGE_TABLE covers every escalation stage")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageRolePromptTagRule {
    pub role: MessageRole,
    pub prompt_tag: &'static str,
    pub agy_tag: Option<&'static str>,
}

// @table:decisions object=MessageRolePromptTagRule module=runtime_policy_tables
const MESSAGE_ROLE_PROMPT_TAG_TABLE: &[MessageRolePromptTagRule] = &[
    MessageRolePromptTagRule {
        role: MessageRole::System,
        prompt_tag: "[SYSTEM]",
        agy_tag: None,
    },
    MessageRolePromptTagRule {
        role: MessageRole::User,
        prompt_tag: "[USER]",
        agy_tag: None,
    },
    MessageRolePromptTagRule {
        role: MessageRole::Assistant,
        prompt_tag: "[ASSISTANT]",
        agy_tag: Some("[Assistant]"),
    },
    MessageRolePromptTagRule {
        role: MessageRole::Tool,
        prompt_tag: "[TOOL]",
        agy_tag: Some("[Tool]"),
    },
];

fn message_role_prompt_tag_rule(role: MessageRole) -> &'static MessageRolePromptTagRule {
    find_rule(MESSAGE_ROLE_PROMPT_TAG_TABLE, |rule| rule.role == role)
        .expect("MESSAGE_ROLE_PROMPT_TAG_TABLE roles must be unique")
        .expect("MESSAGE_ROLE_PROMPT_TAG_TABLE covers every message role")
}

pub fn message_role_prompt_tag(role: MessageRole) -> &'static str {
    message_role_prompt_tag_rule(role).prompt_tag
}

pub fn message_role_agy_tag(role: MessageRole) -> Option<&'static str> {
    message_role_prompt_tag_rule(role).agy_tag
}

struct ReviewVerdictTokenRule {
    token: &'static str,
    verdict: &'static str,
}

// @table:decisions object=ReviewVerdictTokenRule module=runtime_policy_tables
const REVIEW_VERDICT_TOKEN_TABLE: &[ReviewVerdictTokenRule] = &[
    ReviewVerdictTokenRule { token: "ok", verdict: "ok" },
    ReviewVerdictTokenRule { token: "rejected", verdict: "rejected" },
];

pub fn parse_delegated_review_verdict_token(raw: &str) -> Option<&'static str> {
    let normalized = raw.trim().to_ascii_lowercase();
    find_rule(REVIEW_VERDICT_TOKEN_TABLE, |rule| rule.token == normalized)
        .expect("REVIEW_VERDICT_TOKEN_TABLE tokens must be unique")
        .map(|rule| rule.verdict)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotOverrideArtifactFormat {
    Text,
    JsonManifest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotOverrideBuiltinDiffSource {
    SkillFile,
    RolePrompt,
    None,
}

struct HotOverrideKindRule {
    kind: HotOverrideKind,
    wire: &'static str,
    dir_name: &'static str,
    active_filename: &'static str,
    source_hint: &'static str,
    aliases: &'static [&'static str],
    requires_content: bool,
    requires_manifest: bool,
    artifact_format: HotOverrideArtifactFormat,
    builtin_diff_source: HotOverrideBuiltinDiffSource,
}

// @table:decisions object=HotOverrideKindRule module=runtime_policy_tables
const HOT_OVERRIDE_KIND_TABLE: &[HotOverrideKindRule] = &[
    HotOverrideKindRule {
        kind: HotOverrideKind::Skill,
        wire: "skill",
        dir_name: "skills",
        active_filename: "SKILL.md",
        source_hint: "crates/ha-config/skills/{id}/SKILL.md",
        aliases: &["skill", "skills"],
        requires_content: true,
        requires_manifest: false,
        artifact_format: HotOverrideArtifactFormat::Text,
        builtin_diff_source: HotOverrideBuiltinDiffSource::SkillFile,
    },
    HotOverrideKindRule {
        kind: HotOverrideKind::Prompt,
        wire: "prompt",
        dir_name: "prompts",
        active_filename: "prompt.md",
        source_hint: "crates/ha-config/prompts/items/role_{id}.md",
        aliases: &["prompt", "prompts"],
        requires_content: true,
        requires_manifest: false,
        artifact_format: HotOverrideArtifactFormat::Text,
        builtin_diff_source: HotOverrideBuiltinDiffSource::RolePrompt,
    },
    HotOverrideKindRule {
        kind: HotOverrideKind::Tool,
        wire: "tool",
        dir_name: "tools",
        active_filename: "manifest.json",
        source_hint: "crates/ha-runtime/src/dispatch/ (handler for `{id}`)",
        aliases: &["tool", "tools"],
        requires_content: false,
        requires_manifest: true,
        artifact_format: HotOverrideArtifactFormat::JsonManifest,
        builtin_diff_source: HotOverrideBuiltinDiffSource::None,
    },
];

fn hot_override_kind_rule(kind: HotOverrideKind) -> &'static HotOverrideKindRule {
    find_rule(HOT_OVERRIDE_KIND_TABLE, |rule| rule.kind == kind)
        .expect("HOT_OVERRIDE_KIND_TABLE kinds must be unique")
        .expect("HOT_OVERRIDE_KIND_TABLE covers every hot override kind")
}

pub fn hot_override_kind_wire(kind: HotOverrideKind) -> &'static str {
    hot_override_kind_rule(kind).wire
}

pub fn hot_override_kind_dir_name(kind: HotOverrideKind) -> &'static str {
    hot_override_kind_rule(kind).dir_name
}

pub fn hot_override_kind_active_filename(kind: HotOverrideKind) -> &'static str {
    hot_override_kind_rule(kind).active_filename
}

pub fn hot_override_kind_requires_content(kind: HotOverrideKind) -> bool {
    hot_override_kind_rule(kind).requires_content
}

pub fn hot_override_kind_requires_manifest(kind: HotOverrideKind) -> bool {
    hot_override_kind_rule(kind).requires_manifest
}

pub fn hot_override_kind_artifact_format(kind: HotOverrideKind) -> HotOverrideArtifactFormat {
    hot_override_kind_rule(kind).artifact_format
}

pub fn hot_override_kind_builtin_diff_source(kind: HotOverrideKind) -> HotOverrideBuiltinDiffSource {
    hot_override_kind_rule(kind).builtin_diff_source
}

struct PromptOverrideModeRule {
    alias: &'static str,
    mode: PromptOverrideMode,
}

// @table:protocols object=PromptOverrideModeRule module=runtime_policy_tables
const PROMPT_OVERRIDE_MODE_TABLE: &[PromptOverrideModeRule] = &[
    PromptOverrideModeRule { alias: "overlay", mode: PromptOverrideMode::Overlay },
    PromptOverrideModeRule { alias: "replace", mode: PromptOverrideMode::Replace },
];

pub fn parse_prompt_override_mode(raw: &str) -> Option<PromptOverrideMode> {
    find_rule(PROMPT_OVERRIDE_MODE_TABLE, |rule| rule.alias == raw)
        .expect("PROMPT_OVERRIDE_MODE_TABLE aliases must be unique")
            .map(|rule| rule.mode)
}

struct PromptOverrideRenderRule {
    mode: PromptOverrideMode,
    dry_run: bool,
    template: &'static str,
}

// @table:protocols object=PromptOverrideRenderRule module=runtime_policy_tables
const PROMPT_OVERRIDE_RENDER_TABLE: &[PromptOverrideRenderRule] = &[
    PromptOverrideRenderRule {
        mode: PromptOverrideMode::Overlay,
        dry_run: true,
        template: "{base_prompt}\n\n<!-- ha:dry-run-prompt-override:{role_id}@{ver} -->\n## Dry-Run Prompt Override (`{role_id}@{ver}`)\n{body}",
    },
    PromptOverrideRenderRule {
        mode: PromptOverrideMode::Overlay,
        dry_run: false,
        template: "{base_prompt}\n\n<!-- ha:hot-prompt-override:{role_id}@{ver} -->\n## Hot-Loaded Prompt Override (`{role_id}@{ver}`)\n{body}",
    },
    PromptOverrideRenderRule {
        mode: PromptOverrideMode::Replace,
        dry_run: true,
        template: "{header}\n<!-- ha:dry-run-prompt-override-replace:{role_id}@{ver} -->\n{body}",
    },
    PromptOverrideRenderRule {
        mode: PromptOverrideMode::Replace,
        dry_run: false,
        template: "{header}\n<!-- ha:hot-prompt-override-replace:{role_id}@{ver} -->\n{body}",
    },
];

fn expand_template_placeholders(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('}') {
            let key = &after_open[..close];
            if let Some((_, value)) = values.iter().find(|(name, _)| *name == key) {
                out.push_str(value);
                rest = &after_open[close + 1..];
                continue;
            }
        }
        out.push('{');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

#[allow(clippy::too_many_arguments)]
pub fn render_prompt_override_prompt(
    mode: PromptOverrideMode,
    dry_run: bool,
    base_prompt: &str,
    role_id: &str,
    ver: &str,
    body: &str,
    header: &str,
) -> String {
    let template = find_rule(PROMPT_OVERRIDE_RENDER_TABLE, |rule| {
        rule.mode == mode && rule.dry_run == dry_run
    })
    .expect("PROMPT_OVERRIDE_RENDER_TABLE rows must be unique")
    .expect("PROMPT_OVERRIDE_RENDER_TABLE covers every prompt override mode")
    .template;
    expand_template_placeholders(
        template,
        &[
            ("base_prompt", base_prompt),
            ("role_id", role_id),
            ("ver", ver),
            ("body", body),
            ("header", header),
        ],
    )
}

pub fn hot_override_builtin_source_hint(kind: HotOverrideKind, id: &str) -> String {
    hot_override_kind_rule(kind).source_hint.replace("{id}", id)
}

pub fn parse_hot_override_kind(raw: &str) -> Option<HotOverrideKind> {
    let normalized = raw.trim().to_ascii_lowercase();
    find_rule(HOT_OVERRIDE_KIND_TABLE, |rule| {
        rule.aliases.iter().any(|alias| *alias == normalized)
    })
    .expect("HOT_OVERRIDE_KIND_TABLE aliases must be unique")
    .map(|rule| rule.kind)
}

struct RemoteWindowInputGateModeRule {
    action: GateAction,
    mode: Option<RemoteWindowInputGateMode>,
}

// @table:decisions object=RemoteWindowInputGateModeRule module=runtime_policy_tables
const REMOTE_WINDOW_INPUT_GATE_MODE_TABLE: &[RemoteWindowInputGateModeRule] = &[
    RemoteWindowInputGateModeRule { action: GateAction::None, mode: None },
    RemoteWindowInputGateModeRule {
        action: GateAction::LockObserveOnly,
        mode: Some(RemoteWindowInputGateMode::ObserveOnly),
    },
    RemoteWindowInputGateModeRule {
        action: GateAction::UnlockOpen,
        mode: Some(RemoteWindowInputGateMode::Open),
    },
];

pub fn remote_window_input_gate_mode_for_action(
    action: GateAction,
) -> Option<RemoteWindowInputGateMode> {
    find_rule(REMOTE_WINDOW_INPUT_GATE_MODE_TABLE, |rule| rule.action == action)
        .expect("REMOTE_WINDOW_INPUT_GATE_MODE_TABLE actions must be unique")
        .expect("REMOTE_WINDOW_INPUT_GATE_MODE_TABLE covers every gate action")
        .mode
}

struct BrowserTakeoverPlanActionRule {
    intent: BrowserTakeoverIntentAction,
    plan_action: BrowserTakeoverPlanAction,
}

// @table:decisions object=BrowserTakeoverPlanActionRule module=runtime_policy_tables
const BROWSER_TAKEOVER_PLAN_ACTION_TABLE: &[BrowserTakeoverPlanActionRule] = &[
    BrowserTakeoverPlanActionRule {
        intent: BrowserTakeoverIntentAction::RequestTakeover,
        plan_action: BrowserTakeoverPlanAction::RequestTakeover,
    },
    BrowserTakeoverPlanActionRule {
        intent: BrowserTakeoverIntentAction::ReleaseToAgent,
        plan_action: BrowserTakeoverPlanAction::ReleaseToAgent,
    },
    BrowserTakeoverPlanActionRule {
        intent: BrowserTakeoverIntentAction::Cancel,
        plan_action: BrowserTakeoverPlanAction::Cancel,
    },
];

pub fn browser_takeover_plan_action_for_intent(
    intent: BrowserTakeoverIntentAction,
) -> BrowserTakeoverPlanAction {
    find_rule(BROWSER_TAKEOVER_PLAN_ACTION_TABLE, |rule| rule.intent == intent)
        .expect("BROWSER_TAKEOVER_PLAN_ACTION_TABLE intents must be unique")
        .expect("BROWSER_TAKEOVER_PLAN_ACTION_TABLE covers every takeover intent")
        .plan_action
}

struct BrowserControlPlanModeRule {
    mode: BrowserControlMode,
    plan_mode: BrowserControlPlanMode,
}

// @table:decisions object=BrowserControlPlanModeRule module=runtime_policy_tables
const BROWSER_CONTROL_PLAN_MODE_TABLE: &[BrowserControlPlanModeRule] = &[
    BrowserControlPlanModeRule {
        mode: BrowserControlMode::AgentActive,
        plan_mode: BrowserControlPlanMode::AgentActive,
    },
    BrowserControlPlanModeRule {
        mode: BrowserControlMode::HumanControl,
        plan_mode: BrowserControlPlanMode::HumanControl,
    },
    BrowserControlPlanModeRule {
        mode: BrowserControlMode::TakeoverPending,
        plan_mode: BrowserControlPlanMode::TakeoverPending,
    },
];

pub fn browser_control_plan_mode_for_mode(mode: BrowserControlMode) -> BrowserControlPlanMode {
    find_rule(BROWSER_CONTROL_PLAN_MODE_TABLE, |rule| rule.mode == mode)
        .expect("BROWSER_CONTROL_PLAN_MODE_TABLE modes must be unique")
        .expect("BROWSER_CONTROL_PLAN_MODE_TABLE covers every browser control mode")
        .plan_mode
}

struct ManagedExecStatusLabelRule {
    status: ManagedExecStatus,
    label: &'static str,
}

// @table:decisions object=ManagedExecStatusLabelRule module=managed_exec_fsm_op
const MANAGED_EXEC_STATUS_LABEL_TABLE: &[ManagedExecStatusLabelRule] = &[
    ManagedExecStatusLabelRule { status: ManagedExecStatus::Running, label: "运行中" },
    ManagedExecStatusLabelRule { status: ManagedExecStatus::Succeeded, label: "成功" },
    ManagedExecStatusLabelRule { status: ManagedExecStatus::Failed, label: "失败" },
    ManagedExecStatusLabelRule { status: ManagedExecStatus::TimedOut, label: "超时" },
    ManagedExecStatusLabelRule { status: ManagedExecStatus::Cancelled, label: "已取消" },
    ManagedExecStatusLabelRule {
        status: ManagedExecStatus::InterruptedByRestart,
        label: "因服务重启中断",
    },
];

pub fn managed_exec_status_zh(status: ManagedExecStatus) -> &'static str {
    appsdk_table_engine::find_rule(MANAGED_EXEC_STATUS_LABEL_TABLE, |rule| rule.status == status)
        .expect("MANAGED_EXEC_STATUS_LABEL_TABLE statuses must be unique")
        .expect("MANAGED_EXEC_STATUS_LABEL_TABLE covers every managed exec status")
        .label
}

struct ManagedExecKindLabelRule {
    kind: ManagedExecKind,
    template: &'static str,
}

// @table:decisions object=ManagedExecKindLabelRule module=managed_exec_fsm_op
const MANAGED_EXEC_KIND_LABEL_TABLE: &[ManagedExecKindLabelRule] = &[
    ManagedExecKindLabelRule { kind: ManagedExecKind::LocalShell, template: "local_shell" },
    ManagedExecKindLabelRule {
        kind: ManagedExecKind::RemoteExec,
        template: "remote_exec({device})",
    },
];

pub fn managed_exec_kind_label(kind: ManagedExecKind, device: Option<&str>) -> String {
    let template = appsdk_table_engine::find_rule(MANAGED_EXEC_KIND_LABEL_TABLE, |rule| {
        rule.kind == kind
    })
    .expect("MANAGED_EXEC_KIND_LABEL_TABLE kinds must be unique")
    .expect("MANAGED_EXEC_KIND_LABEL_TABLE covers every managed exec kind")
    .template;
    template.replace("{device}", device.unwrap_or("unknown"))
}

struct EvolutionStatusLabelRule {
    status: EvolutionStatus,
    label: &'static str,
}

// @table:decisions object=EvolutionStatusLabelRule module=tech_master_evolution_fsm_op
const EVOLUTION_STATUS_LABEL_TABLE: &[EvolutionStatusLabelRule] = &[
    EvolutionStatusLabelRule { status: EvolutionStatus::Base, label: "base" },
    EvolutionStatusLabelRule { status: EvolutionStatus::Confirmed, label: "confirmed" },
    EvolutionStatusLabelRule { status: EvolutionStatus::Verifying, label: "verifying" },
    EvolutionStatusLabelRule { status: EvolutionStatus::RolledBack, label: "rolled_back" },
];

pub fn evolution_status_label(status: EvolutionStatus) -> &'static str {
    appsdk_table_engine::find_rule(EVOLUTION_STATUS_LABEL_TABLE, |rule| rule.status == status)
        .expect("EVOLUTION_STATUS_LABEL_TABLE statuses must be unique")
        .expect("EVOLUTION_STATUS_LABEL_TABLE covers every evolution status")
        .label
}
