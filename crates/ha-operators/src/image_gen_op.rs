//! Pure table-driven image generation operator.
//!
//! Owns protocol selection (`IMAGE_GEN_PROTOCOL_TABLE` via `appsdk_table_engine`),
//! magic-byte MIME/extension detection, image dimension parsing, size/aspect-ratio
//! normalization, and request/response codecs for:
//! - OpenAI / Codex Images REST (`/images/generations`, `/images/edits`)
//! - OpenAI Responses built-in `image_generation` tool (`image_generation_call`)
//! - AGY headless `image-generator` (Nano Banana)

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImageGenWireProtocol {
    OpenAiImagesRest,
    ResponsesImageTool,
    AgyHeadlessImageGen,
    Unsupported,
}

impl ImageGenWireProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiImagesRest => "openai-images",
            Self::ResponsesImageTool => "responses-image",
            Self::AgyHeadlessImageGen => "agy-image",
            Self::Unsupported => "none",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ImageGenProtocolRule {
    pub priority: u8,
    pub match_explicit: Option<&'static str>,
    pub match_kind: Option<&'static str>,
    pub match_protocol: Option<&'static str>,
    pub wire: ImageGenWireProtocol,
    pub fallback_responses_tool: bool,
}

// @table:routes protocol=image_gen module=image_gen_op
pub static IMAGE_GEN_PROTOCOL_TABLE: &[ImageGenProtocolRule] = &[
    // Explicit per-provider overrides (highest priority, unique match keys)
    ImageGenProtocolRule {
        priority: 1,
        match_explicit: Some("openai-images"),
        match_kind: None,
        match_protocol: None,
        wire: ImageGenWireProtocol::OpenAiImagesRest,
        fallback_responses_tool: true,
    },
    ImageGenProtocolRule {
        priority: 2,
        match_explicit: Some("responses-image"),
        match_kind: None,
        match_protocol: None,
        wire: ImageGenWireProtocol::ResponsesImageTool,
        fallback_responses_tool: false,
    },
    ImageGenProtocolRule {
        priority: 3,
        match_explicit: Some("agy-image"),
        match_kind: None,
        match_protocol: None,
        wire: ImageGenWireProtocol::AgyHeadlessImageGen,
        fallback_responses_tool: false,
    },
    ImageGenProtocolRule {
        priority: 4,
        match_explicit: Some("none"),
        match_kind: None,
        match_protocol: None,
        wire: ImageGenWireProtocol::Unsupported,
        fallback_responses_tool: false,
    },
    // Protocol/kind inference
    ImageGenProtocolRule {
        priority: 10,
        match_explicit: None,
        match_kind: Some("agy"),
        match_protocol: None,
        wire: ImageGenWireProtocol::AgyHeadlessImageGen,
        fallback_responses_tool: false,
    },
    ImageGenProtocolRule {
        priority: 11,
        match_explicit: None,
        match_kind: Some("pi"),
        match_protocol: None,
        wire: ImageGenWireProtocol::Unsupported,
        fallback_responses_tool: false,
    },
    ImageGenProtocolRule {
        priority: 12,
        match_explicit: None,
        match_kind: Some("codex-oauth"),
        match_protocol: None,
        wire: ImageGenWireProtocol::OpenAiImagesRest,
        fallback_responses_tool: true,
    },
    ImageGenProtocolRule {
        priority: 20,
        match_explicit: None,
        match_kind: Some("http"),
        match_protocol: Some("anthropic"),
        wire: ImageGenWireProtocol::Unsupported,
        fallback_responses_tool: false,
    },
    ImageGenProtocolRule {
        priority: 21,
        match_explicit: None,
        match_kind: Some("http"),
        match_protocol: Some("responses"),
        wire: ImageGenWireProtocol::OpenAiImagesRest,
        fallback_responses_tool: true,
    },
    ImageGenProtocolRule {
        priority: 22,
        match_explicit: None,
        match_kind: Some("http"),
        match_protocol: Some("codex-responses"),
        wire: ImageGenWireProtocol::OpenAiImagesRest,
        fallback_responses_tool: true,
    },
    ImageGenProtocolRule {
        priority: 23,
        match_explicit: None,
        match_kind: Some("http"),
        match_protocol: Some("openai-images"),
        wire: ImageGenWireProtocol::OpenAiImagesRest,
        fallback_responses_tool: false,
    },
    ImageGenProtocolRule {
        priority: 24,
        match_explicit: None,
        match_kind: Some("http"),
        match_protocol: Some("openai-chat"),
        wire: ImageGenWireProtocol::OpenAiImagesRest,
        fallback_responses_tool: false,
    },
    ImageGenProtocolRule {
        priority: 25,
        match_explicit: None,
        match_kind: Some("http"),
        match_protocol: Some("chat"),
        wire: ImageGenWireProtocol::OpenAiImagesRest,
        fallback_responses_tool: false,
    },
];

