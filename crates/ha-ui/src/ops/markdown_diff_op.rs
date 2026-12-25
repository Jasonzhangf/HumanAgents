//! Tier-0 Operator `O10 markdown_diff_op`: Safe Markdown, GFM Tables, Deliverable Cards,
//! Monochrome Mermaid SVG, Unified Diff & Host-Path-Hidden Media Operator.
//!
//! Unifies the rendering primitives shared across V1 `checkpoint-view.js`, `present-renderer.js`,
//! `deliverable-renderer.js`, and `changes-modal.js`, aligned 1:1 with backend
//! `PRESENT_KIND_TABLE` (`html_file`, `html`, `markdown_file`, `markdown`, `image`, `table`,
//! `mermaid`, `file`, `link`).

use crate::icons::DotSemantic;
use crate::ops::dom_signal_op::escape_html;
use pipeline_runtime::operators::mux;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;

fn fnv1a_64_md(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

thread_local! {
    static MD_CACHE: RefCell<HashMap<u64, (String, String)>> = RefCell::new(HashMap::new());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalAssetKind {
    Image,
    MarkdownDoc,
    HtmlDoc,
    ReadableDoc,
    Other,
}

// @table:decisions object=UiV2AssetExt kind=asset_extension_classify module=markdown_diff_op
pub const ASSET_EXT_RULE_TABLE: &[(&'static str, LocalAssetKind)] = &[
    ("png", LocalAssetKind::Image),
    ("jpg", LocalAssetKind::Image),
    ("jpeg", LocalAssetKind::Image),
    ("gif", LocalAssetKind::Image),
    ("webp", LocalAssetKind::Image),
    ("svg", LocalAssetKind::Image),
    ("avif", LocalAssetKind::Image),
    ("bmp", LocalAssetKind::Image),
    ("ico", LocalAssetKind::Image),
    ("md", LocalAssetKind::MarkdownDoc),
    ("markdown", LocalAssetKind::MarkdownDoc),
    ("mdx", LocalAssetKind::MarkdownDoc),
    ("html", LocalAssetKind::HtmlDoc),
    ("htm", LocalAssetKind::HtmlDoc),
    ("pdf", LocalAssetKind::ReadableDoc),
    ("txt", LocalAssetKind::ReadableDoc),
    ("toml", LocalAssetKind::ReadableDoc),
    ("json", LocalAssetKind::ReadableDoc),
    ("yaml", LocalAssetKind::ReadableDoc),
    ("yml", LocalAssetKind::ReadableDoc),
    ("csv", LocalAssetKind::ReadableDoc),
    ("log", LocalAssetKind::ReadableDoc),
    ("rs", LocalAssetKind::ReadableDoc),
    ("js", LocalAssetKind::ReadableDoc),
    ("mjs", LocalAssetKind::ReadableDoc),
    ("ts", LocalAssetKind::ReadableDoc),
    ("tsx", LocalAssetKind::ReadableDoc),
    ("py", LocalAssetKind::ReadableDoc),
    ("sh", LocalAssetKind::ReadableDoc),
    ("sql", LocalAssetKind::ReadableDoc),
    ("css", LocalAssetKind::ReadableDoc),
];

pub fn classify_path_asset_kind(raw_path: &str) -> LocalAssetKind {
    let clean = raw_path
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches(['/', '\\']);
    let base = display_basename(clean);
    let Some((_, ext_raw)) = base.rsplit_once('.') else {
        return LocalAssetKind::Other;
    };
    let ext = ext_raw.to_ascii_lowercase();
    appsdk_table_engine::find_rule(ASSET_EXT_RULE_TABLE, |r| r.0 == ext)
        .ok()
        .flatten()
        .map(|r| r.1)
        .unwrap_or(LocalAssetKind::Other)
}

pub fn is_external_or_direct_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
        || lower.starts_with("mailto:")
}

pub fn is_direct_media_src(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("data:image/")
        || lower.starts_with("blob:")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("/api/query/fs/raw")
}

/// Builds a host-path-hiding `/api/query/fs/raw` URL with URL-encoded `path` query parameter.
pub fn build_raw_media_url(daemon_base_url: &str, workspace_or_abs_path: &str) -> String {
    let trimmed = workspace_or_abs_path.trim();
    if is_direct_media_src(trimmed) {
        return trimmed.to_string();
    }
    let encoded = percent_encode_query_component(trimmed);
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

pub fn looks_like_local_file_path(candidate: &str) -> bool {
    let t = candidate.trim();
    if t.is_empty()
        || t.len() > 260
        || is_external_or_direct_url(t)
        || t.contains('\n')
        || t.contains('\r')
        || t.contains("..")
    {
        return false;
    }
    if t.chars().any(|c| {
        matches!(
            c,
            '<' | '>' | '"' | '|' | '*' | ';' | '`' | '[' | ']' | '(' | ')'
        )
    }) {
        return false;
    }
    let kind = classify_path_asset_kind(t);
    if kind == LocalAssetKind::Other {
        return false;
    }
    t.contains('/')
        || t.starts_with("./")
        || matches!(kind, LocalAssetKind::MarkdownDoc | LocalAssetKind::HtmlDoc)
}

/// Extracts deduplicated local document paths (`.md`, `.html`, `.pdf`, `.toml`, `.rs`, etc.)
/// from Markdown prose, approval reasons, or `ask.user` prompts so decision cards can expose
/// 1-click document preview chips right above the action buttons.
pub fn extract_doc_paths(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut push_candidate = |raw: &str| {
        let cleaned = raw
            .trim()
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '`' | '\'' | '"' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | '，' | '。' | '；' | ':'
                )
            })
            .split('#')
            .next()
            .unwrap_or("")
            .trim();
        let kind = classify_path_asset_kind(cleaned);
        if looks_like_local_file_path(cleaned)
            && matches!(
                kind,
                LocalAssetKind::MarkdownDoc
                    | LocalAssetKind::HtmlDoc
                    | LocalAssetKind::ReadableDoc
            )
            && !found.iter().any(|x| x == cleaned)
        {
            found.push(cleaned.to_string());
        }
    };

    // 1. Backtick code spans (`path/to/doc.md`)
    let mut rest = text;
    while let Some(s) = rest.find('`') {
        let after = &rest[s + 1..];
        if let Some(e) = after.find('`') {
            push_candidate(&after[..e]);
            rest = &after[e + 1..];
        } else {
            break;
        }
    }

    // 2. Markdown link targets (`[label](path/to/doc.md)`)
    let mut link_rest = text;
    while let Some(open) = link_rest.find("](") {
        let after = &link_rest[open + 2..];
        if let Some(close) = after.find(')') {
            push_candidate(&after[..close]);
            link_rest = &after[close + 1..];
        } else {
            break;
        }
    }

    // 3. Delimiter-split bare paths (`/Volumes/.../spec.pdf`, `docs/plan.md`)
    for token in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';' | '，' | '。' | '、' | '；' | '：'
            )
    }) {
        push_candidate(token);
    }

    found
}

