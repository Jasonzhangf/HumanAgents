//! Tier-1 Shared Micro-Chip `MC06 PresentDeliverableChip` (`O01 + O02 + O10`).
//!
//! Single declarative presentation micro-chip aligned 1:1 with backend `PRESENT_KIND_TABLE`
//! (`html_file`, `html`, `markdown_file`, `markdown`, `image`, `table`, `mermaid`, `file`, `link`)
//! plus Unified Diff (`ChangesDiff`), unifying `present-renderer.js`, `deliverable-renderer.js`,
//! and `changes-modal.js` while hiding host `/Volumes/...` paths via `/api/query/fs/raw`.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::status_semantic::render_status_dot;
use crate::ops::{
    build_raw_media_url, display_basename, escape_html, parse_unified_diff,
    render_safe_markdown_html, ui_l0_dom_projection, ui_l0_view_guard, DiffLineKind,
    UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub enum PresentDeliverableSpec<'a> {
    Deck {
        daemon_base_url: &'a str,
        items: &'a [PresentItem],
    },
    HairlineTable {
        caption: Option<&'a str>,
        headers: &'a [String],
        rows: &'a [Vec<String>],
        status_col_idx: Option<usize>,
    },
    UnifiedDiff {
        file_path: &'a str,
        stats_label: &'a str,
        diff_text: &'a str,
    },
}

#[derive(Clone, Copy)]
pub struct PresentDeliverableReq<'a>(pub &'a PresentDeliverableSpec<'a>);
#[derive(Clone, Copy)]
pub struct ValidatedPresentDeliverableReq<'a>(&'a PresentDeliverableSpec<'a>);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for PresentDeliverableReq<'a> {
    type Output = ValidatedPresentDeliverableReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedPresentDeliverableReq(req.0))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedPresentDeliverableReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(match *req.0 {
            PresentDeliverableSpec::Deck {
                daemon_base_url,
                items,
            } => emit_present_deck_html(daemon_base_url, items),
            PresentDeliverableSpec::HairlineTable {
                caption,
                headers,
                rows,
                status_col_idx,
            } => emit_hairline_table(caption, headers, rows, status_col_idx),
            PresentDeliverableSpec::UnifiedDiff {
                file_path,
                stats_label,
                diff_text,
            } => emit_unified_diff_card(file_path, stats_label, diff_text),
        })
    }
}

#[compile_chips(typed)]
pub fn ui_v2_present_deliverable_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, PresentDeliverableReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2PresentDeliverableChip",
        "present_deliverable_req",
        "present_deliverable_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "present_deliverable_req",
                "validated_present_deliverable",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_present_deliverable",
                "present_deliverable_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PresentItem {
    Image {
        path_or_url: String,
        caption: Option<String>,
    },
    MarkdownFile {
        path: String,
        label: Option<String>,
    },
    Markdown {
        title: Option<String>,
        content: String,
    },
    HtmlFile {
        path: String,
        label: Option<String>,
    },
    Html {
        title: Option<String>,
        html_snippet: String,
    },
    Table {
        caption: Option<String>,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        status_col_idx: Option<usize>,
    },
    Mermaid {
        title: Option<String>,
        code: String,
    },
    File {
        path: String,
        label: Option<String>,
    },
    Link {
        url: String,
        label: Option<String>,
    },
    ChangesDiff {
        file_count: usize,
        net_delta_label: String,
    },
}

fn is_direct_media_src(raw: &str) -> bool {
    let t = raw.trim().to_ascii_lowercase();
    if t.starts_with("data:image/") {
        return true;
    }
    if let Some((scheme, rest)) = t.split_once("://") {
        return !rest.is_empty() && (scheme == "http" || scheme == "https");
    }
    false
}

