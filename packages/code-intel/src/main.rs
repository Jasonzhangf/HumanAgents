use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lang {
    TsJs,
    Rust,
    Python,
    Cpp,
    Markdown,
    Text,
}

impl Lang {
    fn from_ext(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Lang::TsJs),
            "rs" => Some(Lang::Rust),
            "py" | "pyi" => Some(Lang::Python),
            "cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "h" | "c" => Some(Lang::Cpp),
            "md" | "mdx" => Some(Lang::Markdown),
            "txt" | "json" | "toml" | "yaml" | "yml" | "ini" | "conf" | "sh" | "bash" | "zsh"
            | "sql" | "html" | "css" | "xml" | "csv" | "env" => Some(Lang::Text),
            _ => None,
        }
    }

    fn is_code(self) -> bool {
        matches!(self, Lang::TsJs | Lang::Rust | Lang::Python | Lang::Cpp)
    }

    fn matches_filter(self, filter: &str) -> bool {
        match filter.to_ascii_lowercase().as_str() {
            "" | "all" | "auto" => true,
            "ts" | "typescript" | "js" | "javascript" | "tsjs" => self == Lang::TsJs,
            "rs" | "rust" => self == Lang::Rust,
            "py" | "python" => self == Lang::Python,
            "cpp" | "c++" | "cc" | "cxx" | "c" | "hpp" | "h" => self == Lang::Cpp,
            "md" | "markdown" => self == Lang::Markdown,
            "text" => !self.is_code(),
            _ => true,
        }
    }
}

#[derive(Clone, Debug)]
struct SymbolDecl {
    name: String,
    kind: String,
    lang: &'static str,
    file: String,
    line: usize,
    exported: bool,
    container: Option<String>,
}

#[derive(Clone, Debug)]
struct RefSite {
    file: String,
    line: usize,
    role: &'static str, // def | export | import | ref | text
    preview: String,
}

#[derive(Clone, Debug)]
struct CallEdge {
    from_file: String,
    from_symbol: String,
    to_symbol: String,
    line: usize,
    target_file: Option<String>,
    target_line: Option<usize>,
    status: &'static str, // known | unresolved
    reason: Option<&'static str>,
}

#[derive(Clone, Debug)]
struct ValueEvent {
    file: String,
    line: usize,
    role: &'static str, // write | mutate | param | return | read
    enclosing: Option<String>,
    preview: String,
}

#[derive(Clone, Debug)]
struct TextHit {
    file: String,
    line: usize,
    kind: &'static str,
    preview: String,
}

#[derive(Clone, Debug)]
struct FileData {
    rel_path: String,
    lang: Lang,
    lines: Vec<String>,
    decls: Vec<SymbolDecl>,
    imports: Vec<(String, String)>, // (symbol, source)
}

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

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn find_word_positions(line: &str, word: &str) -> Vec<usize> {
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
            let right_ok = i + wbytes.len() == bytes.len() || !is_ident_char(bytes[i + wbytes.len()]);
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

fn strip_line_comments_and_strings(line: &str, lang: Lang) -> String {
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
    )
}