/// Renders an inline V1-parity image card with Lightbox zoom trigger, download, system reveal, and mobile push.
pub fn render_inline_image_card_html(
    daemon_base_url: &str,
    raw_src: &str,
    caption: Option<&str>,
) -> String {
    let clean_raw = raw_src.trim();
    let resolved = build_raw_media_url(daemon_base_url, clean_raw);
    let label = caption
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| display_basename(clean_raw));
    let resolved_esc = escape_html(&resolved);
    let raw_esc = escape_html(clean_raw);
    let label_esc = escape_html(label);
    let local_actions = if is_external_or_direct_url(clean_raw) {
        String::new()
    } else {
        format!(
            r#"<button type="button" class="deliv-mini-btn" data-system-open-path="{raw_esc}" title="在系统默认应用中打开">系统打开</button><button type="button" class="deliv-mini-btn" data-mobile-push-path="{raw_esc}" title="推送原图到手机端">发到手机</button>"#
        )
    };
    format!(
        r#"<figure class="ha-inline-image-card" data-open-media="{raw_esc}"><div class="ha-inline-image-stage" data-lightbox-src="{resolved_esc}" data-lightbox-title="{label_esc}" data-lightbox-raw="{raw_esc}" role="button" tabindex="0" aria-label="点击放大查看图片 {label_esc}"><img src="{resolved_esc}" alt="{label_esc}" loading="lazy" /></div><figcaption class="ha-inline-image-bar"><span class="ha-inline-image-name">{label_esc}</span><span class="ha-inline-image-actions"><button type="button" class="deliv-mini-btn" data-lightbox-src="{resolved_esc}" data-lightbox-title="{label_esc}" data-lightbox-raw="{raw_esc}">放大预览</button><a class="deliv-mini-btn" href="{resolved_esc}" download="{label_esc}" target="_blank" rel="noopener">下载</a>{local_actions}</span></figcaption></figure>"#
    )
}

/// Renders an inline V1-parity Markdown document deliverable card supporting 1-click in-page expand,
/// side-drawer preview, system open, and mobile push.
pub fn render_markdown_deliverable_card_html(raw_path: &str, label: Option<&str>) -> String {
    let clean_path = raw_path.trim();
    let title = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| display_basename(clean_path));
    let base_name = display_basename(clean_path);
    let path_esc = escape_html(clean_path);
    let title_esc = escape_html(title);
    let base_esc = escape_html(base_name);
    format!(
        r#"<section class="ha-deliv-card is-md" data-md-deliverable="{path_esc}"><div class="ha-deliv-card-head"><div class="ha-deliv-card-meta"><span class="kind-micro-tag">MD 文档</span><strong class="ha-deliv-card-title">{title_esc}</strong><span class="ha-deliv-card-sub">{base_esc}</span></div><div class="ha-deliv-card-actions"><button type="button" class="deliv-mini-btn is-primary" data-inline-md-toggle="{path_esc}" aria-expanded="false">页内展开 ▾</button><button type="button" class="deliv-mini-btn" data-open-doc-path="{path_esc}">侧栏阅读</button><button type="button" class="deliv-mini-btn" data-system-open-path="{path_esc}">系统打开</button><button type="button" class="deliv-mini-btn" data-mobile-push-path="{path_esc}">发到手机</button></div></div><div class="ha-inline-md-body md-prose" data-inline-md-box="{path_esc}" hidden></div></section>"#
    )
}

/// Renders an inline V1-parity HTML file deliverable card with sandboxed preview toggle, external tab open,
/// modal zoom, system open, and mobile push.
pub fn render_html_deliverable_card_html(
    daemon_base_url: &str,
    raw_path: &str,
    label: Option<&str>,
) -> String {
    let clean_path = raw_path.trim();
    let raw_url = build_raw_media_url(daemon_base_url, clean_path);
    let title = label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| display_basename(clean_path));
    let base_name = display_basename(clean_path);
    let path_esc = escape_html(clean_path);
    let url_esc = escape_html(&raw_url);
    let title_esc = escape_html(title);
    let base_esc = escape_html(base_name);
    format!(
        r#"<section class="ha-deliv-card is-html" data-html-deliverable="{path_esc}"><div class="ha-deliv-card-head"><div class="ha-deliv-card-meta"><span class="kind-micro-tag">HTML 页面</span><strong class="ha-deliv-card-title">{title_esc}</strong><span class="ha-deliv-card-sub">{base_esc}</span></div><div class="ha-deliv-card-actions"><button type="button" class="deliv-mini-btn is-primary" data-html-file-toggle="{path_esc}" data-html-raw-url="{url_esc}" aria-expanded="false">页内渲染 ▾</button><button type="button" class="deliv-mini-btn" data-open-html="{path_esc}">侧栏预览</button><a class="deliv-mini-btn" href="{url_esc}" data-open-html-ext="{url_esc}" target="_blank" rel="noopener">新窗口打开 ↗</a><button type="button" class="deliv-mini-btn" data-system-open-path="{path_esc}">系统打开</button><button type="button" class="deliv-mini-btn" data-mobile-push-path="{path_esc}">发到手机</button></div></div><div class="ha-inline-html-body" data-inline-html-box="{path_esc}" hidden></div></section>"#
    )
}

fn render_inline_html_snippet_card(html_snippet: &str) -> String {
    let escaped_code = escape_html(html_snippet);
    let srcdoc_esc = html_snippet
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<section class="ha-deliv-card is-html-snippet" data-html-inline-card="1" data-html-card-mode="preview"><div class="ha-deliv-card-head"><div class="ha-deliv-card-meta"><span class="kind-micro-tag">HTML 预览</span><strong class="ha-deliv-card-title">内联 HTML 交付片段</strong></div><div class="ha-deliv-card-actions"><button type="button" class="deliv-mini-btn is-primary" data-toggle-html-snippet-mode="1">切换源码 / 预览</button><button type="button" class="deliv-mini-btn" data-open-html-snippet-tab="1">新窗口打开 ↗</button><button type="button" class="deliv-mini-btn" data-copy-code="1">复制源码</button></div></div><div class="ha-html-snippet-preview"><iframe class="ha-html-sandbox-frame" sandbox="allow-scripts" srcdoc="{srcdoc_esc}" title="HTML 交付片段预览"></iframe></div><pre class="ha-code-fence ha-html-snippet-source" data-lang="html" hidden><code>{escaped_code}</code></pre></section>"#
    )
}

/// Read-only view model for rendering a pending human approval card.
/// Used by both the session stream and the approval inbox drawer so detail and actions have one source.
pub struct ApprovalAuditView<'a> {
    pub status: &'a str,
    pub verdict: &'a str,
    pub advice: &'a str,
}

pub struct ApprovalCardView<'a> {
    pub task_id: &'a str,
    pub ticket_id: &'a str,
    pub project_label: Option<&'a str>,
    pub kind_tag: &'a str,
    pub reviewer_hint: &'a str,
    pub title: &'a str,
    pub reason: &'a str,
    pub daemon_base_url: &'a str,
    pub options: &'a [String],
    pub is_multi: bool,
    pub selected: &'a [String],
    pub audit: Option<ApprovalAuditView<'a>>,
}

fn render_markdown_with_base_for_approval(md: &str, daemon_base_url: &str) -> String {
    let html = render_safe_markdown_html(md);
    let base = daemon_base_url.trim().trim_end_matches('/');
    mux::mux2_lazy(
        base.is_empty(),
        (html, base),
        |(html, _)| html,
        |(html, base)| {
            html.replace(
                "/api/query/fs/raw?path=",
                &format!("{base}/api/query/fs/raw?path="),
            )
        },
    )
}

fn render_approval_dot_label(dot: DotSemantic, label: &str) -> String {
    let dot_cls = mux::mux2(
        dot == DotSemantic::Abnormal,
        "status-dot is-prob",
        "status-dot is-ok",
    );
    format!(
        r#"<span class="ha-dot-label" style="display:inline-flex;align-items:center;gap:5px;"><span class="{dot_cls}" aria-hidden="true"></span><span>{}</span></span>"#,
        escape_html(label)
    )
}

