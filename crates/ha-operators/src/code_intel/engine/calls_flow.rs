use std::collections::{HashMap, HashSet, VecDeque};

use super::symbols::{is_ident_char, is_keyword, CallEdge, FileData, Lang, RefSite, ValueEvent};

pub(super) fn find_word_positions(line: &str, word: &str) -> Vec<usize> {
    if word.is_empty() || !line.contains(word) {
        return Vec::new();
    }
    let bytes = line.as_bytes();
    let wbytes = word.as_bytes();
    let mut hits = Vec::new();
    let mut i = 0;
    while i + wbytes.len() <= bytes.len() {
        if &bytes[i..i + wbytes.len()] == wbytes {
            let left_ok = i == 0 || !is_ident_char(bytes[i - 1]);
            let right_ok =
                i + wbytes.len() == bytes.len() || !is_ident_char(bytes[i + wbytes.len()]);
            if left_ok && right_ok {
                hits.push(i);
            }
            i += wbytes.len();
        } else {
            i += 1;
        }
    }
    hits
}

pub(super) fn strip_line_comments_and_strings(line: &str, lang: Lang) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut in_bt = false;
    while i < bytes.len() {
        let b = bytes[i];
        if !in_sq && !in_dq && !in_bt {
            if lang == Lang::Python && b == b'#' {
                break;
            }
            if matches!(lang, Lang::TsJs | Lang::Rust | Lang::Cpp)
                && b == b'/'
                && i + 1 < bytes.len()
                && bytes[i + 1] == b'/'
            {
                break;
            }
            if b == b'\'' && lang != Lang::Rust {
                in_sq = true;
                out.push(' ');
                i += 1;
                continue;
            }
            if b == b'"' {
                in_dq = true;
                out.push(' ');
                i += 1;
                continue;
            }
            if b == b'`' && lang == Lang::TsJs {
                in_bt = true;
                out.push(' ');
                i += 1;
                continue;
            }
            out.push(b as char);
            i += 1;
        } else {
            if b == b'\\' && i + 1 < bytes.len() {
                out.push_str("  ");
                i += 2;
                continue;
            }
            if in_sq && b == b'\'' {
                in_sq = false;
            } else if in_dq && b == b'"' {
                in_dq = false;
            } else if in_bt && b == b'`' {
                in_bt = false;
            }
            out.push(' ');
            i += 1;
        }
    }
    out
}
pub(super) fn collect_refs_for_symbol(
    files: &[FileData],
    symbol: &str,
    limit: usize,
) -> Vec<RefSite> {
    let mut refs = Vec::new();
    for f in files {
        let decl_lines: HashMap<usize, bool> = f
            .decls
            .iter()
            .filter(|d| d.name == symbol)
            .map(|d| (d.line, d.exported))
            .collect();
        for (idx, raw) in f.lines.iter().enumerate() {
            let line_no = idx + 1;
            let trimmed = raw.trim();
            if f.lang.is_code() {
                let code_only = strip_line_comments_and_strings(raw, f.lang);
                if find_word_positions(&code_only, symbol).is_empty() {
                    continue;
                }
                let role = if let Some(&exported) = decl_lines.get(&line_no) {
                    if exported {
                        "export"
                    } else {
                        "def"
                    }
                } else if trimmed.starts_with("import ")
                    || trimmed.starts_with("from ")
                    || trimmed.starts_with("use ")
                {
                    "import"
                } else {
                    "ref"
                };
                refs.push(RefSite {
                    file: f.rel_path.clone(),
                    line: line_no,
                    role,
                    preview: trimmed.chars().take(160).collect(),
                });
            } else if !find_word_positions(raw, symbol).is_empty() {
                refs.push(RefSite {
                    file: f.rel_path.clone(),
                    line: line_no,
                    role: "text",
                    preview: trimmed.chars().take(160).collect(),
                });
            }
            if refs.len() >= limit {
                return refs;
            }
        }
    }
    refs
}

