//! F-09 blackbox: every `@table:decisions` PDP table declaration has at least one consumer.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn table_ident_in(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix("pub const ").or_else(|| trimmed.strip_prefix("pub static "))?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if !name.ends_with("_TABLE") || name.len() <= "_TABLE".len() {
        return None;
    }
    let after = &rest[name.len()..];
    after.trim_start().starts_with(':').then_some(name)
}

#[test]
fn every_declared_decision_table_has_a_consumer() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let crates_dir = repo_root.join("crates");
    let mut files = Vec::new();
    collect_rs(&crates_dir, &mut files);
    files.sort();

    let sources: Vec<(PathBuf, String)> = files
        .into_iter()
        .filter(|p| {
            let rel = p.to_string_lossy();
            !rel.contains("/tests/") && !rel.contains("/src/bin/")
        })
        .filter_map(|p| fs::read_to_string(&p).ok().map(|s| (p, s)))
        .collect();

    let mut declared: Vec<(String, PathBuf, usize)> = Vec::new();
    for (path, src) in &sources {
        let lines: Vec<&str> = src.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            if !line.contains("@table:decisions") {
                continue;
            }
            let end = (idx + 25).min(lines.len());
            for (offset, cand) in lines[idx..end].iter().enumerate() {
                if let Some(ident) = table_ident_in(cand) {
                    declared.push((ident, path.clone(), idx + offset));
                    break;
                }
            }
        }
    }
    assert!(!declared.is_empty(), "expected @table:decisions declarations to be found");

    let mut orphaned = BTreeSet::new();
    for (ident, decl_path, decl_line) in &declared {
        let mut consumers = 0usize;
        for (path, src) in &sources {
            for (idx, line) in src.lines().enumerate() {
                if path == decl_path && idx == *decl_line {
                    continue;
                }
                if line.trim_start().starts_with("//") {
                    continue;
                }
                if line.contains(ident.as_str()) {
                    consumers += 1;
                }
            }
        }
        if consumers == 0 {
            let rel = decl_path
                .strip_prefix(&repo_root)
                .unwrap_or(decl_path)
                .to_string_lossy()
                .replace('\\', "/");
            orphaned.insert(format!("{ident} ({rel})"));
        }
    }
    assert!(
        orphaned.is_empty(),
        "orphan @table:decisions tables without any consumer: {:?}",
        orphaned
    );
}
