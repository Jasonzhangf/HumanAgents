//! Pure zero-IO operator owning the single declarative presentation capability table
//! (`PRESENT_KIND_TABLE` & `PRESENT_EXT_KIND_TABLE`), validation, extension inference,
//! and structured normalization for both `user.present` (alias `present`) and `user.reply`.

use serde::{Deserialize, Serialize};
use pipeline_runtime::operators::{lut, parse_gate};

/// Canonical presentation kinds supported natively by the HumanAgent session UI.
pub const SUPPORTED_PRESENT_KINDS: &[&str] = &[
    "html_file",
    "html",
    "markdown_file",
    "markdown",
    "image",
    "table",
    "mermaid",
    "file",
    "link",
];

#[derive(Debug, Clone, Copy)]
struct PresentKindRule {
    aliases: &'static [&'static str],
    requires_existing_file: bool,
    normalize: fn(&mut PresentNormalizeInputs<'_>, &mut PresentedItem) -> Result<(), String>,
    format_fallback: fn(&PresentedItem) -> String,
}

// @table:protocols object=PresentKindRule module=user_reply_op dir=spec
const PRESENT_KIND_TABLE: &[(&str, PresentKindRule)] = &[
    (
        "html_file",
        PresentKindRule {
            aliases: &["html_file", "htmlfile", "htmlpath", "html-file"],
            requires_existing_file: true,
            normalize: normalize_file_item,
            format_fallback: format_fallback_file,
        },
    ),
    (
        "html",
        PresentKindRule {
            aliases: &["html", "html_inline", "inline_html", "html-inline"],
            requires_existing_file: false,
            normalize: normalize_html_item,
            format_fallback: format_fallback_html,
        },
    ),
    (
        "markdown_file",
        PresentKindRule {
            aliases: &["markdown_file", "md_file", "markdownpath", "md-file", "markdown-file"],
            requires_existing_file: true,
            normalize: normalize_file_item,
            format_fallback: format_fallback_file,
        },
    ),
    (
        "markdown",
        PresentKindRule {
            aliases: &["markdown", "md", "text"],
            requires_existing_file: false,
            normalize: normalize_markdown_item,
            format_fallback: format_fallback_markdown,
        },
    ),
    (
        "image",
        PresentKindRule {
            aliases: &["image", "img"],
            requires_existing_file: true,
            normalize: normalize_image_item,
            format_fallback: format_fallback_image,
        },
    ),
    (
        "table",
        PresentKindRule {
            aliases: &["table", "grid"],
            requires_existing_file: false,
            normalize: normalize_table_item,
            format_fallback: format_fallback_table,
        },
    ),
    (
        "mermaid",
        PresentKindRule {
            aliases: &["mermaid", "diagram"],
            requires_existing_file: false,
            normalize: normalize_mermaid_item,
            format_fallback: format_fallback_mermaid,
        },
    ),
    (
        "file",
        PresentKindRule {
            aliases: &["file", "artifact"],
            requires_existing_file: true,
            normalize: normalize_file_item,
            format_fallback: format_fallback_file,
        },
    ),
    (
        "link",
        PresentKindRule {
            aliases: &["link", "url"],
            requires_existing_file: false,
            normalize: normalize_link_item,
            format_fallback: format_fallback_link,
        },
    ),
];

