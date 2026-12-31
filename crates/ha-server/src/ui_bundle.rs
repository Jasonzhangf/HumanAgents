//! Manifest-driven UI bundle asset contract shared by static UI verification,
//! OTA UI activation and node-proxy bundle sync.
//!
//! `v2/ui-version.json` declares its bundle files in `bundleAssets` (relative path ->
//! `{ "bytes": N }`). Legacy flat WASM manifests without the map stay valid.

use serde_json::Value;
use std::path::Path;

/// Lower bound for legacy `.wasm` bundle assets; smaller payloads are treated as truncated.
pub const UI_BUNDLE_MIN_WASM_BYTES: u64 = 50_000;

const LEGACY_BUNDLE_ASSETS: &[&str] = &["index.html", "styles.css", "ha_ui.wasm"];

/// One manifest-declared bundle asset, relative to the `v2/` bundle root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleAsset {
    pub rel: String,
    pub bytes: Option<u64>,
}

/// Rejects empty, absolute, backslash or dot-segment paths that could escape the bundle root.
pub fn validate_bundle_asset_rel(rel: &str) -> Result<(), String> {
    if rel.is_empty() {
        return Err("asset path must not be empty".to_string());
    }
    if rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return Err(format!("asset path `{rel}` must be a relative POSIX path"));
    }
    for segment in rel.split('/') {
        if ha_operators::server_wire_op::is_non_canonical_bundle_segment(segment) {
            return Err(format!(
                "asset path `{rel}` contains a non-canonical segment"
            ));
        }
    }
    Ok(())
}

/// Resolves the asset files a v2 bundle must contain beyond `ui-version.json`.
pub fn bundle_assets_from_manifest(manifest: &Value) -> Result<Vec<BundleAsset>, String> {
    match manifest.get("bundleAssets") {
        None | Some(Value::Null) => Ok(LEGACY_BUNDLE_ASSETS
            .iter()
            .map(|rel| BundleAsset {
                rel: (*rel).to_string(),
                bytes: None,
            })
            .collect()),
        Some(Value::Object(map)) => {
            if map.is_empty() {
                return Err("bundleAssets must not be empty".to_string());
            }
            let mut assets = Vec::with_capacity(map.len());
            for (rel, meta) in map {
                validate_bundle_asset_rel(rel)?;
                let bytes = meta.get("bytes").and_then(Value::as_u64);
                assets.push(BundleAsset {
                    rel: rel.clone(),
                    bytes,
                });
            }
            if !assets.iter().any(|asset| asset.rel == "index.html") {
                return Err("bundleAssets must list index.html".to_string());
            }
            Ok(assets)
        }
        Some(_) => Err("bundleAssets must be an object".to_string()),
    }
}

