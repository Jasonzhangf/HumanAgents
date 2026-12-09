//! ReadOnly (`SandboxMode::ReadOnly`) exec_command admission — the single owner of "may this
//! shell command run, and with exactly which argv?".
//!
//! Two entry points live here and nowhere else:
//!
//! * [`plan_readonly_exec`] — the only admission function. It parses the raw command text once,
//!   classifies every segment through the shared shell-semantics truth source
//!   (`parse_shell_command` / `parse_segment_into_shell_tool` / `classify_shell_tool_category`),
//!   and returns the literal argv plan that the executor will spawn. `None` is a fail-closed
//!   refusal (no bash fallback, no partial execution).
//! * [`run_readonly_plan`] — the only executor for that plan. It spawns each segment's argv
//!   directly (never `/bin/bash`) and reproduces the `ShellLink` joining semantics carried by the
//!   plan (`;` unconditional, `&&` short-circuit on failure, `||` short-circuit on success, `|`
//!   stdout→stdin). Admission and execution therefore consume byte-identical argv.
//!
//! Every decision that narrows a subcommand (git exact-shape tables, filter-driver overrides,
//! forbidden tool flags, wrapper refusals) lives in this module so the two entry points cannot
//! drift into a second classification path.

use super::safety_guard::strip_heredoc_bodies;
use super::shell_semantic::{
    classify_shell_tool_category, fail_result, is_setup_builtin, parse_segment_into_shell_tool,
    split_shell_segments_with_links, tool_basename, ShellLink,
};
use ha_types::{ToolCall, ToolResult};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::{process::Command, sync::watch};

/// Pins that harden the ReadOnly environment. They do not by themselves disable repository-local
/// attributes or clean drivers, which is why a working-tree diff carries explicit per-driver
/// overrides on its own argv (`readonly_git_filter_overrides`) instead of relying on environment.
const READONLY_ENV_PINS: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_ATTR_NOSYSTEM", "1"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_TERMINAL_PROMPT", "0"),
];

/// Git global options precede the subcommand. Diff options belong after an applicable subcommand.
const READONLY_GIT_PREFIX: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "--no-pager",
    "-c",
    "diff.external=",
    "--no-optional-locks",
];
const READONLY_GIT_DIFF_OPTIONS: &[&str] = &["--no-ext-diff", "--no-textconv"];

/// Keys the filter-driver enumeration looks for on a configured driver. `clean`/`smudge` are the
/// one-shot converters a normal diff resolves through; `process` is the long-running protocol form
/// and `required` decides whether a missing converter is fatal.
const READONLY_FILTER_ENUM_PATTERN: &str = r"^filter\..*\.(clean|smudge|process|required)$";

/// Unconditional object readers. Exact-shape subcommands are handled by the exact-shape tables
/// below. The display classifier derives these names from its own table; it never controls
/// admission.
const READONLY_GIT_SUBCOMMANDS: &[&str] = &[
    "rev-parse",
    "cat-file",
    "ls-tree",
    "log",
    "describe",
    "var",
    "name-rev",
    "merge-base",
    "for-each-ref",
    "count-objects",
    "shortlog",
];

/// Flags that only shape the match output and never change *what* is searched.
const READONLY_GIT_GREP_SHAPE_FLAGS: &[&str] = &[
    "-i",
    "--ignore-case",
    "-n",
    "--line-number",
    "-w",
    "--word-regexp",
    "-E",
    "--extended-regexp",
    "-F",
    "--fixed-strings",
    "-I",
    "--no-textconv",
    "--no-color",
    "-z",
    "--null",
    "--all-match",
];

/// ReadOnly executable plan: the literal argv segments that will be spawned, the working directory
/// derived from a leading `cd`, and the root the filter-driver enumeration was made in. Admission
/// and execution consume this same value.
#[derive(Debug, Clone)]
pub struct ReadonlyExecPlan {
    pub cwd: Option<PathBuf>,
    pub repo_root: PathBuf,
    pub segments: Vec<PlanSegment>,
}

/// One planned process plus the operator that joins it to the previous one. The operator is part of
/// the plan because `;` / `&&` / `||` / `|` are not interchangeable: dropping it would let admission
/// classify a command whose real semantics (short-circuit, data flow) differ from what is executed.
#[derive(Debug, Clone)]
pub struct PlanSegment {
    pub(crate) link: ShellLink,
    pub argv: Vec<String>,
}

// ---------------------------------------------------------------------------------------------
// Redirection handling
// ---------------------------------------------------------------------------------------------

/// Any redirection that names a file (`> out`, `2> err`, `< in`, `&> all`) refuses the command.
/// Descriptor duplication (`2>&1`) reaches this scan and is deliberately *not* flagged here: it only
/// re-points a descriptor at another one the runner already captures, so it is judged later, per
/// segment, by `strip_readonly_capture_redirections` (which fails closed on any file-naming form).
fn has_write_redirection(cmd: &str) -> bool {
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                chars.next();
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        match ch {
            '\\' => {
                chars.next();
            }
            '\'' => in_single = true,
            '"' => in_double = true,
            '>' if chars.peek() != Some(&'&') => return true,
            _ => {}
        }
    }
    false
}

/// Strips trailing capture-only redirections (`2>&1`, `2>&-`, `1>&2`, `<&0`, `>&2`) from a single
/// ReadOnly segment. These only re-point a descriptor at another descriptor that the ReadOnly
/// runner already captures separately, so the resulting argv is byte-identical to the literal
/// command. Any redirection that names a file (`> out`, `2> err`, `< in`, `&> all`) still fails
/// closed, because it would write to or read from the filesystem.
fn strip_readonly_capture_redirections(seg: &str) -> Option<String> {
    #[derive(PartialEq)]
    enum State {
        Plain,
        Single,
        Double,
    }
    let chars: Vec<char> = seg.chars().collect();
    let mut state = State::Plain;
    let mut cut: Option<usize> = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        state = match state {
            State::Plain => match ch {
                '\\' => {
                    i += 2;
                    continue;
                }
                '\'' => State::Single,
                '"' => State::Double,
                '>' | '<' => {
                    // A redirection token is `[<n>] <op> & <target>` where `<n>` is an optional fd
                    // attached before the operator (`2>&1`). `i` points at the operator; digits
                    // immediately before it belong to the same token and are cut with it.
                    let mut start = i;
                    while start > 0 && chars[start - 1].is_ascii_digit() {
                        start -= 1;
                    }
                    let mut j = i + 1;
                    if j >= chars.len() || chars[j] != '&' {
                        return None;
                    }
                    j += 1;
                    let mut target_digits = 0;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                        target_digits += 1;
                    }
                    let closed = j < chars.len() && chars[j] == '-';
                    if closed {
                        j += 1;
                    }
                    // `>&` / `<&` with neither a target fd nor `-` is a shell syntax error.
                    if target_digits == 0 && !closed {
                        return None;
                    }
                    // The cut drops the redirection, so anything after it must also be descriptor
                    // duplication; otherwise a file target would be silently discarded.
                    let rest: String = chars[j..].iter().collect();
                    for tok in rest.split_whitespace() {
                        if !is_descriptor_duplication(tok) {
                            return None;
                        }
                    }
                    cut = Some(start);
                    break;
                }
                _ => State::Plain,
            },
            State::Single => {
                if ch == '\'' {
                    State::Plain
                } else {
                    State::Single
                }
            }
            State::Double => match ch {
                '\\' => {
                    i += 2;
                    continue;
                }
                '"' => State::Plain,
                _ => State::Double,
            },
        };
        i += 1;
    }
    if state != State::Plain {
        return None;
    }
    Some(match cut {
        Some(idx) => chars[..idx].iter().collect::<String>(),
        None => seg.to_string(),
    })
}

