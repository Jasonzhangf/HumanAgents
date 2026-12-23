//! Unified multi-provider image generation runtime orchestrator.
//!
//! Reads configured `subagent_defaults["image_gen"]` + `provider_pool` + `[image_generation]`,
//! resolves wire protocol through `ha_operators::image_gen_op::IMAGE_GEN_PROTOCOL_TABLE`,
//! executes OpenAI/Codex Images REST, OpenAI Responses `image_generation` tool, or AGY
//! headless `image-generator` (Nano Banana), persists magic-byte verified output under
//! `~/Downloads/humanagent-images` (configurable), emits `image.generated`, and automatically
//! pushes generated images to paired mobile device(s) via ZTerm (default `true`).

use crate::KernelRuntime;
use ha_config::{ImageGenerationConfig, ProviderPoolEntry};
use ha_operators::image_gen_op::{
    build_openai_edit_payload, build_openai_generate_payload, build_openai_images_endpoint,
    build_responses_endpoint, build_responses_image_gen_payload, decode_image_bytes,
    detect_image_magic, extract_responses_image_calls, normalize_image_size,
    parse_openai_images_response, resolve_image_gen_protocol, DecodedGeneratedImage,
    ImageGenWireProtocol,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;
use pipeline_runtime::operators::parse_gate;

const DEFAULT_OPENAI_IMAGE_MODEL: &str = "gpt-image-2";
const DEFAULT_AGY_IMAGE_MODEL: &str = "gemini-2.5-flash";
const MAX_REFERENCE_IMAGES: usize = 5;

#[derive(Debug, Clone)]
pub struct ImageGenerateArgs {
    pub prompt: String,
    pub reference_images: Vec<String>,
    pub size: Option<String>,
    pub aspect_ratio: Option<String>,
    pub quality: Option<String>,
    pub transparent_background: bool,
    pub output_path: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub deliver_to_mobile: Option<bool>,
}

#[derive(Debug, Clone)]
struct ImageCandidate {
    entry: ProviderPoolEntry,
    model: String,
    wire: ImageGenWireProtocol,
    fallback_responses_tool: bool,
}

fn parse_provider_model_spec(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Some((p, m)) = trimmed.split_once('/') {
        let pid = p.trim();
        let mdl = m.trim();
        if !pid.is_empty() && !mdl.is_empty() {
            return (pid.to_string(), Some(mdl.to_string()));
        }
    }
    (trimmed.to_string(), None)
}

fn sanitize_slug(prompt: &str) -> String {
    let mut out = String::new();
    for ch in prompt.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == ' ' || ch == '-' || ch == '_') && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 28 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "image".to_string()
    } else {
        trimmed.to_string()
    }
}

fn temp_staging_root() -> PathBuf {
    let preferred = PathBuf::from("/Volumes/extension/tmp/humanagent");
    if preferred.parent().is_some_and(|p| p.exists()) {
        preferred
    } else {
        std::env::temp_dir().join("humanagent")
    }
}

fn resolve_default_model_for_entry(
    entry: &ProviderPoolEntry,
    wire: ImageGenWireProtocol,
    explicit_model: Option<&str>,
) -> String {
    if let Some(m) = parse_gate::first_non_empty(&[explicit_model.as_deref()]) {
        return m.to_string();
    }
    if wire == ImageGenWireProtocol::AgyHeadlessImageGen {
        return entry
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_AGY_IMAGE_MODEL)
            .to_string();
    }
    // Prefer an image model already listed in `entry.models`, else default gpt-image-2.
    if let Some(img_model) = entry
        .models
        .iter()
        .find(|m| {
            let l = m.to_ascii_lowercase();
            l.contains("image") || l.contains("dall-e") || l.contains("imagen")
        })
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return img_model.to_string();
    }
    entry
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && (s.to_ascii_lowercase().contains("image")
                    || wire == ImageGenWireProtocol::ResponsesImageTool)
        })
        .unwrap_or(DEFAULT_OPENAI_IMAGE_MODEL)
        .to_string()
}

