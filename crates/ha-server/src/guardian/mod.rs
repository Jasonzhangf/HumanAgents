//! Dual-Runtime Immortal Guardian (`humanagent-rs guardian <run|seal-bedrock|status|install|render-*>`).
//!
//! Runs a thin HTTP/SSE reverse proxy + process supervisor without initializing `KernelRuntime`.
//! Owns the public port (`:10086`), supervises Active (`127.0.0.1:10087`) and on-demand
//! isolated Canary/versioned dispatch (`127.0.0.1:10088`), enforces Commit-Confirmed probation,
//! and automatically falls back through `Committed -> LKG -> Bedrock -> config.bedrock.toml`.

pub mod audit;
pub mod proxy;
pub mod supervisor;

use audit::{bedrock_binary_path, bedrock_config_path, bedrock_dir, now_iso, releases_root};
use ha_config::SafeBackupProviderConfig;
use proxy::{build_guardian_router, GuardianAppState};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use supervisor::{GuardianConfig, GuardianState};
use tokio::sync::RwLock;

struct GuardianLockGuard {
    path: PathBuf,
}

impl Drop for GuardianLockGuard {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_file(&self.path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[guardian] remove lock failed: {err}");
            }
        }
    }
}

fn acquire_guardian_lock(data_root: &Path) -> Result<GuardianLockGuard, String> {
    fs::create_dir_all(data_root)
        .map_err(|e| format!("failed to create {}: {e}", data_root.display()))?;
    let lock_path = data_root.join("guardian.lock");
    if let Ok(raw) = fs::read_to_string(&lock_path) {
        if let Ok(pid) = raw.trim().parse::<u32>() {
            if pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists() {
                return Err(format!(
                    "another guardian process (PID {pid}) already holds {}",
                    lock_path.display()
                ));
            }
        }
        let _err = fs::remove_file(&lock_path);
    }
    fs::write(&lock_path, format!("{}\n", std::process::id()))
        .map_err(|e| format!("failed to write {}: {e}", lock_path.display()))?;
    Ok(GuardianLockGuard { path: lock_path })
}

fn opt_str_from_map(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        map.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    })
}

fn resolve_effective_safe_backup(
    parsed: &BTreeMap<String, Value>,
    override_cfg: Option<&SafeBackupProviderConfig>,
) -> SafeBackupProviderConfig {
    let mut bp = override_cfg
        .filter(|c| !c.is_empty())
        .cloned()
        .unwrap_or_default();

    if bp.is_empty() {
        if let Some(sec) = parsed
            .get("safe_backup_provider")
            .or_else(|| parsed.get("safeBackupProvider"))
            .and_then(Value::as_object)
        {
            bp.provider_id = opt_str_from_map(sec, &["providerId", "provider_id"]);
            bp.base_url = opt_str_from_map(sec, &["baseUrl", "base_url"]);
            bp.protocol = opt_str_from_map(sec, &["protocol"]);
            bp.model = opt_str_from_map(sec, &["model"]);
            bp.api_key = opt_str_from_map(sec, &["apiKey", "api_key"]);
            bp.label = opt_str_from_map(sec, &["label"]);
            bp.max_tokens = sec
                .get("maxTokens")
                .or_else(|| sec.get("max_tokens"))
                .and_then(Value::as_u64)
                .filter(|&n| n > 0);
        }
    }

    if bp.is_empty() {
        if let Some(prov_sec) = parsed.get("provider").and_then(Value::as_object) {
            if let Some(fb_id) =
                opt_str_from_map(prov_sec, &["defaultFallbackProvider", "default_fallback_provider"])
            {
                bp.provider_id = Some(fb_id);
                bp.model =
                    opt_str_from_map(prov_sec, &["defaultFallbackModel", "default_fallback_model"]);
            }
        }
    }

    if let Some(pid) = bp.provider_id.clone() {
        let pool_key = format!("providers.{pid}");
        if let Some(sec) = parsed.get(&pool_key).and_then(Value::as_object) {
            if bp.base_url.is_none() {
                bp.base_url = opt_str_from_map(sec, &["baseUrl", "base_url"]);
            }
            if bp.protocol.is_none() {
                bp.protocol = opt_str_from_map(sec, &["protocol"]);
            }
            if bp.model.is_none() {
                bp.model = opt_str_from_map(sec, &["model"]);
            }
            if bp.api_key.is_none() {
                bp.api_key = opt_str_from_map(sec, &["apiKey", "api_key"]);
            }
            if bp.label.is_none() {
                bp.label = opt_str_from_map(sec, &["label"]);
            }
            if bp.max_tokens.is_none() {
                bp.max_tokens = sec
                    .get("maxTokens")
                    .or_else(|| sec.get("max_tokens"))
                    .and_then(Value::as_u64)
                    .filter(|&n| n > 0);
            }
        }
    } else if bp.base_url.is_some() {
        bp.provider_id = Some("safe-backup".to_string());
    }
    bp
}

