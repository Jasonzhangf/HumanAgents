use serde::{Deserialize, Serialize};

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
        text.chars()
            .take(1200)
            .collect::<String>()
            .to_ascii_lowercase()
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
