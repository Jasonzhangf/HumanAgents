//! Zero-I/O table-driven pre-closeout checklist policy, WAL-derived task resource
//! ledger (browsers, worktrees, detached exec jobs, soft temp artifacts), in-use
//! reminders, and fault-tolerant closeout metadata (`learned`, `note`,
//! `closeoutChecklist`) extractor.
//!
//! Design invariants:
//! - Strictly NON-FORCED: never auto-kills processes or permanently blocks exit.
//! - Checklist validation is strictly fault-tolerant: any non-empty checklist
//!   value counts as provided.
//! - Unclosed tracked browsers trigger at most ONE evidence-backed soft reminder
//!   per `owner_epoch` (unless `note` already explains retention/handoff/cleanup),
//!   including on `failed`/`stopped` closeouts and `Reviewer`/`Auditor` roles.
//! - Retained tracked open resources are appended to `note` on exit so parent
//!   tasks and downstream handoffs see what remained open.

use ha_types::{CloseoutChecklist, CloseoutMetadata, JournalEntry};
use pipeline_runtime::operators::lut::contains_key;
use serde_json::{Number, Value};
use std::collections::BTreeMap;

/// Journal event emitted once when the 1-shot pre-closeout reminder fires.
pub const PRE_CLOSE_PROMPTED_EVENT_KIND: &str = "turn.pre_close_prompted";

/// Exact tool names treated as write/external side-effect operations.
pub const SIDE_EFFECT_TOOLS: &[(&str, ())] = &[
    ("write_file", ()),
    ("edit_file", ()),
    ("fs.multi_edit", ()),
    ("fs.regex_replace", ()),
    ("exec_command", ()),
    ("exec.run", ()),
    ("remote.exec", ()),
    ("browser.op", ()),
    ("cua.action", ()),
    ("cua.click", ()),
    ("cua.type", ()),
    ("cua.key", ()),
    ("cua.scroll", ()),
    ("cua.drag", ()),
    ("mcp.call", ()),
    ("qqbot.send", ()),
    ("ota.release", ()),
];

/// Tool name prefixes treated as external side-effect operations.
pub const SIDE_EFFECT_TOOL_PREFIXES: &[&str] = &["cua."];

/// `exec.op` actions that are strictly read-only inspection.
pub const READONLY_EXEC_OP_ACTIONS: &[(&str, ())] = &[
    ("status", ()),
    ("logs", ()),
    ("list", ()),
];

/// Role suffixes / subagent role names exempt from generic checklist nudges.
pub const NON_NUDGED_ROLE_KEYS: &[(&str, ())] = &[
    ("memory", ()),
    ("patrol", ()),
    ("reviewer", ()),
    ("auditor", ()),
];

/// Background daemon roles exempt even from open-browser nudges.
pub const DAEMON_EXEMPT_ROLE_KEYS: &[(&str, ())] = &[("memory", ()), ("patrol", ())];

/// Delivery outcomes exempt from generic checklist nudges.
pub const NON_NUDGED_DELIVERY_OUTCOMES: &[(&str, ())] = &[
    ("handed_off", ()),
    ("investigated_only", ()),
];

/// Command binaries treated as pure read-only inspection (never counted as launching browsers).
const READONLY_INSPECT_BINS: &[(&str, ())] = &[
    ("rg", ()),
    ("grep", ()),
    ("egrep", ()),
    ("fgrep", ()),
    ("head", ()),
    ("tail", ()),
    ("sed", ()),
    ("awk", ()),
    ("nl", ()),
    ("cat", ()),
    ("less", ()),
    ("more", ()),
    ("ls", ()),
    ("find", ()),
    ("wc", ()),
    ("which", ()),
    ("type", ()),
    ("stat", ()),
    ("file", ()),
    ("echo", ()),
    ("printf", ()),
    ("diff", ()),
    ("shasum", ()),
    ("sha256sum", ()),
];

/// Keywords indicating an external standalone Chrome / Playwright / Puppeteer launch.
const STANDALONE_BROWSER_KEYWORDS: &[&str] = &[
    "sync_playwright",
    "async_playwright",
    "chromium.launch",
    "playwright",
    "google-chrome",
    "google chrome",
    "puppeteer",
    "chromium",
    "headless=false",
    "drive.py",
];

/// Path fragments treated as soft scratch/temp artifacts (unverifiable cleanup).
const SOFT_TEMP_MARKERS: &[&str] = &[
    ".live-qa/",
    ".ha-tmp/",
    "/tmp/",
    "scratch/",
    ".bak",
];

/// Keywords in `note` that indicate the agent explicitly accounted for resource state.
const RETENTION_NOTE_KEYWORDS: &[&str] = &[
    "keep",
    "kept",
    "retain",
    "retained",
    "hand",
    "交接",
    "保留",
    "托管",
    "已关",
    "已清",
    "closed",
    "cleaned",
    "finish",
    "async",
    "后台",
    "running",
    "downstream",
    "下游",
];

const EGO_SPACE_CALLS: &[&str] = &[
    "createTaskSpace(",
    "useTaskSpace(",
    "claimTaskSpace(",
    "takeOverTaskSpace(",
];

const LEARNED_KEYS: &[&str] = &["learned", "lesson", "lessons"];
const NOTE_KEYS: &[&str] = &["note", "notes", "cleanupNote"];
const CHECKLIST_KEYS: &[&str] = &["closeoutChecklist", "closeout_checklist", "checklist"];

const FALSE_BOOL_TOKENS: &[(&str, ())] = &[
    ("false", ()),
    ("0", ()),
    ("no", ()),
    ("n", ()),
    ("off", ()),
];

pub const PRE_CLOSE_NUDGE_MESSAGE: &str = "Quick closeout check before finishing this succeeded turn (you ran write/exec/external tools): 1) goalsDone — are all requested goals complete? 2) verified — were changes/outputs verified (or true if N/A)? 3) resourcesCleaned — were temp files, background processes, worktrees, or ad-hoc resources created in this turn cleaned up (or true if none)? If anything remains, finish or clean it now; otherwise re-call `turn.end` / `task.close` with `closeoutChecklist: {\"goalsDone\": true, \"verified\": true, \"resourcesCleaned\": true}` (optional `learned` and `note` are also persisted to the checkpoint).";

pub const CONTRADICTORY_CLOSEOUT_MESSAGE: &str = "Contradictory closeout rejected: you explicitly set closeoutChecklist.verified=false or goalsDone=false while requesting outcome=\"succeeded\". Either run 1 verification step and update the checklist truthfully, or close with an accurate non-succeeded outcome (\"stopped\" / \"failed\").";

pub const WRITE_THEN_VERIFY_MESSAGE: &str = "Write-Then-Verify reminder: you modified workspace files without a post-write verification step. This closeout was allowed (non-blocking), and you should verify the changed files or note the exemption clearly in future closeouts.";

const CONFIRMED_FILE_WRITE_TOOLS: &[(&str, ())] = &[
    ("write_file", ()),
    ("edit_file", ()),
    ("file.write", ()),
    ("file.edit", ()),
    ("fs.multi_edit", ()),
    ("fs.regex_replace", ()),
];

const VERIFICATION_TOOLS: &[(&str, ())] = &[
    ("exec_command", ()),
    ("exec.run", ()),
    ("exec.op", ()),
    ("remote.exec", ()),
    ("read_file", ()),
    ("file.read", ()),
    ("fs.read_batch", ()),
    ("browser.op", ()),
    ("read_image", ()),
    ("task.accept", ()),
    ("review.write_report", ()),
];

