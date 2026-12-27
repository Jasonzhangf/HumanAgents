use ha_config::{builtin_skill_entries, install_builtin_skills};
use std::path::PathBuf;

fn remove_dir_if_exists(dir: &std::path::Path) {
    if let Err(err) = std::fs::remove_dir_all(dir) {
        if err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("cleanup {} failed: {err}", dir.display());
        }
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let base = std::env::var("HUMANAGENT_TEST_TMP_ROOT")
        .unwrap_or_else(|_| "/Volumes/extension/tmp/humanagent".to_string());
    let dir = PathBuf::from(base).join(format!("skill-install-{tag}-{}", std::process::id()));
    remove_dir_if_exists(&dir);
    dir
}

#[test]
fn repeated_install_overwrites_stale_skills_and_stays_byte_stable() {
    let root = temp_root("stable");
    let stale_dir = root.join("skills").join("fsm-operator-architecture");
    std::fs::create_dir_all(&stale_dir).expect("create stale skill dir");
    std::fs::write(
        stale_dir.join("SKILL.md"),
        "---\nname: fsm-operator-architecture\n---\nstale\n\n<!-- ha:approved-erp-updates -->\nlegacy noise\n",
    )
    .expect("seed stale skill");

    for _ in 0..5 {
        install_builtin_skills(&root);
    }
    for (name, body) in builtin_skill_entries() {
        let installed = std::fs::read_to_string(root.join("skills").join(name).join("SKILL.md"))
            .unwrap_or_else(|e| panic!("read installed {name}: {e}"));
        assert_eq!(
            installed,
            format!("{}\n", body.trim_end()),
            "installed builtin skill {name} must stay byte-identical and overwrite stale copies"
        );
        assert!(
            !installed.contains("<!-- ha:approved-erp-updates -->"),
            "installed builtin skill {name} must not contain legacy approved-erp-updates marker"
        );
    }
    remove_dir_if_exists(&root);
}
