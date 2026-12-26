use super::*;
pub(crate) fn path_mtime_nanos(p: &Path) -> Option<u128> {
    fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
}

/// Resolves the canonical main repository root for `dir` when it lies inside a Git
/// repository (main working tree or linked `git worktree`). Returns `None` if no `.git`
/// marker is found along `dir`'s ancestors.
pub fn resolve_git_main_repo_root(dir: &Path) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        let dot_git = ancestor.join(".git");
        if dot_git.is_dir() {
            return Some(fs::canonicalize(ancestor).unwrap_or_else(|_| ancestor.to_path_buf()));
        }
        if dot_git.is_file() {
            let raw = fs::read_to_string(&dot_git).ok()?;
            let gitdir_line = raw
                .lines()
                .find_map(|line| line.trim().strip_prefix("gitdir:"))?
                .trim();
            let gitdir_raw = Path::new(gitdir_line);
            let gitdir_abs = if gitdir_raw.is_absolute() {
                gitdir_raw.to_path_buf()
            } else {
                ancestor.join(gitdir_raw)
            };
            let gitdir_canon = fs::canonicalize(&gitdir_abs).unwrap_or(gitdir_abs);
            let commondir_path = gitdir_canon.join("commondir");
            if let Ok(common_raw) = fs::read_to_string(&commondir_path) {
                let trimmed = common_raw.trim();
                if !trimmed.is_empty() {
                    let common_p = Path::new(trimmed);
                    let common_abs = if common_p.is_absolute() {
                        common_p.to_path_buf()
                    } else {
                        gitdir_canon.join(common_p)
                    };
                    let common_canon = fs::canonicalize(&common_abs).unwrap_or(common_abs);
                    if let Some(main_root) = common_canon.parent() {
                        return Some(main_root.to_path_buf());
                    }
                }
            }
            // Fallback when `commondir` is absent: `<main>/.git/worktrees/<name>`.
            let mut cur: Option<&Path> = Some(gitdir_canon.as_path());
            while let Some(p) = cur {
                if p.file_name().and_then(|n| n.to_str()) == Some("worktrees") {
                    if let Some(dot_git_dir) = p.parent() {
                        if let Some(main_root) = dot_git_dir.parent() {
                            return Some(main_root.to_path_buf());
                        }
                    }
                }
                cur = p.parent();
            }
            return Some(fs::canonicalize(ancestor).unwrap_or_else(|_| ancestor.to_path_buf()));
        }
    }
    None
}