/// Renders a complete pending-approval card with reason, document chips, options, custom reply,
/// approve/reject/audit buttons and task detail link so both the stream and drawer act in place.
pub fn render_approval_detail_card_html(view: &ApprovalCardView<'_>) -> String {
    let tid_esc = escape_html(view.task_id);
    let ticket_esc = escape_html(view.ticket_id);
    let tag_esc = escape_html(view.kind_tag);
    let hint_esc = escape_html(view.reviewer_hint);
    let title_esc = escape_html(view.title);
    let project_html = mux::mux_opt_lazy(
        view.project_label,
        |p| {
            format!(
                r#"<span class="kind-micro-tag" style="margin-right:5px;">项目 · {}</span>"#,
                escape_html(p)
            )
        },
        String::new,
    );
    let reason_text = mux::mux2(
        view.reason.trim().is_empty(),
        view.title,
        view.reason,
    );
    let reason_block = mux::mux2_lazy(
        reason_text.trim().is_empty(),
        (),
        |_| String::new(),
        |_| {
            format!(
                r#"<div class="v2-approval-reason md-prose" style="font-size:12.5px;color:var(--text);line-height:1.58;margin-top:6px;">{}</div>"#,
                render_markdown_with_base_for_approval(reason_text, view.daemon_base_url)
            )
        },
    );
    let doc_paths = extract_doc_paths(reason_text);
    let docs_row = mux::mux2_lazy(
        doc_paths.is_empty(),
        &doc_paths,
        |_| String::new(),
        |paths| {
            let mut buf = String::from(
                r#"<div class="v2-approval-docs-row" style="display:flex;flex-wrap:wrap;gap:6px;margin-top:7px;">"#,
            );
            for p in paths {
                let p_esc = escape_html(p);
                buf.push_str(&format!(
                    r#"<button type="button" class="doc-path-chip" data-open-doc-path="{p_esc}" title="点击预览待审关联文档">📄 <code>{p_esc}</code></button>"#
                ));
            }
            buf.push_str("</div>");
            buf
        },
    );
    let mut opts_html = String::new();
    for opt in view.options {
        let opt_esc = escape_html(opt);
        let item_btn = mux::mux2_lazy(
            view.is_multi,
            opt,
            |opt| {
                let is_sel = view.selected.iter().any(|x| x == opt);
                let sel_cls = mux::mux2(is_sel, " is-selected", "");
                let mark = mux::mux2(is_sel, "☑", "☐");
                format!(
                    r#"<button type="button" class="mini-pill-action v2-multi-opt{sel_cls}" data-bop="task:{tid_esc}:toggle_ask_multi" data-bop-arg1="{opt_esc}" aria-pressed="{is_sel}">{mark} {opt_esc}</button>"#
                )
            },
            |_| {
                format!(
                    r#"<button type="button" class="mini-pill-action" data-bop="task:{tid_esc}:approve" data-bop-arg1="{opt_esc}" style="background:var(--surface-raised);color:var(--text);border:1px solid color-mix(in srgb, var(--text) 16%, transparent);">{opt_esc}</button>"#
                )
            },
        );
        opts_html.push_str(&item_btn);
    }
    let multi_submit_btn = mux::mux2_lazy(
        view.is_multi && !view.options.is_empty(),
        view.selected.len(),
        |cnt| {
            format!(
                r#"<button type="button" class="mini-pill-action is-primary" data-bop="task:{tid_esc}:submit_ask_multi" style="background:var(--text);color:var(--bg);font-weight:650;">提交所选 ({cnt})</button>"#
            )
        },
        |_| String::new(),
    );
    let opts_row = mux::mux2_lazy(
        opts_html.is_empty(),
        (),
        |_| String::new(),
        |_| {
            format!(
                r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{opts_html}{multi_submit_btn}</div>"#
            )
        },
    );
    let audit_box = mux::mux_opt_lazy(view.audit.as_ref(), |adv| {
        let is_running = adv.status == "running";
        let badge_dot = mux::mux2(
            adv.verdict.eq_ignore_ascii_case("reject"),
            DotSemantic::Abnormal,
            DotSemantic::Normal,
        );
        let head_lbl = mux::mux2(
            is_running,
            "独立审计建议 · 正在核验…",
            "独立审计建议",
        );
        let body_html = mux::mux2_lazy(
            adv.advice.trim().is_empty(),
            adv.advice,
            |_| "独立 Reviewer 正在核查上下文与风险边界…".to_string(),
            |txt| render_markdown_with_base_for_approval(txt, view.daemon_base_url),
        );
        let apply_reject_btn = mux::mux2_lazy(
            !is_running && !adv.advice.trim().is_empty(),
            adv.advice,
            |txt| {
                let txt_esc = escape_html(txt);
                format!(
                    r#"<button type="button" class="deliv-mini-btn" data-bop="task:{tid_esc}:reject" data-bop-arg1="{txt_esc}">填入建议并驳回</button>"#
                )
            },
            |_| String::new(),
        );
        format!(
            r#"<div class="v2-approval-audit-box" style="margin-top:8px;padding:9px 11px;border-radius:10px;background:var(--text);border:1px solid color-mix(in srgb, var(--text) 12%, transparent);"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;">{}<span>{apply_reject_btn}</span></div><div class="md-prose" style="font-size:12px;color:var(--text);line-height:1.55;">{body_html}</div></div>"#,
            render_approval_dot_label(badge_dot, head_lbl)
        )
    }, String::new);
    let approve_ic = crate::icons::render_icon_svg(crate::icons::IconId::ActCheck, 13, DotSemantic::None);
    let reject_ic = crate::icons::render_icon_svg(crate::icons::IconId::ActReject, 13, DotSemantic::None);
    let audit_ic = crate::icons::render_icon_svg(crate::icons::IconId::ToolAudit, 13, DotSemantic::None);
    format!(
        r#"<article class="group-box" data-inline-approval-task="{tid_esc}" style="padding:12px 14px;border:1px solid color-mix(in srgb, var(--text) 14%, transparent);background:var(--surface);"><div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;font-size:11.5px;color:var(--text-muted);"><span style="display:inline-flex;align-items:center;gap:6px;"><span class="status-micro-dot is-abnormal"></span><span style="color:var(--text);font-weight:600;">{tag_esc}</span><span>{hint_esc}</span></span><span>{project_html}<span>{ticket_esc}</span></span></div><div style="font-size:13.5px;color:var(--text);font-weight:600;margin-top:6px;">{title_esc}</div>{reason_block}{docs_row}{audit_box}{opts_row}<div class="v2-ask-custom-row"><textarea rows="2" class="v2-ask-custom-input" data-approval-custom-input="{tid_esc}" placeholder="或输入自定义回复 / 指示（Enter 发送，Shift+Enter 换行）…" autocomplete="off"></textarea><button type="button" class="v2-ask-custom-send" data-approval-custom-submit="{tid_esc}">发送</button></div><div style="display:flex;align-items:center;flex-wrap:wrap;gap:8px;margin-top:10px;"><button type="button" class="chip-btn" style="background:var(--text);color:var(--bg);font-weight:650;display:inline-flex;align-items:center;gap:4px;" data-task-act="approve" data-tid="{tid_esc}">{approve_ic}<span>批准放行</span></button><button type="button" class="chip-btn" style="display:inline-flex;align-items:center;gap:4px;" data-task-act="reject" data-tid="{tid_esc}">{reject_ic}<span>驳回</span></button><button type="button" class="chip-btn" style="display:inline-flex;align-items:center;gap:4px;" data-bop="task:{tid_esc}:approval_audit" title="召唤独立 Reviewer 审计此项申请">{audit_ic}<span>独立审计</span></button><button type="button" class="text-link-mini" data-drill-task="{tid_esc}">查看任务详情 ›</button></div></article>"#
    )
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

fn is_gfm_table_delimiter_row(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return false;
    }
    let inner = trimmed.trim_matches('|').trim();
    if inner.is_empty() {
        return false;
    }
    let mut col_count = 0usize;
    for seg in inner.split('|') {
        let s = seg.trim();
        if s.is_empty() {
            return false;
        }
        let core = s.trim_start_matches(':').trim_end_matches(':');
        if core.len() < 3 || !core.chars().all(|c| c == '-') {
            return false;
        }
        col_count += 1;
    }
    col_count >= 1
}

