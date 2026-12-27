//! Runtime orchestration for the on-demand PRoot + Alpine Linux Android sandbox.
//!
//! Single-owner state files under `<data_root>`:
//! - `android-storage-policy.json` (shared SSOT with M1 storage PDP)
//! - `proot-sandbox.json` (written by Android `PRootSandboxManager.kt` or `POST /api/android/sandbox/toggle`)
//! - `bin/proot-sh` (wrapper script invoked via `-c <cmd>` when sandbox is installed & enabled)

use crate::KernelRuntime;
use ha_operators::android_storage_policy_op::{
    build_sandbox_bind_mounts, build_sandbox_plan, evaluate_android_storage_access,
    evaluate_sandbox_exec_policy, project_sandbox_status, resolve_alpine_mirror,
    should_retry_proot_without_seccomp, validate_android_storage_policy_config,
    AndroidStoragePolicyConfig, PRootSandboxPlan, PRootSandboxStateFile, PRootSandboxStatus,
    SandboxExecDecision, SandboxExecPolicyInput, SandboxShellMode, StorageAccessKind,
    StorageDecision, ALPINE_MIRROR_PRESETS_TABLE, ANDROID_DEFAULT_WRITABLE_ALLOWLIST,
    ANDROID_STORAGE_POLICY_FILENAME, DEFAULT_ALPINE_BRANCH, PROOT_ROOTFS_REL_PATH,
    PROOT_SANDBOX_STATE_FILENAME, PROOT_WRAPPER_REL_PATH,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

const SANDBOX_EXEC_MAX_OUTPUT_BYTES: usize = 64 * 1024;
const SANDBOX_EXEC_DEFAULT_TIMEOUT_SECS: u64 = 30;
const SANDBOX_EXEC_MAX_TIMEOUT_SECS: u64 = 120;

fn truncate_utf8_capped(raw: &str, max_bytes: usize) -> (String, bool) {
    if raw.len() <= max_bytes {
        return (raw.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    (raw[..end].to_string(), true)
}

fn load_android_storage_policy(data_root: &Path) -> Result<AndroidStoragePolicyConfig, String> {
    let path = data_root.join(ANDROID_STORAGE_POLICY_FILENAME);
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let parsed = serde_json::from_str::<AndroidStoragePolicyConfig>(&raw)
                .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
            let mut validated = validate_android_storage_policy_config(&parsed)?;
            for default_dir in ANDROID_DEFAULT_WRITABLE_ALLOWLIST {
                if !validated
                    .writable_allowlist
                    .iter()
                    .any(|p| p == default_dir)
                {
                    validated
                        .writable_allowlist
                        .push((*default_dir).to_string());
                }
            }
            Ok(validated)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(AndroidStoragePolicyConfig::default())
        }
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

fn load_proot_sandbox_state(data_root: &Path) -> Result<PRootSandboxStateFile, String> {
    let path = data_root.join(PROOT_SANDBOX_STATE_FILENAME);
    match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str::<PRootSandboxStateFile>(&raw)
            .map_err(|e| format!("failed to parse {}: {e}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(PRootSandboxStateFile::default())
        }
        Err(err) => Err(format!("failed to read {}: {err}", path.display())),
    }
}

fn save_proot_sandbox_state(data_root: &Path, state: &PRootSandboxStateFile) -> Result<(), String> {
    let path = data_root.join(PROOT_SANDBOX_STATE_FILENAME);
    let body = serde_json::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize sandbox state: {e}"))?;
    ha_types::atomic_write_str(&path, &body)
        .map_err(|e| format!("failed to write {}: {e}", path.display()))
}

fn resolve_wrapper_path(data_root: &Path, state: &PRootSandboxStateFile) -> PathBuf {
    let raw = state.wrapper_path.trim();
    if raw.is_empty() {
        data_root.join(PROOT_WRAPPER_REL_PATH)
    } else {
        PathBuf::from(raw)
    }
}

fn best_effort_canonicalize_target(path: &Path) -> Option<PathBuf> {
    if path.exists() {
        return std::fs::canonicalize(path).ok();
    }
    let parent = path.parent()?;
    let file_name = path.file_name()?;
    let canon_parent = std::fs::canonicalize(parent).ok()?;
    Some(canon_parent.join(file_name))
}

/// Evaluates Android storage access while keeping `data_root` and `requested_path` aligned
/// with host canonical paths (e.g. Android `/data/user/0/<pkg>` vs `/data/data/<pkg>` or macOS
/// `/var` vs `/private/var`), preserving Fail-Closed symlink-escape detection.
fn evaluate_storage_with_canon_root(
    data_root: &Path,
    policy: &AndroidStoragePolicyConfig,
    requested_path: &Path,
    canonical_path: Option<&Path>,
    access: StorageAccessKind,
) -> StorageDecision {
    let data_root_eff = best_effort_canonicalize_target(data_root)
        .unwrap_or_else(|| data_root.to_path_buf());
    let req_eff = if let Ok(rel) = requested_path.strip_prefix(data_root) {
        data_root_eff.join(rel)
    } else {
        requested_path.to_path_buf()
    };
    evaluate_android_storage_access(&data_root_eff, policy, &req_eff, canonical_path, access)
}

fn dir_size_bytes(path: &Path, max_entries: usize) -> u64 {
    if !path.exists() {
        return 0;
    }
    let mut total: u64 = 0;
    let mut seen: usize = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > max_entries {
                return total;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn clear_dir_contents(path: &Path) -> (u64, u64) {
    let mut removed_files: u64 = 0;
    let mut freed_bytes: u64 = 0;
    let Ok(entries) = std::fs::read_dir(path) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                freed_bytes = freed_bytes.saturating_add(dir_size_bytes(&p, 20_000));
                if ha_store::remove_dir_all_if_exists(&p).is_ok() {
                    removed_files += 1;
                }
            } else if ha_store::remove_file_if_exists(&p).is_ok() {
                freed_bytes = freed_bytes.saturating_add(meta.len());
                removed_files += 1;
            }
        }
    }
    (removed_files, freed_bytes)
}

fn resolve_rootfs_path(data_root: &Path, state: &PRootSandboxStateFile) -> PathBuf {
    let raw = state.rootfs_path.trim();
    if raw.is_empty() {
        data_root.join(PROOT_ROOTFS_REL_PATH)
    } else {
        PathBuf::from(raw)
    }
}

fn alpine_branch_from_version(version: &str) -> String {
    let parts: Vec<&str> = version.trim().split('.').collect();
    if parts.len() >= 2 && parts[0].chars().all(|c| c.is_ascii_digit()) && parts[1].chars().all(|c| c.is_ascii_digit()) {
        format!("v{}.{}", parts[0], parts[1])
    } else {
        DEFAULT_ALPINE_BRANCH.to_string()
    }
}

async fn run_sandbox_once(
    shell_mode: SandboxShellMode,
    wrapper_path: &Path,
    cmd: &str,
    cwd: Option<&str>,
    extra_binds: &str,
    no_seccomp: bool,
    bounded_timeout: u64,
) -> Result<(bool, Option<i32>, u64, Vec<u8>, Vec<u8>), String> {
    let t0 = Instant::now();
    let mut child = match shell_mode {
        SandboxShellMode::Proot => {
            // Android 10-16 W^X SELinux forbids direct execve() of scripts in app_data_file;
            // invoking via /system/bin/sh works uniformly on Android and POSIX hosts.
            #[cfg(target_os = "android")]
            let mut c = {
                let mut cmd_sh = tokio::process::Command::new("/system/bin/sh");
                cmd_sh.arg(wrapper_path).arg("-c").arg(cmd);
                cmd_sh
            };
            #[cfg(not(target_os = "android"))]
            let mut c = {
                let mut cmd_sh = tokio::process::Command::new(wrapper_path);
                cmd_sh.arg("-c").arg(cmd);
                cmd_sh
            };
            c.env("HA_PROOT_DYNAMIC_MOUNTS", "1")
                .env("HA_PROOT_EXTRA_BINDS", extra_binds)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .stdin(Stdio::null())
                .kill_on_drop(true);
            if no_seccomp {
                c.env("PROOT_NO_SECCOMP", "1");
            }
            if let Some(raw_cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
                let cwd_path = Path::new(raw_cwd);
                if cwd_path.is_dir() {
                    c.current_dir(cwd_path);
                }
            }
            c.spawn().map_err(|e| {
                format!(
                    "failed to spawn PRoot wrapper `{}`: {e}",
                    wrapper_path.display()
                )
            })?
        }
        SandboxShellMode::SystemSh => {
            let mut req = crate::platform::ShellRequest::new(cmd);
            req.kill_on_drop = true;
            if let Some(raw_cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
                let cwd_path = Path::new(raw_cwd);
                if cwd_path.is_dir() {
                    req.cwd = Some(cwd_path.to_path_buf());
                }
            }
            crate::platform::spawn_shell(&req)
                .map_err(|e| format!("failed to spawn system shell: {e}"))?
        }
    };

    let pid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let cap = SANDBOX_EXEC_MAX_OUTPUT_BYTES.saturating_add(1) as u64;

    let stdout_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe {
            if let Err(err) = pipe.take(cap).read_to_end(&mut buf).await {
                eprintln!("[ha-runtime][sandbox-exec] stdout read error: {err}");
            }
        }
        buf
    });
    let stderr_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe {
            if let Err(err) = pipe.take(cap).read_to_end(&mut buf).await {
                eprintln!("[ha-runtime][sandbox-exec] stderr read error: {err}");
            }
        }
        buf
    });

    let wait_res = tokio::time::timeout(
        std::time::Duration::from_secs(bounded_timeout),
        child.wait(),
    )
    .await;

    let (timed_out, exit_code) = match wait_res {
        Ok(Ok(status)) => (false, status.code()),
        Ok(Err(e)) => return Err(format!("sandbox exec wait failed: {e}")),
        Err(_) => {
            if let Some(p) = pid {
                if let Err(err) = crate::platform::kill_process_tree(p) {
                    eprintln!("[ha-runtime][sandbox-exec] kill_process_tree({p}) failed: {err}");
                }
            }
            if let Err(err) = child.start_kill() {
                eprintln!("[ha-runtime][sandbox-exec] start_kill failed: {err}");
            }
            (true, Some(124))
        }
    };

    let stdout_bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stdout_task)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    let stderr_bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stderr_task)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

    Ok((
        timed_out,
        exit_code,
        t0.elapsed().as_millis() as u64,
        stdout_bytes,
        stderr_bytes,
    ))
}

