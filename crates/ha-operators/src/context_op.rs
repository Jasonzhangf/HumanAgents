use ha_types::{CheckpointData, ConsoleAgentRole, ModelMessage, SubagentRole};

pub mod layers;
pub mod budget;

/// With no fold receipt, checkpoint additions only extend the prompt.
pub fn build_checkpoints_context_prompt(checkpoints: &[CheckpointData]) -> String {
    build_history_window(checkpoints, &[])
}

pub fn build_history_window(
    checkpoints: &[CheckpointData],
    entries: &[ha_types::JournalEntry],
) -> String {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(checkpoints, None);
    let active_owned: Vec<CheckpointData> = lineage.active_spine.iter().copied().cloned().collect();
    let mut out = render_references(
        &active_owned,
        committed_boundary(&active_owned, entries),
        false,
        entries,
    );
    append_abandoned_branches_tail(&mut out, &lineage);
    out
}

pub fn committed_boundary(checkpoints: &[CheckpointData], entries: &[ha_types::JournalEntry]) -> usize {
    let ids = layers::folded_ids(entries);
    checkpoints.iter().take_while(|c| ids.contains(c.checkpoint_id.as_str())).count()
}

/// Called only after the request budget has triggered a new fold.
pub fn folded_history(checkpoints: &[CheckpointData], previous: usize) -> Option<(&str, String)> {
    // Deleting recent entries must not expand checkpoints that were already folded.
    let boundary = previous.max(checkpoints.len().saturating_sub(layers::HISTORY.recent));
    let older = &checkpoints[..boundary];
    let through = older.last()?.checkpoint_id.as_str();
    Some((through, wrap_history(render_history(checkpoints, boundary))?))
}

pub fn render_history(checkpoints: &[CheckpointData], boundary: usize) -> String {
    render_references(checkpoints, boundary, false, &[])
}

pub fn extract_clean_human_input_text(entry: &ha_types::JournalEntry) -> &str {
    entry
        .data
        .get("rawUserText")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            entry
                .data
                .get("text")
                .or_else(|| entry.data.get("directive"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
        })
}

struct TimelineHumanInput<'a> {
    seq: u64,
    ts: &'a str,
    text: &'a str,
}

fn collect_absorbed_human_inputs(
    entries: &[ha_types::JournalEntry],
) -> (std::collections::HashMap<&str, u64>, Vec<TimelineHumanInput<'_>>) {
    use std::collections::HashMap;
    let mut ckpt_seqs: HashMap<&str, u64> = HashMap::new();
    let mut last_ckpt_seq: u64 = 0;
    for entry in entries {
        if entry.kind == "checkpoint" {
            last_ckpt_seq = last_ckpt_seq.max(entry.seq);
            if let Some(cid) = entry.data.get("checkpointId").and_then(|v| v.as_str()) {
                ckpt_seqs.insert(cid, entry.seq);
            }
        }
    }
    if last_ckpt_seq == 0 {
        return (ckpt_seqs, Vec::new());
    }
    let mut inputs = Vec::new();
    for entry in entries {
        if entry.kind != "task.input" || entry.seq > last_ckpt_seq {
            continue;
        }
        let Ok(spec) = crate::subjects::s5_turn_context_plan::task_input_spec(entry) else {
            continue;
        };
        if !spec.is_human_origin {
            continue;
        }
        let text = extract_clean_human_input_text(entry);
        if !text.is_empty() {
            inputs.push(TimelineHumanInput {
                seq: entry.seq,
                ts: &entry.ts,
                text,
            });
        }
    }
    (ckpt_seqs, inputs)
}

fn format_ts_minute(raw: &str) -> String {
    raw.get(..16)
        .or_else(|| raw.get(..10))
        .unwrap_or("unknown-time")
        .replace('T', " ")
}

fn write_human_timeline_item(out: &mut String, input: &TimelineHumanInput<'_>, cap: usize) {
    use std::fmt::Write;
    let ts = format_ts_minute(input.ts);
    let body: String = input.text.chars().take(cap).collect();
    write!(out, "\n> - [用户输入 | {ts}] {body}").unwrap();
}

/// Splits the active checkpoint lineage into an append-only historical reference block
/// (stable prefix) and a compact tail pointer block (active handoff + abandoned branches).
pub fn render_handoff_parts(
    checkpoints: &[CheckpointData],
    current: &CheckpointData,
    entries: &[ha_types::JournalEntry],
) -> (Option<String>, String) {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        Some(current.checkpoint_id.as_str()),
    );
    let ancestors: Vec<CheckpointData> = lineage
        .active_spine
        .iter()
        .copied()
        .filter(|c| c.checkpoint_id != current.checkpoint_id)
        .cloned()
        .collect();
    let recent_start = ancestors.len().saturating_sub(layers::HISTORY.recent);
    let chronological_recent: Vec<CheckpointData> = ancestors[recent_start..].to_vec();
    let mut history = wrap_history(render_references(&chronological_recent, 0, true, entries))
        .unwrap_or_default();
    let (ckpt_seqs, human_inputs) = collect_absorbed_human_inputs(entries);
    if let Some(&current_seq) = ckpt_seqs.get(current.checkpoint_id.as_str()) {
        let recent_last_seq = chronological_recent
            .last()
            .and_then(|c| ckpt_seqs.get(c.checkpoint_id.as_str()).copied())
            .unwrap_or(0);
        let mut between = String::new();
        for input in human_inputs
            .iter()
            .filter(|inp| inp.seq > recent_last_seq && inp.seq <= current_seq)
        {
            write_human_timeline_item(&mut between, input, layers::HISTORY.summary_chars);
        }
        if !between.is_empty() {
            if !history.is_empty() {
                history.push('\n');
            }
            history.push_str(between.trim_start_matches('\n'));
        }
    }
    let mut pointer = format!(
        "<checkpoint-pointer active=\"{}\">\n<current-checkpoint-handoff ref=\"{}\">\n本轮交接，沿已查证据和下一步继续。以最新用户指令为准。\n{}\n</current-checkpoint-handoff>",
        current.checkpoint_id, current.checkpoint_id, current.detail
    );
    append_abandoned_branches_tail(&mut pointer, &lineage);
    pointer.push_str("\n</checkpoint-pointer>");
    let history_opt = if history.is_empty() { None } else { Some(history) };
    (history_opt, pointer)
}

/// Renders only the `<abandoned-branches>` block for the active lineage so it can live
/// in the tail `CheckpointPointer` layer without mutating `Layer::Checkpoints`.
pub fn render_abandoned_branches_for_active(
    checkpoints: &[CheckpointData],
    active_checkpoint_id: Option<&str>,
) -> Option<String> {
    let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
        checkpoints,
        active_checkpoint_id,
    );
    let mut out = String::new();
    append_abandoned_branches_tail(&mut out, &lineage);
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Renders only the append-only active spine history references (no `<abandoned-branches>`).
pub fn render_history_index_only<'a>(
    checkpoints: &'a [CheckpointData],
    active_checkpoint_id: Option<&'a str>,
    boundary: usize,
    entries: &[ha_types::JournalEntry],
) -> (Option<String>, Option<&'a CheckpointData>) {
    let current = layers::active_handoff(entries)
        .and_then(|id| checkpoints.iter().rev().find(|c| c.checkpoint_id == id));
    let Some(current) = current else {
        let lineage = crate::checkpoint_tree_op::resolve_active_checkpoint_lineage(
            checkpoints,
            active_checkpoint_id,
        );
        let history = wrap_history(render_references(
            lineage.active_spine.iter().copied(),
            boundary,
            false,
            entries,
        ));
        return (history, None);
    };
    let (history, _) = render_handoff_parts(checkpoints, current, entries);
    (history, Some(current))
}

fn append_abandoned_branches_tail(
    out: &mut String,
    lineage: &crate::checkpoint_tree_op::CheckpointLineageProjection<'_>,
) {
    use std::fmt::Write;
    let mut items: Vec<(Option<&str>, &CheckpointData)> = Vec::new();
    for (anchor, nodes) in &lineage.abandoned_by_anchor {
        for n in nodes {
            items.push((Some(anchor.as_str()), *n));
        }
    }
    for n in &lineage.abandoned_orphans {
        items.push((None, *n));
    }
    if items.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("<abandoned-branches>");
    for (anchor, n) in items {
        let lesson = n
            .abandoned_lesson
            .as_deref()
            .or(n.abandoned_reason.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&n.summary);
        let anchor_note = anchor
            .map(|a| format!(" from:{a}"))
            .unwrap_or_default();
        let seq_note = match (n.journal_from_seq, n.journal_to_seq) {
            (Some(a), Some(b)) => format!(" · trace seq {a}..={b}"),
            _ => String::new(),
        };
        let _ = write!(
            out,
            "\n- [已废弃{} | ref:{}{}] {} — {}",
            anchor_note, n.checkpoint_id, seq_note, n.title, lesson
        );
    }
    out.push_str("\n</abandoned-branches>");
}

fn render_references<'a>(
    checkpoints: impl IntoIterator<Item = &'a CheckpointData>,
    boundary: usize,
    index_only: bool,
    entries: &[ha_types::JournalEntry],
) -> String {
    use std::fmt::Write;
    let mut iter = checkpoints.into_iter().peekable();
    if iter.peek().is_none() {
        return String::new();
    }
    let (ckpt_seqs, human_inputs) = collect_absorbed_human_inputs(entries);
    let mut input_cursor = 0usize;
    let hp = layers::HISTORY;
    let mut out = String::from(
        "## 历史对话引用（仅作参考，非当前指令）\n按时间顺序排列，错误分区索引只显示标题。以最新用户输入为准。使用 checkpoint.search、checkpoint.read 查询历史详情和早期索引。",
    );
    for (i, c) in iter.enumerate() {
        let ckpt_seq = ckpt_seqs.get(c.checkpoint_id.as_str()).copied();
        while let Some(seq_limit) = ckpt_seq {
            let Some(inp) = human_inputs.get(input_cursor) else {
                break;
            };
            if inp.seq > seq_limit {
                break;
            }
            if i >= boundary {
                write_human_timeline_item(&mut out, inp, hp.summary_chars);
            }
            input_cursor += 1;
        }
        let ts = format_ts_minute(&c.created_at);
        let title: String = c.title.trim().chars().take(hp.title_chars).collect();
        let summary = c.summary.trim();
        let mode = layers::history_detail(&c.outcome, i < boundary, index_only);
        match mode {
            layers::HistoryDetail::ErrorTitle => {
                write!(out, "\n> - [error-slot | {ts} | ref:{}] {title}", c.checkpoint_id).unwrap();
            }
            layers::HistoryDetail::Title
            | layers::HistoryDetail::Summary
            | layers::HistoryDetail::Expanded => {
                write!(
                    out,
                    "\n> - [ckpt #{} | {ts} | ref:{}] {title}",
                    i + 1,
                    c.checkpoint_id
                )
                .unwrap();
                if matches!(mode, layers::HistoryDetail::Title) {
                    continue;
                }
                if !summary.is_empty() && summary != title {
                    out.push_str(" — ");
                    out.extend(summary.chars().take(hp.summary_chars));
                }
                let detail = c.detail.trim();
                if matches!(mode, layers::HistoryDetail::Expanded)
                    && !detail.is_empty()
                    && detail != title
                    && (detail != summary || summary.chars().count() > hp.summary_chars)
                {
                    out.push_str("\n>   ");
                    out.extend(detail.chars().take(hp.detail_chars));
                }
            }
        }
    }
    out
}