fn split_gfm_table_cells(line: &str) -> Vec<&str> {
    let trimmed = line.trim();
    let stripped = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or_else(|| trimmed.strip_prefix('|').unwrap_or(trimmed));
    stripped.split('|').map(str::trim).collect()
}

fn strip_ordered_list_item(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == 0 || idx > 4 || idx + 1 >= bytes.len() {
        return None;
    }
    if (bytes[idx] == b'.' || bytes[idx] == b')') && bytes[idx + 1] == b' ' {
        Some(&line[idx + 2..])
    } else {
        None
    }
}

fn parse_standalone_markdown_image(line: &str) -> Option<(&str, &str)> {
    let t = line.trim();
    let rest = t.strip_prefix("![")?;
    let (alt, after_alt) = rest.split_once("](")?;
    let target_raw = after_alt.strip_suffix(')')?.trim();
    let target = target_raw
        .split_once(" \"")
        .map(|(u, _)| u.trim())
        .unwrap_or(target_raw);
    if target.is_empty() {
        return None;
    }
    Some((alt.trim(), target))
}

fn parse_standalone_markdown_link(line: &str) -> Option<(&str, &str)> {
    let t = line.trim();
    if t.starts_with("![") {
        return None;
    }
    let rest = t.strip_prefix('[')?;
    let (label, after_lbl) = rest.split_once("](")?;
    if after_lbl.contains("](") {
        return None;
    }
    let target_raw = after_lbl.strip_suffix(')')?.trim();
    let target = target_raw
        .split_once(" \"")
        .map(|(u, _)| u.trim())
        .unwrap_or(target_raw);
    if target.is_empty() {
        return None;
    }
    Some((label.trim(), target))
}

/// Renders safe, XSS-escaped editorial Markdown (headings, GFM pipe tables, ordered & unordered
/// lists, blockquotes, fenced code, HTML deliverable snippets, pure-Rust monochrome Mermaid SVG,
/// inline/standalone images, `.md`/`.html` deliverable cards, file chips, `*italic*`, `**bold**`,
/// `~~del~~`, and external links).
pub fn render_safe_markdown_html(markdown: &str) -> String {
    if markdown.len() >= 16 {
        let key = fnv1a_64_md(markdown.as_bytes());
        if let Some(hit) = MD_CACHE.with(|cache| {
            let map = cache.borrow();
            map.get(&key)
                .filter(|(src, _)| src == markdown)
                .map(|(_, html)| html.clone())
        }) {
            return hit;
        }
        let html = render_safe_markdown_html_uncached(markdown);
        MD_CACHE.with(|cache| {
            let mut map = cache.borrow_mut();
            if map.len() >= 256 {
                map.clear();
            }
            map.insert(key, (markdown.to_string(), html.clone()));
        });
        return html;
    }
    render_safe_markdown_html_uncached(markdown)
}