/// Projects the PRoot sandbox status for the current host OS. Android external-storage bind
/// mounts are meaningless on desktop hosts, so they are omitted there.
fn host_projected_sandbox_status(
    data_root: &Path,
    policy: &AndroidStoragePolicyConfig,
    state: &PRootSandboxStateFile,
    wrapper_exists: bool,
) -> PRootSandboxStatus {
    let mut status = project_sandbox_status(data_root, policy, state, wrapper_exists);
    if !cfg!(target_os = "android") {
        status.bind_mounts.clear();
    }
    status
}

impl KernelRuntime {
    pub fn proot_sandbox_status(&self) -> Result<PRootSandboxStatus, String> {
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let state = load_proot_sandbox_state(data_root)?;
        let wrapper = resolve_wrapper_path(data_root, &state);
        Ok(host_projected_sandbox_status(
            data_root,
            &policy,
            &state,
            wrapper.is_file(),
        ))
    }

    pub fn proot_sandbox_plan(
        &self,
        mirror_override: Option<&str>,
    ) -> Result<PRootSandboxPlan, String> {
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let mut state = load_proot_sandbox_state(data_root)?;
        if let Some(raw_mirror) = mirror_override.map(str::trim).filter(|s| !s.is_empty()) {
            let (mirror_id, mirror_url) = resolve_alpine_mirror(raw_mirror)?;
            state.mirror_id = mirror_id;
            state.mirror_url = mirror_url;
        }
        let wrapper = resolve_wrapper_path(data_root, &state);
        Ok(build_sandbox_plan(
            data_root,
            &policy,
            &state,
            wrapper.is_file(),
        ))
    }

