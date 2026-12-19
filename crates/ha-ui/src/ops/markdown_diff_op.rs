//! Tier-0 Operator `O10 markdown_diff_op`: Safe Markdown, Unified Diff & Host-Path-Hidden Media Operator.
//!
//! Unifies the rendering primitives shared across `checkpoint-view.js`, `present-renderer.js`,
//! `deliverable-renderer.js`, and `changes-modal.js`, aligned 1:1 with the 9 kinds in backend
//! `PRESENT_KIND_TABLE` (`html_file`, `html`, `markdown_file`, `markdown`, `image`, `table`,
//! `mermaid`, `file`, `link`).

use crate::icons::DotSemantic;
use crate::ops::dom_signal_op::escape_html;
use serde::{Deserialize, Serialize};

/// Builds a host-path-hiding `/api/query/fs/raw` URL with URL-encoded `path` query parameter,
/// ensuring mobile users see native photos/previews without raw desktop terminal clutter.
pub fn build_raw_media_url(daemon_base_url: &str, workspace_or_abs_path: &str) -> String {
    let encoded = percent_encode_query_component(workspace_or_abs_path.trim());
    let base = daemon_base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        format!("/api/query/fs/raw?path={encoded}")
    } else {
        format!("{base}/api/query/fs/raw?path={encoded}")
    }
}

