//! Tier-1 Shared Micro-Chip `MC06 PresentDeliverableChip` (`O01 + O02 + O10`).

// @chip:circuit-pure
//!
//! Single declarative presentation micro-chip aligned 1:1 with backend `PRESENT_KIND_TABLE`
//! (`html_file`, `html`, `markdown_file`, `markdown`, `image`, `table`, `mermaid`, `file`, `link`)
//! plus Unified Diff (`ChangesDiff`), unifying `present-renderer.js`, `deliverable-renderer.js`,
//! and `changes-modal.js` while hiding host `/Volumes/...` paths via `/api/query/fs/raw`.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::status_semantic::render_status_dot;
use crate::ops::{
    build_raw_media_url, display_basename, escape_html, is_direct_media_src, parse_unified_diff,
    render_safe_markdown_html, ui_l0_dom_projection, ui_l0_view_guard, DiffLineKind,
    UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::mux;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PresentDeliverableKind {
    Deck,
    HairlineTable,
    UnifiedDiff,
}

pub struct PresentDeliverableSpec<'a> {
    kind: PresentDeliverableKind,
    daemon_base_url: &'a str,
    items: &'a [PresentItem],
    caption: Option<&'a str>,
    headers: &'a [String],
    rows: &'a [Vec<String>],
    status_col_idx: Option<usize>,
    file_path: &'a str,
    stats_label: &'a str,
    diff_text: &'a str,
}

impl<'a> PresentDeliverableSpec<'a> {
    fn deck(daemon_base_url: &'a str, items: &'a [PresentItem]) -> Self {
        Self {
            kind: PresentDeliverableKind::Deck,
            daemon_base_url,
            items,
            caption: None,
            headers: &[],
            rows: &[],
            status_col_idx: None,
            file_path: "",
            stats_label: "",
            diff_text: "",
        }
    }

    fn hairline_table(
        caption: Option<&'a str>,
        headers: &'a [String],
        rows: &'a [Vec<String>],
        status_col_idx: Option<usize>,
    ) -> Self {
        Self {
            kind: PresentDeliverableKind::HairlineTable,
            daemon_base_url: "",
            items: &[],
            caption,
            headers,
            rows,
            status_col_idx,
            file_path: "",
            stats_label: "",
            diff_text: "",
        }
    }

    fn unified_diff(file_path: &'a str, stats_label: &'a str, diff_text: &'a str) -> Self {
        Self {
            kind: PresentDeliverableKind::UnifiedDiff,
            daemon_base_url: "",
            items: &[],
            caption: None,
            headers: &[],
            rows: &[],
            status_col_idx: None,
            file_path,
            stats_label,
            diff_text,
        }
    }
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
        let spec = req.0;
        Ok(mux::priority_mux_lazy(
            spec,
            [
                (spec.kind == PresentDeliverableKind::Deck, |s| {
                    emit_present_deck_html(s.daemon_base_url, s.items)
                }),
                (
                    spec.kind == PresentDeliverableKind::HairlineTable,
                    |s| emit_hairline_table(s.caption, s.headers, s.rows, s.status_col_idx),
                ),
            ],
            |s| emit_unified_diff_card(s.file_path, s.stats_label, s.diff_text),
        ))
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

/// Renders a batch of `PresentItem` entries: groups adjacent `Image` items into a 2-column
/// native borderless photo gallery (`.photo-grid-2`), file/diff links into `.deliverable-links`,
/// and tables/markdown/mermaid inline.
pub fn render_present_deck_html(daemon_base_url: &str, items: &[PresentItem]) -> String {
    let spec = PresentDeliverableSpec::deck(daemon_base_url, items);
    let out = ui_v2_present_deliverable_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PresentDeliverableReq(&spec))
        .unwrap_or_default();
    out
}

struct PresentBuckets {
    images: Vec<(String, Option<String>)>,
    deep_links: Vec<String>,
    blocks: Vec<String>,
}

fn json_string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn json_opt_string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn json_string_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn json_string_rows(value: &Value, key: &str) -> Vec<Vec<String>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|row| {
            row.as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .collect()
}

fn push_present_link(
    buckets: &mut PresentBuckets,
    icon: IconId,
    attr: &str,
    raw: &str,
    name: &str,
    tag: &str,
) {
    buckets.deep_links.push(format!(
        r#"<li>{}<button type="button" class="dotted-btn" {attr}="{}">{}</button><span class="kind-micro-tag">{tag}</span></li>"#,
        render_icon_svg(icon, 16, DotSemantic::None),
        escape_html(raw),
        escape_html(name)
    ));
}