    pub fn proot_sandbox_toggle(&self, enabled: bool) -> Result<PRootSandboxStatus, String> {
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let mut state = load_proot_sandbox_state(data_root)?;
        let wrapper = resolve_wrapper_path(data_root, &state);
        if enabled && !state.installed {
            return Err("PRoot Alpine sandbox is not installed yet".to_string());
        }
        if enabled && !wrapper.is_file() {
            return Err(format!(
                "PRoot wrapper script missing at {}",
                wrapper.display()
            ));
        }
        state.enabled = enabled;
        state.updated_at = chrono::Utc::now().timestamp_millis();
        if enabled {
            state.last_error.clear();
        }
        save_proot_sandbox_state(data_root, &state)?;
        let status = host_projected_sandbox_status(data_root, &policy, &state, wrapper.is_file());
        self.broadcast_update("android.sandbox.updated", json!({ "status": status }));
        Ok(status)
    }

    pub fn proot_sandbox_set_mirror(&self, mirror_id_or_url: &str) -> Result<PRootSandboxStatus, String> {
        let (mirror_id, mirror_url) = resolve_alpine_mirror(mirror_id_or_url)?;
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let mut state = load_proot_sandbox_state(data_root)?;
        let rootfs = resolve_rootfs_path(data_root, &state);
        let wrapper = resolve_wrapper_path(data_root, &state);

        if rootfs.is_dir() {
            let branch = alpine_branch_from_version(&state.alpine_version);
            let repos_path = rootfs.join("etc/apk/repositories");
            let repos_body = format!("{mirror_url}/{branch}/main\n{mirror_url}/{branch}/community\n");
            ha_types::atomic_write_str(&repos_path, &repos_body)
                .map_err(|e| format!("failed to update {}: {e}", repos_path.display()))?;
        }

        state.mirror_id = mirror_id;
        state.mirror_url = mirror_url;
        state.updated_at = chrono::Utc::now().timestamp_millis();
        save_proot_sandbox_state(data_root, &state)?;
        let status = host_projected_sandbox_status(data_root, &policy, &state, wrapper.is_file());
        self.broadcast_update("android.sandbox.updated", json!({ "status": status }));
        Ok(status)
    }

    pub fn proot_sandbox_reset(&self, keep_workspace: bool) -> Result<Value, String> {
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let mut state = load_proot_sandbox_state(data_root)?;
        let rootfs = resolve_rootfs_path(data_root, &state);
        let tmp_dir = data_root.join("proot/tmp");
        let wrapper = resolve_wrapper_path(data_root, &state);

        let removed_rootfs_bytes = if rootfs.exists() {
            let sz = dir_size_bytes(&rootfs, 100_000);
            ha_store::remove_dir_all_if_exists(&rootfs)
                .map_err(|e| format!("failed to remove rootfs {}: {e}", rootfs.display()))?;
            sz
        } else {
            0
        };
        let (removed_tmp_entries, removed_tmp_bytes) = if tmp_dir.exists() {
            clear_dir_contents(&tmp_dir)
        } else {
            (0, 0)
        };

        state.installed = false;
        state.enabled = false;
        state.seccomp_disabled = false;
        state.rootfs_size_bytes = 0;
        state.last_error.clear();
        state.updated_at = chrono::Utc::now().timestamp_millis();
        save_proot_sandbox_state(data_root, &state)?;

        let status = host_projected_sandbox_status(data_root, &policy, &state, wrapper.is_file());
        self.broadcast_update("android.sandbox.updated", json!({ "status": status }));
        Ok(json!({
            "ok": true,
            "keepWorkspace": keep_workspace,
            "workspacePreserved": true,
            "freedBytes": removed_rootfs_bytes.saturating_add(removed_tmp_bytes),
            "removedTmpEntries": removed_tmp_entries,
            "status": status,
        }))
    }