fn collect_files(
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
    while let Some(cur) = stack.pop() {
        if cur.is_dir() {
            let Ok(entries) = fs::read_dir(&cur) else {
                continue;
            };
            let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
            children.sort();
            for child in children {
                let name = child.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if child.is_dir() {
                    if !should_skip_dir(name) {
                        stack.push(child);
                    }
                } else {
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

fn take_ident_after(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let mut end = 0;
    for (idx, b) in trimmed.bytes().enumerate() {
        if idx == 0 {
            if !(b.is_ascii_alphabetic() || b == b'_' || b == b'$') {
                return None;
            }
            end = 1;
        } else if is_ident_char(b) {
            end = idx + 1;
        } else {
            break;
        }
    }
    if end == 0 {
        None
    } else {
        Some(trimmed[..end].to_string())
    }
}

fn is_keyword(name: &str) -> bool {
    matches!(
        name,
        "if" | "for"
            | "while"
            | "switch"
            | "catch"
            | "return"
            | "else"
            | "new"
            | "throw"
            | "sizeof"
            | "typeof"
            | "await"
            | "yield"
            | "match"
            | "loop"
            | "try"
            | "except"
            | "with"
            | "assert"
            | "delete"
            | "void"
            | "static"
            | "const"
            | "let"
            | "var"
            | "pub"
            | "fn"
            | "def"
            | "class"
            | "struct"
            | "enum"
            | "trait"
            | "impl"
            | "namespace"
            | "template"
            | "using"
            | "typedef"
            | "import"
            | "export"
            | "from"
    )
}

fn parse_ts_js(rel_path: &str, lines: &[String]) -> (Vec<SymbolDecl>, Vec<(String, String)>) {
    let mut decls = Vec::new();
    let mut imports = Vec::new();
    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            continue;
        }
        if t.starts_with("import ") {
            if let Some(from_idx) = t.find(" from ") {
                let src = t[from_idx + 6..].trim().trim_end_matches(';').trim_matches(|c| c == '\'' || c == '"');
                let head = t[7..from_idx].trim();
                if let (Some(lb), Some(rb)) = (head.find('{'), head.find('}')) {
                    for part in head[lb + 1..rb].split(',') {
                        let p = part.trim().trim_start_matches("type ").trim();
                        let sym = p.split(" as ").last().unwrap_or(p).trim();
                        if !sym.is_empty() {
                            imports.push((sym.to_string(), src.to_string()));
                        }
                    }
                } else if let Some(sym) = take_ident_after(head) {
                    imports.push((sym, src.to_string()));
                }
            }
            continue;
        }
        let exported = t.starts_with("export ");
        let rest = if exported {
            t.strip_prefix("export default ")
                .or_else(|| t.strip_prefix("export declare "))
                .or_else(|| t.strip_prefix("export "))
                .unwrap_or(t)
                .trim()
        } else {
            t
        };
        let rest_async = rest.strip_prefix("async ").unwrap_or(rest).trim();

        for (prefix, kind) in [
            ("function* ", "function"),
            ("function ", "function"),
            ("class ", "class"),
            ("interface ", "interface"),
            ("type ", "type"),
            ("enum ", "enum"),
        ] {
            if let Some(after) = rest_async.strip_prefix(prefix) {
                if let Some(name) = take_ident_after(after) {
                    decls.push(SymbolDecl {
                        name,
                        kind: kind.to_string(),
                        lang: "ts/js",
                        file: rel_path.to_string(),
                        line: line_no,
                        exported,
                        container: None,
                    });
                }
                break;
            }
        }

        for kw in ["const ", "let ", "var "] {
            if let Some(after) = rest.strip_prefix(kw) {
                if let Some(name) = take_ident_after(after) {
                    let is_fn = rest.contains("=>") || rest.contains("function(") || rest.contains("function (");
                    decls.push(SymbolDecl {
                        name,
                        kind: if is_fn { "function" } else { "variable" }.to_string(),
                        lang: "ts/js",
                        file: rel_path.to_string(),
                        line: line_no,
                        exported,
                        container: None,
                    });
                }
                break;
            }
        }

        // Method declaration inside class/object: `foo(...) {` or `async foo(...) {`
        if !rest.starts_with("const ")
            && !rest.starts_with("let ")
            && !rest.starts_with("var ")
            && !rest.starts_with("return ")
        {
            let method_head = rest_async
                .strip_prefix("private ")
                .or_else(|| rest_async.strip_prefix("public "))
                .or_else(|| rest_async.strip_prefix("protected "))
                .or_else(|| rest_async.strip_prefix("static "))
                .unwrap_or(rest_async)
                .strip_prefix("async ")
                .unwrap_or(rest_async)
                .trim();
            if let Some(name) = take_ident_after(method_head) {
                let after_name = method_head[name.len()..].trim_start();
                if !is_keyword(&name)
                    && !method_head[..name.len()].contains('=')
                    && after_name.starts_with('(')
                    && (t.ends_with('{') || (t.contains("):") && !t.contains('?')))
                {
                    if !decls.iter().any(|d| d.line == line_no && d.name == name) {
                        decls.push(SymbolDecl {
                            name,
                            kind: "method".to_string(),
                            lang: "ts/js",
                            file: rel_path.to_string(),
                            line: line_no,
                            exported: false,
                            container: None,
                        });
                    }
                }
            }
        }
    }
    (decls, imports)
}

fn parse_rust(rel_path: &str, lines: &[String]) -> (Vec<SymbolDecl>, Vec<(String, String)>) {
    let mut decls = Vec::new();
    let mut imports = Vec::new();
    let mut cur_impl: Option<String> = None;
    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        if let Some(after_use) = t.strip_prefix("pub use ").or_else(|| t.strip_prefix("use ")) {
            let cleaned = after_use.trim_end_matches(';').trim();
            if let Some(last) = cleaned.split("::").last() {
                let sym = last.trim_matches(|c| c == '{' || c == '}').trim();
                if !sym.is_empty() && sym != "*" {
                    imports.push((sym.to_string(), cleaned.to_string()));
                }
            }
            continue;
        }
        let exported = t.starts_with("pub ") || t.starts_with("pub(");
        let mut rest = t;
        if let Some(after) = rest.strip_prefix("pub(crate) ")
            .or_else(|| rest.strip_prefix("pub(super) "))
            .or_else(|| rest.strip_prefix("pub "))
        {
            rest = after.trim();
        }
        if let Some(after) = rest.strip_prefix("async ") {
            rest = after.trim();
        }
        if let Some(after) = rest.strip_prefix("unsafe ") {
            rest = after.trim();
        }
        if let Some(after_impl) = rest.strip_prefix("impl") {
            let trimmed_impl = after_impl.trim();
            if trimmed_impl.starts_with('<') || trimmed_impl.starts_with(' ') || rest.starts_with("impl ") {
                let target = after_impl
                    .split(" for ")
                    .last()
                    .unwrap_or(after_impl)
                    .split('{')
                    .next()
                    .unwrap_or("")
                    .trim();
                cur_impl = take_ident_after(target);
            }
        }
        for (prefix, kind) in [
            ("fn ", "function"),
            ("struct ", "struct"),
            ("enum ", "enum"),
            ("trait ", "trait"),
            ("type ", "type"),
            ("const ", "const"),
            ("static ", "static"),
            ("mod ", "module"),
        ] {
            if let Some(after) = rest.strip_prefix(prefix) {
                if let Some(name) = take_ident_after(after) {
                    decls.push(SymbolDecl {
                        name,
                        kind: if kind == "function" && cur_impl.is_some() && raw.starts_with("    ") {
                            "method".to_string()
                        } else {
                            kind.to_string()
                        },
                        lang: "rust",
                        file: rel_path.to_string(),
                        line: line_no,
                        exported,
                        container: if raw.starts_with("    ") { cur_impl.clone() } else { None },
                    });
                }
                break;
            }
        }
    }
    (decls, imports)
}

fn parse_python(rel_path: &str, lines: &[String]) -> (Vec<SymbolDecl>, Vec<(String, String)>) {
    let mut decls = Vec::new();
    let mut imports = Vec::new();
    let mut cur_class: Option<(String, usize)> = None;
    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let indent = raw.len() - raw.trim_start().len();
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((_, c_indent)) = &cur_class {
            if indent <= *c_indent && !t.starts_with('@') {
                cur_class = None;
            }
        }
        if t.starts_with("import ") {
            for part in t[7..].split(',') {
                if let Some(sym) = take_ident_after(part.trim()) {
                    imports.push((sym.clone(), sym));
                }
            }
            continue;
        }
        if t.starts_with("from ") {
            if let Some(imp_idx) = t.find(" import ") {
                let src = t[5..imp_idx].trim();
                for part in t[imp_idx + 8..].split(',') {
                    let sym = part.trim().split(" as ").last().unwrap_or("").trim();
                    if let Some(id) = take_ident_after(sym) {
                        imports.push((id, src.to_string()));
                    }
                }
            }
            continue;
        }
        if let Some(after) = t.strip_prefix("class ") {
            if let Some(name) = take_ident_after(after) {
                cur_class = Some((name.clone(), indent));
                decls.push(SymbolDecl {
                    name,
                    kind: "class".to_string(),
                    lang: "python",
                    file: rel_path.to_string(),
                    line: line_no,
                    exported: true,
                    container: None,
                });
            }
        } else if let Some(after) = t.strip_prefix("async def ").or_else(|| t.strip_prefix("def ")) {
            if let Some(name) = take_ident_after(after) {
                let container = cur_class.as_ref().map(|(c, _)| c.clone());
                decls.push(SymbolDecl {
                    name,
                    kind: if container.is_some() { "method" } else { "function" }.to_string(),
                    lang: "python",
                    file: rel_path.to_string(),
                    line: line_no,
                    exported: !t.starts_with("def _"),
                    container,
                });
            }
        }
    }
    (decls, imports)
}

fn parse_cpp(rel_path: &str, lines: &[String]) -> (Vec<SymbolDecl>, Vec<(String, String)>) {
    let mut decls = Vec::new();
    let mut imports = Vec::new();
    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let t = raw.trim();
        if t.is_empty() || t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            continue;
        }
        if let Some(after_inc) = t.strip_prefix("#include ") {
            let inc = after_inc.trim().trim_matches(|c| c == '"' || c == '<' || c == '>');
            if !inc.is_empty() {
                imports.push((inc.to_string(), inc.to_string()));
            }
            continue;
        }
        if let Some(after_def) = t.strip_prefix("#define ") {
            if let Some(name) = take_ident_after(after_def) {
                decls.push(SymbolDecl {
                    name,
                    kind: "macro".to_string(),
                    lang: "cpp",
                    file: rel_path.to_string(),
                    line: line_no,
                    exported: true,
                    container: None,
                });
            }
            continue;
        }
        for (prefix, kind) in [
            ("class ", "class"),
            ("struct ", "struct"),
            ("enum class ", "enum"),
            ("enum ", "enum"),
            ("namespace ", "namespace"),
            ("using ", "type"),
        ] {
            if let Some(after) = t.strip_prefix(prefix) {
                if let Some(name) = take_ident_after(after) {
                    if !is_keyword(&name) {
                        decls.push(SymbolDecl {
                            name,
                            kind: kind.to_string(),
                            lang: "cpp",
                            file: rel_path.to_string(),
                            line: line_no,
                            exported: true,
                            container: None,
                        });
                    }
                }
                break;
            }
        }
        // C++ function/method definition or prototype: `<ret> [Class::]name(<args>) ... {`
        if let Some(paren_idx) = t.find('(') {
            let head = t[..paren_idx].trim();
            if !head.is_empty()
                && !head.starts_with("if")
                && !head.starts_with("for")
                && !head.starts_with("while")
                && !head.starts_with("switch")
                && !head.starts_with("return")
                && !head.contains('=')
                && (t.ends_with('{') || t.ends_with(';') || t.ends_with("const") || t.ends_with("override"))
            {
                let last_tok = head.split_whitespace().last().unwrap_or("");
                let (container, fn_name) = if let Some(sep) = last_tok.rfind("::") {
                    (Some(last_tok[..sep].to_string()), &last_tok[sep + 2..])
                } else {
                    (None, last_tok)
                };
                if let Some(name) = take_ident_after(fn_name.trim_start_matches('*').trim_start_matches('&')) {
                    if !is_keyword(&name) && head.split_whitespace().count() >= 2 {
                        if !decls.iter().any(|d| d.line == line_no && d.name == name) {
                            decls.push(SymbolDecl {
                                name,
                                kind: if container.is_some() { "method" } else { "function" }.to_string(),
                                lang: "cpp",
                                file: rel_path.to_string(),
                                line: line_no,
                                exported: true,
                                container,
                            });
                        }
                    }
                }
            }
        }
    }
    (decls, imports)
}

