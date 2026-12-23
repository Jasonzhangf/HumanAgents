use ha_operators::intake_op::{
    session_slash_command_rule_for_chat, session_slash_command_rule_for_session,
    SessionSlashCommandKind,
};
use ha_operators::qqbot_op::{qqbot_slash_command_for_kind, QqSlashCommandKind};
use ha_types::{ChatSlashCommandKind, QqbotSlashCommand};
use pipeline_runtime::operators::fold::{keyed_diff_status_letter, KeyedDiffKind};

#[test]
fn batch24_workspace_diff_status_mapping_is_table_driven() {
    assert_eq!(keyed_diff_status_letter(KeyedDiffKind::Removed, false), Ok("R"));
    assert_eq!(keyed_diff_status_letter(KeyedDiffKind::Removed, true), Ok("R"));
    assert_eq!(keyed_diff_status_letter(KeyedDiffKind::Added, false), Ok("A"));
    assert_eq!(keyed_diff_status_letter(KeyedDiffKind::Added, true), Ok("D"));
    assert_eq!(keyed_diff_status_letter(KeyedDiffKind::Modified, false), Ok("M"));
    assert_eq!(keyed_diff_status_letter(KeyedDiffKind::Modified, true), Ok("D"));
}

#[test]
fn batch24_session_slash_command_mapping_is_table_driven() {
    let compact = session_slash_command_rule_for_session(SessionSlashCommandKind::Compact);
    assert_eq!(compact.chat_kind, ChatSlashCommandKind::Compact);
    assert_eq!(compact.command, "compact");

    let reverse = session_slash_command_rule_for_chat(ChatSlashCommandKind::Side);
    assert_eq!(reverse.kind, SessionSlashCommandKind::Side);
    assert_eq!(reverse.command, "side");

    assert_eq!(
        session_slash_command_rule_for_chat(ChatSlashCommandKind::Clear).kind,
        SessionSlashCommandKind::Clear
    );
    assert_eq!(
        session_slash_command_rule_for_session(SessionSlashCommandKind::New).chat_kind,
        ChatSlashCommandKind::New
    );
}

#[test]
fn batch24_qq_slash_command_mapping_is_table_driven() {
    assert_eq!(
        qqbot_slash_command_for_kind(QqSlashCommandKind::ListTargets),
        QqbotSlashCommand::ListTargets
    );
    assert_eq!(
        qqbot_slash_command_for_kind(QqSlashCommandKind::Status),
        QqbotSlashCommand::Status
    );
    assert_eq!(
        qqbot_slash_command_for_kind(QqSlashCommandKind::Help),
        QqbotSlashCommand::Help
    );
}