/// Guarantees strict 1:1 pairing between every `Assistant` `ToolCall.call_id` and its
/// corresponding `MessageRole::Tool` (`tool_call_id`) immediately following it.
pub fn sanitize_tool_call_pairing(messages: &mut Vec<ModelMessage>) -> (usize, usize) {
    let (synthesized, dropped, _) =
        crate::wasm_chips::hygiene::sanitize_pairing_wasm(messages, &[])
            .expect("inference-hygiene-chip sanitize_pairing succeeds");
    (synthesized, dropped)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsMdItem {
    pub scope: String,
    pub path: String,
    pub content: String,
    pub tokens: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSummaryItem {
    pub name: String,
    pub scope: String,
    pub description: String,
    pub path: String,
    pub tokens: usize,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInstructionsBreakdown {
    pub agents_md: Vec<AgentsMdItem>,
    pub skills: Vec<SkillSummaryItem>,
    pub agents_md_tokens: usize,
    pub skills_tokens: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_browser_env: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBrowserCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nn_browser_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ego_browser_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_chrome_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nn_browser_ego_profile_alias: Option<String>,
}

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

struct AdjudicatedLocalBrowserPort {
    caps: LocalBrowserCapabilities,
    rule: &'static LocalWebSearchStrategyRule,
}

fn adjudicate_local_browser_strategy_chip(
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

fn render_local_browser_env_section_chip(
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

fn resolve_local_browser_strategy_with_table(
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

fn is_executable_browser_file(path: &std::path::Path) -> bool {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillScopeKind {
    Workspace,
    Humanagent,
    Global,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SkillScopeWireRow {
    wire: &'static str,
    kind: SkillScopeKind,
}

// @table:decisions object=SkillScopeWire module=context_op
const SKILL_SCOPE_WIRE_TABLE: &[SkillScopeWireRow] = &[
    SkillScopeWireRow {
        wire: "workspace",
        kind: SkillScopeKind::Workspace,
    },
    SkillScopeWireRow {
        wire: "humanagent",
        kind: SkillScopeKind::Humanagent,
    },
    SkillScopeWireRow {
        wire: "global",
        kind: SkillScopeKind::Global,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillAdmissionDecision {
    AdmitRoutedPriority,
    AdmitStandard,
    Drop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillScopeAdmissionFacts {
    pub scope_kind: SkillScopeKind,
    pub has_routed_skills: bool,
    pub in_routed_skills: bool,
    pub filter_global_skills_by_routed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillScopeAdmissionRule {
    pub scope_kind: SkillScopeKind,
    pub has_routed_skills: Option<bool>,
    pub in_routed_skills: Option<bool>,
    pub filter_global_skills_by_routed: Option<bool>,
    pub decision: SkillAdmissionDecision,
}

// Mutually-exclusive total partition across all 4 * 2^3 = 32 combinations via appsdk_table_engine::find_rule:
// @table:decisions object=SkillScopeAdmission module=context_op
pub const SKILL_SCOPE_ADMISSION_TABLE: &[SkillScopeAdmissionRule] = &[
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Workspace,
        has_routed_skills: None,
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Workspace,
        has_routed_skills: None,
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        has_routed_skills: Some(true),
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        has_routed_skills: Some(false),
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(true),
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: Some(true),
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: Some(false),
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(false),
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Other,
        has_routed_skills: None,
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Other,
        has_routed_skills: None,
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
];

pub fn classify_skill_scope_kind(scope: &str) -> Result<SkillScopeKind, String> {
    let kind = appsdk_table_engine::find_rule(SKILL_SCOPE_WIRE_TABLE, |r| r.wire == scope)
        .map_err(|code| format!("SKILL_SCOPE_WIRE_TABLE conflict: {code}"))?
        .map_or(SkillScopeKind::Other, |r| r.kind);
    Ok(kind)
}

pub fn evaluate_skill_scope_admission(
    table: &[SkillScopeAdmissionRule],
    facts: SkillScopeAdmissionFacts,
) -> Result<SkillAdmissionDecision, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(table, |r| {
        r.scope_kind == facts.scope_kind
            && m(r.has_routed_skills, facts.has_routed_skills)
            && m(r.in_routed_skills, facts.in_routed_skills)
            && m(
                r.filter_global_skills_by_routed,
                facts.filter_global_skills_by_routed,
            )
    })
    .map_err(|code| format!("SKILL_SCOPE_ADMISSION_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("SKILL_SCOPE_ADMISSION_TABLE matched no rule for {facts:?}"))?;
    Ok(row.decision)
}

/// External host orchestration skills (Codex/DSH/Collab/AGY/Swarm) that are ignored when
/// HumanAgent's native internal subagent orchestration (`task.create` with `subagentRole`)
/// is available, so Implicit never shells out to external orchestrators.
pub fn is_external_orchestration_skill(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "codex-orchestrator"
            | "dsh-create"
            | "collab"
            | "codex-communication-interface"
            | "agy"
            | "swarm_pane"
            | "swarm_monitor"
            | "run-workflow"
    )
}

/// Single-source-of-truth scanner for global/project `AGENTS.md` and `skills/*/SKILL.md`
/// used by both model prompt assembly (`load_workspace_instructions`) and `/api/debug/context`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleWorkspaceInstructionPolicyRow {
    pub role_id: &'static str,
    pub inject_global_agents_md: bool,
    pub inject_project_agents_md: bool,
    pub inject_local_browser_env: bool,
    pub agents_md_max_chars: usize,
    pub filter_global_skills_by_routed: bool,
    pub max_skills: usize,
}

// @table:decisions object=WorkspaceInstructionPolicy kind=role_scoped_injection module=context_op
pub const ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE: &[RoleWorkspaceInstructionPolicyRow] = &[
    RoleWorkspaceInstructionPolicyRow {
        role_id: "ceo",
        inject_global_agents_md: false,
        inject_project_agents_md: false,
        inject_local_browser_env: false,
        agents_md_max_chars: 0,
        filter_global_skills_by_routed: true,
        max_skills: 8,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "explicit",
        inject_global_agents_md: false,
        inject_project_agents_md: false,
        inject_local_browser_env: false,
        agents_md_max_chars: 0,
        filter_global_skills_by_routed: true,
        max_skills: 8,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "implicit",
        inject_global_agents_md: false,
        inject_project_agents_md: false,
        inject_local_browser_env: false,
        agents_md_max_chars: 0,
        filter_global_skills_by_routed: true,
        max_skills: 8,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "memory",
        inject_global_agents_md: false,
        inject_project_agents_md: false,
        inject_local_browser_env: false,
        agents_md_max_chars: 0,
        filter_global_skills_by_routed: true,
        max_skills: 6,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "patrol",
        inject_global_agents_md: false,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 6_000,
        filter_global_skills_by_routed: true,
        max_skills: 8,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "auditor",
        inject_global_agents_md: false,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 8,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "reviewer",
        inject_global_agents_md: false,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 8,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "worker",
        inject_global_agents_md: false,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 12,
    },
    RoleWorkspaceInstructionPolicyRow {
        role_id: "",
        inject_global_agents_md: false,
        inject_project_agents_md: true,
        inject_local_browser_env: false,
        agents_md_max_chars: 16_000,
        filter_global_skills_by_routed: true,
        max_skills: 12,
    },
];

// Compile-time invariant: no role may statically inject Global AGENTS.md or host browser env
// into the byte-0 system prompt prefix.
const _: () = {
    let mut i = 0;
    while i < ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE.len() {
        let row = &ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE[i];
        if row.inject_global_agents_md || row.inject_local_browser_env {
            panic!("ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE must keep inject_global_agents_md=false and inject_local_browser_env=false");
        }
        i += 1;
    }
};

pub fn lookup_role_workspace_instruction_policy(
    table: &[RoleWorkspaceInstructionPolicyRow],
    role_id: &str,
) -> Result<RoleWorkspaceInstructionPolicyRow, String> {
    let key = role_id.trim();
    if let Some(row) = appsdk_table_engine::find_rule(table, |r| r.role_id == key)
        .map_err(|code| format!("ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE conflict: {code}"))?
    {
        return Ok(*row);
    }
    appsdk_table_engine::find_rule(table, |r| r.role_id.is_empty())
        .map_err(|code| format!("ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE conflict: {code}"))?
        .copied()
        .ok_or_else(|| "ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE_NO_MATCH".to_string())
}

fn path_stamp_sig(path: &std::path::Path) -> (u64, u128) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let ns = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            (m.len(), ns)
        }
        Err(_) => (0, 0),
    }
}

#[derive(Debug, Clone, Default)]
pub struct RawWorkspaceInstructionsScan {
    pub tracked_stamps: Vec<(std::path::PathBuf, u64, u128)>,
    pub global_agents: Option<(String, String)>,
    pub project_agents: Option<(String, String)>,
    pub all_skills: Vec<SkillSummaryItem>,
    pub local_browser_caps: LocalBrowserCapabilities,
}

/// Pure freshness predicate verifying every stamped file and directory (including individual
/// `<skill>/SKILL.md` files) still matches its cached `(len, mtime_ns)`.
pub fn is_raw_workspace_scan_fresh(scan: &RawWorkspaceInstructionsScan) -> bool {
    scan.tracked_stamps
        .iter()
        .all(|(path, len, mtime_ns)| path_stamp_sig(path) == (*len, *mtime_ns))
}

/// Effectful disk scanner owned outside `S5StaticSystemPromptPlan`.
/// Stamps global/project `AGENTS.md`, skills root directories, AND every discovered `SKILL.md`
/// so adding, removing, or editing any `SKILL.md` invalidates cached runtime scans immediately.
pub fn scan_workspace_instructions_from_disk(
    workspace_cwd: Option<&str>,
) -> RawWorkspaceInstructionsScan {
    let home_str = std::env::var("HOME").unwrap_or_default();
    let cwd_str = workspace_cwd.map(str::trim).unwrap_or("");
    let home = (!home_str.is_empty()).then(|| std::path::PathBuf::from(&home_str));

    let mut tracked_stamps: Vec<(std::path::PathBuf, u64, u128)> = Vec::with_capacity(32);
    let mut record_stamp = |p: std::path::PathBuf| {
        let (len, ns) = path_stamp_sig(&p);
        tracked_stamps.push((p, len, ns));
    };

    if let Some(ref h) = home {
        record_stamp(h.join(".agents").join("AGENTS.md"));
        record_stamp(h.join(".humanagent").join("skills"));
        record_stamp(h.join(".agents").join("skills"));
    }
    if !cwd_str.is_empty() {
        let p = std::path::Path::new(cwd_str);
        record_stamp(p.join("AGENTS.md"));
        record_stamp(p.join(".agents").join("skills"));
        record_stamp(p.join("skills"));
    }
    if let Some(ref h) = home {
        record_stamp(h.join(".nn-node").join("nn-browser-ego.json"));
    }
    for row in LOCAL_BROWSER_PROBE_CANDIDATE_TABLE {
        match row.location {
            LocalBrowserProbeLocation::HomeRelative(rel) => {
                if let Some(ref h) = home {
                    record_stamp(h.join(rel));
                }
            }
            LocalBrowserProbeLocation::Absolute(abs) => {
                record_stamp(std::path::PathBuf::from(abs));
            }
            LocalBrowserProbeLocation::PathBinary(_) => {}
        }
    }

    let read_trimmed = |p: &std::path::Path| -> Option<(String, String)> {
        let raw = std::fs::read_to_string(p).ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| (p.display().to_string(), trimmed.to_string()))
    };

    let global_agents = home
        .as_ref()
        .and_then(|h| read_trimmed(&h.join(".agents").join("AGENTS.md")));
    let project_agents = (!cwd_str.is_empty())
        .then(|| std::path::Path::new(cwd_str).join("AGENTS.md"))
        .and_then(|p| read_trimmed(&p));

    let mut seen_skills = std::collections::HashSet::new();
    let mut all_skills = Vec::new();
    let mut scan_skills = |dir: std::path::PathBuf, scope_label: &str| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for ent in entries {
                let skill_md = ent.path().join("SKILL.md");
                if !skill_md.is_file() {
                    continue;
                }
                let (len, ns) = path_stamp_sig(&skill_md);
                tracked_stamps.push((skill_md.clone(), len, ns));
                if let Ok(raw) = std::fs::read_to_string(&skill_md) {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if scope_label == "global" && is_external_orchestration_skill(&name) {
                        continue;
                    }
                    if !seen_skills.insert(name.clone()) {
                        continue;
                    }
                    let desc = raw
                        .lines()
                        .find_map(|l| l.trim().strip_prefix("description:"))
                        .map(|s| s.trim().trim_matches('"').trim_matches('\''))
                        .unwrap_or("");
                    if !desc.is_empty() {
                        let line_len = name.chars().count() + desc.chars().count() + 4;
                        let tokens = (line_len / 4).max(1);
                        all_skills.push(SkillSummaryItem {
                            name,
                            scope: scope_label.to_string(),
                            description: desc.to_string(),
                            path: skill_md.display().to_string(),
                            tokens,
                        });
                    }
                }
            }
        }
    };
    if !cwd_str.is_empty() {
        let p = std::path::Path::new(cwd_str);
        scan_skills(p.join(".agents").join("skills"), "workspace");
        scan_skills(p.join("skills"), "workspace");
    }
    if let Some(ref h) = home {
        scan_skills(h.join(".humanagent").join("skills"), "humanagent");
        scan_skills(h.join(".agents").join("skills"), "global");
    }
    let local_browser_caps = probe_local_browser_capabilities();

    RawWorkspaceInstructionsScan {
        tracked_stamps,
        global_agents,
        project_agents,
        all_skills,
        local_browser_caps,
    }
}

fn cap_text(raw: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 || raw.is_empty() {
        return None;
    }
    let count = raw.chars().count();
    if count <= max_chars {
        Some(raw.to_string())
    } else {
        let clipped: String = raw.chars().take(max_chars).collect();
        Some(format!("{clipped}\n...(truncated)"))
    }
}

fn select_role_workspace_breakdown_only(
    table: &[RoleWorkspaceInstructionPolicyRow],
    skill_admission_rows: &[SkillScopeAdmissionRule],
    role_id: &str,
    raw: &RawWorkspaceInstructionsScan,
    routed_skills: Option<&[&str]>,
) -> Result<(WorkspaceInstructionsBreakdown, bool), String> {
    let policy = lookup_role_workspace_instruction_policy(table, role_id)?;
    let mut out = WorkspaceInstructionsBreakdown::default();

    if policy.inject_global_agents_md {
        if let Some((path, content)) = raw.global_agents.as_ref() {
            if let Some(txt) = cap_text(content, policy.agents_md_max_chars) {
                let tokens = (txt.chars().count() / 4).max(1);
                out.agents_md_tokens += tokens;
                out.agents_md.push(AgentsMdItem {
                    scope: "Global AGENTS.md".into(),
                    path: path.clone(),
                    content: txt,
                    tokens,
                });
            }
        }
    }

    if policy.inject_project_agents_md {
        if let Some((path, content)) = raw.project_agents.as_ref() {
            if let Some(txt) = cap_text(content, policy.agents_md_max_chars) {
                let tokens = (txt.chars().count() / 4).max(1);
                out.agents_md_tokens += tokens;
                out.agents_md.push(AgentsMdItem {
                    scope: "Project AGENTS.md".into(),
                    path: path.clone(),
                    content: txt,
                    tokens,
                });
            }
        }
    }

    let has_routed_skills = routed_skills.is_some();
    let mut routed_bucket: Vec<&SkillSummaryItem> = Vec::new();
    let mut standard_bucket: Vec<&SkillSummaryItem> = Vec::new();
    for skill in &raw.all_skills {
        let in_routed_skills = routed_skills
            .map(|allowed| allowed.contains(&skill.name.as_str()))
            .unwrap_or(false);
        let decision = evaluate_skill_scope_admission(
            skill_admission_rows,
            SkillScopeAdmissionFacts {
                scope_kind: classify_skill_scope_kind(skill.scope.as_str())?,
                has_routed_skills,
                in_routed_skills,
                filter_global_skills_by_routed: policy.filter_global_skills_by_routed,
            },
        )?;
        match decision {
            SkillAdmissionDecision::AdmitRoutedPriority => routed_bucket.push(skill),
            SkillAdmissionDecision::AdmitStandard => standard_bucket.push(skill),
            SkillAdmissionDecision::Drop => {}
        }
    }
    for skill in routed_bucket.into_iter().chain(standard_bucket) {
        if out.skills.len() >= policy.max_skills {
            break;
        }
        out.skills_tokens += skill.tokens;
        out.skills.push(skill.clone());
    }
    Ok((out, policy.inject_local_browser_env))
}

/// Strictly zero-IO pure instruction selector over a pre-scanned `RawWorkspaceInstructionsScan`.
pub fn inspect_workspace_instructions_from_scan(
    table: &[RoleWorkspaceInstructionPolicyRow],
    role_id: &str,
    raw: &RawWorkspaceInstructionsScan,
    routed_skills: Option<&[&str]>,
) -> Result<WorkspaceInstructionsBreakdown, String> {
    let (mut out, inject_local_browser_env) = select_role_workspace_breakdown_only(
        table,
        SKILL_SCOPE_ADMISSION_TABLE,
        role_id,
        raw,
        routed_skills,
    )?;
    if inject_local_browser_env {
        out.local_browser_env =
            Some(resolve_local_browser_strategy(&raw.local_browser_caps)?.rendered_section);
    }
    Ok(out)
}

pub fn inspect_workspace_instructions_for_role(
    table: &[RoleWorkspaceInstructionPolicyRow],
    role_id: &str,
    workspace_cwd: Option<&str>,
    routed_skills: Option<&[&str]>,
) -> WorkspaceInstructionsBreakdown {
    let raw = scan_workspace_instructions_from_disk(workspace_cwd);
    inspect_workspace_instructions_from_scan(table, role_id, &raw, routed_skills)
        .expect("static role workspace instruction policy lookup must succeed")
}

pub fn inspect_workspace_instructions(workspace_cwd: Option<&str>) -> WorkspaceInstructionsBreakdown {
    inspect_workspace_instructions_for_role(
        ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
        "",
        workspace_cwd,
        None,
    )
}

/// Pure frozen static system prompt composer following strict KV-cache prefix layering:
///   1. Compile-time frozen `role_prompt` AT BYTE 0 (shared invariant prefix across roles & projects;
///      zero host-disk churn can ever invalidate byte 0!)
///   2. Global cwd-independent instructions (`Global AGENTS.md` + role-routed `Available Skills`)
///   3. Project/workspace-specific trailing block (`Project AGENTS.md` + `Workspace Skills`)
/// Role-routed static system prompt request: filters built-in `"humanagent"` skills
/// strictly to `routed_skills` declared in `PROMPT_ROLE_COMPOSITION_TABLE`, eliminating ~600-1000
/// tokens of irrelevant skill descriptions per leaf Worker/Planner/Reviewer/Auditor call while
/// keeping byte-0 prefix stability.
pub struct StaticPromptAssembleRequest<'a> {
    pub role_id: &'a str,
    pub role_prompt: &'a str,
    pub raw_scan: &'a RawWorkspaceInstructionsScan,
    pub routed_skills: Option<&'a [&'a str]>,
}

struct RoleWorkspaceBreakdownPort<'a> {
    role_prompt: &'a str,
    breakdown: WorkspaceInstructionsBreakdown,
    inject_local_browser_env: bool,
    local_browser_caps: &'a LocalBrowserCapabilities,
}

struct ResolvedRoleInstructionPort<'a> {
    role_prompt: &'a str,
    breakdown: WorkspaceInstructionsBreakdown,
}

#[derive(Debug, Clone, Copy)]
pub struct WorkspaceInstructionPolicyTable {
    pub rows: &'static [RoleWorkspaceInstructionPolicyRow],
    pub skill_admission_rows: &'static [SkillScopeAdmissionRule],
    pub browser_strategy_table: LocalBrowserStrategyTable,
}

pub const DEFAULT_WORKSPACE_INSTRUCTION_POLICY_TABLE: WorkspaceInstructionPolicyTable =
    WorkspaceInstructionPolicyTable {
        rows: ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
        skill_admission_rows: SKILL_SCOPE_ADMISSION_TABLE,
        browser_strategy_table: DEFAULT_LOCAL_BROWSER_STRATEGY_TABLE,
    };

fn select_role_workspace_breakdown<'a>(
    table: &WorkspaceInstructionPolicyTable,
    req: StaticPromptAssembleRequest<'a>,
) -> Result<RoleWorkspaceBreakdownPort<'a>, String> {
    let (breakdown, inject_local_browser_env) = select_role_workspace_breakdown_only(
        table.rows,
        table.skill_admission_rows,
        req.role_id,
        req.raw_scan,
        req.routed_skills,
    )?;
    Ok(RoleWorkspaceBreakdownPort {
        role_prompt: req.role_prompt,
        breakdown,
        inject_local_browser_env,
        local_browser_caps: &req.raw_scan.local_browser_caps,
    })
}