fn resolve_image_candidates(
    pool: &std::collections::BTreeMap<String, ProviderPoolEntry>,
    subagent_defaults: &std::collections::BTreeMap<String, ha_config::SubagentDefaultConfig>,
    img_cfg: &ImageGenerationConfig,
    explicit_provider: Option<&str>,
    explicit_model: Option<&str>,
) -> Vec<ImageCandidate> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let mut push_candidate = |pid: &str, model_opt: Option<&str>, strict_explicit: bool| {
        let Some(entry) = pool.get(pid) else {
            return;
        };
        if !entry.enabled && !strict_explicit {
            return;
        }
        let override_proto = img_cfg.provider_protocols.get(pid).map(String::as_str);
        let (wire, fb_resp) = resolve_image_gen_protocol(
            override_proto,
            &entry.kind,
            entry.protocol.as_deref(),
        );
        if wire == ImageGenWireProtocol::Unsupported {
            return;
        }
        let model = resolve_default_model_for_entry(entry, wire, model_opt);
        let key = format!("{pid}::{model}");
        if seen.insert(key) {
            out.push(ImageCandidate {
                entry: entry.clone(),
                model,
                wire,
                fallback_responses_tool: fb_resp,
            });
        }
    };

    if let Some(ep) = parse_gate::first_non_empty(&[explicit_provider.as_deref()]) {
        if let Some(entry) = pool.get(ep) {
            let override_proto = img_cfg.provider_protocols.get(ep).map(String::as_str);
            let (wire, fb_resp) = resolve_image_gen_protocol(
                override_proto,
                &entry.kind,
                entry.protocol.as_deref(),
            );
            if wire != ImageGenWireProtocol::Unsupported {
                let model = resolve_default_model_for_entry(entry, wire, explicit_model);
                return vec![ImageCandidate {
                    entry: entry.clone(),
                    model,
                    wire,
                    fallback_responses_tool: fb_resp,
                }];
            }
        }
    }

    if let Some(role_cfg) = subagent_defaults.get("image_gen") {
        if let Some(p) = parse_gate::first_non_empty(&[role_cfg.provider.as_deref()]) {
            push_candidate(p, explicit_model.or(role_cfg.model.as_deref()), false);
        }
        if let Some(fp) = role_cfg
            .fallback_provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            push_candidate(fp, role_cfg.fallback_model.as_deref(), false);
        }
        for spec in &role_cfg.fallback_providers {
            let (pid, mdl) = parse_provider_model_spec(spec);
            if !pid.is_empty() {
                push_candidate(&pid, mdl.as_deref(), false);
            }
        }
    }

    // Append remaining capable enabled pool entries deterministically:
    // explicit protocol override first, then OpenAI/Codex REST, then AGY.
    let mut extras: Vec<(&ProviderPoolEntry, ImageGenWireProtocol, bool, u8)> = pool
        .values()
        .filter(|e| e.enabled)
        .filter_map(|e| {
            let ov = img_cfg.provider_protocols.get(&e.id).map(String::as_str);
            let (wire, fb) = resolve_image_gen_protocol(ov, &e.kind, e.protocol.as_deref());
            if wire == ImageGenWireProtocol::Unsupported {
                return None;
            }
            let rank = if ov.is_some_and(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("auto")) {
                0
            } else {
                match wire {
                    ImageGenWireProtocol::OpenAiImagesRest => 1,
                    ImageGenWireProtocol::ResponsesImageTool => 2,
                    ImageGenWireProtocol::AgyHeadlessImageGen => 3,
                    ImageGenWireProtocol::Unsupported => 9,
                }
            };
            Some((e, wire, fb, rank))
        })
        .collect();
    extras.sort_by(|a, b| a.3.cmp(&b.3).then_with(|| a.0.id.cmp(&b.0.id)));
    for (entry, wire, fb, _) in extras {
        let model = resolve_default_model_for_entry(entry, wire, explicit_model);
        let key = format!("{}::{model}", entry.id);
        if seen.insert(key) {
            out.push(ImageCandidate {
                entry: entry.clone(),
                model,
                wire,
                fallback_responses_tool: fb,
            });
        }
    }
    out
}

