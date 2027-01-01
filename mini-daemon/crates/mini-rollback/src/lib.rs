//! Minimal pure-`std` pointer-flip rollback actuator (`<= 300` total production LOC).

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const ACTIVE_PTR: &str = "active.ptr";
pub const LKG_PTR: &str = "lkg.ptr";
pub const PENDING_PTR: &str = "pending.ptr";
pub const HEARTBEAT_FILE: &str = "heartbeat.ms";
pub const CRASH_COUNT_FILE: &str = "crash_count";
pub const DEADLINE_FILE: &str = "deadline.ms";
pub const DEFAULT_HEARTBEAT_STALE_MS: u64 = 60_000;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotStatus {
    pub name: String,
    pub path: String,
    pub active: Option<String>,
    pub lkg: Option<String>,
    pub pending: Option<String>,
    pub crash_count: u32,
    pub heartbeat_ms: Option<u64>,
    pub deadline_ms: Option<u64>,
}

impl SlotStatus {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"name\":{},\"path\":{},\"active\":{},\"lkg\":{},\"pending\":{},\"crashCount\":{},\"heartbeatMs\":{},\"deadlineMs\":{}}}",
            json_str(&self.name), json_str(&self.path), opt_str(&self.active), opt_str(&self.lkg),
            opt_str(&self.pending), self.crash_count, opt_u64(self.heartbeat_ms), opt_u64(self.deadline_ms)
        )
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
pub fn kernel_slot_dir(data_root: &Path) -> PathBuf { data_root.join("releases") }
pub fn module_slot_dir(data_root: &Path, id: &str) -> PathBuf { data_root.join("plugins").join(id) }
pub fn write_heartbeat(slot_dir: &Path, ts_ms: u64) -> Result<(), String> {
    atomic_write_ptr(&slot_dir.join(HEARTBEAT_FILE), &ts_ms.to_string())
}

pub fn atomic_write_ptr(path: &Path, value: &str) -> Result<(), String> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("ptr");
    let tmp = parent.join(format!(".{name}.tmp.{}.{}", std::process::id(), TMP_SEQ.fetch_add(1, Ordering::Relaxed)));
    let res = (|| {
        let mut f = File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(value.as_bytes()).and_then(|()| f.write_all(b"\n")).and_then(|()| f.sync_all())
            .map_err(|e| format!("write/sync {}: {e}", tmp.display()))
    })();
    if let Err(err) = res { remove_if_exists(&tmp)?; return Err(err); }
    fs::rename(&tmp, path).map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), path.display()))
}

pub fn read_ptr(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw.trim().to_string()).filter(|s| !s.is_empty())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

fn read_u64(path: &Path) -> Result<Option<u64>, String> {
    read_ptr(path)?.map(|s| s.parse::<u64>().map_err(|e| format!("parse {}: {e}", path.display()))).transpose()
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {e}", path.display())),
    }
}

fn clear_pending_and_crashes(slot_dir: &Path) -> Result<(), String> {
    remove_if_exists(&slot_dir.join(PENDING_PTR))?;
    remove_if_exists(&slot_dir.join(DEADLINE_FILE))?;
    atomic_write_ptr(&slot_dir.join(CRASH_COUNT_FILE), "0")
}

fn commit_ptr(slot_dir: &Path, src: &str, dst: &str) -> Result<String, String> {
    let val = read_ptr(&slot_dir.join(src))?.ok_or_else(|| format!("missing {}", slot_dir.join(src).display()))?;
    atomic_write_ptr(&slot_dir.join(dst), &val)?;
    clear_pending_and_crashes(slot_dir)?;
    Ok(val)
}

pub fn flip_to_lkg(slot_dir: &Path) -> Result<String, String> { commit_ptr(slot_dir, LKG_PTR, ACTIVE_PTR) }