    pub fn android_storage_usage(&self) -> Result<Value, String> {
        let data_root = self.data_root();
        let policy = load_android_storage_policy(data_root)?;
        let state = load_proot_sandbox_state(data_root)?;
        let rootfs = resolve_rootfs_path(data_root, &state);
        let logs = data_root.join("logs");
        let inbox = data_root.join("inbox");
        let proot_tmp = data_root.join("proot/tmp");

        let total_bytes = dir_size_bytes(data_root, 100_000);
        let rootfs_bytes = dir_size_bytes(&rootfs, 100_000);
        let logs_bytes = dir_size_bytes(&logs, 20_000);
        let inbox_bytes = dir_size_bytes(&inbox, 20_000);
        let cache_bytes = dir_size_bytes(&proot_tmp, 20_000);
        let workspace_bytes = total_bytes
            .saturating_sub(rootfs_bytes)
            .saturating_sub(logs_bytes)
            .saturating_sub(inbox_bytes)
            .saturating_sub(cache_bytes);

        let mirrors: Vec<Value> = ALPINE_MIRROR_PRESETS_TABLE
            .iter()
            .map(|r| json!({ "id": r.id, "label": r.label, "baseUrl": r.base_url }))
            .collect();

        Ok(json!({
            "ok": true,
            "dataRoot": data_root.display().to_string(),
            "totalBytes": total_bytes,
            "workspaceBytes": workspace_bytes,
            "rootfsBytes": rootfs_bytes,
            "logsBytes": logs_bytes,
            "inboxBytes": inbox_bytes,
            "cacheBytes": cache_bytes,
            "mountedFoldersCount": policy.mounted_folders.len(),
            "mirrorPresets": mirrors,
        }))
    }