/// Renders a batch of `PresentItem` entries: groups adjacent `Image` items into a 2-column
/// native borderless photo gallery (`.photo-grid-2`), file/diff links into `.deliverable-links`,
/// and tables/markdown/mermaid inline.
pub fn render_present_deck_html(daemon_base_url: &str, items: &[PresentItem]) -> String {
    let spec = PresentDeliverableSpec::Deck {
        daemon_base_url,
        items,
    };
    let rendered = ui_v2_present_deliverable_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PresentDeliverableReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_present_deck_html(daemon_base_url: &str, items: &[PresentItem]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(items.len() * 320);
    let mut images: Vec<(&str, Option<&str>)> = Vec::new();
    let mut deep_links: Vec<String> = Vec::new();
    let mut blocks: Vec<String> = Vec::new();

    for item in items {
        match item {
            PresentItem::Image {
                path_or_url,
                caption,
            } => {
                images.push((path_or_url.as_str(), caption.as_deref()));
            }
            PresentItem::MarkdownFile { path, label } => {
                let name = label.as_deref().unwrap_or_else(|| display_basename(path));
                deep_links.push(format!(
                    r#"<li>{}<button type="button" class="dotted-btn" data-open-md="{}">{}</button><span class="kind-micro-tag">MD 页内展开</span></li>"#,
                    render_icon_svg(IconId::DelivMd, 16, DotSemantic::None),
                    escape_html(path),
                    escape_html(name)
                ));
            }
            PresentItem::HtmlFile { path, label } => {
                let name = label.as_deref().unwrap_or_else(|| display_basename(path));
                deep_links.push(format!(
                    r#"<li>{}<button type="button" class="dotted-btn" data-open-html="{}">{}</button><span class="kind-micro-tag">HTML 沙箱 / 浏览器打开</span></li>"#,
                    render_icon_svg(IconId::ToolBrowser, 16, DotSemantic::None),
                    escape_html(path),
                    escape_html(name)
                ));
            }
            PresentItem::Html { title, .. } => {
                let name = title.as_deref().unwrap_or("内联交互预览");
                deep_links.push(format!(
                    r#"<li>{}<button type="button" class="dotted-btn" data-open-inline-html="1">{}</button><span class="kind-micro-tag">HTML 预览</span></li>"#,
                    render_icon_svg(IconId::ToolBrowser, 16, DotSemantic::None),
                    escape_html(name)
                ));
            }
            PresentItem::File { path, label } => {
                let name = label.as_deref().unwrap_or_else(|| display_basename(path));
                deep_links.push(format!(
                    r#"<li>{}<button type="button" class="dotted-btn" data-open-raw-file="{}">{}</button><span class="kind-micro-tag">跨端下载</span></li>"#,
                    render_icon_svg(IconId::ActFolder, 16, DotSemantic::None),
                    escape_html(path),
                    escape_html(name)
                ));
            }
            PresentItem::Link { url, label } => {
                let name = label.as_deref().unwrap_or(url.as_str());
                deep_links.push(format!(
                    r#"<li>{}<button type="button" class="dotted-btn" data-open-ext-url="{}">{}</button><span class="kind-micro-tag">外部链接</span></li>"#,
                    render_icon_svg(IconId::ActShare, 16, DotSemantic::None),
                    escape_html(url),
                    escape_html(name)
                ));
            }
            PresentItem::ChangesDiff {
                file_count,
                net_delta_label,
            } => {
                deep_links.push(format!(
                    r#"<li>{}<button type="button" class="dotted-btn" data-open-diff="1">查看本次 {} 个文件变更集 Diff ({})</button><span class="kind-micro-tag">Changes 抽屉</span></li>"#,
                    render_icon_svg(IconId::ToolEdit, 16, DotSemantic::Normal),
                    file_count,
                    escape_html(net_delta_label)
                ));
            }
            PresentItem::Markdown { title, content } => {
                let head = match title {
                    Some(t) if !t.trim().is_empty() => {
                        format!(r#"<div class="inline-md-head"><strong style="color:#ffffff;">{}</strong></div>"#, escape_html(t))
                    }
                    _ => String::new(),
                };
                blocks.push(format!(
                    r#"<section class="inline-md-box">{head}<div>{}</div></section>"#,
                    render_safe_markdown_html(content)
                ));
            }
            PresentItem::Mermaid { title, code } => {
                let fenced = format!("```mermaid\n{code}\n```");
                let head = title
                    .as_deref()
                    .map(|t| format!(r#"<div class="inline-md-head"><strong>{}</strong></div>"#, escape_html(t)))
                    .unwrap_or_default();
                blocks.push(format!(
                    r#"<section class="inline-md-box">{head}{}</section>"#,
                    render_safe_markdown_html(&fenced)
                ));
            }
            PresentItem::Table {
                caption,
                headers,
                rows,
                status_col_idx,
            } => {
                blocks.push(render_hairline_table(
                    caption.as_deref(),
                    headers,
                    rows,
                    *status_col_idx,
                ));
            }
        }
    }

    if !images.is_empty() {
        out.push_str(r#"<div class="photo-grid-2">"#);
        for (src_raw, cap) in images {
            let resolved_src = if is_direct_media_src(src_raw) {
                src_raw.to_string()
            } else {
                build_raw_media_url(daemon_base_url, src_raw)
            };
            let tag_text = cap.unwrap_or_else(|| display_basename(src_raw));
            out.push_str(&format!(
                r#"<div class="photo-tile" data-open-media="{}"><img src="{}" alt="{}" /><span class="photo-tile-tag">{}</span></div>"#,
                escape_html(src_raw),
                escape_html(&resolved_src),
                escape_html(tag_text),
                escape_html(tag_text)
            ));
        }
        out.push_str("</div>");
    }

    if !deep_links.is_empty() {
        out.push_str(r#"<ul class="deliverable-links">"#);
        for li in deep_links {
            out.push_str(&li);
        }
        out.push_str("</ul>");
    }

    for blk in blocks {
        out.push_str(&blk);
    }

    out
}

/// Renders a borderless hairline table with optional green-dot status column accent.
pub fn render_hairline_table(
    caption: Option<&str>,
    headers: &[String],
    rows: &[Vec<String>],
    status_col_idx: Option<usize>,
) -> String {
    let spec = PresentDeliverableSpec::HairlineTable {
        caption,
        headers,
        rows,
        status_col_idx,
    };
    let rendered = ui_v2_present_deliverable_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PresentDeliverableReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_hairline_table(
    caption: Option<&str>,
    headers: &[String],
    rows: &[Vec<String>],
    status_col_idx: Option<usize>,
) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    if let Some(cap) = caption.filter(|c| !c.trim().is_empty()) {
        out.push_str(&format!(r#"<h2 class="ai-h2">{}</h2>"#, escape_html(cap)));
    }
    out.push_str(r#"<table class="hairline-table"><thead><tr>"#);
    for h in headers {
        out.push_str(&format!("<th>{}</th>", escape_html(h)));
    }
    out.push_str("</tr></thead><tbody>");
    for row in rows {
        out.push_str("<tr>");
        for (idx, _) in headers.iter().enumerate() {
            let cell = row.get(idx).map(String::as_str).unwrap_or("");
            if status_col_idx == Some(idx) {
                out.push_str(&format!(
                    r#"<td><span style="display:inline-flex;align-items:center;gap:5px;">{}<span>{}</span></span></td>"#,
                    render_status_dot(DotSemantic::Normal),
                    escape_html(cell)
                ));
            } else {
                out.push_str(&format!("<td>{}</td>", escape_html(cell)));
            }
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table>");
    out
}

/// Renders a file Unified Diff card with green (`+`) and red (`-`) `5px` semantic micro-dots.
pub fn render_unified_diff_card(file_path: &str, stats_label: &str, diff_text: &str) -> String {
    let spec = PresentDeliverableSpec::UnifiedDiff {
        file_path,
        stats_label,
        diff_text,
    };
    let rendered = ui_v2_present_deliverable_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PresentDeliverableReq(&spec))
        .unwrap_or_default();
    rendered
}

fn emit_unified_diff_card(file_path: &str, stats_label: &str, diff_text: &str) -> String {
    let lines = parse_unified_diff(diff_text);
    let mut body = String::with_capacity(diff_text.len() + 256);
    for line in lines {
        if line.kind == DiffLineKind::MetaHeader {
            continue;
        }
        let color = match line.kind {
            DiffLineKind::Added => "#ffffff",
            DiffLineKind::Removed => "#8a8a8a",
            DiffLineKind::HunkHeader => "#737373",
            DiffLineKind::Context | DiffLineKind::MetaHeader => "#cfcfcf",
        };
        let dot_part = match line.dot {
            DotSemantic::Normal | DotSemantic::Abnormal => render_status_dot(line.dot),
            DotSemantic::None => String::new(),
        };
        body.push_str(&format!(
            r#"<div style="color:{color};display:flex;align-items:center;gap:6px;">{dot_part}<span>{}</span></div>"#,
            escape_html(&line.content)
        ));
    }
    format!(
        r#"<div class="group-box"><div class="group-item is-static"><strong>{}</strong><span style="color:#a0a0a0;font-size:12px;">{}</span></div><div style="padding:10px 14px;font-family:var(--mono);font-size:11.5px;line-height:1.6;background:#0c0c0c;">{body}</div></div>"#,
        escape_html(file_path),
        escape_html(stats_label)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_gallery_deep_links_hairline_table_and_diff_card_hiding_host_paths() {
        let items = vec![
            PresentItem::Image {
                path_or_url: "/Volumes/extension/out/shot_01.jpg".into(),
                caption: Some("样张 01".into()),
            },
            PresentItem::MarkdownFile {
                path: "/Volumes/extension/docs/SPEC.md".into(),
                label: None,
            },
            PresentItem::ChangesDiff {
                file_count: 19,
                net_delta_label: "+3433 / -1".into(),
            },
            PresentItem::Table {
                caption: Some("门禁结果".into()),
                headers: vec!["模块".into(), "状态".into()],
                rows: vec![vec!["ha-ui".into(), "20 passed".into()]],
                status_col_idx: Some(1),
            },
        ];
        let html = render_present_deck_html("", &items);
        assert!(html.contains("/api/query/fs/raw?path=/Volumes/extension/out/shot_01.jpg"));
        assert!(html.contains(">SPEC.md</button>"));
        assert!(html.contains("19 个文件变更集 Diff"));
        assert!(html.contains("20 passed"));

        let diff_card = render_unified_diff_card("crates/ha-ui/src/lib.rs", "+2 / -1", "-old\n+new");
        assert!(diff_card.contains("status-dot is-prob"));
        assert!(diff_card.contains("status-dot is-ok"));
    }
}