/// Resolves `(wire_protocol, allow_responses_tool_fallback)` through `appsdk_table_engine`.
pub fn resolve_image_gen_protocol(
    explicit_override: Option<&str>,
    provider_kind: &str,
    provider_protocol: Option<&str>,
) -> (ImageGenWireProtocol, bool) {
    let exp = explicit_override
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "auto");
    let kind = provider_kind.trim().to_ascii_lowercase();
    let proto = provider_protocol
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let matched = appsdk_table_engine::find_rule(IMAGE_GEN_PROTOCOL_TABLE, |r| {
        if let Some(re) = r.match_explicit {
            return exp.as_deref() == Some(re);
        }
        if exp.is_some() {
            return false;
        }
        if let Some(rk) = r.match_kind {
            if kind != rk {
                return false;
            }
        }
        if let Some(rp) = r.match_protocol {
            if proto.as_deref() != Some(rp) {
                return false;
            }
        } else if r.match_kind == Some("http") {
            return false;
        }
        true
    })
    .expect("IMAGE_GEN_PROTOCOL_TABLE must be conflict-free");

    match matched {
        Some(rule) => (rule.wire, rule.fallback_responses_tool),
        None => {
            if kind == "http" && proto.is_none() {
                (ImageGenWireProtocol::OpenAiImagesRest, false)
            } else {
                (ImageGenWireProtocol::Unsupported, false)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedGeneratedImage {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub ext: &'static str,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub sha256_hex: String,
    pub revised_prompt: Option<String>,
    pub generation_id: Option<String>,
}

/// Detects real image MIME type and canonical file extension from magic bytes.
pub fn detect_image_magic(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() >= 8 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some(("image/png", "png"));
    }
    if bytes.len() >= 3 && bytes[0..3] == [0xFF, 0xD8, 0xFF] {
        return Some(("image/jpeg", "jpg"));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    None
}

/// Parses `(width, height)` from PNG / GIF / JPEG / WebP headers without external image crates.
pub fn parse_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG IHDR
    if bytes.len() >= 24 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }
    // GIF logical screen descriptor
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    // JPEG SOF0/SOF1/SOF2
    if bytes.len() >= 4 && bytes[0..2] == [0xFF, 0xD8] {
        let mut i = 2usize;
        while i + 4 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            i += 2;
            if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xC0 | 0xC1 | 0xC2) && seg_len >= 7 {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
        return None;
    }
    // WebP VP8X / VP8L / VP8
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" => {
                let w = 1 + u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]);
                let h = 1 + u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]);
                return Some((w, h));
            }
            b"VP8L" if bytes.len() >= 25 => {
                let b0 = bytes[21] as u32;
                let b1 = bytes[22] as u32;
                let b2 = bytes[23] as u32;
                let b3 = bytes[24] as u32;
                let w = 1 + (b0 | ((b1 & 0x3F) << 8));
                let h = 1 + (((b1 >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10)));
                return Some((w, h));
            }
            b"VP8 " if bytes.len() >= 30 => {
                let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
                let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => {}
        }
    }
    None
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn decode_image_bytes(
    bytes: Vec<u8>,
    revised_prompt: Option<String>,
    generation_id: Option<String>,
) -> Result<DecodedGeneratedImage, String> {
    let (mime, ext) = detect_image_magic(&bytes)
        .ok_or_else(|| "生成的字节内容不是有效的 PNG/JPEG/WebP/GIF 图片".to_string())?;
    let dims = parse_image_dimensions(&bytes);
    let sha = sha256_hex(&bytes);
    Ok(DecodedGeneratedImage {
        bytes,
        mime,
        ext,
        width: dims.map(|d| d.0),
        height: dims.map(|d| d.1),
        sha256_hex: sha,
        revised_prompt,
        generation_id,
    })
}

pub fn normalize_image_size(size: Option<&str>, aspect_ratio: Option<&str>) -> Option<String> {
    if let Some(s) = size.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    match aspect_ratio.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("1:1") | Some("square") => Some("1024x1024".to_string()),
        Some("16:9") | Some("3:2") | Some("4:3") | Some("landscape") => Some("1536x1024".to_string()),
        Some("9:16") | Some("2:3") | Some("3:4") | Some("portrait") => Some("1024x1536".to_string()),
        Some("auto") => Some("auto".to_string()),
        _ => None,
    }
}