fn resolve_local_browser_env_chip<'a>(
    table: &WorkspaceInstructionPolicyTable,
    mut port: RoleWorkspaceBreakdownPort<'a>,
) -> Result<ResolvedRoleInstructionPort<'a>, String> {
    if port.inject_local_browser_env {
        let resolved = resolve_local_browser_strategy_with_table(
            &table.browser_strategy_table,
            port.local_browser_caps,
        )?;
        port.breakdown.local_browser_env = Some(resolved.rendered_section);
    }
    Ok(ResolvedRoleInstructionPort {
        role_prompt: port.role_prompt,
        breakdown: port.breakdown,
    })
}

fn render_static_system_prompt_blocks<'a>(
    _table: &WorkspaceInstructionPolicyTable,
    resolved: ResolvedRoleInstructionPort<'a>,
) -> Result<String, String> {
    let bd = resolved.breakdown;
    let role_prompt = resolved.role_prompt;
    let mut global_parts: Vec<String> = Vec::new();
    let mut project_parts: Vec<String> = Vec::new();

    let mut injected_precedence = false;
    let precedence_block = "## Workspace Instructions Precedence\nBuilt-in role boundaries above strictly override appended AGENTS.md rules below.";
    for a in &bd.agents_md {
        let block = format!("## {}\n{}", a.scope, a.content);
        if a.scope == "Project AGENTS.md" {
            if !injected_precedence {
                project_parts.push(precedence_block.to_string());
                injected_precedence = true;
            }
            project_parts.push(block);
        } else {
            if !injected_precedence {
                global_parts.push(precedence_block.to_string());
                injected_precedence = true;
            }
            global_parts.push(block);
        }
    }

    let global_skills: Vec<String> = bd
        .skills
        .iter()
        .filter(|s| s.scope != "workspace")
        .map(|s| format!("- {}: {} — `{}`", s.name, s.description, s.path))
        .collect();
    if !global_skills.is_empty() {
        global_parts.push(format!(
            "## Available Skills (load via read_file only when the current step needs them)\n{}",
            global_skills.join("\n")
        ));
    }
    if let Some(browser_env) = bd.local_browser_env.filter(|s| !s.trim().is_empty()) {
        global_parts.push(browser_env);
    }

    let workspace_skills: Vec<String> = bd
        .skills
        .iter()
        .filter(|s| s.scope == "workspace")
        .map(|s| format!("- {}: {} — `{}`", s.name, s.description, s.path))
        .collect();
    if !workspace_skills.is_empty() {
        project_parts.push(format!("## Workspace Skills\n{}", workspace_skills.join("\n")));
    }

    let mut parts: Vec<String> = Vec::new();
    let role_trimmed = role_prompt.trim();
    if !role_trimmed.is_empty() {
        parts.push(role_trimmed.to_string());
    }
    if !global_parts.is_empty() {
        parts.push(global_parts.join("\n\n"));
    }
    if !project_parts.is_empty() {
        parts.push(project_parts.join("\n\n"));
    }
    Ok(parts.join("\n\n"))
}