/// Generates an immutable minimal `config.bedrock.toml` preserving cluster routing and
/// embedding `[safe_backup_provider]`, `[providers.<safe_id>]`, and `[provider_health]`
/// fallback chains so Bedrock recovery always has a working model backend.
pub fn render_bedrock_config_toml(
    existing_config: Option<&str>,
    port: u16,
    ultra_low_power: bool,
    safe_backup_override: Option<&SafeBackupProviderConfig>,
) -> (String, SafeBackupProviderConfig, bool) {
    let parsed = existing_config
        .map(ha_config::parse_simple_toml)
        .unwrap_or_default();

    let cluster_sec = parsed.get("cluster").and_then(Value::as_object);
    let ceo_url = cluster_sec.and_then(|s| opt_str_from_map(s, &["ceoUrl", "ceo_url"]));
    let advertise_url =
        cluster_sec.and_then(|s| opt_str_from_map(s, &["advertiseUrl", "advertise_url"]));

    let prov_sec = parsed.get("provider").and_then(Value::as_object);
    let mut base_url = prov_sec.and_then(|s| opt_str_from_map(s, &["baseUrl", "base_url"]));
    let mut default_provider =
        prov_sec.and_then(|s| opt_str_from_map(s, &["defaultProvider", "default_provider"]));
    let mut default_model =
        prov_sec.and_then(|s| opt_str_from_map(s, &["defaultModel", "default_model"]));

    let safe_bp = resolve_effective_safe_backup(&parsed, safe_backup_override);
    let has_api_key = safe_bp
        .api_key
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());

    // If no primary provider is present, boot directly onto the safe backup provider.
    if default_provider.is_none() {
        default_provider = safe_bp.provider_id.clone();
    }
    if default_model.is_none() {
        default_model = safe_bp.model.clone();
    }
    if base_url.is_none() {
        base_url = safe_bp.base_url.clone();
    }

    let mut out = if ultra_low_power {
        format!(
            "[serve]\nhost = \"127.0.0.1\"\nport = {port}\nheadless = true\nultra_low_power = true\n\n[power]\ntier = \"ultra_low_power\"\nenabled = true\nmax_concurrent_tasks = 2\nmemory_soft_limit_mb = 128\npause_background_patrols = true\n\n[execution]\nmax_concurrency = 2\ndefault_project_max_concurrency = 1\n\n[storage]\nmax_sessions_mb = 128\nauto_archive_after_days = 1\nglobal_session_retention_days = 2\nsubagent_session_retention_days = 1\n"
        )
    } else {
        format!(
            "[serve]\nhost = \"127.0.0.1\"\nport = {port}\nheadless = false\n\n[execution]\nmax_concurrency = 8\ndefault_project_max_concurrency = 4\n\n[storage]\nmax_sessions_mb = 1024\nauto_archive_after_days = 7\n"
        )
    };

    if ceo_url.is_some() || advertise_url.is_some() {
        out.push_str("\n[cluster]\n");
        if let Some(u) = ceo_url {
            out.push_str(&format!("ceoUrl = \"{u}\"\n"));
        }
        if let Some(u) = advertise_url {
            out.push_str(&format!("advertiseUrl = \"{u}\"\n"));
        }
    }

    if base_url.is_some()
        || default_provider.is_some()
        || default_model.is_some()
        || !safe_bp.is_empty()
    {
        out.push_str("\n[provider]\n");
        if let Some(u) = base_url {
            out.push_str(&format!("baseUrl = \"{u}\"\n"));
        }
        if let Some(p) = default_provider {
            out.push_str(&format!("defaultProvider = \"{p}\"\n"));
        }
        if let Some(m) = default_model {
            out.push_str(&format!("defaultModel = \"{m}\"\n"));
        }
        if let Some(ref pid) = safe_bp.provider_id {
            out.push_str(&format!("defaultFallbackProvider = \"{pid}\"\n"));
        }
        if let Some(ref m) = safe_bp.model {
            out.push_str(&format!("defaultFallbackModel = \"{m}\"\n"));
        }
    }

    if !safe_bp.is_empty() {
        out.push_str("\n[safe_backup_provider]\n");
        if let Some(ref pid) = safe_bp.provider_id {
            out.push_str(&format!("providerId = \"{pid}\"\n"));
        }
        if let Some(ref u) = safe_bp.base_url {
            out.push_str(&format!("baseUrl = \"{u}\"\n"));
        }
        if let Some(ref proto) = safe_bp.protocol {
            out.push_str(&format!("protocol = \"{proto}\"\n"));
        }
        if let Some(ref m) = safe_bp.model {
            out.push_str(&format!("model = \"{m}\"\n"));
        }
        if let Some(ref lbl) = safe_bp.label {
            out.push_str(&format!("label = \"{lbl}\"\n"));
        }
        if let Some(mt) = safe_bp.max_tokens {
            out.push_str(&format!("maxTokens = {mt}\n"));
        }
        if let Some(ref key) = safe_bp.api_key {
            out.push_str(&format!("apiKey = \"{key}\"\n"));
        }

        if let (Some(pid), Some(u)) = (&safe_bp.provider_id, &safe_bp.base_url) {
            let proto = safe_bp.protocol.as_deref().unwrap_or("responses");
            let lbl = safe_bp.label.as_deref().unwrap_or("Safe Backup Provider");
            let mt = safe_bp.max_tokens.unwrap_or(32_768);
            out.push_str(&format!(
                "\n[providers.{pid}]\nkind = \"http\"\nenabled = true\nlabel = \"{lbl}\"\nbaseUrl = \"{u}\"\nprotocol = \"{proto}\"\nmaxTokens = {mt}\n"
            ));
            if let Some(ref m) = safe_bp.model {
                out.push_str(&format!("model = \"{m}\"\nmodels = [\"{m}\"]\n"));
            }
            if let Some(ref key) = safe_bp.api_key {
                out.push_str(&format!("apiKey = \"{key}\"\n"));
            }
        }

        if let Some(tag) = safe_bp.summary_tag() {
            out.push_str(&format!(
                "\n[provider_health]\nfallbackProviders = [\"{tag}\"]\n"
            ));
        }
    }

    (out, safe_bp, has_api_key)
}