/// Derives OpenAI/Codex `/images/generations` or `/images/edits` URL from a provider `base_url`.
pub fn build_openai_images_endpoint(base_url: &str, is_edit: bool) -> String {
    let mut trimmed = base_url.trim().trim_end_matches('/');
    for suffix in ["/responses", "/chat/completions", "/images/generations", "/images/edits"] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            trimmed = stripped.trim_end_matches('/');
        }
    }
    let op = if is_edit {
        "images/edits"
    } else {
        "images/generations"
    };
    if trimmed.ends_with("/v1")
        || trimmed.contains("/api/codex")
        || trimmed.contains("/backend-api/codex")
    {
        format!("{trimmed}/{op}")
    } else {
        format!("{trimmed}/v1/{op}")
    }
}

/// Derives OpenAI/Codex `/responses` URL from a provider `base_url`.
pub fn build_responses_endpoint(base_url: &str) -> String {
    let mut trimmed = base_url.trim().trim_end_matches('/');
    for suffix in ["/responses", "/chat/completions", "/images/generations", "/images/edits"] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            trimmed = stripped.trim_end_matches('/');
        }
    }
    if trimmed.ends_with("/v1")
        || trimmed.contains("/api/codex")
        || trimmed.contains("/backend-api/codex")
    {
        format!("{trimmed}/responses")
    } else {
        format!("{trimmed}/v1/responses")
    }
}

pub fn build_openai_generate_payload(
    model: &str,
    prompt: &str,
    size: Option<&str>,
    quality: Option<&str>,
    transparent_background: bool,
) -> Value {
    let mut payload = json!({
        "model": model,
        "prompt": prompt,
    });
    if let Some(sz) = size.map(str::trim).filter(|s| !s.is_empty()) {
        payload["size"] = Value::String(sz.to_string());
    }
    if let Some(q) = quality.map(str::trim).filter(|s| !s.is_empty()) {
        payload["quality"] = Value::String(q.to_ascii_lowercase());
    }
    if transparent_background {
        payload["background"] = Value::String("transparent".to_string());
    }
    payload
}

pub fn build_openai_edit_payload(
    model: &str,
    prompt: &str,
    reference_data_urls: &[String],
    size: Option<&str>,
    quality: Option<&str>,
    transparent_background: bool,
) -> Value {
    let images: Vec<Value> = reference_data_urls
        .iter()
        .map(|u| json!({ "image_url": u }))
        .collect();
    let mut payload = json!({
        "model": model,
        "prompt": prompt,
        "images": images,
    });
    if let Some(sz) = size.map(str::trim).filter(|s| !s.is_empty()) {
        payload["size"] = Value::String(sz.to_string());
    }
    if let Some(q) = quality.map(str::trim).filter(|s| !s.is_empty()) {
        payload["quality"] = Value::String(q.to_ascii_lowercase());
    }
    if transparent_background {
        payload["background"] = Value::String("transparent".to_string());
    }
    payload
}

pub fn parse_openai_images_response(body: &[u8]) -> Result<Vec<DecodedGeneratedImage>, String> {
    let val: Value = serde_json::from_slice(body)
        .map_err(|e| format!("解析 Images API 响应 JSON 失败：{e}"))?;
    let data = val
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "Images API 响应缺少 data 数组".to_string())?;
    let mut out = Vec::new();
    for item in data {
        let Some(b64) = item
            .get("b64_json")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let bytes = ha_types::base64_decode(b64)
            .map_err(|e| format!("Images API b64_json 解码失败：{e}"))?;
        let revised_prompt = item
            .get("revised_prompt")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let generation_id = item
            .get("generation_id")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        out.push(decode_image_bytes(bytes, revised_prompt, generation_id)?);
    }
    if out.is_empty() {
        return Err("Images API 响应未包含有效图片数据 (b64_json)".to_string());
    }
    Ok(out)
}

pub fn build_responses_image_gen_payload(
    model: &str,
    prompt: &str,
    reference_data_urls: &[String],
    size: Option<&str>,
    quality: Option<&str>,
    transparent_background: bool,
) -> Value {
    let mut content = vec![json!({
        "type": "input_text",
        "text": prompt,
    })];
    for url in reference_data_urls {
        content.push(json!({
            "type": "input_image",
            "image_url": url,
        }));
    }
    let mut tool = json!({ "type": "image_generation" });
    if let Some(sz) = size.map(str::trim).filter(|s| !s.is_empty()) {
        tool["size"] = Value::String(sz.to_string());
    }
    if let Some(q) = quality.map(str::trim).filter(|s| !s.is_empty()) {
        tool["quality"] = Value::String(q.to_ascii_lowercase());
    }
    if transparent_background {
        tool["background"] = Value::String("transparent".to_string());
    }
    json!({
        "model": model,
        "input": [{ "role": "user", "content": content }],
        "tools": [tool],
        "tool_choice": { "type": "image_generation" },
        "stream": false,
    })
}