fn present_image_item((value, buckets): (&Value, &mut PresentBuckets)) {
    buckets.images.push((
        json_string(value, "path_or_url"),
        json_opt_string(value, "caption"),
    ));
}

fn present_markdown_file_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let path = json_string(value, "path");
    let name =
        json_opt_string(value, "label").unwrap_or_else(|| display_basename(&path).to_string());
    let path_esc = escape_html(&path);
    let name_esc = escape_html(&name);
    buckets.deep_links.push(format!(
        r#"<li>{}<button type="button" class="dotted-btn" data-open-md="{path_esc}" data-open-doc-path="{path_esc}">{name_esc}</button><button type="button" class="deliv-mini-btn" data-inline-md-toggle="{path_esc}">页内展开 ▾</button><button type="button" class="deliv-mini-btn" data-system-open-path="{path_esc}">系统打开</button></li>"#,
        render_icon_svg(IconId::DelivMd, 16, DotSemantic::None),
    ));
    buckets.blocks.push(format!(
        r#"<div class="ha-inline-md-body md-prose" data-inline-md-box="{path_esc}" hidden></div>"#
    ));
}

fn present_html_file_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let path = json_string(value, "path");
    let name =
        json_opt_string(value, "label").unwrap_or_else(|| display_basename(&path).to_string());
    let raw_url = build_raw_media_url("", &path);
    let path_esc = escape_html(&path);
    let name_esc = escape_html(&name);
    let url_esc = escape_html(&raw_url);
    buckets.deep_links.push(format!(
        r#"<li data-html-deliverable="{path_esc}">{}<button type="button" class="dotted-btn" data-open-html="{path_esc}">{name_esc}</button><button type="button" class="deliv-mini-btn" data-html-file-toggle="{path_esc}" data-html-raw-url="{url_esc}">页内渲染 ▾</button><a class="deliv-mini-btn" href="{url_esc}" data-open-html-ext="{url_esc}" target="_blank" rel="noopener">新窗口打开 ↗</a></li>"#,
        render_icon_svg(IconId::ToolBrowser, 16, DotSemantic::None),
    ));
    buckets.blocks.push(format!(
        r#"<div class="ha-inline-html-body" data-inline-html-box="{path_esc}" hidden></div>"#
    ));
}

fn present_html_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let name = json_opt_string(value, "title").unwrap_or_else(|| "内联交互预览".to_string());
    let snippet = json_string(value, "html_snippet");
    let fenced = format!("```html\n{snippet}\n```");
    buckets.deep_links.push(format!(
        r#"<li>{}<button type="button" class="dotted-btn" data-open-inline-html="1">{}</button><span class="kind-micro-tag">HTML 预览</span></li>"#,
        render_icon_svg(IconId::ToolBrowser, 16, DotSemantic::None),
        escape_html(&name)
    ));
    mux::mux2_lazy(
        snippet.trim().is_empty(),
        &mut buckets.blocks,
        |_| (),
        |blocks| blocks.push(render_safe_markdown_html(&fenced)),
    );
}

fn present_file_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let path = json_string(value, "path");
    let name =
        json_opt_string(value, "label").unwrap_or_else(|| display_basename(&path).to_string());
    let path_esc = escape_html(&path);
    let name_esc = escape_html(&name);
    buckets.deep_links.push(format!(
        r#"<li>{}<button type="button" class="dotted-btn" data-open-raw-file="{path_esc}">{name_esc}</button><button type="button" class="deliv-mini-btn" data-system-open-path="{path_esc}">系统打开</button><button type="button" class="deliv-mini-btn" data-mobile-push-path="{path_esc}">发到手机</button></li>"#,
        render_icon_svg(IconId::ActFolder, 16, DotSemantic::None),
    ));
}

fn present_link_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let url = json_string(value, "url");
    let name = json_opt_string(value, "label").unwrap_or_else(|| url.clone());
    push_present_link(
        buckets,
        IconId::ActShare,
        "data-open-ext-url",
        &url,
        &name,
        "外部链接",
    );
}

