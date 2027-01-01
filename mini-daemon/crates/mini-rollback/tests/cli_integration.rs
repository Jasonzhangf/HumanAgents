use mini_rollback::{
    atomic_write_ptr, read_ptr, stage_pending, ACTIVE_PTR, CRASH_COUNT_FILE, LKG_PTR, PENDING_PTR,
};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-daemon-store-cli-{label}-{}-{seq}",
            std::process::id()
        ));
        if p.exists() {
            fs::remove_dir_all(&p).unwrap();
        }
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup failed {}: {err}", self.0.display());
            }
        }
    }
}

#[test]
fn cli_status_force_and_check_roundtrip() {
    let dir = TempDir::new("cli");
    let bin = env!("CARGO_BIN_EXE_mini-rollback");

    let k_slot = dir.0.join("releases");
    atomic_write_ptr(&k_slot.join(LKG_PTR), "0.1.0").unwrap();
    stage_pending(&k_slot, "0.2.0-bad", 1_000).unwrap();

    let m_slot = dir.0.join("plugins").join("wasm-chip");
    atomic_write_ptr(&m_slot.join(LKG_PTR), "1.0.0").unwrap();
    stage_pending(&m_slot, "2.0.0-bad", 9_999_999_999_999).unwrap();

    let status_out = Command::new(bin)
        .args(["status", "--data-root"])
        .arg(&dir.0)
        .output()
        .unwrap();
    assert!(status_out.status.success(), "{}", String::from_utf8_lossy(&status_out.stderr));
    let status_str = String::from_utf8_lossy(&status_out.stdout);
    assert!(status_str.contains("\"0.2.0-bad\""));
    assert!(status_str.contains("\"wasm-chip\""));

    // Force rollback of module out-of-band.
    let force_mod = Command::new(bin)
        .args(["force", "module:wasm-chip", "--data-root"])
        .arg(&dir.0)
        .output()
        .unwrap();
    assert!(force_mod.status.success(), "{}", String::from_utf8_lossy(&force_mod.stderr));
    assert_eq!(read_ptr(&m_slot.join(ACTIVE_PTR)).unwrap().as_deref(), Some("1.0.0"));
    assert_eq!(read_ptr(&m_slot.join(PENDING_PTR)).unwrap(), None);
    assert_eq!(read_ptr(&m_slot.join(CRASH_COUNT_FILE)).unwrap().as_deref(), Some("0"));

    // Watchdog check rolls back kernel because deadline 1_000 < now_ms.
    let check_out = Command::new(bin)
        .args(["check", "--data-root"])
        .arg(&dir.0)
        .args(["--max-failures", "3"])
        .output()
        .unwrap();
    assert!(check_out.status.success(), "{}", String::from_utf8_lossy(&check_out.stderr));
    let check_str = String::from_utf8_lossy(&check_out.stdout);
    assert!(check_str.contains("\"kernel\""));
    assert_eq!(read_ptr(&k_slot.join(ACTIVE_PTR)).unwrap().as_deref(), Some("0.1.0"));
    assert_eq!(read_ptr(&k_slot.join(PENDING_PTR)).unwrap(), None);

    // Force kernel with --exec-lkg invoking a mock executable.
    let lkg_dir = k_slot.join("0.1.0");
    fs::create_dir_all(&lkg_dir).unwrap();
    let mock_bin = lkg_dir.join("humanagent-mini");
    fs::write(&mock_bin, "#!/bin/sh\necho LKG_BOOT_OK\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();
    }
    stage_pending(&k_slot, "0.3.0-broken", 9_999_999_999_999).unwrap();
    let exec_out = Command::new(bin)
        .args(["force", "kernel", "--data-root"])
        .arg(&dir.0)
        .arg("--exec-lkg")
        .output()
        .unwrap();
    assert!(exec_out.status.success(), "{}", String::from_utf8_lossy(&exec_out.stderr));
    assert!(String::from_utf8_lossy(&exec_out.stdout).contains("LKG_BOOT_OK"));
    assert_eq!(read_ptr(&k_slot.join(ACTIVE_PTR)).unwrap().as_deref(), Some("0.1.0"));
}