pub fn extract_responses_image_calls(body: &Value) -> Result<Vec<DecodedGeneratedImage>, String> {
    let items = body
        .get("output")
        .and_then(Value::as_array)
        .ok_or_else(|| "Responses 响应缺少 output 数组".to_string())?;
    let mut out = Vec::new();
    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("image_generation_call") {
            continue;
        }
        let Some(b64) = item
            .get("result")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let bytes = ha_types::base64_decode(b64)
            .map_err(|e| format!("Responses image_generation_call result 解码失败：{e}"))?;
        let revised_prompt = item
            .get("revised_prompt")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let generation_id = item.get("id").and_then(Value::as_str).map(ToString::to_string);
        out.push(decode_image_bytes(bytes, revised_prompt, generation_id)?);
    }
    if out.is_empty() {
        return Err("Responses 响应未包含完成的 image_generation_call 图片".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        ha_types::base64_decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAIAAAADCAYAAAC56t6BAAAAEElEQVR42mP8z8BQz0AEYBxVSF+FABJADveWkH6oAAAAAElFTkSuQmCC",
        )
        .unwrap()
    }

    #[test]
    fn resolves_image_protocol_via_table_with_explicit_overrides() {
        assert_eq!(
            resolve_image_gen_protocol(None, "codex-oauth", Some("codex-responses")),
            (ImageGenWireProtocol::OpenAiImagesRest, true)
        );
        assert_eq!(
            resolve_image_gen_protocol(None, "agy", None),
            (ImageGenWireProtocol::AgyHeadlessImageGen, false)
        );
        assert_eq!(
            resolve_image_gen_protocol(None, "http", Some("responses")),
            (ImageGenWireProtocol::OpenAiImagesRest, true)
        );
        assert_eq!(
            resolve_image_gen_protocol(None, "http", Some("anthropic")),
            (ImageGenWireProtocol::Unsupported, false)
        );
        assert_eq!(
            resolve_image_gen_protocol(None, "pi", None),
            (ImageGenWireProtocol::Unsupported, false)
        );
        assert_eq!(
            resolve_image_gen_protocol(Some("responses-image"), "http", Some("responses")),
            (ImageGenWireProtocol::ResponsesImageTool, false)
        );
        assert_eq!(
            resolve_image_gen_protocol(Some("none"), "codex-oauth", Some("codex-responses")),
            (ImageGenWireProtocol::Unsupported, false)
        );
    }

    #[test]
    fn detects_magic_dimensions_and_decodes_openai_and_responses_payloads() {
        let png = tiny_png();
        assert_eq!(detect_image_magic(&png), Some(("image/png", "png")));
        assert_eq!(parse_image_dimensions(&png), Some((2, 3)));

        let b64 = ha_types::base64_encode(&png);
        let rest_body = serde_json::to_vec(&json!({
            "created": 1,
            "data": [{ "b64_json": b64, "generation_id": "gen-1", "revised_prompt": "a cat" }]
        }))
        .unwrap();
        let decoded = parse_openai_images_response(&rest_body).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].ext, "png");
        assert_eq!(decoded[0].width, Some(2));
        assert_eq!(decoded[0].height, Some(3));
        assert_eq!(decoded[0].generation_id.as_deref(), Some("gen-1"));
        assert_eq!(decoded[0].revised_prompt.as_deref(), Some("a cat"));

        let resp_body = json!({
            "output": [{
                "id": "ig_1",
                "type": "image_generation_call",
                "status": "completed",
                "revised_prompt": "a red fox",
                "result": b64,
            }]
        });
        let resp_decoded = extract_responses_image_calls(&resp_body).unwrap();
        assert_eq!(resp_decoded[0].generation_id.as_deref(), Some("ig_1"));
        assert_eq!(resp_decoded[0].revised_prompt.as_deref(), Some("a red fox"));
    }

    #[test]
    fn builds_endpoints_and_sizes() {
        assert_eq!(
            build_openai_images_endpoint("https://api.openai.com/v1/responses", false),
            "https://api.openai.com/v1/images/generations"
        );
        assert_eq!(
            build_openai_images_endpoint("https://chatgpt.com/backend-api/codex/responses", true),
            "https://chatgpt.com/backend-api/codex/images/edits"
        );
        assert_eq!(
            build_openai_images_endpoint("https://example.com/api/codex", false),
            "https://example.com/api/codex/images/generations"
        );
        assert_eq!(
            normalize_image_size(None, Some("16:9")).as_deref(),
            Some("1536x1024")
        );
        assert_eq!(
            normalize_image_size(None, Some("3:4")).as_deref(),
            Some("1024x1536")
        );
    }
}
