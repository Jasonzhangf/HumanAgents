use ha_operators::runtime_policy_tables::{
    message_role_agy_tag, message_role_prompt_tag, parse_delegated_review_verdict_token,
};
use ha_types::MessageRole;

#[test]
fn batch20_message_role_prompt_tags_and_agy_tags_are_table_driven() {
    assert_eq!(message_role_prompt_tag(MessageRole::System), "[SYSTEM]");
    assert_eq!(message_role_prompt_tag(MessageRole::User), "[USER]");
    assert_eq!(message_role_prompt_tag(MessageRole::Assistant), "[ASSISTANT]");
    assert_eq!(message_role_prompt_tag(MessageRole::Tool), "[TOOL]");

    assert_eq!(message_role_agy_tag(MessageRole::System), None);
    assert_eq!(message_role_agy_tag(MessageRole::User), None);
    assert_eq!(message_role_agy_tag(MessageRole::Assistant), Some("[Assistant]"));
    assert_eq!(message_role_agy_tag(MessageRole::Tool), Some("[Tool]"));
}

#[test]
fn batch20_delegated_review_verdict_tokens_are_table_driven() {
    assert_eq!(parse_delegated_review_verdict_token("ok"), Some("ok"));
    assert_eq!(parse_delegated_review_verdict_token(" OK "), Some("ok"));
    assert_eq!(parse_delegated_review_verdict_token("rejected"), Some("rejected"));
    assert_eq!(parse_delegated_review_verdict_token("approved"), None);
}