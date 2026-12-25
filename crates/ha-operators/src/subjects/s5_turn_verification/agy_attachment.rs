// @chip:circuit-pure
use pipeline_runtime::operators::mux;

// @table:decisions object=AgyImageMimeExt module=s5_turn_verification
// Declarative MIME -> file extension table evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const AGY_IMAGE_MIME_EXT_TABLE: &[(&'static str, &'static str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/jpg", "jpg"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
    ("image/bmp", "bmp"),
    ("image/avif", "avif"),
    ("image/svg+xml", "svg"),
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
        r.0 == normalized_mime
    })
    .expect("AGY_IMAGE_MIME_EXT_TABLE is mutually exclusive")
    .ok_or_else(|| format!("不支持的图片 MIME 类型：{normalized_mime}"))?;
    Ok((rule.1, payload))
}
