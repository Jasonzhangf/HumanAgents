use super::*;
use super::path_utils::*;

// ---------------------------------------------------------------------------
// 3. Sandbox Operators Consuming the Declarative Tables
// ---------------------------------------------------------------------------

/// Cross-platform single source of truth for writable roots (macOS, Linux/OpenWrt, Windows):
/// - `ReadOnly`: empty (no writes allowed)
/// - `WorkspaceWrite` / `Turbo`: `[workspace_root, extra_allowed_paths..., user_home ($HOME / %USERPROFILE%), /tmp (Unix), $TMPDIR / %TEMP%]`
///   (canonical & deduplicated; sensitive credential paths `.ssh`, `.aws`, `.gnupg` are always blocked).
pub fn writable_roots(workspace_root: &Path, sandbox: &SandboxConfig) -> Vec<PathBuf> {
    if sandbox.mode == SandboxMode::ReadOnly {
        return Vec::new();
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !roots.iter().any(|existing| existing == &p) {
            roots.push(p);
        }
    };
    push_unique(canonicalize_or_normalize(workspace_root));
    for extra in &sandbox.extra_allowed_paths {
        let trimmed = extra.trim();
        if !trimmed.is_empty() {
            push_unique(canonicalize_or_normalize(Path::new(&expand_home_token(trimmed))));
        }
    }
    if let Some(home) = user_home_dir() {
        push_unique(canonicalize_or_normalize(&home));
    }
    #[cfg(unix)]
    {
        push_unique(canonicalize_or_normalize(Path::new("/tmp")));
    }
    push_unique(canonicalize_or_normalize(&std::env::temp_dir()));
    roots
}

pub(crate) struct ResolvedWriteScope {
    pub restricted: Vec<PathBuf>,
    pub protected: Vec<PathBuf>,
}

pub(crate) fn resolve_write_scope(workspace_root: &Path, sandbox: &SandboxConfig) -> Result<ResolvedWriteScope, String> {
    pub(crate) fn resolve(root: &Path, raw: &str, protected: bool, aliases: &[PathBuf]) -> Result<PathBuf, String> {
        use std::path::Component;
        let root = fs::canonicalize(root).map_err(|e| format!("scope root {}: {e}", root.display()))?;
        let expanded = expand_home_token(raw.trim());
        let input = Path::new(&expanded);
        let mut current = if input.is_absolute() { PathBuf::new() } else { root.clone() };
        let mut missing = false;
        for part in input.components() {
            match part {
                Component::Prefix(prefix) => current.push(prefix.as_os_str()),
                Component::RootDir => current.push(part.as_os_str()),
                Component::CurDir => (),
                Component::ParentDir => {
                    if missing || !current.pop() { return Err(format!("scope traversal cannot be verified: {raw}")); }
                }
                Component::Normal(name) => {
                    current.push(name);
                    if missing { continue; }
                    match fs::symlink_metadata(&current) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            let resolved = fs::canonicalize(&current).map_err(|e| format!("scope {}: {e}", current.display()))?;
                            let is_root = resolved == root;
                            let is_root_ancestor = root.starts_with(&resolved) && resolved != root;
                            if !(is_root && !(protected && input.is_relative()) || is_root_ancestor || !protected && aliases.contains(&resolved)) {
                                return Err(format!("unverified scope symlink: {}", current.display()));
                            }
                            current = resolved;
                        }
                        Ok(_) => (),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing = true,
                        Err(e) => return Err(format!("scope {}: {e}", current.display())),
                    }
                }
            }
        }
        Ok(current)
    }
    let mut restricted = Vec::new();
    let mut unresolved = Vec::new();
    for raw in sandbox.restricted_write_dirs.iter().filter(|s| !s.trim().is_empty()) {
        match resolve(workspace_root, raw, false, &[]) {
            Ok(path) => { if !restricted.contains(&path) { restricted.push(path); } },
            Err(_) => unresolved.push(raw),
        }
    }
    for raw in unresolved {
        let path = resolve(workspace_root, raw, false, &restricted)?;
        if !restricted.contains(&path) { restricted.push(path); }
    }
    let protected = sandbox.readonly_protected_dirs.iter().filter(|s| !s.trim().is_empty())
        .map(|s| resolve(workspace_root, s, true, &[])).collect::<Result<Vec<_>, _>>()?;
    Ok(ResolvedWriteScope { restricted, protected })
}
