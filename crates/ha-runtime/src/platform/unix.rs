use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::{Child, Command};

use super::{PlatformAdapter, PlatformError, PlatformResult, ShellRequest};

const SIGKILL: i32 = 9;
const ESRCH: i32 = 3;

extern "C" {
    fn setpgid(pid: i32, pgid: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

pub struct UnixAdapter;

impl PlatformAdapter for UnixAdapter {
    fn normalize_path(&self, raw: &Path) -> PlatformResult<PathBuf> {
        if raw.exists() {
            Ok(raw.canonicalize()?)
        } else {
            Ok(raw.to_path_buf())
        }
    }

    fn spawn_shell(&self, req: &ShellRequest) -> PlatformResult<Child> {
        let (_, shell_path) = self.default_shell();
        // Android 10-16 W^X SELinux forbids direct execve() of scripts inside app_data_file;
        // always dispatch non-/system/bin/sh wrappers (e.g. HA_PROOT_SHELL) through /system/bin/sh.
        #[cfg(target_os = "android")]
        let mut cmd = if shell_path != Path::new("/system/bin/sh") {
            let mut c = Command::new("/system/bin/sh");
            c.arg(&shell_path);
            c
        } else {
            Command::new(&shell_path)
        };
        #[cfg(not(target_os = "android"))]
        let mut cmd = Command::new(shell_path);
        cmd.arg("-c")
            .arg(&req.command)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .kill_on_drop(req.kill_on_drop);

        if let Some(cwd) = &req.cwd {
            cmd.current_dir(cwd);
        }
        if !req.env.is_empty() {
            cmd.envs(&req.env);
        }

        // Create a dedicated process group so `kill_process_tree` reaps descendants together.
        unsafe {
            cmd.pre_exec(|| {
                let _ignored = setpgid(0, 0);
                Ok(())
            });
        }

        Ok(cmd.spawn()?)
    }

    fn kill_process_tree(&self, pid: u32) -> PlatformResult<()> {
        let Ok(pid_i32) = i32::try_from(pid) else {
            return Err(PlatformError::Process(format!("pid {pid} out of range")));
        };
        if pid_i32 <= 0 {
            return Err(PlatformError::Process(format!("invalid pid {pid}")));
        }
        // SAFETY: sends SIGKILL to the dedicated process group `-pid`.
        let rc = unsafe { kill(-pid_i32, SIGKILL) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            // Treat already-exited process group as idempotent success.
            if err.raw_os_error() != Some(ESRCH) {
                return Err(PlatformError::Process(format!(
                    "kill pgid {pid} failed: {err}"
                )));
            }
        }
        Ok(())
    }

    fn default_shell(&self) -> (&'static str, PathBuf) {
        #[cfg(target_os = "android")]
        {
            return resolve_android_shell(std::env::var_os("HA_PROOT_SHELL").as_deref());
        }
        #[cfg(not(target_os = "android"))]
        {
            ("sh", PathBuf::from("/bin/sh"))
        }
    }

    fn total_memory_mb(&self) -> u64 {
        #[cfg(target_os = "macos")]
        {
            extern "C" {
                fn sysctlbyname(
                    name: *const std::ffi::c_char,
                    oldp: *mut std::ffi::c_void,
                    oldlenp: *mut usize,
                    newp: *mut std::ffi::c_void,
                    newlen: usize,
                ) -> i32;
            }
            let mut mem_bytes: u64 = 0;
            let mut size = std::mem::size_of::<u64>();
            let name = b"hw.memsize\0";
            let rc = unsafe {
                sysctlbyname(
                    name.as_ptr() as *const std::ffi::c_char,
                    &mut mem_bytes as *mut u64 as *mut std::ffi::c_void,
                    &mut size,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if rc == 0 && mem_bytes > 0 {
                return mem_bytes / (1024 * 1024);
            }
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            if let Ok(raw) = std::fs::read_to_string("/proc/meminfo") {
                if let Some(mb) = parse_proc_meminfo_mb(&raw) {
                    return mb;
                }
            }
        }
        8_192
    }
}

#[cfg(any(target_os = "android", test))]
fn resolve_android_shell(proot_shell_env: Option<&std::ffi::OsStr>) -> (&'static str, PathBuf) {
    if let Some(raw) = proot_shell_env {
        if !raw.is_empty() {
            let p = PathBuf::from(raw);
            if p.exists() {
                return ("proot-sh", p);
            }
        }
    }
    ("sh", PathBuf::from("/system/bin/sh"))
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_proc_meminfo_mb(raw: &str) -> Option<u64> {
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            {
                return Some(kb / 1024);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_shell_defaults_to_system_sh_and_respects_existing_proot_override() {
        assert_eq!(
            resolve_android_shell(None),
            ("sh", PathBuf::from("/system/bin/sh"))
        );
        assert_eq!(
            resolve_android_shell(Some(std::ffi::OsStr::new(""))),
            ("sh", PathBuf::from("/system/bin/sh"))
        );
        assert_eq!(
            resolve_android_shell(Some(std::ffi::OsStr::new("/nonexistent/humanagent-proot-sh"))),
            ("sh", PathBuf::from("/system/bin/sh"))
        );
        let existing = std::env::current_exe().expect("current_exe exists");
        assert_eq!(
            resolve_android_shell(Some(existing.as_os_str())),
            ("proot-sh", existing)
        );
    }

    #[test]
    fn parse_proc_meminfo_extracts_mib() {
        let sample = "MemTotal:       16384000 kB\nMemFree:         4096000 kB\n";
        assert_eq!(parse_proc_meminfo_mb(sample), Some(16_000));
        assert_eq!(parse_proc_meminfo_mb("MemFree: 1024 kB\n"), None);
    }

    #[test]
    fn unix_adapter_reports_shell_and_positive_memory() {
        let adapter = UnixAdapter;
        let (name, path) = adapter.default_shell();
        assert!(!name.is_empty());
        assert!(path.is_absolute());
        assert!(adapter.total_memory_mb() > 0);
    }
}