/// 3-stage compile-time wired static system prompt assembly chip (`S5StaticSystemPromptPlan`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn s5_static_system_prompt_plan<'a>() -> impl pipeline_runtime::ontology::CompositeChip<WorkspaceInstructionPolicyTable, StaticPromptAssembleRequest<'a>, String, > {
    use pipeline_runtime::ontology::{Chip, Effect, StaticChain};
    StaticChain::bind_chips(
        "S5StaticSystemPromptPlan",
        "static_prompt_assemble_request",
        "assembled_static_system_prompt",
        [
            Chip::new(
                "SelectRoleWorkspaceBreakdown",
                "static_prompt_assemble_request",
                "role_workspace_breakdown_port",
                Effect::Pure,
                select_role_workspace_breakdown,
            ),
            Chip::new(
                "ResolveLocalBrowserEnv",
                "role_workspace_breakdown_port",
                "resolved_role_instruction_port",
                Effect::Pure,
                resolve_local_browser_env_chip,
            ),
            Chip::new(
                "RenderStaticSystemPromptBlocks",
                "resolved_role_instruction_port",
                "assembled_static_system_prompt",
                Effect::Pure,
                render_static_system_prompt_blocks,
            ),
        ],
    )
}

pub fn assemble_static_system_prompt_from_scan(
    role_id: &str,
    role_prompt: &str,
    raw_scan: &RawWorkspaceInstructionsScan,
    routed_skills: Option<&[&str]>,
) -> Result<String, String> {
    use pipeline_runtime::ontology::CompositeChip;
    s5_static_system_prompt_plan().run(
        &DEFAULT_WORKSPACE_INSTRUCTION_POLICY_TABLE,
        StaticPromptAssembleRequest {
            role_id,
            role_prompt,
            raw_scan,
            routed_skills,
        },
    )
}

pub fn assemble_static_system_prompt_for_role_id(
    role_id: &str,
    role_prompt: &str,
    workspace_cwd: Option<&str>,
    routed_skills: Option<&[&str]>,
) -> String {
    let raw_scan = scan_workspace_instructions_from_disk(workspace_cwd);
    assemble_static_system_prompt_from_scan(role_id, role_prompt, &raw_scan, routed_skills)
        .expect("S5StaticSystemPromptPlan is infallible over static policy rows")
}

/// Deterministic 64-character clamp for OpenAI Responses / Codex `prompt_cache_key`
/// (aligned with `pi-ai`'s `clampOpenAIPromptCacheKey`). Short keys pass through unchanged;
/// overlong keys preserve a readable prefix plus a 16-hex-char SHA-256 suffix.
pub fn clamp_prompt_cache_key(raw: &str) -> String {
    use sha2::{Digest, Sha256};
    const MAX_LEN: usize = 64;
    if raw.len() <= MAX_LEN {
        return raw.to_string();
    }
    let digest = Sha256::digest(raw.as_bytes());
    let mut hash16 = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hash16, "{b:02x}");
    }
    let prefix_budget = MAX_LEN - 1 - hash16.len();
    let prefix: String = raw
        .chars()
        .take(prefix_budget)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    format!("{prefix}-{hash16}")
}

/// Pure prompt cache key builder scoped by `(task_scope | project, role/subagent_role, surface)`.
/// When `task_scope` is provided (all live task turns), isolates each concurrent task's KV cache
/// slot (`ha-task-<task_id>-<role>`) so parallel Implicit / Worker / Subagent tasks in the same
/// project never overwrite each other's cache prefix or sticky routing state, while keeping every
/// step and resume of the same task on the exact same key. When `task_scope` is `None` (e.g.
/// pre-task intake), falls back to `(project, surface, role)`. Always clamped to `<= 64` chars.
pub fn build_prompt_cache_key(
    project_scope: Option<&str>,
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    surface: &str,
    task_scope: Option<&str>,
) -> String {
    let scope = project_scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
    let role_tag = ha_config::prompt_profile(role, subagent_role).id;
    let surf = surface.trim();
    let task_id_opt = task_scope.map(str::trim).filter(|s| !s.is_empty());
    let raw = if let Some(tid) = task_id_opt {
        if surf.is_empty() || surf == "turn" {
            format!("ha-task-{tid}-{role_tag}")
        } else {
            format!("ha-task-{tid}-{surf}-{role_tag}")
        }
    } else if surf.is_empty() || surf == "turn" {
        format!("ha-proj-{scope}-{role_tag}")
    } else {
        format!("ha-proj-{scope}-{surf}-{role_tag}")
    };
    clamp_prompt_cache_key(&raw)
}

/// Pure stable project memory reference message placed directly after the frozen system prompt
/// so cross-task and cross-turn requests in the same project reuse the memory KV-cache prefix
/// independently of per-turn checkpoint growth.
pub fn build_memory_reference_message(memory_context: &str) -> Option<String> {
    let trimmed = memory_context.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!(
            "<project-memory-reference>\n{trimmed}\n</project-memory-reference>"
        ))
    }
}

/// Pure persona & user-profile reference message for Explicit/CEO agents ONLY.
/// Places lower-churn `SOUL.md` ahead of continuously updated `USER.md` so updates to `USER.md`
/// preserve the `SOUL.md` prefix. Missing or empty files are silently omitted; returns `None`
/// when neither file has content so no empty block pollutes the prompt or KV cache.
pub fn build_persona_and_user_reference_message(
    soul_md: Option<&str>,
    user_md: Option<&str>,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = soul_md.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("## Agent 人格与沟通习惯 (SOUL.md)\n{s}"));
    }
    if let Some(u) = user_md.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("## 用户偏好与沟通习惯 (USER.md)\n{u}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!(
            "<persona-and-user-profile>\n{}\n</persona-and-user-profile>",
            parts.join("\n\n")
        ))
    }
}

/// Pure append-only historical checkpoints reference message placed AFTER stable memory and
/// directive so checkpoint growth only appends bytes at the tail.
pub fn build_checkpoints_reference_message(checkpoints: &[CheckpointData]) -> Option<String> {
    wrap_history(build_checkpoints_context_prompt(checkpoints))
}

pub fn wrap_history(ckpt_ctx: String) -> Option<String> {
    if ckpt_ctx.is_empty() {
        None
    } else {
        Some(format!(
            "<historical-checkpoints-reference>\n{ckpt_ctx}\n</historical-checkpoints-reference>"
        ))
    }
}

/// Lightweight step/clock anchor injected at turn start or when elapsed >= 10 minutes.
pub fn build_step_clock_anchor(turn: u64, step: usize, now_iso: &str, elapsed_secs: Option<u64>) -> String {
    let ts = if now_iso.len() >= 16 {
        now_iso[..16].replace('T', " ")
    } else {
        now_iso.to_string()
    };
    match elapsed_secs {
        Some(s) if s >= 60 => format!("[Turn {turn} / Step {step} | {ts} UTC | 距上次交互 {}m{}s]", s / 60, s % 60),
        Some(s) => format!("[Turn {turn} / Step {step} | {ts} UTC | 距上次交互 {s}s]"),
        None => format!("[Turn {turn} / Step {step} | {ts} UTC]"),
    }
}

/// Role group for per-step ephemeral telemetry and progressive soft nudges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelemetryRoleClass {
    Implicit,
    UserFacing,
    Leaf,
}