/// `[n]>&[n|-]` / `[n]<&[n|-]` only: a descriptor duplication with no file target. Shared with the
/// strip so a duplicated token can never smuggle a path into the executed argv.
fn is_descriptor_duplication(tok: &str) -> bool {
    let Some(arrow) = tok.find(">&").or_else(|| tok.find("<&")) else {
        return false;
    };
    let head = &tok[..arrow];
    let tail = &tok[arrow + 2..];
    let head_ok = head.chars().all(|c| c.is_ascii_digit());
    let tail_ok = (!tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit())) || tail == "-";
    head_ok && tail_ok
}

// ---------------------------------------------------------------------------------------------
// Expansion / globbing
// ---------------------------------------------------------------------------------------------

/// Command-substitution / capture forms. Bash would run a nested program for these, so a residual
/// occurrence in any argv token is refused at plan time even though the plan never invokes bash.
fn has_shell_expansion_syntax(tok: &str) -> bool {
    tok.contains("$(")
        || tok.contains("${")
        || tok.contains("$[")
        || tok.contains('`')
        || tok.contains("<(")
        || tok.contains(">(")
}

/// Glob metacharacters are only expansion syntax when they are unquoted in the original text.
/// `tokenize_shell_segment` drops the quoting information, so the raw segment text is inspected on
/// the same pass: a character inside single/double quotes is literal, outside it expands.
fn has_unquoted_glob_or_tilde(raw_seg: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_escape = false;
    // `~` only expands at the start of a word, so `HEAD~1` is a revision, not a home directory.
    let mut at_word_start = true;
    for ch in raw_seg.chars() {
        if prev_escape {
            prev_escape = false;
            at_word_start = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                prev_escape = true;
            } else if ch == '"' {
                in_double = false;
            } else if matches!(ch, '$' | '`') {
                // `$x` / `$( )` / backticks expand inside double quotes.
                return true;
            }
            continue;
        }
        match ch {
            '\\' => {
                prev_escape = true;
                continue;
            }
            '\'' => in_single = true,
            '"' => in_double = true,
            '*' | '?' | '[' | '$' | '`' => return true,
            '~' if at_word_start => return true,
            c if c.is_whitespace() => {
                at_word_start = true;
                continue;
            }
            _ => {}
        }
        at_word_start = false;
    }
    in_single || in_double || prev_escape
}

/// One strict ReadOnly tokenizer: quotes are removed, nothing is expanded, and any construct whose
/// meaning depends on bash (`=`, `:`, `,`, `^`, `&`, `#`, `%` word prefixes are data; `>`/`<` are
/// redirection; an unbalanced quote is unterminated) makes the whole segment unusable. It is used
/// instead of `tokenize_shell_segment` because that display tokenizer drops `k=v` pairs and
/// redirection targets, which would silently change the argv actually executed.
fn strict_readonly_tokens(raw: &str) -> Option<Vec<String>> {
    #[derive(PartialEq)]
    enum State {
        Plain,
        Single,
        Double,
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut state = State::Plain;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match state {
            State::Plain => match ch {
                '\\' => {
                    let next = chars.next()?;
                    cur.push(next);
                    has_token = true;
                }
                '\'' => {
                    state = State::Single;
                    has_token = true;
                }
                '"' => {
                    state = State::Double;
                    has_token = true;
                }
                c if c.is_whitespace() => {
                    if has_token {
                        tokens.push(std::mem::take(&mut cur));
                        has_token = false;
                    }
                }
                '>' | '<' | '&' | '|' | ';' | '#' | '(' | ')' | '\n' => return None,
                _ => {
                    cur.push(ch);
                    has_token = true;
                }
            },
            State::Single => {
                if ch == '\'' {
                    state = State::Plain;
                } else {
                    cur.push(ch);
                }
            }
            State::Double => match ch {
                '\\' => cur.push(chars.next()?),
                '"' => state = State::Plain,
                '$' | '`' => return None,
                _ => cur.push(ch),
            },
        }
    }
    if state != State::Plain {
        return None;
    }
    if has_token {
        tokens.push(cur);
    }
    if tokens.is_empty() {
        return None;
    }
    Some(tokens)
}

// ---------------------------------------------------------------------------------------------
// git grammar
// ---------------------------------------------------------------------------------------------

/// A written revision endpoint; `HEAD~1` is revision syntax, not home-directory expansion.
fn git_is_revision_endpoint(arg: &str) -> bool {
    !arg.is_empty()
        && !arg.starts_with(['-', '/', '~'])
        && arg != "."
        && !arg.contains("..")
        && !arg.starts_with("./")
        && !arg.starts_with("../")
}

/// Count written endpoints in either a single revision or an explicit `A..B` / `A...B` range.
fn git_revision_endpoints(arg: &str) -> Option<usize> {
    if let Some((left, right)) = arg.split_once("...").or_else(|| arg.split_once("..")) {
        return (git_is_revision_endpoint(left) && git_is_revision_endpoint(right)).then_some(2);
    }
    git_is_revision_endpoint(arg).then_some(1)
}

/// Flags that reopen execution, configuration or output surfaces. Git accepts abbreviated long
/// options and attached short values, so those spellings are refused by the same owner too.
fn git_reexec_flag(flag: &str) -> bool {
    const LONG_FLAGS: &[&str] = &[
        "--ext-diff",
        "--textconv",
        "--filters",
        "--output",
        "--config",
        "--config-env",
        "--git-dir",
        "--work-tree",
        "--namespace",
        "--exec-path",
        "--submodule",
        "--recurse-submodules",
        "--upload-pack",
        "--open-files-in-pager",
    ];
    let name = flag.split('=').next().unwrap_or(flag);
    (name.starts_with("--") && name.len() > 2 && LONG_FLAGS.iter().any(|f| f.starts_with(name)))
        || ["-c", "-C", "-o"].iter().any(|f| name.starts_with(f))
}

/// Only options with no separate value can be skipped while counting revisions. Unknown options
/// fail closed, rather than counting an option's payload as a second comparison endpoint.
fn readonly_diff_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--stat"
            | "--numstat"
            | "--shortstat"
            | "--name-only"
            | "--name-status"
            | "--raw"
            | "-p"
            | "--patch"
            | "-s"
            | "--no-patch"
            | "--summary"
            | "--check"
            | "--exit-code"
            | "--quiet"
            | "--binary"
            | "--full-index"
            | "--no-ext-diff"
            | "--no-textconv"
            | "--no-color"
            | "--color"
            | "--no-renames"
            | "--minimal"
            | "--patience"
            | "--histogram"
            | "--ignore-space-at-eol"
            | "--ignore-cr-at-eol"
            | "--ignore-blank-lines"
            | "-w"
            | "-b"
            | "-R"
            | "-z"
    ) || flag
        .strip_prefix("-U")
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        || [
            "--stat=",
            "--unified=",
            "--color=",
            "--diff-algorithm=",
            "--src-prefix=",
            "--dst-prefix=",
            "--relative=",
        ]
        .iter()
        .any(|prefix| flag.starts_with(prefix))
}

