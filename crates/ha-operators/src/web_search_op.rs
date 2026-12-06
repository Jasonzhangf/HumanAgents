use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const SEARCH_ROUTES_MEMORY_FILE: &str = "search-routes.json";
pub const MAX_READABLE_CHARS: usize = 15_000;
pub const MAX_VERIFIED_DOMAINS_PER_VPS: usize = 64;
pub const EGO_SEARCH_JSON_MARKER: &str = "__HA_SEARCH_JSON__";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchIntent {
    Deep,
    ZhDeep,
    Web,
    Privacy,
    General,
}

impl SearchIntent {
    pub fn parse(raw: Option<&str>, query: &str) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("deep") | Some("research") | Some("analysis") => Self::Deep,
            Some("zh_deep") | Some("zh") | Some("chinese") => Self::ZhDeep,
            Some("web") | Some("official") | Some("site") => Self::Web,
            Some("privacy") | Some("private") => Self::Privacy,
            Some("general") => Self::General,
            _ => infer_search_intent(query),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Deep => "deep",
            Self::ZhDeep => "zh_deep",
            Self::Web => "web",
            Self::Privacy => "privacy",
            Self::General => "general",
        }
    }
}

pub fn infer_search_intent(query: &str) -> SearchIntent {
    let q = query.trim();
    let lower = q.to_ascii_lowercase();
    let has_cjk = q.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));

    if lower.contains("privacy") || q.contains("隐私") || q.contains("匿名") {
        return SearchIntent::Privacy;
    }
    if lower.contains("official")
        || lower.contains("docs")
        || lower.contains("documentation")
        || lower.contains("github")
        || lower.contains("site:")
        || q.contains("官网")
        || q.contains("官方文档")
        || q.contains("原链接")
    {
        return SearchIntent::Web;
    }
    let is_deep = lower.contains("compare")
        || lower.contains("vs ")
        || lower.contains("trend")
        || lower.contains("analysis")
        || lower.contains("benchmark")
        || q.contains("对比")
        || q.contains("分析")
        || q.contains("趋势")
        || q.contains("评测")
        || q.contains("调研")
        || q.contains("总结");

    if has_cjk && is_deep {
        return SearchIntent::ZhDeep;
    }
    if is_deep {
        return SearchIntent::Deep;
    }
    if has_cjk {
        return SearchIntent::ZhDeep;
    }
    SearchIntent::General
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchEngineId {
    Perplexity,
    Metaso,
    Google,
    Bing,
    Brave,
    DuckDuckGo,
    Baidu,
    Sogou,
}