    pub fn android_storage_list(&self, req_path: &str) -> (u16, Value) {
        let data_root = self.data_root();
        let policy = match load_android_storage_policy(data_root) {
            Ok(p) => p,
            Err(err) => return (500, json!({ "ok": false, "error": err })),
        };
        let target_raw = if req_path.trim().is_empty() {
            data_root.display().to_string()
        } else {
            req_path.trim().to_string()
        };
        let target_path = Path::new(&target_raw);
        let canon = best_effort_canonicalize_target(target_path);
        if let StorageDecision::Deny { reason } = evaluate_storage_with_canon_root(
            data_root,
            &policy,
            target_path,
            canon.as_deref(),
            StorageAccessKind::Read,
        ) {
            return (
                403,
                json!({
                    "ok": false,
                    "error": format!("path denied by Android storage policy: {reason}"),
                    "blockedReason": reason,
                }),
            );
        }
        let effective = canon.as_deref().unwrap_or(target_path);
        let dir_iter = match std::fs::read_dir(effective) {
            Ok(it) => it,
            Err(err) => {
                return (
                    404,
                    json!({ "ok": false, "error": format!("cannot list {}: {err}", effective.display()) }),
                );
            }
        };
        let mut entries: Vec<Value> = Vec::new();
        for item in dir_iter.flatten().take(500) {
            let p = item.path();
            let name = item.file_name().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(&p).ok();
            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
            let is_symlink = meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
            let size_bytes = if is_dir {
                0
            } else {
                meta.as_ref().map(|m| m.len()).unwrap_or(0)
            };
            let modified_ms = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let p_canon = best_effort_canonicalize_target(&p);
            let writable = matches!(
                evaluate_storage_with_canon_root(
                    data_root,
                    &policy,
                    &p,
                    p_canon.as_deref(),
                    StorageAccessKind::Write,
                ),
                StorageDecision::Allow
            );
            entries.push(json!({
                "name": name,
                "path": p.display().to_string(),
                "isDir": is_dir,
                "isSymlink": is_symlink,
                "sizeBytes": size_bytes,
                "modifiedMs": modified_ms,
                "writable": writable,
            }));
        }
        entries.sort_by(|a, b| {
            let ad = a["isDir"].as_bool().unwrap_or(false);
            let bd = b["isDir"].as_bool().unwrap_or(false);
            bd.cmp(&ad).then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .cmp(&b["name"].as_str().unwrap_or("").to_ascii_lowercase())
            })
        });
        let parent_writable = matches!(
            evaluate_storage_with_canon_root(
                data_root,
                &policy,
                target_path,
                canon.as_deref(),
                StorageAccessKind::Write,
            ),
            StorageDecision::Allow
        );
        (
            200,
            json!({
                "ok": true,
                "path": effective.display().to_string(),
                "writable": parent_writable,
                "entries": entries,
            }),
        )
    }

    pub fn android_storage_read(&self, req_path: &str, max_bytes: usize) -> (u16, Value) {
        let data_root = self.data_root();
        let policy = match load_android_storage_policy(data_root) {
            Ok(p) => p,
            Err(err) => return (500, json!({ "ok": false, "error": err })),
        };
        let target_raw = req_path.trim();
        if target_raw.is_empty() {
            return (400, json!({ "ok": false, "error": "path is required" }));
        }
        let target_path = Path::new(target_raw);
        let canon = best_effort_canonicalize_target(target_path);
        if let StorageDecision::Deny { reason } = evaluate_storage_with_canon_root(
            data_root,
            &policy,
            target_path,
            canon.as_deref(),
            StorageAccessKind::Read,
        ) {
            return (
                403,
                json!({
                    "ok": false,
                    "error": format!("path denied by Android storage policy: {reason}"),
                    "blockedReason": reason,
                }),
            );
        }
        let effective = canon.as_deref().unwrap_or(target_path);
        let meta = match std::fs::metadata(effective) {
            Ok(m) => m,
            Err(err) => {
                return (
                    404,
                    json!({ "ok": false, "error": format!("cannot stat {}: {err}", effective.display()) }),
                );
            }
        };
        if !meta.is_file() {
            return (400, json!({ "ok": false, "error": "target is not a regular file" }));
        }
        let cap = max_bytes.clamp(1, 512 * 1024);
        use std::io::Read;
        let mut f = match std::fs::File::open(effective) {
            Ok(f) => f,
            Err(err) => {
                return (
                    403,
                    json!({ "ok": false, "error": format!("cannot open {}: {err}", effective.display()) }),
                );
            }
        };
        let mut buf = Vec::new();
        if let Err(err) = f.by_ref().take(cap as u64 + 1).read_to_end(&mut buf) {
            return (
                500,
                json!({ "ok": false, "error": format!("failed reading {}: {err}", effective.display()) }),
            );
        }
        let truncated = buf.len() > cap || meta.len() > cap as u64;
        if buf.len() > cap {
            buf.truncate(cap);
        }
        let (content, is_utf8) = match String::from_utf8(buf) {
            Ok(s) => (s, true),
            Err(err) => {
                let bytes = err.into_bytes();
                (String::from_utf8_lossy(&bytes).into_owned(), false)
            }
        };
        (
            200,
            json!({
                "ok": true,
                "path": effective.display().to_string(),
                "sizeBytes": meta.len(),
                "truncated": truncated,
                "isUtf8": is_utf8,
                "content": content,
            }),
        )
    }

    pub fn android_storage_cleanup(&self) -> Result<Value, String> {
        let data_root = self.data_root();
        let app_tmp = data_root.join("tmp");
        let proot_tmp = data_root.join("proot/tmp");
        let cache_dir = data_root.join("cache");
        let logs_dir = data_root.join("logs");

        let (app_tmp_count, app_tmp_bytes) = clear_dir_contents(&app_tmp);
        let (tmp_count, tmp_bytes) = clear_dir_contents(&proot_tmp);
        let (cache_count, cache_bytes) = clear_dir_contents(&cache_dir);
        let mut rotated_logs_removed: u64 = 0;
        let mut rotated_logs_bytes: u64 = 0;
        if let Ok(entries) = std::fs::read_dir(&logs_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".old") || name.ends_with(".log.1") || name.ends_with(".bak") {
                    if let Ok(meta) = entry.metadata() {
                        if meta.is_file() && ha_store::remove_file_if_exists(&entry.path()).is_ok() {
                            rotated_logs_removed += 1;
                            rotated_logs_bytes = rotated_logs_bytes.saturating_add(meta.len());
                        }
                    }
                }
            }
        }
        Ok(json!({
            "ok": true,
            "removedFiles": app_tmp_count + tmp_count + cache_count + rotated_logs_removed,
            "freedBytes": app_tmp_bytes + tmp_bytes + cache_bytes + rotated_logs_bytes,
            "appTmpFreedBytes": app_tmp_bytes,
            "tmpFreedBytes": tmp_bytes,
            "cacheFreedBytes": cache_bytes,
            "logsFreedBytes": rotated_logs_bytes,
        }))
    }

    pub async fn proot_sandbox_exec(
        &self,
        raw_cmd: &str,
        cwd: Option<&str>,
        write_paths: &[String],
        require_proot: bool,
        timeout_secs: Option<u64>,
    ) -> (u16, Value) {
        let data_root = self.data_root().to_path_buf();
        let policy = match load_android_storage_policy(&data_root) {
            Ok(p) => p,
            Err(err) => {
                return (
                    500,
                    json!({ "ok": false, "error": err, "code": "storage_policy_load_failed" }),
                );
            }
        };
        let state = match load_proot_sandbox_state(&data_root) {
            Ok(s) => s,
            Err(err) => {
                return (
                    500,
                    json!({ "ok": false, "error": err, "code": "sandbox_state_load_failed" }),
                );
            }
        };

        let wrapper_path = resolve_wrapper_path(&data_root, &state);
        let wrapper_exists = wrapper_path.is_file();
        let cmd = raw_cmd.trim();
        let is_dangerous = ha_operators::tool_ops::detect_dangerous_shell_command(cmd).is_some();

        let canonical_write_pairs: Vec<(PathBuf, Option<PathBuf>)> = write_paths
            .iter()
            .map(|raw| {
                let p = PathBuf::from(raw.trim());
                let canon = best_effort_canonicalize_target(&p);
                (p, canon)
            })
            .collect();
        let write_refs: Vec<(&Path, Option<&Path>)> = canonical_write_pairs
            .iter()
            .map(|(p, c)| (p.as_path(), c.as_deref()))
            .collect();

        if let Some(raw_cwd) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            let cwd_path = Path::new(raw_cwd);
            let cwd_canon = best_effort_canonicalize_target(cwd_path);
            if let StorageDecision::Deny { reason } = evaluate_storage_with_canon_root(
                &data_root,
                &policy,
                cwd_path,
                cwd_canon.as_deref(),
                StorageAccessKind::Read,
            ) {
                return (
                    403,
                    json!({
                        "ok": false,
                        "error": format!("cwd denied by Android storage policy: {reason}"),
                        "blockedReason": reason,
                    }),
                );
            }
        }

        let decision = evaluate_sandbox_exec_policy(SandboxExecPolicyInput {
            data_root: &data_root,
            policy: &policy,
            command: cmd,
            dangerous_command: is_dangerous,
            write_paths: &write_refs,
            sandbox_installed: state.installed,
            sandbox_enabled: state.enabled,
            wrapper_exists,
            require_proot,
        });

        let (shell_mode, policy_reason) = match decision {
            SandboxExecDecision::Allow { shell_mode, reason } => (shell_mode, reason),
            SandboxExecDecision::Deny {
                reason,
                denied_path,
            } => {
                let status = if reason == "proot_not_active" { 409 } else { 403 };
                return (
                    status,
                    json!({
                        "ok": false,
                        "error": match denied_path.as_deref() {
                            Some(p) => format!("sandbox command blocked ({reason}): {p}"),
                            None => format!("sandbox command blocked ({reason})"),
                        },
                        "blockedReason": reason,
                        "deniedPath": denied_path,
                    }),
                );
            }
        };

        let bounded_timeout = timeout_secs
            .unwrap_or(SANDBOX_EXEC_DEFAULT_TIMEOUT_SECS)
            .clamp(1, SANDBOX_EXEC_MAX_TIMEOUT_SECS);
        let extra_binds = build_sandbox_bind_mounts(&data_root, &policy)
            .into_iter()
            .filter(|m| m.guest_path != "/workspace" && m.guest_path != "/mnt/sdcard")
            .map(|m| format!("{}:{}", m.host_path, m.guest_path))
            .collect::<Vec<_>>()
            .join("|");
        let mut seccomp_fallback_triggered = false;

        let (mut timed_out, mut exit_code, mut duration_ms, mut stdout_bytes, mut stderr_bytes) =
            match run_sandbox_once(
                shell_mode,
                &wrapper_path,
                cmd,
                cwd,
                &extra_binds,
                state.seccomp_disabled,
                bounded_timeout,
            )
            .await
            {
                Ok(res) => res,
                Err(err) => {
                    return (
                        500,
                        json!({
                            "ok": false,
                            "shellMode": shell_mode.as_str(),
                            "policyReason": policy_reason,
                            "error": err,
                        }),
                    );
                }
            };

        if shell_mode == SandboxShellMode::Proot
            && !timed_out
            && should_retry_proot_without_seccomp(exit_code, duration_ms, state.seccomp_disabled)
        {
            if let Ok(retry_res) = run_sandbox_once(
                shell_mode,
                &wrapper_path,
                cmd,
                cwd,
                &extra_binds,
                true,
                bounded_timeout,
            )
            .await
            {
                let (r_timed_out, r_exit, r_ms, r_out, r_err) = retry_res;
                let progressed = r_exit == Some(0) || r_exit != exit_code || r_ms > 1_500;
                if progressed {
                    seccomp_fallback_triggered = true;
                    let mut updated = state.clone();
                    updated.seccomp_disabled = true;
                    updated.updated_at = chrono::Utc::now().timestamp_millis();
                    if let Err(err) = save_proot_sandbox_state(&data_root, &updated) {
                        eprintln!(
                            "[ha-runtime][sandbox-exec] failed to persist seccompDisabled: {err}"
                        );
                    }
                    timed_out = r_timed_out;
                    exit_code = r_exit;
                    duration_ms = duration_ms.saturating_add(r_ms);
                    stdout_bytes = r_out;
                    stderr_bytes = r_err;
                }
            }
        }

        let (stdout_capped, stdout_truncated) =
            truncate_utf8_capped(&String::from_utf8_lossy(&stdout_bytes), SANDBOX_EXEC_MAX_OUTPUT_BYTES);
        let (stderr_capped, stderr_truncated) =
            truncate_utf8_capped(&String::from_utf8_lossy(&stderr_bytes), SANDBOX_EXEC_MAX_OUTPUT_BYTES);

        let mut secrets: Vec<String> = Vec::new();
        if let Some(auth) = self.load_standalone_zterm_auth() {
            secrets.push(auth.access_token);
        }
        if let Some(rt) = self.load_scoped_zterm_runtime() {
            secrets.push(rt.local_token);
        }
        if let Some(cs) = self.resolve_cluster_secret() {
            secrets.push(cs);
        }
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let stdout =
            ha_operators::vault_op::redact_secrets_from_output(&stdout_capped, &secret_refs);
        let stderr =
            ha_operators::vault_op::redact_secrets_from_output(&stderr_capped, &secret_refs);

        (
            200,
            json!({
                "ok": !timed_out && exit_code == Some(0),
                "shellMode": shell_mode.as_str(),
                "fallback": shell_mode == SandboxShellMode::SystemSh,
                "seccompFallbackTriggered": seccomp_fallback_triggered,
                "policyReason": policy_reason,
                "command": cmd,
                "exitCode": exit_code,
                "timedOut": timed_out,
                "durationMs": duration_ms,
                "stdout": stdout,
                "stderr": stderr,
                "stdoutTruncated": stdout_truncated,
                "stderrTruncated": stderr_truncated,
            }),
        )
    }
}