/// Discovers all registered linked Git worktree roots belonging to `ws_root` by reading
/// `<git_common_dir>/worktrees/*/gitdir` directly, memoized by `(.git mtime, worktrees mtime)`.
pub fn discover_linked_git_worktree_roots(ws_root: &Path) -> Vec<String> {
    type WorktreeCacheEntry = (Option<u128>, Option<u128>, Vec<String>);
    static WORKTREE_CACHE: std::sync::OnceLock<
        std::sync::RwLock<std::collections::HashMap<PathBuf, WorktreeCacheEntry>>,
    > = std::sync::OnceLock::new();

    let dot_git = ws_root.join(".git");
    let dot_git_meta = fs::metadata(&dot_git).ok();
    let Some(ref meta) = dot_git_meta else {
        return Vec::new();
    };
    let dot_git_mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());

    if meta.is_dir() {
        let worktrees_mtime = path_mtime_nanos(&dot_git.join("worktrees"));
        let cache = WORKTREE_CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()));
        if let Ok(guard) = cache.read() {
            if let Some((m1, m2, cached)) = guard.get(ws_root) {
                if *m1 == dot_git_mtime && *m2 == worktrees_mtime {
                    return cached.clone();
                }
            }
        }
    }

    let mut out: Vec<String> = Vec::new();
    let git_common_dir = if meta.is_dir() {
        dot_git
    } else if meta.is_file() {
        let Ok(raw) = fs::read_to_string(&dot_git) else {
            return out;
        };
        let Some(gd_str) = raw.lines().find_map(|l| l.trim().strip_prefix("gitdir:")) else {
            return out;
        };
        let gd_path = Path::new(gd_str.trim());
        let resolved_gd = if gd_path.is_absolute() {
            gd_path.to_path_buf()
        } else {
            ws_root.join(gd_path)
        };
        let common = resolved_gd
            .parent()
            .and_then(|p| p.parent())
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some(".git"))
            .map(Path::to_path_buf)
            .unwrap_or(resolved_gd);
        if let Some(main_root) = common.parent().filter(|p| p.is_dir()) {
            let main_str = fs::canonicalize(main_root)
                .unwrap_or_else(|_| main_root.to_path_buf())
                .to_string_lossy()
                .to_string();
            out.push(main_str);
        }
        common
    } else {
        return out;
    };

    let worktrees_dir = git_common_dir.join("worktrees");
    let worktrees_mtime = path_mtime_nanos(&worktrees_dir);
    if meta.is_file() {
        let cache = WORKTREE_CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()));
        if let Ok(guard) = cache.read() {
            if let Some((m1, m2, cached)) = guard.get(ws_root) {
                if *m1 == dot_git_mtime && *m2 == worktrees_mtime {
                    return cached.clone();
                }
            }
        }
    }
    if let Ok(entries) = fs::read_dir(&worktrees_dir) {
        for entry in entries.flatten() {
            let gitdir_file = entry.path().join("gitdir");
            let Ok(raw) = fs::read_to_string(&gitdir_file) else {
                continue;
            };
            let line = raw.lines().next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let wt_git = Path::new(line);
            let wt_root = if wt_git.file_name().and_then(|n| n.to_str()) == Some(".git") {
                wt_git.parent()
            } else {
                Some(wt_git)
            };
            let Some(root_dir) = wt_root.filter(|p| p.is_dir()) else {
                continue;
            };
            let canon = fs::canonicalize(root_dir)
                .unwrap_or_else(|_| root_dir.to_path_buf())
                .to_string_lossy()
                .to_string();
            if !out.iter().any(|x| x == &canon) {
                out.push(canon);
            }
        }
    }
    let cache = WORKTREE_CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()));
    if let Ok(mut guard) = cache.write() {
        guard.insert(ws_root.to_path_buf(), (dot_git_mtime, worktrees_mtime, out.clone()));
    }
    out
}

/// Builds a concise line-level diff (`+line` / `-line`) trimming common prefix and suffix lines.
pub fn build_line_diff(path: &str, before: &str, after: &str) -> FileChangeRecord {
    crate::tool_ops::shell_snapshot::byte_record(path, Some(before.as_bytes()), Some(after.as_bytes()))
}

pub(crate) fn text_diff(path: &str, before: &str, after: &str) -> FileChangeRecord {
    let old_lines: Vec<&str> = if before.is_empty() {
        Vec::new()
    } else {
        before.lines().collect()
    };
    let new_lines: Vec<&str> = if after.is_empty() {
        Vec::new()
    } else {
        after.lines().collect()
    };

    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (old_lines.len() - prefix)
        && suffix < (new_lines.len() - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];
    let removed = old_mid.len();
    let added = new_mid.len();

    let ctx_start = prefix.saturating_sub(2);
    let suf_start = old_lines.len() - suffix;
    let suf_end = (suf_start + 2).min(old_lines.len());
    let old_hunk_count = (prefix - ctx_start) + removed + (suf_end - suf_start);
    let new_hunk_count = (prefix - ctx_start) + added + (suf_end - suf_start);
    let hunk_start = ctx_start + 1;
    let mut diff_lines: Vec<String> = vec![
        format!("--- {path}"),
        format!("+++ {path}"),
        format!("@@ -{hunk_start},{old_hunk_count} +{hunk_start},{new_hunk_count} @@"),
    ];
    for line in &old_lines[ctx_start..prefix] {
        diff_lines.push(format!(" {line}"));
    }
    for line in old_mid {
        diff_lines.push(format!("- {line}"));
    }
    for line in new_mid {
        diff_lines.push(format!("+ {line}"));
    }
    for line in &old_lines[suf_start..suf_end] {
        diff_lines.push(format!(" {line}"));
    }

    FileChangeRecord {
        path: path.to_string(),
        added,
        removed,
        diff: Some(diff_lines.join("\n")),
        byte_evidence: None,
    }
}
