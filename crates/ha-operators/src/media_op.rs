use appsdk_table_engine::find_rule;

struct ImageMimeExtRule {
    ext: &'static str,
    mime: &'static str,
}

// @table:decisions object=ImageMimeExtRule module=media_op
const IMAGE_MIME_BY_EXT_TABLE: &[ImageMimeExtRule] = &[
    ImageMimeExtRule { ext: "png", mime: "image/png" },
    ImageMimeExtRule { ext: "jpg", mime: "image/jpeg" },
    ImageMimeExtRule { ext: "jpeg", mime: "image/jpeg" },
    ImageMimeExtRule { ext: "webp", mime: "image/webp" },
    ImageMimeExtRule { ext: "gif", mime: "image/gif" },
];

pub fn image_mime_for_ext(raw: &str) -> Option<&'static str> {
    let normalized = raw
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    find_rule(IMAGE_MIME_BY_EXT_TABLE, |rule| rule.ext == normalized)
        .expect("IMAGE_MIME_BY_EXT_TABLE extensions must be unique")
        .map(|rule| rule.mime)
}