fn render_safe_markdown_html_uncached(markdown: &str) -> String {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut html = String::with_capacity(markdown.len() + 256);
    let mut idx = 0usize;
    let mut in_ul = false;
    let mut in_ol = false;

    let close_lists = |html: &mut String, in_ul: &mut bool, in_ol: &mut bool| {
        if *in_ul {
            html.push_str("</ul>");
            *in_ul = false;
        }
        if *in_ol {
            html.push_str("</ol>");
            *in_ol = false;
        }
    };

    while idx < lines.len() {
        let raw_line = lines[idx];
        let trimmed = raw_line.trim_end();
        let t_start = trimmed.trim_start();

        // 1. Fenced code / Mermaid / HTML snippet block
        if let Some(rest) = t_start.strip_prefix("```") {
            close_lists(&mut html, &mut in_ul, &mut in_ol);
            let fence_lang = rest.trim();
            let mut fence_buf = String::new();
            idx += 1;
            while idx < lines.len() {
                let fl = lines[idx];
                if fl.trim_start().starts_with("```") {
                    idx += 1;
                    break;
                }
                if !fence_buf.is_empty() {
                    fence_buf.push('\n');
                }
                fence_buf.push_str(fl);
                idx += 1;
            }
            if fence_lang.eq_ignore_ascii_case("mermaid") {
                html.push_str(&render_monochrome_mermaid_card(&fence_buf));
            } else if fence_lang.eq_ignore_ascii_case("html")
                && (fence_buf.contains("<html")
                    || fence_buf.contains("<!doctype")
                    || fence_buf.contains("<!DOCTYPE")
                    || fence_buf.contains("<div")
                    || fence_buf.contains("<table")
                    || fence_buf.contains("<svg"))
            {
                html.push_str(&render_inline_html_snippet_card(&fence_buf));
            } else {
                let escaped_code = escape_html(&fence_buf);
                let lang_attr = escape_html(fence_lang);
                let lang_badge = if fence_lang.is_empty() {
                    "code".to_string()
                } else {
                    lang_attr.clone()
                };
                html.push_str(&format!(
                    r#"<div class="ha-code-block-wrap"><div class="ha-code-block-head"><span class="ha-code-lang">{lang_badge}</span><button type="button" class="deliv-mini-btn" data-copy-code="1">复制</button></div><pre class="ha-code-fence" data-lang="{lang_attr}"><code>{escaped_code}</code></pre></div>"#
                ));
            }
            continue;
        }

        if t_start.is_empty() {
            close_lists(&mut html, &mut in_ul, &mut in_ol);
            idx += 1;
            continue;
        }

        // 2. GFM Pipe Table (`| h1 | h2 |` followed by `| --- | --- |`)
        if t_start.contains('|')
            && idx + 1 < lines.len()
            && is_gfm_table_delimiter_row(lines[idx + 1])
        {
            close_lists(&mut html, &mut in_ul, &mut in_ol);
            let headers = split_gfm_table_cells(t_start);
            html.push_str(r#"<div class="ha-table-scroll"><table class="hairline-table"><thead><tr>"#);
            for h in &headers {
                html.push_str(&format!("<th>{}</th>", render_inline_spans(h)));
            }
            html.push_str("</tr></thead><tbody>");
            idx += 2;
            while idx < lines.len() {
                let row_line = lines[idx].trim();
                if row_line.is_empty() || !row_line.contains('|') || row_line.starts_with("```") {
                    break;
                }
                let cells = split_gfm_table_cells(row_line);
                html.push_str("<tr>");
                for col_i in 0..headers.len() {
                    let cell_txt = cells.get(col_i).copied().unwrap_or("");
                    html.push_str(&format!("<td>{}</td>", render_inline_spans(cell_txt)));
                }
                html.push_str("</tr>");
                idx += 1;
            }
            html.push_str("</tbody></table></div>");
            continue;
        }

        // 3. Blockquote (`> ...`)
        if t_start.starts_with('>') {
            close_lists(&mut html, &mut in_ul, &mut in_ol);
            let mut quote_lines = Vec::new();
            while idx < lines.len() {
                let ql = lines[idx].trim_start();
                if let Some(stripped) = ql.strip_prefix('>') {
                    quote_lines.push(render_inline_spans(stripped.trim_start()));
                    idx += 1;
                } else {
                    break;
                }
            }
            html.push_str(&format!(
                r#"<blockquote class="ha-md-quote">{}</blockquote>"#,
                quote_lines.join("<br />")
            ));
            continue;
        }

        // 4. Unordered / task list
        if let Some(item) = t_start
            .strip_prefix("- ")
            .or_else(|| t_start.strip_prefix("* "))
        {
            if in_ol {
                html.push_str("</ol>");
                in_ol = false;
            }
            if !in_ul {
                html.push_str("<ul>");
                in_ul = true;
            }
            if let Some(done_item) = item
                .strip_prefix("[x] ")
                .or_else(|| item.strip_prefix("[X] "))
            {
                html.push_str(&format!(
                    r#"<li class="ha-task-li is-done"><span class="ha-task-box">☑</span><span>{}</span></li>"#,
                    render_inline_spans(done_item)
                ));
            } else if let Some(todo_item) = item.strip_prefix("[ ] ") {
                html.push_str(&format!(
                    r#"<li class="ha-task-li"><span class="ha-task-box">☐</span><span>{}</span></li>"#,
                    render_inline_spans(todo_item)
                ));
            } else {
                html.push_str(&format!("<li>{}</li>", render_inline_spans(item)));
            }
            idx += 1;
            continue;
        }

        // 5. Ordered list (`1. ...`)
        if let Some(item) = strip_ordered_list_item(t_start) {
            if in_ul {
                html.push_str("</ul>");
                in_ul = false;
            }
            if !in_ol {
                html.push_str(r#"<ol class="ha-md-ol">"#);
                in_ol = true;
            }
            html.push_str(&format!("<li>{}</li>", render_inline_spans(item)));
            idx += 1;
            continue;
        }

        close_lists(&mut html, &mut in_ul, &mut in_ol);

        // 6. Standalone Markdown image `![alt](path_or_url)`
        if let Some((alt, src)) = parse_standalone_markdown_image(t_start) {
            html.push_str(&render_inline_image_card_html(
                "",
                src,
                (!alt.is_empty()).then_some(alt),
            ));
            idx += 1;
            continue;
        }

        // 7. Standalone Markdown document/HTML/image link `[label](path)`
        if let Some((label, target)) = parse_standalone_markdown_link(t_start) {
            if !is_external_or_direct_url(target) {
                match classify_path_asset_kind(target) {
                    LocalAssetKind::MarkdownDoc => {
                        html.push_str(&render_markdown_deliverable_card_html(
                            target,
                            (!label.is_empty()).then_some(label),
                        ));
                        idx += 1;
                        continue;
                    }
                    LocalAssetKind::HtmlDoc => {
                        html.push_str(&render_html_deliverable_card_html(
                            "",
                            target,
                            (!label.is_empty()).then_some(label),
                        ));
                        idx += 1;
                        continue;
                    }
                    LocalAssetKind::Image => {
                        html.push_str(&render_inline_image_card_html(
                            "",
                            target,
                            (!label.is_empty()).then_some(label),
                        ));
                        idx += 1;
                        continue;
                    }
                    _ => {}
                }
            }
        }

        // 8. Headings & paragraphs
        if let Some(h4) = t_start.strip_prefix("#### ") {
            html.push_str(&format!(
                r#"<h3 class="ai-h3">{}</h3>"#,
                render_inline_spans(h4)
            ));
        } else if let Some(h3) = t_start.strip_prefix("### ") {
            html.push_str(&format!(
                r#"<h3 class="ai-h3">{}</h3>"#,
                render_inline_spans(h3)
            ));
        } else if let Some(h2) = t_start.strip_prefix("## ") {
            html.push_str(&format!(
                r#"<h2 class="ai-h2">{}</h2>"#,
                render_inline_spans(h2)
            ));
        } else if let Some(h1) = t_start.strip_prefix("# ") {
            html.push_str(&format!(
                r#"<h1 class="ai-h1">{}</h1>"#,
                render_inline_spans(h1)
            ));
        } else {
            html.push_str(&format!(
                r#"<p class="ai-p">{}</p>"#,
                render_inline_spans(t_start)
            ));
        }
        idx += 1;
    }

    close_lists(&mut html, &mut in_ul, &mut in_ol);
    html
}

fn render_inline_spans(text: &str) -> String {
    // Split on balanced backticks first so code spans stay untouched by emphasis/link parsers,
    // and upgrade local file/document backtick paths into 1-click document preview chips.
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        out.push_str(&render_non_code_inline_segment(&rest[..start]));
        let after_open = &rest[start + 1..];
        if let Some(end) = after_open.find('`') {
            let code_raw = &after_open[..end];
            let code_esc = escape_html(code_raw);
            if looks_like_local_file_path(code_raw) {
                match classify_path_asset_kind(code_raw) {
                    LocalAssetKind::Image => {
                        let resolved = build_raw_media_url("", code_raw);
                        let res_esc = escape_html(&resolved);
                        out.push_str(&format!(
                            r#"<button type="button" class="doc-path-chip" data-lightbox-src="{res_esc}" data-lightbox-title="{code_esc}" data-lightbox-raw="{code_esc}" title="点击预览图片"><code class="code-inline">{code_esc}</code></button>"#
                        ));
                    }
                    LocalAssetKind::HtmlDoc => {
                        out.push_str(&format!(
                            r#"<button type="button" class="doc-path-chip" data-open-html="{code_esc}" data-open-doc-path="{code_esc}" title="点击预览 HTML 页面"><code class="code-inline">{code_esc}</code></button>"#
                        ));
                    }
                    _ => {
                        out.push_str(&format!(
                            r#"<button type="button" class="doc-path-chip" data-open-doc-path="{code_esc}" title="点击在侧栏阅读文档"><code class="code-inline">{code_esc}</code></button>"#
                        ));
                    }
                }
            } else {
                out.push_str(&format!(r#"<code class="code-inline">{code_esc}</code>"#));
            }
            rest = &after_open[end + 1..];
        } else {
            out.push('`');
            out.push_str(&render_non_code_inline_segment(after_open));
            return out;
        }
    }
    out.push_str(&render_non_code_inline_segment(rest));
    out
}

fn render_non_code_inline_segment(seg: &str) -> String {
    // Parse inline `![alt](src)` and `[label](url)` before escaping remaining text + emphasis.
    let mut out = String::with_capacity(seg.len() + 24);
    let mut i = 0usize;
    let bytes = seg.as_bytes();
    while i < bytes.len() {
        // Inline image `![alt](src)`
        if seg[i..].starts_with("![") {
            if let Some((consumed, html)) = try_parse_inline_image_or_link(&seg[i..], true) {
                out.push_str(&html);
                i += consumed;
                continue;
            }
        }
        // Inline link `[label](url)`
        if bytes[i] == b'[' {
            if let Some((consumed, html)) = try_parse_inline_image_or_link(&seg[i..], false) {
                out.push_str(&html);
                i += consumed;
                continue;
            }
        }
        let step = seg[i..].chars().next().map_or(1, char::len_utf8);
        let next_special = seg[i + step..]
            .find(['!', '['])
            .map(|off| i + step + off)
            .unwrap_or(seg.len());
        out.push_str(&render_escaped_emphasis(&seg[i..next_special]));
        i = next_special;
    }
    out
}

fn try_parse_inline_image_or_link(slice: &str, is_image: bool) -> Option<(usize, String)> {
    let prefix_len = if is_image { 2 } else { 1 };
    let after_open = &slice[prefix_len..];
    let mid = after_open.find("](")?;
    let label = &after_open[..mid];
    if label.contains('\n') {
        return None;
    }
    let after_mid = &after_open[mid + 2..];
    let close = after_mid.find(')')?;
    let raw_target = after_mid[..close].trim();
    if raw_target.is_empty() || raw_target.contains('\n') {
        return None;
    }
    let target = raw_target
        .split_once(" \"")
        .map(|(u, _)| u.trim())
        .unwrap_or(raw_target);
    let consumed = prefix_len + mid + 2 + close + 1;

    if is_image {
        let resolved = build_raw_media_url("", target);
        let res_esc = escape_html(&resolved);
        let raw_esc = escape_html(target);
        let alt_txt = if label.trim().is_empty() {
            display_basename(target)
        } else {
            label.trim()
        };
        let alt_esc = escape_html(alt_txt);
        return Some((
            consumed,
            format!(
                r#"<img class="ha-inline-img" src="{res_esc}" alt="{alt_esc}" data-lightbox-src="{res_esc}" data-lightbox-title="{alt_esc}" data-lightbox-raw="{raw_esc}" loading="lazy" />"#
            ),
        ));
    }

    let lbl_html = render_escaped_emphasis(if label.trim().is_empty() {
        display_basename(target)
    } else {
        label.trim()
    });
    if target.starts_with("http://") || target.starts_with("https://") {
        let href_esc = escape_html(target);
        return Some((
            consumed,
            format!(
                r#"<a class="ha-md-link" href="{href_esc}" target="_blank" rel="noopener noreferrer">{lbl_html} ↗</a>"#
            ),
        ));
    }
    let target_esc = escape_html(target);
    let html = match classify_path_asset_kind(target) {
        LocalAssetKind::Image => {
            let resolved = build_raw_media_url("", target);
            let res_esc = escape_html(&resolved);
            format!(
                r#"<button type="button" class="doc-path-chip" data-lightbox-src="{res_esc}" data-lightbox-title="{target_esc}" data-lightbox-raw="{target_esc}">🖼 {lbl_html}</button>"#
            )
        }
        LocalAssetKind::HtmlDoc => format!(
            r#"<button type="button" class="doc-path-chip" data-open-html="{target_esc}" data-open-doc-path="{target_esc}">🌐 {lbl_html}</button>"#
        ),
        _ => format!(
            r#"<button type="button" class="doc-path-chip" data-open-doc-path="{target_esc}">📄 {lbl_html}</button>"#
        ),
    };
    Some((consumed, html))
}

fn render_escaped_emphasis(raw: &str) -> String {
    let escaped = escape_html(raw);
    let with_bold = replace_paired_delim(&escaped, "**", "<strong>", "</strong>");
    let with_del = replace_paired_delim(&with_bold, "~~", "<del>", "</del>");
    replace_single_asterisk_italic(&with_del)
}

fn replace_paired_delim(input: &str, delim: &str, open_tag: &str, close_tag: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(delim) {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + delim.len()..];
        if let Some(end) = after_open.find(delim) {
            if !after_open[..end].is_empty() {
                out.push_str(open_tag);
                out.push_str(&after_open[..end]);
                out.push_str(close_tag);
                rest = &after_open[end + delim.len()..];
                continue;
            }
        }
        out.push_str(delim);
        rest = after_open;
    }
    out.push_str(rest);
    out
}

fn replace_single_asterisk_italic(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('*') {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 1..];
        if let Some(end) = after_open.find('*') {
            let inner = &after_open[..end];
            if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                out.push_str("<em>");
                out.push_str(inner);
                out.push_str("</em>");
                rest = &after_open[end + 1..];
                continue;
            }
        }
        out.push('*');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

// ============================================================================
// Pure-Rust Monochrome Mermaid SVG Renderer (`flowchart`/`graph`, `sequenceDiagram`, `stateDiagram`, `pie`)
// ============================================================================

#[derive(Debug, Clone)]
struct MermaidNode {
    id: String,
    label: String,
}

#[derive(Debug, Clone)]
struct MermaidEdge {
    from: String,
    to: String,
    label: String,
    dashed: bool,
}

fn clean_mermaid_label(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .replace("<br/>", " / ")
        .replace("<br>", " / ")
        .trim()
        .to_string()
}

fn parse_mermaid_node_token(raw: &str) -> Option<(String, Option<String>)> {
    let t = raw.trim().trim_end_matches(';').trim();
    if t.is_empty() {
        return None;
    }
    if t == "[*]" {
        return Some(("__start_end__".to_string(), Some("● 起点/终点".to_string())));
    }
    for (open, close) in [
        ("((", "))"),
        ("([", "])"),
        ("[[", "]]"),
        ("[", "]"),
        ("(", ")"),
        ("{", "}"),
    ] {
        if let Some(pos) = t.find(open) {
            let id = t[..pos].trim();
            if !id.is_empty() && t.ends_with(close) && pos + open.len() <= t.len() - close.len() {
                let inner = &t[pos + open.len()..t.len() - close.len()];
                let lbl = clean_mermaid_label(inner);
                return Some((id.to_string(), (!lbl.is_empty()).then_some(lbl)));
            }
        }
    }
    let valid_id = t
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'));
    if valid_id {
        Some((t.to_string(), None))
    } else {
        None
    }
}

fn upsert_mermaid_node(nodes: &mut Vec<MermaidNode>, id: &str, label: Option<String>) {
    if let Some(existing) = nodes.iter_mut().find(|n| n.id == id) {
        if let Some(lbl) = label {
            if existing.label == existing.id {
                existing.label = lbl;
            }
        }
    } else {
        nodes.push(MermaidNode {
            id: id.to_string(),
            label: label.unwrap_or_else(|| id.to_string()),
        });
    }
}

fn split_flowchart_edge_line(line: &str) -> Option<(&str, &str, String, bool)> {
    // Support `-- text -->`, `-->|text|`, `-.->|text|`, `-->`, `-.->`, `==>`, `---`
    if let Some((lhs, rest)) = line.split_once("-- ") {
        if let Some((edge_lbl, rhs)) = rest.split_once("-->") {
            return Some((lhs.trim(), rhs.trim(), clean_mermaid_label(edge_lbl), false));
        }
    }
    for (arrow, dashed) in [
        ("-.->", true),
        ("..>", true),
        ("==>", false),
        ("-->", false),
        ("---", false),
        ("->", false),
    ] {
        if let Some((lhs, rhs_raw)) = line.split_once(arrow) {
            let rhs_trim = rhs_raw.trim();
            if let Some(after_pipe) = rhs_trim.strip_prefix('|') {
                if let Some((lbl, real_rhs)) = after_pipe.split_once('|') {
                    return Some((
                        lhs.trim(),
                        real_rhs.trim(),
                        clean_mermaid_label(lbl),
                        dashed,
                    ));
                }
            }
            if let Some((real_rhs, colon_lbl)) = rhs_trim.split_once(':') {
                if !real_rhs.contains('[') && !real_rhs.contains('(') {
                    return Some((
                        lhs.trim(),
                        real_rhs.trim(),
                        clean_mermaid_label(colon_lbl),
                        dashed,
                    ));
                }
            }
            return Some((lhs.trim(), rhs_trim, String::new(), dashed));
        }
    }
    None
}

fn render_sequence_diagram_svg(lines: &[&str]) -> String {
    let mut participants: Vec<MermaidNode> = Vec::new();
    let mut messages: Vec<MermaidEdge> = Vec::new();

    for raw in lines.iter().skip(1) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("participant ")
            .or_else(|| line.strip_prefix("actor "))
        {
            if let Some((id, alias)) = rest.split_once(" as ") {
                upsert_mermaid_node(
                    &mut participants,
                    id.trim(),
                    Some(clean_mermaid_label(alias)),
                );
            } else {
                upsert_mermaid_node(&mut participants, rest.trim(), None);
            }
            continue;
        }
        for (arrow, dashed) in [
            ("-->>", true),
            ("-->", true),
            ("->>", false),
            ("->", false),
        ] {
            if let Some((lhs, rhs_part)) = line.split_once(arrow) {
                let (rhs, msg) = rhs_part
                    .split_once(':')
                    .map(|(r, m)| (r.trim(), clean_mermaid_label(m)))
                    .unwrap_or((rhs_part.trim(), String::new()));
                let from_id = lhs.trim();
                if !from_id.is_empty() && !rhs.is_empty() {
                    upsert_mermaid_node(&mut participants, from_id, None);
                    upsert_mermaid_node(&mut participants, rhs, None);
                    messages.push(MermaidEdge {
                        from: from_id.to_string(),
                        to: rhs.to_string(),
                        label: msg,
                        dashed,
                    });
                }
                break;
            }
        }
    }

    if participants.is_empty() {
        return render_fallback_steps_svg(lines);
    }

    let col_w = 176usize;
    let pad_x = 24usize;
    let width = (pad_x * 2 + participants.len() * col_w).max(320);
    let row_h = 46usize;
    let height = 96 + messages.len().max(1) * row_h;

    let mut svg = format!(
        r##"<svg class="ha-mermaid-svg" viewBox="0 0 {width} {height}" width="100%" role="img" aria-label="Mermaid 时序图"><defs><marker id="ha-m-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="var(--text)"/></marker></defs>"##
    );

    for (idx, p) in participants.iter().enumerate() {
        let cx = pad_x + idx * col_w + col_w / 2;
        let box_x = cx.saturating_sub(68);
        svg.push_str(&format!(
            r##"<line x1="{cx}" y1="50" x2="{cx}" y2="{}" stroke="var(--text)" stroke-width="1.2" stroke-dasharray="4 4"/><rect x="{box_x}" y="14" width="136" height="34" rx="8" fill="var(--surface)" stroke="var(--text)" stroke-width="1.2"/><text x="{cx}" y="35" text-anchor="middle" fill="var(--text)" font-size="12" font-weight="600">{}</text>"##,
            height - 20,
            escape_html(&truncate_chars(&p.label, 16))
        ));
    }

    for (m_idx, m) in messages.iter().enumerate() {
        let from_i = participants
            .iter()
            .position(|p| p.id == m.from)
            .unwrap_or(0);
        let to_i = participants.iter().position(|p| p.id == m.to).unwrap_or(0);
        let x1 = pad_x + from_i * col_w + col_w / 2;
        let x2 = pad_x + to_i * col_w + col_w / 2;
        let y = 78 + m_idx * row_h;
        let dash_attr = if m.dashed {
            r##" stroke-dasharray="5 4""##
        } else {
            ""
        };
        if x1 == x2 {
            svg.push_str(&format!(
                r##"<path d="M {x1} {y} H {} V {} H {x2}" fill="none" stroke="var(--text)" stroke-width="1.3"{dash_attr} marker-end="url(#ha-m-arrow)"/>"##,
                x1 + 42,
                y + 18
            ));
        } else {
            svg.push_str(&format!(
                r##"<line x1="{x1}" y1="{y}" x2="{x2}" y2="{y}" stroke="var(--text)" stroke-width="1.3"{dash_attr} marker-end="url(#ha-m-arrow)"/>"##
            ));
        }
        if !m.label.is_empty() {
            let mid_x = (x1 + x2) / 2;
            svg.push_str(&format!(
                r##"<text x="{mid_x}" y="{}" text-anchor="middle" fill="var(--text)" font-size="11">{}</text>"##,
                y.saturating_sub(6),
                escape_html(&truncate_chars(&m.label, 28))
            ));
        }
    }

    svg.push_str("</svg>");
    svg
}

fn render_flowchart_svg(lines: &[&str], horizontal: bool) -> String {
    let mut nodes: Vec<MermaidNode> = Vec::new();
    let mut edges: Vec<MermaidEdge> = Vec::new();

    for raw in lines.iter().skip(1) {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("%%")
            || line.starts_with("classDef ")
            || line.starts_with("class ")
            || line.starts_with("style ")
            || line.starts_with("linkStyle ")
            || line == "end"
            || line.starts_with("subgraph ")
            || line.starts_with("direction ")
        {
            continue;
        }
        if let Some((lhs, rhs, edge_lbl, dashed)) = split_flowchart_edge_line(line) {
            if let (Some((from_id, from_lbl)), Some((to_id, to_lbl))) =
                (parse_mermaid_node_token(lhs), parse_mermaid_node_token(rhs))
            {
                upsert_mermaid_node(&mut nodes, &from_id, from_lbl);
                upsert_mermaid_node(&mut nodes, &to_id, to_lbl);
                edges.push(MermaidEdge {
                    from: from_id,
                    to: to_id,
                    label: edge_lbl,
                    dashed,
                });
                continue;
            }
        }
        if let Some((nid, nlbl)) = parse_mermaid_node_token(line) {
            upsert_mermaid_node(&mut nodes, &nid, nlbl);
        }
    }

    if nodes.is_empty() {
        return render_fallback_steps_svg(lines);
    }

    // Compute topological levels (cycle-safe bounded relaxation)
    let mut levels = vec![0usize; nodes.len()];
    for _ in 0..nodes.len().min(16) {
        for e in &edges {
            if let (Some(u), Some(v)) = (
                nodes.iter().position(|n| n.id == e.from),
                nodes.iter().position(|n| n.id == e.to),
            ) {
                if u != v && levels[v] <= levels[u] {
                    levels[v] = (levels[u] + 1).min(15);
                }
            }
        }
    }
    let max_level = levels.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_level + 1];
    for (idx, &lvl) in levels.iter().enumerate() {
        layers[lvl].push(idx);
    }
    let max_breadth = layers.iter().map(Vec::len).max().unwrap_or(1).max(1);

    let box_w = 168usize;
    let box_h = 38usize;
    let gap_main = 56usize;
    let gap_cross = 26usize;
    let pad = 24usize;

    let (width, height) = if horizontal {
        (
            pad * 2 + (max_level + 1) * box_w + max_level * gap_main,
            pad * 2 + max_breadth * box_h + max_breadth.saturating_sub(1) * gap_cross,
        )
    } else {
        (
            (pad * 2 + max_breadth * box_w + max_breadth.saturating_sub(1) * gap_cross).max(300),
            pad * 2 + (max_level + 1) * box_h + max_level * gap_main,
        )
    };

    let mut coords = vec![(0usize, 0usize); nodes.len()];
    for (lvl, group) in layers.iter().enumerate() {
        let count = group.len().max(1);
        for (pos, &node_idx) in group.iter().enumerate() {
            if horizontal {
                let total_h = count * box_h + count.saturating_sub(1) * gap_cross;
                let start_y = (height.saturating_sub(total_h)) / 2;
                let x = pad + lvl * (box_w + gap_main);
                let y = start_y + pos * (box_h + gap_cross);
                coords[node_idx] = (x, y);
            } else {
                let total_w = count * box_w + count.saturating_sub(1) * gap_cross;
                let start_x = (width.saturating_sub(total_w)) / 2;
                let x = start_x + pos * (box_w + gap_cross);
                let y = pad + lvl * (box_h + gap_main);
                coords[node_idx] = (x, y);
            }
        }
    }

    let mut svg = format!(
        r##"<svg class="ha-mermaid-svg" viewBox="0 0 {width} {height}" width="100%" role="img" aria-label="Mermaid 流程图"><defs><marker id="ha-m-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="var(--text-muted)"/></marker></defs>"##
    );

    for e in &edges {
        let Some(u) = nodes.iter().position(|n| n.id == e.from) else {
            continue;
        };
        let Some(v) = nodes.iter().position(|n| n.id == e.to) else {
            continue;
        };
        let (ux, uy) = coords[u];
        let (vx, vy) = coords[v];
        let (x1, y1, x2, y2) = if horizontal {
            (ux + box_w, uy + box_h / 2, vx, vy + box_h / 2)
        } else {
            (ux + box_w / 2, uy + box_h, vx + box_w / 2, vy)
        };
        let dash = if e.dashed {
            r##" stroke-dasharray="5 4""##
        } else {
            ""
        };
        let mid_x = (x1 + x2) / 2;
        let mid_y = (y1 + y2) / 2;
        svg.push_str(&format!(
            r##"<path d="M {x1} {y1} L {x2} {y2}" fill="none" stroke="var(--text-muted)" stroke-width="1.35"{dash} marker-end="url(#ha-m-arrow)"/>"##
        ));
        if !e.label.is_empty() {
            svg.push_str(&format!(
                r##"<rect x="{}" y="{}" width="84" height="18" rx="4" fill="var(--bg)" stroke="var(--text)"/><text x="{mid_x}" y="{}" text-anchor="middle" fill="var(--text)" font-size="10.5">{}</text>"##,
                mid_x.saturating_sub(42),
                mid_y.saturating_sub(10),
                mid_y + 3,
                escape_html(&truncate_chars(&e.label, 14))
            ));
        }
    }

    for (idx, n) in nodes.iter().enumerate() {
        let (x, y) = coords[idx];
        let cx = x + box_w / 2;
        let cy = y + box_h / 2 + 4;
        svg.push_str(&format!(
            r##"<rect x="{x}" y="{y}" width="{box_w}" height="{box_h}" rx="9" fill="var(--surface)" stroke="var(--text)" stroke-width="1.25"/><text x="{cx}" y="{cy}" text-anchor="middle" fill="var(--text)" font-size="12" font-weight="550">{}</text>"##,
            escape_html(&truncate_chars(&n.label, 18))
        ));
    }

    svg.push_str("</svg>");
    svg
}