/// Return the number of explicit revision arguments for an object/index comparison. Appending
/// `--` to the admitted argv below forces Git to resolve them as objects, never implicit paths.
/// Pathspecs after `--` do not change either comparison endpoint.
fn readonly_diff_revisions(rest: &[String]) -> Option<(bool, Vec<usize>)> {
    let mut cached = false;
    let mut revisions = Vec::new();
    for tok in rest {
        match tok.as_str() {
            "--" => break,
            "--cached" | "--staged" => cached = true,
            flag if flag.starts_with('-') => {
                if !readonly_diff_flag(flag) {
                    return None;
                }
            }
            rev => revisions.push(git_revision_endpoints(rev)?),
        }
    }
    Some((cached, revisions))
}

/// One diff shape, classified once: object comparisons never touch the working tree, a worktree
/// comparison hands the working-tree blob to the repository's own filter/textconv programs (and is
/// therefore admitted only with per-driver neutralization on the executed argv).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadonlyDiffShape {
    ObjectSpace,
    Worktree,
}

/// Classify a `git diff` argument list. `None` means the shape is not in the admitted grammar.
fn readonly_diff_shape(rest: &[String]) -> Option<ReadonlyDiffShape> {
    let (cached, revisions) = readonly_diff_revisions(rest)?;
    if cached {
        return (revisions.is_empty() || revisions == [1])
            .then_some(ReadonlyDiffShape::ObjectSpace);
    }
    if revisions == [1, 1] || revisions == [2] {
        Some(ReadonlyDiffShape::ObjectSpace)
    } else {
        // Index-vs-worktree (no revision), one written endpoint, or a relative range.
        Some(ReadonlyDiffShape::Worktree)
    }
}

/// Every configured `filter.<driver>.*` name in the repository that owns the executed working
/// directory. The enumeration runs the same pinned `git` invocation the plan spawns; `None` (git
/// missing, unreadable config, unexpected exit) makes the caller refuse the segment.
fn readonly_git_filter_drivers(cwd: &Path) -> Option<Vec<String>> {
    let output = std::process::Command::new("git")
        .args(READONLY_GIT_PREFIX)
        .arg("config")
        .arg("--get-regexp")
        .arg(READONLY_FILTER_ENUM_PATTERN)
        .current_dir(cwd)
        .env_clear()
        .envs(READONLY_ENV_PINS.iter().copied())
        .envs(
            ["PATH", "HOME"]
                .iter()
                .filter_map(|key| std::env::var_os(key).map(|val| (*key, val))),
        )
        .output()
        .ok()?;
    if !output.status.success() {
        // `--get-regexp` exits 1 with no output when nothing matches: no configured drivers.
        let no_match = output.status.code() == Some(1)
            && output.stdout.iter().all(|b| b.is_ascii_whitespace());
        if no_match {
            return Some(Vec::new());
        }
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let mut drivers: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some(key) = line.split_whitespace().next() else {
            continue;
        };
        let Some(body) = key.strip_prefix("filter.") else {
            continue;
        };
        let Some((driver, _attr)) = body.rsplit_once('.') else {
            continue;
        };
        if !driver.is_empty() && !drivers.iter().any(|d| d == driver) {
            drivers.push(driver.to_string());
        }
    }
    Some(drivers)
}

/// `-c` pairs that neutralize each configured driver so a repository `.gitattributes` can no longer
/// point an admitted worktree diff at an arbitrary program:
/// - `clean` / `smudge` are replaced by the identity `cat` (that is exactly what a worktree-vs-object
///   comparison asks them for);
/// - `process` is *cleared*, not pinned to `cat`: it is a persistent `git-filter-server` protocol, so
///   a literal `cat` fails initialization and spams stderr. Clearing it drops the driver back to the
///   one-shot converters above, which are already neutralized;
/// - `required` is a boolean and is cleared with its own value so a driver that demands a converter
///   does not turn the admitted diff into a fatal error.
fn readonly_git_filter_overrides(drivers: &[String]) -> Vec<String> {
    let mut overrides = Vec::with_capacity(drivers.len() * 8);
    for driver in drivers {
        for key in ["clean", "smudge"] {
            overrides.push("-c".to_string());
            overrides.push(format!("filter.{driver}.{key}=cat"));
        }
        // `-c key=` sets an empty value, which Git treats as unset for these keys.
        for key in ["process", "required"] {
            overrides.push("-c".to_string());
            overrides.push(format!("filter.{driver}.{key}="));
        }
    }
    overrides
}

/// Only this ordered grammar is admitted; the revision uses the existing endpoint parser:
/// `git grep [<shape-flag>...] <pattern> <rev|revA..revB> [-- <pathspec>...]`.
/// Unknown flags, index endpoints, misplaced options and extra free arguments fail closed.
fn readonly_git_grep_argv_ok(rest: &[String]) -> bool {
    enum GrepPos {
        Pattern,
        Rev,
        Done,
        Pathspec(bool),
    }
    let mut pos = GrepPos::Pattern;
    for tok in rest {
        let tok = tok.as_str();
        pos = match pos {
            GrepPos::Pattern if READONLY_GIT_GREP_SHAPE_FLAGS.contains(&tok) => continue,
            GrepPos::Pattern if !tok.is_empty() && !tok.starts_with('-') => GrepPos::Rev,
            GrepPos::Rev if !tok.contains("...") && git_revision_endpoints(tok).is_some() => {
                GrepPos::Done
            }
            GrepPos::Done if tok == "--" => GrepPos::Pathspec(false),
            // After `--`, nonempty tokens are pathspecs, never options or revision endpoints.
            GrepPos::Pathspec(_) if !tok.is_empty() => GrepPos::Pathspec(true),
            _ => return false,
        };
    }
    matches!(pos, GrepPos::Done | GrepPos::Pathspec(true))
}

