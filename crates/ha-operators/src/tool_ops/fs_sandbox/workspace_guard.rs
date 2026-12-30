use super::*;
use super::bulk_delete::bulk_delete_refusal;
use super::path_utils::*;
use super::tables::*;
use super::write_scope::*;

/// Enforces project workspace boundary for both file tools and shell commands,
/// driven strictly by `WORKSPACE_BOUNDARY_DECISION_TABLE`.
pub(crate) fn check_workspace_boundary(
    workspace_root: &Path,
    raw: &str,
    sandbox: &SandboxConfig,
    is_write: bool,
) -> Result<PathBuf, String> {
    let expanded = expand_home_token(raw);
    let p = Path::new(&expanded);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    let mode_policy = crate::fsm::lookup_sandbox_mode_policy(sandbox.mode);
    if !mode_policy.catastrophic_host_redline_blocked {
        return Ok(joined);
    }
    let target_canon = canonicalize_or_normalize(&joined);
    let is_sensitive = is_sensitive_credential_path(&target_canon);

    let scope = resolve_write_scope(workspace_root, sandbox)?;
    let matched_protected_root = if is_write && !is_sensitive {
        scope.protected.iter().find(|root| path_starts_with_root(&target_canon, root)).cloned()
    } else { None };
    let allowed_restricted_dirs = scope.restricted;
    let has_restricted_write_dirs = mode_policy.enforce_workspace_path_and_seatbelt
        && !sandbox.restricted_write_dirs.is_empty();
    let in_restricted_write_dirs = has_restricted_write_dirs
        && allowed_restricted_dirs
            .iter()
            .any(|root| path_starts_with_root(&target_canon, root));

    let non_critical_writable_or_exempt = !mode_policy.enforce_workspace_path_and_seatbelt
        || mode_policy.non_critical_paths_writable
        || sandbox.workspace_path_prompt_exempt;
    let roots = if is_write
        && !is_sensitive
        && matched_protected_root.is_none()
        && !has_restricted_write_dirs
        && sandbox.mode != SandboxMode::ReadOnly
        && !non_critical_writable_or_exempt
    {
        writable_roots(workspace_root, sandbox)
    } else {
        Vec::new()
    };
    let in_writable_roots = roots
        .iter()
        .any(|root| path_starts_with_root(&target_canon, root));

    match evaluate_workspace_boundary_table(WorkspaceBoundaryFacts {
        is_unrestricted_mode: false,
        is_sensitive_credential: is_sensitive,
        is_write,
        in_readonly_protected_dir: matched_protected_root.is_some(),
        has_restricted_write_dirs,
        in_restricted_write_dirs,
        is_readonly_mode: sandbox.mode == SandboxMode::ReadOnly,
        non_critical_writable_or_exempt,
        in_writable_roots,
    }) {
        WorkspaceBoundaryVerdict::Allow => Ok(joined),
        WorkspaceBoundaryVerdict::DenyProtectedReadonly => Err(format!(
            "sandbox: write denied to protected read-only path: {} (protected root: {})",
            joined.display(),
            matched_protected_root
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        )),
        WorkspaceBoundaryVerdict::DenyOutsideRestrictedScope => {
            let display_dirs = allowed_restricted_dirs
                .iter()
                .map(|r| r.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "sandbox: write denied outside restricted write scope: {} (allowed write dirs: [{}])",
                joined.display(),
                display_dirs
            ))
        }
        WorkspaceBoundaryVerdict::DenyReadonlyMode => Err(format!(
            "sandbox: path outside workspace (approval required): {}\nWritable roots: [(none — read-only mode)]. Read-only mode denies all writes.",
            joined.display()
        )),
        WorkspaceBoundaryVerdict::DenySensitiveOrOutside => {
            if is_sensitive {
                return Err(format!(
                    "sandbox: path outside workspace (approval required): {}",
                    joined.display()
                ));
            }
            let roots_display = if roots.is_empty() {
                "(none — read-only mode)".to_string()
            } else {
                roots
                    .iter()
                    .map(|r| r.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            Err(format!(
                "sandbox: path outside workspace (approval required): {}\nWritable roots: [{}]. Only the project workspace, pre-approved project folders, $HOME (excluding ~/.ssh, ~/.aws, ~/.gnupg), /tmp, and $TMPDIR are writable by default.",
                joined.display(),
                roots_display
            ))
        }
    }
}

pub(crate) fn is_system_toolchain_or_device_path(p: &str) -> bool {
    appsdk_table_engine::decide(&(FILESYSTEM_PATH_ZONE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
        row.safe_toolchain_or_device_prefix && p.starts_with(row.subtree_prefix)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .is_some()
}

pub(crate) fn shell_command_may_write(cmd: &str) -> bool {
    let effective = crate::tool_ops::safety_guard::strip_heredoc_bodies(cmd);
    let mut without_devnull = effective.clone();
    for tok in DEVNULL_REDIRECT_TOKENS {
        without_devnull = without_devnull.replace(tok, "");
    }
    if without_devnull.contains('>') {
        return true;
    }
    for seg in effective.split([';', '|', '&', '\n']) {
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let Some((bin, _)) = strip_shell_command_wrappers(&tokens) else {
            continue;
        };
        let is_write = appsdk_table_engine::decide(&(SHELL_WRITE_BINARY_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
            row.binaries.contains(&bin.as_str())
                && row
                    .required_flag_substr
                    .is_none_or(|flag| seg.contains(flag))
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .is_some();
        if is_write {
            return true;
        }
    }
    false
}

/// A sandbox refusal: the single message shown to the model plus, when the refusal is about a
/// capability rather than a path, the capability the guard refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellGuardRejection {
    pub message: String,
    pub capability: Option<ha_types::BlockedCapability>,
}

impl ShellGuardRejection {
    pub fn plain(message: String) -> Self {
        Self {
            message,
            capability: None,
        }
    }

    pub(crate) fn path(message: String) -> Self {
        Self::plain(message)
    }

    pub(crate) fn bulk_delete(segment: &str) -> Self {
        Self {
            message: bulk_delete_refusal(segment),
            capability: Some(ha_types::BlockedCapability::BulkDelete),
        }
    }
}

/// Extracts ONLY a clean, valid absolute filesystem path token after a sandbox outside-workspace
/// marker, stripping trailing prose, quotes, parentheses, and CJK/ASCII punctuation (BUG-0100).
pub fn extract_outside_workspace_path(reason: &str) -> Option<String> {
    for marker in [
        "sandbox: path outside workspace (approval required): ",
        "sandbox: path outside workspace: ",
    ] {
        if let Some(idx) = reason.find(marker) {
            let rest = reason[idx + marker.len()..].trim_start();
            let trimmed_lead = rest.trim_start_matches(|c: char| {
                matches!(c, '`' | '\'' | '"' | '“' | '‘' | '「' | '(' | '[')
            });
            let token: String = trimmed_lead
                .chars()
                .take_while(|c| {
                    !c.is_whitespace()
                        && !matches!(
                            c,
                            '`' | '\''
                                | '"'
                                | '”'
                                | '’'
                                | '」'
                                | ','
                                | ';'
                                | '，'
                                | '。'
                                | '；'
                                | '、'
                                | '('
                                | ')'
                                | '（'
                                | '）'
                                | '['
                                | ']'
                                | '<'
                                | '>'
                        )
                })
                .collect();
            let clean = token.trim_end_matches(['.', ':', '：', '!']);
            let looks_abs = clean.starts_with('/')
                || (clean.len() >= 3
                    && clean.as_bytes()[0].is_ascii_alphabetic()
                    && clean.as_bytes()[1] == b':'
                    && matches!(clean.as_bytes()[2], b'\\' | b'/'));
            if looks_abs && clean.len() > 1 && !clean.contains('\n') && !clean.contains('\r') {
                return Some(clean.to_string());
            }
        }
    }
    None
}
