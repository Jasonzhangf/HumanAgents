//! Pure zero-IO operator that formats structured `user.reply` / `user.update` presentation payloads
//! into clean Markdown rendered natively by the HumanAgent session UI (GFM tables, Mermaid diagrams,
//! standalone cross-platform deliverable cards for `.html` / files, inline HTML previews, and links).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserReplyTableSpec {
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

fn non_empty_trimmed(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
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

/// Formats structured user-facing content into canonical session Markdown.
/// Returns `Err` when the payload has no text, rich block, file, or image, or when a field is invalid.
pub fn format_user_reply_markdown(input: &UserReplyPresentationInput) -> Result<String, String> {
    let mut sections: Vec<String> = Vec::new();
    let title = non_empty_trimmed(input.title.as_deref());

    if let Some(t) = title {
        sections.push(format!("### {t}"));
    }
    if let Some(msg) = non_empty_trimmed(input.message.as_deref()) {
        sections.push(msg.to_string());
    }
    if let Some(ref table) = input.table {
        sections.push(format_gfm_table(table)?);
    }
    if let Some(mermaid) = non_empty_trimmed(input.mermaid.as_deref()) {
        sections.push(wrap_fenced_block("mermaid", mermaid));
    }
    if let Some(html_path) = non_empty_trimmed(input.html_path.as_deref()) {
        sections.push(format_file_link_line(html_path, title));
    }
    if let Some(md_path) = non_empty_trimmed(input.markdown_path.as_deref()) {
        sections.push(format_file_link_line(md_path, title));
    }
    if let Some(html) = non_empty_trimmed(input.html.as_deref()) {
        sections.push(wrap_fenced_block("html", html));
    }
    if let Some(url) = non_empty_trimmed(input.url.as_deref()) {
        let lower = url.to_ascii_lowercase();
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return Err("user.reply 的 url 仅支持 http:// 或 https:// 链接。".to_string());
        }
        if is_loopback_preview_url(url) {
            return Err("user.reply 的 url 禁止使用本机回环地址（localhost / 127.0.0.1 / 0.0.0.0），手机端与远端浏览器无法访问。静态 HTML 请改传 htmlPath（或 html），Markdown 请传 markdownPath / files，框架会自动提供跨端预览；若确需动态服务，请提供局域网或 Tailscale 可达地址。".to_string());
        }
        sections.push(format!("[预览链接]({url})"));
    }
    for file in &input.files {
        let clean = file.path.trim();
        if !clean.is_empty() {
            sections.push(format_file_link_line(clean, file.label.as_deref()));
        }
    }
    for img in &input.images {
        let clean = img.trim();
        if !clean.is_empty() {
            let label = file_basename(clean).replace(['[', ']'], "");
            sections.push(format!("![{label}]({clean})"));
        }
    }

    if sections.is_empty() {
        return Err(
            "user.reply 至少需要提供 message、table、htmlPath、markdownPath、html、mermaid、url、files 或 images 中的一项。"
                .to_string(),
        );
    }

    Ok(sections.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_plain_message_and_rejects_empty_payload() {
        let empty = UserReplyPresentationInput::default();
        assert!(format_user_reply_markdown(&empty).is_err());

        let img_only = UserReplyPresentationInput {
            images: vec!["/Users/fanzhang/Downloads/a.png".into(), "/Users/fanzhang/Downloads/b.jpg".into()],
            ..Default::default()
        };
        assert_eq!(
            format_user_reply_markdown(&img_only).unwrap(),
            "![a.png](/Users/fanzhang/Downloads/a.png)\n\n![b.jpg](/Users/fanzhang/Downloads/b.jpg)"
        );

        let plain = UserReplyPresentationInput {
            message: Some("已完成原型导出，请直接点击查看。".into()),
            ..Default::default()
        };
        assert_eq!(
            format_user_reply_markdown(&plain).unwrap(),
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
        let md = format_user_reply_markdown(&input).unwrap();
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
        assert!(format_user_reply_markdown(&bad_table).is_err());

        let bad_url = UserReplyPresentationInput {
            url: Some("javascript:alert(1)".into()),
            ..Default::default()
        };
        assert!(format_user_reply_markdown(&bad_url).is_err());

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
            let err = format_user_reply_markdown(&inp).unwrap_err();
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
                format_user_reply_markdown(&inp).unwrap().contains(reachable),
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
        let md = format_user_reply_markdown(&input).unwrap();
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
        let md = format_user_reply_markdown(&input).unwrap();
        assert_eq!(md.matches("```mermaid").count(), 1);
        assert_eq!(md.matches("```html").count(), 1);
    }
}
