use std::path::Path;

use ha_config::PROMPT_ITEM_TABLE;

#[test]
fn builtin_prompt_items_do_not_reference_deprecated_chat_reply() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for item in PROMPT_ITEM_TABLE {
        let path = manifest_dir.join(item.rel_path);
        let content = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read prompt item {}: {err}", path.display()));
        assert!(
            !content.contains("chat.reply"),
            "prompt item `{}` ({}) still references deprecated `chat.reply`; use `user.reply` instead",
            item.id,
            item.rel_path
        );
    }

    let items_dir = manifest_dir.join("prompts/items");
    let entries = std::fs::read_dir(&items_dir)
        .unwrap_or_else(|err| panic!("failed to list {}: {err}", items_dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|s| s.to_str()) == Some("md") {
            let content = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
            assert!(
                !content.contains("chat.reply"),
                "prompt file {} still references deprecated `chat.reply`; use `user.reply` instead",
                path.display()
            );
        }
    }

    for id in ["role_ceo", "user_relation_explicit_ceo"] {
        let item = PROMPT_ITEM_TABLE
            .iter()
            .find(|i| i.id == id)
            .unwrap_or_else(|| panic!("missing prompt item `{id}`"));
        let content = std::fs::read_to_string(manifest_dir.join(item.rel_path))
            .expect("read prompt item");
        assert!(
            content.contains("user.reply"),
            "prompt item `{id}` should reference `user.reply`"
        );
    }
}