fn present_changes_diff_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let file_count = value
        .get("file_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let net_delta_label = json_string(value, "net_delta_label");
    buckets.deep_links.push(format!(
        r#"<li>{}<button type="button" class="dotted-btn" data-open-diff="1">查看本次 {} 个文件变更集 Diff ({})</button><span class="kind-micro-tag">Changes 抽屉</span></li>"#,
        render_icon_svg(IconId::ToolEdit, 16, DotSemantic::Normal),
        file_count,
        escape_html(&net_delta_label)
    ));
}

fn present_markdown_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let head = json_opt_string(value, "title")
        .filter(|t| !t.trim().is_empty())
        .map(|t| {
            format!(
                r#"<div class="inline-md-head"><strong style="color:var(--text);">{}</strong></div>"#,
                escape_html(&t)
            )
        })
        .unwrap_or_default();
    let content = json_string(value, "content");
    buckets.blocks.push(format!(
        r#"<section class="inline-md-box">{head}<div>{}</div></section>"#,
        render_safe_markdown_html(&content)
    ));
}

fn present_mermaid_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let code = json_string(value, "code");
    let fenced = format!("```mermaid\n{code}\n```");
    let head = json_opt_string(value, "title")
        .map(|t| {
            format!(
                r#"<div class="inline-md-head"><strong>{}</strong></div>"#,
                escape_html(&t)
            )
        })
        .unwrap_or_default();
    buckets.blocks.push(format!(
        r#"<section class="inline-md-box">{head}{}</section>"#,
        render_safe_markdown_html(&fenced)
    ));
}

fn present_table_item((value, buckets): (&Value, &mut PresentBuckets)) {
    let caption = json_opt_string(value, "caption");
    let headers = json_string_list(value, "headers");
    let rows = json_string_rows(value, "rows");
    let status_col_idx = value
        .get("status_col_idx")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    buckets.blocks.push(render_hairline_table(
        caption.as_deref(),
        &headers,
        &rows,
        status_col_idx,
    ));
}

fn emit_present_deck_html(daemon_base_url: &str, items: &[PresentItem]) -> String {
    mux::mux2_lazy(
        items.is_empty(),
        (daemon_base_url, items),
        |_| String::new(),
        |(daemon_base_url, items)| emit_present_deck_html_non_empty(daemon_base_url, items),
    )
}