/// Seals the immutable Bedrock binary + `config.bedrock.toml` under `<data_root>/releases/bedrock/`.
/// When `from_current` is true and `source_binary` is omitted, resolves `<data_root>/releases/current`.
pub fn seal_bedrock(
    data_root: &Path,
    source_binary: Option<&Path>,
    from_current: bool,
    explicit_config: Option<&Path>,
    active_port: u16,
    version: Option<&str>,
    ultra_low_power: bool,
    safe_backup_override: Option<&SafeBackupProviderConfig>,
) -> Result<Value, String> {
    let resolved_src = if let Some(src) = source_binary {
        src.to_path_buf()
    } else if from_current {
        let cur = releases_root(data_root).join("current");
        fs::canonicalize(&cur).unwrap_or(cur)
    } else {
        return Err("either --binary <PATH> or --from-current is required".to_string());
    };
    if !resolved_src.exists() {
        return Err(format!(
            "source binary does not exist: {}",
            resolved_src.display()
        ));
    }

    let dir = bedrock_dir(data_root);
    fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create bedrock dir {}: {e}", dir.display()))?;
    let dest_bin = bedrock_binary_path(data_root);
    if dest_bin.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _err = fs::set_permissions(&dest_bin, fs::Permissions::from_mode(0o755));
        }
    }
    if resolved_src.canonicalize().ok() != dest_bin.canonicalize().ok() {
        let tmp_bin = dir.join("humanagent-rs.sealing");
        fs::copy(&resolved_src, &tmp_bin)
            .map_err(|e| format!("failed to copy bedrock binary: {e}"))?;
        fs::rename(&tmp_bin, &dest_bin)
            .map_err(|e| format!("failed to place bedrock binary: {e}"))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dest_bin, fs::Permissions::from_mode(0o555))
            .map_err(|e| format!("failed to lock bedrock binary 0555: {e}"))?;
    }

    let existing_cfg = explicit_config
        .map(|p| fs::read_to_string(p).ok())
        .unwrap_or_else(|| fs::read_to_string(data_root.join("config.toml")).ok());
    let dest_cfg = bedrock_config_path(data_root);
    if dest_cfg.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _err = fs::set_permissions(&dest_cfg, fs::Permissions::from_mode(0o644));
        }
    }
    let (rendered, resolved_safe_bp, has_api_key) = render_bedrock_config_toml(
        existing_cfg.as_deref(),
        active_port,
        ultra_low_power,
        safe_backup_override,
    );
    ha_types::atomic_write_str(&dest_cfg, &rendered)
        .map_err(|e| format!("failed to write config.bedrock.toml: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if has_api_key { 0o400 } else { 0o444 };
        let _err = fs::set_permissions(&dest_cfg, fs::Permissions::from_mode(mode));
    }

    let safe_bp_tag = resolved_safe_bp.summary_tag();
    let meta = json!({
        "version": version.unwrap_or(env!("CARGO_PKG_VERSION")),
        "sealedAt": now_iso(),
        "sourceBinary": resolved_src.display().to_string(),
        "binaryPath": dest_bin.display().to_string(),
        "configPath": dest_cfg.display().to_string(),
        "ultraLowPower": ultra_low_power,
        "safeBackupProvider": safe_bp_tag,
        "sizeBytes": fs::metadata(&dest_bin).map(|m| m.len()).unwrap_or(0),
    });
    let meta_path = dir.join("bedrock.json");
    if meta_path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _err = fs::set_permissions(&meta_path, fs::Permissions::from_mode(0o644));
        }
    }
    ha_types::atomic_write_str(
        &meta_path,
        &serde_json::to_string_pretty(&meta).unwrap_or_default(),
    )
    .map_err(|e| format!("failed to write bedrock.json: {e}"))?;
    Ok(meta)
}

