// @evolution:slow-bedrock
use crate::subjects::s5_turn_context_plan::context_op::*;

pub(crate) fn is_executable_browser_file(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn probe_local_browser_capabilities_with_env(
    home: Option<&std::path::Path>,
    path_env: Option<&std::ffi::OsStr>,
) -> LocalBrowserCapabilities {
    let mut caps = LocalBrowserCapabilities::default();
    let resolve_candidate = |loc: LocalBrowserProbeLocation| -> Option<String> {
        match loc {
            LocalBrowserProbeLocation::HomeRelative(rel) => {
                let candidate = home?.join(rel);
                is_executable_browser_file(&candidate).then(|| candidate.display().to_string())
            }
            LocalBrowserProbeLocation::Absolute(abs) => {
                let candidate = std::path::Path::new(abs);
                is_executable_browser_file(candidate).then(|| candidate.display().to_string())
            }
            LocalBrowserProbeLocation::PathBinary(bin) => {
                let raw = path_env?;
                for dir in std::env::split_paths(raw) {
                    let candidate = dir.join(bin);
                    if is_executable_browser_file(&candidate) {
                        return Some(candidate.display().to_string());
                    }
                }
                None
            }
        }
    };

    for row in LOCAL_BROWSER_PROBE_CANDIDATE_TABLE {
        let slot = match row.0 {
            LocalBrowserProbeKind::NnBrowser => &mut caps.nn_browser_bin,
            LocalBrowserProbeKind::EgoBrowser => &mut caps.ego_browser_bin,
            LocalBrowserProbeKind::SystemChrome => &mut caps.system_chrome_bin,
        };
        if slot.is_some() {
            continue;
        }
        if let Some(found) = resolve_candidate(row.1) {
            *slot = Some(found);
        }
    }

    if let Some(h) = home {
        let ego_cfg = h.join(".nn-node").join("nn-browser-ego.json");
        if let Ok(raw) = std::fs::read_to_string(&ego_cfg) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                caps.nn_browser_ego_profile_alias = val
                    .get("alias")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
            }
        }
    }

    caps
}

pub fn probe_local_browser_capabilities() -> LocalBrowserCapabilities {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(std::path::PathBuf::from);
    let path_env = std::env::var_os("PATH");
    probe_local_browser_capabilities_with_env(home.as_deref(), path_env.as_deref())
}

pub fn render_local_browser_env_section(caps: &LocalBrowserCapabilities) -> Result<String, String> {
    Ok(resolve_local_browser_strategy(caps)?.rendered_section)
}