fn extract_calls_in_function(
    file: &FileData,
    fn_name: &str,
    all_decls: &HashMap<String, Vec<(String, usize)>>,
) -> Vec<CallEdge> {
    let mut edges = Vec::new();
    let Some(start_decl) = file.decls.iter().find(|d| d.name == fn_name) else {
        return edges;
    };
    let start_idx = start_decl.line.saturating_sub(1);
    let mut brace_depth: i32 = 0;
    let mut saw_open = false;
    let base_indent = file
        .lines
        .get(start_idx)
        .map(|l| l.len() - l.trim_start().len())
        .unwrap_or(0);

    for idx in start_idx..file.lines.len() {
        let raw = &file.lines[idx];
        let line_no = idx + 1;
        if idx > start_idx
            && file.decls.iter().any(|d| {
                d.line == line_no
                    && d.container.is_none()
                    && matches!(
                        d.kind.as_str(),
                        "function" | "class" | "struct" | "enum" | "trait"
                    )
            })
        {
            break;
        }
        let code_only = strip_line_comments_and_strings(raw, file.lang);

        if file.lang == Lang::Python {
            if idx > start_idx {
                let t = raw.trim();
                if !t.is_empty() && !t.starts_with('#') {
                    let ind = raw.len() - raw.trim_start().len();
                    if ind <= base_indent {
                        break;
                    }
                }
            }
        } else {
            for ch in code_only.chars() {
                if ch == '{' {
                    brace_depth += 1;
                    saw_open = true;
                } else if ch == '}' {
                    brace_depth -= 1;
                }
            }
        }

        // Scan `callee(` patterns on this line
        let bytes = code_only.as_bytes();
        for (pos, &b) in bytes.iter().enumerate() {
            if b == b'(' && pos > 0 {
                let mut start = pos;
                while start > 0 && is_ident_char(bytes[start - 1]) {
                    start -= 1;
                }
                if start < pos {
                    let callee = &code_only[start..pos];
                    if !is_keyword(callee) && callee != fn_name && idx > start_idx {
                        if let Some(targets) = all_decls.get(callee) {
                            let same_file = targets.iter().find(|(tf, _)| tf == &file.rel_path);
                            let (tf, tl) = same_file.unwrap_or(&targets[0]);
                            edges.push(CallEdge {
                                from_file: file.rel_path.clone(),
                                from_symbol: fn_name.to_string(),
                                to_symbol: callee.to_string(),
                                line: line_no,
                                target_file: Some(tf.clone()),
                                target_line: Some(*tl),
                                status: "known",
                                reason: None,
                            });
                        } else if !matches!(
                            callee,
                            "console"
                                | "log"
                                | "error"
                                | "warn"
                                | "stringify"
                                | "parse"
                                | "push"
                                | "map"
                                | "filter"
                                | "find"
                                | "some"
                                | "every"
                                | "join"
                                | "split"
                                | "trim"
                                | "slice"
                                | "includes"
                                | "startsWith"
                                | "endsWith"
                                | "replace"
                                | "len"
                                | "print"
                                | "format"
                                | "Some"
                                | "None"
                                | "Ok"
                                | "Err"
                                | "vec"
                        ) {
                            let is_dyn =
                                start > 0 && (bytes[start - 1] == b'.' || bytes[start - 1] == b']');
                            edges.push(CallEdge {
                                from_file: file.rel_path.clone(),
                                from_symbol: fn_name.to_string(),
                                to_symbol: callee.to_string(),
                                line: line_no,
                                target_file: None,
                                target_line: None,
                                status: "unresolved",
                                reason: Some(if is_dyn {
                                    "dynamic_member_or_external_call"
                                } else {
                                    "external_or_unindexed_symbol"
                                }),
                            });
                        }
                    }
                }
            }
        }

        if file.lang != Lang::Python && saw_open && brace_depth <= 0 && idx > start_idx {
            break;
        }
    }
    edges
}

