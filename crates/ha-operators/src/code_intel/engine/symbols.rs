use std::fs;
use std::path::Path;

use super::index::collect_files;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lang {
    TsJs,
    Rust,
    Python,
    Cpp,
    Markdown,
    Text,
}

struct CodeIntelLangSpecRow {
    lang: Lang,
    is_code: bool,
    extensions: &'static [&'static str],
}

// @table:protocols object=CodeIntelLangSpec module=code_intel dir=spec
const CODE_INTEL_LANG_SPEC_TABLE: &[CodeIntelLangSpecRow] = &[
    CodeIntelLangSpecRow {
        lang: Lang::TsJs,
        is_code: true,
        extensions: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
    },
    CodeIntelLangSpecRow {
        lang: Lang::Rust,
        is_code: true,
        extensions: &["rs"],
    },
    CodeIntelLangSpecRow {
        lang: Lang::Python,
        is_code: true,
        extensions: &["py", "pyi"],
    },
    CodeIntelLangSpecRow {
        lang: Lang::Cpp,
        is_code: true,
        extensions: &["cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "h", "c"],
    },
    CodeIntelLangSpecRow {
        lang: Lang::Markdown,
        is_code: false,
        extensions: &["md", "mdx"],
    },
    CodeIntelLangSpecRow {
        lang: Lang::Text,
        is_code: false,
        extensions: &[
            "txt", "json", "toml", "yaml", "yml", "ini", "conf", "sh", "bash", "zsh", "sql",
            "html", "css", "xml", "csv", "env",
        ],
    },
];

struct CodeIntelLangFilterRule {
    alias: &'static str,
    target_lang: Option<Lang>,
    accepts_all: bool,
    accepts_non_code: bool,
}

// @table:protocols object=CodeIntelLangFilterRule module=code_intel dir=spec
const CODE_INTEL_LANG_FILTER_TABLE: &[CodeIntelLangFilterRule] = &[
    CodeIntelLangFilterRule { alias: "", target_lang: None, accepts_all: true, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "all", target_lang: None, accepts_all: true, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "auto", target_lang: None, accepts_all: true, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "ts", target_lang: Some(Lang::TsJs), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "typescript", target_lang: Some(Lang::TsJs), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "js", target_lang: Some(Lang::TsJs), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "javascript", target_lang: Some(Lang::TsJs), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "tsjs", target_lang: Some(Lang::TsJs), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "rs", target_lang: Some(Lang::Rust), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "rust", target_lang: Some(Lang::Rust), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "py", target_lang: Some(Lang::Python), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "python", target_lang: Some(Lang::Python), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "cpp", target_lang: Some(Lang::Cpp), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "c++", target_lang: Some(Lang::Cpp), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "cc", target_lang: Some(Lang::Cpp), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "cxx", target_lang: Some(Lang::Cpp), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "c", target_lang: Some(Lang::Cpp), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "hpp", target_lang: Some(Lang::Cpp), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "h", target_lang: Some(Lang::Cpp), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "md", target_lang: Some(Lang::Markdown), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "markdown", target_lang: Some(Lang::Markdown), accepts_all: false, accepts_non_code: false },
    CodeIntelLangFilterRule { alias: "text", target_lang: None, accepts_all: false, accepts_non_code: true },
];

fn code_intel_lang_spec(lang: Lang) -> &'static CodeIntelLangSpecRow {
    appsdk_table_engine::find_rule(CODE_INTEL_LANG_SPEC_TABLE, |row| row.lang == lang)
        .expect("CODE_INTEL_LANG_SPEC_TABLE languages must be unique")
        .expect("CODE_INTEL_LANG_SPEC_TABLE covers every code-intel language")
}

impl Lang {
    pub(super) fn from_ext(ext: &str) -> Option<Self> {
        let normalized = ext.to_ascii_lowercase();
        appsdk_table_engine::find_rule(CODE_INTEL_LANG_SPEC_TABLE, |row| {
            row.extensions.iter().any(|alias| *alias == normalized)
        })
        .expect("CODE_INTEL_LANG_SPEC_TABLE extensions must be unique across languages")
        .map(|row| row.lang)
    }

    pub(super) fn is_code(self) -> bool {
        code_intel_lang_spec(self).is_code
    }

    pub(super) fn matches_filter(self, filter: &str) -> bool {
        let normalized = filter.to_ascii_lowercase();
        appsdk_table_engine::find_rule(CODE_INTEL_LANG_FILTER_TABLE, |rule| {
            rule.alias == normalized
        })
        .expect("CODE_INTEL_LANG_FILTER_TABLE aliases must be unique")
        .map(|rule| {
            rule.accepts_all
                || (rule.accepts_non_code && !self.is_code())
                || rule.target_lang == Some(self)
        })
        .unwrap_or(true)
    }
}

