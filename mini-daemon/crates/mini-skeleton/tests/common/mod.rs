//! Shared test harness helpers for `mini-skeleton` E2E integration tests.
//! Strictly uses `/Volumes/extension/tmp/humanagent/mini-daemon-skeleton-*` (never `/tmp` or live `~/.humanagent`).

use std::fs;
use std::path::{Path, PathBuf};

pub struct TempRoot(PathBuf);

impl TempRoot {
    pub fn new(label: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-daemon-skeleton-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("create temp test root");
        Self(dir)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("[test cleanup warn] {}: {err}", self.0.display());
            }
        }
    }
}