impl TelemetryRoleClass {
    pub fn from_role(role: ConsoleAgentRole, subagent_role: Option<SubagentRole>) -> Self {
        if subagent_role.is_some() {
            return Self::Leaf;
        }
        match role {
            ConsoleAgentRole::Implicit => Self::Implicit,
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit => Self::UserFacing,
            ConsoleAgentRole::Memory | ConsoleAgentRole::Patrol | ConsoleAgentRole::Auditor => {
                Self::Leaf
            }
        }
    }

    pub const fn as_label(self) -> &'static str {
        match self {
            Self::Implicit => "implicit",
            Self::UserFacing => "explicit",
            Self::Leaf => "worker",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TurnTelemetryNudgeRow {
    pub role_class: TelemetryRoleClass,
    pub require_zero_subagents: bool,
    pub min_step: usize,
    pub min_elapsed_secs: u64,
    pub signal_code: &'static str,
    pub soft_hint: &'static str,
}

/// Ordered progressive soft-nudge rules evaluated via `appsdk_table_engine::decide`
/// (highest escalation tier first within each role class).
/// Starts at >= 10 steps / >= 3 min so straightforward inline work runs undisturbed.
// @table:decisions module=context_op object=TurnTelemetryNudge
pub const TURN_TELEMETRY_NUDGE_TABLE: &[TurnTelemetryNudgeRow] = &[
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Implicit,
        require_zero_subagents: true,
        min_step: 30,
        min_elapsed_secs: 600,
        signal_code: "soft_fanout_check_l3",
        soft_hint: "高优先级提醒：单线串行已超过 30 步或 10 分钟且尚无子 Agent 分担，请优先把剩余独立项拆成并行子任务，避免继续长时间串行消耗。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Implicit,
        require_zero_subagents: true,
        min_step: 18,
        min_elapsed_secs: 360,
        signal_code: "soft_fanout_check_l2",
        soft_hint: "提醒：本轮已连续执行多步且耗时较长，建议停下来评估拆分并行子任务，或先收敛阶段性进展。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Implicit,
        require_zero_subagents: true,
        min_step: 10,
        min_elapsed_secs: 180,
        signal_code: "soft_fanout_check_l1",
        soft_hint: "提示：本轮已运行 10 步/3 分钟以上且无并行子 Agent；若剩余工作含多个独立项，可考虑用 swarm.spawn 并行推进。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::UserFacing,
        require_zero_subagents: true,
        min_step: 20,
        min_elapsed_secs: 360,
        signal_code: "soft_handoff_check_l2",
        soft_hint: "提醒：交互会话已连续执行较长时间，建议先向用户同步当前进展，并将剩余重任务移交 implicit 拆分执行。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::UserFacing,
        require_zero_subagents: true,
        min_step: 10,
        min_elapsed_secs: 180,
        signal_code: "soft_handoff_check_l1",
        soft_hint: "提示：已连续执行 10 步/3 分钟以上；若任务比预期复杂，可考虑移交 implicit 并行推进，或先向用户汇报进展。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Leaf,
        require_zero_subagents: false,
        min_step: 25,
        min_elapsed_secs: 600,
        signal_code: "soft_progress_check_l1",
        soft_hint: "提示：本轮执行已超过 25 步或 10 分钟，注意收敛验证并及时落盘阶段产出或回报阻塞。",
    },
];

#[derive(Debug, Clone, Copy)]
pub struct TurnTelemetrySnapshot<'a> {
    pub turn_count: u64,
    pub step_index: usize,
    pub tool_calls_used: usize,
    pub turn_elapsed_secs: u64,
    pub active_subagents: usize,
    pub role_class: TelemetryRoleClass,
    pub role_label: &'a str,
    pub now_iso: &'a str,
}

pub fn evaluate_turn_telemetry_nudge(
    snap: &TurnTelemetrySnapshot<'_>,
) -> Option<TurnTelemetryNudgeRow> {
    match appsdk_table_engine::decide(
        TURN_TELEMETRY_NUDGE_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |row| {
            row.role_class == snap.role_class
                && (!row.require_zero_subagents || snap.active_subagents == 0)
                && (snap.step_index >= row.min_step
                    || snap.turn_elapsed_secs >= row.min_elapsed_secs)
        },
        |row| Ok(*row),
    ) {
        Ok(matched) => matched.into_iter().next(),
        Err("TABLE_NO_MATCH") => None,
        Err(other) => panic!("TURN_TELEMETRY_NUDGE_TABLE evaluation error: {other}"),
    }
}

