use ha_config::{builtin_skill_entries, install_builtin_skills, APPROVED_SKILL_UPDATES_MARKER};
use std::path::PathBuf;

fn temp_root(tag: &str) -> PathBuf {
    let base = std::env::var("HUMANAGENT_TEST_TMP_ROOT")
        .unwrap_or_else(|_| "/Volumes/extension/tmp/humanagent".to_string());
    let dir = PathBuf::from(base).join(format!("skill-install-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn repeated_install_keeps_builtin_skills_byte_stable() {
    let root = temp_root("stable");
    for _ in 0..5 {
        install_builtin_skills(&root);
    }
    for (name, body) in builtin_skill_entries() {
        let installed = std::fs::read_to_string(root.join("skills").join(name).join("SKILL.md"))
            .unwrap_or_else(|e| panic!("read installed {name}: {e}"));
        assert_eq!(
            installed,
            format!("{}\n", body.trim_end()),
            "installed builtin skill {name} must stay byte-identical after repeated installs"
        );
        assert!(
            installed.matches(APPROVED_SKILL_UPDATES_MARKER).count() <= 1,
            "installed builtin skill {name} must not accumulate duplicated approved markers"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}