/// Audits `bundle_dir` against every declared asset; returns one issue row per problem.
pub fn audit_bundle_assets(bundle_dir: &Path, assets: &[BundleAsset]) -> Vec<String> {
    let mut problems = Vec::new();
    for asset in assets {
        let path = bundle_dir.join(&asset.rel);
        let Ok(meta) = std::fs::metadata(&path) else {
            problems.push(format!("v2/{}", asset.rel));
            continue;
        };
        if !meta.is_file() {
            problems.push(format!("v2/{}", asset.rel));
            continue;
        }
        let actual = meta.len();
        if actual == 0 {
            problems.push(format!("v2/{} (empty)", asset.rel));
            continue;
        }
        if let Some(declared) = asset.bytes.filter(|declared| *declared != actual) {
            problems.push(format!(
                "v2/{} (size {actual} != manifest {declared})",
                asset.rel
            ));
            continue;
        }
        if asset.rel.ends_with(".wasm") && actual < UI_BUNDLE_MIN_WASM_BYTES {
            problems.push(format!(
                "v2/{} ({actual} bytes < {UI_BUNDLE_MIN_WASM_BYTES})",
                asset.rel
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_bundle_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ha-ui-bundle-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp bundle dir");
        dir
    }

    #[test]
    fn asset_paths_must_be_canonical_relative_posix_paths() {
        assert!(validate_bundle_asset_rel("assets/index-abc123.js").is_ok());
        assert!(validate_bundle_asset_rel("index.html").is_ok());
        for bad in [
            "",
            "/index.html",
            "../secret",
            "assets/../../x.js",
            "assets//x.js",
            "./x.js",
            "assets\\x.js",
        ] {
            assert!(
                validate_bundle_asset_rel(bad).is_err(),
                "must reject {bad:?}"
            );
        }
    }

    #[test]
    fn manifest_assets_support_nested_paths_and_legacy_flat_fallback() {
        let nested = json!({
            "uiVersion": "2.1.0-react",
            "bundleAssets": {
                "index.html": { "bytes": 100 },
                "assets/index-abc.js": { "bytes": 200 },
                "assets/index-abc.css": { "bytes": 300 }
            }
        });
        let assets = bundle_assets_from_manifest(&nested).expect("nested manifest parses");
        let rels: Vec<&str> = assets.iter().map(|a| a.rel.as_str()).collect();
        assert_eq!(
            rels,
            vec!["assets/index-abc.css", "assets/index-abc.js", "index.html"]
        );
        assert_eq!(assets[0].bytes, Some(300));

        let legacy = json!({ "uiVersion": "2.0.0-wasm" });
        let legacy_assets = bundle_assets_from_manifest(&legacy).expect("legacy manifest parses");
        let legacy_rels: Vec<&str> = legacy_assets.iter().map(|a| a.rel.as_str()).collect();
        assert_eq!(legacy_rels, vec!["index.html", "styles.css", "ha_ui.wasm"]);

        let traversal = json!({ "bundleAssets": { "index.html": {}, "../escape.js": {} } });
        assert!(bundle_assets_from_manifest(&traversal).is_err());
        let missing_index = json!({ "bundleAssets": { "assets/app.js": {} } });
        assert!(bundle_assets_from_manifest(&missing_index).is_err());
        let empty = json!({ "bundleAssets": {} });
        assert!(bundle_assets_from_manifest(&empty).is_err());
        let wrong_shape = json!({ "bundleAssets": ["index.html"] });
        assert!(bundle_assets_from_manifest(&wrong_shape).is_err());
    }

    #[test]
    fn audit_reports_missing_size_mismatch_and_truncated_wasm() {
        let dir = temp_bundle_dir("audit");
        std::fs::create_dir_all(dir.join("assets")).expect("create assets dir");
        std::fs::write(dir.join("index.html"), b"<html>ok</html>").expect("write index");
        std::fs::write(dir.join("assets/app.js"), b"console.log(1)").expect("write asset");
        std::fs::write(dir.join("assets/big.wasm"), vec![0u8; 10]).expect("write wasm");

        let assets = vec![
            BundleAsset {
                rel: "index.html".into(),
                bytes: None,
            },
            BundleAsset {
                rel: "assets/app.js".into(),
                bytes: Some(14),
            },
        ];
        assert!(audit_bundle_assets(&dir, &assets).is_empty());

        let problems = audit_bundle_assets(
            &dir,
            &[
                BundleAsset {
                    rel: "index.html".into(),
                    bytes: None,
                },
                BundleAsset {
                    rel: "assets/app.js".into(),
                    bytes: Some(999),
                },
                BundleAsset {
                    rel: "assets/missing.js".into(),
                    bytes: None,
                },
                BundleAsset {
                    rel: "assets/big.wasm".into(),
                    bytes: None,
                },
            ],
        );
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems
            .iter()
            .any(|p| p.contains("assets/app.js") && p.contains("!= manifest 999")));
        assert!(problems.iter().any(|p| p == "v2/assets/missing.js"));
        assert!(problems
            .iter()
            .any(|p| p.contains("assets/big.wasm") && p.contains("bytes <")));

        std::fs::remove_dir_all(&dir).expect("cleanup temp bundle dir");
    }
}