#[derive(Clone, Debug)]
pub(super) struct SymbolDecl {
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) lang: &'static str,
    pub(super) file: String,
    pub(super) line: usize,
    pub(super) exported: bool,
    pub(super) container: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct RefSite {
    pub(super) file: String,
    pub(super) line: usize,
    pub(super) role: &'static str, // def | export | import | ref | text
    pub(super) preview: String,
}

#[derive(Clone, Debug)]
pub(super) struct CallEdge {
    pub(super) from_file: String,
    pub(super) from_symbol: String,
    pub(super) to_symbol: String,
    pub(super) line: usize,
    pub(super) target_file: Option<String>,
    pub(super) target_line: Option<usize>,
    pub(super) status: &'static str, // known | unresolved
    pub(super) reason: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub(super) struct ValueEvent {
    pub(super) file: String,
    pub(super) line: usize,
    pub(super) role: &'static str, // write | mutate | param | return | read
    pub(super) enclosing: Option<String>,
    pub(super) preview: String,
}

#[derive(Clone, Debug)]
pub(super) struct TextHit {
    pub(super) file: String,
    pub(super) line: usize,
    pub(super) kind: &'static str,
    pub(super) preview: String,
}

#[derive(Clone, Debug)]
pub(super) struct FileData {
    pub(super) rel_path: String,
    pub(super) lang: Lang,
    pub(super) lines: Vec<String>,
    pub(super) decls: Vec<SymbolDecl>,
    pub(super) imports: Vec<(String, String)>, // (symbol, source)
}
pub(super) fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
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

pub(super) fn is_keyword(name: &str) -> bool {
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
                let src = t[from_idx + 6..]
                    .trim()
                    .trim_end_matches(';')
                    .trim_matches(|c| c == '\'' || c == '"');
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
                    let is_fn = rest.contains("=>")
                        || rest.contains("function(")
                        || rest.contains("function (");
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
                    && !decls.iter().any(|d| d.line == line_no && d.name == name) {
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
        if let Some(after_use) = t
            .strip_prefix("pub use ")
            .or_else(|| t.strip_prefix("use "))
        {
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
        if let Some(after) = rest
            .strip_prefix("pub(crate) ")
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
            if trimmed_impl.starts_with('<')
                || trimmed_impl.starts_with(' ')
                || rest.starts_with("impl ")
            {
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
                        kind: if kind == "function" && cur_impl.is_some() && raw.starts_with("    ")
                        {
                            "method".to_string()
                        } else {
                            kind.to_string()
                        },
                        lang: "rust",
                        file: rel_path.to_string(),
                        line: line_no,
                        exported,
                        container: if raw.starts_with("    ") {
                            cur_impl.clone()
                        } else {
                            None
                        },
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
        if let Some(rest) = t.strip_prefix("import ") {
            for part in rest.split(',') {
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
        } else if let Some(after) = t
            .strip_prefix("async def ")
            .or_else(|| t.strip_prefix("def "))
        {
            if let Some(name) = take_ident_after(after) {
                let container = cur_class.as_ref().map(|(c, _)| c.clone());
                decls.push(SymbolDecl {
                    name,
                    kind: if container.is_some() {
                        "method"
                    } else {
                        "function"
                    }
                    .to_string(),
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
            let inc = after_inc
                .trim()
                .trim_matches(|c| c == '"' || c == '<' || c == '>');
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
                && (t.ends_with('{')
                    || t.ends_with(';')
                    || t.ends_with("const")
                    || t.ends_with("override"))
            {
                let last_tok = head.split_whitespace().last().unwrap_or("");
                let (container, fn_name) = if let Some(sep) = last_tok.rfind("::") {
                    (Some(last_tok[..sep].to_string()), &last_tok[sep + 2..])
                } else {
                    (None, last_tok)
                };
                if let Some(name) =
                    take_ident_after(fn_name.trim_start_matches('*').trim_start_matches('&'))
                {
                    if !is_keyword(&name) && head.split_whitespace().count() >= 2
                        && !decls.iter().any(|d| d.line == line_no && d.name == name) {
                            decls.push(SymbolDecl {
                                name,
                                kind: if container.is_some() {
                                    "method"
                                } else {
                                    "function"
                                }
                                .to_string(),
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

pub(super) fn load_repo_files(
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