const VERIFICATION_EXEMPTION_NOTE_KEYWORDS: &[&str] = &[
    "n/a",
    "doc-only",
    "docs-only",
    "comment-only",
    "unverifiable",
    "verified externally",
    "no build",
    "无需编译",
    "纯文档",
    "已人工核验",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedResourceKind {
    BrowserOpSession,
    EgoBrowserTaskSpace,
    ExternalBrowserCmd,
    Worktree,
    ManagedExecJob,
    SoftTempArtifact,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedResource {
    pub kind: TrackedResourceKind,
    pub key: String,
    pub label: String,
    pub unverifiable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskResourceLedger {
    pub open_browsers: Vec<TrackedResource>,
    pub open_worktrees: Vec<TrackedResource>,
    pub open_exec_jobs: Vec<TrackedResource>,
    pub soft_unverifiable: Vec<TrackedResource>,
    pub used_standalone_chrome_or_playwright: bool,
    pub used_direct_gh_pr_merge_with_open_worktree: bool,
    pub used_forbidden_worktree_path: bool,
}

impl TaskResourceLedger {
    pub fn has_open_browser(&self) -> bool {
        !self.open_browsers.is_empty()
    }

    pub fn has_any_open_tracked(&self) -> bool {
        !self.open_browsers.is_empty()
            || !self.open_worktrees.is_empty()
            || !self.open_exec_jobs.is_empty()
    }

    pub fn has_soft_unverifiable(&self) -> bool {
        !self.open_worktrees.is_empty()
            || !self.open_exec_jobs.is_empty()
            || !self.soft_unverifiable.is_empty()
    }

    /// Merges open resources and side-effect flags from a direct child worker's WAL ledger
    /// into the parent/Lead ledger so terminal closeout surfaces uncleaned child resources.
    pub fn merge_child_ledger(&mut self, child_task_id: &str, child: &TaskResourceLedger) {
        let merge_list = |dst: &mut Vec<TrackedResource>, src: &[TrackedResource]| {
            for r in src {
                upsert_resource(
                    dst,
                    TrackedResource {
                        kind: r.kind,
                        key: format!("child:{child_task_id}:{}", r.key),
                        label: format!("[child:{child_task_id}] {}", r.label),
                        unverifiable: r.unverifiable,
                    },
                );
            }
        };
        merge_list(&mut self.open_browsers, &child.open_browsers);
        merge_list(&mut self.open_worktrees, &child.open_worktrees);
        merge_list(&mut self.open_exec_jobs, &child.open_exec_jobs);
        merge_list(&mut self.soft_unverifiable, &child.soft_unverifiable);
        self.used_standalone_chrome_or_playwright |= child.used_standalone_chrome_or_playwright;
        self.used_direct_gh_pr_merge_with_open_worktree |=
            child.used_direct_gh_pr_merge_with_open_worktree;
        self.used_forbidden_worktree_path |= child.used_forbidden_worktree_path;
    }

    /// Compact comma-separated summary of concrete open tracked resources
    /// (browsers, worktrees, detached exec jobs).
    pub fn compact_open_summary(&self) -> Option<String> {
        let mut parts = Vec::new();
        for r in self
            .open_browsers
            .iter()
            .chain(self.open_worktrees.iter())
            .chain(self.open_exec_jobs.iter())
        {
            parts.push(r.label.clone());
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(", "))
        }
    }
}

fn upsert_resource(list: &mut Vec<TrackedResource>, item: TrackedResource) {
    if let Some(existing) = list.iter_mut().find(|r| r.key == item.key) {
        *existing = item;
    } else {
        list.push(item);
    }
}

fn remove_resource_by_key(list: &mut Vec<TrackedResource>, key: &str) {
    list.retain(|r| r.key != key);
}

fn extract_quoted_arg(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let quote = trimmed.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &trimmed[quote.len_utf8()..];
    let end = rest.find(quote)?;
    let value = rest[..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn parse_ego_space_names(cmd: &str) -> Vec<String> {
    let mut names = Vec::new();
    for marker in EGO_SPACE_CALLS {
        let mut start = 0usize;
        while let Some(pos) = cmd[start..].find(marker) {
            let after = start + pos + marker.len();
            if let Some(name) = extract_quoted_arg(&cmd[after..]) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            start = after;
        }
    }
    names
}

const EGO_BROWSER_INFO_ARGS: &[(&str, ())] = &[
    ("skill", ()),
    ("help", ()),
    ("--help", ()),
    ("-h", ()),
    ("--version", ()),
    ("-v", ()),
];

fn is_ego_browser_help_or_skill(cmd: &str) -> bool {
    let mut found_ego = false;
    for seg in split_shell_segments(cmd) {
        let tokens = strip_shell_prefixes(&seg);
        let Some(first) = tokens.first() else {
            continue;
        };
        if basename(first) == "ego-browser" {
            found_ego = true;
            let next_non_flag = tokens
                .iter()
                .skip(1)
                .find(|t| !t.starts_with("--ego-server-name="));
            if let Some(arg) = next_non_flag {
                if contains_key(EGO_BROWSER_INFO_ARGS, arg).unwrap_or(false) {
                    continue;
                }
            }
            return false;
        }
    }
    found_ego
}

fn basename(token: &str) -> &str {
    token.rsplit('/').next().unwrap_or(token)
}

fn split_shell_segments(cmd: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' && !in_double {
            in_single = !in_single;
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            cur.push(c);
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if c == ';' || c == '\n' {
                if !cur.trim().is_empty() {
                    segments.push(cur.trim().to_string());
                }
                cur.clear();
                i += 1;
                continue;
            }
            if (c == '&' && chars.get(i + 1) == Some(&'&'))
                || (c == '|' && chars.get(i + 1) == Some(&'|'))
            {
                if !cur.trim().is_empty() {
                    segments.push(cur.trim().to_string());
                }
                cur.clear();
                i += 2;
                continue;
            }
            if c == '|' {
                if !cur.trim().is_empty() {
                    segments.push(cur.trim().to_string());
                }
                cur.clear();
                i += 1;
                continue;
            }
        }
        cur.push(c);
        i += 1;
    }
    if !cur.trim().is_empty() {
        segments.push(cur.trim().to_string());
    }
    segments
}

const SHELL_PREFIX_ARITY_TABLE: &[(&str, usize)] = &[
    ("env", 1),
    ("nohup", 1),
    ("exec", 1),
    ("command", 1),
    ("timeout", 2),
];

const NON_BROWSER_EXEC_BINS: &[(&str, ())] = &[
    ("ego-browser", ()),
    ("git", ()),
    ("nn-code", ()),
    ("nn-browser", ()),
];

const STANDALONE_BROWSER_DRIVER_BINS: &[(&str, ())] = &[
    ("node", ()),
    ("npx", ()),
    ("playwright", ()),
    ("sh", ()),
    ("bash", ()),
    ("google-chrome", ()),
    ("chromium", ()),
];

const STANDALONE_BROWSER_KIND_RULES: &[(&str, &str)] = &[
    ("playwright", "playwright"),
    ("drive.py", "playwright"),
    ("puppeteer", "puppeteer"),
];

fn strip_shell_prefixes(seg: &str) -> Vec<&str> {
    let mut tokens: Vec<&str> = seg.split_whitespace().collect();
    while let Some(first) = tokens.first() {
        let b = basename(first);
        if let Some((_, drop_count)) =
            appsdk_table_engine::find_rule(SHELL_PREFIX_ARITY_TABLE, |(bin, _)| *bin == b)
                .expect("SHELL_PREFIX_ARITY_TABLE must be disjoint")
        {
            for _ in 0..(*drop_count).min(tokens.len()) {
                tokens.remove(0);
            }
            continue;
        }
        if first.contains('=') && !first.starts_with('-') && !first.contains('/') {
            tokens.remove(0);
            continue;
        }
        break;
    }
    tokens
}

fn detects_standalone_browser_exec(cmd: &str) -> Option<&'static str> {
    for seg in split_shell_segments(cmd) {
        let tokens = strip_shell_prefixes(&seg);
        let Some(first) = tokens.first() else {
            continue;
        };
        let b = basename(first);
        if contains_key(NON_BROWSER_EXEC_BINS, &b).unwrap_or(false)
            || contains_key(READONLY_INSPECT_BINS, &b).unwrap_or(false)
        {
            continue;
        }
        let seg_lower = seg.to_ascii_lowercase();
        let is_exec_driver = b.starts_with("python")
            || contains_key(STANDALONE_BROWSER_DRIVER_BINS, &b).unwrap_or(false)
            || b.ends_with("drive.py")
            || seg_lower.contains("google chrome.app");
        if is_exec_driver
            && STANDALONE_BROWSER_KEYWORDS
                .iter()
                .any(|kw| seg_lower.contains(kw))
        {
            let rows: Vec<&(&str, &str)> = STANDALONE_BROWSER_KIND_RULES.iter().collect();
            return Some(
                appsdk_table_engine::decide(
                    &rows,
                    appsdk_table_engine::Mode::Ordered,
                    |row| seg_lower.contains(row.0),
                    |row| Ok(row.1),
                )
                .expect("STANDALONE_BROWSER_KIND_RULES evaluation must succeed")
                .into_iter()
                .next()
                .unwrap_or("chrome"),
            );
        }
    }
    None
}

/// Parses `ego-browser` output status lines such as:
/// `[7 "trip" ready: p1 "Flights"; 9 "notes" finished: p2 "Sign in" (user)]`
fn parse_ego_status_lines(output: &str) -> Vec<(String, bool)> {
    let mut updates = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if !(trimmed.starts_with('[') && trimmed.ends_with(']')) {
            continue;
        }
        let inner = &trimmed[1..trimmed.len() - 1];
        for part in inner.split(';') {
            let part = part.trim();
            let Some(q1) = part.find('"') else {
                continue;
            };
            let rest = &part[q1 + 1..];
            let Some(q2) = rest.find('"') else {
                continue;
            };
            let name = rest[..q2].trim();
            if name.is_empty() {
                continue;
            }
            let state_tail = rest[q2 + 1..].trim_start().to_ascii_lowercase();
            let is_open = if state_tail.starts_with("ready") || state_tail.starts_with("user_control")
            {
                Some(true)
            } else if state_tail.starts_with("finished") || state_tail.starts_with("closed") {
                Some(false)
            } else {
                None
            };
            if let Some(open) = is_open {
                updates.push((name.to_string(), open));
            }
        }
    }
    updates
}