fn format_compact_duration_secs(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h{}m{}s", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else if secs >= 60 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// Builds a non-persisted ephemeral tail message (`<turn-telemetry>`) giving the model
/// wall-clock time, turn elapsed duration, step/tool counters, active subagent count,
/// and optional progressive soft nudge without mutating or invalidating the KV-cache prefix.
pub fn build_turn_telemetry_tail_message(snap: &TurnTelemetrySnapshot<'_>) -> ModelMessage {
    let ts = if snap.now_iso.len() >= 19 {
        snap.now_iso[..19].replace('T', " ")
    } else if snap.now_iso.len() >= 16 {
        snap.now_iso[..16].replace('T', " ")
    } else {
        snap.now_iso.to_string()
    };
    let elapsed_txt = format_compact_duration_secs(snap.turn_elapsed_secs);
    let nudge = evaluate_turn_telemetry_nudge(snap);
    let mut content = format!(
        "<turn-telemetry>\nnow={ts} UTC | turn={} | step={} | tool_calls={} | turn_elapsed={elapsed_txt} | active_subagents={} | role={}",
        snap.turn_count, snap.step_index, snap.tool_calls_used, snap.active_subagents, snap.role_label
    );
    if let Some(row) = nudge {
        content.push_str(&format!(" | signal={}\n{}", row.signal_code, row.soft_hint));
    }
    content.push_str("\n</turn-telemetry>");
    ModelMessage {
        role: ha_types::MessageRole::User,
        content,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }
}

pub fn build_compaction_resume_instruction(checkpoint_id: &str, retained_steps: usize) -> String {
    format!(
        "<checkpoint-resume checkpointId=\"{checkpoint_id}\" retainedSteps=\"{retained_steps}\">\n前段已压缩到上述 Checkpoint。最近 {retained_steps} 轮按原样保留。请结合交接和后续原始记录，从尚未完成的下一步继续执行原任务，不重复已完成的工作。\n</checkpoint-resume>"
    )
}

/// The summary request sees the old segment and the previous effective handoff.
pub fn build_live_turn_compaction_instruction(
    latest_user_directive: &str,
    completed_checkpoints: &[CheckpointData],
) -> String {
    use crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE;
    let recent = completed_checkpoints.iter().rev().filter(|c| {
        appsdk_table_engine::find_rule(TASK_OUTCOME_CLASSIFICATION_TABLE, |row| row.outcome == c.outcome).expect("unique table rule")
            .is_some_and(|row| !row.is_rejected)
    }).take(5).collect::<Vec<_>>();
    let completed_brief = render_references(recent.into_iter().rev(), 0, true, &[]);
    format!(
        "正在执行轮内压缩（Live-Turn Compaction）。只总结本次提供的前段记录，合并上一份仍有效的交接。后续原始轮次由系统另行接回，不要推测其内容。按以下六节交接，空节写「无」，不得调用工具。\n\n\
         ## 用户最新指令与目标（最高优先级，原样保留核心要求）\n\
         - 原文参考：{latest_user_directive}\n\n\
         ## 历史已完成任务摘要（已收口背景，不重复执行）\n\
         {completed_brief}\n\n\
         ## 当前 Live Turn 进展、文件与工具证据\n\
         - [精确文件路径:行号、已读/已改内容、已执行命令与关键输出]\n\n\
         ## 错误、修复与用户纠偏\n\
         - [遇到的报错、失败分支及已采取或需规避的方案]\n\n\
         ## 未完成事项与下一步（Pending & Next Step）\n\
         - [严格对齐用户最新指令的剩余缺口与紧接着要执行的单步动作]\n\n\
         ## 关键约束与决策（Critical Context）\n\
         - [重要架构约束、已确认决策、待澄清问题]\n\n\
         只输出结构化交接。保留影响后续执行的事实、精确路径、符号、命令、关键结果和未解决错误。将有效的 Agent 定向指令标明为协作要求，与用户决定分开。勿抄录历史索引、通知列表或整段对话。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::MessageRole;

    #[test]
    fn context_op_injects_titles_for_older_and_summary_for_recent() {
        let mk = |id: &str, title: &str, summary: &str| CheckpointData {
            checkpoint_id: id.into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: title.into(),
            summary: summary.into(),
            detail: "full detail".into(),
            created_at: "2026-12-03T10:00:00Z".into(),
            ..Default::default()
        };
        let out = build_checkpoints_context_prompt(&[
            mk("c1", "Old title 1", "Old summary 1"),
            mk("c2", "Recent title 2", "Recent summary 2"),
            mk("c3", "Latest title 3", "Latest summary 3"),
        ]);
        assert!(out.contains("历史对话引用"));
        assert!(out.contains("checkpoint.read"));
        assert!(out.contains("[ckpt #1 | 2026-12-03 10:00 | ref:c1] Old title 1 — Old summary 1"));
        assert!(out.contains("[ckpt #2 | 2026-12-03 10:00 | ref:c2] Recent title 2 — Recent summary 2"));
        assert!(out.contains("[ckpt #3 | 2026-12-03 10:00 | ref:c3] Latest title 3 — Latest summary 3"));
    }

    #[test]
    fn live_step_split_keeps_complete_batches_and_original_tail() {
        use budget::{Budget, RotationReason};
        let message = |role, content| ModelMessage {
            role, content, images: vec![], tool_calls: vec![], tool_call_id: None,
        };
        let mut live = vec![message(MessageRole::User, "original handoff".into())];
        for n in 1..=100 {
            let mut assistant = message(MessageRole::Assistant, format!("step-{n}"));
            let calls = [format!("read-{n}"), format!("inspect-{n}")];
            assistant.tool_calls = calls.iter().map(|id| ha_types::ToolCall {
                call_id: id.clone(), name: "read_file".into(),
                arguments: [("path".into(), serde_json::json!(id))].into(),
            }).collect();
            live.push(assistant);
            for id in calls {
                let mut result = message(MessageRole::Tool, format!("result {id}"));
                result.tool_call_id = Some(id);
                live.push(result);
            }
            live.push(message(MessageRole::User, format!("follow-up {n}")));
        }
        let budget = Budget::for_window(131072, 0, &[]);
        let periodic = budget::eval_messages_with_cursor(
            &budget.policy(1, 20),
            budget::Stage::Live,
            budget::TokenCursor::default(),
            true,
            1,
            100,
            0,
            &live,
            None,
        )
        .unwrap();
        assert_eq!(periodic.action, budget::PlanAction::RotateCheckpoint);
        assert_eq!(
            periodic.reason,
            Some(RotationReason::PeriodicStepInterval)
        );
        let split_idx = periodic.retain_from_idx.unwrap();
        assert_eq!(split_idx, 321);
        let (summary, retained) = live.split_at(split_idx);
        let mut summary_probe = summary.to_vec();
        let mut retained_probe = retained.to_vec();
        assert_eq!(sanitize_tool_call_pairing(&mut summary_probe), (0, 0));
        assert_eq!(sanitize_tool_call_pairing(&mut retained_probe), (0, 0));
        assert_eq!(retained[0].content, "step-81");
        assert_eq!(
            retained.iter().filter(|m| m.role == MessageRole::Assistant).count(),
            20
        );
        let noop = budget::eval_messages_with_cursor(
            &budget.policy(1, 20),
            budget::Stage::Live,
            budget::TokenCursor::default(),
            true,
            0,
            20,
            0,
            retained,
            None,
        )
        .unwrap();
        assert_eq!(noop.action, budget::PlanAction::Send);
        let all = budget::eval_messages_with_cursor(
            &budget.policy(1, 0),
            budget::Stage::Live,
            budget::TokenCursor::default(),
            true,
            1,
            100,
            0,
            &live,
            None,
        )
        .unwrap();
        assert_eq!(all.action, budget::PlanAction::RotateCheckpoint);
        assert_eq!(all.retain_from_idx, Some(live.len()));
        // Exact trigger is excluded under threshold pressure: only the newest full batch fits.
        let last_two = &live[live.len() - 8..];
        let base = budget.trigger - (budget.tokens(last_two) - budget.tokens(&[]));
        let short = budget::eval_messages_with_cursor(
            &budget.policy(0, 20),
            budget::Stage::Folded,
            budget::TokenCursor::default(),
            true,
            0,
            0,
            base,
            retained,
            None,
        )
        .unwrap();
        assert_eq!(short.action, budget::PlanAction::RotateCheckpoint);
        let short_idx = short.retain_from_idx.unwrap();
        assert_eq!(&retained[short_idx..], &last_two[4..]);
        let one = budget::eval_messages_with_cursor(
            &budget.policy(0, 20),
            budget::Stage::Folded,
            budget::TokenCursor::default(),
            true,
            0,
            0,
            budget.trigger,
            &retained[short_idx..],
            None,
        )
        .unwrap();
        assert_eq!(one.action, budget::PlanAction::RotateCheckpoint);
        assert_eq!(one.retain_from_idx, Some(retained[short_idx..].len()));
    }

    #[test]
    fn live_turn_compaction_separates_latest_directive_and_completed_tasks() {
        let ckpt = CheckpointData {
            checkpoint_id: "ckpt-prev".into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: "旧审计任务".into(),
            summary: "已完成旧审计".into(),
            detail: String::new(),
            created_at: "2026-12-03T10:00:00Z".into(),
            ..Default::default()
        };
        let active = CheckpointData {
            checkpoint_id: "ckpt-current".into(),
            outcome: "continued".into(),
            title: "尚未结束的任务".into(),
            ..ckpt.clone()
        };
        let prompt = build_live_turn_compaction_instruction("请立即修复最新请求的压缩问题", &[ckpt, active]);
        assert!(prompt.contains("用户最新指令与目标"));
        assert!(prompt.contains("请立即修复最新请求的压缩问题"));
        assert!(prompt.contains("历史已完成任务摘要"));
        assert!(prompt.contains("ref:ckpt-prev"));
        assert!(!prompt.contains("ref:ckpt-current"), "active handoff is not a completed assignment");
        assert!(prompt.contains("未完成事项与下一步"));
    }

    #[test]
    fn failed_checkpoints_isolated_to_error_branch_title_only() {
        let ok_ckpt = CheckpointData {
            checkpoint_id: "ckpt-ok".into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: "完成接口实现".into(),
            summary: "接口单测通过".into(),
            detail: String::new(),
            created_at: "2026-12-04T10:00:00Z".into(),
            ..Default::default()
        };
        let err_ckpt = CheckpointData {
            checkpoint_id: "ckpt-err".into(),
            turn_count: 2,
            outcome: "failed".into(),
            title: "误用旧参数导致编译失败".into(),
            summary: "HUGE_ERROR_STACK_TRACE_MUST_NOT_LEAK".into(),
            detail: String::new(),
            created_at: "2026-12-04T10:05:00Z".into(),
            ..Default::default()
        };
        let prompt = build_checkpoints_context_prompt(&[ok_ckpt, err_ckpt]);
        assert!(prompt.contains("完成接口实现"));
        assert!(prompt.contains("接口单测通过"));
        assert!(prompt.contains("错误分区索引"));
        assert!(prompt.contains("[error-slot | 2026-12-04 10:05 | ref:ckpt-err] 误用旧参数导致编译失败"));
        assert!(
            !prompt.contains("HUGE_ERROR_STACK_TRACE_MUST_NOT_LEAK"),
            "failed checkpoint summary must never pollute clean main context"
        );
    }

    #[test]
    fn turn_history_without_active_handoff_isolates_abandoned_branches_to_tail() {
        let c1 = CheckpointData {
            checkpoint_id: "ckpt-c1".into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: "主线存档 C1".into(),
            summary: "主线验证通过".into(),
            created_at: "2026-12-04T10:00:00Z".into(),
            ..Default::default()
        };
        let c2_abandoned = CheckpointData {
            checkpoint_id: "ckpt-ab-2".into(),
            parent_checkpoint_id: Some("ckpt-c1".into()),
            branch_status: ha_types::CheckpointBranchStatus::Abandoned,
            abandoned_reason: Some("旧路径假设错误".into()),
            abandoned_lesson: Some("不能沿策略 A 继续".into()),
            turn_count: 1,
            outcome: "continued".into(),
            title: "策略 A 死路".into(),
            summary: "策略 A 失败".into(),
            created_at: "2026-12-04T10:05:00Z".into(),
            ..Default::default()
        };
        let ckpts = [c1, c2_abandoned];
        let (rendered_opt, handoff) =
            render_history_index_only(&ckpts, Some("ckpt-c1"), 0, &[]);
        assert!(handoff.is_none());
        let rendered = rendered_opt.expect("history rendered");
        assert!(rendered.contains("ref:ckpt-c1"));
        assert!(!rendered.contains("ckpt #2"), "abandoned node must not appear inline in active spine");
        assert!(!rendered.contains("<abandoned-branches>"));
        let tail = render_abandoned_branches_for_active(&ckpts, Some("ckpt-c1"))
            .expect("abandoned branches tail rendered");
        assert!(tail.contains("<abandoned-branches>"));
        assert!(tail.contains("ref:ckpt-ab-2"));
        assert!(tail.contains("不能沿策略 A 继续"));
    }

    #[test]
    fn static_system_prompt_layers_global_then_role_then_project_workspace() {
        let tmp_a = std::env::temp_dir().join(format!("ha-layer-a-{}", std::process::id()));
        let tmp_b = std::env::temp_dir().join(format!("ha-layer-b-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_a);
        let _ = std::fs::create_dir_all(&tmp_b);
        let _ = std::fs::write(tmp_a.join("AGENTS.md"), "PROJECT_A_ONLY_RULES");
        let _ = std::fs::write(tmp_b.join("AGENTS.md"), "PROJECT_B_ONLY_RULES");

        let p_a = assemble_static_system_prompt_for_role_id("", "ROLE_PROMPT_PLANNER", Some(tmp_a.to_str().unwrap()), None);
        let p_b = assemble_static_system_prompt_for_role_id("", "ROLE_PROMPT_PLANNER", Some(tmp_b.to_str().unwrap()), None);
        let _ = std::fs::remove_dir_all(&tmp_a);
        let _ = std::fs::remove_dir_all(&tmp_b);

        let idx_role_a = p_a.find("ROLE_PROMPT_PLANNER").expect("role prompt present");
        let idx_proj_a = p_a.find("PROJECT_A_ONLY_RULES").expect("project A AGENTS.md present");
        assert!(
            idx_role_a < idx_proj_a,
            "cwd-independent role prompt must precede project-specific AGENTS.md (pi-style layering)"
        );
        let idx_prec_a = p_a
            .find("## Workspace Instructions Precedence")
            .expect("precedence header present");
        assert!(
            idx_role_a < idx_prec_a && idx_prec_a < idx_proj_a,
            "precedence header must appear after role prompt and before appended AGENTS.md"
        );
        let role_end_a = idx_role_a + "ROLE_PROMPT_PLANNER".len();
        let role_end_b = p_b.find("ROLE_PROMPT_PLANNER").unwrap() + "ROLE_PROMPT_PLANNER".len();
        assert_eq!(
            &p_a[..role_end_a],
            &p_b[..role_end_b],
            "same role across different projects/worktrees must share byte-identical prefix through role prompt"
        );
    }

    #[test]
    fn prompt_cache_key_clamps_to_64_chars_deterministically_without_collisions() {
        let long_a = "proj--Volumes-extension-code-very-long-workspace-directory-name-alpha";
        let long_b = "proj--Volumes-extension-code-very-long-workspace-directory-name-bravo";
        let ka1 = build_prompt_cache_key(Some(long_a), ConsoleAgentRole::Explicit, None, "intake", None);
        let ka2 = build_prompt_cache_key(Some(long_a), ConsoleAgentRole::Explicit, None, "intake", None);
        let kb = build_prompt_cache_key(Some(long_b), ConsoleAgentRole::Explicit, None, "intake", None);

        assert!(ka1.len() <= 64, "prompt_cache_key must be <= 64 chars, got {} ({ka1})", ka1.len());
        assert!(kb.len() <= 64, "prompt_cache_key must be <= 64 chars, got {} ({kb})", kb.len());
        assert_eq!(ka1, ka2, "clamped key must be deterministic");
        assert_ne!(ka1, kb, "distinct long project scopes must not collide after clamping");
    }

    #[test]
    fn prompt_cache_key_isolates_concurrent_tasks_and_roles_deterministically() {
        let k_exp_1 = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Explicit, None, "turn", None);
        let k_exp_2 = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Explicit, None, "turn", None);
        let k_imp = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Implicit, None, "turn", None);
        let k_aud = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Auditor),
            "turn",
            None,
        );
        let k_rev = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Reviewer),
            "turn",
            None,
        );
        let k_intake = build_prompt_cache_key(Some("proj-a"), ConsoleAgentRole::Explicit, None, "intake", None);
        let k_global = build_prompt_cache_key(None, ConsoleAgentRole::Ceo, None, "turn", None);

        let k_task_w1_a = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            "turn",
            Some("task-11111111"),
        );
        let k_task_w1_b = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            "turn",
            Some("task-11111111"),
        );
        let k_task_w2 = build_prompt_cache_key(
            Some("proj-a"),
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            "turn",
            Some("task-22222222"),
        );

        assert_eq!(k_exp_1, k_exp_2);
        assert_eq!(k_exp_1, "ha-proj-proj-a-explicit");
        assert_eq!(k_imp, "ha-proj-proj-a-implicit");
        assert_eq!(k_aud, "ha-proj-proj-a-auditor");
        assert_eq!(k_rev, "ha-proj-proj-a-reviewer");
        assert_eq!(k_intake, "ha-proj-proj-a-intake-explicit");
        assert_eq!(k_global, format!("ha-proj-{}-ceo", ha_types::DEFAULT_GLOBAL_PROJECT_ID));
        assert_eq!(k_task_w1_a, k_task_w1_b);
        assert_eq!(k_task_w1_a, "ha-task-task-11111111-worker");
        assert_eq!(k_task_w2, "ha-task-task-22222222-worker");
        assert_ne!(k_task_w1_a, k_task_w2, "concurrent tasks in same project must not thrash each other's KV cache");
        assert_ne!(k_exp_1, k_imp);
        assert_ne!(k_imp, k_aud);
        assert_ne!(k_aud, k_rev);
        assert_ne!(k_exp_1, k_intake);
    }

    #[test]
    fn checkpoints_context_prompt_is_strictly_append_only_across_turns() {
        let mk = |id: &str, title: &str, summary: &str| CheckpointData {
            checkpoint_id: id.into(),
            turn_count: 1,
            outcome: "succeeded".into(),
            title: title.into(),
            summary: summary.into(),
            detail: "full detail".into(),
            created_at: "2026-12-05T10:00:00Z".into(),
            ..Default::default()
        };
        let c1 = mk("c1", "Step 1", "Summary 1");
        let c2 = mk("c2", "Step 2", "Summary 2");
        let c3 = mk("c3", "Step 3", "Summary 3");
        let p_turn_2 = build_checkpoints_context_prompt(&[c1.clone(), c2.clone()]);
        let p_turn_3 = build_checkpoints_context_prompt(&[c1, c2, c3]);
        assert!(
            p_turn_3.starts_with(&p_turn_2),
            "appending a new checkpoint must preserve byte-identical prefix of earlier checkpoints for KV cache reuse\n--- turn 2 ---\n{p_turn_2}\n--- turn 3 ---\n{p_turn_3}"
        );
    }

    #[test]
    fn persona_and_user_profile_handles_missing_files_and_orders_soul_before_user() {
        assert!(build_persona_and_user_reference_message(None, None).is_none());
        assert!(build_persona_and_user_reference_message(Some("   "), Some("")).is_none());

        let only_user = build_persona_and_user_reference_message(None, Some("简洁直接回复"))
            .expect("user-only should render");
        assert!(only_user.contains("USER.md"));
        assert!(!only_user.contains("SOUL.md"));

        let only_soul = build_persona_and_user_reference_message(Some("冷静果断"), None)
            .expect("soul-only should render");
        assert!(only_soul.contains("SOUL.md"));
        assert!(!only_soul.contains("USER.md"));

        let both = build_persona_and_user_reference_message(Some("SOUL_BODY"), Some("USER_BODY"))
            .expect("both should render");
        let idx_soul = both.find("SOUL_BODY").unwrap();
        let idx_user = both.find("USER_BODY").unwrap();
        assert!(idx_soul < idx_user, "SOUL.md must precede USER.md for prefix stability");
    }

    #[test]
    fn sanitize_tool_call_pairing_repairs_mid_batch_interrupted_calls_and_drops_orphans() {
        let mk_tc = |id: &str, name: &str| ha_types::ToolCall {
            call_id: id.into(),
            name: name.into(),
            arguments: std::collections::BTreeMap::new(),
        };
        let mut msgs = vec![
            ModelMessage {
                role: MessageRole::User,
                content: "run checks".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: MessageRole::Assistant,
                content: String::new(),
                images: vec![],
                tool_calls: vec![
                    mk_tc("call_1", "exec_command"),
                    mk_tc("call_2", "exec_command"),
                    mk_tc("call_3", "read_file"),
                ],
                tool_call_id: None,
            },
            // Only call_1 recorded before abort/block (exact task-c968044f 400 failure mode!)
            ModelMessage {
                role: MessageRole::Tool,
                content: "ok".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: Some("call_1".into()),
            },
            // User resumes after approval
            ModelMessage {
                role: MessageRole::User,
                content: "approved, continue".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            },
            // Stray orphan tool output
            ModelMessage {
                role: MessageRole::Tool,
                content: "orphan".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: Some("call_ghost".into()),
            },
        ];

        let (synthesized, dropped) = sanitize_tool_call_pairing(&mut msgs);
        assert_eq!(synthesized, 2, "must synthesize missing outputs for call_2 and call_3");
        assert_eq!(dropped, 1, "must drop orphan call_ghost output");
        // Second pass must be a 0-mutation no-op
        assert_eq!(sanitize_tool_call_pairing(&mut msgs), (0, 0));
        // Verify exact message order: User, Assistant, Tool(1), Tool(2), Tool(3), User
        assert_eq!(msgs.len(), 6);
        assert_eq!(msgs[2].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(msgs[3].tool_call_id.as_deref(), Some("call_2"));
        assert_eq!(msgs[4].tool_call_id.as_deref(), Some("call_3"));
        assert_eq!(msgs[5].role, MessageRole::User);
    }

    #[test]
    fn role_workspace_instruction_chip_skips_orchestrator_agents_md_and_lifts_worker_16k_cap() {
        let dir = std::env::temp_dir().join(format!("ha-ctx-role-chip-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let long_agents = format!("# Project Rules\n{}\nFINAL_TAIL_MARKER_14500", "A".repeat(14_400));
        std::fs::write(dir.join("AGENTS.md"), &long_agents).unwrap();
        let cwd = dir.to_str().unwrap();

        for orch in ["ceo", "explicit", "implicit", "memory"] {
            let prompt = assemble_static_system_prompt_for_role_id(
                orch,
                "Role Header",
                Some(cwd),
                Some(&["internal-tools"]),
            );
            assert!(
                !prompt.contains("## Project AGENTS.md"),
                "orchestrator `{orch}` must not inject coding Project AGENTS.md"
            );
        }

        for leaf in ["worker", "reviewer", "auditor"] {
            let prompt = assemble_static_system_prompt_for_role_id(
                leaf,
                "Leaf Header",
                Some(cwd),
                Some(&["internal-tools"]),
            );
            assert!(
                prompt.contains("FINAL_TAIL_MARKER_14500") && !prompt.contains("...(truncated)"),
                "leaf `{leaf}` must receive complete 14.5k AGENTS.md without 3000-char truncation"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skill_md_edit_invalidates_scan_stamp_and_updates_description() {
        let dir = std::env::temp_dir().join(format!("ha-ctx-skill-stamp-{}", uuid::Uuid::new_v4().simple()));
        let skill_dir = dir.join(".agents").join("skills").join("demo-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_md = skill_dir.join("SKILL.md");
        std::fs::write(&skill_md, "---\ndescription: v1 description\n---\nbody\n").unwrap();
        let cwd = dir.to_str().unwrap();

        let scan1 = scan_workspace_instructions_from_disk(Some(cwd));
        assert!(is_raw_workspace_scan_fresh(&scan1));
        assert!(scan1
            .all_skills
            .iter()
            .any(|s| s.name == "demo-skill" && s.description == "v1 description"));

        // Edit SKILL.md without adding/removing directory entries in parent dir.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&skill_md, "---\ndescription: v2 updated description\n---\nbody\n").unwrap();
        assert!(
            !is_raw_workspace_scan_fresh(&scan1),
            "editing an existing SKILL.md must invalidate scan stamp even when parent dir entries are unchanged"
        );

        let scan2 = scan_workspace_instructions_from_disk(Some(cwd));
        assert!(is_raw_workspace_scan_fresh(&scan2));
        assert!(scan2
            .all_skills
            .iter()
            .any(|s| s.name == "demo-skill" && s.description == "v2 updated description"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_role_workspace_policy_row_fails_closed() {
        let conflict_table = &[
            RoleWorkspaceInstructionPolicyRow {
                role_id: "worker",
                inject_global_agents_md: false,
                inject_project_agents_md: true,
                inject_local_browser_env: true,
                agents_md_max_chars: 16_000,
                filter_global_skills_by_routed: true,
                max_skills: 12,
            },
            RoleWorkspaceInstructionPolicyRow {
                role_id: "worker",
                inject_global_agents_md: true,
                inject_project_agents_md: true,
                inject_local_browser_env: true,
                agents_md_max_chars: 8_000,
                filter_global_skills_by_routed: true,
                max_skills: 12,
            },
        ];
        let err = lookup_role_workspace_instruction_policy(conflict_table, "worker")
            .expect_err("duplicate role_id rows must fail closed");
        assert!(err.contains("conflict"), "unexpected error: {err}");
    }

    #[test]
    fn local_web_search_strategy_table_covers_all_8_combinations_uniquely() {
        for nn in [false, true] {
            for ego in [false, true] {
                for chrome in [false, true] {
                    let strat = lookup_local_web_search_strategy_rule_in_table(
                        LOCAL_WEB_SEARCH_STRATEGY_TABLE,
                        LocalWebSearchStrategyFacts {
                            has_nn_browser: nn,
                            has_ego_browser: ego,
                            has_system_chrome: chrome,
                        },
                    )
                    .expect("unique match required for every boolean combination")
                    .strategy;
                    let expected = match (nn, ego, chrome) {
                        (true, true, _) => LocalWebSearchStrategy::NnBrowserOverEgo,
                        (true, false, true) => LocalWebSearchStrategy::NnBrowserOverSystemChrome,
                        (true, false, false) => LocalWebSearchStrategy::NnBrowserMissingBackend,
                        (false, true, _) => LocalWebSearchStrategy::EgoBrowserDirect,
                        (false, false, true) => LocalWebSearchStrategy::SystemChromeOrBrowserBridge,
                        (false, false, false) => LocalWebSearchStrategy::NoLocalBrowserFallback,
                    };
                    assert_eq!(strat, expected);
                }
            }
        }
    }

    #[test]
    fn probe_local_browser_capabilities_and_routed_skill_priority_work_together() {
        use std::os::unix::fs::PermissionsExt;

        let tmp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let base = tmp_root.join(format!("ha-probe-unit-{}", uuid::Uuid::new_v4().simple()));
        let home = base.join("home");
        let path_dir = base.join("bin");
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(home.join(".nn-node")).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        let mk_exec = |p: &std::path::Path| {
            std::fs::write(p, "#!/bin/sh\nexit 0\n").unwrap();
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(p, perms).unwrap();
        };

        let nn_bin = home.join(".local/bin/nn-browser");
        let ego_bin = home.join(".local/bin/ego-browser");
        mk_exec(&nn_bin);
        mk_exec(&ego_bin);
        std::fs::write(
            home.join(".nn-node/nn-browser-ego.json"),
            r#"{"name":"nn-browser-isolated","id":"Profile 3","alias":"iso-search"}"#,
        )
        .unwrap();

        let caps = probe_local_browser_capabilities_with_env(
            Some(&home),
            Some(path_dir.as_os_str()),
        );
        assert_eq!(caps.nn_browser_bin.as_deref(), Some(nn_bin.to_str().unwrap()));
        assert_eq!(caps.ego_browser_bin.as_deref(), Some(ego_bin.to_str().unwrap()));
        assert_eq!(caps.nn_browser_ego_profile_alias.as_deref(), Some("iso-search"));

        let env_block = render_local_browser_env_section(&caps).unwrap();
        assert!(env_block.contains("nn_browser_over_ego"));
        assert!(env_block.contains("iso-search"));
        assert!(env_block.contains(nn_bin.to_str().unwrap()));

        // Verify worker filters global skills by routed skills, skips Global AGENTS.md & browser env,
        // and exposes skill paths for lazy read_file loading.
        let mut all_skills = Vec::new();
        for i in 0..40 {
            all_skills.push(SkillSummaryItem {
                name: format!("aa-filler-{i:02}"),
                scope: "global".into(),
                description: "filler".into(),
                path: format!("/tmp/filler-{i:02}/SKILL.md"),
                tokens: 5,
            });
        }
        for name in ["internal-tools", "web-search", "qqbot-channel"] {
            all_skills.push(SkillSummaryItem {
                name: name.into(),
                scope: "humanagent".into(),
                description: format!("{name} skill"),
                path: format!("/tmp/{name}/SKILL.md"),
                tokens: 5,
            });
        }
        let scan = RawWorkspaceInstructionsScan {
            tracked_stamps: vec![],
            global_agents: Some(("/tmp/global/AGENTS.md".into(), "GLOBAL_ONLY_MARKER".into())),
            project_agents: None,
            all_skills,
            local_browser_caps: caps,
        };
        let bd = inspect_workspace_instructions_from_scan(
            ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE,
            "worker",
            &scan,
            Some(&["internal-tools", "web-search"]),
        )
        .unwrap();
        let names: Vec<&str> = bd.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["internal-tools", "web-search"]);
        assert!(bd.agents_md.is_empty(), "worker must skip Global AGENTS.md");
        assert!(bd.local_browser_env.is_none(), "worker static context must omit browser env");

        let prompt = assemble_static_system_prompt_from_scan(
            "worker",
            "Worker Header",
            &scan,
            Some(&["internal-tools", "web-search"]),
        )
        .unwrap();
        assert!(!prompt.contains("GLOBAL_ONLY_MARKER"));
        assert!(prompt.contains("/tmp/web-search/SKILL.md"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn skill_scope_admission_table_covers_all_32_combinations_uniquely() {
        for scope_kind in [
            SkillScopeKind::Workspace,
            SkillScopeKind::Humanagent,
            SkillScopeKind::Global,
            SkillScopeKind::Other,
        ] {
            for has_routed in [false, true] {
                for in_routed in [false, true] {
                    for filter_global in [false, true] {
                        let decision = evaluate_skill_scope_admission(
                            SKILL_SCOPE_ADMISSION_TABLE,
                            SkillScopeAdmissionFacts {
                                scope_kind,
                                has_routed_skills: has_routed,
                                in_routed_skills: in_routed,
                                filter_global_skills_by_routed: filter_global,
                            },
                        )
                        .expect("unique match required for every boolean combination");
                        let expected = match (scope_kind, has_routed, in_routed, filter_global) {
                            (SkillScopeKind::Workspace, _, true, _)
                            | (SkillScopeKind::Other, _, true, _) => {
                                SkillAdmissionDecision::AdmitRoutedPriority
                            }
                            (SkillScopeKind::Workspace, _, false, _)
                            | (SkillScopeKind::Other, _, false, _) => {
                                SkillAdmissionDecision::AdmitStandard
                            }
                            (SkillScopeKind::Humanagent, true, true, _) => {
                                SkillAdmissionDecision::AdmitRoutedPriority
                            }
                            (SkillScopeKind::Humanagent, true, false, _) => {
                                SkillAdmissionDecision::Drop
                            }
                            (SkillScopeKind::Humanagent, false, _, _) => {
                                SkillAdmissionDecision::AdmitStandard
                            }
                            (SkillScopeKind::Global, true, true, _) => {
                                SkillAdmissionDecision::AdmitRoutedPriority
                            }
                            (SkillScopeKind::Global, true, false, true) => {
                                SkillAdmissionDecision::Drop
                            }
                            (SkillScopeKind::Global, true, false, false)
                            | (SkillScopeKind::Global, false, _, _) => {
                                SkillAdmissionDecision::AdmitStandard
                            }
                        };
                        assert_eq!(decision, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn browser_strategy_and_static_prompt_chips_inspect_cleanly_and_honor_cold_slot_table_swap() {
        use pipeline_runtime::ontology::{CompositeChip, Effect};

        let bs_insp = s5_local_browser_strategy_plan().inspect();
        assert_eq!(bs_insp.graph.id, "S5LocalBrowserStrategyPlan");
        assert_eq!(
            bs_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["AdjudicateLocalBrowserStrategy", "RenderLocalBrowserEnvSection"]
        );
        assert!(bs_insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
        pipeline_runtime::graph_topology(&bs_insp.graph).unwrap();

        let sp_insp = s5_static_system_prompt_plan().inspect();
        assert_eq!(sp_insp.graph.id, "S5StaticSystemPromptPlan");
        assert_eq!(
            sp_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "SelectRoleWorkspaceBreakdown",
                "ResolveLocalBrowserEnv",
                "RenderStaticSystemPromptBlocks",
            ]
        );
        assert!(sp_insp.execution.iter().all(|s| s.effect == Some(Effect::Pure)));
        pipeline_runtime::graph_topology(&sp_insp.graph).unwrap();

        for row in ROLE_WORKSPACE_INSTRUCTION_POLICY_TABLE {
            assert!(
                !row.inject_global_agents_md && !row.inject_local_browser_env,
                "role `{}` policy must not statically inject Global AGENTS.md or browser env",
                row.role_id
            );
        }

        static CUSTOM_ROWS_WITH_BROWSER: &[RoleWorkspaceInstructionPolicyRow] = &[
            RoleWorkspaceInstructionPolicyRow {
                role_id: "explicit",
                inject_global_agents_md: false,
                inject_project_agents_md: false,
                inject_local_browser_env: true,
                agents_md_max_chars: 0,
                filter_global_skills_by_routed: true,
                max_skills: 8,
            },
        ];
        static SWAPPED_RULES: &[LocalWebSearchStrategyRule] = &[LocalWebSearchStrategyRule {
            has_nn_browser: None,
            has_ego_browser: None,
            has_system_chrome: None,
            strategy: LocalWebSearchStrategy::NnBrowserOverEgo,
            strategy_id: "swapped_cold_slot_strategy",
            guidance: "SWAPPED_COLD_SLOT_GUIDANCE_MARKER",
        }];
        let custom_table = WorkspaceInstructionPolicyTable {
            rows: CUSTOM_ROWS_WITH_BROWSER,
            skill_admission_rows: SKILL_SCOPE_ADMISSION_TABLE,
            browser_strategy_table: LocalBrowserStrategyTable {
                strategy_rows: SWAPPED_RULES,
            },
        };
        let scan = RawWorkspaceInstructionsScan::default();
        let prompt = s5_static_system_prompt_plan()
            .run(
                &custom_table,
                StaticPromptAssembleRequest {
                    role_id: "explicit",
                    role_prompt: "Explicit Role",
                    raw_scan: &scan,
                    routed_skills: Some(&["internal-tools"]),
                },
            )
            .unwrap();
        assert!(prompt.contains("swapped_cold_slot_strategy"));
        assert!(prompt.contains("SWAPPED_COLD_SLOT_GUIDANCE_MARKER"));
    }

    #[test]
    fn turn_telemetry_nudge_table_escalates_progressively_and_respects_active_subagents() {
        let mk_snap = |role_class, step_index, turn_elapsed_secs, active_subagents| {
            TurnTelemetrySnapshot {
                turn_count: 2,
                step_index,
                tool_calls_used: step_index * 2,
                turn_elapsed_secs,
                active_subagents,
                role_class,
                role_label: role_class.as_label(),
                now_iso: "2026-12-20T04:50:12Z",
            }
        };

        // Implicit: steps 1..=9 under 180s emit pure telemetry without any nudge.
        for step in [1, 5, 9] {
            let snap = mk_snap(TelemetryRoleClass::Implicit, step, 179, 0);
            assert!(evaluate_turn_telemetry_nudge(&snap).is_none());
            let msg = build_turn_telemetry_tail_message(&snap);
            assert!(msg.content.starts_with("<turn-telemetry>\n"));
            assert!(msg.content.ends_with("\n</turn-telemetry>"));
            assert!(!msg.content.contains("signal="));
        }

        // Implicit progressive escalation by step count.
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 10, 30, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l1")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 18, 30, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l2")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 30, 30, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l3")
        );

        // Implicit progressive escalation by elapsed duration.
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 3, 180, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l1")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 3, 360, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l2")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, 3, 600, 0))
                .map(|r| r.signal_code),
            Some("soft_fanout_check_l3")
        );

        // Active subagents suppress fanout nudges at every tier.
        for (step, secs) in [(10, 180), (18, 360), (30, 600)] {
            assert!(
                evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Implicit, step, secs, 1))
                    .is_none()
            );
        }

        // User-facing (explicit / ceo) progressive escalation.
        assert!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 9, 179, 0))
                .is_none()
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 10, 20, 0))
                .map(|r| r.signal_code),
            Some("soft_handoff_check_l1")
        );
        assert_eq!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 20, 20, 0))
                .map(|r| r.signal_code),
            Some("soft_handoff_check_l2")
        );
        assert!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::UserFacing, 25, 600, 1))
                .is_none()
        );

        // Leaf (worker) only triggers at >= 25 steps / >= 600s.
        assert!(
            evaluate_turn_telemetry_nudge(&mk_snap(TelemetryRoleClass::Leaf, 15, 300, 0)).is_none()
        );
        let leaf_snap = mk_snap(TelemetryRoleClass::Leaf, 25, 120, 0);
        assert_eq!(
            evaluate_turn_telemetry_nudge(&leaf_snap).map(|r| r.signal_code),
            Some("soft_progress_check_l1")
        );
        let leaf_msg = build_turn_telemetry_tail_message(&leaf_snap);
        assert!(leaf_msg.content.contains("signal=soft_progress_check_l1"));
    }
}
