//! Declarative wire-action routing tables for kernel tool entry points.
//! Runtime handlers keep only IO binding and mechanical dispatch after lookup.

use appsdk_table_engine::find_rule;
use pipeline_runtime::operators::parse_gate;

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