/// Renders a hardened systemd unit permanently running `releases/bedrock/humanagent-rs guardian run`.
pub fn render_guardian_systemd_unit(
    data_root: &Path,
    port: u16,
    active_port: u16,
    ultra_low_power: bool,
) -> String {
    let bin = bedrock_binary_path(data_root);
    let home = ha_types::home_dir().unwrap_or_else(|| PathBuf::from("/root"));
    let mode_flags = if ultra_low_power {
        "--ultra-low-power --headless"
    } else {
        "--headless"
    };
    let mem_limits = if ultra_low_power {
        "MemoryHigh=128M\nMemoryMax=256M\n"
    } else {
        ""
    };
    format!(
        "[Unit]\nDescription=HumanAgent Immortal Guardian (Dual-Runtime)\nAfter=network-online.target\nStartLimitIntervalSec=0\n\n[Service]\nType=simple\nEnvironment=HOME={}\nEnvironment=PATH=/usr/local/bin:/usr/bin:/bin\nExecStart={} guardian run --host 0.0.0.0 --port {port} --active-port {active_port} --data-root {} {mode_flags}\nRestart=always\nRestartSec=2\n{mem_limits}\n[Install]\nWantedBy=multi-user.target\n",
        home.display(),
        bin.display(),
        data_root.display(),
    )
}

/// Renders an OpenWrt `procd` init script (`/etc/init.d/humanagent-rs`) running Guardian.
pub fn render_guardian_openwrt_init_script(
    data_root: &Path,
    port: u16,
    active_port: u16,
    ultra_low_power: bool,
) -> String {
    let bin = bedrock_binary_path(data_root);
    let mode_flag = if ultra_low_power {
        " --ultra-low-power"
    } else {
        ""
    };
    format!(
        r#"#!/bin/sh /etc/rc.common
START=95
STOP=10
USE_PROCD=1

start_service() {{
    procd_open_instance
    procd_set_param command "{bin}" guardian run --host 0.0.0.0 --port {port} --active-port {active_port} --data-root "{root}" --headless{mode_flag}
    procd_set_param respawn 3600 5 0
    procd_set_param stdout 1
    procd_set_param stderr 1
    procd_close_instance
}}
"#,
        bin = bin.display(),
        root = data_root.display(),
    )
}

/// Renders a macOS LaunchAgent plist running Guardian (callers must sign via `scripts/install-macos-signed.sh`).
pub fn render_guardian_launchd_plist(
    bin_path: &Path,
    data_root: &Path,
    port: u16,
    active_port: u16,
    ultra_low_power: bool,
) -> String {
    let log_path = data_root.join("guardian.log");
    let err_path = data_root.join("guardian.err.log");
    let extra_arg = if ultra_low_power {
        "    <string>--ultra-low-power</string>\n"
    } else {
        "    <string>--with-ui</string>\n"
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>ai.humanagent.daemon</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
    <string>guardian</string>
    <string>run</string>
    <string>--host</string>
    <string>0.0.0.0</string>
    <string>--port</string>
    <string>{port}</string>
    <string>--active-port</string>
    <string>{active_port}</string>
    <string>--data-root</string>
    <string>{}</string>
{}  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>1</integer>
  <key>ExitTimeOut</key>
  <integer>2</integer>
  <key>StandardOutPath</key>
  <string>{}</string>
  <key>StandardErrorPath</key>
  <string>{}</string>
</dict>
</plist>
"#,
        bin_path.display(),
        data_root.display(),
        extra_arg,
        log_path.display(),
        err_path.display()
    )
}

