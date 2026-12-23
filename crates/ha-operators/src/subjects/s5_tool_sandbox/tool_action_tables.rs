//! Declarative wire-action routing tables for kernel tool entry points.
//! Runtime handlers keep only IO binding and mechanical dispatch after lookup.

use appsdk_table_engine::find_rule;
use pipeline_runtime::operators::parse_gate;
use serde_json::Value;
use std::collections::BTreeMap;
use crate::fsm::validate_override_slug;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolActionMetaRow {
    pub tool: &'static str,
    pub default_wire_action: &'static str,
    pub unsupported_template: &'static str,
}

// @table:protocols object=ToolActionMeta module=tool-action
pub const TOOL_ACTION_META_TABLE: &[ToolActionMetaRow] = &[
    ToolActionMetaRow {
        tool: "timer.schedule",
        default_wire_action: "schedule",
        unsupported_template: "不支持的 timer.schedule action `{raw}`（支持 `schedule` | `list` | `cancel`）",
    },
    ToolActionMetaRow {
        tool: "file.deliver",
        default_wire_action: "send",
        unsupported_template: "不支持的 file.deliver action: `{raw}`（可选 send|list|status）",
    },
];

pub trait ToolActionRule {
    fn wire_action(&self) -> &'static str;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerScheduleAction {
    Schedule,
    List,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerScheduleActionRule {
    pub wire_action: &'static str,
    pub action: TimerScheduleAction,
    pub required_arg_aliases: &'static [&'static str],
    pub missing_arg_error: Option<&'static str>,
}

impl ToolActionRule for TimerScheduleActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=TimerScheduleAction module=tool-action
pub const TIMER_SCHEDULE_ACTION_TABLE: &[TimerScheduleActionRule] = &[
    TimerScheduleActionRule {
        wire_action: "schedule",
        action: TimerScheduleAction::Schedule,
        required_arg_aliases: &[],
        missing_arg_error: None,
    },
    TimerScheduleActionRule {
        wire_action: "list",
        action: TimerScheduleAction::List,
        required_arg_aliases: &[],
        missing_arg_error: None,
    },
    TimerScheduleActionRule {
        wire_action: "cancel",
        action: TimerScheduleAction::Cancel,
        required_arg_aliases: &["timerId", "timer_id", "id"],
        missing_arg_error: Some("取消定时任务需要提供 `timerId`"),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecurringScheduleKindRule {
    pub alias: &'static str,
}

// @table:protocols object=RecurringScheduleKind module=tool-action
pub const RECURRING_SCHEDULE_KIND_TABLE: &[RecurringScheduleKindRule] = &[
    RecurringScheduleKindRule { alias: "interval" },
    RecurringScheduleKindRule { alias: "daily" },
    RecurringScheduleKindRule { alias: "cron" },
    RecurringScheduleKindRule { alias: "fixed_time" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDeliverAction {
    Send,
    List,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileDeliverActionRule {
    pub wire_action: &'static str,
    pub action: FileDeliverAction,
    pub required_arg_aliases: &'static [&'static str],
    pub missing_arg_error: Option<&'static str>,
}

impl ToolActionRule for FileDeliverActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=FileDeliverAction module=tool-action
pub const FILE_DELIVER_ACTION_TABLE: &[FileDeliverActionRule] = &[
    FileDeliverActionRule {
        wire_action: "send",
        action: FileDeliverAction::Send,
        required_arg_aliases: &["path"],
        missing_arg_error: Some("file.deliver action='send' requires `path`"),
    },
    FileDeliverActionRule {
        wire_action: "list",
        action: FileDeliverAction::List,
        required_arg_aliases: &[],
        missing_arg_error: None,
    },
    FileDeliverActionRule {
        wire_action: "status",
        action: FileDeliverAction::Status,
        required_arg_aliases: &["attachmentId", "attachment_id", "id"],
        missing_arg_error: Some("file.deliver action='status' requires `attachmentId`"),
    },
];

fn resolve_tool_action<'a, T: ToolActionRule>(
    rules: &'a [T],
    tool: &str,
    raw: Option<&str>,
) -> Result<&'a T, String> {
    let meta = find_rule(TOOL_ACTION_META_TABLE, |row| row.tool == tool)
        .expect("TOOL_ACTION_META_TABLE tools must be unique")
        .expect("TOOL_ACTION_META_TABLE must define the requested tool");
    let normalized = raw
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase);
    let key = normalized.as_deref().unwrap_or(meta.default_wire_action);
    find_rule(rules, |row| row.wire_action() == key)
        .expect("tool action tables must have unique wire actions")
        .ok_or_else(|| {
            parse_gate::render_template(meta.unsupported_template, &[("raw", raw.unwrap_or(""))])
                .expect("static tool action error templates have unique placeholders")
        })
}

pub fn resolve_timer_schedule_action(
    raw: Option<&str>,
) -> Result<&'static TimerScheduleActionRule, String> {
    resolve_tool_action(TIMER_SCHEDULE_ACTION_TABLE, "timer.schedule", raw)
}