fn parse_markdown_headings(rel_path: &str, lines: &[String]) -> Vec<SymbolDecl> {
    let mut decls = Vec::new();
    for (idx, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if t.starts_with('#') {
            let heading = t.trim_start_matches('#').trim();
            if !heading.is_empty() {
                decls.push(SymbolDecl {
                    name: heading.to_string(),
                    kind: "heading".to_string(),
                    lang: "markdown",
                    file: rel_path.to_string(),
                    line: idx + 1,
                    exported: true,
                    container: None,
                });
            }
        }
    }
    decls
}

fn load_repo_files(
    repo: &Path,
    scopes: &[String],
    file_filter: Option<&str>,
    include_text: bool,
    lang_filter: &str,
) -> Vec<FileData> {
    let paths = collect_files(repo, scopes, file_filter, include_text, lang_filter);
    let mut out = Vec::with_capacity(paths.len());
    for (abs, rel, lang) in paths {
        let Ok(raw) = fs::read_to_string(&abs) else {
            continue;
        };
        let lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
        let (decls, imports) = match lang {
            Lang::TsJs => parse_ts_js(&rel, &lines),
            Lang::Rust => parse_rust(&rel, &lines),
            Lang::Python => parse_python(&rel, &lines),
            Lang::Cpp => parse_cpp(&rel, &lines),
            Lang::Markdown => (parse_markdown_headings(&rel, &lines), Vec::new()),
            Lang::Text => (Vec::new(), Vec::new()),
        };
        out.push(FileData {
            rel_path: rel,
            lang,
            lines,
            decls,
            imports,
        });
    }
    out
}