pub fn check_slot(slot_dir: &Path, max_failures: u32, now_ms: u64, stale_ms: u64) -> Result<Option<String>, String> {
    let crashes = read_u64(&slot_dir.join(CRASH_COUNT_FILE))?.unwrap_or(0) as u32;
    let has_pending = read_ptr(&slot_dir.join(PENDING_PTR))?.is_some();
    let expired = has_pending && read_u64(&slot_dir.join(DEADLINE_FILE))?.is_some_and(|d| now_ms > d);
    let stale = stale_ms > 0 && read_u64(&slot_dir.join(HEARTBEAT_FILE))?.is_some_and(|hb| now_ms.saturating_sub(hb) > stale_ms);
    if (max_failures > 0 && crashes >= max_failures) || expired || stale {
        return flip_to_lkg(slot_dir).map(Some);
    }
    Ok(None)
}

pub fn record_failure_and_maybe_rollback(slot_dir: &Path, max_failures: u32, now_ms: u64) -> Result<Option<String>, String> {
    let next = read_u64(&slot_dir.join(CRASH_COUNT_FILE))?.unwrap_or(0).saturating_add(1);
    atomic_write_ptr(&slot_dir.join(CRASH_COUNT_FILE), &next.to_string())?;
    check_slot(slot_dir, max_failures, now_ms, DEFAULT_HEARTBEAT_STALE_MS)
}

pub fn confirm_pending(slot_dir: &Path) -> Result<String, String> { commit_ptr(slot_dir, ACTIVE_PTR, LKG_PTR) }

pub fn stage_pending(slot_dir: &Path, version: &str, deadline_ms: u64) -> Result<(), String> {
    if read_ptr(&slot_dir.join(LKG_PTR))?.is_none() {
        if let Some(prev) = read_ptr(&slot_dir.join(ACTIVE_PTR))? {
            atomic_write_ptr(&slot_dir.join(LKG_PTR), &prev)?;
        }
    }
    atomic_write_ptr(&slot_dir.join(PENDING_PTR), version)?;
    atomic_write_ptr(&slot_dir.join(DEADLINE_FILE), &deadline_ms.to_string())?;
    atomic_write_ptr(&slot_dir.join(ACTIVE_PTR), version)?;
    atomic_write_ptr(&slot_dir.join(CRASH_COUNT_FILE), "0")
}

pub fn read_slot_status(name: &str, slot_dir: &Path) -> Result<SlotStatus, String> {
    Ok(SlotStatus {
        name: name.to_string(),
        path: slot_dir.display().to_string(),
        active: read_ptr(&slot_dir.join(ACTIVE_PTR))?,
        lkg: read_ptr(&slot_dir.join(LKG_PTR))?,
        pending: read_ptr(&slot_dir.join(PENDING_PTR))?,
        crash_count: read_u64(&slot_dir.join(CRASH_COUNT_FILE))?.unwrap_or(0) as u32,
        heartbeat_ms: read_u64(&slot_dir.join(HEARTBEAT_FILE))?,
        deadline_ms: read_u64(&slot_dir.join(DEADLINE_FILE))?,
    })
}