fn extract_image_paths_from_text(text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let exts = [".png", ".jpg", ".jpeg", ".webp", ".gif"];
    for raw_tok in text.split(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';')
    }) {
        let tok = raw_tok
            .strip_prefix("file://")
            .unwrap_or(raw_tok)
            .trim_end_matches('.');
        if !tok.starts_with('/') {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if exts.iter().any(|e| lower.ends_with(e)) {
            let p = PathBuf::from(tok);
            if p.is_file() && !found.contains(&p) {
                found.push(p);
            }
        }
    }
    found
}

fn newest_image_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return None;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() {
            continue;
        }
        let lower = p
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(lower.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
            continue;
        }
        if let Ok(meta) = ent.metadata() {
            if let Ok(mtime) = meta.modified() {
                if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
                    best = Some((mtime, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

impl KernelRuntime {
    async fn build_image_provider_headers(
        &self,
        entry: &ProviderPoolEntry,
    ) -> Result<(String, reqwest::header::HeaderMap), String> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        for (k, v) in &entry.headers {
            if let (Ok(hk), Ok(hv)) = (
                reqwest::header::HeaderName::from_bytes(k.trim().as_bytes()),
                reqwest::header::HeaderValue::from_str(v.trim()),
            ) {
                headers.insert(hk, hv);
            }
        }
        let base_url = if entry.kind == "codex-oauth" {
            let tok = self.get_fresh_codex_oauth_token(&entry.id).await?;
            let auth_val = format!("Bearer {}", tok.access_token);
            let hv = reqwest::header::HeaderValue::from_str(&auth_val)
                .map_err(|e| format!("invalid Codex auth header: {e}"))?;
            headers.insert(reqwest::header::AUTHORIZATION, hv);
            if let Some(acct) = tok.account_id.as_deref().filter(|s| !s.trim().is_empty()) {
                if let Ok(hv) = reqwest::header::HeaderValue::from_str(acct) {
                    headers.insert("chatgpt-account-id", hv);
                }
            }
            entry
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("https://chatgpt.com/backend-api/codex")
                .to_string()
        } else {
            let base = entry
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(self.config.default_endpoint.base_url.as_str())
                .to_string();
            let key = entry
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    self.config
                        .default_endpoint
                        .api_key
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            if let Some(k) = key {
                let auth_val = format!("Bearer {k}");
                if let Ok(hv) = reqwest::header::HeaderValue::from_str(&auth_val) {
                    headers.insert(reqwest::header::AUTHORIZATION, hv);
                }
            }
            base
        };
        Ok((base_url, headers))
    }

    fn load_reference_image_data_urls(
        &self,
        raw_paths: &[String],
        hint_cwd: Option<&str>,
    ) -> Result<Vec<String>, String> {
        if raw_paths.len() > MAX_REFERENCE_IMAGES {
            return Err(format!("参考图最多支持 {MAX_REFERENCE_IMAGES} 张"));
        }
        let mut urls = Vec::with_capacity(raw_paths.len());
        for raw in raw_paths {
            let resolved = self
                .resolve_doc_path_in_workspaces(raw, hint_cwd)
                .ok_or_else(|| format!("找不到参考图：{raw}"))?;
            let bytes = std::fs::read(&resolved)
                .map_err(|e| format!("读取参考图失败 {}: {e}", resolved.display()))?;
            let (mime, _) = detect_image_magic(&bytes)
                .ok_or_else(|| format!("参考图不是有效的 PNG/JPEG/WebP/GIF: {}", resolved.display()))?;
            urls.push(format!("data:{mime};base64,{}", ha_types::base64_encode(&bytes)));
        }
        Ok(urls)
    }

    async fn execute_openai_images_rest(
        &self,
        cand: &ImageCandidate,
        prompt: &str,
        ref_urls: &[String],
        size: Option<&str>,
        quality: Option<&str>,
        transparent_bg: bool,
    ) -> Result<(Vec<DecodedGeneratedImage>, bool), String> {
        let (base_url, headers) = self.build_image_provider_headers(&cand.entry).await?;
        let is_edit = !ref_urls.is_empty();
        let url = build_openai_images_endpoint(&base_url, is_edit);
        let payload = if is_edit {
            build_openai_edit_payload(&cand.model, prompt, ref_urls, size, quality, transparent_bg)
        } else {
            build_openai_generate_payload(&cand.model, prompt, size, quality, transparent_bg)
        };
        let timeout_ms = cand.entry.timeout_ms.unwrap_or(180_000).max(30_000);
        let resp = self
            .client
            .post(&url)
            .headers(headers)
            .timeout(Duration::from_millis(timeout_ms))
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Images REST 请求失败 ({url}): {e}"))?;
        let status = resp.status();
        let body = resp
            .bytes()
            .await
            .map_err(|e| format!("读取 Images REST 响应失败：{e}"))?;
        if !status.is_success() {
            let preview: String = String::from_utf8_lossy(&body).chars().take(400).collect();
            let unsupported = matches!(status.as_u16(), 404 | 405 | 501);
            return Err(format!(
                "{}Images REST HTTP {} ({url}): {preview}",
                if unsupported { "__UNSUPPORTED__:" } else { "" },
                status.as_u16()
            ));
        }
        let images = parse_openai_images_response(&body)?;
        Ok((images, false))
    }

    async fn execute_responses_image_tool(
        &self,
        cand: &ImageCandidate,
        prompt: &str,
        ref_urls: &[String],
        size: Option<&str>,
        quality: Option<&str>,
        transparent_bg: bool,
    ) -> Result<Vec<DecodedGeneratedImage>, String> {
        let (base_url, headers) = self.build_image_provider_headers(&cand.entry).await?;
        let url = build_responses_endpoint(&base_url);
        let payload = build_responses_image_gen_payload(
            &cand.model,
            prompt,
            ref_urls,
            size,
            quality,
            transparent_bg,
        );
        let timeout_ms = cand.entry.timeout_ms.unwrap_or(240_000).max(60_000);
        let resp = self
            .client
            .post(&url)
            .headers(headers)
            .timeout(Duration::from_millis(timeout_ms))
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("Responses 生图请求失败 ({url}): {e}"))?;
        let status = resp.status();
        let raw_text = resp
            .text()
            .await
            .map_err(|e| format!("读取 Responses 生图响应失败：{e}"))?;
        if !status.is_success() {
            let preview: String = raw_text.chars().take(400).collect();
            return Err(format!("Responses 生图 HTTP {} ({url}): {preview}", status.as_u16()));
        }
        if let Ok(json_val) = serde_json::from_str::<Value>(&raw_text) {
            return extract_responses_image_calls(&json_val);
        }
        // Handle SSE-wrapped Responses endpoints returning `response.output_item.done` / `response.completed`.
        let mut collected = Vec::new();
        for block in raw_text.split("\n\n") {
            let mut data_lines = Vec::new();
            for line in block.lines() {
                if let Some(d) = line.strip_prefix("data:") {
                    let trimmed = d.trim();
                    if !trimmed.is_empty() && trimmed != "[DONE]" {
                        data_lines.push(trimmed);
                    }
                }
            }
            if data_lines.is_empty() {
                continue;
            }
            let joined = data_lines.join("\n");
            let Ok(ev) = serde_json::from_str::<Value>(&joined) else {
                continue;
            };
            let ty = ev.get("type").and_then(Value::as_str).unwrap_or("");
            if ty == "response.output_item.done" {
                if let Some(item) = ev.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("image_generation_call") {
                        if let Ok(imgs) = extract_responses_image_calls(&json!({ "output": [item] })) {
                            collected.extend(imgs);
                        }
                    }
                }
            } else if matches!(ty, "response.completed" | "response.done") && collected.is_empty() {
                if let Some(r) = ev.get("response") {
                    if let Ok(imgs) = extract_responses_image_calls(r) {
                        collected.extend(imgs);
                    }
                }
            }
        }
        if collected.is_empty() {
            return Err("Responses 生图响应未返回有效图片".to_string());
        }
        Ok(collected)
    }

    async fn execute_agy_headless_image_gen(
        &self,
        cand: &ImageCandidate,
        prompt: &str,
        ref_paths: &[String],
        size: Option<&str>,
        aspect_ratio: Option<&str>,
    ) -> Result<Vec<DecodedGeneratedImage>, String> {
        let bin = self
            .cli_backend_plugin("agy")
            .ok_or_else(|| "AGY CLI 插件未加载".to_string())?
            .resolve_binary_path()?;
        let stage_dir = temp_staging_root().join(format!("imagegen-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&stage_dir)
            .map_err(|e| format!("创建 AGY 生图临时目录失败 {}: {e}", stage_dir.display()))?;
        let target_hint = stage_dir.join("output.png");
        let refs_note = if ref_paths.is_empty() {
            String::new()
        } else {
            format!("\nReference image paths: {}", ref_paths.join(", "))
        };
        let ratio_note = aspect_ratio
            .or(size)
            .map(|s| format!("\nRequested size/aspect ratio: {s}"))
            .unwrap_or_default();
        let brief = format!(
            "Invoke the native image-generator subagent (Nano Banana) to generate the following image, \
             save it to disk (inside {} if possible), and reply ONLY with the exact absolute file path of the saved image.\n\
             Prompt: {prompt}{ratio_note}{refs_note}\nSuggested destination: {}",
            stage_dir.display(),
            target_hint.display()
        );
        let timeout_ms = cand.entry.timeout_ms.unwrap_or(240_000).max(60_000);
        let output_fut = tokio::process::Command::new(&bin)
            .current_dir(&stage_dir)
            .arg("--model")
            .arg(&cand.model)
            .arg("--dangerously-skip-permissions")
            .arg("--output-format")
            .arg("stream-json")
            .arg(format!("--print={brief}"))
            .output();
        let output = tokio::time::timeout(Duration::from_millis(timeout_ms), output_fut)
            .await
            .map_err(|_| format!("AGY 生图超时（{}s）", timeout_ms / 1000))?
            .map_err(|e| format!("启动 AGY 生图进程失败：{e}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let mut candidate_paths = extract_image_paths_from_text(&stdout);
        if candidate_paths.is_empty() {
            if let Some(p) = newest_image_in_dir(&stage_dir) {
                candidate_paths.push(p);
            }
        }
        if candidate_paths.is_empty() {
            if let Err(err) = std::fs::remove_dir_all(&stage_dir) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!(
                        "[ha-runtime][image_gen] remove_dir_all {} failed: {err}",
                        stage_dir.display()
                    );
                }
            }
            let preview: String = if !stderr.trim().is_empty() {
                stderr.chars().take(400).collect()
            } else {
                stdout.chars().take(400).collect()
            };
            return Err(format!(
                "AGY 生图未产出有效图片文件 (exit {:?}): {preview}",
                output.status.code()
            ));
        }
        let mut decoded = Vec::new();
        for p in candidate_paths {
            let bytes = std::fs::read(&p)
                .map_err(|e| format!("读取 AGY 生成图片失败 {}: {e}", p.display()))?;
            decoded.push(decode_image_bytes(bytes, None, None)?);
        }
        if let Err(err) = std::fs::remove_dir_all(&stage_dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "[ha-runtime][image_gen] remove_dir_all {} failed: {err}",
                    stage_dir.display()
                );
            }
        }
        Ok(decoded)
    }

    pub async fn generate_and_deliver_image(
        &self,
        task_id: &str,
        hint_cwd: Option<&str>,
        args: ImageGenerateArgs,
    ) -> Result<Value, String> {
        let prompt = args.prompt.trim();
        if prompt.is_empty() {
            return Err("image.generate requires non-empty `prompt`".to_string());
        }
        let (pool, subagent_defaults, img_cfg) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            (
                st.provider_pool.clone(),
                st.subagent_defaults.clone(),
                st.image_generation.clone(),
            )
        };
        let candidates = resolve_image_candidates(
            &pool,
            &subagent_defaults,
            &img_cfg,
            args.provider_id.as_deref(),
            args.model.as_deref(),
        );
        if candidates.is_empty() {
            return Err(
                "未配置可用的生图 Provider；请在「设置 → Provider」中添加 OpenAI/Codex/AGY 或在生图角色槽位指定可用模型"
                    .to_string(),
            );
        }
        let size = normalize_image_size(
            args.size.as_deref().or(img_cfg.default_size.as_deref()),
            args.aspect_ratio.as_deref(),
        );
        let quality = args
            .quality
            .as_deref()
            .or(img_cfg.default_quality.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        // Pre-validate & encode reference images once when any REST/Responses candidate exists.
        let need_data_urls = candidates.iter().any(|c| {
            matches!(
                c.wire,
                ImageGenWireProtocol::OpenAiImagesRest | ImageGenWireProtocol::ResponsesImageTool
            )
        });
        let ref_urls = if need_data_urls && !args.reference_images.is_empty() {
            self.load_reference_image_data_urls(&args.reference_images, hint_cwd)?
        } else {
            Vec::new()
        };

        let mut errors = Vec::new();
        let mut produced: Option<(ImageCandidate, Vec<DecodedGeneratedImage>, &'static str)> = None;
        for cand in &candidates {
            let res = match cand.wire {
                ImageGenWireProtocol::OpenAiImagesRest => {
                    match self
                        .execute_openai_images_rest(
                            cand,
                            prompt,
                            &ref_urls,
                            size.as_deref(),
                            quality.as_deref(),
                            args.transparent_background,
                        )
                        .await
                    {
                        Ok((imgs, _)) => Ok((imgs, "openai-images")),
                        Err(err) if cand.fallback_responses_tool && err.starts_with("__UNSUPPORTED__:") => {
                            self.execute_responses_image_tool(
                                cand,
                                prompt,
                                &ref_urls,
                                size.as_deref(),
                                quality.as_deref(),
                                args.transparent_background,
                            )
                            .await
                            .map(|imgs| (imgs, "responses-image"))
                        }
                        Err(err) => Err(err.trim_start_matches("__UNSUPPORTED__:").to_string()),
                    }
                }
                ImageGenWireProtocol::ResponsesImageTool => self
                    .execute_responses_image_tool(
                        cand,
                        prompt,
                        &ref_urls,
                        size.as_deref(),
                        quality.as_deref(),
                        args.transparent_background,
                    )
                    .await
                    .map(|imgs| (imgs, "responses-image")),
                ImageGenWireProtocol::AgyHeadlessImageGen => self
                    .execute_agy_headless_image_gen(
                        cand,
                        prompt,
                        &args.reference_images,
                        size.as_deref(),
                        args.aspect_ratio.as_deref(),
                    )
                    .await
                    .map(|imgs| (imgs, "agy-image")),
                ImageGenWireProtocol::Unsupported => continue,
            };
            match res {
                Ok((imgs, used_proto)) if !imgs.is_empty() => {
                    produced = Some((cand.clone(), imgs, used_proto));
                    break;
                }
                Ok(_) => errors.push(format!("{}/{}: 未返回图片", cand.entry.id, cand.model)),
                Err(err) => errors.push(format!("{}/{}: {err}", cand.entry.id, cand.model)),
            }
        }

        let Some((used_cand, imgs, used_proto)) = produced else {
            return Err(format!("所有生图通道均失败：{}", errors.join(" | ")));
        };
        let img = &imgs[0];

        let out_dir = self.effective_image_output_dir_from_cfg(&img_cfg);
        std::fs::create_dir_all(&out_dir)
            .map_err(|e| format!("创建生图保存目录失败 {}: {e}", out_dir.display()))?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let slug = sanitize_slug(prompt);
        let short_id = &Uuid::new_v4().simple().to_string()[..6];
        let saved_path = out_dir.join(format!("{stamp}-{slug}-{short_id}.{}", img.ext));
        std::fs::write(&saved_path, &img.bytes)
            .map_err(|e| format!("保存生成图片失败 {}: {e}", saved_path.display()))?;

        let workspace_copy_path = if let Some(req_out) = args
            .output_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut dest = PathBuf::from(req_out);
            if dest.is_relative() {
                if let Some(cwd) = parse_gate::first_non_empty(&[hint_cwd.as_deref()]) {
                    dest = PathBuf::from(cwd).join(dest);
                }
            }
            if dest.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref()
                != Some(img.ext)
            {
                dest.set_extension(img.ext);
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建工作区图片目录失败 {}: {e}", parent.display()))?;
            }
            std::fs::write(&dest, &img.bytes)
                .map_err(|e| format!("写入工作区副本失败 {}: {e}", dest.display()))?;
            Some(dest.to_string_lossy().to_string())
        } else {
            None
        };

        let should_deliver = args
            .deliver_to_mobile
            .unwrap_or(img_cfg.auto_deliver_to_mobile);
        let mobile_delivery = if should_deliver {
            let caption: String = prompt.chars().take(120).collect();
            match self
                .zterm_deliver_local_file(
                    &saved_path,
                    Some("mobile"),
                    Some(&caption),
                    Some("HumanAgent 生图"),
                    Some(task_id),
                )
                .await
            {
                Ok(receipt) => receipt,
                Err(err) => json!({
                    "ok": false,
                    "error": err,
                }),
            }
        } else {
            json!({
                "ok": true,
                "skipped": true,
            })
        };

        let result = json!({
            "ok": true,
            "path": saved_path.to_string_lossy(),
            "workspaceCopyPath": workspace_copy_path,
            "fileName": saved_path.file_name().map(|n| n.to_string_lossy().to_string()),
            "mime": img.mime,
            "width": img.width,
            "height": img.height,
            "bytes": img.bytes.len(),
            "providerId": used_cand.entry.id,
            "model": used_cand.model,
            "protocol": used_proto,
            "revisedPrompt": img.revised_prompt,
            "generationId": img.generation_id,
            "mobileDelivery": mobile_delivery,
        });

        self.broadcast_update(
            "image.generated",
            json!({
                "taskId": task_id,
                "image": result,
            }),
        );
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn mk_entry(id: &str, kind: &str, protocol: Option<&str>, base_url: Option<&str>, model: Option<&str>) -> ProviderPoolEntry {
        ProviderPoolEntry {
            id: id.into(),
            kind: kind.into(),
            label: None,
            enabled: true,
            protocol: protocol.map(Into::into),
            base_url: base_url.map(Into::into),
            api_key: Some("test-key".into()),
            profile: None,
            model: model.map(Into::into),
            models: Vec::new(),
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: Some(15_000),
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            max_tokens: ha_config::DEFAULT_MAX_OUTPUT_TOKENS,
        }
    }

    #[test]
    fn resolve_image_candidates_respects_role_fallback_and_skips_unsupported() {
        let mut pool = BTreeMap::new();
        pool.insert("pi-main".into(), mk_entry("pi-main", "pi", None, None, Some("pi-1")));
        pool.insert("claude-http".into(), mk_entry("claude-http", "http", Some("anthropic"), Some("https://a.example"), Some("claude-4")));
        pool.insert("codex-http".into(), mk_entry("codex-http", "http", Some("responses"), Some("https://o.example/v1/responses"), Some("gpt-5.4")));
        pool.insert("agy-nano".into(), mk_entry("agy-nano", "agy", None, None, Some("gemini-2.5-flash")));

        let mut defaults = BTreeMap::new();
        defaults.insert(
            "image_gen".into(),
            ha_config::SubagentDefaultConfig {
                provider: Some("codex-http".into()),
                model: Some("gpt-image-2".into()),
                fallback_provider: Some("agy-nano".into()),
                fallback_model: Some("gemini-2.5-flash".into()),
                ..Default::default()
            },
        );
        let img_cfg = ImageGenerationConfig::default();
        let cands = resolve_image_candidates(&pool, &defaults, &img_cfg, None, None);
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0].entry.id, "codex-http");
        assert_eq!(cands[0].model, "gpt-image-2");
        assert_eq!(cands[0].wire, ImageGenWireProtocol::OpenAiImagesRest);
        assert!(cands[0].fallback_responses_tool);
        assert_eq!(cands[1].entry.id, "agy-nano");
        assert_eq!(cands[1].wire, ImageGenWireProtocol::AgyHeadlessImageGen);
    }

    #[tokio::test]
    async fn generate_image_falls_back_from_404_images_rest_to_responses_and_saves_png() {
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAADCAYAAAC56t6BAAAAEElEQVR42mP8z8BQz0AEYBxVSF+FABJADveWkH6oAAAAAElFTkSuQmCC";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // Request 1: /v1/images/generations -> 404
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.contains("POST /v1/images/generations") {
                    "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":\"not found\"}".to_string()
                } else {
                    let body = json!({
                        "output": [{
                            "id": "ig_test_1",
                            "type": "image_generation_call",
                            "status": "completed",
                            "revised_prompt": "tiny test png",
                            "result": png_b64,
                        }]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                if let Err(err) = sock.write_all(resp.as_bytes()).await {
                    eprintln!("[ha-runtime][image_gen] mock write_all failed: {err}");
                }
            }
        });

        let root = temp_staging_root().join(format!("ha-imggen-test-{}", Uuid::new_v4().simple()));
        let out_dir = root.join("downloads");
        std::fs::create_dir_all(&root).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(root.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        {
            let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.clear();
            st.provider_pool.insert(
                "mock-openai".into(),
                mk_entry(
                    "mock-openai",
                    "http",
                    Some("responses"),
                    Some(&format!("http://{addr}/v1/responses")),
                    Some("gpt-image-2"),
                ),
            );
            st.image_generation.output_dir = Some(out_dir.clone());
            st.image_generation.auto_deliver_to_mobile = false;
        }
        let res = rt
            .generate_and_deliver_image(
                "task-test-img",
                None,
                ImageGenerateArgs {
                    prompt: "tiny test png".into(),
                    reference_images: Vec::new(),
                    size: Some("1024x1024".into()),
                    aspect_ratio: None,
                    quality: Some("low".into()),
                    transparent_background: false,
                    output_path: None,
                    provider_id: Some("mock-openai".into()),
                    model: None,
                    deliver_to_mobile: Some(false),
                },
            )
            .await
            .expect("image gen should fall back to responses tool");
        assert_eq!(res["ok"], true);
        assert_eq!(res["protocol"], "responses-image");
        assert_eq!(res["mime"], "image/png");
        assert_eq!(res["width"], 2);
        assert_eq!(res["height"], 3);
        let saved = PathBuf::from(res["path"].as_str().unwrap());
        assert!(saved.starts_with(&out_dir));
        assert!(saved.is_file());
        if let Err(err) = std::fs::remove_dir_all(&root) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "[ha-runtime][image_gen] remove_dir_all {} failed: {err}",
                    root.display()
                );
            }
        }
    }
}
