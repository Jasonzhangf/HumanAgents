use ha_operators::checkpoint_tree_op::workspace_diff_status_for;
use ha_operators::intake_op::{
    session_slash_command_rule_for_chat, session_slash_command_rule_for_session,
    SessionSlashCommandKind,
};
use ha_operators::qqbot_op::{qqbot_slash_command_for_kind, QqSlashCommandKind};
use ha_types::{ChatSlashCommandKind, QqbotSlashCommand};
use pipeline_runtime::operators::fold::KeyedDiffKind;

#[test]
fn batch24_workspace_diff_status_mapping_is_table_driven() {
    assert_eq!(workspace_diff_status_for(KeyedDiffKind::Removed, false), "R");
    assert_eq!(workspace_diff_status_for(KeyedDiffKind::Removed, true), "R");
    assert_eq!(workspace_diff_status_for(KeyedDiffKind::Added, false), "A");
    assert_eq!(workspace_diff_status_for(KeyedDiffKind::Added, true), "D");
    assert_eq!(workspace_diff_status_for(KeyedDiffKind::Modified, false), "M");
    assert_eq!(workspace_diff_status_for(KeyedDiffKind::Modified, true), "D");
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