// @table:protocols object=PresentExtKindRule module=user_reply_op dir=in
const PRESENT_EXT_KIND_TABLE: &[(&str, &str)] = &[
    ("html", "html_file"),
    ("htm", "html_file"),
    ("md", "markdown_file"),
    ("markdown", "markdown_file"),
    ("png", "image"),
    ("jpg", "image"),
    ("jpeg", "image"),
    ("webp", "image"),
    ("gif", "image"),
    ("svg", "image"),
    ("avif", "image"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserReplyTableSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserReplyFileSpec {
    pub label: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserReplyPresentationInput {
    pub title: Option<String>,
    pub message: Option<String>,
    pub table: Option<UserReplyTableSpec>,
    pub html_path: Option<String>,
    pub markdown_path: Option<String>,
    pub html: Option<String>,
    pub url: Option<String>,
    pub mermaid: Option<String>,
    pub files: Vec<UserReplyFileSpec>,
    pub images: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawPresentItemInput {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub label: Option<String>,
    pub description: Option<String>,
    pub caption: Option<String>,
    pub path: Option<String>,
    pub html: Option<String>,
    pub content: Option<String>,
    pub code: Option<String>,
    pub url: Option<String>,
    pub table: Option<UserReplyTableSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresentedItem {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Vec<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedPresentBatch {
    pub prose_text: String,
    pub fallback_text: String,
    pub hide_fallback_content: bool,
    pub items: Vec<PresentedItem>,
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<&str> {
    parse_gate::first_non_empty(&[opt])
}

fn escape_gfm_cell(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('|', "\\|")
        .replace('\n', "<br>")
        .trim()
        .to_string()
}

fn file_basename(path: &str) -> &str {
    let clean = path.trim().trim_end_matches('/');
    clean
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(clean)
}

fn file_ext_lower(path: &str) -> String {
    let clean = path
        .trim()
        .split('?')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("");
    let base = file_basename(clean);
    base.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_loopback_preview_url(url: &str) -> bool {
    let trimmed = url.trim();
    let Some((_, rest)) = trimmed.split_once("://") else {
        return false;
    };
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();
    host == "localhost"
        || host == "0.0.0.0"
        || host == "::1"
        || host == "127.0.0.1"
        || host.starts_with("127.")
        || host.ends_with(".localhost")
}

fn validate_remote_http_url(url: &str) -> Result<String, String> {
    let clean = url.trim();
    let lower = clean.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("user.present / user.reply 的 url 仅支持 http:// 或 https:// 链接。".to_string());
    }
    if is_loopback_preview_url(clean) {
        return Err("user.reply 的 url 禁止使用本机回环地址（localhost / 127.0.0.1 / 0.0.0.0），手机端与远端浏览器无法访问。静态 HTML 请改传 htmlPath（或 html），Markdown 请传 markdownPath / files，框架会自动提供跨端预览；若确需动态服务，请提供局域网或 Tailscale 可达地址。".to_string());
    }
    Ok(clean.to_string())
}

pub fn present_kind_requires_existing_file(kind: &str) -> bool {
    lut::lookup_value(PRESENT_KIND_TABLE, &kind)
        .expect("PRESENT_KIND_TABLE is mutually exclusive")
        .is_some_and(|rule| rule.requires_existing_file)
}

/// Resolves a canonical presentation `kind` from `PRESENT_KIND_TABLE` or infers it from
/// `path_hint` extension (`PRESENT_EXT_KIND_TABLE`) / provided payload fields.
pub fn resolve_present_kind(
    raw_kind: Option<&str>,
    path_hint: Option<&str>,
    has_html: bool,
    has_table: bool,
    has_mermaid: bool,
    has_url: bool,
    has_content: bool,
) -> Result<&'static str, String> {
    if let Some(k) = non_empty_trimmed(raw_kind) {
        let lower = k.to_ascii_lowercase();
        let matched = appsdk_table_engine::find_rule(PRESENT_KIND_TABLE, |(_, rule)| {
            rule.aliases.contains(&lower.as_str())
        })
        .expect("PRESENT_KIND_TABLE aliases are mutually exclusive");
        if let Some(&(kind, _)) = matched {
            return Ok(kind);
        }
        return Err(format!(
            "不支持的呈现类型 '{k}'。支持的类型：{}",
            SUPPORTED_PRESENT_KINDS.join("、")
        ));
    }
    if let Some(p) = non_empty_trimmed(path_hint) {
        let ext = file_ext_lower(p);
        let matched = lut::lookup_value(PRESENT_EXT_KIND_TABLE, &ext.as_str())
            .expect("PRESENT_EXT_KIND_TABLE extensions are mutually exclusive");
        return Ok(matched.unwrap_or("file"));
    }
    if has_html {
        return Ok("html");
    }
    if has_table {
        return Ok("table");
    }
    if has_mermaid {
        return Ok("mermaid");
    }
    if has_url {
        return Ok("link");
    }
    if has_content {
        return Ok("markdown");
    }
    Err(format!(
        "呈现项缺少可识别的内容字段或 kind。支持的类型：{}",
        SUPPORTED_PRESENT_KINDS.join("、")
    ))
}

fn format_gfm_table(spec: &UserReplyTableSpec) -> Result<String, String> {
    let headers: Vec<String> = spec
        .headers
        .iter()
        .map(|h| escape_gfm_cell(h))
        .collect();
    if headers.is_empty() || headers.iter().all(|h| h.is_empty()) {
        return Err("user.reply 的 table.headers 不能为空。".to_string());
    }
    let width = headers.len();
    let mut lines = Vec::with_capacity(spec.rows.len() + 3);
    if let Some(cap) = non_empty_trimmed(spec.caption.as_deref()) {
        lines.push(format!("**{cap}**"));
        lines.push(String::new());
    }
    lines.push(format!("| {} |", headers.join(" | ")));
    let sep = vec!["---"; width].join(" | ");
    lines.push(format!("| {sep} |"));
    for row in &spec.rows {
        let mut cells = Vec::with_capacity(width);
        for i in 0..width {
            let val = row.get(i).map(String::as_str).unwrap_or("");
            cells.push(escape_gfm_cell(val));
        }
        lines.push(format!("| {} |", cells.join(" | ")));
    }
    Ok(lines.join("\n"))
}

fn wrap_fenced_block(lang: &str, body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.starts_with("```") {
        trimmed.to_string()
    } else {
        format!("```{lang}\n{trimmed}\n```")
    }
}

fn format_file_link_line(path: &str, explicit_label: Option<&str>) -> String {
    let clean_path = path.trim();
    let label = non_empty_trimmed(explicit_label).unwrap_or_else(|| file_basename(clean_path));
    let safe_label = label.replace(['[', ']'], "");
    format!("[{safe_label}]({clean_path})")
}

struct PresentNormalizeInputs<'a> {
    path: Option<String>,
    html: Option<String>,
    content: Option<String>,
    code: Option<String>,
    url: Option<String>,
    table: Option<&'a UserReplyTableSpec>,
}

fn normalize_file_item(
    inputs: &mut PresentNormalizeInputs<'_>,
    out: &mut PresentedItem,
) -> Result<(), String> {
    let path = inputs
        .path
        .take()
        .ok_or_else(|| format!("呈现类型 '{}' 必须提供 path 字段。", out.kind))?;
    out.path = Some(path);
    Ok(())
}

fn normalize_html_item(
    inputs: &mut PresentNormalizeInputs<'_>,
    out: &mut PresentedItem,
) -> Result<(), String> {
    let html = inputs
        .html
        .take()
        .or_else(|| inputs.content.take())
        .ok_or_else(|| format!("呈现类型 '{}' 必须提供 html 字段。", out.kind))?;
    out.html = Some(html);
    Ok(())
}

fn normalize_markdown_item(
    inputs: &mut PresentNormalizeInputs<'_>,
    out: &mut PresentedItem,
) -> Result<(), String> {
    let content = inputs
        .content
        .take()
        .ok_or_else(|| format!("呈现类型 '{}' 必须提供 content 字段。", out.kind))?;
    out.content = Some(content);
    Ok(())
}

fn normalize_mermaid_item(
    inputs: &mut PresentNormalizeInputs<'_>,
    out: &mut PresentedItem,
) -> Result<(), String> {
    let code = inputs
        .code
        .take()
        .or_else(|| inputs.content.take())
        .ok_or_else(|| format!("呈现类型 '{}' 必须提供 code 字段。", out.kind))?;
    out.code = Some(code);
    Ok(())
}

fn normalize_image_item(
    inputs: &mut PresentNormalizeInputs<'_>,
    out: &mut PresentedItem,
) -> Result<(), String> {
    if let Some(path) = inputs.path.take() {
        out.path = Some(path);
    } else if let Some(url) = inputs.url.take() {
        out.url = Some(validate_remote_http_url(&url)?);
    } else {
        return Err(format!(
            "呈现类型 '{}' 必须提供 path 或可达 url 字段。",
            out.kind
        ));
    }
    Ok(())
}

fn normalize_table_item(
    inputs: &mut PresentNormalizeInputs<'_>,
    out: &mut PresentedItem,
) -> Result<(), String> {
    let spec = inputs.table.ok_or_else(|| {
        format!("呈现类型 '{}' 必须提供 headers 与 rows。", out.kind)
    })?;
    if spec.headers.is_empty() || spec.headers.iter().all(|h| h.trim().is_empty()) {
        return Err("user.reply 的 table.headers 不能为空。".to_string());
    }
    if out.caption.is_none() {
        out.caption = non_empty_trimmed(spec.caption.as_deref()).map(ToString::to_string);
    }
    out.headers = Some(spec.headers.clone());
    out.rows = Some(spec.rows.clone());
    Ok(())
}

fn normalize_link_item(
    inputs: &mut PresentNormalizeInputs<'_>,
    out: &mut PresentedItem,
) -> Result<(), String> {
    let url = inputs
        .url
        .take()
        .ok_or_else(|| format!("呈现类型 '{}' 必须提供 url 字段。", out.kind))?;
    out.url = Some(validate_remote_http_url(&url)?);
    Ok(())
}

fn format_fallback_file(item: &PresentedItem) -> String {
    let label = item.title.as_deref().or(item.label.as_deref());
    format_file_link_line(item.path.as_deref().unwrap_or(""), label)
}

fn format_fallback_image(item: &PresentedItem) -> String {
    let label = item.title.as_deref().or(item.label.as_deref());
    let target = item.path.as_deref().or(item.url.as_deref()).unwrap_or("");
    let img_label = non_empty_trimmed(label)
        .unwrap_or_else(|| file_basename(target))
        .replace(['[', ']'], "");
    format!("![{img_label}]({target})")
}

fn format_fallback_html(item: &PresentedItem) -> String {
    wrap_fenced_block("html", item.html.as_deref().unwrap_or(""))
}

fn format_fallback_markdown(item: &PresentedItem) -> String {
    item.content.clone().unwrap_or_default()
}

fn format_fallback_mermaid(item: &PresentedItem) -> String {
    wrap_fenced_block("mermaid", item.code.as_deref().unwrap_or(""))
}

fn format_fallback_table(item: &PresentedItem) -> String {
    let spec = UserReplyTableSpec {
        caption: item.caption.clone(),
        headers: item.headers.clone().unwrap_or_default(),
        rows: item.rows.clone().unwrap_or_default(),
    };
    format_gfm_table(&spec).unwrap_or_default()
}

fn format_fallback_link(item: &PresentedItem) -> String {
    let label = item.title.as_deref().or(item.label.as_deref());
    let url = item.url.as_deref().unwrap_or("");
    let text = non_empty_trimmed(label).unwrap_or("预览链接");
    format!("[{text}]({url})")
}

pub fn format_presented_item_fallback(item: &PresentedItem) -> String {
    lut::lookup_value(PRESENT_KIND_TABLE, &item.kind.as_str())
        .expect("PRESENT_KIND_TABLE kinds must be unique")
        .map_or_else(String::new, |rule| (rule.format_fallback)(item))
}

fn normalize_single_item(raw: &RawPresentItemInput) -> Result<PresentedItem, String> {
    let path_opt = non_empty_trimmed(raw.path.as_deref()).map(ToString::to_string);
    let html_opt = non_empty_trimmed(raw.html.as_deref()).map(ToString::to_string);
    let content_opt = non_empty_trimmed(raw.content.as_deref()).map(ToString::to_string);
    let code_opt = non_empty_trimmed(raw.code.as_deref()).map(ToString::to_string);
    let url_opt = non_empty_trimmed(raw.url.as_deref()).map(ToString::to_string);
    let title = non_empty_trimmed(raw.title.as_deref()).map(ToString::to_string);
    let label = non_empty_trimmed(raw.label.as_deref()).map(ToString::to_string);
    let description = non_empty_trimmed(raw.description.as_deref()).map(ToString::to_string);
    let caption = non_empty_trimmed(raw.caption.as_deref()).map(ToString::to_string);

    let kind = resolve_present_kind(
        raw.kind.as_deref(),
        path_opt.as_deref(),
        html_opt.is_some(),
        raw.table.is_some(),
        code_opt.is_some(),
        url_opt.is_some(),
        content_opt.is_some(),
    )?;

    let mut out = PresentedItem {
        kind: kind.to_string(),
        title,
        label,
        description,
        caption,
        path: None,
        html: None,
        content: None,
        code: None,
        url: None,
        headers: None,
        rows: None,
    };

    let mut inputs = PresentNormalizeInputs {
        path: path_opt,
        html: html_opt,
        content: content_opt,
        code: code_opt,
        url: url_opt,
        table: raw.table.as_ref(),
    };
    let rule = lut::lookup_value(PRESENT_KIND_TABLE, &kind)
        .expect("PRESENT_KIND_TABLE kinds must be unique")
        .expect("resolve_present_kind returns only canonical kinds");
    (rule.normalize)(&mut inputs, &mut out)?;

    Ok(out)
}

/// Normalizes a `user.present` call into validated structured items plus text fallbacks.
pub fn normalize_present_batch(
    title: Option<&str>,
    message: Option<&str>,
    raw_items: &[RawPresentItemInput],
) -> Result<NormalizedPresentBatch, String> {
    let mut prose_parts: Vec<String> = Vec::new();
    if let Some(t) = non_empty_trimmed(title) {
        prose_parts.push(format!("### {t}"));
    }
    if let Some(m) = non_empty_trimmed(message) {
        prose_parts.push(m.to_string());
    }
    let prose_text = prose_parts.join("\n\n");

    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        items.push(normalize_single_item(raw)?);
    }

    if prose_text.is_empty() && items.is_empty() {
        return Err(format!(
            "user.present 至少需要提供 items / files 或 title / message 中的一项。支持的类型：{}",
            SUPPORTED_PRESENT_KINDS.join("、")
        ));
    }

    let mut fallback_sections = prose_parts;
    for item in &items {
        let block = format_presented_item_fallback(item);
        if !block.is_empty() {
            fallback_sections.push(block);
        }
    }

    let hide_fallback_content = prose_text.is_empty() && !items.is_empty();
    Ok(NormalizedPresentBatch {
        prose_text,
        fallback_text: fallback_sections.join("\n\n"),
        hide_fallback_content,
        items,
    })
}

/// Converts a `user.reply` payload into the unified `NormalizedPresentBatch` representation
/// so both tools share one declarative presentation and rendering pipeline.
pub fn build_present_batch_from_user_reply(
    input: &UserReplyPresentationInput,
) -> Result<NormalizedPresentBatch, String> {
    let title = non_empty_trimmed(input.title.as_deref());
    let mut raw_items: Vec<RawPresentItemInput> = Vec::new();

    if let Some(ref table) = input.table {
        raw_items.push(RawPresentItemInput {
            kind: Some("table".to_string()),
            caption: table.caption.clone(),
            table: Some(table.clone()),
            ..Default::default()
        });
    }
    if let Some(mermaid) = non_empty_trimmed(input.mermaid.as_deref()) {
        raw_items.push(RawPresentItemInput {
            kind: Some("mermaid".to_string()),
            code: Some(mermaid.to_string()),
            ..Default::default()
        });
    }
    if let Some(html_path) = non_empty_trimmed(input.html_path.as_deref()) {
        raw_items.push(RawPresentItemInput {
            kind: Some("html_file".to_string()),
            title: title.map(ToString::to_string),
            path: Some(html_path.to_string()),
            ..Default::default()
        });
    }
    if let Some(md_path) = non_empty_trimmed(input.markdown_path.as_deref()) {
        raw_items.push(RawPresentItemInput {
            kind: Some("markdown_file".to_string()),
            title: title.map(ToString::to_string),
            path: Some(md_path.to_string()),
            ..Default::default()
        });
    }
    if let Some(html) = non_empty_trimmed(input.html.as_deref()) {
        raw_items.push(RawPresentItemInput {
            kind: Some("html".to_string()),
            title: title.map(ToString::to_string),
            html: Some(html.to_string()),
            ..Default::default()
        });
    }
    if let Some(url) = non_empty_trimmed(input.url.as_deref()) {
        raw_items.push(RawPresentItemInput {
            kind: Some("link".to_string()),
            label: Some("预览链接".to_string()),
            url: Some(url.to_string()),
            ..Default::default()
        });
    }
    for file in &input.files {
        let clean = file.path.trim();
        if !clean.is_empty() {
            raw_items.push(RawPresentItemInput {
                label: file.label.clone(),
                path: Some(clean.to_string()),
                ..Default::default()
            });
        }
    }
    for img in &input.images {
        let clean = img.trim();
        if !clean.is_empty() {
            raw_items.push(RawPresentItemInput {
                kind: Some("image".to_string()),
                path: Some(clean.to_string()),
                ..Default::default()
            });
        }
    }

    let has_prose = title.is_some() || non_empty_trimmed(input.message.as_deref()).is_some();
    if !has_prose && raw_items.is_empty() {
        return Err(
            "user.reply 至少需要提供 message、table、htmlPath、markdownPath、html、mermaid、url、files 或 images 中的一项。"
                .to_string(),
        );
    }

    normalize_present_batch(title, input.message.as_deref(), &raw_items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply_markdown(input: &UserReplyPresentationInput) -> Result<String, String> {
        Ok(build_present_batch_from_user_reply(input)?.fallback_text)
    }

    #[test]
    fn formats_plain_message_and_rejects_empty_payload() {
        let empty = UserReplyPresentationInput::default();
        assert!(reply_markdown(&empty).is_err());

        let img_only = UserReplyPresentationInput {
            images: vec!["/Users/fanzhang/Downloads/a.png".into(), "/Users/fanzhang/Downloads/b.jpg".into()],
            ..Default::default()
        };
        assert_eq!(
            reply_markdown(&img_only).unwrap(),
            "![a.png](/Users/fanzhang/Downloads/a.png)\n\n![b.jpg](/Users/fanzhang/Downloads/b.jpg)"
        );

        let plain = UserReplyPresentationInput {
            message: Some("已完成原型导出，请直接点击查看。".into()),
            ..Default::default()
        };
        assert_eq!(
            reply_markdown(&plain).unwrap(),
            "已完成原型导出，请直接点击查看。"
        );
    }

    #[test]
    fn formats_gfm_table_with_escaping_and_column_padding() {
        let input = UserReplyPresentationInput {
            title: Some("节点状态".into()),
            table: Some(UserReplyTableSpec {
                caption: Some("集群概览".into()),
                headers: vec!["节点".into(), "状态".into(), "备注".into()],
                rows: vec![
                    vec!["mac-studio".into(), "在线|健康".into(), "line1\nline2".into()],
                    vec!["node-2".into(), "待机".into()],
                ],
            }),
            ..Default::default()
        };
        let md = reply_markdown(&input).unwrap();
        assert!(md.starts_with("### 节点状态"));
        assert!(md.contains("**集群概览**"));
        assert!(md.contains("| 节点 | 状态 | 备注 |"));
        assert!(md.contains("| --- | --- | --- |"));
        assert!(md.contains("| mac-studio | 在线\\|健康 | line1<br>line2 |"));
        assert!(md.contains("| node-2 | 待机 |  |"));
    }

    #[test]
    fn rejects_empty_table_headers_and_non_http_urls() {
        let bad_table = UserReplyPresentationInput {
            table: Some(UserReplyTableSpec {
                caption: None,
                headers: vec![],
                rows: vec![],
            }),
            ..Default::default()
        };
        assert!(reply_markdown(&bad_table).is_err());

        let bad_url = UserReplyPresentationInput {
            url: Some("javascript:alert(1)".into()),
            ..Default::default()
        };
        assert!(reply_markdown(&bad_url).is_err());

        for loopback in [
            "http://127.0.0.1:8088/demo.html",
            "http://localhost:3000",
            "http://0.0.0.0:8080/index.html",
            "http://[::1]:5173/",
            "https://sub.localhost/page",
            "http://127.0.1.1:9000/",
        ] {
            let inp = UserReplyPresentationInput {
                url: Some(loopback.into()),
                ..Default::default()
            };
            let err = reply_markdown(&inp).unwrap_err();
            assert!(err.contains("禁止使用本机回环地址"), "expected loopback rejection for {loopback}: {err}");
        }

        for reachable in [
            "http://100.66.1.82:8088/demo.html",
            "http://192.168.0.3:8088/",
            "https://example.com/preview",
        ] {
            let inp = UserReplyPresentationInput {
                url: Some(reachable.into()),
                ..Default::default()
            };
            assert!(
                reply_markdown(&inp).unwrap().contains(reachable),
                "expected reachable URL to pass: {reachable}"
            );
        }
    }

    #[test]
    fn formats_html_path_inline_html_mermaid_and_files() {
        let input = UserReplyPresentationInput {
            title: Some("原型预览".into()),
            message: Some("静态页面已生成，无需后台服务。".into()),
            mermaid: Some("flowchart LR\n  A-->B".into()),
            html_path: Some("/Users/fanzhang/Downloads/demo.html".into()),
            markdown_path: Some("docs/spec.md".into()),
            html: Some("<div>hello</div>".into()),
            url: Some("https://example.com/preview".into()),
            files: vec![
                UserReplyFileSpec {
                    label: Some("完整报告".into()),
                    path: "docs/report.md".into(),
                },
                UserReplyFileSpec {
                    label: None,
                    path: "/Users/fanzhang/Downloads/out.pdf".into(),
                },
            ],
            ..Default::default()
        };
        let md = reply_markdown(&input).unwrap();
        assert!(md.contains("```mermaid\nflowchart LR\n  A-->B\n```"));
        assert!(md.contains("\n\n[原型预览](/Users/fanzhang/Downloads/demo.html)\n\n"));
        assert!(md.contains("\n\n[原型预览](docs/spec.md)\n\n"));
        assert!(md.contains("```html\n<div>hello</div>\n```"));
        assert!(md.contains("[预览链接](https://example.com/preview)"));
        assert!(md.contains("\n\n[完整报告](docs/report.md)\n\n"));
        assert!(md.ends_with("[out.pdf](/Users/fanzhang/Downloads/out.pdf)"));
    }

    #[test]
    fn does_not_double_wrap_fenced_blocks() {
        let input = UserReplyPresentationInput {
            mermaid: Some("```mermaid\ngraph TD\n  A-->B\n```".into()),
            html: Some("```html\n<p>ok</p>\n```".into()),
            ..Default::default()
        };
        let md = reply_markdown(&input).unwrap();
        assert_eq!(md.matches("```mermaid").count(), 1);
        assert_eq!(md.matches("```html").count(), 1);
    }

    #[test]
    fn present_table_covers_all_9_kinds_extension_inference_and_rejects_unknown_kind() {
        let raw_items = vec![
            RawPresentItemInput { path: Some("/tmp/demo.html".into()), ..Default::default() },
            RawPresentItemInput { kind: Some("html".into()), html: Some("<h1>Hi</h1>".into()), ..Default::default() },
            RawPresentItemInput { path: Some("docs/readme.md".into()), ..Default::default() },
            RawPresentItemInput { kind: Some("markdown".into()), content: Some("## Sec".into()), ..Default::default() },
            RawPresentItemInput { path: Some("shot.png".into()), ..Default::default() },
            RawPresentItemInput {
                kind: Some("table".into()),
                table: Some(UserReplyTableSpec {
                    caption: Some("Stats".into()),
                    headers: vec!["K".into(), "V".into()],
                    rows: vec![vec!["a".into(), "1".into()]],
                }),
                ..Default::default()
            },
            RawPresentItemInput { kind: Some("mermaid".into()), code: Some("graph TD\nA-->B".into()), ..Default::default() },
            RawPresentItemInput { path: Some("out.pdf".into()), description: Some("Report".into()), ..Default::default() },
            RawPresentItemInput { kind: Some("link".into()), url: Some("https://example.com".into()), label: Some("Site".into()), ..Default::default() },
        ];
        let batch = normalize_present_batch(None, None, &raw_items).unwrap();
        assert!(batch.hide_fallback_content);
        let kinds: Vec<&str> = batch.items.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(kinds, SUPPORTED_PRESENT_KINDS);
        assert!(present_kind_requires_existing_file("html_file"));
        assert!(present_kind_requires_existing_file("markdown_file"));
        assert!(present_kind_requires_existing_file("image"));
        assert!(present_kind_requires_existing_file("file"));
        assert!(!present_kind_requires_existing_file("html"));
        assert!(!present_kind_requires_existing_file("table"));
        assert!(!present_kind_requires_existing_file("link"));

        let err = normalize_present_batch(
            None,
            None,
            &[RawPresentItemInput {
                kind: Some("excel_macro".into()),
                ..Default::default()
            }],
        )
        .unwrap_err();
        assert!(err.contains("不支持的呈现类型"), "unexpected error: {err}");
        assert!(err.contains("html_file"));

        let loop_err = normalize_present_batch(
            None,
            None,
            &[RawPresentItemInput {
                kind: Some("link".into()),
                url: Some("http://127.0.0.1:8088/a.html".into()),
                ..Default::default()
            }],
        )
        .unwrap_err();
        assert!(loop_err.contains("禁止使用本机回环地址"));
    }
}