/// Removes temp files older than `max_age_secs` across `<data_root>/tmp` and `<data_root>/proot/tmp`,
/// and evicts oldest remaining files if total bytes exceed `max_bytes`.
/// Never touches `Documents/HumanAgent`, `Download/HumanAgent`, `Pictures/HumanAgent`, or `memory/`.
pub(crate) fn prune_android_temp_dirs(
    data_root: &Path,
    max_age_secs: u64,
    max_bytes: u64,
) -> Value {
    use std::time::{Duration, SystemTime};
    let now = SystemTime::now();
    let max_age = Duration::from_secs(max_age_secs);
    let dirs = [data_root.join("tmp"), data_root.join("proot/tmp")];
    let mut removed_files: u64 = 0;
    let mut freed_bytes: u64 = 0;
    let mut survivors: Vec<(SystemTime, u64, PathBuf)> = Vec::new();

    for dir in &dirs {
        let mut stack = vec![dir.clone()];
        while let Some(cur) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&cur) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(p);
                    continue;
                }
                if !meta.is_file() {
                    continue;
                }
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
                if age > max_age {
                    if ha_store::remove_file_if_exists(&p).is_ok() {
                        removed_files += 1;
                        freed_bytes = freed_bytes.saturating_add(meta.len());
                    }
                } else {
                    survivors.push((modified, meta.len(), p));
                }
            }
        }
    }

    let mut total_bytes: u64 = survivors.iter().map(|(_, len, _)| *len).sum();
    if total_bytes > max_bytes {
        survivors.sort_by_key(|(mtime, _, _)| *mtime);
        for (_, len, p) in survivors {
            if total_bytes <= max_bytes {
                break;
            }
            if ha_store::remove_file_if_exists(&p).is_ok() {
                removed_files += 1;
                freed_bytes = freed_bytes.saturating_add(len);
                total_bytes = total_bytes.saturating_sub(len);
            }
        }
    }

    json!({
        "removedFiles": removed_files,
        "freedBytes": freed_bytes,
        "remainingBytes": total_bytes,
    })
}

