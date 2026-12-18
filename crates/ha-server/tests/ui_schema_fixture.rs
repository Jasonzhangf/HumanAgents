//! Backend UI schema drift gate (U5 single-source-of-truth).
//!
//! `tests/fixtures/ui-schema.json` is the checked-in projection that frontend status tables are
//! validated against. It must be regenerated only through this binary when the backend tables
//! intentionally change:
//!
//! ```text
//! HA_UPDATE_UI_SCHEMA_FIXTURE=1 cargo test -p ha-server --test ui_schema_fixture
//! ```

use serde_json::Value;
use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/ui-schema.json")
}

#[test]
fn ui_schema_fixture_matches_backend_projection() {
    let current = ha_server::ui_schema_value();
    let path = fixture_path();
    if std::env::var("HA_UPDATE_UI_SCHEMA_FIXTURE").as_deref() == Ok("1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{}\n", serde_json::to_string_pretty(&current).unwrap()))
            .unwrap();
        eprintln!("[ui-schema] wrote fixture {}", path.display());
        return;
    }
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "missing {}: {err}\nregenerate with HA_UPDATE_UI_SCHEMA_FIXTURE=1 cargo test -p ha-server --test ui_schema_fixture",
            path.display()
        )
    });
    let fixture: Value = serde_json::from_str(&raw).expect("fixture must be valid JSON");
    assert_eq!(
        fixture, current,
        "tests/fixtures/ui-schema.json drifted from backend `GET /api/system/ui-schema`; \
         regenerate with HA_UPDATE_UI_SCHEMA_FIXTURE=1 cargo test -p ha-server --test ui_schema_fixture \
         and re-run UI tests"
    );
}
