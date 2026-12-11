use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[path = "src/prompt_table.rs"]
mod prompt_table;

use prompt_table::{
    PromptToolCategory, PROMPT_ITEM_TABLE, PROMPT_ROLE_COMPOSITION_TABLE,
    SKILL_ROLE_VARIANT_TABLE,
};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let compiled_dir = out_dir.join("compiled_prompts");
    fs::create_dir_all(&compiled_dir).expect("create compiled_prompts dir");

    println!("cargo:rerun-if-changed=src/prompt_table.rs");

    let mut item_map = BTreeMap::new();
    for item in PROMPT_ITEM_TABLE {
        let abs = manifest_dir.join(item.rel_path);
        println!("cargo:rerun-if-changed={}", item.rel_path);
        let content = fs::read_to_string(&abs).unwrap_or_else(|err| {
            panic!(
                "prompt item `{}` missing at {}: {err}",
                item.id,
                abs.display()
            )
        });
        assert!(
            !content.trim().is_empty(),
            "prompt item `{}` at {} must not be empty",
            item.id,
            abs.display()
        );
        if item_map.insert(item.id, content).is_some() {
            panic!("duplicate prompt item id `{}` in PROMPT_ITEM_TABLE", item.id);
        }
    }

    for variant in SKILL_ROLE_VARIANT_TABLE {
        let abs = manifest_dir.join(variant.rel_path);
        println!("cargo:rerun-if-changed={}", variant.rel_path);
        assert!(
            abs.exists(),
            "skill role variant `{}` ({}) missing at {}",
            variant.skill_name,
            variant.role_id,
            abs.display()
        );
    }

    let mut seen_roles = BTreeSet::new();
    for role in PROMPT_ROLE_COMPOSITION_TABLE {
        assert!(
            seen_roles.insert(role.role_id),
            "duplicate role_id `{}` in PROMPT_ROLE_COMPOSITION_TABLE",
            role.role_id
        );
        let has_human_channel = role
            .tool_categories
            .contains(&PromptToolCategory::HumanChannel);
        let has_human_rel = role.item_ids.contains(&"user_relation_explicit_ceo");
        let has_isolated_rel = role.item_ids.contains(&"user_relation_isolated");
        if has_human_channel {
            assert!(
                has_human_rel && !has_isolated_rel,
                "role `{}` exposes HumanChannel so it must include `user_relation_explicit_ceo` and exclude `user_relation_isolated`",
                role.role_id
            );
        } else {
            assert!(
                !has_human_rel && has_isolated_rel,
                "role `{}` has no HumanChannel so it must include `user_relation_isolated` and exclude `user_relation_explicit_ceo`",
                role.role_id
            );
        }

        let mut parts = Vec::new();
        for item_id in role.item_ids {
            let body = item_map.get(item_id).unwrap_or_else(|| {
                panic!(
                    "role `{}` references unknown prompt item `{}`",
                    role.role_id, item_id
                )
            });
            parts.push(body.trim().to_string());
        }
        // Keep metadata footer at the end so all roles share the exact invariant prefix bytes
        // for optimal KV-cache hit rates.
        parts.push(format!(
            "<!-- compiled-prompt: role={} title=\"{}\" items=[{}] skills=[{}] -->",
            role.role_id,
            role.title,
            role.item_ids.join(","),
            role.routed_skills.join(",")
        ));
        let compiled_md = parts.join("\n\n") + "\n";
        write_if_changed(&compiled_dir.join(role.compiled_filename), &compiled_md);
    }
}

fn write_if_changed(path: &Path, content: &str) {
    if let Ok(existing) = fs::read_to_string(path) {
        if existing == content {
            return;
        }
    }
    fs::write(path, content).unwrap_or_else(|err| {
        panic!("failed writing compiled prompt {}: {err}", path.display());
    });
}