fn render_fallback_steps_svg(lines: &[&str]) -> String {
    let items: Vec<&str> = lines
        .iter()
        .copied()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .take(10)
        .collect();
    let count = items.len().max(1);
    let height = 24 + count * 34;
    let mut svg = format!(
        r##"<svg class="ha-mermaid-svg" viewBox="0 0 460 {height}" width="100%" role="img" aria-label="Mermaid 结构图">"##
    );
    for (i, line) in items.iter().enumerate() {
        let y = 12 + i * 34;
        svg.push_str(&format!(
            r##"<rect x="16" y="{y}" width="428" height="26" rx="6" fill="var(--surface)" stroke="var(--text)"/><text x="28" y="{}" fill="var(--text)" font-size="11.5">{}</text>"##,
            y + 17,
            escape_html(&truncate_chars(line, 48))
        ));
    }
    svg.push_str("</svg>");
    svg
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Renders a fenced `mermaid` source string into a zero-dependency monochrome SVG card + collapsible source block.
pub fn render_monochrome_mermaid_card(code: &str) -> String {
    let lines: Vec<&str> = code
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let first = lines.first().copied().unwrap_or("").to_ascii_lowercase();
    let svg = if first.starts_with("sequencediagram") {
        render_sequence_diagram_svg(&lines)
    } else if first.starts_with("flowchart")
        || first.starts_with("graph")
        || first.starts_with("statediagram")
    {
        let horizontal = first.contains(" lr") || first.contains(" rl");
        render_flowchart_svg(&lines, horizontal)
    } else {
        render_fallback_steps_svg(&lines)
    };
    let escaped_code = escape_html(code);
    format!(
        r#"<figure class="ha-mermaid-card"><div class="ha-mermaid-stage">{svg}</div><details class="ha-mermaid-src-fold"><summary>查看 Mermaid 源码</summary><pre class="ha-mermaid-fence" data-lang="mermaid"><code>{escaped_code}</code></pre></details></figure>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_encoded_raw_media_url_and_hides_host_directory_prefix() {
        let url = build_raw_media_url("", "/Volumes/extension/code/card 01.jpg");
        assert_eq!(
            url,
            "/api/query/fs/raw?path=/Volumes/extension/code/card%2001.jpg"
        );
        assert_eq!(
            display_basename("/Volumes/extension/code/card 01.jpg"),
            "card 01.jpg"
        );
    }

    #[test]
    fn renders_safe_markdown_escaping_script_tags_and_parses_diff_dots() {
        let md = "## 标题\n- 第一项 **重点** `<img onerror=1>`\n```rust\nfn main() {}\n```";
        let html = render_safe_markdown_html(md);
        assert!(html.contains(r#"<h2 class="ai-h2">标题</h2>"#));
        assert!(html.contains("<strong>重点</strong>"));
        assert!(html.contains("&lt;img onerror=1&gt;"));
        assert!(!html.contains("<img onerror"));

        let diff =
            parse_unified_diff("--- a/lib.rs\n+++ b/lib.rs\n@@ -1 +1 @@\n-old\n+new\n ctx");
        assert_eq!(diff[3].kind, DiffLineKind::Removed);
        assert_eq!(diff[3].dot, DotSemantic::Abnormal);
        assert_eq!(diff[4].kind, DiffLineKind::Added);
        assert_eq!(diff[4].dot, DotSemantic::Normal);
    }

    #[test]
    fn extracts_doc_paths_and_renders_gfm_tables_images_docs_and_monochrome_mermaid() {
        let paths = extract_doc_paths(
            "请核对 `docs/plan/ablation.md`、[原型](/Volumes/extension/out/demo.html) 与 /tmp/report.pdf",
        );
        assert_eq!(
            paths,
            vec![
                "docs/plan/ablation.md".to_string(),
                "/Volumes/extension/out/demo.html".to_string(),
                "/tmp/report.pdf".to_string()
            ]
        );

        let md = "| 列A | 列B |\n|---|---|\n| *1* | ~~2~~ |\n\n![图](/tmp/a b.png)\n\n[方案](/tmp/plan.md)\n\n```mermaid\nsequenceDiagram\n  User->>Agent: 提交裁决\n  Agent-->>User: 返回结论\n```";
        let html = render_safe_markdown_html(md);
        let forbidden_blue = format!("#3b{}", "82f6");
        assert!(!html.to_ascii_lowercase().contains(&forbidden_blue));
        assert!(html.contains("<table class=\"hairline-table\">"));
        assert!(html.contains("<em>1</em>"));
        assert!(html.contains("<del>2</del>"));
        assert!(html.contains("/api/query/fs/raw?path=/tmp/a%20b.png"));
        assert!(html.contains("data-inline-md-toggle=\"/tmp/plan.md\""));
        assert!(html.contains("ha-mermaid-svg") && html.contains("提交裁决"));
    }
}