fn emit_present_deck_html_non_empty(daemon_base_url: &str, items: &[PresentItem]) -> String {
    let mut buckets = PresentBuckets {
        images: Vec::new(),
        deep_links: Vec::new(),
        blocks: Vec::new(),
    };
    for item in items {
        let value = serde_json::to_value(item).unwrap_or(Value::Null);
        let kind = value.get("kind").and_then(Value::as_str).unwrap_or("");
        mux::priority_mux_lazy(
            (&value, &mut buckets),
            [
                (kind == "image", present_image_item),
                (kind == "markdown_file", present_markdown_file_item),
                (kind == "html_file", present_html_file_item),
                (kind == "html", present_html_item),
                (kind == "file", present_file_item),
                (kind == "link", present_link_item),
                (kind == "changes_diff", present_changes_diff_item),
                (kind == "markdown", present_markdown_item),
                (kind == "mermaid", present_mermaid_item),
                (kind == "table", present_table_item),
            ],
            |_| (),
        );
    }

    let mut out = String::with_capacity(items.len() * 320);
    let images_html = mux::mux2_lazy(
        buckets.images.is_empty(),
        &buckets.images,
        |_| String::new(),
        |images| {
            let mut html = String::from(r#"<div class="photo-grid-2">"#);
            for (src_raw, cap) in images {
                let resolved_src = mux::mux2_owned(
                    is_direct_media_src(src_raw),
                    src_raw.to_string(),
                    build_raw_media_url(daemon_base_url, src_raw),
                );
                let tag_text = cap
                    .as_deref()
                    .unwrap_or_else(|| display_basename(src_raw));
                let raw_esc = escape_html(src_raw);
                let res_esc = escape_html(&resolved_src);
                let tag_esc = escape_html(tag_text);
                html.push_str(&format!(
                    r#"<div class="photo-tile" data-open-media="{raw_esc}" data-lightbox-src="{res_esc}" data-lightbox-title="{tag_esc}" data-lightbox-raw="{raw_esc}"><img src="{res_esc}" alt="{tag_esc}" loading="lazy" /><span class="photo-tile-tag">{tag_esc}</span></div>"#,
                ));
            }
            html.push_str("</div>");
            html
        },
    );
    out.push_str(&images_html);

    let links_html = mux::mux2_lazy(
        buckets.deep_links.is_empty(),
        &buckets.deep_links,
        |_| String::new(),
        |deep_links| {
            let mut html = String::from(r#"<ul class="deliverable-links">"#);
            for li in deep_links {
                html.push_str(li);
            }
            html.push_str("</ul>");
            html
        },
    );
    out.push_str(&links_html);

    for blk in &buckets.blocks {
        out.push_str(blk);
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
    let spec = PresentDeliverableSpec::hairline_table(caption, headers, rows, status_col_idx);
    let out = ui_v2_present_deliverable_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PresentDeliverableReq(&spec))
        .unwrap_or_default();
    out
}

fn emit_hairline_table(
    caption: Option<&str>,
    headers: &[String],
    rows: &[Vec<String>],
    status_col_idx: Option<usize>,
) -> String {
    mux::mux2_lazy(
        headers.is_empty(),
        (caption, headers, rows, status_col_idx),
        |_| String::new(),
        |(caption, headers, rows, status_col_idx)| {
            let mut out = String::new();
            out.extend(caption.filter(|c| !c.trim().is_empty()).map(|cap| {
                format!(r#"<h2 class="ai-h2">{}</h2>"#, escape_html(cap))
            }));
            out.push_str(r#"<table class="hairline-table"><thead><tr>"#);
            for h in headers {
                out.push_str(&format!("<th>{}</th>", escape_html(h)));
            }
            out.push_str("</tr></thead><tbody>");
            for row in rows {
                out.push_str("<tr>");
                for (idx, _) in headers.iter().enumerate() {
                    let cell = row.get(idx).map(String::as_str).unwrap_or("");
                    out.push_str(&mux::mux2_owned(
                        status_col_idx == Some(idx),
                        format!(
                            r#"<td><span style="display:inline-flex;align-items:center;gap:5px;">{}<span>{}</span></span></td>"#,
                            render_status_dot(DotSemantic::Normal),
                            escape_html(cell)
                        ),
                        format!("<td>{}</td>", escape_html(cell)),
                    ));
                }
                out.push_str("</tr>");
            }
            out.push_str("</tbody></table>");
            out
        },
    )
}

/// Renders a file Unified Diff card with green (`+`) and red (`-`) `5px` semantic micro-dots.
pub fn render_unified_diff_card(file_path: &str, stats_label: &str, diff_text: &str) -> String {
    let spec = PresentDeliverableSpec::unified_diff(file_path, stats_label, diff_text);
    let out = ui_v2_present_deliverable_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, PresentDeliverableReq(&spec))
        .unwrap_or_default();
    out
}

fn emit_unified_diff_card(file_path: &str, stats_label: &str, diff_text: &str) -> String {
    let lines = parse_unified_diff(diff_text);
    let mut body = String::with_capacity(diff_text.len() + 256);
    for line in lines {
        body.push_str(&mux::mux2_lazy(
            line.kind == DiffLineKind::MetaHeader,
            &line,
            |_| String::new(),
            |line| {
                let color = mux::mux2(
                    line.kind == DiffLineKind::Added,
                    "var(--text)",
                    mux::mux2(
                        line.kind == DiffLineKind::Removed,
                        "var(--text-muted)",
                        mux::mux2(
                            line.kind == DiffLineKind::HunkHeader,
                            "var(--text)",
                            "var(--text)",
                        ),
                    ),
                );
                let dot_part = mux::mux2_owned(
                    line.dot == DotSemantic::None,
                    String::new(),
                    render_status_dot(line.dot),
                );
                format!(
                    r#"<div style="color:{color};display:flex;align-items:center;gap:6px;">{dot_part}<span>{}</span></div>"#,
                    escape_html(&line.content)
                )
            },
        ));
    }
    format!(
        r#"<div class="group-box"><div class="group-item is-static"><strong>{}</strong><span style="color:var(--text-muted);font-size:12px;">{}</span></div><div style="padding:10px 14px;font-family:var(--mono);font-size:11.5px;line-height:1.6;background:var(--bg);">{body}</div></div>"#,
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

        let diff_card =
            render_unified_diff_card("crates/ha-ui/src/lib.rs", "+2 / -1", "-old\n+new");
        assert!(diff_card.contains("status-dot is-prob"));
        assert!(diff_card.contains("status-dot is-ok"));
    }
}