pub fn resolve_file_deliver_action(
    raw: Option<&str>,
) -> Result<&'static FileDeliverActionRule, String> {
    resolve_tool_action(FILE_DELIVER_ACTION_TABLE, "file.deliver", raw)
}

pub fn is_recurring_schedule_kind(raw: Option<&str>) -> bool {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    let key = raw.to_ascii_lowercase();
    find_rule(RECURRING_SCHEDULE_KIND_TABLE, |rule| rule.alias == key)
        .expect("RECURRING_SCHEDULE_KIND_TABLE aliases must be unique")
        .is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZtermFileHubAction {
    Config,
    List,
    Put,
    Pull,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZtermFileHubActionRule {
    pub wire_action: &'static str,
    pub action: ZtermFileHubAction,
    pub requires_path: bool,
    pub requires_item_id: bool,
    pub missing_error: Option<&'static str>,
}

impl ToolActionRule for ZtermFileHubActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=ZtermFileHubAction module=tool-action
pub const ZTERM_FILE_HUB_ACTION_TABLE: &[ZtermFileHubActionRule] = &[
    ZtermFileHubActionRule {
        wire_action: "config",
        action: ZtermFileHubAction::Config,
        requires_path: false,
        requires_item_id: false,
        missing_error: None,
    },
    ZtermFileHubActionRule {
        wire_action: "list",
        action: ZtermFileHubAction::List,
        requires_path: false,
        requires_item_id: false,
        missing_error: None,
    },
    ZtermFileHubActionRule {
        wire_action: "put",
        action: ZtermFileHubAction::Put,
        requires_path: true,
        requires_item_id: false,
        missing_error: Some("file.hub put requires `path`"),
    },
    ZtermFileHubActionRule {
        wire_action: "upload",
        action: ZtermFileHubAction::Put,
        requires_path: true,
        requires_item_id: false,
        missing_error: Some("file.hub put requires `path`"),
    },
    ZtermFileHubActionRule {
        wire_action: "pull",
        action: ZtermFileHubAction::Pull,
        requires_path: false,
        requires_item_id: true,
        missing_error: Some("file.hub pull requires `itemId`"),
    },
    ZtermFileHubActionRule {
        wire_action: "download",
        action: ZtermFileHubAction::Pull,
        requires_path: false,
        requires_item_id: true,
        missing_error: Some("file.hub pull requires `itemId`"),
    },
    ZtermFileHubActionRule {
        wire_action: "delete",
        action: ZtermFileHubAction::Delete,
        requires_path: false,
        requires_item_id: true,
        missing_error: Some("file.hub delete requires `itemId`"),
    },
    ZtermFileHubActionRule {
        wire_action: "rm",
        action: ZtermFileHubAction::Delete,
        requires_path: false,
        requires_item_id: true,
        missing_error: Some("file.hub delete requires `itemId`"),
    },
    ZtermFileHubActionRule {
        wire_action: "remove",
        action: ZtermFileHubAction::Delete,
        requires_path: false,
        requires_item_id: true,
        missing_error: Some("file.hub delete requires `itemId`"),
    },
];

pub fn resolve_zterm_file_hub_action(raw: &str) -> Result<&'static ZtermFileHubActionRule, String> {
    let key = raw.trim().to_ascii_lowercase();
    find_rule(ZTERM_FILE_HUB_ACTION_TABLE, |row| row.wire_action() == key)
        .expect("ZTERM_FILE_HUB_ACTION_TABLE aliases must be unique")
        .ok_or_else(|| {
            format!("不支持的 file.hub action: `{key}`（可选 config|list|put|pull|delete）")
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZtermSyncAction {
    Publish,
    Pull,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZtermSyncActionRule {
    pub wire_action: &'static str,
    pub action: ZtermSyncAction,
    pub cli_subcommand: &'static str,
    pub source_flag: Option<&'static str>,
    pub target_flag: Option<&'static str>,
    pub requires_target: bool,
    pub target_fallback_source: bool,
    pub channel_flag: Option<&'static str>,
    pub exclude_flag: Option<&'static str>,
    pub preserve_flag: Option<&'static str>,
    pub missing_source_error: Option<&'static str>,
    pub missing_target_error: Option<&'static str>,
}

impl ToolActionRule for ZtermSyncActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=ZtermSyncAction module=tool-action
pub const ZTERM_SYNC_ACTION_TABLE: &[ZtermSyncActionRule] = &[
    ZtermSyncActionRule {
        wire_action: "publish",
        action: ZtermSyncAction::Publish,
        cli_subcommand: "publish",
        source_flag: Some("--source"),
        target_flag: Some("--target"),
        requires_target: true,
        target_fallback_source: false,
        channel_flag: Some("--name"),
        exclude_flag: Some("--exclude"),
        preserve_flag: None,
        missing_source_error: Some("file.sync publish requires `source`"),
        missing_target_error: Some("file.sync publish requires `target`"),
    },
    ZtermSyncActionRule {
        wire_action: "pull",
        action: ZtermSyncAction::Pull,
        cli_subcommand: "pull",
        source_flag: Some("--source"),
        target_flag: Some("--dest"),
        requires_target: true,
        target_fallback_source: false,
        channel_flag: Some("--name"),
        exclude_flag: None,
        preserve_flag: Some("--preserve"),
        missing_source_error: Some("file.sync pull requires `source`"),
        missing_target_error: Some("file.sync pull requires `target` (`--dest`)"),
    },
    ZtermSyncActionRule {
        wire_action: "status",
        action: ZtermSyncAction::Status,
        cli_subcommand: "status",
        source_flag: None,
        target_flag: Some("--dest"),
        requires_target: false,
        target_fallback_source: true,
        channel_flag: None,
        exclude_flag: None,
        preserve_flag: None,
        missing_source_error: None,
        missing_target_error: None,
    },
];

pub fn resolve_zterm_sync_action(raw: &str) -> Result<&'static ZtermSyncActionRule, String> {
    let key = raw.trim().to_ascii_lowercase();
    find_rule(ZTERM_SYNC_ACTION_TABLE, |row| row.wire_action() == key)
        .expect("ZTERM_SYNC_ACTION_TABLE aliases must be unique")
        .ok_or_else(|| {
            format!("不支持的 file.sync action: `{key}`（可选 publish|pull|status）")
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotOverrideTelemetryAction {
    Summary,
    Samples,
    AuditWatched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotOverrideTelemetryActionRule {
    pub wire_action: &'static str,
    pub action: HotOverrideTelemetryAction,
    pub requires_kind: bool,
    pub requires_id: bool,
    pub missing_kind_error: Option<&'static str>,
    pub missing_id_error: Option<&'static str>,
}

impl ToolActionRule for HotOverrideTelemetryActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=HotOverrideTelemetryAction module=tool-action
pub const HOT_OVERRIDE_TELEMETRY_ACTION_TABLE: &[HotOverrideTelemetryActionRule] = &[
    HotOverrideTelemetryActionRule {
        wire_action: "summary",
        action: HotOverrideTelemetryAction::Summary,
        requires_kind: true,
        requires_id: true,
        missing_kind_error: Some("action='summary' requires `kind`"),
        missing_id_error: Some("action='summary' requires `id`"),
    },
    HotOverrideTelemetryActionRule {
        wire_action: "samples",
        action: HotOverrideTelemetryAction::Samples,
        requires_kind: false,
        requires_id: false,
        missing_kind_error: None,
        missing_id_error: None,
    },
    HotOverrideTelemetryActionRule {
        wire_action: "audit_watched",
        action: HotOverrideTelemetryAction::AuditWatched,
        requires_kind: false,
        requires_id: false,
        missing_kind_error: None,
        missing_id_error: None,
    },
];

pub fn resolve_hot_override_telemetry_action(
    raw: &str,
) -> Result<&'static HotOverrideTelemetryActionRule, String> {
    let key = raw.trim().to_ascii_lowercase();
    find_rule(HOT_OVERRIDE_TELEMETRY_ACTION_TABLE, |row| row.wire_action() == key)
        .expect("HOT_OVERRIDE_TELEMETRY_ACTION_TABLE aliases must be unique")
        .ok_or_else(|| format!("unsupported telemetry action `{key}`"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotOverrideManageAction {
    List,
    Inspect,
    StageCandidate,
    Activate,
    DryRun,
    StageAndActivate,
    Rollback,
    Disable,
    WatchAdd,
    WatchRemove,
    WatchList,
    ExportGraduation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotOverrideManageActionRule {
    pub wire_action: &'static str,
    pub action: HotOverrideManageAction,
    pub requires_kind: bool,
    pub requires_id: bool,
}

impl ToolActionRule for HotOverrideManageActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=HotOverrideManageAction module=tool-action
pub const HOT_OVERRIDE_MANAGE_ACTION_TABLE: &[HotOverrideManageActionRule] = &[
    HotOverrideManageActionRule { wire_action: "list", action: HotOverrideManageAction::List, requires_kind: false, requires_id: false },
    HotOverrideManageActionRule { wire_action: "inspect", action: HotOverrideManageAction::Inspect, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "stage_candidate", action: HotOverrideManageAction::StageCandidate, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "activate", action: HotOverrideManageAction::Activate, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "dry_run", action: HotOverrideManageAction::DryRun, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "stage_and_activate", action: HotOverrideManageAction::StageAndActivate, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "rollback", action: HotOverrideManageAction::Rollback, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "disable", action: HotOverrideManageAction::Disable, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "watch_add", action: HotOverrideManageAction::WatchAdd, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "watch_remove", action: HotOverrideManageAction::WatchRemove, requires_kind: true, requires_id: true },
    HotOverrideManageActionRule { wire_action: "watch_list", action: HotOverrideManageAction::WatchList, requires_kind: false, requires_id: false },
    HotOverrideManageActionRule { wire_action: "export_graduation", action: HotOverrideManageAction::ExportGraduation, requires_kind: true, requires_id: true },
];

pub fn resolve_hot_override_manage_action(
    raw: &str,
) -> Result<&'static HotOverrideManageActionRule, String> {
    let key = raw.trim().to_ascii_lowercase();
    find_rule(HOT_OVERRIDE_MANAGE_ACTION_TABLE, |row| row.wire_action() == key)
        .expect("HOT_OVERRIDE_MANAGE_ACTION_TABLE aliases must be unique")
        .ok_or_else(|| format!("unsupported hot_override action `{key}`"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TechMasterEvolutionInspectAction {
    Status,
    History,
    Diff,
    Traces,
    Retrospectives,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TechMasterEvolutionInspectActionRule {
    pub wire_action: &'static str,
    pub action: TechMasterEvolutionInspectAction,
}

impl ToolActionRule for TechMasterEvolutionInspectActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=TechMasterEvolutionInspectAction module=tool-action
pub const TECH_MASTER_EVOLUTION_INSPECT_ACTION_TABLE: &[TechMasterEvolutionInspectActionRule] = &[
    TechMasterEvolutionInspectActionRule { wire_action: "status", action: TechMasterEvolutionInspectAction::Status },
    TechMasterEvolutionInspectActionRule { wire_action: "history", action: TechMasterEvolutionInspectAction::History },
    TechMasterEvolutionInspectActionRule { wire_action: "diff", action: TechMasterEvolutionInspectAction::Diff },
    TechMasterEvolutionInspectActionRule { wire_action: "traces", action: TechMasterEvolutionInspectAction::Traces },
    TechMasterEvolutionInspectActionRule { wire_action: "retrospectives", action: TechMasterEvolutionInspectAction::Retrospectives },
];

pub fn resolve_tech_master_evolution_inspect_action(
    raw: &str,
) -> Result<&'static TechMasterEvolutionInspectActionRule, String> {
    find_rule(TECH_MASTER_EVOLUTION_INSPECT_ACTION_TABLE, |row| {
        row.wire_action() == raw
    })
    .expect("TECH_MASTER_EVOLUTION_INSPECT_ACTION_TABLE wire actions must be unique")
    .ok_or_else(|| format!("unsupported action `{raw}`"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TechMasterEvolutionTransitionAction {
    Promote,
    Confirm,
    Rollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TechMasterEvolutionTransitionActionRule {
    pub wire_action: &'static str,
    pub action: TechMasterEvolutionTransitionAction,
}

impl ToolActionRule for TechMasterEvolutionTransitionActionRule {
    fn wire_action(&self) -> &'static str {
        self.wire_action
    }
}

// @table:protocols object=TechMasterEvolutionTransitionAction module=tool-action
pub const TECH_MASTER_EVOLUTION_TRANSITION_ACTION_TABLE: &[TechMasterEvolutionTransitionActionRule] = &[
    TechMasterEvolutionTransitionActionRule { wire_action: "promote", action: TechMasterEvolutionTransitionAction::Promote },
    TechMasterEvolutionTransitionActionRule { wire_action: "confirm", action: TechMasterEvolutionTransitionAction::Confirm },
    TechMasterEvolutionTransitionActionRule { wire_action: "rollback", action: TechMasterEvolutionTransitionAction::Rollback },
];

pub fn resolve_tech_master_evolution_transition_action(
    raw: &str,
) -> Result<&'static TechMasterEvolutionTransitionActionRule, String> {
    find_rule(TECH_MASTER_EVOLUTION_TRANSITION_ACTION_TABLE, |row| {
        row.wire_action() == raw
    })
    .expect("TECH_MASTER_EVOLUTION_TRANSITION_ACTION_TABLE wire actions must be unique")
    .ok_or_else(|| format!("unsupported action `{raw}`"))
}

fn extract_skill_slug_from_read_path(raw_path: &str) -> Vec<String> {
    let norm = raw_path.replace('\\', "/");
    let Some(after) = norm.split("/skills/").nth(1) else {
        return Vec::new();
    };
    let mut parts = after.split('/');
    let Some(slug) = parts.next().map(str::trim) else {
        return Vec::new();
    };
    let Some(file) = parts.next().map(str::trim) else {
        return Vec::new();
    };
    if file == "SKILL.md" && validate_override_slug(slug).is_ok() {
        vec![slug.to_string()]
    } else {
        Vec::new()
    }
}

fn extract_skill_slugs_from_command(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = cmd.to_ascii_lowercase();
    if lower.contains("nn-browser")
        || lower.contains("ego-browser")
        || lower.contains("r.jina.ai")
        || lower.contains("searx")
        || lower.contains("crawl4ai")
        || lower.contains("gh search ")
        || lower.contains("web-search")
    {
        out.push("web-search".to_string());
    }
    if let Some(after) = cmd.split("overrides/skills/").nth(1) {
        if let Some(slug) = after.split(['/', ' ', '\'', '"', '\n']).next() {
            let s = slug.trim();
            if validate_override_slug(s).is_ok() && !out.iter().any(|x| x == s) {
                out.push(s.to_string());
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
pub struct SkillTelemetryToolRule {
    pub tool_name: &'static str,
    pub arg_keys: &'static [&'static str],
    pub extract_slugs: fn(&str) -> Vec<String>,
}

// @table:protocols object=SkillTelemetryTool module=tool-action
pub const SKILL_TELEMETRY_TOOL_TABLE: &[SkillTelemetryToolRule] = &[
    SkillTelemetryToolRule {
        tool_name: "read_file",
        arg_keys: &["path"],
        extract_slugs: extract_skill_slug_from_read_path,
    },
    SkillTelemetryToolRule {
        tool_name: "exec_command",
        arg_keys: &["command", "cmd"],
        extract_slugs: extract_skill_slugs_from_command,
    },
];

pub fn extract_skill_telemetry_slugs(
    tool_name: &str,
    arguments: &BTreeMap<String, Value>,
) -> Vec<String> {
    let Some(rule) = find_rule(SKILL_TELEMETRY_TOOL_TABLE, |row| row.tool_name == tool_name)
        .expect("SKILL_TELEMETRY_TOOL_TABLE tool names must be unique")
    else {
        return Vec::new();
    };
    let Some(raw) = rule
        .arg_keys
        .iter()
        .find_map(|key| arguments.get(*key))
        .and_then(Value::as_str)
    else {
        return Vec::new();
    };
    (rule.extract_slugs)(raw)
}