/// Subcommands whose same-name write form is reachable through flags/arguments: only an exact
/// read-only argv shape is admitted, and free arguments are refused.
fn readonly_git_subcommand_argv_ok(sub: &str, rest: &[String]) -> bool {
    let mut i = 0;
    while i < rest.len() {
        let tok = rest[i].as_str();
        if !tok.starts_with('-') {
            i += 1;
            continue;
        }
        if git_reexec_flag(tok) {
            return false;
        }
        let ok = match sub {
            "branch" => match tok {
                "-a" | "-r" | "-v" | "-vv" | "-l" | "--list" | "--show-current" => true,
                _ if tok.starts_with("--sort=")
                    || tok.starts_with("--format=")
                    || tok.starts_with("--abbrev") =>
                {
                    true
                }
                "--contains" | "--no-contains" => {
                    let has_rev = rest.get(i + 1).is_some_and(|v| !v.starts_with('-'));
                    if has_rev {
                        i += 1;
                    }
                    has_rev
                }
                "--merged" | "--no-merged" => {
                    if rest.get(i + 1).is_some_and(|v| !v.starts_with('-')) {
                        i += 1;
                    }
                    true
                }
                _ => false,
            },
            "tag" => match tok {
                _ if tok.starts_with("--sort=") || tok.starts_with("--format=") => true,
                "-l" | "--list" | "--merged" | "--no-merged" => true,
                // Rev-payload forms consume the following free argument, so step over it.
                "--contains" | "--no-contains" | "--points-at" => {
                    let has_rev = rest.get(i + 1).is_some_and(|v| !v.starts_with('-'));
                    if has_rev {
                        i += 1;
                    }
                    has_rev
                }
                _ if tok.starts_with("-n") => {
                    tok.len() == 2 || tok[2..].chars().all(|c| c.is_ascii_digit())
                }
                _ => false,
            },
            "remote" => matches!(tok, "-v" | "--verbose"),
            "worktree" => tok == "--porcelain",
            _ => false,
        };
        if !ok {
            return false;
        }
        i += 1;
    }
    // Free arguments. `remote` takes none: `git remote show <name>` inspects `refs/remotes`, and
    // `git remote show <url>` performs a network probe, so neither is a read-only side-effect-free
    // form. Without arguments `git remote` / `git remote -v` only list configured names/URLs.
    let free: Vec<&String> = rest.iter().filter(|t| !t.starts_with('-')).collect();
    match sub {
        "remote" => free.is_empty(),
        "worktree" => matches!(free.as_slice(), [only] if only.as_str() == "list"),
        _ => free.is_empty(),
    }
}

/// Exact-form Git admission for one `git <sub> <rest>` argv. The final ruling requires a named
/// object for `show`, refuses `stash`/`diff-files`/`diff-index HEAD`, admits `diff-index` only with
/// an explicit cached endpoint, and admits the worktree-diff family only because the built argv
/// pins each configured driver (see `readonly_git_filter_overrides`).
fn is_readonly_git_segment(sub: &str, rest: &[String]) -> bool {
    if rest.iter().any(|a| git_reexec_flag(a)) {
        return false;
    }
    match sub {
        // `show` is deliberately absent from the unconditional table: it is admitted only with a
        // named object below, so bare `git show` (implicit HEAD) never rides along.
        _ if READONLY_GIT_SUBCOMMANDS.contains(&sub) => true,
        // `grep` keeps its own exact shape: see `readonly_git_grep_argv_ok`.
        "grep" => readonly_git_grep_argv_ok(rest),
        // `diff` is admitted per *shape*: object comparisons never touch the working tree, while a
        // working-tree comparison is admitted only because the executor pins every repository filter
        // driver on the same argv (see `readonly_git_filter_overrides`).
        "diff" => readonly_diff_shape(rest).is_some(),
        "diff-index" => {
            matches!(readonly_diff_revisions(rest), Some((true, revs)) if revs == [1])
        }
        // `show` needs a named object: bare `git show` would re-run HEAD's textconv/filter path
        // with no revision the caller declared, so it stays out of the admitted grammar.
        "show" => rest
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| !a.starts_with('-') && git_revision_endpoints(a).is_some()),
        // A clean filter only runs when a *working-tree blob* is handed to it to produce
        // index/object content. `status` refreshes the index cache and `ls-files --modified`
        // compares cached stat data, so neither releases a worktree blob to a repository program.
        // The token sets are per-subcommand and never shared: `-s` means `--short` under `status`
        // but `--stage` under `ls-files`, and the latter emits index entry mode/object IDs rather
        // than cached stat data, so it must not ride along with the stat-only selectors.
        "status" => {
            if rest.is_empty() {
                return true;
            }
            rest.iter()
                .all(|a| matches!(a.as_str(), "--porcelain" | "--short" | "-s"))
        }
        "ls-files" => {
            // `ls-files` always needs one of the stat-only selectors below; a bare listing also
            // returns deleted entries, and `-s`/`--stage` read index objects instead of stat data.
            if rest.is_empty() {
                return false;
            }
            rest.iter()
                .all(|a| matches!(a.as_str(), "--modified" | "-m"))
        }
        _ => false,
    }
}

/// One verdict for a `git <sub> <rest>` argv. Same-name write forms keep their exact-shape rules.
fn is_git_subcommand_admitted(sub: &str, rest: &[String]) -> bool {
    if rest.iter().any(|a| git_reexec_flag(a)) {
        return false;
    }
    if matches!(sub, "branch" | "tag" | "remote" | "worktree") {
        return readonly_git_subcommand_argv_ok(sub, rest);
    }
    is_readonly_git_segment(sub, rest)
}

/// Build the final argv once, during admission. The executor spawns exactly this plan, including the
/// filter-driver overrides computed here, so admission and execution cannot diverge. A trailing
/// revision separator prevents Git from treating purported object names as worktree pathspecs.
fn readonly_git_argv(tokens: &[String], cwd: &Path) -> Option<Vec<String>> {
    let sub = tokens.get(1)?;
    let rest = tokens.get(2..).unwrap_or(&[]);
    let mut argv = vec![tokens[0].clone()];
    argv.extend(READONLY_GIT_PREFIX.iter().map(|s| (*s).to_string()));
    // A working-tree comparison releases a worktree blob to whatever program the repository's
    // `.gitattributes` names, so every configured driver is pinned to `cat` on this same argv. An
    // unreadable enumeration refuses the segment instead of running a diff that could execute it.
    if sub == "diff" && readonly_diff_shape(rest)? == ReadonlyDiffShape::Worktree {
        let drivers = readonly_git_filter_drivers(cwd)?;
        argv.extend(readonly_git_filter_overrides(&drivers));
    }
    argv.push(sub.clone());
    if matches!(sub.as_str(), "diff" | "diff-index" | "log" | "show") {
        argv.extend(READONLY_GIT_DIFF_OPTIONS.iter().map(|s| (*s).to_string()));
    }
    argv.extend_from_slice(rest);
    // `grep` shares diff's ambiguity: its second free argument is accepted as a tree or as a
    // worktree path, so a same-named file would silently turn an object read into a worktree read.
    // An appended separator forces object resolution; an unresolvable name then fails in Git
    // instead of reading the working tree. A user-supplied `--` already terminates the list.
    if matches!(sub.as_str(), "diff" | "diff-index" | "grep") && !rest.iter().any(|t| t == "--") {
        argv.push("--".to_string());
    }
    Some(argv)
}

// ---------------------------------------------------------------------------------------------
// Non-git grammar
// ---------------------------------------------------------------------------------------------

/// Wrapper / prefix programs whose inner command cannot be admitted verbatim: unwrapping keeps only
/// the primary inner segment, so a multi-segment inner script would bypass per-segment checks.
fn is_readonly_forbidden_wrapper(base: &str) -> bool {
    matches!(
        base,
        "env"
            | "sudo"
            | "time"
            | "nohup"
            | "command"
            | "exec"
            | "nice"
            | "timeout"
            | "bash"
            | "sh"
            | "zsh"
            | "dash"
            | "ksh"
            | "fish"
            | "xargs"
    )
}

