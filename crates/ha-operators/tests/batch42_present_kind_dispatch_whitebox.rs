use ha_operators::user_reply_op::{
    format_presented_item_fallback, normalize_present_batch, present_kind_requires_existing_file,
    PresentedItem, RawPresentItemInput, UserReplyTableSpec,
};
use serde_json::{json, Value};

fn item(value: Value) -> PresentedItem {
    serde_json::from_value(value).expect("valid PresentedItem json")
}

#[test]
fn present_kind_fallback_dispatch_covers_all_canonical_kinds_and_unknown() {
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "html_file", "title": "Page", "path": "/repo/index.html"
        }))),
        "[Page](/repo/index.html)"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "markdown_file", "label": "Doc", "path": "docs/a.md"
        }))),
        "[Doc](docs/a.md)"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "file", "path": "out/report.pdf"
        }))),
        "[report.pdf](out/report.pdf)"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "image", "title": "Shot", "path": "shot.png"
        }))),
        "![Shot](shot.png)"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "html", "html": "<h1>Hi</h1>"
        }))),
        "```html\n<h1>Hi</h1>\n```"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "markdown", "content": "## Sec"
        }))),
        "## Sec"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "mermaid", "code": "graph TD\nA-->B"
        }))),
        "```mermaid\ngraph TD\nA-->B\n```"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "table",
            "caption": "Stats",
            "headers": ["K", "V"],
            "rows": [["a", "1"]]
        }))),
        "**Stats**\n\n| K | V |\n| --- | --- |\n| a | 1 |"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({
            "kind": "link", "label": "Site", "url": "https://example.com"
        }))),
        "[Site](https://example.com)"
    );
    assert_eq!(
        format_presented_item_fallback(&item(json!({ "kind": "excel_macro" }))),
        ""
    );
}

#[test]
fn present_kind_requires_existing_file_and_normalize_remain_stable() {
    for kind in ["html_file", "markdown_file", "image", "file"] {
        assert!(present_kind_requires_existing_file(kind), "{kind}");
    }
    for kind in ["html", "markdown", "table", "mermaid", "link"] {
        assert!(!present_kind_requires_existing_file(kind), "{kind}");
    }
    let batch = normalize_present_batch(
        None,
        None,
        &[
            RawPresentItemInput {
                kind: Some("table".into()),
                table: Some(UserReplyTableSpec {
                    caption: Some("Stats".into()),
                    headers: vec!["K".into(), "V".into()],
                    rows: vec![vec!["a".into(), "1".into()]],
                }),
                ..Default::default()
            },
            RawPresentItemInput {
                path: Some("shot.png".into()),
                ..Default::default()
            },
            RawPresentItemInput {
                kind: Some("link".into()),
                url: Some("https://example.com".into()),
                label: Some("Site".into()),
                ..Default::default()
            },
        ],
    )
    .unwrap();
    assert_eq!(batch.items.len(), 3);
    assert_eq!(batch.items[0].kind, "table");
    assert_eq!(batch.items[1].kind, "image");
    assert_eq!(batch.items[2].kind, "link");
    assert!(batch.fallback_text.contains("| K | V |"));
    assert!(batch.fallback_text.contains("![shot.png](shot.png)"));
    assert!(batch.fallback_text.contains("[Site](https://example.com)"));
}
