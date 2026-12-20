use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalBrowserProbeKind {
    NnBrowser,
    EgoBrowser,
    SystemChrome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalBrowserProbeLocation {
    HomeRelative(&'static str),
    Absolute(&'static str),
    PathBinary(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalBrowserProbeCandidate {
    pub kind: LocalBrowserProbeKind,
    pub location: LocalBrowserProbeLocation,
}

// @table:config object=LocalBrowserProbeCandidate module=context_op
pub const LOCAL_BROWSER_PROBE_CANDIDATE_TABLE: &[LocalBrowserProbeCandidate] = &[
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::NnBrowser,
        location: LocalBrowserProbeLocation::HomeRelative(".local/bin/nn-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::NnBrowser,
        location: LocalBrowserProbeLocation::HomeRelative(".nn-node/bin/nn-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::NnBrowser,
        location: LocalBrowserProbeLocation::Absolute("/opt/homebrew/bin/nn-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::NnBrowser,
        location: LocalBrowserProbeLocation::Absolute("/usr/local/bin/nn-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::NnBrowser,
        location: LocalBrowserProbeLocation::PathBinary("nn-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::EgoBrowser,
        location: LocalBrowserProbeLocation::HomeRelative(".local/bin/ego-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::EgoBrowser,
        location: LocalBrowserProbeLocation::HomeRelative(
            ".local/share/ego/active_version_dir/Helpers/ego-browser",
        ),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::EgoBrowser,
        location: LocalBrowserProbeLocation::Absolute("/opt/homebrew/bin/ego-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::EgoBrowser,
        location: LocalBrowserProbeLocation::Absolute("/usr/local/bin/ego-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::EgoBrowser,
        location: LocalBrowserProbeLocation::PathBinary("ego-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        ),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute(
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute(
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute(
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute("/usr/bin/google-chrome"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute("/usr/bin/chromium"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute("/usr/bin/chromium-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute("/usr/bin/microsoft-edge"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::Absolute("/usr/bin/brave-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::PathBinary("google-chrome"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::PathBinary("chromium"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::PathBinary("chromium-browser"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::PathBinary("microsoft-edge"),
    },
    LocalBrowserProbeCandidate {
        kind: LocalBrowserProbeKind::SystemChrome,
        location: LocalBrowserProbeLocation::PathBinary("brave-browser"),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalWebSearchStrategy {
    NnBrowserOverEgo,
    NnBrowserOverSystemChrome,
    NnBrowserMissingBackend,
    EgoBrowserDirect,
    SystemChromeOrBrowserBridge,
    NoLocalBrowserFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalWebSearchStrategyFacts {
    pub has_nn_browser: bool,
    pub has_ego_browser: bool,
    pub has_system_chrome: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalWebSearchStrategyRule {
    pub has_nn_browser: Option<bool>,
    pub has_ego_browser: Option<bool>,
    pub has_system_chrome: Option<bool>,
    pub strategy: LocalWebSearchStrategy,
    pub strategy_id: &'static str,
    pub guidance: &'static str,
}

// @table:decisions object=LocalWebSearchStrategy module=context_op
pub const LOCAL_WEB_SEARCH_STRATEGY_TABLE: &[LocalWebSearchStrategyRule] = &[
    LocalWebSearchStrategyRule {
        has_nn_browser: Some(true),
        has_ego_browser: Some(true),
        has_system_chrome: None,
        strategy: LocalWebSearchStrategy::NnBrowserOverEgo,
        strategy_id: "nn_browser_over_ego",
        guidance: "优先通过 exec_command 运行 nn-browser 并配合本机 ego-browser 隔离档案执行搜索与页面提取；遇交互登录或人工接管可使用 ego-browser。",
    },
    LocalWebSearchStrategyRule {
        has_nn_browser: Some(true),
        has_ego_browser: Some(false),
        has_system_chrome: Some(true),
        strategy: LocalWebSearchStrategy::NnBrowserOverSystemChrome,
        strategy_id: "nn_browser_over_system_chrome",
        guidance: "本机未检测到 ego-browser，检测到 nn-browser 与系统 Chrome/Chromium；搜索优先走 nn-browser，必要时降级系统 Chrome。",
    },
    LocalWebSearchStrategyRule {
        has_nn_browser: Some(true),
        has_ego_browser: Some(false),
        has_system_chrome: Some(false),
        strategy: LocalWebSearchStrategy::NnBrowserMissingBackend,
        strategy_id: "nn_browser_missing_backend",
        guidance: "仅检测到 nn-browser 但缺少可用 ego-browser/Chrome 后端；若本机无法启动浏览器，请通过 remote.exec 路由至远端有浏览器节点。",
    },
    LocalWebSearchStrategyRule {
        has_nn_browser: Some(false),
        has_ego_browser: Some(true),
        has_system_chrome: None,
        strategy: LocalWebSearchStrategy::EgoBrowserDirect,
        strategy_id: "ego_browser_direct",
        guidance: "未检测到 nn-browser，检测到本机 ego-browser；按 ego-browser Skill 通过 exec_command 使用 createTaskSpace/goto/snapshot/evaluate 完成搜索。",
    },
    LocalWebSearchStrategyRule {
        has_nn_browser: Some(false),
        has_ego_browser: Some(false),
        has_system_chrome: Some(true),
        strategy: LocalWebSearchStrategy::SystemChromeOrBrowserBridge,
        strategy_id: "system_chrome_or_bridge",
        guidance: "未检测到 nn-browser 与 ego-browser，检测到系统 Chrome/Chromium；可使用系统 Chrome 或 browser.op 执行网页检索。",
    },
    LocalWebSearchStrategyRule {
        has_nn_browser: Some(false),
        has_ego_browser: Some(false),
        has_system_chrome: Some(false),
        strategy: LocalWebSearchStrategy::NoLocalBrowserFallback,
        strategy_id: "no_local_browser_fallback",
        guidance: "本机未检测到可用浏览器；请优先通过 remote.exec 调度具备浏览器的远端节点执行搜索，或仅读取公开静态页面。",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBrowserStrategyResolution {
    pub strategy: LocalWebSearchStrategy,
    pub strategy_id: &'static str,
    pub guidance: &'static str,
    pub rendered_section: String,
}

#[derive(Debug, Clone, Copy)]
pub struct LocalBrowserStrategyTable {
    pub strategy_rows: &'static [LocalWebSearchStrategyRule],
}

pub const DEFAULT_LOCAL_BROWSER_STRATEGY_TABLE: LocalBrowserStrategyTable =
    LocalBrowserStrategyTable {
        strategy_rows: LOCAL_WEB_SEARCH_STRATEGY_TABLE,
    };

pub fn lookup_local_web_search_strategy_rule_in_table(
    table: &[LocalWebSearchStrategyRule],
    facts: LocalWebSearchStrategyFacts,
) -> Result<&LocalWebSearchStrategyRule, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(table, |r| {
        m(r.has_nn_browser, facts.has_nn_browser)
            && m(r.has_ego_browser, facts.has_ego_browser)
            && m(r.has_system_chrome, facts.has_system_chrome)
    })
    .map_err(|code| format!("LOCAL_WEB_SEARCH_STRATEGY_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("LOCAL_WEB_SEARCH_STRATEGY_TABLE matched no rule for {facts:?}"))
}

pub(crate) struct AdjudicatedLocalBrowserPort {
    caps: LocalBrowserCapabilities,
    rule: &'static LocalWebSearchStrategyRule,
}

pub(crate) fn adjudicate_local_browser_strategy_chip(
    table: &LocalBrowserStrategyTable,
    caps: LocalBrowserCapabilities,
) -> Result<AdjudicatedLocalBrowserPort, String> {
    let rule = lookup_local_web_search_strategy_rule_in_table(
        table.strategy_rows,
        LocalWebSearchStrategyFacts {
            has_nn_browser: caps.nn_browser_bin.is_some(),
            has_ego_browser: caps.ego_browser_bin.is_some(),
            has_system_chrome: caps.system_chrome_bin.is_some(),
        },
    )?;
    Ok(AdjudicatedLocalBrowserPort { caps, rule })
}

pub(crate) fn render_local_browser_env_section_chip(
    _table: &LocalBrowserStrategyTable,
    port: AdjudicatedLocalBrowserPort,
) -> Result<LocalBrowserStrategyResolution, String> {
    let caps = &port.caps;
    let rule = port.rule;
    let mut lines = vec![
        "## Local Browser & Web Search Environment".to_string(),
        format!(
            "- nn-browser: {}",
            caps.nn_browser_bin.as_deref().unwrap_or("not found")
        ),
        format!(
            "- ego-browser: {}",
            caps.ego_browser_bin.as_deref().unwrap_or("not found")
        ),
        format!(
            "- system-chrome: {}",
            caps.system_chrome_bin.as_deref().unwrap_or("not found")
        ),
    ];
    if let Some(alias) = caps.nn_browser_ego_profile_alias.as_deref() {
        lines.push(format!(
            "- nn-browser isolated profile: `{alias}` (`NN_BROWSER_BACKEND=ego-browser NN_BROWSER_EGO_PROFILES='{{\"iso-search\":\"nn-browser\"}}'` when alias is `iso-search`)"
        ));
    }
    lines.push(format!("- strategy: `{}` — {}", rule.strategy_id, rule.guidance));
    Ok(LocalBrowserStrategyResolution {
        strategy: rule.strategy,
        strategy_id: rule.strategy_id,
        guidance: rule.guidance,
        rendered_section: lines.join("\n"),
    })
}

/// 2-stage zero-IO compiled pure chip (`S5LocalBrowserStrategyPlan`) adjudicating local browser
/// capabilities against `LocalBrowserStrategyTable` and rendering the prompt directive.
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn s5_local_browser_strategy_plan() -> impl pipeline_runtime::ontology::CompositeChip<LocalBrowserStrategyTable, LocalBrowserCapabilities, LocalBrowserStrategyResolution, > {
    use pipeline_runtime::ontology::{Chip, Effect, StaticChain};
    StaticChain::bind_chips(
        "S5LocalBrowserStrategyPlan",
        "local_browser_capabilities",
        "local_browser_strategy_resolution",
        [
            Chip::new(
                "AdjudicateLocalBrowserStrategy",
                "local_browser_capabilities",
                "adjudicated_local_browser_port",
                Effect::Pure,
                adjudicate_local_browser_strategy_chip,
            ),
            Chip::new(
                "RenderLocalBrowserEnvSection",
                "adjudicated_local_browser_port",
                "local_browser_strategy_resolution",
                Effect::Pure,
                render_local_browser_env_section_chip,
            ),
        ],
    )
}

pub(crate) fn resolve_local_browser_strategy_with_table(
    table: &LocalBrowserStrategyTable,
    caps: &LocalBrowserCapabilities,
) -> Result<LocalBrowserStrategyResolution, String> {
    use pipeline_runtime::ontology::CompositeChip;
    s5_local_browser_strategy_plan().run(table, caps.clone())
}

pub fn resolve_local_browser_strategy(
    caps: &LocalBrowserCapabilities,
) -> Result<LocalBrowserStrategyResolution, String> {
    resolve_local_browser_strategy_with_table(&DEFAULT_LOCAL_BROWSER_STRATEGY_TABLE, caps)
}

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
        let slot = match row.kind {
            LocalBrowserProbeKind::NnBrowser => &mut caps.nn_browser_bin,
            LocalBrowserProbeKind::EgoBrowser => &mut caps.ego_browser_bin,
            LocalBrowserProbeKind::SystemChrome => &mut caps.system_chrome_bin,
        };
        if slot.is_some() {
            continue;
        }
        if let Some(found) = resolve_candidate(row.location) {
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