fn collect_refs_for_symbol(files: &[FileData], symbol: &str, limit: usize) -> Vec<RefSite> {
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
                    if exported { "export" } else { "def" }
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
    let base_indent = file.lines.get(start_idx).map(|l| l.len() - l.trim_start().len()).unwrap_or(0);

    for idx in start_idx..file.lines.len() {
        let raw = &file.lines[idx];
        let line_no = idx + 1;
        if idx > start_idx
            && file
                .decls
                .iter()
                .any(|d| d.line == line_no && d.container.is_none() && matches!(d.kind.as_str(), "function" | "class" | "struct" | "enum" | "trait"))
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
                            "console" | "log" | "error" | "warn" | "stringify" | "parse" | "push" | "map"
                                | "filter" | "find" | "some" | "every" | "join" | "split" | "trim" | "slice"
                                | "includes" | "startsWith" | "endsWith" | "replace" | "len" | "print"
                                | "format" | "Some" | "None" | "Ok" | "Err" | "vec"
                        ) {
                            let is_dyn = start > 0 && (bytes[start - 1] == b'.' || bytes[start - 1] == b']');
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

fn trace_calls(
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
    if after.starts_with("++") || after.starts_with("--") || before.ends_with("++") || before.ends_with("--") || before.ends_with("&mut") {
        return "mutate";
    }
    if after.starts_with('.') {
        let method_part = &after[1..];
        for m in ["push(", "pop(", "set(", "delete(", "clear(", "insert(", "remove(", "splice(", "assign(", "append(", "extend(", "update("] {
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

fn trace_value_flow(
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
            if let Some(d) = f.decls.iter().find(|d| d.line == line_no && matches!(d.kind.as_str(), "function" | "method")) {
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

fn parse_args() -> Result<CliArgs, String> {
    let raw: Vec<String> = env::args().skip(1).collect();
    if raw.is_empty() {
        return Err("missing subcommand (symbols | calls | value-flow | query | search)".to_string());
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
                max_depth = next.ok_or("missing --max-depth value")?.parse().unwrap_or(2);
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

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(2);
        }
    };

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
                .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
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
            println!(
                "{{\"ok\":true,\"command\":\"symbols\",\"filesScanned\":{},\"truncated\":{},\"declarations\":{},\"imports\":[{}],\"references\":{}}}",
                files.len(),
                truncated,
                decls_to_json(&decls),
                imports.into_iter().take(args.limit).collect::<Vec<_>>().join(","),
                refs_to_json(&refs)
            );
        }
        "calls" => {
            let entry_file = args.entry_file.as_deref().unwrap_or("");
            let entry_sym = args.entry_symbol.as_deref().or(args.symbol.as_deref()).unwrap_or("");
            if entry_sym.is_empty() {
                eprintln!("--entry-symbol is required for calls");
                std::process::exit(2);
            }
            let (known, unresolved) = trace_calls(
                &files,
                entry_file,
                entry_sym,
                &args.direction,
                args.max_depth,
                args.limit,
            );
            println!(
                "{{\"ok\":true,\"command\":\"calls\",\"direction\":{},\"entryFile\":{},\"entrySymbol\":{},\"maxDepth\":{},\"known\":{},\"unresolved\":{}}}",
                json_escape(&args.direction),
                json_escape(entry_file),
                json_escape(entry_sym),
                args.max_depth,
                calls_to_json(&known),
                calls_to_json(&unresolved)
            );
        }
        "value-flow" => {
            let anchor_file = args.anchor_file.as_deref().unwrap_or("");
            let anchor_sym = args.anchor_symbol.as_deref().or(args.symbol.as_deref()).unwrap_or("");
            if anchor_sym.is_empty() {
                eprintln!("--anchor-symbol is required for value-flow");
                std::process::exit(2);
            }
            let events = trace_value_flow(&files, anchor_file, anchor_sym, &args.direction, args.limit);
            let mut by_role: BTreeMap<&str, usize> = BTreeMap::new();
            for ev in &events {
                *by_role.entry(ev.role).or_insert(0) += 1;
            }
            println!(
                "{{\"ok\":true,\"command\":\"value-flow\",\"direction\":{},\"anchorSymbol\":{},\"counts\":{{\"write\":{},\"mutate\":{},\"param\":{},\"return\":{},\"read\":{}}},\"events\":{}}}",
                json_escape(&args.direction),
                json_escape(anchor_sym),
                by_role.get("write").copied().unwrap_or(0),
                by_role.get("mutate").copied().unwrap_or(0),
                by_role.get("param").copied().unwrap_or(0),
                by_role.get("return").copied().unwrap_or(0),
                by_role.get("read").copied().unwrap_or(0),
                value_events_to_json(&events)
            );
        }
        "query" => {
            let sym = args.symbol.as_deref().or(args.query.as_deref()).unwrap_or("");
            if sym.is_empty() {
                eprintln!("--symbol is required for query");
                std::process::exit(2);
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
                trace_calls(&files, primary_file, sym, "callees", args.max_depth, args.limit)
            } else {
                (Vec::new(), Vec::new())
            };
            let (callers_known, _) = trace_calls(&files, primary_file, sym, "callers", args.max_depth, args.limit);
            let value_events = trace_value_flow(&files, primary_file, sym, "both", args.limit);
            let text_files: Vec<FileData> = files
                .iter()
                .filter(|f| !f.lang.is_code())
                .cloned()
                .collect();
            let text_hits = search_text(&text_files, sym, args.limit);
            println!(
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
            );
        }
        "search" => {
            let q = args.query.as_deref().or(args.symbol.as_deref()).unwrap_or("");
            let hits = search_text(&files, q, args.limit);
            println!(
                "{{\"ok\":true,\"command\":\"search\",\"query\":{},\"filesScanned\":{},\"hits\":{}}}",
                json_escape(q),
                files.len(),
                text_hits_to_json(&hits)
            );
        }
        other => {
            eprintln!("unknown subcommand: {}", other);
            std::process::exit(2);
        }
    }
}
