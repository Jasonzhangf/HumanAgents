use ha_operators::code_intel;
use std::fs;
use std::path::PathBuf;

#[test]
fn code_intel_lang_mapping_and_filter_are_table_driven() {
    let symbols = include_str!("../src/code_intel/engine/symbols.rs");
    assert!(symbols.contains("@table:protocols object=CodeIntelLangSpec module=code_intel dir=spec"));
    assert!(symbols.contains("@table:protocols object=CodeIntelLangFilterRule module=code_intel dir=spec"));
    assert!(symbols.contains("CODE_INTEL_LANG_SPEC_TABLE"));
    assert!(symbols.contains("CODE_INTEL_LANG_FILTER_TABLE"));
    assert!(symbols.contains("appsdk_table_engine::find_rule"));
    assert!(!symbols.contains("match ext.to_ascii_lowercase().as_str()"));
    assert!(!symbols.contains("match filter.to_ascii_lowercase().as_str()"));
}

#[test]
fn code_intel_language_filter_preserves_extension_and_alias_behavior() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("batch30-code-intel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("demo.rs"), "pub fn rust_alpha() -> i32 { 1 }\n").unwrap();
    fs::write(root.join("demo.ts"), "export function tsAlpha() { return 1 }\n").unwrap();
    fs::write(root.join("notes.txt"), "plain text token\n").unwrap();

    let rust = code_intel::execute_with_logging(
        &[
            "symbols".into(),
            "--repo".into(),
            root.to_string_lossy().to_string(),
            "--language".into(),
            "rust".into(),
            "--limit".into(),
            "10".into(),
        ],
        None,
        None,
        None,
    )
    .unwrap();
    let rust_json: serde_json::Value = serde_json::from_str(&rust).unwrap();
    assert_eq!(rust_json["filesScanned"], 1);
    assert_eq!(rust_json["declarations"][0]["name"], "rust_alpha");

    let ts = code_intel::execute_with_logging(
        &[
            "symbols".into(),
            "--repo".into(),
            root.to_string_lossy().to_string(),
            "--language".into(),
            "typescript".into(),
            "--limit".into(),
            "10".into(),
        ],
        None,
        None,
        None,
    )
    .unwrap();
    let ts_json: serde_json::Value = serde_json::from_str(&ts).unwrap();
    assert_eq!(ts_json["filesScanned"], 1);
    assert_eq!(ts_json["declarations"][0]["name"], "tsAlpha");

    let text = code_intel::execute_with_logging(
        &[
            "search".into(),
            "--repo".into(),
            root.to_string_lossy().to_string(),
            "--language".into(),
            "text".into(),
            "--query".into(),
            "plain".into(),
            "--limit".into(),
            "10".into(),
        ],
        None,
        None,
        None,
    )
    .unwrap();
    let text_json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(text_json["filesScanned"], 1);
    assert_eq!(text_json["hits"].as_array().map(Vec::len), Some(1));

    let _ = fs::remove_dir_all(&root);
}