/// Installs Guardian as the persistent system service on Linux (`systemd`) or OpenWrt (`procd`).
/// On macOS, refuses unsigned installation and returns the rendered plist + signing instructions.
pub fn install_guardian_service(
    data_root: &Path,
    port: u16,
    active_port: u16,
    ultra_low_power: bool,
) -> Result<Value, String> {
    let bin = bedrock_binary_path(data_root);
    if !bin.exists() {
        return Err(format!(
            "bedrock binary missing at {}; run `humanagent-rs guardian seal-bedrock --from-current --confirm` first",
            bin.display()
        ));
    }
    if cfg!(target_os = "macos") {
        let plist = render_guardian_launchd_plist(&bin, data_root, port, active_port, ultra_low_power);
        return Ok(json!({
            "ok": false,
            "platform": "macos-launchd",
            "reason": "macOS requires fixed signing via scripts/install-macos-signed.sh; refusing ad-hoc install",
            "plistPreview": plist,
        }));
    }
    if cfg!(target_os = "linux") {
        if crate::daemon::is_openwrt_host() {
            let init_path = PathBuf::from("/etc/init.d/humanagent-rs");
            let content = render_guardian_openwrt_init_script(data_root, port, active_port, ultra_low_power);
            fs::write(&init_path, content)
                .map_err(|e| format!("failed to write {}: {e}", init_path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _err = fs::set_permissions(&init_path, fs::Permissions::from_mode(0o755));
            }
            let _en = Command::new(&init_path).arg("enable").output();
            let _rs = Command::new(&init_path).arg("restart").output();
            return Ok(json!({
                "ok": true,
                "platform": "openwrt-procd",
                "initScript": init_path.display().to_string(),
                "ultraLowPower": ultra_low_power,
            }));
        }
        let unit_path = PathBuf::from("/etc/systemd/system/humanagent-rs.service");
        let content = render_guardian_systemd_unit(data_root, port, active_port, ultra_low_power);
        fs::write(&unit_path, content)
            .map_err(|e| format!("failed to write {}: {e}", unit_path.display()))?;
        let _dr = Command::new("systemctl").arg("daemon-reload").output();
        let _en = Command::new("systemctl")
            .args(["enable", "--now", "humanagent-rs"])
            .output();
        return Ok(json!({
            "ok": true,
            "platform": "linux-systemd-system",
            "unit": unit_path.display().to_string(),
            "ultraLowPower": ultra_low_power,
        }));
    }
    Err(format!("unsupported OS for guardian install: {}", std::env::consts::OS))
}

/// Main Guardian server loop (thin proxy + process supervisor, zero `KernelRuntime`).
pub async fn run_guardian_server(cfg: GuardianConfig) -> Result<(), String> {
    let _lock = acquire_guardian_lock(&cfg.data_root)?;
    let bind_addr = format!("{}:{}", cfg.host, cfg.port);
    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .map_err(|e| format!("guardian failed to bind {bind_addr}: {e}"))?;

    let state = Arc::new(RwLock::new(GuardianState::new(cfg.clone())));
    {
        let mut guard = state.write().await;
        if let Err(err) = guard.boot_active_with_fallback().await {
            eprintln!("[guardian] initial boot error (continuing watchdog loop): {err}");
        }
    }

    let watchdog_state = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let mut guard = watchdog_state.write().await;
            guard.tick_watchdog().await;
        }
    });

    let proxy_client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .pool_idle_timeout(Duration::from_secs(15))
        .tcp_keepalive(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let app = build_guardian_router(GuardianAppState {
        inner: state,
        proxy_client,
    });
    println!(
        "HumanAgent Immortal Guardian listening on http://{bind_addr} [active: 127.0.0.1:{}, canary: 127.0.0.1:{}, ultra_low_power: {}, probation: {}s]",
        cfg.active_port, cfg.canary_port, cfg.ultra_low_power, cfg.probation_secs
    );
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("guardian server exited with error: {e}"))
}

pub async fn fetch_guardian_status(base_url: &str) -> Result<Value, String> {
    let url = format!("{}/api/guardian/status", base_url.trim_end_matches('/'));
    let resp = reqwest::Client::new()
        .get(&url)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| format!("failed to reach {url}: {e}"))?;
    let status = resp.status();
    let val = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("invalid JSON from {url}: {e}"))?;
    if !status.is_success() {
        return Err(format!("{url} returned HTTP {status}: {val}"));
    }
    Ok(val)
}