pub(super) fn trace_calls(
    files: &[FileData],
    entry_file: &str,
    entry_symbol: &str,
    direction: &str,
    max_depth: usize,
    limit: usize,
) -> (Vec<CallEdge>, Vec<CallEdge>) {
    let mut all_decls: HashMap<String, Vec<(String, usize)>> = HashMap::new();
    let mut file_map: HashMap<String, &FileData> = HashMap::new();
    for f in files {
        file_map.insert(f.rel_path.clone(), f);
        for d in &f.decls {
            if matches!(d.kind.as_str(), "function" | "method") {
                all_decls
                    .entry(d.name.clone())
                    .or_default()
                    .push((f.rel_path.clone(), d.line));
            }
        }
    }

    let mut known = Vec::new();
    let mut unresolved = Vec::new();
    let mut visited: HashSet<(String, String)> = HashSet::new();

    if direction == "callers" {
        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        let mut seen_syms = HashSet::new();
        queue.push_back((entry_symbol.to_string(), 0));
        seen_syms.insert(entry_symbol.to_string());
        while let Some((target_sym, depth)) = queue.pop_front() {
            if depth >= max_depth || known.len() >= limit {
                break;
            }
            for f in files {
                for d in &f.decls {
                    if !matches!(d.kind.as_str(), "function" | "method") {
                        continue;
                    }
                    let edges = extract_calls_in_function(f, &d.name, &all_decls);
                    for e in edges {
                        if e.to_symbol == target_sym {
                            if seen_syms.insert(d.name.clone()) {
                                queue.push_back((d.name.clone(), depth + 1));
                            }
                            known.push(e);
                            if known.len() >= limit {
                                return (known, unresolved);
                            }
                        }
                    }
                }
            }
        }
        return (known, unresolved);
    }

    // Default: callees
    let mut queue: VecDeque<(String, String, usize)> = VecDeque::new();
    let resolved_entry = file_map
        .keys()
        .find(|p| p.ends_with(entry_file) || p.as_str() == entry_file)
        .cloned()
        .unwrap_or_else(|| entry_file.to_string());
    queue.push_back((resolved_entry.clone(), entry_symbol.to_string(), 0));
    visited.insert((resolved_entry, entry_symbol.to_string()));

    while let Some((cur_file, cur_sym, depth)) = queue.pop_front() {
        if depth >= max_depth || known.len() + unresolved.len() >= limit {
            break;
        }
        let Some(fdata) = file_map.get(&cur_file) else {
            continue;
        };
        for e in extract_calls_in_function(fdata, &cur_sym, &all_decls) {
            if e.status == "known" {
                if let Some(tf) = &e.target_file {
                    let key = (tf.clone(), e.to_symbol.clone());
                    if visited.insert(key) {
                        queue.push_back((tf.clone(), e.to_symbol.clone(), depth + 1));
                    }
                }
                known.push(e);
            } else {
                unresolved.push(e);
            }
            if known.len() + unresolved.len() >= limit {
                break;
            }
        }
    }
    (known, unresolved)
}

fn classify_value_role(code_only: &str, symbol: &str, pos: usize) -> &'static str {
    let trimmed = code_only.trim();
    let after = code_only[pos + symbol.len()..].trim_start();
    let before = code_only[..pos].trim_end();

    if after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>") {
        return "write";
    }
    for op in ["+=", "-=", "*=", "/=", "|=", "&=", ":="] {
        if after.starts_with(op) {
            return "write";
        }
    }
    if after.starts_with("++")
        || after.starts_with("--")
        || before.ends_with("++")
        || before.ends_with("--")
        || before.ends_with("&mut")
    {
        return "mutate";
    }
    if after.starts_with('.') {
        let method_part = &after[1..];
        for m in [
            "push(", "pop(", "set(", "delete(", "clear(", "insert(", "remove(", "splice(",
            "assign(", "append(", "extend(", "update(",
        ] {
            if method_part.starts_with(m) {
                return "mutate";
            }
        }
    }
    if trimmed.starts_with("return ") {
        return "return";
    }
    if (trimmed.contains("function ") || trimmed.contains("fn ") || trimmed.contains("def "))
        && trimmed.find('(').map(|p| p < pos).unwrap_or(false)
        && trimmed.find(')').map(|p| p > pos).unwrap_or(false)
    {
        return "param";
    }
    "read"
}

pub(super) fn trace_value_flow(
    files: &[FileData],
    anchor_file: &str,
    anchor_symbol: &str,
    direction: &str,
    limit: usize,
) -> Vec<ValueEvent> {
    let mut events = Vec::new();
    let mut ordered_files: Vec<&FileData> = files.iter().collect();
    ordered_files.sort_by_key(|f| {
        if f.rel_path == anchor_file || f.rel_path.ends_with(anchor_file) {
            0
        } else {
            1
        }
    });

    for f in ordered_files {
        if !f.lang.is_code() {
            continue;
        }
        let mut enclosing: Option<String> = None;
        for (idx, raw) in f.lines.iter().enumerate() {
            let line_no = idx + 1;
            if let Some(d) = f
                .decls
                .iter()
                .find(|d| d.line == line_no && matches!(d.kind.as_str(), "function" | "method"))
            {
                enclosing = Some(d.name.clone());
            }
            let code_only = strip_line_comments_and_strings(raw, f.lang);
            for pos in find_word_positions(&code_only, anchor_symbol) {
                let role = classify_value_role(&code_only, anchor_symbol, pos);
                let keep = match direction {
                    "origin" => matches!(role, "write" | "mutate" | "param"),
                    "impact" => matches!(role, "read" | "return" | "mutate"),
                    _ => true,
                };
                if keep {
                    events.push(ValueEvent {
                        file: f.rel_path.clone(),
                        line: line_no,
                        role,
                        enclosing: enclosing.clone(),
                        preview: raw.trim().chars().take(160).collect(),
                    });
                    if events.len() >= limit {
                        return events;
                    }
                }
            }
        }
    }
    events
}