/// Flags that turn an otherwise read-only search tool into an arbitrary-program runner or a
/// write-side effect. Checked on the literal argv of `find` / `rg` / `grep`.
fn is_readonly_forbidden_tool_flag(base: &str, tok: &str) -> bool {
    let flag = tok.split('=').next().unwrap_or(tok);
    match base {
        "find" => matches!(
            flag,
            "-exec"
                | "-execdir"
                | "-ok"
                | "-okdir"
                | "-delete"
                | "-fprint"
                | "-fprint0"
                | "-fprintf"
                | "-fls"
        ),
        "rg" => matches!(flag, "--pre" | "--pre-glob" | "--hostname-bin"),
        "grep" | "egrep" | "fgrep" => matches!(flag, "-f" | "--file"),
        _ => false,
    }
}

/// Positive argv whitelist for one plan segment. `tokens` are already literal (no expansion, no
/// redirection, no wrapper). The display classifier (`classify_shell_tool_category`) is the single
/// classification truth source for non-git commands; git then goes through the exact-shape tables
/// above, which only *narrow* what the classifier calls `read`.
fn readonly_segment_argv(tokens: &[String], repo_root: &Path) -> Option<Vec<String>> {
    let base = tool_basename(tokens.first()?);
    if is_setup_builtin(&base) || base == "source" || base == "." {
        return None;
    }
    if base == "git" {
        if tokens.get(1).is_some_and(|t| t.starts_with('-')) {
            // Pre-subcommand flags are refused: the executor owns that position for its own pins.
            return None;
        }
        let sub = tokens.get(1)?;
        let rest = tokens.get(2..).unwrap_or(&[]);
        if !is_git_subcommand_admitted(sub, rest) {
            return None;
        }
        return readonly_git_argv(tokens, repo_root);
    }
    let parsed = parse_segment_into_shell_tool(tokens)?;
    if !matches!(classify_shell_tool_category(&parsed), "read" | "search") {
        return None;
    }
    if tokens[1..]
        .iter()
        .any(|t| is_readonly_forbidden_tool_flag(&parsed.tool, t))
    {
        return None;
    }
    Some(tokens.to_vec())
}

// ---------------------------------------------------------------------------------------------
// Admission
// ---------------------------------------------------------------------------------------------

/// The single ReadOnly admission owner: one parse produces both the decision and the argv plan.
/// Returns `None` (fail-closed, no fallback to bash) when any segment is not provably read-only, or
/// when any residual bash expansion syntax survives in the raw text.
pub fn plan_readonly_exec(raw: &str, workspace_root: &Path) -> Option<ReadonlyExecPlan> {
    let cleaned = strip_heredoc_bodies(raw);
    if cleaned.trim().is_empty() {
        return None;
    }
    let segments = split_shell_segments_with_links(&cleaned)?;
    if segments.is_empty() {
        return None;
    }
    let mut cwd: Option<PathBuf> = None;
    let mut plan_segments: Vec<PlanSegment> = Vec::new();
    // Every planned process runs in the same directory: the leading `cd` (if any) selects it for the
    // whole list, and a git filter-driver enumeration must read exactly the repository the executor
    // will spawn in. The value is therefore resolved once, before any argv is built.
    let mut repo_root = workspace_root.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        // Capture-only descriptor duplication (`2>&1`) is stripped before tokenizing: it does not
        // change the executed argv, and anything that re-points a descriptor at a file stays a
        // rejection. The plan's argv comes from the strict tokenizer only: any construct whose
        // meaning depends on bash (redirection, unbalanced quote, `$`/backtick inside double quotes)
        // fails closed.
        let cleaned_seg = strip_readonly_capture_redirections(&seg.text)?;
        // Redirections are judged per segment, after capture-only duplication has been proven
        // identical to the literal argv: a file-naming form anywhere is a write/read channel.
        if has_write_redirection(&cleaned_seg) {
            return None;
        }
        let seg_text = cleaned_seg.as_str();
        let tokens = strict_readonly_tokens(seg_text)?;
        let Some(first) = tokens.first() else {
            continue;
        };
        let base = tool_basename(first);
        if base == "cd" {
            // A leading `cd <dir>` sets the working directory for every later segment; it must be
            // the first segment, appear once, and be followed by real read-only work. Its target is a
            // path, not command text, so it is validated by the expansion check alone.
            if idx != 0 || cwd.is_some() || tokens.len() != 2 {
                return None;
            }
            if has_unquoted_glob_or_tilde(seg_text)
                || tokens.iter().any(|t| has_shell_expansion_syntax(t))
            {
                return None;
            }
            let target = &tokens[1];
            if target.is_empty() {
                return None;
            }
            // A relative target must stay inside the workspace: `cd ..` would move the executed
            // process outside the directory the plan was admitted against.
            if target == ".." || target.starts_with("../") {
                return None;
            }
            let path = PathBuf::from(target);
            cwd = Some(if path.is_absolute() {
                path
            } else {
                workspace_root.join(path)
            });
            repo_root = cwd.clone().unwrap_or_else(|| workspace_root.to_path_buf());
            continue;
        }
        // Expansion, globbing and tilde are refused on the raw segment text before tokenizing.
        if has_unquoted_glob_or_tilde(seg_text) {
            return None;
        }
        if tokens.iter().any(|t| has_shell_expansion_syntax(t)) {
            return None;
        }
        // Wrappers hide a nested script whose extra segments would escape per-segment checks.
        if is_readonly_forbidden_wrapper(&base) || base == "source" || base == "." {
            return None;
        }
        if is_setup_builtin(&base) {
            return None;
        }
        let link = if seg.link == ShellLink::Start && !plan_segments.is_empty() {
            // `cd` swallowed the first segment, so the next one starts a list whose preceding
            // operator is gone. Only an unconditional `;` can stand in for it.
            ShellLink::Seq
        } else {
            seg.link
        };
        // The leading `cd` is already resolved into `repo_root`, so every planned git argv is built
        // against the single directory this process will actually run in.
        plan_segments.push(PlanSegment {
            link,
            argv: readonly_segment_argv(&tokens, &repo_root)?,
        });
    }
    if plan_segments.is_empty() {
        return None;
    }
    if let Some(first) = plan_segments.first_mut() {
        first.link = ShellLink::Start;
    }
    Some(ReadonlyExecPlan {
        cwd,
        repo_root,
        segments: plan_segments,
    })
}

/// Classification entry for callers that only need the verdict. The workspace base only selects
/// which directory a git filter-driver enumeration reads; it never changes the verdict for a
/// command without `cd`. It is therefore taken from the process working directory, so a `cd`-led
/// command is classified against a real repository instead of against `/`.
pub fn is_readonly_safe_shell_command(raw: &str) -> bool {
    let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    plan_readonly_exec(raw, &base).is_some()
}

/// Documented refusal wording, shared by the admission entry in `tool_ops::mod` and this module so
/// the two cannot drift apart.
pub const READONLY_REFUSAL: &str = "sandbox: read-only mode forbids exec_command";

