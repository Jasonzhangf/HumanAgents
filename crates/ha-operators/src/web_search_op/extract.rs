use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub const MAX_READABLE_CHARS: usize = 15_000;
pub const EGO_SEARCH_JSON_MARKER: &str = "__HA_SEARCH_JSON__";

/// OpenMinis-inspired semantic readable content extractor JS function for `page.evaluate(...)`.
pub const READABLE_EXTRACT_JS: &str = r#"() => {
  const candidateSelectors = [
    '#rso', '#search', '#b_results', '#results', '#content_left',
    'article', '[role="main"]', 'main', '.markdown-body',
    '.post-content', '.article-body', '.entry-content', '#content', '.content'
  ];
  let el = null;
  let source = 'document.body';
  for (const sel of candidateSelectors) {
    const found = document.querySelector(sel);
    if (found && window.getComputedStyle(found).display !== 'none' && ((found.innerText || '').trim().length > 80)) {
      el = found;
      source = sel;
      break;
    }
  }
  if (!el) {
    el = document.body;
  }
  const title = document.title || '';
  const rawText = (el && el.innerText ? el.innerText : '').replace(/\n{3,}/g, '\n\n').trim();
  const text = rawText.slice(0, 15000);
  const links = [];
  const seen = new Set();
  for (const a of (el ? el.querySelectorAll('a[href]') : [])) {
    const href = a.href || '';
    const label = (a.innerText || a.textContent || '').replace(/\s+/g, ' ').trim();
    if (!href || !href.startsWith('http') || label.length < 3 || seen.has(href)) continue;
    seen.add(href);
    links.push({ title: label.slice(0, 120), url: href });
    if (links.length >= 15) break;
  }
  return { title, url: location.href, text, source, links };
}"#;

/// Builds a single-invocation `ego-browser nodejs` script that navigates, waits for content,
/// extracts semantic readable text + links, and optionally closes the space on completion.
pub fn build_ego_search_script(
    space_name: &str,
    url: &str,
    wait_selector: Option<&str>,
    timeout_ms: u64,
    close_after: bool,
) -> String {
    let space_json = serde_json::to_string(space_name).unwrap_or_else(|_| "\"ha-search\"".into());
    let url_json = serde_json::to_string(url).unwrap_or_else(|_| "\"about:blank\"".into());
    let sel_json = serde_json::to_string(&wait_selector).unwrap_or_else(|_| "null".into());
    let timeout_clamped = timeout_ms.clamp(3_000, 60_000);
    let close_flag = if close_after { "true" } else { "false" };

    format!(
        r#"
const spaceName = {space_json};
const targetUrl = {url_json};
const waitSel = {sel_json};
const timeoutMs = {timeout_clamped};
const closeAfter = {close_flag};

async function run() {{
  let task = null;
  try {{
    task = await taskSpace(spaceName);
    const pages = await task.pages();
    const label = (pages.find((p) => p.label === "p1") || pages[0])?.label;
    const page = label ? task.page(label) : await task.newPage();
    await page.goto(targetUrl, {{ timeout: timeoutMs }});
    if (waitSel) {{
      try {{
        await page.waitForSelector("loc=css:" + waitSel.split(",")[0].trim(), {{ timeout: Math.min(timeoutMs, 6000) }});
      }} catch (_) {{
        await page.waitForTimeout(1500);
      }}
    }} else {{
      await page.waitForTimeout(1200);
    }}
    return await page.evaluate({READABLE_EXTRACT_JS});
  }} finally {{
    if (closeAfter && task) {{
      try {{ await task.finish({{ keep: [] }}); }} catch (_) {{}}
    }}
  }}
}}

run()
  .then((out) => console.log("{EGO_SEARCH_JSON_MARKER}" + JSON.stringify({{ ok: true, ...out }})))
  .catch((err) => {{
    console.log("{EGO_SEARCH_JSON_MARKER}" + JSON.stringify({{ ok: false, error: err?.message || String(err) }}));
    process.exitCode = 1;
  }});
"#
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedLink {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlReadableExtract {
    pub title: String,
    pub text: String,
    pub links: Vec<ExtractedLink>,
}

fn decode_basic_html_entities(raw: &str) -> String {
    raw.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

/// Zero-dependency pure Rust HTML-to-readable-text extractor used as the universal
/// local fallback when neither `ego-browser`, system Chrome, nor external reader APIs are available.
pub fn extract_readable_from_html(html: &str) -> HtmlReadableExtract {
    static COMMENT_RE: OnceLock<Regex> = OnceLock::new();
    static NOISE_BLOCK_RE: OnceLock<Regex> = OnceLock::new();
    static TITLE_RE: OnceLock<Regex> = OnceLock::new();
    static LINK_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    static WS_RE: OnceLock<Regex> = OnceLock::new();

    let comment_re = COMMENT_RE.get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
    let noise_re = NOISE_BLOCK_RE.get_or_init(|| {
        Regex::new(
            r"(?is)<script[^>]*>.*?</script>|<style[^>]*>.*?</style>|<noscript[^>]*>.*?</noscript>|<svg[^>]*>.*?</svg>|<iframe[^>]*>.*?</iframe>|<template[^>]*>.*?</template>",
        )
        .unwrap()
    });
    let title_re = TITLE_RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
    let link_re = LINK_RE.get_or_init(|| {
        Regex::new(r#"(?is)<a\b[^>]*href\s*=\s*["'](https?://[^"'\s>]+)["'][^>]*>(.*?)</a>"#)
            .unwrap()
    });
    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap());
    let ws_re = WS_RE.get_or_init(|| Regex::new(r"\s+").unwrap());

    let no_comments = comment_re.replace_all(html, " ");
    let cleaned = noise_re.replace_all(&no_comments, " ");

    let title = title_re
        .captures(&cleaned)
        .and_then(|c| c.get(1))
        .map(|m| {
            let decoded = decode_basic_html_entities(m.as_str());
            ws_re.replace_all(&decoded, " ").trim().to_string()
        })
        .unwrap_or_default();

    let mut links = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for cap in link_re.captures_iter(&cleaned) {
        let Some(href_m) = cap.get(1) else { continue };
        let Some(inner_m) = cap.get(2) else { continue };
        let href = decode_basic_html_entities(href_m.as_str())
            .trim()
            .to_string();
        if href.is_empty() || seen.contains(&href) {
            continue;
        }
        let label_plain = tag_re.replace_all(inner_m.as_str(), " ");
        let label_dec = decode_basic_html_entities(&label_plain);
        let label = ws_re.replace_all(&label_dec, " ").trim().to_string();
        if label.chars().count() < 3 {
            continue;
        }
        seen.insert(href.clone());
        links.push(ExtractedLink {
            title: label.chars().take(120).collect(),
            url: href,
        });
        if links.len() >= 15 {
            break;
        }
    }

    let stripped = tag_re.replace_all(&cleaned, " ");
    let decoded = decode_basic_html_entities(&stripped);
    let collapsed = ws_re.replace_all(&decoded, " ").trim().to_string();
    let text: String = collapsed.chars().take(MAX_READABLE_CHARS).collect();

    HtmlReadableExtract { title, text, links }
}
