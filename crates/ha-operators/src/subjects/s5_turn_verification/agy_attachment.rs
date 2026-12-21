// @chip:circuit-pure
use pipeline_runtime::operators::mux;

#[derive(Debug, Clone, Copy)]
struct AgyImageMimeExtRule {
    mime: &'static str,
    ext: &'static str,
}

// @table:decisions object=AgyImageMimeExt module=s5_turn_verification
// Declarative MIME -> file extension table evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const AGY_IMAGE_MIME_EXT_TABLE: &[AgyImageMimeExtRule] = &[
    AgyImageMimeExtRule { mime: "image/png", ext: "png" },
    AgyImageMimeExtRule { mime: "image/jpeg", ext: "jpg" },
    AgyImageMimeExtRule { mime: "image/jpg", ext: "jpg" },
    AgyImageMimeExtRule { mime: "image/webp", ext: "webp" },
    AgyImageMimeExtRule { mime: "image/gif", ext: "gif" },
    AgyImageMimeExtRule { mime: "image/bmp", ext: "bmp" },
    AgyImageMimeExtRule { mime: "image/avif", ext: "avif" },
    AgyImageMimeExtRule { mime: "image/svg+xml", ext: "svg" },
];

/// Validates an attached image `data_url` and maps its MIME type to a canonical file extension.
pub fn parse_agy_image_attachment<'a>(
    mime_type: &str,
    data_url: &'a str,
) -> Result<(&'static str, &'a str), String> {
    let body = data_url
        .trim()
        .strip_prefix("data:")
        .ok_or_else(|| "图片附件 dataUrl 缺少 `data:` 前缀".to_string())?;
    let (header_mime, b64_payload) = body
        .split_once(";base64,")
        .ok_or_else(|| "图片附件 dataUrl 缺少 `;base64,` 编码标记".to_string())?;
    let payload = b64_payload.trim();
    mux::mux2_lazy(
        payload.is_empty(),
        (),
        |_| Err("图片附件 base64 内容为空".to_string()),
        |_| Ok(()),
    )?;
    let normalized_mime = mux::mux2_owned(
        mime_type.trim().is_empty(),
        header_mime.trim().to_ascii_lowercase(),
        mime_type.trim().to_ascii_lowercase(),
    );
    let rule = appsdk_table_engine::find_rule(AGY_IMAGE_MIME_EXT_TABLE, |r| {
        r.mime == normalized_mime
    })
    .expect("AGY_IMAGE_MIME_EXT_TABLE is mutually exclusive")
    .ok_or_else(|| format!("不支持的图片 MIME 类型：{normalized_mime}"))?;
    Ok((rule.ext, payload))
}