impl SearchEngineId {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Perplexity => "perplexity",
            Self::Metaso => "metaso",
            Self::Google => "google",
            Self::Bing => "bing",
            Self::Brave => "brave",
            Self::DuckDuckGo => "duckduckgo",
            Self::Baidu => "baidu",
            Self::Sogou => "sogou",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "perplexity" => Some(Self::Perplexity),
            "metaso" | "秘塔" => Some(Self::Metaso),
            "google" => Some(Self::Google),
            "bing" => Some(Self::Bing),
            "brave" => Some(Self::Brave),
            "duckduckgo" | "ddg" => Some(Self::DuckDuckGo),
            "baidu" | "百度" => Some(Self::Baidu),
            "sogou" | "搜狗" => Some(Self::Sogou),
            _ => None,
        }
    }

    pub fn spec(&self) -> SearchEngineSpec {
        match self {
            Self::Perplexity => SearchEngineSpec {
                id: *self,
                name: "Perplexity",
                domain: "perplexity.ai",
                url_template: "https://www.perplexity.ai/search?q={query}",
                overseas: true,
                needs_login: true,
                result_hint_selectors: "main, article, [class*='prose']",
            },
            Self::Metaso => SearchEngineSpec {
                id: *self,
                name: "Metaso AI",
                domain: "metaso.cn",
                url_template: "https://metaso.cn/?q={query}",
                overseas: false,
                needs_login: false,
                result_hint_selectors: "main, article, .markdown-body",
            },
            Self::Google => SearchEngineSpec {
                id: *self,
                name: "Google",
                domain: "google.com",
                url_template: "https://www.google.com/search?q={query}",
                overseas: true,
                needs_login: false,
                result_hint_selectors: "#search, #rso, main",
            },
            Self::Bing => SearchEngineSpec {
                id: *self,
                name: "Bing",
                domain: "bing.com",
                url_template: "https://www.bing.com/search?q={query}",
                overseas: false,
                needs_login: false,
                result_hint_selectors: "#b_results, main",
            },
            Self::Brave => SearchEngineSpec {
                id: *self,
                name: "Brave",
                domain: "search.brave.com",
                url_template: "https://search.brave.com/search?q={query}",
                overseas: true,
                needs_login: false,
                result_hint_selectors: "#results, main",
            },
            Self::DuckDuckGo => SearchEngineSpec {
                id: *self,
                name: "DuckDuckGo",
                domain: "html.duckduckgo.com",
                url_template: "https://html.duckduckgo.com/html/?q={query}",
                overseas: true,
                needs_login: false,
                result_hint_selectors: "#links, .results",
            },
            Self::Baidu => SearchEngineSpec {
                id: *self,
                name: "Baidu",
                domain: "baidu.com",
                url_template: "https://www.baidu.com/s?wd={query}",
                overseas: false,
                needs_login: false,
                result_hint_selectors: "#content_left, #container",
            },
            Self::Sogou => SearchEngineSpec {
                id: *self,
                name: "Sogou",
                domain: "sogou.com",
                url_template: "https://www.sogou.com/web?query={query}",
                overseas: false,
                needs_login: false,
                result_hint_selectors: ".results, #main",
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchEngineSpec {
    pub id: SearchEngineId,
    pub name: &'static str,
    pub domain: &'static str,
    pub url_template: &'static str,
    pub overseas: bool,
    pub needs_login: bool,
    pub result_hint_selectors: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPlanStep {
    pub order: usize,
    pub engine: SearchEngineId,
    pub name: String,
    pub domain: String,
    pub url: String,
    pub overseas: bool,
    pub needs_login: bool,
    pub result_hint_selectors: String,
}

/// Percent-encode query strings for URL query parameters.
pub fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    for &b in raw.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn fallback_chain_for_intent(intent: SearchIntent) -> &'static [SearchEngineId] {
    match intent {
        SearchIntent::Deep => &[
            SearchEngineId::Perplexity,
            SearchEngineId::Metaso,
            SearchEngineId::Bing,
            SearchEngineId::Google,
            SearchEngineId::Brave,
        ],
        SearchIntent::ZhDeep => &[
            SearchEngineId::Metaso,
            SearchEngineId::Perplexity,
            SearchEngineId::Baidu,
            SearchEngineId::Bing,
            SearchEngineId::Google,
        ],
        SearchIntent::Web => &[
            SearchEngineId::Google,
            SearchEngineId::Bing,
            SearchEngineId::Brave,
            SearchEngineId::DuckDuckGo,
        ],
        SearchIntent::Privacy => &[
            SearchEngineId::Brave,
            SearchEngineId::DuckDuckGo,
            SearchEngineId::Bing,
        ],
        SearchIntent::General => &[
            SearchEngineId::Perplexity,
            SearchEngineId::Metaso,
            SearchEngineId::Google,
            SearchEngineId::Bing,
            SearchEngineId::Brave,
        ],
    }
}

pub fn build_search_plan(
    query: &str,
    intent: SearchIntent,
    explicit_engines: Option<&[SearchEngineId]>,
) -> Vec<SearchPlanStep> {
    let encoded = encode_query_component(query.trim());
    let chain: Vec<SearchEngineId> = match explicit_engines {
        Some(list) if !list.is_empty() => list.to_vec(),
        _ => fallback_chain_for_intent(intent).to_vec(),
    };
    chain
        .into_iter()
        .enumerate()
        .map(|(idx, engine)| {
            let spec = engine.spec();
            SearchPlanStep {
                order: idx + 1,
                engine,
                name: spec.name.to_string(),
                domain: spec.domain.to_string(),
                url: spec.url_template.replace("{query}", &encoded),
                overseas: spec.overseas,
                needs_login: spec.needs_login,
                result_hint_selectors: spec.result_hint_selectors.to_string(),
            }
        })
        .collect()
}

pub fn extract_domain(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host_port = without_scheme.split(['/', '?', '#']).next()?.trim();
    let host = host_port
        .rsplit('@')
        .next()?
        .split(':')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') {
        return None;
    }
    let clean = host.strip_prefix("www.").unwrap_or(&host).to_string();
    Some(clean)
}

pub fn is_overseas_domain(domain: &str) -> bool {
    let d = domain.trim().to_ascii_lowercase();
    const OVERSEAS_SUFFIXES: &[&str] = &[
        "google.com",
        "perplexity.ai",
        "search.brave.com",
        "brave.com",
        "duckduckgo.com",
        "github.com",
        "githubusercontent.com",
        "openai.com",
        "chatgpt.com",
        "anthropic.com",
        "claude.ai",
        "x.com",
        "twitter.com",
        "reddit.com",
        "youtube.com",
        "wikipedia.org",
        "stackoverflow.com",
        "huggingface.co",
        "arxiv.org",
        "medium.com",
        "substack.com",
        "nytimes.com",
        "reuters.com",
        "bloomberg.com",
        "techcrunch.com",
        "ycombinator.com",
        "defuddle.md",
        "r.jina.ai",
    ];
    OVERSEAS_SUFFIXES
        .iter()
        .any(|s| d == *s || d.ends_with(&format!(".{s}")))
}

pub const BLOCK_SIGNS: &[&str] = &[
    "captcha",
    "verify you are human",
    "unusual traffic",
    "abnormal traffic",
    "异常流量",
    "人机验证",
    "安全验证",
    "访问受限",
    "请稍候",
    "robot",
    "are you a robot",
    "access denied",
    "attention required",
    "just a moment",
    "enable javascript and cookies",
    "blocked",
];

pub fn detect_block_reason(url: &str, title: &str, text: &str) -> Option<String> {
    let combined = format!(
        "{}\n{}\n{}",
        url.to_ascii_lowercase(),
        title.to_ascii_lowercase(),
        text.chars().take(1200).collect::<String>().to_ascii_lowercase()
    );
    for sign in BLOCK_SIGNS {
        if combined.contains(sign) {
            // Avoid false positive when a rich article simply mentions "robot" or "blocked"
            if (*sign == "robot" || *sign == "blocked") && text.chars().count() > 800 {
                continue;
            }
            return Some(format!("blocked_sign:{sign}"));
        }
    }
    if url.contains("/sorry/") || url.contains("challenge") || url.contains("captcha") {
        return Some("blocked_url_challenge".into());
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQualityCheck {
    pub passed: bool,
    pub score: usize,
    pub blocked_reason: Option<String>,
    pub reasons: Vec<String>,
}

/// Evaluates OpenMinis 2-of-4 success criteria on extracted search result content.
pub fn evaluate_search_success(
    engine: SearchEngineId,
    url: &str,
    title: &str,
    text: &str,
    links_count: usize,
) -> SearchQualityCheck {
    if let Some(reason) = detect_block_reason(url, title, text) {
        return SearchQualityCheck {
            passed: false,
            score: 0,
            blocked_reason: Some(reason.clone()),
            reasons: vec![reason],
        };
    }

    let trimmed = text.trim();
    let char_len = trimmed.chars().count();
    let lower_url = url.to_ascii_lowercase();

    let is_result_page = lower_url.contains("search")
        || lower_url.contains("?q=")
        || lower_url.contains("&q=")
        || lower_url.contains("wd=")
        || lower_url.contains("query=")
        || (engine == SearchEngineId::Metaso && char_len >= 120);

    let not_homepage = {
        let stripped = lower_url
            .trim_end_matches('/')
            .strip_prefix("https://")
            .or_else(|| lower_url.trim_end_matches('/').strip_prefix("http://"))
            .unwrap_or(&lower_url);
        stripped.contains('/') || stripped.contains('?')
    };

    let has_meaningful_text = char_len >= 120;
    let has_structured_content = links_count >= 2
        || trimmed.contains("http://")
        || trimmed.contains("https://")
        || trimmed.lines().count() >= 4
        || char_len >= 400;

    let mut score = 0;
    let mut reasons = Vec::new();
    if is_result_page {
        score += 1;
        reasons.push("result_page_url".into());
    }
    if not_homepage {
        score += 1;
        reasons.push("not_homepage".into());
    }
    if has_meaningful_text {
        score += 1;
        reasons.push(format!("meaningful_text({char_len}c)"));
    }
    if has_structured_content {
        score += 1;
        reasons.push(format!("structured_content(links={links_count})"));
    }

    let passed = has_meaningful_text && score >= 2;
    SearchQualityCheck {
        passed,
        score,
        blocked_reason: if passed {
            None
        } else if char_len < 120 {
            Some("empty_or_short_content".into())
        } else {
            Some("insufficient_result_signals".into())
        },
        reasons,
    }
}

/// Classifies whether an error indicates local network/geo-block/reachability failure
/// that warrants failing over to a remote overseas VPS.
pub fn is_network_or_geo_block_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "timed out",
        "timeout",
        "err_connection_timed_out",
        "err_connection_reset",
        "err_connection_closed",
        "err_connection_refused",
        "err_name_not_resolved",
        "err_ssl_",
        "err_cert_",
        "err_network_changed",
        "err_tunnel_connection_failed",
        "dns error",
        "connection reset",
        "connection refused",
        "network is unreachable",
        "broken pipe",
        "eof while",
        "unexpected eof",
        "failed to connect",
        "error sending request",
        "blocked_sign:",
        "blocked_url_challenge",
        "http 403",
        "http 451",
        "status 403",
        "status 451",
        "unavailable in your region",
        "not available in your country",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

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
        let href = decode_basic_html_entities(href_m.as_str()).trim().to_string();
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteRouteMemory {
    pub domain: String,
    pub requires_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_route: Option<String>,
    pub local_success_count: u64,
    pub local_fail_count: u64,
    pub remote_success_count: u64,
    pub last_success_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteVpsMemory {
    pub device_id: String,
    pub device_name: String,
    pub overseas_capable: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub verified_domains: Vec<String>,
    pub success_count: u64,
    pub fail_count: u64,
    pub last_verified_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRouteMemory {
    pub schema_version: u32,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub sites: BTreeMap<String, SiteRouteMemory>,
    #[serde(default)]
    pub vps_nodes: BTreeMap<String, RemoteVpsMemory>,
}

impl SearchRouteMemory {
    pub fn new(now_ms: u64) -> Self {
        Self {
            schema_version: 1,
            updated_at_ms: now_ms,
            sites: BTreeMap::new(),
            vps_nodes: BTreeMap::new(),
        }
    }
}

pub fn search_route_memory_path(data_root: &Path) -> PathBuf {
    data_root.join("memory").join(SEARCH_ROUTES_MEMORY_FILE)
}

pub fn load_search_route_memory(data_root: &Path) -> SearchRouteMemory {
    let path = search_route_memory_path(data_root);
    let Ok(raw) = fs::read_to_string(&path) else {
        return SearchRouteMemory::new(0);
    };
    serde_json::from_str::<SearchRouteMemory>(&raw).unwrap_or_else(|_| SearchRouteMemory::new(0))
}

pub fn save_search_route_memory(data_root: &Path, mem: &SearchRouteMemory) -> Result<PathBuf, String> {
    let path = search_route_memory_path(data_root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create memory dir: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(mem)
        .map_err(|e| format!("failed to serialize search route memory: {e}"))?;
    fs::write(&tmp, body).map_err(|e| format!("failed to write temp search route memory: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("failed to commit search route memory: {e}"))?;
    Ok(path)
}

pub fn record_local_success(mem: &mut SearchRouteMemory, domain: &str, route_kind: &str, now_ms: u64) {
    let key = domain.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;
    let entry = mem.sites.entry(key.clone()).or_insert_with(|| SiteRouteMemory {
        domain: key,
        requires_remote: false,
        preferred_device: None,
        last_route: None,
        local_success_count: 0,
        local_fail_count: 0,
        remote_success_count: 0,
        last_success_ms: 0,
        last_error: None,
    });
    entry.local_success_count += 1;
    entry.last_route = Some(route_kind.to_string());
    entry.last_success_ms = now_ms;
    entry.last_error = None;
    if entry.local_success_count >= 2 && entry.remote_success_count == 0 {
        entry.requires_remote = false;
    }
}

pub fn record_local_network_failure(
    mem: &mut SearchRouteMemory,
    domain: &str,
    reason: &str,
    now_ms: u64,
) {
    let key = domain.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;
    let entry = mem.sites.entry(key.clone()).or_insert_with(|| SiteRouteMemory {
        domain: key,
        requires_remote: false,
        preferred_device: None,
        last_route: None,
        local_success_count: 0,
        local_fail_count: 0,
        remote_success_count: 0,
        last_success_ms: 0,
        last_error: None,
    });
    entry.local_fail_count += 1;
    entry.last_error = Some(reason.chars().take(240).collect());
}

pub fn record_remote_success(
    mem: &mut SearchRouteMemory,
    domain: &str,
    device_id: &str,
    device_name: &str,
    route_kind: &str,
    local_failed_first: bool,
    now_ms: u64,
) {
    let dkey = domain.trim().to_ascii_lowercase();
    let vkey = device_id.trim().to_string();
    if dkey.is_empty() || vkey.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;

    let site = mem.sites.entry(dkey.clone()).or_insert_with(|| SiteRouteMemory {
        domain: dkey.clone(),
        requires_remote: local_failed_first || is_overseas_domain(&dkey),
        preferred_device: Some(vkey.clone()),
        last_route: None,
        local_success_count: 0,
        local_fail_count: 0,
        remote_success_count: 0,
        last_success_ms: 0,
        last_error: None,
    });
    site.remote_success_count += 1;
    site.preferred_device = Some(vkey.clone());
    site.last_route = Some(format!("{route_kind}:{vkey}"));
    site.last_success_ms = now_ms;
    site.last_error = None;
    if local_failed_first || is_overseas_domain(&dkey) {
        site.requires_remote = true;
    }

    let vps = mem.vps_nodes.entry(vkey.clone()).or_insert_with(|| RemoteVpsMemory {
        device_id: vkey,
        device_name: if device_name.trim().is_empty() {
            device_id.trim().to_string()
        } else {
            device_name.trim().to_string()
        },
        overseas_capable: false,
        capabilities: Vec::new(),
        verified_domains: Vec::new(),
        success_count: 0,
        fail_count: 0,
        last_verified_ms: 0,
        last_error: None,
    });
    if !device_name.trim().is_empty() {
        vps.device_name = device_name.trim().to_string();
    }
    if local_failed_first || is_overseas_domain(&dkey) {
        vps.overseas_capable = true;
    }
    if !vps.capabilities.iter().any(|c| c == route_kind) {
        vps.capabilities.push(route_kind.to_string());
    }
    if !vps.verified_domains.iter().any(|d| d == &dkey) {
        if vps.verified_domains.len() >= MAX_VERIFIED_DOMAINS_PER_VPS {
            vps.verified_domains.remove(0);
        }
        vps.verified_domains.push(dkey);
    }
    vps.success_count += 1;
    vps.last_verified_ms = now_ms;
    vps.last_error = None;
}

pub fn record_remote_failure(
    mem: &mut SearchRouteMemory,
    device_id: &str,
    device_name: &str,
    reason: &str,
    now_ms: u64,
) {
    let vkey = device_id.trim().to_string();
    if vkey.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;
    let vps = mem.vps_nodes.entry(vkey.clone()).or_insert_with(|| RemoteVpsMemory {
        device_id: vkey,
        device_name: if device_name.trim().is_empty() {
            device_id.trim().to_string()
        } else {
            device_name.trim().to_string()
        },
        overseas_capable: false,
        capabilities: Vec::new(),
        verified_domains: Vec::new(),
        success_count: 0,
        fail_count: 0,
        last_verified_ms: 0,
        last_error: None,
    });
    vps.fail_count += 1;
    vps.last_error = Some(reason.chars().take(240).collect());
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineRemoteNode {
    pub device_id: String,
    pub device_name: String,
    pub has_browser_bridge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionRoute {
    Local,
    Remote {
        device_id: String,
        device_name: String,
        has_browser_bridge: bool,
        reason: String,
    },
}

fn remote_vps_priority_score(
    node: &OnlineRemoteNode,
    preferred_device: Option<&str>,
    mem: &SearchRouteMemory,
) -> i64 {
    let mut score: i64 = 0;
    if preferred_device == Some(node.device_id.as_str()) {
        score += 10_000;
    }
    if let Some(v) = mem.vps_nodes.get(&node.device_id) {
        if v.overseas_capable {
            score += 5_000;
        }
        score += (v.success_count.min(500) as i64) * 10;
        score -= (v.fail_count.min(100) as i64) * 5;
    }
    if node.has_browser_bridge {
        score += 500;
    }
    let lower = format!(
        "{} {}",
        node.device_id.to_ascii_lowercase(),
        node.device_name.to_ascii_lowercase()
    );
    if lower.contains("wrt") || lower.contains("router") {
        score -= 500;
    } else if lower.contains("vps") {
        score += 400;
    } else if lower.contains("hk")
        || lower.contains("us")
        || lower.contains("sg")
        || lower.contains("jp")
        || lower.contains("overseas")
    {
        score += 200;
    }
    score
}

/// Computes deterministic ordered execution routes (local vs remote VPS) for a domain
/// using persisted `SearchRouteMemory` and currently online ZTerm remote nodes.
pub fn plan_execution_routes(
    domain: &str,
    mem: &SearchRouteMemory,
    online_remote_nodes: &[OnlineRemoteNode],
    force_remote_device: Option<&str>,
) -> Vec<ExecutionRoute> {
    let dkey = domain.trim().to_ascii_lowercase();
    let site = mem.sites.get(&dkey);

    if let Some(forced) = force_remote_device.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(node) = online_remote_nodes
            .iter()
            .find(|n| n.device_id == forced || n.device_name == forced)
        {
            return vec![ExecutionRoute::Remote {
                device_id: node.device_id.clone(),
                device_name: node.device_name.clone(),
                has_browser_bridge: node.has_browser_bridge,
                reason: "explicit_remote_device".into(),
            }];
        }
        return vec![ExecutionRoute::Remote {
            device_id: forced.to_string(),
            device_name: forced.to_string(),
            has_browser_bridge: false,
            reason: "explicit_remote_device".into(),
        }];
    }

    let preferred_device = site.and_then(|s| s.preferred_device.as_deref());
    let mut ranked: Vec<&OnlineRemoteNode> = online_remote_nodes.iter().collect();
    ranked.sort_by(|a, b| {
        let sa = remote_vps_priority_score(a, preferred_device, mem);
        let sb = remote_vps_priority_score(b, preferred_device, mem);
        sb.cmp(&sa).then_with(|| a.device_id.cmp(&b.device_id))
    });

    let remote_first = site.map(|s| s.requires_remote).unwrap_or(false)
        && ranked.iter().any(|n| {
            preferred_device == Some(n.device_id.as_str())
                || mem
                    .vps_nodes
                    .get(&n.device_id)
                    .map(|v| v.overseas_capable)
                    .unwrap_or(false)
        });

    let mut routes = Vec::with_capacity(ranked.len() + 1);
    if !remote_first {
        routes.push(ExecutionRoute::Local);
    }
    for node in ranked {
        let reason = if preferred_device == Some(node.device_id.as_str()) {
            "memory_preferred_site_vps"
        } else if mem
            .vps_nodes
            .get(&node.device_id)
            .map(|v| v.overseas_capable)
            .unwrap_or(false)
        {
            "memory_verified_overseas_vps"
        } else if node.has_browser_bridge {
            "online_browser_bridge_node"
        } else {
            "online_zterm_node"
        };
        routes.push(ExecutionRoute::Remote {
            device_id: node.device_id.clone(),
            device_name: node.device_name.clone(),
            has_browser_bridge: node.has_browser_bridge,
            reason: reason.into(),
        });
    }
    if remote_first {
        routes.push(ExecutionRoute::Local);
    }
    routes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ego_script_guarantees_finally_cleanup_and_html_extractor_works_zero_dep() {
        let script = build_ego_search_script("ha-search-test", "https://example.com", None, 10_000, true);
        assert!(script.contains("try {"), "script must wrap lifecycle in try");
        assert!(script.contains("finally {"), "script must reclaim TaskSpace in finally");
        assert!(script.contains("task.finish({ keep: [] })"));

        let sample_html = r#"
        <html>
          <head>
            <title>Rust &amp; Tokio Guide</title>
            <style>.hidden { display: none; }</style>
            <script>console.log("secret noise");</script>
          </head>
          <body>
            <!-- ignored comment -->
            <main>
              <h1>Async Rust</h1>
              <p>Tokio is an event-driven runtime for writing reliable async applications.</p>
              <a href="https://tokio.rs/tokio/tutorial">Tokio Official Tutorial</a>
              <a href="https://docs.rs/tokio">Tokio API Docs</a>
            </main>
          </body>
        </html>
        "#;
        let extracted = extract_readable_from_html(sample_html);
        assert_eq!(extracted.title, "Rust & Tokio Guide");
        assert!(extracted.text.contains("Tokio is an event-driven runtime"));
        assert!(!extracted.text.contains("secret noise"));
        assert!(!extracted.text.contains("display: none"));
        assert_eq!(extracted.links.len(), 2);
        assert_eq!(extracted.links[0].url, "https://tokio.rs/tokio/tutorial");
    }

    #[test]
    fn infers_intent_and_builds_openminis_fallback_chains() {
        assert_eq!(infer_search_intent("2026 Rust vs Go 性能对比分析"), SearchIntent::ZhDeep);
        assert_eq!(infer_search_intent("React 19 official docs"), SearchIntent::Web);
        assert_eq!(infer_search_intent("LLM benchmark comparison"), SearchIntent::Deep);

        let plan = build_search_plan("Rust async runtime", SearchIntent::Deep, None);
        let engines: Vec<SearchEngineId> = plan.iter().map(|s| s.engine).collect();
        assert_eq!(
            engines,
            vec![
                SearchEngineId::Perplexity,
                SearchEngineId::Metaso,
                SearchEngineId::Bing,
                SearchEngineId::Google,
                SearchEngineId::Brave,
            ]
        );
        assert!(plan[0].url.contains("Rust%20async%20runtime"));
    }

    #[test]
    fn detects_block_signs_and_enforces_two_of_four_success_criteria() {
        let blocked = evaluate_search_success(
            SearchEngineId::Google,
            "https://www.google.com/sorry/index",
            "Sorry...",
            "Our systems have detected unusual traffic from your computer network.",
            0,
        );
        assert!(!blocked.passed);
        assert!(blocked.blocked_reason.is_some());

        let empty = evaluate_search_success(
            SearchEngineId::Bing,
            "https://www.bing.com/",
            "Bing",
            "Sign in",
            0,
        );
        assert!(!empty.passed);

        let good_text = "Rust Tokio is an asynchronous runtime for the Rust programming language. ".repeat(4);
        let ok = evaluate_search_success(
            SearchEngineId::Google,
            "https://www.google.com/search?q=rust+tokio",
            "rust tokio - Google Search",
            &good_text,
            5,
        );
        assert!(ok.passed);
        assert!(ok.score >= 3);
    }

    #[test]
    fn learns_site_and_overseas_vps_memory_and_routes_directly_next_time() {
        let dir = std::env::temp_dir().join(format!("ha-search-mem-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let nodes = vec![
            OnlineRemoteNode {
                device_id: "coder2".into(),
                device_name: "coder2".into(),
                has_browser_bridge: false,
            },
            OnlineRemoteNode {
                device_id: "hk-vps".into(),
                device_name: "hk-vps".into(),
                has_browser_bridge: true,
            },
        ];

        // Initially no memory -> Local is tried first, hk-vps ranked above coder2
        let mut mem = load_search_route_memory(&dir);
        let initial_routes = plan_execution_routes("google.com", &mem, &nodes, None);
        assert_eq!(initial_routes[0], ExecutionRoute::Local);
        assert!(matches!(
            &initial_routes[1],
            ExecutionRoute::Remote { device_id, .. } if device_id == "hk-vps"
        ));

        // Local fails with timeout, then hk-vps succeeds -> persist memory
        record_local_network_failure(&mut mem, "google.com", "ERR_CONNECTION_TIMED_OUT", 1_000);
        record_remote_success(
            &mut mem,
            "google.com",
            "hk-vps",
            "hk-vps",
            "remote_browser",
            true,
            1_500,
        );
        save_search_route_memory(&dir, &mem).unwrap();

        // Reload from disk and verify both site memory and overseas VPS capability memory
        let reloaded = load_search_route_memory(&dir);
        let site = reloaded.sites.get("google.com").expect("google.com recorded");
        assert!(site.requires_remote);
        assert_eq!(site.preferred_device.as_deref(), Some("hk-vps"));
        let vps = reloaded.vps_nodes.get("hk-vps").expect("hk-vps recorded");
        assert!(vps.overseas_capable);
        assert!(vps.verified_domains.contains(&"google.com".to_string()));

        // Next lookup for google.com routes directly to hk-vps FIRST
        let next_routes = plan_execution_routes("google.com", &reloaded, &nodes, None);
        assert!(matches!(
            &next_routes[0],
            ExecutionRoute::Remote { device_id, reason, .. }
            if device_id == "hk-vps" && reason == "memory_preferred_site_vps"
        ));
        assert_eq!(next_routes.last(), Some(&ExecutionRoute::Local));

        let _ = fs::remove_dir_all(&dir);
    }
}