pub fn list_module_slots(data_root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let plugins_dir = data_root.join("plugins");
    let entries = match fs::read_dir(&plugins_dir) {
        Ok(it) => it,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("read_dir {}: {e}", plugins_dir.display())),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() && (path.join(ACTIVE_PTR).exists() || path.join(LKG_PTR).exists() || path.join(PENDING_PTR).exists()) {
            if let Some(id) = entry.file_name().to_str() { out.push((id.to_string(), path)); }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

pub fn resolve_lkg_binary(data_root: &Path, version: &str) -> Option<PathBuf> {
    let rel = kernel_slot_dir(data_root);
    [PathBuf::from(version), rel.join(version).join("humanagent-mini"), rel.join("versions").join(version).join("humanagent-mini"), rel.join("lkg").join("humanagent-mini")]
        .into_iter().find(|p| p.is_file())
}

pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\x22');
    for c in s.chars() {
        match c {
            '\x22' => out.push_str("\\\x22"), '\\' => out.push_str("\\\\"), '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"), '\t' => out.push_str("\\t"), c => out.push(c),
        }
    }
    out.push('\x22');
    out
}
fn opt_str(v: &Option<String>) -> String { v.as_deref().map(json_str).unwrap_or_else(|| "null".to_string()) }
fn opt_u64(v: Option<u64>) -> String { v.map(|n| n.to_string()).unwrap_or_else(|| "null".to_string()) }

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(label: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let p = PathBuf::from("/Volumes/extension/tmp/humanagent")
                .join(format!("mini-daemon-store-rb-{label}-{}-{n}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            if self.0.exists() {
                if let Err(e) = fs::remove_dir_all(&self.0) {
                    eprintln!("cleanup failed {}: {e}", self.0.display());
                }
            }
        }
    }

    #[test]
    fn stage_confirm_and_flip_to_lkg() {
        let dir = TestDir::new("stage-confirm");
        let slot = dir.0.join("plugins").join("wasm-chip");
        atomic_write_ptr(&slot.join(ACTIVE_PTR), "1.0.0").unwrap();
        stage_pending(&slot, "2.0.0", 10_000).unwrap();
        assert_eq!(read_ptr(&slot.join(ACTIVE_PTR)).unwrap().as_deref(), Some("2.0.0"));
        assert_eq!(read_ptr(&slot.join(LKG_PTR)).unwrap().as_deref(), Some("1.0.0"));
        assert_eq!(read_ptr(&slot.join(PENDING_PTR)).unwrap().as_deref(), Some("2.0.0"));

        let confirmed = confirm_pending(&slot).unwrap();
        assert_eq!(confirmed, "2.0.0");
        assert_eq!(read_ptr(&slot.join(LKG_PTR)).unwrap().as_deref(), Some("2.0.0"));
        assert_eq!(read_ptr(&slot.join(PENDING_PTR)).unwrap(), None);

        stage_pending(&slot, "3.0.0-bad", 20_000).unwrap();
        let rolled = flip_to_lkg(&slot).unwrap();
        assert_eq!(rolled, "2.0.0");
        assert_eq!(read_ptr(&slot.join(ACTIVE_PTR)).unwrap().as_deref(), Some("2.0.0"));
        assert_eq!(read_ptr(&slot.join(PENDING_PTR)).unwrap(), None);
        assert_eq!(read_ptr(&slot.join(CRASH_COUNT_FILE)).unwrap().as_deref(), Some("0"));
    }

    #[test]
    fn auto_rollback_on_crash_threshold_deadline_and_stale_heartbeat() {
        let dir = TestDir::new("auto-rb");

        let crash_slot = dir.0.join("plugins").join("crash-mod");
        atomic_write_ptr(&crash_slot.join(LKG_PTR), "v1").unwrap();
        stage_pending(&crash_slot, "v2", 99_999).unwrap();
        assert_eq!(record_failure_and_maybe_rollback(&crash_slot, 3, 1_000).unwrap(), None);
        assert_eq!(record_failure_and_maybe_rollback(&crash_slot, 3, 1_001).unwrap(), None);
        assert_eq!(record_failure_and_maybe_rollback(&crash_slot, 3, 1_002).unwrap().as_deref(), Some("v1"));
        assert_eq!(read_ptr(&crash_slot.join(ACTIVE_PTR)).unwrap().as_deref(), Some("v1"));

        let ddl_slot = dir.0.join("plugins").join("deadline-mod");
        atomic_write_ptr(&ddl_slot.join(LKG_PTR), "v1").unwrap();
        stage_pending(&ddl_slot, "v2", 5_000).unwrap();
        assert_eq!(record_failure_and_maybe_rollback(&ddl_slot, 10, 5_001).unwrap().as_deref(), Some("v1"));

        let hb_slot = dir.0.join("releases");
        atomic_write_ptr(&hb_slot.join(LKG_PTR), "k1").unwrap();
        stage_pending(&hb_slot, "k2", 999_999).unwrap();
        write_heartbeat(&hb_slot, 1_000).unwrap();
        assert_eq!(check_slot(&hb_slot, 10, 100_000, 5_000).unwrap().as_deref(), Some("k1"));
        assert_eq!(read_ptr(&hb_slot.join(ACTIVE_PTR)).unwrap().as_deref(), Some("k1"));
    }

    #[test]
    fn flip_fails_closed_when_lkg_missing() {
        let dir = TestDir::new("missing-lkg");
        let slot = dir.0.join("plugins").join("empty");
        fs::create_dir_all(&slot).unwrap();
        assert!(flip_to_lkg(&slot).is_err());
    }
}
