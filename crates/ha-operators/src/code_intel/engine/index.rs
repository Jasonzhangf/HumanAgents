use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::calls_flow::{collect_refs_for_symbol, trace_calls, trace_value_flow};
use super::symbols::{
    load_repo_files, CallEdge, FileData, Lang, RefSite, SymbolDecl, TextHit, ValueEvent,
};

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn should_skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "node_modules"
            | "dist"
            | "target"
            | "build"
            | ".next"
            | ".nuxt"
            | ".turbo"
            | ".cache"
            | "__pycache__"
            | ".venv"
            | "venv"
            | "coverage"
            | ".worktrees"
            | "worktrees"
            | "playground"
            | "backups"
            | "evidence"
            | "sessions"
            | "tasks"
            | "releases"
            | ".gradle"
            | "DerivedData"
            | "Pods"
            | "vendor"
    )
}

const MAX_SCANNED_DIRS: usize = 5_000;
const MAX_COLLECTED_FILES: usize = 15_000;
const MAX_SCAN_SECS: u64 = 15;

pub(super) fn collect_files(
    repo: &Path,
    scopes: &[String],
    file_filter: Option<&str>,
    include_text: bool,
    lang_filter: &str,
) -> Vec<(PathBuf, String, Lang)> {
    let mut out = Vec::new();
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(f) = file_filter {
        let p = if Path::new(f).is_absolute() {
            PathBuf::from(f)
        } else {
            repo.join(f)
        };
        if p.exists() {
            roots.push(p);
        }
    } else if scopes.is_empty() {
        roots.push(repo.to_path_buf());
    } else {
        for s in scopes {
            let p = if Path::new(s).is_absolute() {
                PathBuf::from(s)
            } else {
                repo.join(s)
            };
            if p.exists() {
                roots.push(p);
            }
        }
    }

    let mut stack = roots;
    let mut seen = HashSet::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut scanned_dirs: usize = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(MAX_SCAN_SECS);
    while let Some(cur) = stack.pop() {
        if out.len() >= MAX_COLLECTED_FILES
            || scanned_dirs >= MAX_SCANNED_DIRS
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&cur) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let Ok(canon_dir) = fs::canonicalize(&cur) else {
                continue;
            };
            if !visited_dirs.insert(canon_dir) {
                continue;
            }
            scanned_dirs += 1;
            let Ok(entries) = fs::read_dir(&cur) else {
                continue;
            };
            let mut children: Vec<PathBuf> =
                entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
            children.sort();
            for child in children {
                let Ok(cmeta) = fs::symlink_metadata(&child) else {
                    continue;
                };
                if cmeta.file_type().is_symlink() {
                    continue;
                }
                let name = child.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if cmeta.is_dir() {
                    if !should_skip_dir(name) {
                        stack.push(child);
                    }
                } else if cmeta.is_file() {
                    stack.push(child);
                }
            }
            continue;
        }
        let Ok(canon) = fs::canonicalize(&cur) else {
            continue;
        };
        if !seen.insert(canon) {
            continue;
        }
        let ext = cur.extension().and_then(|s| s.to_str()).unwrap_or("");
        let Some(lang) = Lang::from_ext(ext) else {
            continue;
        };
        if !include_text && !lang.is_code() {
            continue;
        }
        if !lang.matches_filter(lang_filter) {
            continue;
        }
        let rel = cur
            .strip_prefix(repo)
            .unwrap_or(&cur)
            .to_string_lossy()
            .replace('\\', "/");
        out.push((cur, rel, lang));
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}
fn search_text(files: &[FileData], query: &str, limit: usize) -> Vec<TextHit> {
    let mut hits = Vec::new();
    if query.is_empty() {
        return hits;
    }
    let q_lower = query.to_ascii_lowercase();
    for f in files {
        for (idx, raw) in f.lines.iter().enumerate() {
            if raw.to_ascii_lowercase().contains(&q_lower) {
                let trimmed = raw.trim();
                let kind = if f.lang == Lang::Markdown && trimmed.starts_with('#') {
                    "markdown-heading"
                } else if f.lang == Lang::Markdown {
                    "markdown"
                } else if !f.lang.is_code() {
                    "text"
                } else {
                    "code"
                };
                hits.push(TextHit {
                    file: f.rel_path.clone(),
                    line: idx + 1,
                    kind,
                    preview: trimmed.chars().take(180).collect(),
                });
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
    }
    hits
}

struct CliArgs {
    subcmd: String,
    repo: PathBuf,
    scopes: Vec<String>,
    language: String,
    symbol: Option<String>,
    file: Option<String>,
    entry_file: Option<String>,
    entry_symbol: Option<String>,
    anchor_file: Option<String>,
    anchor_symbol: Option<String>,
    direction: String,
    max_depth: usize,
    limit: usize,
    query: Option<String>,
    include_text: bool,
}

fn parse_args(raw: &[String]) -> Result<CliArgs, String> {
    if raw.is_empty() {
        return Err(
            "missing subcommand (symbols | calls | value-flow | query | search)".to_string(),
        );
    }
    let subcmd = raw[0].clone();
    let mut repo = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut scopes = Vec::new();
    let mut language = String::from("all");
    let mut symbol = None;
    let mut file = None;
    let mut entry_file = None;
    let mut entry_symbol = None;
    let mut anchor_file = None;
    let mut anchor_symbol = None;
    let mut direction = if subcmd == "calls" {
        String::from("callees")
    } else {
        String::from("both")
    };
    let mut max_depth = 2usize;
    let mut limit = 80usize;
    let mut query = None;
    let mut include_text = subcmd == "search";

    let mut i = 1;
    while i < raw.len() {
        let k = raw[i].as_str();
        let next = raw.get(i + 1).cloned();
        match k {
            "--repo" => {
                repo = PathBuf::from(next.ok_or("missing --repo value")?);
                i += 2;
            }
            "--scope" => {
                for part in next.ok_or("missing --scope value")?.split(',') {
                    let p = part.trim();
                    if !p.is_empty() {
                        scopes.push(p.to_string());
                    }
                }
                i += 2;
            }
            "--language" => {
                language = next.ok_or("missing --language value")?;
                i += 2;
            }
            "--symbol" => {
                symbol = Some(next.ok_or("missing --symbol value")?);
                i += 2;
            }
            "--file" => {
                file = Some(next.ok_or("missing --file value")?);
                i += 2;
            }
            "--entry-file" => {
                entry_file = Some(next.ok_or("missing --entry-file value")?);
                i += 2;
            }
            "--entry-symbol" => {
                entry_symbol = Some(next.ok_or("missing --entry-symbol value")?);
                i += 2;
            }
            "--anchor-file" => {
                anchor_file = Some(next.ok_or("missing --anchor-file value")?);
                i += 2;
            }
            "--anchor-symbol" => {
                anchor_symbol = Some(next.ok_or("missing --anchor-symbol value")?);
                i += 2;
            }
            "--direction" => {
                direction = next.ok_or("missing --direction value")?;
                i += 2;
            }
            "--max-depth" => {
                max_depth = next
                    .ok_or("missing --max-depth value")?
                    .parse()
                    .unwrap_or(2);
                i += 2;
            }
            "--limit" => {
                limit = next.ok_or("missing --limit value")?.parse().unwrap_or(80);
                i += 2;
            }
            "--query" => {
                query = Some(next.ok_or("missing --query value")?);
                i += 2;
            }
            "--include-text" => {
                include_text = true;
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    Ok(CliArgs {
        subcmd,
        repo,
        scopes,
        language,
        symbol,
        file,
        entry_file,
        entry_symbol,
        anchor_file,
        anchor_symbol,
        direction,
        max_depth,
        limit,
        query,
        include_text,
    })
}

fn decls_to_json(decls: &[SymbolDecl]) -> String {
    let items: Vec<String> = decls
        .iter()
        .map(|d| {
            format!(
                "{{\"name\":{},\"kind\":{},\"lang\":{},\"file\":{},\"line\":{},\"exported\":{}{}}}",
                json_escape(&d.name),
                json_escape(&d.kind),
                json_escape(d.lang),
                json_escape(&d.file),
                d.line,
                d.exported,
                d.container
                    .as_ref()
                    .map(|c| format!(",\"container\":{}", json_escape(c)))
                    .unwrap_or_default()
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn refs_to_json(refs: &[RefSite]) -> String {
    let items: Vec<String> = refs
        .iter()
        .map(|r| {
            format!(
                "{{\"file\":{},\"line\":{},\"role\":{},\"preview\":{}}}",
                json_escape(&r.file),
                r.line,
                json_escape(r.role),
                json_escape(&r.preview)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn calls_to_json(edges: &[CallEdge]) -> String {
    let items: Vec<String> = edges
        .iter()
        .map(|e| {
            format!(
                "{{\"fromFile\":{},\"fromSymbol\":{},\"toSymbol\":{},\"line\":{},\"status\":{}{}{}{}}}",
                json_escape(&e.from_file),
                json_escape(&e.from_symbol),
                json_escape(&e.to_symbol),
                e.line,
                json_escape(e.status),
                e.target_file
                    .as_ref()
                    .map(|tf| format!(",\"targetFile\":{}", json_escape(tf)))
                    .unwrap_or_default(),
                e.target_line
                    .map(|tl| format!(",\"targetLine\":{}", tl))
                    .unwrap_or_default(),
                e.reason
                    .map(|r| format!(",\"reason\":{}", json_escape(r)))
                    .unwrap_or_default()
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn value_events_to_json(events: &[ValueEvent]) -> String {
    let items: Vec<String> = events
        .iter()
        .map(|v| {
            format!(
                "{{\"file\":{},\"line\":{},\"role\":{},\"preview\":{}{}}}",
                json_escape(&v.file),
                v.line,
                json_escape(v.role),
                json_escape(&v.preview),
                v.enclosing
                    .as_ref()
                    .map(|e| format!(",\"enclosing\":{}", json_escape(e)))
                    .unwrap_or_default()
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn text_hits_to_json(hits: &[TextHit]) -> String {
    let items: Vec<String> = hits
        .iter()
        .map(|h| {
            format!(
                "{{\"file\":{},\"line\":{},\"kind\":{},\"preview\":{}}}",
                json_escape(&h.file),
                h.line,
                json_escape(h.kind),
                json_escape(&h.preview)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

pub fn execute_raw(raw_args: &[String]) -> Result<String, String> {
    let args = parse_args(raw_args)?;

    let files = load_repo_files(
        &args.repo,
        &args.scopes,
        args.file.as_deref(),
        args.include_text || args.subcmd == "search" || args.subcmd == "query",
        &args.language,
    );

    match args.subcmd.as_str() {
        "symbols" => {
            let sym_filters: BTreeSet<String> = args
                .symbol
                .as_deref()
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let mut decls = Vec::new();
            let mut imports = Vec::new();
            for f in &files {
                for d in &f.decls {
                    if sym_filters.is_empty() || sym_filters.contains(&d.name) {
                        decls.push(d.clone());
                    }
                }
                for (sym, src) in &f.imports {
                    if sym_filters.is_empty() || sym_filters.contains(sym) {
                        imports.push(format!(
                            "{{\"file\":{},\"symbol\":{},\"from\":{}}}",
                            json_escape(&f.rel_path),
                            json_escape(sym),
                            json_escape(src)
                        ));
                    }
                }
            }
            let truncated = decls.len() > args.limit;
            decls.truncate(args.limit);
            let refs = if sym_filters.len() == 1 {
                let target = sym_filters.iter().next().unwrap();
                collect_refs_for_symbol(&files, target, args.limit)
            } else {
                Vec::new()
            };
            Ok(format!(
                "{{\"ok\":true,\"command\":\"symbols\",\"filesScanned\":{},\"truncated\":{},\"declarations\":{},\"imports\":[{}],\"references\":{}}}",
                files.len(),
                truncated,
                decls_to_json(&decls),
                imports.into_iter().take(args.limit).collect::<Vec<_>>().join(","),
                refs_to_json(&refs)
            ))
        }
        "calls" => {
            let entry_file = args.entry_file.as_deref().unwrap_or("");
            let entry_sym = args
                .entry_symbol
                .as_deref()
                .or(args.symbol.as_deref())
                .unwrap_or("");
            if entry_sym.is_empty() {
                return Err("--entry-symbol is required for calls".to_string());
            }
            let (known, unresolved) = trace_calls(
                &files,
                entry_file,
                entry_sym,
                &args.direction,
                args.max_depth,
                args.limit,
            );
            Ok(format!(
                "{{\"ok\":true,\"command\":\"calls\",\"direction\":{},\"entryFile\":{},\"entrySymbol\":{},\"maxDepth\":{},\"known\":{},\"unresolved\":{}}}",
                json_escape(&args.direction),
                json_escape(entry_file),
                json_escape(entry_sym),
                args.max_depth,
                calls_to_json(&known),
                calls_to_json(&unresolved)
            ))
        }
        "value-flow" => {
            let anchor_file = args.anchor_file.as_deref().unwrap_or("");
            let anchor_sym = args
                .anchor_symbol
                .as_deref()
                .or(args.symbol.as_deref())
                .unwrap_or("");
            if anchor_sym.is_empty() {
                return Err("--anchor-symbol is required for value-flow".to_string());
            }
            let events =
                trace_value_flow(&files, anchor_file, anchor_sym, &args.direction, args.limit);
            let mut by_role: BTreeMap<&str, usize> = BTreeMap::new();
            for ev in &events {
                *by_role.entry(ev.role).or_insert(0) += 1;
            }
            Ok(format!(
                "{{\"ok\":true,\"command\":\"value-flow\",\"direction\":{},\"anchorSymbol\":{},\"counts\":{{\"write\":{},\"mutate\":{},\"param\":{},\"return\":{},\"read\":{}}},\"events\":{}}}",
                json_escape(&args.direction),
                json_escape(anchor_sym),
                by_role.get("write").copied().unwrap_or(0),
                by_role.get("mutate").copied().unwrap_or(0),
                by_role.get("param").copied().unwrap_or(0),
                by_role.get("return").copied().unwrap_or(0),
                by_role.get("read").copied().unwrap_or(0),
                value_events_to_json(&events)
            ))
        }
        "query" => {
            let sym = args
                .symbol
                .as_deref()
                .or(args.query.as_deref())
                .unwrap_or("");
            if sym.is_empty() {
                return Err("--symbol is required for query".to_string());
            }
            let mut decls: Vec<SymbolDecl> = Vec::new();
            for f in &files {
                for d in &f.decls {
                    if d.name == sym {
                        decls.push(d.clone());
                    }
                }
            }
            let refs = collect_refs_for_symbol(&files, sym, args.limit);
            let primary_file = args
                .file
                .as_deref()
                .or_else(|| decls.first().map(|d| d.file.as_str()))
                .unwrap_or("");
            let (callees_known, callees_unresolved) = if !primary_file.is_empty() {
                trace_calls(
                    &files,
                    primary_file,
                    sym,
                    "callees",
                    args.max_depth,
                    args.limit,
                )
            } else {
                (Vec::new(), Vec::new())
            };
            let (callers_known, _) = trace_calls(
                &files,
                primary_file,
                sym,
                "callers",
                args.max_depth,
                args.limit,
            );
            let value_events = trace_value_flow(&files, primary_file, sym, "both", args.limit);
            let text_files: Vec<FileData> = files
                .iter()
                .filter(|f| !f.lang.is_code())
                .cloned()
                .collect();
            let text_hits = search_text(&text_files, sym, args.limit);
            Ok(format!(
                "{{\"ok\":true,\"command\":\"query\",\"symbol\":{},\"filesScanned\":{},\"declarations\":{},\"references\":{},\"callees\":{},\"callers\":{},\"unresolved\":{},\"valueFlow\":{},\"textMatches\":{}}}",
                json_escape(sym),
                files.len(),
                decls_to_json(&decls),
                refs_to_json(&refs),
                calls_to_json(&callees_known),
                calls_to_json(&callers_known),
                calls_to_json(&callees_unresolved),
                value_events_to_json(&value_events),
                text_hits_to_json(&text_hits)
            ))
        }
        "search" => {
            let q = args
                .query
                .as_deref()
                .or(args.symbol.as_deref())
                .unwrap_or("");
            let hits = search_text(&files, q, args.limit);
            Ok(format!(
                "{{\"ok\":true,\"command\":\"search\",\"query\":{},\"filesScanned\":{},\"hits\":{}}}",
                json_escape(q),
                files.len(),
                text_hits_to_json(&hits)
            ))
        }
        other => Err(format!("unknown subcommand: {}", other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_files_never_loops_on_symlink_cycle_and_skips_heavy_dirs() {
        let dir = std::env::temp_dir().join(format!(
            "ha-ci-symlink-guard-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join(".worktrees").join("wt1")).unwrap();
        fs::create_dir_all(dir.join("sessions")).unwrap();
        fs::write(dir.join("src").join("ok.rs"), "pub fn ok() {}\n").unwrap();
        fs::write(dir.join(".worktrees").join("wt1").join("skip.rs"), "pub fn skip() {}\n").unwrap();
        fs::write(dir.join("sessions").join("skip2.rs"), "pub fn skip2() {}\n").unwrap();
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&dir, dir.join("src").join("loop_back"));
        }

        let files = collect_files(&dir, &[], None, false, "all");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].1, "src/ok.rs");
        let _ = fs::remove_dir_all(&dir);
    }
}