/// ReadOnly entry used by the `exec_command | shell` branch: admit or refuse, then execute exactly
/// the admitted plan. `Err` carries the documented refusal, `Ok` the rendered output.
pub async fn exec_readonly_shell(
    raw: &str,
    workspace_root: &Path,
    timeout_ms: Option<u64>,
    abort_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<String, String> {
    let Some(plan) = plan_readonly_exec(raw, workspace_root) else {
        return Err(READONLY_REFUSAL.to_string());
    };
    // The plan carries the directory its argv was built against; executing anywhere else would
    // break admission/execution sameness.
    let cwd = plan.repo_root.clone();
    run_readonly_plan(&plan, &cwd, timeout_ms, abort_rx).await
}

/// Convenience wrapper for the `exec_command | shell` branch so the module-owned refusal wording
/// and the `fail_result` shaping stay in one place.
pub fn readonly_refusal(call: &ToolCall) -> ToolResult {
    fail_result(call, READONLY_REFUSAL)
}

// ---------------------------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------------------------

/// Execute a ReadOnly plan with the real operator semantics carried by the plan: `;` runs
/// unconditionally, `&&` stops the list on failure, `||` runs only on failure, and `|` connects
/// stdout of one process to stdin of the next. Every process is spawned from the literal argv of
/// the plan, never through bash.
async fn run_readonly_plan(
    plan: &ReadonlyExecPlan,
    cwd: &Path,
    explicit_timeout_ms: Option<u64>,
    mut abort_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<String, String> {
    let multi = plan.segments.len() > 1;
    let mut outputs: Vec<String> = Vec::new();
    let mut carry: Option<Vec<u8>> = None;
    // `true` while the last executed segment failed, so `&&` / `||` can short-circuit exactly like
    // the shell operator that joined them.
    let mut chain_failed = false;
    // Weakest link in the list: every successful failure (an `||` right-hand side) inherits it, so
    // a recovered compound still reports the failure that triggered the recovery.
    let mut pending_failure: Option<String> = None;
    for (idx, seg) in plan.segments.iter().enumerate() {
        let index = if multi { Some(idx + 1) } else { None };
        match seg.link {
            ShellLink::Start | ShellLink::Seq => {
                // `;` and the first segment always run: the failure state is reset here.
                chain_failed = false;
            }
            ShellLink::And => {
                if chain_failed {
                    // Bash skips the right-hand side of `&&` after a failure; the plan records the
                    // operator, so execution skips it too instead of turning it into `;`.
                    continue;
                }
            }
            ShellLink::Or => {
                if !chain_failed {
                    // Bash skips the right-hand side of `||` after a success.
                    continue;
                }
                chain_failed = false;
            }
            ShellLink::Pipe => {}
        }
        let stdin = if seg.link == ShellLink::Pipe {
            carry.take()
        } else {
            None
        };
        let out = run_shell_argv(
            &seg.argv,
            cwd,
            explicit_timeout_ms,
            abort_rx.as_deref_mut(),
            stdin,
        )
        .await?;
        if !out.status.success() {
            let code = out.status.code().unwrap_or(-1);
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
            .trim()
            .to_string();
            if seg.link == ShellLink::Pipe {
                // A broken pipe stage has no defined downstream value to feed, so the list stops.
                return Err(match index {
                    Some(i) => {
                        format!("Command failed (exit code {code}):\nsegment {i}: {combined}")
                    }
                    None => format!("Command failed (exit code {code}):\n{combined}"),
                });
            }
            let rendered = match index {
                Some(i) => format!("Command failed (exit code {code}):\nsegment {i}: {combined}"),
                None => format!("Command failed (exit code {code}):\n{combined}"),
            };
            match seg.link {
                // `;` and `&&`: a failure is the list's result; `&&` additionally blocks its
                // right-hand side through `chain_failed`.
                ShellLink::Seq | ShellLink::And | ShellLink::Start | ShellLink::Or => {
                    // `||` records the same failure as data for its right-hand side, which the
                    // `chain_failed` flag now lets run; `;`/`&&` simply keep it as the result.
                    chain_failed = true;
                    pending_failure.get_or_insert_with(|| rendered.clone());
                    outputs.push(rendered);
                }
                ShellLink::Pipe => unreachable!("pipe failures return above"),
            }
            continue;
        }
        // Success: a pipe stage hands its stdout to the next process.
        if seg.link == ShellLink::Pipe {
            carry = Some(out.stdout);
            continue;
        }
        let text = shell_output_to_string(out.stdout);
        outputs.push(text);
        chain_failed = false;
    }
    if let Some(bytes) = carry {
        outputs.push(shell_output_to_string(bytes));
    }
    let joined = outputs
        .into_iter()
        .filter(|s| s != "(no output)")
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    // A compound list that recovered through `||` is not a clean success: the failure that
    // triggered the recovery stays visible instead of being swallowed by the recovered tail.
    if let Some(failure) = pending_failure {
        return Err(failure);
    }
    Ok(if joined.is_empty() {
        "(no output)".into()
    } else {
        joined
    })
}

/// Shared shell execution for ReadOnly plans: one spawn, one cancel loop, one timeout policy and one
/// output shape, with the hardened environment pinned here.
async fn run_shell_argv(
    argv: &[String],
    cwd: &Path,
    explicit_timeout_ms: Option<u64>,
    abort_rx: Option<&mut watch::Receiver<bool>>,
    stdin_bytes: Option<Vec<u8>>,
) -> Result<std::process::Output, String> {
    let Some(program) = argv.first() else {
        return Err("shell spawn failed: empty argv".to_string());
    };
    let mut cmd_builder = Command::new(program);
    cmd_builder
        .args(&argv[1..])
        .current_dir(cwd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // A pipeline stage receives the previous stage's stdout as its stdin; every other process uses
    // `/dev/null` so background process-group children (`process_group(0)`) never hang on SIGTTIN.
    if stdin_bytes.is_some() {
        cmd_builder.stdin(std::process::Stdio::piped());
    } else {
        cmd_builder.stdin(std::process::Stdio::null());
    }
    cmd_builder.env_clear();
    // Only executable lookup and the home path are inherited; all other values are fixed.
    for key in ["PATH", "HOME"] {
        if let Some(val) = std::env::var_os(key) {
            cmd_builder.env(key, val);
        }
    }
    for (key, val) in READONLY_ENV_PINS {
        cmd_builder.env(key, val);
    }
    match cmd_builder.spawn() {
        Ok(mut child) => {
            // The stdin writer must make progress while the child runs: feeding it to completion
            // before waiting would deadlock as soon as the pipeline exceeds the pipe buffer.
            let mut child_stdin = child.stdin.take();
            let stdin_feed = async {
                if let (Some(bytes), Some(pipe)) = (stdin_bytes, child_stdin.as_mut()) {
                    use tokio::io::AsyncWriteExt;
                    if pipe.write_all(&bytes).await.is_err() {
                        return Err("shell pipe stdin write failed".to_string());
                    }
                    if pipe.shutdown().await.is_err() {
                        return Err("shell pipe stdin close failed".to_string());
                    }
                }
                Ok(())
            };
            let wait_fut = async {
                let wait_for_output = async {
                    let _ = stdin_feed.await;
                    child
                        .wait_with_output()
                        .await
                        .map_err(|e| format!("shell wait failed: {e}"))
                };
                if let Some(ms) = explicit_timeout_ms {
                    match tokio::time::timeout(Duration::from_millis(ms.max(100)), wait_for_output)
                        .await
                    {
                        Ok(res) => res,
                        Err(_) => Err(format!("shell timed out after {ms}ms")),
                    }
                } else {
                    wait_for_output.await
                }
            };
            if let Some(rx) = abort_rx {
                tokio::select! {
                    biased;
                    _ = async {
                        while !*rx.borrow() {
                            if rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    } => Err("shell cancelled: task aborted".to_string()),
                    res = wait_fut => res,
                }
            } else {
                wait_fut.await
            }
        }
        Err(e) => Err(format!("shell spawn failed: {e}")),
    }
}

fn shell_output_to_string(bytes: Vec<u8>) -> String {
    let text = String::from_utf8_lossy(&bytes).trim().to_string();
    if text.is_empty() {
        "(no output)".into()
    } else {
        text
    }
}

/// Live admission probe for a real git fixture: prints one line per command with the verdict and
/// the planned argv. Run with `cargo test -p ha-operators readonly_live_probe -- --ignored --nocapture`.
#[cfg(test)]
mod live_probe {
    use super::*;
    use std::fs;
    use std::process::Command as StdCommand;

    fn sh(dir: &Path, cmd: &str) {
        let out = StdCommand::new("/bin/bash")
            .arg("-lc")
            .arg(cmd)
            .current_dir(dir)
            .output()
            .expect("fixture shell");
        assert!(
            out.status.success(),
            "fixture failed: {cmd}\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    #[ignore]
    fn readonly_live_probe() {
        let dir =
            std::env::temp_dir().join(format!("ha-ro-live-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        sh(&dir, "git init -q");
        sh(&dir, "git config user.email ro@example.invalid");
        sh(&dir, "git config user.name ro");
        fs::write(dir.join("tracked.txt"), "one\n").unwrap();
        sh(&dir, "git add tracked.txt && git commit -qm base");
        fs::write(dir.join("tracked.txt"), "one\ntwo\n").unwrap();
        let marker = dir.join("FILTER_MARKER");
        let script = dir.join("clean.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch {}\ncat\n", marker.display()),
        )
        .unwrap();
        sh(&dir, &format!("chmod +x {}", script.display()));
        let driver = format!("drv{}", uuid::Uuid::new_v4().simple());
        sh(
            &dir,
            &format!("git config filter.{driver}.clean {}", script.display()),
        );
        sh(&dir, &format!("git config filter.{driver}.required true"));
        fs::write(
            dir.join(".gitattributes"),
            format!("*.txt filter={driver}\n"),
        )
        .unwrap();

        let mut fails = 0usize;
        println!("=== ADMIT (positive) ===");
        for cmd in [
            "git status",
            "git status --porcelain",
            "git status --short",
            "git ls-files --modified",
            "git diff --stat",
            "git diff --name-only",
            "git diff --raw",
            "git diff -p",
            "git diff -U3",
            "git diff HEAD",
            "git diff HEAD~1 HEAD",
            "git log --oneline",
            "git show HEAD",
            "git rev-parse HEAD",
            "git grep tracked HEAD",
            "git branch --list",
            "git remote -v",
            "git worktree list",
        ] {
            let plan = plan_readonly_exec(cmd, &dir);
            let marker_hit = marker.exists();
            match plan {
                Some(p) => println!(
                    "OK   {cmd:<28} argv={:?} marker_before={marker_hit}",
                    p.segments[0].argv
                ),
                None => {
                    fails += 1;
                    println!("FAIL {cmd:<28} (expected admission, got refusal)");
                }
            }
        }
        println!("=== REFUSE (negative) ===");
        for cmd in [
            "git commit -m x",
            "git push",
            "touch newfile",
            "rm -f tracked.txt",
            "git diff-files",
            "git diff-index HEAD",
            "git stash list",
            "git show",
            "git diff --output=o.txt",
            "git diff --no-index a b",
            "git status > out.txt",
            "git status && touch gated",
            "source ./x.sh",
            ". ./x.sh",
            "bash -c 'git status'",
            "sh -c 'git status'",
            "echo $(git rev-parse HEAD)",
            "bash -lc \"git status\"",
            "rg --pre ./evil tracked.txt",
            "grep -f patterns.txt tracked.txt",
            "find . -exec touch {} ;",
            "find . -delete",
            "cd .. && git status",
            "git status &&",
        ] {
            match plan_readonly_exec(cmd, &dir) {
                None => println!("OK   {cmd:<28} refused"),
                Some(p) => {
                    fails += 1;
                    println!(
                        "FAIL {cmd:<28} admitted (expected refusal) argv={:?}",
                        p.segments
                    );
                }
            }
        }
        // Real execution of one admitted diff: the filter marker must stay absent.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let out = rt.block_on(exec_readonly_shell("git diff --stat", &dir, None, None));
        println!("=== EXEC git diff --stat ===");
        println!("{:?}", out);
        println!("marker_after={}", marker.exists());
        if marker.exists() {
            fails += 1;
        }
        if !out.as_deref().unwrap_or("").contains("tracked.txt") {
            fails += 1;
        }
        println!("TOTAL_FAILS={fails}");
        assert_eq!(fails, 0, "live probe failures: {fails}");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{SandboxConfig, SandboxMode, ToolCall};
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::fs;
    use std::process::Command as StdCommand;

    fn sh(dir: &Path, cmd: &str) {
        let status = StdCommand::new("/bin/bash")
            .arg("-lc")
            .arg(cmd)
            .current_dir(dir)
            .status()
            .expect("fixture shell");
        assert!(status.success(), "fixture command failed: {cmd}");
    }

    /// A real git repository with one committed file that is modified in the worktree, so both
    /// object-space and worktree-space reads have something to report.
    fn repo_fixture(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ha-ro-plan-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        sh(&dir, "git init -q");
        sh(&dir, "git config user.email ro@example.invalid");
        sh(&dir, "git config user.name ro");
        fs::write(dir.join("tracked.txt"), "one\n").unwrap();
        sh(&dir, "git add tracked.txt && git commit -qm base");
        fs::write(dir.join("tracked.txt"), "one\ntwo\n").unwrap();
        dir
    }

    fn tool_ctx<'a>(dir: &'a Path, sandbox: &'a SandboxConfig) -> super::super::ToolContext<'a> {
        super::super::ToolContext {
            task_id: "t-readonly",
            agent_key: Some("proj:reviewer"),
            workspace_root: dir,
            logs_root: None,
            sandbox,
        }
    }

    fn readonly_call(cmd: &str) -> ToolCall {
        let mut args = BTreeMap::new();
        args.insert("command".into(), Value::String(cmd.into()));
        ToolCall {
            call_id: "c-ro".into(),
            name: "exec_command".into(),
            arguments: args,
        }
    }

    /// The admission matrix, asserted on the *plan* (argv level), not on the display string.
    #[test]
    fn readonly_admission_matrix_is_argv_level() {
        let dir = repo_fixture("matrix");
        let base = dir.as_path();
        // Pure object / stat reads are admitted.
        for ok in [
            "git rev-parse HEAD",
            "git log --oneline -1",
            "git show HEAD",
            "git status",
            "git status --porcelain",
            "git status --short",
            "git ls-files --modified",
            "git ls-files -m",
            "git diff --cached",
            "git diff HEAD~1 HEAD",
            // The BUG contract names `git diff` itself as a read class.
            "git diff",
            "git diff --stat",
            "git diff --name-only",
            "git grep exec_command HEAD",
            "git branch --list",
            "git tag -l",
            "git remote -v",
            "git worktree list",
            "rg -n exec_command crates/",
            "cat Cargo.toml",
            "git status 2>&1",
        ] {
            assert!(
                plan_readonly_exec(ok, base).is_some(),
                "expected admission: {ok:?}"
            );
        }
        // Every write / unknown / undeclared shape is refused.
        for bad in [
            "git commit -m x",
            "touch x",
            "rm -f x",
            "git push",
            "git stash list",
            "git show",
            "git diff-files",
            "git diff-index HEAD",
            "git ls-files -s",
            "git ls-files --stage",
            "git status -sb",
            "git status --porcelain=v2",
            "git remote show origin",
            "git diff --output=out.txt",
            "git diff --no-index a b",
            "git -C /tmp status",
            "cd .. && git status",
            "source ./x.sh",
            ". ./x.sh",
            "bash -c 'git status'",
            "sh -c 'git status'",
            "echo $(git status)",
            "cat `git rev-parse HEAD`",
            "rg --pre ./evil foo",
            "rg --hostname-bin ./evil foo",
            "grep -f patterns.txt tracked.txt",
            "find . -exec touch {} ;",
            "find . -delete",
            "git status > out.txt",
            "git status && touch x",
            // Compound commands are judged segment by segment: one write segment refuses the list.
            "git diff && touch x",
            "git diff --stat; touch x",
            "git rev-parse HEAD || rm -f x",
            "git status | tee x",
            "git status &&",
        ] {
            assert!(
                plan_readonly_exec(bad, base).is_none(),
                "expected refusal: {bad:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// The plan must carry the joining operator, because `||` / `;` execute differently than `&&`.
    #[test]
    fn readonly_plan_carries_link_semantics() {
        let dir = repo_fixture("link");
        let plan = plan_readonly_exec("git status || git log -1", dir.as_path()).unwrap();
        assert_eq!(plan.segments.len(), 2);
        assert_eq!(plan.segments[0].link, ShellLink::Start);
        assert_eq!(plan.segments[1].link, ShellLink::Or);

        let plan = plan_readonly_exec(
            "git status ; rg -n exec_command Cargo.toml && cat Cargo.toml",
            dir.as_path(),
        )
        .unwrap();
        let links: Vec<ShellLink> = plan.segments.iter().map(|s| s.link).collect();
        assert_eq!(
            links,
            vec![ShellLink::Start, ShellLink::Seq, ShellLink::And]
        );

        let plan = plan_readonly_exec("cat Cargo.toml | rg -n package", dir.as_path()).unwrap();
        assert_eq!(plan.segments[1].link, ShellLink::Pipe);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `||` must actually run its right-hand side after a failure and must not swallow the failure.
    #[tokio::test]
    async fn readonly_exec_honours_or_and_seq_semantics() {
        let dir = repo_fixture("exec-link");
        let base = dir.as_path();
        // Left side fails (no such file) → `||` right side runs and its output is returned, while
        // the triggering failure stays visible.
        let err = exec_readonly_shell("cat missing.txt || git log --oneline -1", base, None, None)
            .await
            .expect_err("a recovered failure must stay visible");
        assert!(
            err.contains("missing.txt") || err.contains("exit code"),
            "recovered failure must be reported: {err:?}"
        );
        // Left side succeeds → `||` right side is skipped.
        let ok = exec_readonly_shell("git log --oneline -1 || cat missing.txt", base, None, None)
            .await
            .expect("left side succeeds");
        assert!(!ok.contains("missing.txt"), "{ok:?}");
        // `&&` right side is skipped after a failure (no write side effect can happen).
        let err = exec_readonly_shell("cat missing.txt && git log -1", base, None, None)
            .await
            .expect_err("`&&` chain fails on the left side");
        assert!(
            err.contains("exit code") || err.contains("missing.txt"),
            "{err:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A worktree diff is admitted only because the executed argv neutralizes every configured
    /// filter driver; the marker must never appear and the diff must still report the change.
    #[tokio::test]
    async fn readonly_worktree_diff_neutralizes_configured_filter_driver() {
        let dir = repo_fixture("filter");
        let marker = dir.join("FILTER_MARKER");
        let script = dir.join("clean.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch {}\ncat\n", marker.display()),
        )
        .unwrap();
        sh(&dir, &format!("chmod +x {}", script.display()));
        let driver = format!("drv{}", uuid::Uuid::new_v4().simple());
        sh(
            &dir,
            &format!("git config filter.{driver}.clean {}", script.display()),
        );
        sh(&dir, &format!("git config filter.{driver}.required true"));
        fs::write(
            dir.join(".gitattributes"),
            format!("*.txt filter={driver}\n"),
        )
        .unwrap();

        // The plan carries the neutralization on the very argv it executes.
        let plan = plan_readonly_exec("git diff --stat", dir.as_path()).unwrap();
        let argv = &plan.segments[0].argv;
        let diff_at = argv.iter().position(|t| t == "diff").unwrap();
        let prefix = &argv[..diff_at];
        for expected in [
            format!("filter.{driver}.clean=cat"),
            format!("filter.{driver}.smudge=cat"),
            format!("filter.{driver}.process="),
            format!("filter.{driver}.required="),
        ] {
            assert!(
                prefix.windows(2).any(|w| w[0] == "-c" && w[1] == expected),
                "plan must neutralize {expected}: {prefix:?}"
            );
        }

        let out = exec_readonly_shell("git diff --stat", dir.as_path(), None, None)
            .await
            .expect("worktree diff is an admitted read class");
        assert!(out.contains("tracked.txt"), "{out:?}");
        assert!(
            !marker.exists(),
            "admitted diff executed the configured clean filter"
        );

        // A shape outside the grammar stays refused and never reaches the filter.
        let err = exec_readonly_shell("git diff-files", dir.as_path(), None, None)
            .await
            .expect_err("diff-files stays refused");
        assert_eq!(err, READONLY_REFUSAL);
        assert!(!marker.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// End-to-end through the real operator entry: the same call name admits reads and refuses
    /// writes under ReadOnly, with the documented refusal wording.
    #[tokio::test]
    async fn readonly_operator_entry_admits_reads_and_refuses_writes() {
        let dir = repo_fixture("entry");
        let sandbox = SandboxConfig {
            mode: SandboxMode::ReadOnly,
            ..SandboxConfig::default()
        };
        let ctx = tool_ctx(dir.as_path(), &sandbox);
        let run = |cmd: &str| {
            let call = readonly_call(cmd);
            let ctx = &ctx;
            async move { super::super::run_tool_operator(ctx, &call).await }
        };
        for ok in [
            "git status --porcelain",
            "git rev-parse HEAD",
            "git diff --stat",
        ] {
            let res = run(ok).await;
            assert!(res.ok, "{ok} must be admitted: {}", res.output);
            assert!(!res.semantic.as_ref().unwrap().permission_blocked);
        }
        for bad in ["git commit -m x", "touch created.txt", "rm -f tracked.txt"] {
            let res = run(bad).await;
            assert!(!res.ok, "{bad} must be refused");
            assert_eq!(res.output, READONLY_REFUSAL);
            assert!(res.semantic.as_ref().unwrap().permission_blocked);
        }
        assert!(
            !dir.join("created.txt").exists(),
            "refused write must not run"
        );
        assert!(dir.join("tracked.txt").exists(), "refused rm must not run");
        let _ = fs::remove_dir_all(&dir);
    }
}