fn extract_shell_command(args: &Value) -> Option<&str> {
    args.get("command")
        .or_else(|| args.get("cmd"))
        .or_else(|| args.get("script"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

const FORBIDDEN_WORKTREE_PREFIXES: &[&str] = &[
    "/Volumes/extension/worktrees/",
    "/tmp/",
    "/private/tmp/",
    "/Volumes/Intel/",
];

const WORKTREE_ADD_COMMANDS: &[(&[&str], bool)] = &[
    (&["wt-new"], false),
    (&["git", "worktree", "add"], true),
];

fn match_command_prefix(tokens: &[&str], prefix: &[&str]) -> bool {
    tokens.len() >= prefix.len()
        && basename(tokens[0]) == prefix[0]
        && tokens[1..prefix.len()] == prefix[1..]
}

fn extract_worktree_added(cmd: &str) -> (Vec<(String, String)>, bool) {
    let mut out = Vec::new();
    let mut used_forbidden = false;
    for seg in split_shell_segments(cmd) {
        let tokens = strip_shell_prefixes(&seg);
        let Some((prefix, check_forbidden)) =
            appsdk_table_engine::find_rule(WORKTREE_ADD_COMMANDS, |(prefix, _)| {
                match_command_prefix(&tokens, prefix)
            })
            .expect("WORKTREE_ADD_COMMANDS must be disjoint")
        else {
            continue;
        };
        if let Some(arg) = first_positional_after_flags(&tokens, prefix.len()) {
            let label = if *check_forbidden {
                let raw_path = arg.trim_matches(|c| c == '"' || c == '\'');
                if FORBIDDEN_WORKTREE_PREFIXES
                    .iter()
                    .any(|forbidden| raw_path.starts_with(forbidden))
                {
                    used_forbidden = true;
                }
                basename(raw_path)
            } else {
                arg
            };
            let key = format!("worktree:{label}");
            out.push((key.clone(), key));
        }
    }
    (out, used_forbidden)
}

fn detects_direct_gh_pr_merge(cmd: &str) -> bool {
    for seg in split_shell_segments(cmd) {
        let tokens = strip_shell_prefixes(&seg);
        if tokens.first().map(|t| basename(t)) == Some("gh")
            && tokens.get(1) == Some(&"pr")
            && tokens.get(2) == Some(&"merge")
        {
            return true;
        }
    }
    false
}

const VALUE_BEARING_SHELL_FLAGS: &[(&str, ())] = &[
    ("--repo", ()),
    ("--base", ()),
    ("--mode", ()),
    ("--merge-method", ()),
    ("--title", ()),
    ("--body", ()),
    ("--body-file", ()),
    ("--project", ()),
    ("--branch", ()),
    ("--prefix", ()),
    ("--playground", ()),
    ("--date", ()),
    ("--path", ()),
    ("--owner", ()),
    ("--min-age", ()),
];

fn first_positional_after_flags<'a>(tokens: &'a [&'a str], start: usize) -> Option<&'a str> {
    let mut i = start;
    while i < tokens.len() {
        let tok = tokens[i];
        if contains_key(VALUE_BEARING_SHELL_FLAGS, &tok).unwrap_or(false) {
            i += 2;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(tok);
    }
    None
}

fn strip_date_suffix(label: &str) -> &str {
    if label.len() > 9 {
        let split_at = label.len() - 9;
        let bytes = label.as_bytes();
        if bytes[split_at] == b'-' && bytes[split_at + 1..].iter().all(u8::is_ascii_digit) {
            return &label[..split_at];
        }
    }
    label
}

fn extract_wt_clean_paths<'a>(tokens: &'a [&'a str]) -> Vec<&'a str> {
    let mut paths = Vec::new();
    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "--path" {
            if let Some(val) = tokens.get(i + 1) {
                paths.push(*val);
                i += 2;
                continue;
            }
        } else if let Some(val) = tok.strip_prefix("--path=") {
            if !val.is_empty() {
                paths.push(val);
            }
        }
        i += 1;
    }
    paths
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorktreeCloseCmdKind {
    WtShip,
    WtClean,
    GitWorktreeRemove,
}

const WORKTREE_CLOSE_COMMANDS: &[(&[&str], WorktreeCloseCmdKind)] = &[
    (&["wt-ship"], WorktreeCloseCmdKind::WtShip),
    (&["wt-clean"], WorktreeCloseCmdKind::WtClean),
    (
        &["git", "worktree", "remove"],
        WorktreeCloseCmdKind::GitWorktreeRemove,
    ),
];

const WT_SHIP_KEEP_FLAGS: &[(&str, ())] = &[
    ("--keep-worktree", ()),
    ("--dry-run", ()),
];

fn handle_worktree_closed(cmd: &str, open_worktrees: &mut Vec<TrackedResource>) {
    for seg in split_shell_segments(cmd) {
        let tokens = strip_shell_prefixes(&seg);
        let Some((prefix, kind)) =
            appsdk_table_engine::find_rule(WORKTREE_CLOSE_COMMANDS, |(prefix, _)| {
                match_command_prefix(&tokens, prefix)
            })
            .expect("WORKTREE_CLOSE_COMMANDS must be disjoint")
        else {
            continue;
        };
        match kind {
            WorktreeCloseCmdKind::WtShip => {
                let has_keep = tokens
                    .iter()
                    .any(|t| contains_key(WT_SHIP_KEEP_FLAGS, t).unwrap_or(false));
                if has_keep {
                    continue;
                }
                if let Some(slug) = first_positional_after_flags(&tokens, prefix.len()) {
                    let key = format!("worktree:{slug}");
                    remove_resource_by_key(open_worktrees, &key);
                } else {
                    open_worktrees.pop();
                }
            }
            WorktreeCloseCmdKind::WtClean => {
                let has_apply = tokens.iter().any(|t| *t == "--apply");
                if !has_apply {
                    continue;
                }
                let targeted_paths = extract_wt_clean_paths(&tokens);
                if !targeted_paths.is_empty() {
                    for raw in targeted_paths {
                        let label = basename(
                            raw.trim_matches(|c| c == '"' || c == '\'')
                                .trim_end_matches('/'),
                        );
                        let stripped = strip_date_suffix(label);
                        remove_resource_by_key(open_worktrees, &format!("worktree:{label}"));
                        if stripped != label {
                            remove_resource_by_key(
                                open_worktrees,
                                &format!("worktree:{stripped}"),
                            );
                        }
                    }
                } else if let Some(slug) = first_positional_after_flags(&tokens, prefix.len()) {
                    let key = format!("worktree:{slug}");
                    remove_resource_by_key(open_worktrees, &key);
                } else {
                    open_worktrees.clear();
                }
            }
            WorktreeCloseCmdKind::GitWorktreeRemove => {
                if let Some(path) = first_positional_after_flags(&tokens, prefix.len()) {
                    let label = basename(path.trim_matches(|c| c == '"' || c == '\''));
                    remove_resource_by_key(open_worktrees, &format!("worktree:{label}"));
                }
            }
        }
    }
}

fn path_matches_soft_temp(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    SOFT_TEMP_MARKERS.iter().any(|m| lower.contains(m))
}

fn record_soft_temp_if_matched(
    ledger: &mut TaskResourceLedger,
    key: &str,
    label: &str,
) {
    upsert_resource(
        &mut ledger.soft_unverifiable,
        TrackedResource {
            kind: TrackedResourceKind::SoftTempArtifact,
            key: key.to_string(),
            label: label.to_string(),
            unverifiable: true,
        },
    );
}

fn cmd_creates_temp_artifact(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    if lower.contains("mktemp") {
        return true;
    }
    for seg in split_shell_segments(cmd) {
        let tokens = strip_shell_prefixes(&seg);
        let Some(first) = tokens.first() else {
            continue;
        };
        let b = basename(first);
        if contains_key(READONLY_INSPECT_BINS, &b).unwrap_or(false) {
            continue;
        }
        let seg_lower = seg.to_ascii_lowercase();
        let writes_file = seg_lower.contains('>')
            || seg_lower.contains("write_text")
            || seg_lower.contains("writefilesync")
            || b == "touch"
            || b == "mkdir"
            || b == "cp";
        if writes_file && path_matches_soft_temp(&seg_lower) {
            return true;
        }
    }
    false
}

/// Pure helper folding a direct child worker's `TaskResourceLedger` into its parent/Lead ledger.
pub fn merge_child_resource_ledger(
    parent: &mut TaskResourceLedger,
    child_task_id: &str,
    child: &TaskResourceLedger,
) {
    parent.merge_child_ledger(child_task_id, child);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerJournalKind {
    ToolCall,
    ToolResult,
}

const LEDGER_JOURNAL_KINDS: &[(&str, LedgerJournalKind)] = &[
    ("tool.call", LedgerJournalKind::ToolCall),
    ("tool.result", LedgerJournalKind::ToolResult),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerToolCallKind {
    BrowserOp,
    ExecCommand,
    FileWrite,
}

const LEDGER_TOOL_CALL_KINDS: &[(&str, LedgerToolCallKind)] = &[
    ("browser.op", LedgerToolCallKind::BrowserOp),
    ("exec_command", LedgerToolCallKind::ExecCommand),
    ("exec.run", LedgerToolCallKind::ExecCommand),
    ("exec.op", LedgerToolCallKind::ExecCommand),
    ("write_file", LedgerToolCallKind::FileWrite),
    ("edit_file", LedgerToolCallKind::FileWrite),
];

const EXEC_OP_STOP_ACTIONS: &[(&str, ())] = &[
    ("kill", ()),
    ("stop", ()),
    ("cancel", ()),
];

/// Pure WAL-derived task resource ledger scanning the ENTIRE task journal chronologically.
/// Zero I/O, crash-durable, and strictly advisory (never kills processes).
pub fn derive_task_resource_ledger(entries: &[JournalEntry]) -> TaskResourceLedger {
    let mut ledger = TaskResourceLedger::default();
    let mut saw_ego_calls: BTreeMap<String, bool> = BTreeMap::new();

    for entry in entries {
        let Some((_, entry_kind)) =
            appsdk_table_engine::find_rule(LEDGER_JOURNAL_KINDS, |(k, _)| {
                *k == entry.kind.as_str()
            })
            .expect("LEDGER_JOURNAL_KINDS must be disjoint")
        else {
            continue;
        };
        match entry_kind {
            LedgerJournalKind::ToolCall => {
                let Some(name) = entry.data.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let args = entry.data.get("arguments").unwrap_or(&Value::Null);
                let Some((_, tool_kind)) =
                    appsdk_table_engine::find_rule(LEDGER_TOOL_CALL_KINDS, |(t, _)| *t == name)
                        .expect("LEDGER_TOOL_CALL_KINDS must be disjoint")
                else {
                    continue;
                };
                match tool_kind {
                    LedgerToolCallKind::BrowserOp => {
                        let session_id = args
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("default");
                        let op = args
                            .get("op")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                            .unwrap_or_default();
                        let key = format!("browser.op:{session_id}");
                        if op == "close" {
                            remove_resource_by_key(&mut ledger.open_browsers, &key);
                        } else {
                            let space = args
                                .get("spaceName")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let label = match space {
                                Some(sn) => format!("browser.op:{session_id}({sn})"),
                                None => format!("browser.op:{session_id}"),
                            };
                            upsert_resource(
                                &mut ledger.open_browsers,
                                TrackedResource {
                                    kind: TrackedResourceKind::BrowserOpSession,
                                    key,
                                    label,
                                    unverifiable: false,
                                },
                            );
                        }
                    }
                    LedgerToolCallKind::ExecCommand => {
                        if name == "exec.op" {
                            let action = args
                                .get("action")
                                .and_then(Value::as_str)
                                .map(|s| s.trim().to_ascii_lowercase())
                                .unwrap_or_default();
                            if contains_key(EXEC_OP_STOP_ACTIONS, &action.as_str())
                                .unwrap_or(false)
                            {
                                if let Some(job_id) = args
                                    .get("jobId")
                                    .or_else(|| args.get("id"))
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    remove_resource_by_key(
                                        &mut ledger.open_exec_jobs,
                                        &format!("exec-job:{job_id}"),
                                    );
                                }
                                continue;
                            }
                            if contains_key(READONLY_EXEC_OP_ACTIONS, &action.as_str())
                                .unwrap_or(false)
                            {
                                continue;
                            }
                        }
                        let Some(cmd) = extract_shell_command(args) else {
                            continue;
                        };
                        if cmd.contains("ego-browser") && !is_ego_browser_help_or_skill(cmd) {
                            let call_id = entry
                                .data
                                .get("callId")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if !call_id.is_empty() {
                                saw_ego_calls.insert(call_id.to_string(), true);
                            }
                            let spaces = parse_ego_space_names(cmd);
                            let is_finish = cmd.contains(".finish(");
                            if is_finish {
                                if spaces.is_empty() {
                                    if let Some(pos) = ledger.open_browsers.iter().rposition(|r| {
                                        r.kind == TrackedResourceKind::EgoBrowserTaskSpace
                                    }) {
                                        ledger.open_browsers.remove(pos);
                                    }
                                } else {
                                    for sp in spaces {
                                        remove_resource_by_key(
                                            &mut ledger.open_browsers,
                                            &format!("ego-browser:{sp}"),
                                        );
                                    }
                                }
                            } else if spaces.is_empty() {
                                upsert_resource(
                                    &mut ledger.open_browsers,
                                    TrackedResource {
                                        kind: TrackedResourceKind::EgoBrowserTaskSpace,
                                        key: "ego-browser:default".to_string(),
                                        label: "ego-browser:default".to_string(),
                                        unverifiable: false,
                                    },
                                );
                            } else {
                                for sp in spaces {
                                    let key = format!("ego-browser:{sp}");
                                    upsert_resource(
                                        &mut ledger.open_browsers,
                                        TrackedResource {
                                            kind: TrackedResourceKind::EgoBrowserTaskSpace,
                                            key: key.clone(),
                                            label: key,
                                            unverifiable: false,
                                        },
                                    );
                                }
                            }
                        }
                        if let Some(kind_name) = detects_standalone_browser_exec(cmd) {
                            ledger.used_standalone_chrome_or_playwright = true;
                            let key = format!("external-browser:{kind_name}");
                            upsert_resource(
                                &mut ledger.open_browsers,
                                TrackedResource {
                                    kind: TrackedResourceKind::ExternalBrowserCmd,
                                    key: key.clone(),
                                    label: format!("{key}(未核实是否已退出)"),
                                    unverifiable: true,
                                },
                            );
                        }
                        let (added_wts, used_forbidden_wt) = extract_worktree_added(cmd);
                        if used_forbidden_wt {
                            ledger.used_forbidden_worktree_path = true;
                        }
                        for (wt_key, wt_label) in added_wts {
                            upsert_resource(
                                &mut ledger.open_worktrees,
                                TrackedResource {
                                    kind: TrackedResourceKind::Worktree,
                                    key: wt_key,
                                    label: wt_label,
                                    unverifiable: false,
                                },
                            );
                        }
                        if detects_direct_gh_pr_merge(cmd) && !ledger.open_worktrees.is_empty() {
                            ledger.used_direct_gh_pr_merge_with_open_worktree = true;
                        }
                        handle_worktree_closed(cmd, &mut ledger.open_worktrees);
                        if ledger.open_worktrees.is_empty() {
                            ledger.used_direct_gh_pr_merge_with_open_worktree = false;
                        }
                        if cmd_creates_temp_artifact(cmd) {
                            record_soft_temp_if_matched(
                                &mut ledger,
                                "temp:scratch-cmd",
                                "temp/scratch files (mktemp/.live-qa/.ha-tmp//tmp)",
                            );
                        }
                    }
                    LedgerToolCallKind::FileWrite => {
                        if let Some(path) = args
                            .get("path")
                            .or_else(|| args.get("filePath"))
                            .and_then(Value::as_str)
                        {
                            if path_matches_soft_temp(path) {
                                record_soft_temp_if_matched(
                                    &mut ledger,
                                    "temp:scratch-file",
                                    "temp/scratch files written",
                                );
                            }
                        }
                    }
                }
            }
            LedgerJournalKind::ToolResult => {
                let ok = entry.data.get("ok").and_then(Value::as_bool).unwrap_or(false);
                if !ok {
                    continue;
                }
                let output = entry
                    .data
                    .get("output")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let call_id = entry
                    .data
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let tool_name = entry
                    .data
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if saw_ego_calls.contains_key(call_id)
                    || (output.contains('[')
                        && (output.contains(" ready:")
                            || output.contains(" finished:")
                            || output.contains(" closed]")))
                {
                    for (space_name, is_open) in parse_ego_status_lines(output) {
                        let key = format!("ego-browser:{space_name}");
                        if is_open {
                            upsert_resource(
                                &mut ledger.open_browsers,
                                TrackedResource {
                                    kind: TrackedResourceKind::EgoBrowserTaskSpace,
                                    key: key.clone(),
                                    label: key,
                                    unverifiable: false,
                                },
                            );
                        } else {
                            remove_resource_by_key(&mut ledger.open_browsers, &key);
                        }
                    }
                }
                let is_exec_result = appsdk_table_engine::find_rule(
                    LEDGER_TOOL_CALL_KINDS,
                    |(t, _)| *t == tool_name,
                )
                .expect("LEDGER_TOOL_CALL_KINDS must be disjoint")
                .is_some_and(|(_, k)| *k == LedgerToolCallKind::ExecCommand);
                if is_exec_result && output.contains("jobId") {
                    if let Ok(parsed) = serde_json::from_str::<Value>(output) {
                        let detached = parsed
                            .get("autoDetached")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                            || parsed
                                .get("managed")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                        if detached {
                            if let Some(job_id) = parsed
                                .get("jobId")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                let key = format!("exec-job:{job_id}");
                                upsert_resource(
                                    &mut ledger.open_exec_jobs,
                                    TrackedResource {
                                        kind: TrackedResourceKind::ManagedExecJob,
                                        key: key.clone(),
                                        label: key,
                                        unverifiable: false,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    ledger
}

/// Returns a concise in-use resource reminder for the dynamic tool-round footer,
/// or `None` when no browser is open and no direct `gh pr merge` / forbidden worktree
/// path event occurred (zero noise during normal coding inside a clean `wt-new` worktree).
pub fn format_in_use_resource_reminder(ledger: &TaskResourceLedger) -> Option<String> {
    if ledger.open_browsers.is_empty()
        && !ledger.used_direct_gh_pr_merge_with_open_worktree
        && !ledger.used_forbidden_worktree_path
    {
        return None;
    }
    let mut parts = Vec::new();
    if !ledger.open_browsers.is_empty() {
        let browsers: Vec<&str> = ledger
            .open_browsers
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        parts.push(format!(
            "Open browser(s): {}. Close when done (`ego-browser`: `task.finish({{ keep: [] }})`; `browser.op`: `op=\"close\"`).",
            browsers.join(", ")
        ));
        if ledger.used_standalone_chrome_or_playwright {
            parts.push(
                "Prefer `ego-browser` (background TaskSpace) over standalone Chrome/Playwright."
                    .to_string(),
            );
        }
    }
    if ledger.used_direct_gh_pr_merge_with_open_worktree && !ledger.open_worktrees.is_empty() {
        let wts: Vec<&str> = ledger
            .open_worktrees
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        parts.push(format!(
            "PR merged via `gh pr merge` while worktree(s) remain open: {}. Clean up your own tree via `wt-clean --path <path> --apply` / `git worktree remove <path>` (never blanket `wt-clean --apply`), and prefer `wt-ship --mode pr` next time.",
            wts.join(", ")
        ));
    }
    if ledger.used_forbidden_worktree_path {
        parts.push(
            "Avoid `/Volumes/extension/worktrees/` or `/tmp` for worktrees; use `wt-new <slug>` under `/Volumes/extension/playground/<project>/` and keep non-git scratch under `/Volumes/extension/tmp/<project>/`."
                .to_string(),
        );
    }
    let mut extras = Vec::new();
    if !ledger.open_browsers.is_empty() && !ledger.used_direct_gh_pr_merge_with_open_worktree {
        for r in ledger
            .open_worktrees
            .iter()
            .chain(ledger.open_exec_jobs.iter())
        {
            extras.push(r.label.as_str());
        }
    } else if !ledger.open_browsers.is_empty() {
        for r in ledger.open_exec_jobs.iter() {
            extras.push(r.label.as_str());
        }
    }
    if !extras.is_empty() {
        parts.push(format!("Other tracked open: {}.", extras.join(", ")));
    }
    parts.push("If still in use or intentionally kept, continue normally.".to_string());
    Some(format!("[resource-reminder] {}", parts.join(" ")))
}

/// Returns true if `note` explicitly explains retained/handed-off/cleaned resources.
pub fn note_acknowledges_resource_state(note: Option<&str>) -> bool {
    let Some(raw) = note else {
        return false;
    };
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    RETENTION_NOTE_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

/// Appends `[tracked-open-resources: ...]` to closeout `note` when tracked open
/// resources remain on exit, so checkpoints and parent/handoff readers see them.
pub fn append_open_resources_handoff_note(
    existing_note: Option<String>,
    ledger: &TaskResourceLedger,
) -> Option<String> {
    let Some(summary) = ledger.compact_open_summary() else {
        return existing_note;
    };
    let marker = format!("[tracked-open-resources: {summary}]");
    match existing_note {
        Some(note) if note.contains(&marker) => Some(note),
        Some(note) if !note.trim().is_empty() => Some(format!("{note}\n{marker}")),
        _ => Some(marker),
    }
}

/// Builds an evidence-backed, strictly non-forced soft closeout reminder listing
/// any tracked open browsers, worktrees, detached exec jobs, or unverifiable temp artifacts.
pub fn format_closeout_resource_reminder(
    ledger: &TaskResourceLedger,
    outcome_is_succeeded: bool,
) -> String {
    if !ledger.has_any_open_tracked() && ledger.soft_unverifiable.is_empty() {
        return PRE_CLOSE_NUDGE_MESSAGE.to_string();
    }
    let mut lines = Vec::new();
    let header = if outcome_is_succeeded {
        "Soft closeout reminder (runtime does NOT force-kill processes or verify external cleanup):"
    } else {
        "Soft closeout reminder before exiting (runtime does NOT force-kill processes):"
    };
    lines.push(header.to_string());
    if !ledger.open_browsers.is_empty() {
        let items: Vec<&str> = ledger
            .open_browsers
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        lines.push(format!(
            "- Tracked open browser(s): {} — close via `task.finish({{ keep: [] }})` (`ego-browser`) or `browser.op(op=\"close\")`.",
            items.join(", ")
        ));
        if ledger.used_standalone_chrome_or_playwright {
            lines.push(
                "- Hint: prefer `ego-browser` (background TaskSpace) over standalone Chrome/Playwright in future runs."
                    .to_string(),
            );
        }
    }
    if !ledger.open_worktrees.is_empty() {
        let items: Vec<&str> = ledger
            .open_worktrees
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        if ledger.used_direct_gh_pr_merge_with_open_worktree {
            lines.push(format!(
                "- Tracked worktree(s) left open after direct `gh pr merge` (bypassed `wt-ship`): {} — recycle your own tree via `wt-clean --path <path> --apply` / `git worktree remove <path>` (never blanket `wt-clean --apply`), or state handoff owner in `note`.",
                items.join(", ")
            ));
        } else {
            lines.push(format!(
                "- Tracked worktree(s): {} — recycle your own tree via `wt-ship` / `wt-clean --path <path> --apply`, or state handoff owner in `note` (runtime never auto-deletes).",
                items.join(", ")
            ));
        }
    }
    if !ledger.open_exec_jobs.is_empty() {
        let items: Vec<&str> = ledger
            .open_exec_jobs
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        lines.push(format!(
            "- Detached/managed exec job(s): {} (leave running if async/handed off; otherwise stop explicitly).",
            items.join(", ")
        ));
    }
    if !ledger.soft_unverifiable.is_empty() {
        let items: Vec<&str> = ledger
            .soft_unverifiable
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        lines.push(format!(
            "- Possible scratch/temp artifacts (unverifiable by runtime): {}.",
            items.join(", ")
        ));
    }
    lines.push(
        "If cleaned, or intentionally kept/handed off, briefly state why in `note` and re-call `turn.end` / `task.close` with `closeoutChecklist: {\"goalsDone\": ..., \"verified\": ..., \"resourcesCleaned\": ...}` (the next call will pass immediately)."
            .to_string(),
    );
    lines.join("\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreCloseChecklistGateInput {
    pub is_synthetic_delegated_close: bool,
    pub is_terminal_closeout: bool,
    pub outcome_is_succeeded: bool,
    pub role_exempt: bool,
    pub role_is_daemon_exempt: bool,
    pub delivery_outcome_exempt: bool,
    pub had_side_effect_tools: bool,
    pub has_unverified_file_write: bool,
    pub checklist_explicitly_unverified: bool,
    pub verification_exemption_noted: bool,
    pub has_open_browser: bool,
    pub has_open_worktree: bool,
    pub has_soft_unverifiable_resources: bool,
    pub retention_noted: bool,
    pub checklist_provided: bool,
    pub already_prompted_this_epoch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreCloseChecklistDecision {
    Allow,
    NudgeOnce { message: String },
    RequireVerificationOnce { message: String },
    RejectContradictoryCloseout { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateAction {
    Allow,
    NudgeOnce,
    RequireVerificationOnce,
    RejectContradictoryCloseout,
}

struct PreCloseGateRow {
    id: &'static str,
    matches: fn(&PreCloseChecklistGateInput) -> bool,
    action: GateAction,
}

// @table:decisions id=closeout_checklist_op.pre_close_gate object=PreCloseChecklistGate hit=ordered
const PRE_CLOSE_CHECKLIST_GATE_TABLE: &[PreCloseGateRow] = &[
    PreCloseGateRow {
        id: "allow_synthetic_delegated_close",
        matches: |i| i.is_synthetic_delegated_close,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_non_terminal",
        matches: |i| !i.is_terminal_closeout,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "reject_explicitly_unverified_succeeded",
        matches: |i| {
            i.outcome_is_succeeded
                && !i.role_exempt
                && !i.role_is_daemon_exempt
                && !i.delivery_outcome_exempt
                && i.checklist_explicitly_unverified
                && !i.verification_exemption_noted
        },
        action: GateAction::RejectContradictoryCloseout,
    },
    PreCloseGateRow {
        id: "allow_already_prompted_this_epoch",
        matches: |i| i.already_prompted_this_epoch,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "nudge_open_browser_or_worktree_once",
        matches: |i| {
            (i.has_open_browser || i.has_open_worktree)
                && !i.role_is_daemon_exempt
                && !i.retention_noted
        },
        action: GateAction::NudgeOnce,
    },
    PreCloseGateRow {
        id: "allow_non_succeeded",
        matches: |i| !i.outcome_is_succeeded,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_exempt_role_or_delivery",
        matches: |i| i.role_exempt || i.role_is_daemon_exempt || i.delivery_outcome_exempt,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "remind_verification_after_file_write_once",
        matches: |i| i.has_unverified_file_write && !i.verification_exemption_noted,
        action: GateAction::RequireVerificationOnce,
    },
    PreCloseGateRow {
        id: "allow_no_side_effect_tools",
        matches: |i| !i.had_side_effect_tools && !i.has_soft_unverifiable_resources,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "allow_checklist_provided",
        matches: |i| i.checklist_provided,
        action: GateAction::Allow,
    },
    PreCloseGateRow {
        id: "nudge_once_default",
        matches: |_| true,
        action: GateAction::NudgeOnce,
    },
];

/// Evaluates whether the current closeout call should proceed immediately, emit
/// a single non-blocking reminder, or reject an explicitly self-contradictory
/// `verified=false`/`goalsDone=false` + `succeeded` submission.
pub fn evaluate_pre_close_checklist_gate(
    input: &PreCloseChecklistGateInput,
) -> PreCloseChecklistDecision {
    let rows: Vec<&PreCloseGateRow> = PRE_CLOSE_CHECKLIST_GATE_TABLE.iter().collect();
    let (_gate_id, action) = appsdk_table_engine::decide(
        &rows,
        appsdk_table_engine::Mode::Ordered,
        |row| (row.matches)(input),
        |row| Ok((row.id, row.action)),
    )
    .ok()
    .and_then(|mut hits| hits.drain(..).next())
    .unwrap_or(("allow_default", GateAction::Allow));

    match action {
        GateAction::Allow => PreCloseChecklistDecision::Allow,
        GateAction::NudgeOnce => PreCloseChecklistDecision::NudgeOnce {
            message: PRE_CLOSE_NUDGE_MESSAGE.to_string(),
        },
        GateAction::RequireVerificationOnce => PreCloseChecklistDecision::RequireVerificationOnce {
            message: WRITE_THEN_VERIFY_MESSAGE.to_string(),
        },
        GateAction::RejectContradictoryCloseout => {
            PreCloseChecklistDecision::RejectContradictoryCloseout {
                message: CONTRADICTORY_CLOSEOUT_MESSAGE.to_string(),
            }
        }
    }
}

/// Returns true if a role key (e.g. `agent_key` suffix or `SubagentRole` name) is exempt
/// from generic closeout checklist nudges.
pub fn is_role_exempt(role_key: &str) -> bool {
    let normalized = role_key.trim().to_ascii_lowercase();
    contains_key(NON_NUDGED_ROLE_KEYS, &normalized.as_str()).unwrap_or(false)
}

/// Returns true if a role key is a background daemon exempt even from open-browser nudges.
pub fn is_role_daemon_exempt(role_key: &str) -> bool {
    let normalized = role_key.trim().to_ascii_lowercase();
    contains_key(DAEMON_EXEMPT_ROLE_KEYS, &normalized.as_str()).unwrap_or(false)
}

/// Returns true if a delivery outcome string is exempt from pre-closeout nudges.
pub fn is_delivery_outcome_exempt(outcome: Option<&str>) -> bool {
    match outcome {
        Some(raw) => {
            let normalized = raw.trim().to_ascii_lowercase();
            contains_key(NON_NUDGED_DELIVERY_OUTCOMES, &normalized.as_str()).unwrap_or(false)
        }
        None => false,
    }
}

fn first_present<'a>(map: &'a BTreeMap<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|k| map.get(*k).filter(|v| !v.is_null()))
}

fn extract_tolerant_text(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Array(arr) => {
            let parts: Vec<String> = arr
                .iter()
                .filter_map(|item| match item {
                    Value::String(s) => {
                        let t = s.trim();
                        if t.is_empty() { None } else { Some(t.to_string()) }
                    }
                    Value::Null => None,
                    other => serde_json::to_string(other).ok(),
                })
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("; "))
            }
        }
        other => serde_json::to_string(other)
            .ok()
            .filter(|s| !s.trim().is_empty()),
    }
}

fn parse_tolerant_bool_str(raw: &str) -> bool {
    let normalized = raw.trim().to_ascii_lowercase();
    !contains_key(FALSE_BOOL_TOKENS, &normalized.as_str()).unwrap_or(false)
}

fn parse_tolerant_bool_num(n: &Number) -> bool {
    n.as_i64()
        .map(|v| v != 0)
        .or_else(|| n.as_f64().map(|v| v != 0.0))
        .unwrap_or(true)
}

fn parse_tolerant_bool_value(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => parse_tolerant_bool_num(n),
        Value::String(s) => parse_tolerant_bool_str(s),
        _ => true,
    }
}

/// Fault-tolerantly parses `closeoutChecklist` from any JSON value.
/// Returns `None` only when missing, `null`, empty string, empty array, or empty object.
pub fn parse_closeout_checklist_tolerant(val: &Value) -> Option<CloseoutChecklist> {
    match val {
        Value::Null => None,
        Value::Bool(b) => Some(CloseoutChecklist {
            goals_done: *b,
            verified: *b,
            resources_cleaned: *b,
        }),
        Value::Number(n) => {
            let b = parse_tolerant_bool_num(n);
            Some(CloseoutChecklist {
                goals_done: b,
                verified: b,
                resources_cleaned: b,
            })
        }
        Value::String(s) => {
            if s.trim().is_empty() {
                None
            } else {
                let b = parse_tolerant_bool_str(s);
                Some(CloseoutChecklist {
                    goals_done: b,
                    verified: b,
                    resources_cleaned: b,
                })
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                None
            } else {
                Some(CloseoutChecklist {
                    goals_done: true,
                    verified: true,
                    resources_cleaned: true,
                })
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                None
            } else {
                let goals_done = map
                    .get("goalsDone")
                    .or_else(|| map.get("goals_done"))
                    .map(parse_tolerant_bool_value)
                    .unwrap_or(true);
                let verified = map
                    .get("verified")
                    .map(parse_tolerant_bool_value)
                    .unwrap_or(true);
                let resources_cleaned = map
                    .get("resourcesCleaned")
                    .or_else(|| map.get("resources_cleaned"))
                    .map(parse_tolerant_bool_value)
                    .unwrap_or(true);
                Some(CloseoutChecklist {
                    goals_done,
                    verified,
                    resources_cleaned,
                })
            }
        }
    }
}

/// Fault-tolerantly extracts `learned`, `note`, and `closeoutChecklist` from tool arguments.
/// Never fails or returns an error.
pub fn extract_closeout_metadata(args: &BTreeMap<String, Value>) -> CloseoutMetadata {
    let learned = first_present(args, LEARNED_KEYS).and_then(extract_tolerant_text);
    let note = first_present(args, NOTE_KEYS).and_then(extract_tolerant_text);
    let closeout_checklist =
        first_present(args, CHECKLIST_KEYS).and_then(parse_closeout_checklist_tolerant);
    CloseoutMetadata {
        learned,
        note,
        closeout_checklist,
    }
}

fn is_side_effect_tool_call(name: &str, arguments: Option<&Value>) -> bool {
    if contains_key(SIDE_EFFECT_TOOLS, &name).unwrap_or(false) {
        return true;
    }
    if SIDE_EFFECT_TOOL_PREFIXES.iter().any(|p| name.starts_with(p)) {
        return true;
    }
    if name == "exec.op" {
        let action = arguments
            .and_then(|v| v.get("action"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        return match action.as_deref() {
            Some(act) => !contains_key(READONLY_EXEC_OP_ACTIONS, &act).unwrap_or(false),
            None => true,
        };
    }
    false
}

/// Scans journal entries back to the most recent `"checkpoint"` entry to detect whether
/// this turn executed any write or external side-effect tool.
pub fn has_side_effect_tool_since_last_checkpoint(
    entries: &[JournalEntry],
    turn_file_changes_nonempty: bool,
) -> bool {
    if turn_file_changes_nonempty {
        return true;
    }
    entries
        .iter()
        .rev()
        .take_while(|e| e.kind != "checkpoint")
        .filter(|e| e.kind == "tool.call")
        .any(|e| {
            let Some(name) = e.data.get("name").and_then(Value::as_str) else {
                return false;
            };
            is_side_effect_tool_call(name, e.data.get("arguments"))
        })
}

pub fn note_acknowledges_verification_exemption(note: Option<&str>) -> bool {
    let Some(raw) = note else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    VERIFICATION_EXEMPTION_NOTE_KEYWORDS
        .iter()
        .any(|kw| lower.contains(kw))
}

fn extract_call_write_paths(arguments: Option<&Value>) -> Vec<String> {
    let Some(args) = arguments else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for key in ["path", "file_path", "filePath", "target_file", "targetFile"] {
        if let Some(p) = args.get(key).and_then(Value::as_str).map(str::trim) {
            if !p.is_empty() {
                out.push(p.to_string());
            }
        }
    }
    if let Some(arr) = args.get("edits").or_else(|| args.get("files")).and_then(Value::as_array) {
        for item in arr {
            if let Some(p) = item
                .get("path")
                .or_else(|| item.get("file_path"))
                .and_then(Value::as_str)
                .map(str::trim)
            {
                if !p.is_empty() {
                    out.push(p.to_string());
                }
            }
        }
    }
    out
}

const FS_OP_WRITE_ACTIONS: &[(&str, ())] = &[
    ("write", ()),
    ("edit", ()),
    ("multi_edit", ()),
    ("regex_replace", ()),
];

const FS_OP_READ_ACTIONS: &[(&str, ())] = &[
    ("read", ()),
    ("read_batch", ()),
    ("stat", ()),
    ("list", ()),
];

fn is_confirmed_non_scratch_file_write_call(name: &str, arguments: Option<&Value>) -> bool {
    let is_write_tool = if contains_key(CONFIRMED_FILE_WRITE_TOOLS, &name).unwrap_or(false) {
        true
    } else if name == "fs.op" {
        arguments
            .and_then(|v| v.get("action"))
            .and_then(Value::as_str)
            .is_some_and(|act| {
                let normalized = act.trim().to_ascii_lowercase();
                contains_key(FS_OP_WRITE_ACTIONS, &normalized.as_str()).unwrap_or(false)
            })
    } else {
        false
    };
    if !is_write_tool {
        return false;
    }
    let paths = extract_call_write_paths(arguments);
    paths.is_empty() || paths.iter().any(|p| !path_matches_soft_temp(p))
}

fn is_verification_tool_call(name: &str, arguments: Option<&Value>) -> bool {
    if contains_key(VERIFICATION_TOOLS, &name).unwrap_or(false) || name.starts_with("code.") {
        return true;
    }
    if name == "fs.op" {
        return arguments
            .and_then(|v| v.get("action"))
            .and_then(Value::as_str)
            .is_some_and(|act| {
                let normalized = act.trim().to_ascii_lowercase();
                contains_key(FS_OP_READ_ACTIONS, &normalized.as_str()).unwrap_or(false)
            });
    }
    false
}

/// Detects whether any confirmed non-scratch file mutation (`tool.result(ok=true)` or live
/// `turn_file_changes`) occurred after the latest checkpoint WITHOUT a subsequent
/// verification/inspection `tool.result(ok=true)`.
pub fn has_unverified_file_write_since_last_checkpoint(
    entries: &[JournalEntry],
    turn_file_changes_nonempty: bool,
) -> bool {
    let start_idx = entries
        .iter()
        .rposition(|e| e.kind == "checkpoint" || e.kind == "checkpoint.branched")
        .map_or(0, |idx| idx.saturating_add(1));
    let slice = &entries[start_idx..];
    let mut calls_by_id: BTreeMap<&str, (&str, Option<&Value>)> = BTreeMap::new();
    for entry in slice {
        if entry.kind == "tool.call" {
            if let (Some(cid), Some(name)) = (
                entry.data.get("callId").and_then(Value::as_str),
                entry.data.get("name").and_then(Value::as_str),
            ) {
                calls_by_id.insert(cid, (name, entry.data.get("arguments")));
            }
        }
    }
    let mut latest_confirmed_write_seq: Option<u64> = turn_file_changes_nonempty.then_some(1);
    let mut latest_confirmed_verify_seq: Option<u64> = None;
    for entry in slice {
        if entry.kind != "tool.result" {
            continue;
        }
        if entry.data.get("ok").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let call_meta = entry
            .data
            .get("callId")
            .and_then(Value::as_str)
            .and_then(|cid| calls_by_id.get(cid).copied());
        let name = call_meta
            .map(|(n, _)| n)
            .or_else(|| entry.data.get("name").and_then(Value::as_str))
            .unwrap_or("");
        let args = call_meta.and_then(|(_, a)| a);
        if is_confirmed_non_scratch_file_write_call(name, args) {
            latest_confirmed_write_seq = Some(
                latest_confirmed_write_seq.map_or(entry.seq, |prev| prev.max(entry.seq)),
            );
        } else if is_verification_tool_call(name, args) {
            latest_confirmed_verify_seq = Some(
                latest_confirmed_verify_seq.map_or(entry.seq, |prev| prev.max(entry.seq)),
            );
        }
    }
    match (latest_confirmed_write_seq, latest_confirmed_verify_seq) {
        (Some(w_seq), Some(v_seq)) => w_seq > v_seq,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// True if the task journal already recorded a pre-closeout reminder for `owner_epoch`.
pub fn already_prompted_for_epoch(entries: &[JournalEntry], owner_epoch: u64) -> bool {
    entries.iter().any(|e| {
        e.kind == PRE_CLOSE_PROMPTED_EVENT_KIND
            && e.data.get("ownerEpoch").and_then(Value::as_u64) == Some(owner_epoch)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool_call_entry(seq: u64, name: &str, arguments: Value) -> JournalEntry {
        JournalEntry {
            seq,
            ts: "2026-12-26T00:00:00Z".into(),
            kind: "tool.call".into(),
            data: BTreeMap::from([
                ("name".into(), Value::String(name.into())),
                ("arguments".into(), arguments),
            ]),
        }
    }

    fn base_gate_input() -> PreCloseChecklistGateInput {
        PreCloseChecklistGateInput {
            is_synthetic_delegated_close: false,
            is_terminal_closeout: true,
            outcome_is_succeeded: true,
            role_exempt: false,
            role_is_daemon_exempt: false,
            delivery_outcome_exempt: false,
            had_side_effect_tools: true,
            has_unverified_file_write: false,
            checklist_explicitly_unverified: false,
            verification_exemption_noted: false,
            has_open_browser: false,
            has_open_worktree: false,
            has_soft_unverifiable_resources: false,
            retention_noted: false,
            checklist_provided: false,
            already_prompted_this_epoch: false,
        }
    }

    fn tool_call_with_id(seq: u64, call_id: &str, name: &str, arguments: Value) -> JournalEntry {
        JournalEntry {
            seq,
            ts: "2026-12-26T00:00:00Z".into(),
            kind: "tool.call".into(),
            data: BTreeMap::from([
                ("callId".into(), Value::String(call_id.into())),
                ("name".into(), Value::String(name.into())),
                ("arguments".into(), arguments),
            ]),
        }
    }

    fn tool_result_entry(seq: u64, call_id: &str, name: &str, ok: bool, output: &str) -> JournalEntry {
        JournalEntry {
            seq,
            ts: "2026-12-26T00:00:01Z".into(),
            kind: "tool.result".into(),
            data: BTreeMap::from([
                ("callId".into(), Value::String(call_id.into())),
                ("name".into(), Value::String(name.into())),
                ("ok".into(), Value::Bool(ok)),
                ("output".into(), Value::String(output.into())),
            ]),
        }
    }

    #[test]
    fn parses_closeout_checklist_tolerantly() {
        assert_eq!(parse_closeout_checklist_tolerant(&Value::Null), None);
        assert_eq!(parse_closeout_checklist_tolerant(&json!("")), None);
        assert_eq!(parse_closeout_checklist_tolerant(&json!({})), None);
        assert_eq!(parse_closeout_checklist_tolerant(&json!([])), None);

        assert_eq!(
            parse_closeout_checklist_tolerant(&json!({
                "goalsDone": true,
                "verified": true,
                "resourcesCleaned": false
            })),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: false,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!({
                "goals_done": 1,
                "verified": 0,
                "resources_cleaned": "yes"
            })),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: false,
                resources_cleaned: true,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!({
                "verified": "n/a"
            })),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!(true)),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!("no")),
            Some(CloseoutChecklist {
                goals_done: false,
                verified: false,
                resources_cleaned: false,
            })
        );
        assert_eq!(
            parse_closeout_checklist_tolerant(&json!(1)),
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
    }

    #[test]
    fn extracts_learned_note_and_aliases_tolerantly() {
        let mut args = BTreeMap::new();
        args.insert("learned".into(), json!(["use origin/main", "  ", "avoid /tmp"]));
        args.insert("cleanupNote".into(), json!("  temp worktree removed  "));
        args.insert("closeout_checklist".into(), json!({ "goalsDone": "yes" }));
        let meta = extract_closeout_metadata(&args);
        assert_eq!(meta.learned.as_deref(), Some("use origin/main; avoid /tmp"));
        assert_eq!(meta.note.as_deref(), Some("temp worktree removed"));
        assert_eq!(
            meta.closeout_checklist,
            Some(CloseoutChecklist {
                goals_done: true,
                verified: true,
                resources_cleaned: true,
            })
        );
    }

    #[test]
    fn gate_matrix_enforces_single_nudge_only_for_eligible_side_effect_closeout() {
        assert!(matches!(
            evaluate_pre_close_checklist_gate(&base_gate_input()),
            PreCloseChecklistDecision::NudgeOnce { .. }
        ));

        let mut i = base_gate_input();
        i.checklist_provided = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.already_prompted_this_epoch = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.had_side_effect_tools = false;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.is_synthetic_delegated_close = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.is_terminal_closeout = false;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.outcome_is_succeeded = false;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.role_exempt = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        let mut i = base_gate_input();
        i.delivery_outcome_exempt = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);
    }

    #[test]
    fn detects_side_effect_tools_and_exec_op_actions_since_last_checkpoint() {
        let readonly_entries = vec![
            tool_call_entry(1, "write_file", json!({ "path": "a.rs" })),
            JournalEntry {
                seq: 2,
                ts: "2026-12-26T00:00:01Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::new(),
            },
            tool_call_entry(3, "read_file", json!({ "path": "a.rs" })),
            tool_call_entry(4, "exec.op", json!({ "action": "status" })),
        ];
        assert!(!has_side_effect_tool_since_last_checkpoint(&readonly_entries, false));
        assert!(has_side_effect_tool_since_last_checkpoint(&readonly_entries, true));

        let mut write_entries = readonly_entries;
        write_entries.push(tool_call_entry(5, "exec.op", json!({ "action": "run", "command": "ls" })));
        assert!(has_side_effect_tool_since_last_checkpoint(&write_entries, false));

        let cua_entries = vec![tool_call_entry(1, "cua.hotkey", json!({}))];
        assert!(has_side_effect_tool_since_last_checkpoint(&cua_entries, false));
    }

    #[test]
    fn checks_prompted_epoch_marker() {
        let entries = vec![JournalEntry {
            seq: 1,
            ts: "2026-12-26T00:00:00Z".into(),
            kind: PRE_CLOSE_PROMPTED_EVENT_KIND.into(),
            data: BTreeMap::from([("ownerEpoch".into(), json!(7))]),
        }];
        assert!(already_prompted_for_epoch(&entries, 7));
        assert!(!already_prompted_for_epoch(&entries, 8));
    }

    #[test]
    fn ledger_tracks_ego_browser_open_and_finish_across_checkpoints() {
        let open_entries = vec![
            tool_call_with_id(
                1,
                "c1",
                "exec_command",
                json!({ "command": "ego-browser nodejs -e 'const t = await createTaskSpace(\"qa-1\");'" }),
            ),
            JournalEntry {
                seq: 2,
                ts: "2026-12-26T00:00:02Z".into(),
                kind: "checkpoint".into(),
                data: BTreeMap::new(),
            },
            tool_call_with_id(3, "c2", "exec_command", json!({ "command": "ego-browser skill" })),
        ];
        let ledger = derive_task_resource_ledger(&open_entries);
        assert!(ledger.has_open_browser());
        assert_eq!(ledger.open_browsers.len(), 1);
        assert_eq!(ledger.open_browsers[0].key, "ego-browser:qa-1");
        let reminder = format_in_use_resource_reminder(&ledger).expect("in-use reminder");
        assert!(reminder.contains("ego-browser:qa-1"));
        assert!(reminder.contains("task.finish"));

        let mut closed_entries = open_entries;
        closed_entries.push(tool_call_with_id(
            4,
            "c3",
            "exec_command",
            json!({ "command": "ego-browser nodejs -e 'const t = await useTaskSpace(\"qa-1\"); await t.finish({ keep: [] });'" }),
        ));
        let closed = derive_task_resource_ledger(&closed_entries);
        assert!(!closed.has_open_browser());
        assert_eq!(format_in_use_resource_reminder(&closed), None);
    }

    #[test]
    fn ledger_tracks_ego_status_line_and_browser_op_lifecycle() {
        let entries = vec![
            tool_call_with_id(
                1,
                "c1",
                "browser.op",
                json!({ "sessionId": "s-1", "spaceName": "docs", "op": "open" }),
            ),
            tool_call_with_id(
                2,
                "c2",
                "exec_command",
                json!({ "command": "ego-browser nodejs -e 'console.log(1)'" }),
            ),
            tool_result_entry(
                3,
                "c2",
                "exec_command",
                true,
                "ok\n[7 \"live-qa\" ready: p1 \"Home\"]",
            ),
        ];
        let ledger = derive_task_resource_ledger(&entries);
        assert_eq!(ledger.open_browsers.len(), 3); // s-1 + default + live-qa

        let mut after_close = entries;
        after_close.push(tool_call_with_id(
            4,
            "c3",
            "browser.op",
            json!({ "sessionId": "s-1", "op": "close" }),
        ));
        after_close.push(tool_result_entry(
            5,
            "c4",
            "exec_command",
            true,
            "[7 \"live-qa\" finished: p1 \"Home\"]",
        ));
        let ledger2 = derive_task_resource_ledger(&after_close);
        assert!(ledger2.open_browsers.iter().all(|r| r.key != "browser.op:s-1"));
        assert!(ledger2.open_browsers.iter().all(|r| r.key != "ego-browser:live-qa"));
    }

    #[test]
    fn ledger_detects_standalone_playwright_and_ignores_readonly_inspect() {
        let inspect_only = vec![
            tool_call_entry(1, "exec_command", json!({ "command": "rg playwright drive.py" })),
            tool_call_entry(2, "exec_command", json!({ "command": "sed -n '1,40p' .live-qa/drive.py" })),
            tool_call_entry(3, "exec_command", json!({ "command": "ego-browser --help" })),
        ];
        let clean = derive_task_resource_ledger(&inspect_only);
        assert!(!clean.has_open_browser());
        assert!(!clean.used_standalone_chrome_or_playwright);

        let launch = vec![tool_call_entry(
            1,
            "exec_command",
            json!({ "command": "python3 .live-qa/qa19526/drive.py" }),
        )];
        let dirty = derive_task_resource_ledger(&launch);
        assert!(dirty.has_open_browser());
        assert!(dirty.used_standalone_chrome_or_playwright);
        let reminder = format_in_use_resource_reminder(&dirty).expect("reminder");
        assert!(reminder.contains("Prefer `ego-browser`"));
        let closeout = format_closeout_resource_reminder(&dirty, false);
        assert!(closeout.contains("ego-browser"));
        assert!(closeout.contains("does NOT force-kill"));
    }

    #[test]
    fn ledger_tracks_worktree_detached_exec_job_and_soft_temp_artifacts() {
        let entries = vec![
            tool_call_entry(1, "exec_command", json!({ "command": "wt-new fix-demo --base origin/main" })),
            tool_call_with_id(2, "c2", "exec_command", json!({ "command": "python3 long.py" })),
            tool_result_entry(
                3,
                "c2",
                "exec_command",
                true,
                r#"{"autoDetached":true,"jobId":"exec-123"}"#,
            ),
            tool_call_entry(4, "write_file", json!({ "path": ".live-qa/tmp.py" })),
        ];
        let ledger = derive_task_resource_ledger(&entries);
        assert_eq!(ledger.open_worktrees.len(), 1);
        assert_eq!(ledger.open_worktrees[0].key, "worktree:fix-demo");
        assert_eq!(ledger.open_exec_jobs.len(), 1);
        assert_eq!(ledger.open_exec_jobs[0].key, "exec-job:exec-123");
        assert_eq!(ledger.soft_unverifiable.len(), 1);
        assert!(ledger.has_soft_unverifiable());
        let note = append_open_resources_handoff_note(Some("custom".into()), &ledger).unwrap();
        assert!(note.contains("[tracked-open-resources: worktree:fix-demo, exec-job:exec-123]"));

        let mut cleaned = entries;
        cleaned.push(tool_call_entry(5, "exec_command", json!({ "command": "wt-ship fix-demo" })));
        cleaned.push(tool_call_entry(6, "exec.op", json!({ "action": "kill", "jobId": "exec-123" })));
        let after = derive_task_resource_ledger(&cleaned);
        assert!(after.open_worktrees.is_empty());
        assert!(after.open_exec_jobs.is_empty());
    }

    #[test]
    fn ledger_keeps_worktree_on_keep_flag_and_dry_run_and_flags_gh_pr_merge_and_forbidden_paths() {
        // Normal wt-new round produces NO in-use noise.
        let normal = vec![tool_call_entry(
            1,
            "exec_command",
            json!({ "command": "wt-new demo-wt --base origin/main" }),
        )];
        let l0 = derive_task_resource_ledger(&normal);
        assert_eq!(l0.open_worktrees.len(), 1);
        assert_eq!(format_in_use_resource_reminder(&l0), None);

        // wt-ship --keep-worktree and wt-clean (dry-run) must NOT clear open_worktrees.
        let mut kept = normal.clone();
        kept.push(tool_call_entry(
            2,
            "exec_command",
            json!({ "command": "wt-ship --mode pr --keep-worktree" }),
        ));
        kept.push(tool_call_entry(
            3,
            "exec_command",
            json!({ "command": "wt-clean --repo /repo" }),
        ));
        let l1 = derive_task_resource_ledger(&kept);
        assert_eq!(l1.open_worktrees.len(), 1);

        // Direct gh pr merge with open worktree triggers in-use reminder + closeout nudge.
        let mut merged = kept.clone();
        merged.push(tool_call_entry(
            4,
            "exec_command",
            json!({ "command": "gh pr merge 123 --merge" }),
        ));
        let l2 = derive_task_resource_ledger(&merged);
        assert!(l2.used_direct_gh_pr_merge_with_open_worktree);
        let in_use = format_in_use_resource_reminder(&l2).expect("in-use reminder");
        assert!(in_use.contains("gh pr merge"));
        assert!(in_use.contains("wt-clean --path <path> --apply"));
        let closeout = format_closeout_resource_reminder(&l2, true);
        assert!(closeout.contains("bypassed `wt-ship`"));
        assert!(closeout.contains("wt-clean --path <path> --apply"));

        // Targeted wt-clean --path --apply removes only matching worktree (with date suffix stripped).
        let two_wts = vec![
            tool_call_entry(
                1,
                "exec_command",
                json!({ "command": "wt-new my-wt" }),
            ),
            tool_call_entry(
                2,
                "exec_command",
                json!({ "command": "wt-new other-wt" }),
            ),
            tool_call_entry(
                3,
                "exec_command",
                json!({ "command": "wt-clean --repo /repo --path /Volumes/extension/playground/demo/my-wt-20261227 --apply" }),
            ),
        ];
        let l_targeted = derive_task_resource_ledger(&two_wts);
        assert_eq!(l_targeted.open_worktrees.len(), 1);
        assert_eq!(l_targeted.open_worktrees[0].key, "worktree:other-wt");

        // wt-clean --apply (legacy no --path) clears tracked open worktrees and gh_pr_merge flag.
        let mut applied = merged;
        applied.push(tool_call_entry(
            5,
            "exec_command",
            json!({ "command": "wt-clean --repo /repo --apply" }),
        ));
        let l3 = derive_task_resource_ledger(&applied);
        assert!(l3.open_worktrees.is_empty());
        assert!(!l3.used_direct_gh_pr_merge_with_open_worktree);
        assert_eq!(format_in_use_resource_reminder(&l3), None);

        // Forbidden worktree path triggers in-use reminder.
        let forbidden = vec![tool_call_entry(
            1,
            "exec_command",
            json!({ "command": "git worktree add /Volumes/extension/worktrees/demo/w1 -b feat/w1" }),
        )];
        let lf = derive_task_resource_ledger(&forbidden);
        assert!(lf.used_forbidden_worktree_path);
        let frem = format_in_use_resource_reminder(&lf).expect("forbidden reminder");
        assert!(frem.contains("/Volumes/extension/worktrees/"));

        // Gate nudges once for open worktree even with blind checklist.
        let mut i = base_gate_input();
        i.has_open_worktree = true;
        i.checklist_provided = true;
        assert!(matches!(
            evaluate_pre_close_checklist_gate(&i),
            PreCloseChecklistDecision::NudgeOnce { .. }
        ));
        i.retention_noted = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);
    }

    #[test]
    fn gate_nudges_once_for_open_browser_even_on_failed_reviewer_or_blind_checklist() {
        // Failed outcome with open browser nudges once
        let mut i = base_gate_input();
        i.outcome_is_succeeded = false;
        i.has_open_browser = true;
        assert!(matches!(
            evaluate_pre_close_checklist_gate(&i),
            PreCloseChecklistDecision::NudgeOnce { .. }
        ));

        // Reviewer role with open browser nudges once even if checklist provided
        let mut i = base_gate_input();
        i.role_exempt = true;
        i.role_is_daemon_exempt = false;
        i.checklist_provided = true;
        i.has_open_browser = true;
        assert!(matches!(
            evaluate_pre_close_checklist_gate(&i),
            PreCloseChecklistDecision::NudgeOnce { .. }
        ));

        // Retention note allows immediately
        let mut i = base_gate_input();
        i.has_open_browser = true;
        i.retention_noted = true;
        i.checklist_provided = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        // Daemon role (memory/patrol) exempt
        let mut i = base_gate_input();
        i.has_open_browser = true;
        i.role_exempt = true;
        i.role_is_daemon_exempt = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);

        // Second call (already prompted this epoch) always allows
        let mut i = base_gate_input();
        i.has_open_browser = true;
        i.already_prompted_this_epoch = true;
        assert_eq!(evaluate_pre_close_checklist_gate(&i), PreCloseChecklistDecision::Allow);
    }

    #[test]
    fn merge_child_resource_ledger_surfaces_uncleaned_child_browser_and_worktree() {
        let child_entries = vec![
            tool_call_with_id(
                1,
                "c1",
                "exec_command",
                json!({ "command": "ego-browser nodejs -e 'await createTaskSpace(\"child-qa\");'" }),
            ),
            tool_call_with_id(
                2,
                "c2",
                "exec_command",
                json!({ "command": "wt-new tmp-child" }),
            ),
        ];
        let child_ledger = derive_task_resource_ledger(&child_entries);
        assert!(child_ledger.has_open_browser());

        let mut parent_ledger = TaskResourceLedger::default();
        merge_child_resource_ledger(&mut parent_ledger, "task-child-1", &child_ledger);
        assert!(parent_ledger.has_open_browser());
        let summary = parent_ledger.compact_open_summary().expect("merged summary");
        assert!(summary.contains("[child:task-child-1]"), "{summary}");
        assert!(summary.contains("ego-browser:child-qa"), "{summary}");
        let reminder = format_closeout_resource_reminder(&parent_ledger, true);
        assert!(reminder.contains("[child:task-child-1]"), "{reminder}");
    }
}