/// Seeds `<data_root>/AGENTS.md` on Android Local Edition only when missing (never overwrites user edits).
pub(crate) fn ensure_android_local_agents_md(data_root: &Path) -> Result<PathBuf, String> {
    let target = data_root.join("AGENTS.md");
    if target.exists() {
        return Ok(target);
    }
    let tmp_dir = data_root.join("tmp");
    let mem_dir = data_root.join("memory");
    ha_store::ensure_dir_exists(&tmp_dir)
        .map_err(|e| format!("create tmp dir {} failed: {e}", tmp_dir.display()))?;
    ha_store::ensure_dir_exists(&mem_dir)
        .map_err(|e| format!("create memory dir {} failed: {e}", mem_dir.display()))?;
    let docs = ha_operators::android_storage_policy_op::ANDROID_DEFAULT_DOCUMENTS_DIR;
    let downloads = ha_operators::android_storage_policy_op::ANDROID_DEFAULT_DOWNLOADS_DIR;
    let pictures = ha_operators::android_storage_policy_op::ANDROID_DEFAULT_PICTURES_DIR;
    let body = format!(
        "# HumanAgent 手机本地版项目规划与标准目录规范\n\n\
本机模式下，`global:ceo` 直接作为主交互 Agent 服务用户（通常无独立项目 `:explicit` Agent），负责日常问答、文档、下载、联网检索、手机 App 控制与个人规划；仅复杂多步后台任务才委托 `global:implicit`。\n\n\
## 标准目录（用户可直接操作优先）\n\n\
| 用途 | 手机路径 | PRoot 路径 | 规则 |\n\
| --- | --- | --- | --- |\n\
| 文档（默认产物） | `{docs}` | `/mnt/documents` | 报告、笔记、计划、PDF/Office 等用户可操作文档默认写入此目录；无全文件权限时走 `android.export_visible(category=\"document\")` |\n\
| 下载 | `{downloads}` | `/mnt/downloads` | 抓取/下载文件、归档与导出包默认写入此目录；无全文件权限时走 `android.export_visible(category=\"download\")` |\n\
| 图片 | `{pictures}` | `/mnt/pictures` | 生成图片与用户截图默认写入此目录并索引到相册；无全文件权限时走 `android.export_visible(category=\"picture\")` |\n\
| 临时目录 | `{}` | `/workspace/tmp`、`/tmp` | 一切中间文件、解压缓存与草稿脚本仅写此处，禁污染文档/下载目录 |\n\
| 内部记忆 | `{}` | `/workspace/memory` | `memory.md`（全局语义记忆）、`USER.md`（用户习惯与审批规则）、`SOUL.md`（人格原则）、`projects/<id>.md`（项目记忆） |\n\n\
## 临时文件清理规则\n\n\
1. 任务结案前主动删除本任务创建的临时文件，再设置 `closeoutChecklist.resourcesCleaned=true`。\n\
2. 运行时启动时自动清理 `{}` 与 `proot/tmp` 中超过 24 小时或超出 256 MB 的最旧文件，绝不触碰文档、下载、图片与 `memory/`。\n\
3. 用户可在「文件与存储 → 空间管理 → 清理临时文件」或 `POST /api/android/storage/cleanup` 手动清理。\n",
        tmp_dir.display(),
        mem_dir.display(),
        tmp_dir.display(),
    );
    ha_store::write_file_atomic(&target, &body)
        .map_err(|e| format!("write {} failed: {e}", target.display()))?;
    Ok(target)
}

