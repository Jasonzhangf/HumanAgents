#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../build.rs"]
mod config_build;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const SINK: &str = concat!("let ", "_ = ");

fn fixture(label: &str, source: &str) -> PathBuf {
    let base = if Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir()
    };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("config_gate_{}_{}_{}", label, std::process::id(), id));
    fs::create_dir_all(dir.join("src")).expect("create fixture src");
    fs::write(dir.join("src/lib.rs"), source).expect("write fixture");
    dir
}

#[test]
fn config_gate_rejects_g1_manual_table_scan() {
    let source = format!(
        "pub fn bypass() {{ {SINK}FOO_TABLE.iter().any(|_| true); }}\npub fn table_rows() {{}}\n"
    );
    let dir = fixture("g1", &source);
    let err = config_build::check_crate_dir(&dir).expect_err("config must reject G1");
    let joined = err.join("\n");
    assert!(joined.contains("[G1]"), "expected G1 in:\n{}", joined);
    assert_eq!(err.len(), 2, "expected 2 G1 violations, got:\n{}", joined);
    fs::remove_dir_all(&dir).expect("remove temp dir");
}