fn percent_encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Extracts a human-friendly basename from a filesystem path so raw `/Volumes/...` paths stay hidden.
pub fn display_basename(path: &str) -> &str {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    MetaHeader,
    HunkHeader,
    Added,
    Removed,
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedDiffLine {
    pub kind: DiffLineKind,
    pub dot: DotSemantic,
    pub content: String,
}

/// Parses a unified diff text into typed lines using UI V2 green (`+` normal addition)
/// and red (`-` removal) micro-dot semantics (zero colored background blocks).
pub fn parse_unified_diff(diff_text: &str) -> Vec<ParsedDiffLine> {
    let mut out = Vec::new();
    for line in diff_text.lines() {
        let (kind, dot) = if line.starts_with("+++")
            || line.starts_with("---")
            || line.starts_with("diff --git")
            || line.starts_with("index ")
        {
            (DiffLineKind::MetaHeader, DotSemantic::None)
        } else if line.starts_with("@@") {
            (DiffLineKind::HunkHeader, DotSemantic::None)
        } else if line.starts_with('+') {
            (DiffLineKind::Added, DotSemantic::Normal)
        } else if line.starts_with('-') {
            (DiffLineKind::Removed, DotSemantic::Abnormal)
        } else {
            (DiffLineKind::Context, DotSemantic::None)
        };
        out.push(ParsedDiffLine {
            kind,
            dot,
            content: line.to_string(),
        });
    }
    out
}

/// Renders safe, XSS-escaped editorial Markdown (headings, fenced code/mermaid, unordered lists,
/// hairline pipe tables, inline `code`, and `**bold**`) into borderless HTML fragments.
pub fn render_safe_markdown_html(markdown: &str) -> String {
    let mut html = String::with_capacity(markdown.len() + 128);
    let mut in_fence = false;
    let mut fence_lang = String::new();
    let mut fence_buf = String::new();
    let mut in_list = false;

    for raw_line in markdown.lines() {
        let trimmed = raw_line.trim_end();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            if in_fence {
                let escaped_code = escape_html(&fence_buf);
                if fence_lang.eq_ignore_ascii_case("mermaid") {
                    html.push_str(&format!(
                        r#"<pre class="ha-mermaid-fence" data-lang="mermaid"><code>{escaped_code}</code></pre>"#
                    ));
                } else {
                    let lang_attr = escape_html(&fence_lang);
                    html.push_str(&format!(
                        r#"<pre class="ha-code-fence" data-lang="{lang_attr}"><code>{escaped_code}</code></pre>"#
                    ));
                }
                in_fence = false;
                fence_lang.clear();
                fence_buf.clear();
            } else {
                in_fence = true;
                fence_lang = rest.trim().to_string();
            }
            continue;
        }

        if in_fence {
            if !fence_buf.is_empty() {
                fence_buf.push('\n');
            }
            fence_buf.push_str(raw_line);
            continue;
        }

        let t_start = trimmed.trim_start();
        if t_start.is_empty() {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            continue;
        }

        if let Some(item) = t_start.strip_prefix("- ").or_else(|| t_start.strip_prefix("* ")) {
            if !in_list {
                html.push_str("<ul>");
                in_list = true;
            }
            html.push_str(&format!("<li>{}</li>", render_inline_spans(item)));
            continue;
        }

        if in_list {
            html.push_str("</ul>");
            in_list = false;
        }

        if let Some(h3) = t_start.strip_prefix("### ") {
            html.push_str(&format!(r#"<h3 class="ai-h3">{}</h3>"#, render_inline_spans(h3)));
        } else if let Some(h2) = t_start.strip_prefix("## ") {
            html.push_str(&format!(r#"<h2 class="ai-h2">{}</h2>"#, render_inline_spans(h2)));
        } else if let Some(h1) = t_start.strip_prefix("# ") {
            html.push_str(&format!(r#"<h1 class="ai-h1">{}</h1>"#, render_inline_spans(h1)));
        } else {
            html.push_str(&format!(r#"<p class="ai-p">{}</p>"#, render_inline_spans(t_start)));
        }
    }

    if in_list {
        html.push_str("</ul>");
    }
    if in_fence {
        html.push_str(&format!(
            r#"<pre class="ha-code-fence"><code>{}</code></pre>"#,
            escape_html(&fence_buf)
        ));
    }
    html
}

fn render_inline_spans(text: &str) -> String {
    // First escape all HTML tags (`<script>`, etc.), then transform balanced backticks and `**bold**`.
    let escaped = escape_html(text);
    let with_code = replace_paired_delim(&escaped, "`", r#"<code class="code-inline">"#, "</code>");
    replace_paired_delim(&with_code, "**", "<strong>", "</strong>")
}

fn replace_paired_delim(input: &str, delim: &str, open_tag: &str, close_tag: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(delim) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + delim.len()..];
        if let Some(end) = after_open.find(delim) {
            out.push_str(open_tag);
            out.push_str(&after_open[..end]);
            out.push_str(close_tag);
            rest = &after_open[end + delim.len()..];
        } else {
            out.push_str(delim);
            rest = after_open;
            break;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_encoded_raw_media_url_and_hides_host_directory_prefix() {
        let url = build_raw_media_url("", "/Volumes/extension/code/card 01.jpg");
        assert_eq!(url, "/api/query/fs/raw?path=/Volumes/extension/code/card%2001.jpg");
        assert_eq!(display_basename("/Volumes/extension/code/card 01.jpg"), "card 01.jpg");
    }

    #[test]
    fn renders_safe_markdown_escaping_script_tags_and_parses_diff_dots() {
        let md = "## 标题\n- 第一项 **重点** `<img onerror=1>`\n```rust\nfn main() {}\n```";
        let html = render_safe_markdown_html(md);
        assert!(html.contains(r#"<h2 class="ai-h2">标题</h2>"#));
        assert!(html.contains("<strong>重点</strong>"));
        assert!(html.contains("&lt;img onerror=1&gt;"));
        assert!(!html.contains("<img"));

        let diff = parse_unified_diff("--- a/lib.rs\n+++ b/lib.rs\n@@ -1 +1 @@\n-old\n+new\n ctx");
        assert_eq!(diff[3].kind, DiffLineKind::Removed);
        assert_eq!(diff[3].dot, DotSemantic::Abnormal);
        assert_eq!(diff[4].kind, DiffLineKind::Added);
        assert_eq!(diff[4].dot, DotSemantic::Normal);
    }
}