#[cfg(test)]
mod android_local_dir_tests {
    use super::*;

    #[test]
    fn prune_android_temp_dirs_enforces_size_and_preserves_memory() {
        let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("ha-prune-test-{}", std::process::id()));
        ha_store::remove_dir_all_if_exists(&base).expect("clean pre-existing prune test dir");
        ha_store::ensure_dir_exists(&base.join("tmp")).expect("create tmp dir");
        ha_store::ensure_dir_exists(&base.join("proot/tmp")).expect("create proot tmp dir");
        ha_store::ensure_dir_exists(&base.join("memory")).expect("create memory dir");

        let mem_file = base.join("memory/USER.md");
        ha_store::write_file_atomic(&mem_file, "keep me").expect("write memory file");

        let old_file = base.join("tmp/a-old.bin");
        let new_file = base.join("proot/tmp/b-new.bin");
        ha_types::atomic_fs::atomic_write_bytes(&old_file, &[1u8; 64]).expect("write old file");
        std::thread::sleep(std::time::Duration::from_millis(25));
        ha_types::atomic_fs::atomic_write_bytes(&new_file, &[2u8; 64]).expect("write new file");

        // Cap at 80 bytes -> evicts older 64-byte file, keeps newer 64-byte file and memory/
        let res = prune_android_temp_dirs(&base, 24 * 3600, 80);
        assert_eq!(res["removedFiles"], 1);
        assert!(!old_file.exists());
        assert!(new_file.exists());
        assert_eq!(std::fs::read_to_string(&mem_file).unwrap(), "keep me");

        ha_store::remove_dir_all_if_exists(&base).expect("cleanup prune test dir");
    }

    #[test]
    fn ensure_android_local_agents_md_seeds_once_and_preserves_edits() {
        let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("ha-agents-seed-{}", std::process::id()));
        ha_store::remove_dir_all_if_exists(&base).expect("clean pre-existing seed test dir");
        let seeded = ensure_android_local_agents_md(&base).unwrap();
        let text = std::fs::read_to_string(&seeded).unwrap();
        assert!(text.contains("/storage/emulated/0/Documents/HumanAgent"));
        assert!(text.contains("/storage/emulated/0/Download/HumanAgent"));
        assert!(text.contains("/storage/emulated/0/Pictures/HumanAgent"));
        assert!(text.contains("memory.md") && text.contains("USER.md") && text.contains("SOUL.md"));
        assert!(text.contains("24 小时") && text.contains("256 MB"));

        ha_store::write_file_atomic(&seeded, "user custom plan").expect("overwrite seeded file");
        let second = ensure_android_local_agents_md(&base).unwrap();
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "user custom plan");

        ha_store::remove_dir_all_if_exists(&base).expect("cleanup seed test dir");
    }

    #[test]
    fn load_android_storage_policy_merges_canonical_dirs_for_legacy_file() {
        let base = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("ha-policy-merge-{}", std::process::id()));
        ha_store::remove_dir_all_if_exists(&base).expect("clean pre-existing policy test dir");
        ha_store::ensure_dir_exists(&base).expect("create policy test dir");
        let legacy = json!({
            "externalReadOnlyByDefault": true,
            "rootEnabled": false,
            "writableAllowlist": ["/storage/emulated/0/Download/ha-pr1-e2e"]
        });
        ha_store::write_file_atomic(
            &base.join(ANDROID_STORAGE_POLICY_FILENAME),
            &serde_json::to_string_pretty(&legacy).unwrap(),
        )
        .expect("write legacy policy");

        let effective = load_android_storage_policy(&base).unwrap();
        assert!(effective.external_read_only_by_default);
        assert!(effective
            .writable_allowlist
            .iter()
            .any(|p| p == "/storage/emulated/0/Download/ha-pr1-e2e"));
        for canonical in ANDROID_DEFAULT_WRITABLE_ALLOWLIST {
            assert!(
                effective.writable_allowlist.iter().any(|p| p == canonical),
                "missing canonical dir {canonical} in {:?}",
                effective.writable_allowlist
            );
        }
        assert!(!effective
            .writable_allowlist
            .iter()
            .any(|p| p == "/storage/emulated/0"));

        ha_store::remove_dir_all_if_exists(&base).expect("cleanup policy test dir");
    }
}
