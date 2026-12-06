use crate::KernelRuntime;
use ha_operators::web_search_op::{
    build_ego_search_script, build_search_plan, detect_block_reason, evaluate_search_success,
    extract_domain, extract_readable_from_html, is_network_or_geo_block_error, is_overseas_domain,
    load_search_route_memory, plan_execution_routes, record_local_network_failure,
    record_local_success, record_remote_failure, record_remote_success, save_search_route_memory,
    search_route_memory_path, ExecutionRoute, OnlineRemoteNode, SearchEngineId, SearchIntent,
    EGO_SEARCH_JSON_MARKER, MAX_READABLE_CHARS,
};
use ha_operators::zterm_bridge_op::{load_zterm_daemon_runtime, zterm_directory};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use uuid::Uuid;

const MAX_CONCURRENT_LOCAL_BROWSERS: usize = 3;
const TEMP_CHROME_DIR_PREFIX: &str = "ha-headless-chrome-";

static BROWSER_SEARCH_SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
static TRACKED_EGO_SPACES: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static TRACKED_TEMP_DIRS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn browser_semaphore() -> &'static Arc<Semaphore> {
    BROWSER_SEARCH_SEMAPHORE.get_or_init(|| Arc::new(Semaphore::new(MAX_CONCURRENT_LOCAL_BROWSERS)))
}

fn tracked_ego_spaces() -> &'static Mutex<HashSet<String>> {
    TRACKED_EGO_SPACES.get_or_init(|| Mutex::new(HashSet::new()))
}

fn tracked_temp_dirs() -> &'static Mutex<HashSet<PathBuf>> {
    TRACKED_TEMP_DIRS.get_or_init(|| Mutex::new(HashSet::new()))
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}{}",
            &Uuid::new_v4().simple().to_string()[..10]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("failed to create temp browser profile dir: {e}"))?;
        if let Ok(mut set) = tracked_temp_dirs().lock() {
            set.insert(dir.clone());
        }
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
        if let Ok(mut set) = tracked_temp_dirs().lock() {
            set.remove(&self.path);
        }
    }
}

#[derive(Debug, Clone)]
struct ExtractedPage {
    url: String,
    title: String,
    text: String,
    source: String,
    links: Vec<Value>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn resolve_ego_browser_bin() -> Option<String> {
    if std::process::Command::new("ego-browser")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return Some("ego-browser".to_string());
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidates = [
            format!("{home}/.local/bin/ego-browser"),
            format!("{home}/.local/share/ego/active_version_dir/Helpers/ego-browser"),
        ];
        for cand in candidates {
            if Path::new(&cand).exists()
                && std::process::Command::new(&cand)
                    .arg("--version")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
            {
                return Some(cand);
            }
        }
    }
    None
}

fn ego_browser_available() -> bool {
    resolve_ego_browser_bin().is_some()
}

fn resolve_system_browser_bin() -> Option<String> {
    let path_bins = [
        "google-chrome",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "brave-browser",
    ];
    for bin in path_bins {
        if std::process::Command::new(bin)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Some(bin.to_string());
        }
    }
    let abs_candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ];
    for cand in abs_candidates {
        if Path::new(cand).exists() {
            return Some(cand.to_string());
        }
    }
    None
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn parse_ego_output(stdout: &str, stderr: &str, fallback_url: &str) -> Result<ExtractedPage, String> {
    for line in stdout.lines().rev().chain(stderr.lines().rev()) {
        if let Some(json_str) = line.strip_prefix(EGO_SEARCH_JSON_MARKER) {
            let parsed: Value = serde_json::from_str(json_str)
                .map_err(|e| format!("ego-browser json parse failed: {e}"))?;
            if parsed.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                let url = parsed
                    .get("url")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(fallback_url)
                    .to_string();
                let title = parsed
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let text = parsed
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(MAX_READABLE_CHARS)
                    .collect();
                let source = parsed
                    .get("source")
                    .and_then(|v| v.as_str())
                    .unwrap_or("ego-browser")
                    .to_string();
                let links = parsed
                    .get("links")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                return Ok(ExtractedPage {
                    url,
                    title,
                    text,
                    source,
                    links,
                });
            }
            let err_msg = parsed
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("ego-browser operation failed");
            return Err(err_msg.to_string());
        }
    }
    Err(format!(
        "ego-browser exited without structured output: {}",
        stderr.trim().chars().take(400).collect::<String>()
    ))
}

async fn finish_ego_space_best_effort(ego_bin: &str, space_name: &str) -> bool {
    let space_json = serde_json::to_string(space_name).unwrap_or_else(|_| "\"\"".into());
    let cleanup_script = format!(
        "const t = await taskSpace({space_json}); await t.finish({{ keep: [] }});"
    );
    let mut cmd = tokio::process::Command::new(ego_bin);
    cmd.args(["nodejs", "-e", &cleanup_script])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(6), cmd.status()).await {
        Ok(Ok(status)) => status.success(),
        _ => false,
    }
}

async fn run_local_ego_extract(
    url: &str,
    wait_selector: Option<&str>,
    timeout_ms: u64,
) -> Result<ExtractedPage, String> {
    let ego_bin = resolve_ego_browser_bin()
        .ok_or_else(|| "ego-browser binary not found in PATH or ~/.local/bin".to_string())?;
    let _permit = browser_semaphore()
        .acquire()
        .await
        .map_err(|_| "browser semaphore closed".to_string())?;

    let space_name = format!("ha-search-{}", &Uuid::new_v4().simple().to_string()[..8]);
    if let Ok(mut set) = tracked_ego_spaces().lock() {
        set.insert(space_name.clone());
    }
    let script = build_ego_search_script(&space_name, url, wait_selector, timeout_ms, true);
    let mut child = tokio::process::Command::new(&ego_bin)
        .arg("nodejs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("failed to spawn ego-browser: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(script.as_bytes()).await {
            let _ = child.kill().await;
            let _ = finish_ego_space_best_effort(&ego_bin, &space_name).await;
            if let Ok(mut set) = tracked_ego_spaces().lock() {
                set.remove(&space_name);
            }
            return Err(format!("failed to write ego-browser script: {e}"));
        }
        let _ = stdin.shutdown().await;
    }

    let hard_timeout = Duration::from_millis(timeout_ms.clamp(5_000, 60_000) + 10_000);
    let out = match tokio::time::timeout(hard_timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => {
            if let Ok(mut set) = tracked_ego_spaces().lock() {
                set.remove(&space_name);
            }
            o
        }
        Ok(Err(e)) => {
            let _ = finish_ego_space_best_effort(&ego_bin, &space_name).await;
            if let Ok(mut set) = tracked_ego_spaces().lock() {
                set.remove(&space_name);
            }
            return Err(format!("ego-browser wait failed: {e}"));
        }
        Err(_) => {
            // Child process is terminated automatically by kill_on_drop(true);
            // reclaim the TaskSpace explicitly so no orphan space remains.
            if finish_ego_space_best_effort(&ego_bin, &space_name).await {
                if let Ok(mut set) = tracked_ego_spaces().lock() {
                    set.remove(&space_name);
                }
            }
            return Err(format!(
                "ego-browser timed out after {}ms",
                hard_timeout.as_millis()
            ));
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    parse_ego_output(&stdout, &stderr, url)
}

async fn run_local_system_chrome_extract(
    url: &str,
    timeout_ms: u64,
) -> Result<ExtractedPage, String> {
    let chrome_bin = resolve_system_browser_bin()
        .ok_or_else(|| "no system Chrome/Chromium/Edge binary found".to_string())?;
    let _permit = browser_semaphore()
        .acquire()
        .await
        .map_err(|_| "browser semaphore closed".to_string())?;
    let profile_guard = TempDirGuard::create(TEMP_CHROME_DIR_PREFIX)?;

    let mut cmd = tokio::process::Command::new(&chrome_bin);
    cmd.args([
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-extensions",
        "--virtual-time-budget=6000",
        "--dump-dom",
    ])
    .arg(format!("--user-data-dir={}", profile_guard.path().display()))
    .arg(url)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let hard_timeout = Duration::from_millis(timeout_ms.clamp(5_000, 45_000));
    let out = match tokio::time::timeout(hard_timeout, cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(format!("system browser exec failed: {e}")),
        Err(_) => {
            return Err(format!(
                "system browser timed out after {}ms",
                hard_timeout.as_millis()
            ));
        }
    };
    // `profile_guard` drops automatically here, deleting the temp user-data-dir.
    let html = String::from_utf8_lossy(&out.stdout);
    if html.trim().len() < 80 {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "system browser returned empty DOM (code={:?}): {}",
            out.status.code(),
            stderr.trim().chars().take(300).collect::<String>()
        ));
    }
    let parsed = extract_readable_from_html(&html);
    let links: Vec<Value> = parsed
        .links
        .into_iter()
        .map(|l| json!({ "title": l.title, "url": l.url }))
        .collect();
    Ok(ExtractedPage {
        url: url.to_string(),
        title: parsed.title,
        text: parsed.text,
        source: "system_chrome_headless".to_string(),
        links,
    })
}

async fn run_remote_vps_extract(
    device_id: &str,
    url: &str,
    wait_selector: Option<&str>,
    timeout_ms: u64,
) -> Result<(ExtractedPage, String), String> {
    let space_name = format!("ha-rsearch-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let ego_script = build_ego_search_script(&space_name, url, wait_selector, timeout_ms, true);
    let curl_secs = (timeout_ms / 1000).clamp(5, 30);
    let url_q = shell_single_quote(url);
    let defuddle_q = shell_single_quote(&format!("https://defuddle.md/{url}"));
    let jina_q = shell_single_quote(&format!("https://r.jina.ai/{url}"));
    let ego_q = shell_single_quote(&ego_script);

    let remote_cmd = format!(
        r#"if command -v ego-browser >/dev/null 2>&1; then
  printf '%s' {ego_q} | ego-browser nodejs
  exit $?
fi
for reader_url in {defuddle_q} {jina_q}; do
  body=$(curl -fsSL --max-time {curl_secs} "$reader_url" 2>/dev/null || true)
  if [ "${{#body}}" -ge 120 ]; then
    printf '__HA_REMOTE_READER_OK__\n%s' "$body"
    exit 0
  fi
done
raw=$(curl -fsSL --max-time {curl_secs} -A 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36' {url_q} 2>&1)
rc=$?
if [ $rc -ne 0 ]; then
  printf '__HA_REMOTE_ERR__:%s\n' "$raw"
  exit 1
fi
if command -v python3 >/dev/null 2>&1; then
  printf '%s' "$raw" | python3 -c '
import sys, re, html
s = sys.stdin.read()
s = re.sub(r"(?is)<(script|style|noscript)[^>]*>.*?</\1>", " ", s)
title_m = re.search(r"(?is)<title[^>]*>(.*?)</title>", s)
title = html.unescape(re.sub(r"\s+", " ", title_m.group(1)).strip()) if title_m else ""
text = html.unescape(re.sub(r"(?s)<[^>]+>", " ", s))
text = re.sub(r"\s+", " ", text).strip()[:15000]
print("__HA_REMOTE_HTML_TITLE__:" + title)
print("__HA_REMOTE_HTML_BODY__")
print(text)
'
else
  printf '__HA_REMOTE_READER_OK__\n%s' "$(printf '%s' "$raw" | head -c 15000)"
fi"#
    );

    let hard_timeout = Duration::from_millis(timeout_ms.clamp(8_000, 60_000) + 12_000);
    let mut cmd = tokio::process::Command::new("zterm");
    cmd.args(["exec", "--device", device_id, "--", "sh", "-lc", &remote_cmd])
        .kill_on_drop(true);
    let mut out = match tokio::time::timeout(hard_timeout, cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(format!("zterm exec failed on {device_id}: {e}")),
        Err(_) => {
            return Err(format!(
                "remote search on {device_id} timed out after {}ms",
                hard_timeout.as_millis()
            ));
        }
    };
    let initial_err = format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() && initial_err.contains("存在多个 session") {
        let first_session = initial_err
            .split('（')
            .nth(1)
            .and_then(|s| s.split('）').next())
            .and_then(|list| list.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(sess) = first_session {
            let mut retry_cmd = tokio::process::Command::new("zterm");
            retry_cmd
                .args([
                    "exec",
                    "--device",
                    device_id,
                    "--session",
                    sess,
                    "--",
                    "sh",
                    "-lc",
                    &remote_cmd,
                ])
                .kill_on_drop(true);
            if let Ok(Ok(retry_out)) = tokio::time::timeout(hard_timeout, retry_cmd.output()).await {
                out = retry_out;
            }
        }
    } else if !out.status.success() && initial_err.contains("没有可用 session") {
        let mut create_cmd = tokio::process::Command::new("zterm");
        create_cmd
            .args(["session", "create", "--device", device_id, "main"])
            .kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(8), create_cmd.output()).await;
        let mut retry_cmd = tokio::process::Command::new("zterm");
        retry_cmd
            .args(["exec", "--device", device_id, "--", "sh", "-lc", &remote_cmd])
            .kill_on_drop(true);
        if let Ok(Ok(retry_out)) = tokio::time::timeout(hard_timeout, retry_cmd.output()).await {
            out = retry_out;
        }
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    if stdout.contains(EGO_SEARCH_JSON_MARKER) || stderr.contains(EGO_SEARCH_JSON_MARKER) {
        let page = parse_ego_output(&stdout, &stderr, url)?;
        return Ok((page, "remote_ego_browser".to_string()));
    }
    if let Some(pos) = stdout.find("__HA_REMOTE_READER_OK__\n") {
        let body = stdout[pos + "__HA_REMOTE_READER_OK__\n".len()..].trim();
        let text: String = body.chars().take(MAX_READABLE_CHARS).collect();
        return Ok((
            ExtractedPage {
                url: url.to_string(),
                title: String::new(),
                text,
                source: "remote_http_reader".to_string(),
                links: Vec::new(),
            },
            "remote_vps_http".to_string(),
        ));
    }
    if let Some(body_pos) = stdout.find("__HA_REMOTE_HTML_BODY__\n") {
        let title = stdout
            .lines()
            .find_map(|l| l.strip_prefix("__HA_REMOTE_HTML_TITLE__:"))
            .unwrap_or("")
            .trim()
            .to_string();
        let body = stdout[body_pos + "__HA_REMOTE_HTML_BODY__\n".len()..].trim();
        let text: String = body.chars().take(MAX_READABLE_CHARS).collect();
        return Ok((
            ExtractedPage {
                url: url.to_string(),
                title,
                text,
                source: "remote_html_extract".to_string(),
                links: Vec::new(),
            },
            "remote_vps_http".to_string(),
        ));
    }
    if let Some(err_line) = stdout.lines().find_map(|l| l.strip_prefix("__HA_REMOTE_ERR__:")) {
        return Err(format!("remote fetch failed on {device_id}: {}", err_line.trim()));
    }
    Err(format!(
        "remote search failed on {device_id} (code={:?}): {}",
        out.status.code(),
        if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        }
        .chars()
        .take(400)
        .collect::<String>()
    ))
}

impl KernelRuntime {
    /// One-click cleanup for all locally managed search/browser resources:
    /// closes any tracked `ego-browser` TaskSpaces and deletes leftover temp Chrome profile dirs.
    pub async fn cleanup_web_search_resources(&self) -> Value {
        let mut cleaned_ego_spaces = Vec::new();
        let mut failed_ego_spaces = Vec::new();
        let spaces: Vec<String> = tracked_ego_spaces()
            .lock()
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        if let Some(ego_bin) = resolve_ego_browser_bin() {
            for sp in spaces {
                if finish_ego_space_best_effort(&ego_bin, &sp).await {
                    cleaned_ego_spaces.push(sp.clone());
                    if let Ok(mut set) = tracked_ego_spaces().lock() {
                        set.remove(&sp);
                    }
                } else {
                    failed_ego_spaces.push(sp);
                }
            }
        }

        let mut cleaned_temp_dirs = Vec::new();
        let tracked_dirs: Vec<PathBuf> = tracked_temp_dirs()
            .lock()
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        for dir in tracked_dirs {
            if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                cleaned_temp_dirs.push(dir.display().to_string());
                if let Ok(mut set) = tracked_temp_dirs().lock() {
                    set.remove(&dir);
                }
            }
        }
        // Also sweep any orphaned `ha-headless-chrome-*` directories in system temp_dir
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if name.starts_with(TEMP_CHROME_DIR_PREFIX) && p.is_dir() {
                        if std::fs::remove_dir_all(&p).is_ok() {
                            cleaned_temp_dirs.push(p.display().to_string());
                        }
                    }
                }
            }
        }

        json!({
            "ok": true,
            "cleanedEgoSpaces": cleaned_ego_spaces,
            "failedEgoSpaces": failed_ego_spaces,
            "cleanedTempDirs": cleaned_temp_dirs,
            "localEgoBrowserAvailable": ego_browser_available(),
            "systemBrowserBin": resolve_system_browser_bin(),
        })
    }

    pub(crate) async fn discover_online_remote_search_nodes(&self) -> Vec<OnlineRemoteNode> {
        let Some(rt) = load_zterm_daemon_runtime() else {
            return Vec::new();
        };
        let Ok(dir) = zterm_directory(&self.client, &rt, None).await else {
            return Vec::new();
        };
        let devices = dir
            .get("directory")
            .and_then(|d| d.get("devices"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        devices
            .into_iter()
            .filter_map(|dev| {
                let device_id = dev
                    .get("deviceId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                if device_id == rt.device_id {
                    return None;
                }
                let online = dev
                    .get("daemon")
                    .and_then(|d| d.get("presence"))
                    .and_then(|p| p.get("connected"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !online {
                    return None;
                }
                let raw_name = dev
                    .get("deviceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&device_id);
                let device_name = raw_name
                    .split('|')
                    .next()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&device_id)
                    .to_string();
                let apps = dev
                    .get("daemon")
                    .and_then(|d| d.get("apps"))
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let has_browser_bridge = apps.iter().any(|a| {
                    a.get("appId").and_then(|v| v.as_str()) == Some("browser-bridge")
                        && a.get("status").and_then(|v| v.as_str()) != Some("offline")
                });
                Some(OnlineRemoteNode {
                    device_id,
                    device_name,
                    has_browser_bridge,
                })
            })
            .collect()
    }

    async fn fetch_via_local_http_readers(
        &self,
        url: &str,
        timeout_ms: u64,
    ) -> Result<ExtractedPage, String> {
        let timeout = Duration::from_millis(timeout_ms.clamp(4_000, 30_000));
        let readers = [
            ("defuddle", format!("https://defuddle.md/{url}")),
            ("jina_reader", format!("https://r.jina.ai/{url}")),
        ];
        let mut last_err = String::new();
        for (label, reader_url) in readers {
            match self
                .client
                .get(&reader_url)
                .timeout(timeout)
                .header("User-Agent", "HumanAgent/1.0")
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success() {
                        last_err = format!("{label} HTTP {}", status.as_u16());
                        continue;
                    }
                    match resp.text().await {
                        Ok(body) => {
                            let trimmed = body.trim();
                            if trimmed.chars().count() < 80 {
                                last_err = format!("{label} returned short content");
                                continue;
                            }
                            if let Some(reason) = detect_block_reason(url, "", trimmed) {
                                last_err = format!("{label} {reason}");
                                continue;
                            }
                            return Ok(ExtractedPage {
                                url: url.to_string(),
                                title: String::new(),
                                text: trimmed.chars().take(MAX_READABLE_CHARS).collect(),
                                source: label.to_string(),
                                links: Vec::new(),
                            });
                        }
                        Err(e) => last_err = format!("{label} read error: {e}"),
                    }
                }
                Err(e) => last_err = format!("{label} request error: {e}"),
            }
        }
        Err(last_err)
    }

    /// Zero-dependency local direct HTTP fetch + pure Rust HTML extraction fallback.
    async fn fetch_via_local_direct_http(
        &self,
        url: &str,
        timeout_ms: u64,
    ) -> Result<ExtractedPage, String> {
        let timeout = Duration::from_millis(timeout_ms.clamp(4_000, 25_000));
        let resp = self
            .client
            .get(url)
            .timeout(timeout)
            .header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36",
            )
            .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .send()
            .await
            .map_err(|e| format!("direct_http request error: {e}"))?;
        let final_url = resp.url().to_string();
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("direct_http HTTP {}", status.as_u16()));
        }
        let body = resp
            .text()
            .await
            .map_err(|e| format!("direct_http read error: {e}"))?;
        let extracted = extract_readable_from_html(&body);
        if extracted.text.trim().chars().count() < 40 {
            return Err("direct_http extracted empty or too short content".into());
        }
        let links: Vec<Value> = extracted
            .links
            .into_iter()
            .map(|l| json!({ "title": l.title, "url": l.url }))
            .collect();
        Ok(ExtractedPage {
            url: final_url,
            title: extracted.title,
            text: extracted.text,
            source: "direct_http_html".to_string(),
            links,
        })
    }

    async fn run_local_search_fallback_chain(
        &self,
        url: &str,
        wait_selector: Option<&str>,
        timeout_ms: u64,
        has_ego: bool,
        has_system_chrome: bool,
    ) -> Result<(ExtractedPage, &'static str), String> {
        let mut errors = Vec::new();

        if has_ego {
            match run_local_ego_extract(url, wait_selector, timeout_ms).await {
                Ok(page) => return Ok((page, "local_ego_browser")),
                Err(e) => errors.push(format!("ego:{e}")),
            }
        }
        if has_system_chrome {
            match run_local_system_chrome_extract(url, timeout_ms).await {
                Ok(page) => return Ok((page, "local_system_chrome")),
                Err(e) => errors.push(format!("chrome:{e}")),
            }
        }
        match self.fetch_via_local_http_readers(url, timeout_ms).await {
            Ok(page) => return Ok((page, "local_http_reader")),
            Err(e) => errors.push(format!("reader:{e}")),
        }
        match self.fetch_via_local_direct_http(url, timeout_ms).await {
            Ok(page) => return Ok((page, "local_direct_http")),
            Err(e) => errors.push(format!("direct:{e}")),
        }

        Err(errors.join(" | "))
    }

    fn maybe_commit_learned_route_to_stream_memory(
        &self,
        project_id: &str,
        task_id: &str,
        domain: &str,
        device_id: &str,
        device_name: &str,
        route_kind: &str,
        was_new_overseas_vps: bool,
        was_new_remote_site: bool,
    ) {
        if !was_new_overseas_vps && !was_new_remote_site {
            return;
        }
        let title = format!("海外搜索路由记忆：{domain} -> {device_name}");
        let content = format!(
            "网站 `{domain}` 已验证可通过远端 VPS `{device_name}`（deviceId=`{device_id}`，通道=`{route_kind}`）成功访问；该远端节点已标记具备国外网站搜索能力，后续访问 `{domain}` 将优先走该远端路由。持久记忆文件：`{}`。",
            search_route_memory_path(&self.config.data_root).display()
        );
        self.record_checkpoint_to_stream_memory(
            project_id,
            task_id,
            &format!("mem-search-route-{domain}-{device_id}"),
            &title,
            &content,
        );
    }

    pub async fn execute_web_search(
        &self,
        task_id: &str,
        project_id: &str,
        args: &Value,
    ) -> Value {
        if args.get("cleanup").and_then(|v| v.as_bool()) == Some(true) {
            return self.cleanup_web_search_resources().await;
        }

        let mut mem = load_search_route_memory(&self.config.data_root);
        let online_nodes = self.discover_online_remote_search_nodes().await;
        let system_browser = resolve_system_browser_bin();

        if args.get("inspectRoutes").and_then(|v| v.as_bool()) == Some(true) {
            return json!({
                "ok": true,
                "memoryPath": search_route_memory_path(&self.config.data_root).display().to_string(),
                "localEgoBrowserAvailable": ego_browser_available(),
                "localSystemBrowserBin": system_browser,
                "zeroDepDirectHttpFallback": true,
                "onlineRemoteNodes": online_nodes,
                "routeMemory": mem,
            });
        }

        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if query.is_empty() {
            return json!({
                "ok": false,
                "error": "web.search requires non-empty `query` (or `inspectRoutes: true` / `cleanup: true`)",
            });
        }

        let intent = SearchIntent::parse(args.get("intent").and_then(|v| v.as_str()), query);
        let explicit_engines: Option<Vec<SearchEngineId>> = args
            .get("engines")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().and_then(SearchEngineId::parse))
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty());
        let forced_device = args
            .get("device")
            .or_else(|| args.get("deviceId"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(20_000)
            .clamp(5_000, 60_000);
        let max_engines = args
            .get("maxEngines")
            .and_then(|v| v.as_u64())
            .unwrap_or(3)
            .clamp(1, 5) as usize;
        let skip_browser = args
            .get("noBrowser")
            .or_else(|| args.get("no_browser"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let plan = build_search_plan(query, intent, explicit_engines.as_deref());
        let has_ego = !skip_browser && ego_browser_available();
        let has_system_chrome = !skip_browser && system_browser.is_some();
        let mut attempts: Vec<Value> = Vec::new();
        let mut memory_dirty = false;

        for step in plan.into_iter().take(max_engines) {
            let routes = plan_execution_routes(&step.domain, &mem, &online_nodes, forced_device);
            let mut local_failed_first = false;
            let mut remote_tried = 0usize;

            for route in routes {
                match route {
                    ExecutionRoute::Local => {
                        let res = self
                            .run_local_search_fallback_chain(
                                &step.url,
                                Some(&step.result_hint_selectors),
                                timeout_ms,
                                has_ego,
                                has_system_chrome,
                            )
                            .await;

                        match res {
                            Ok((page, route_kind)) => {
                                let qc = evaluate_search_success(
                                    step.engine,
                                    &page.url,
                                    &page.title,
                                    &page.text,
                                    page.links.len(),
                                );
                                if qc.passed {
                                    record_local_success(&mut mem, &step.domain, route_kind, now_ms());
                                    let _ = save_search_route_memory(&self.config.data_root, &mem);
                                    return json!({
                                        "ok": true,
                                        "query": query,
                                        "intent": intent.as_str(),
                                        "engine": step.engine.as_str(),
                                        "engineName": step.name,
                                        "domain": step.domain,
                                        "route": route_kind,
                                        "url": page.url,
                                        "title": page.title,
                                        "source": page.source,
                                        "content": page.text,
                                        "links": page.links,
                                        "quality": qc,
                                        "memoryUpdated": true,
                                        "attempts": attempts,
                                    });
                                }
                                let reason = qc
                                    .blocked_reason
                                    .clone()
                                    .unwrap_or_else(|| "quality_check_failed".into());
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": route_kind,
                                    "ok": false,
                                    "reason": reason,
                                }));
                                if is_network_or_geo_block_error(&reason) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &step.domain, &reason, now_ms());
                                    memory_dirty = true;
                                } else {
                                    break;
                                }
                            }
                            Err(err) => {
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": "local_fallback_chain",
                                    "ok": false,
                                    "reason": err,
                                }));
                                if is_network_or_geo_block_error(&err) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &step.domain, &err, now_ms());
                                    memory_dirty = true;
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                    ExecutionRoute::Remote {
                        device_id,
                        device_name,
                        reason: route_reason,
                        ..
                    } => {
                        if remote_tried >= 2 {
                            continue;
                        }
                        remote_tried += 1;
                        let was_overseas_before = mem
                            .vps_nodes
                            .get(&device_id)
                            .map(|v| v.overseas_capable)
                            .unwrap_or(false);
                        let was_remote_site_before = mem
                            .sites
                            .get(&step.domain)
                            .map(|s| s.requires_remote)
                            .unwrap_or(false);

                        match run_remote_vps_extract(
                            &device_id,
                            &step.url,
                            Some(&step.result_hint_selectors),
                            timeout_ms,
                        )
                        .await
                        {
                            Ok((page, route_kind)) => {
                                let qc = evaluate_search_success(
                                    step.engine,
                                    &page.url,
                                    &page.title,
                                    &page.text,
                                    page.links.len(),
                                );
                                if qc.passed {
                                    record_remote_success(
                                        &mut mem,
                                        &step.domain,
                                        &device_id,
                                        &device_name,
                                        &route_kind,
                                        local_failed_first || step.overseas,
                                        now_ms(),
                                    );
                                    let _ = save_search_route_memory(&self.config.data_root, &mem);
                                    let is_overseas_now = mem
                                        .vps_nodes
                                        .get(&device_id)
                                        .map(|v| v.overseas_capable)
                                        .unwrap_or(false);
                                    let is_remote_site_now = mem
                                        .sites
                                        .get(&step.domain)
                                        .map(|s| s.requires_remote)
                                        .unwrap_or(false);
                                    self.maybe_commit_learned_route_to_stream_memory(
                                        project_id,
                                        task_id,
                                        &step.domain,
                                        &device_id,
                                        &device_name,
                                        &route_kind,
                                        is_overseas_now && !was_overseas_before,
                                        is_remote_site_now && !was_remote_site_before,
                                    );
                                    return json!({
                                        "ok": true,
                                        "query": query,
                                        "intent": intent.as_str(),
                                        "engine": step.engine.as_str(),
                                        "engineName": step.name,
                                        "domain": step.domain,
                                        "route": format!("{route_kind}:{device_id}"),
                                        "remoteDevice": device_id,
                                        "remoteDeviceName": device_name,
                                        "routeReason": route_reason,
                                        "url": page.url,
                                        "title": page.title,
                                        "source": page.source,
                                        "content": page.text,
                                        "links": page.links,
                                        "quality": qc,
                                        "memoryUpdated": true,
                                        "attempts": attempts,
                                    });
                                }
                                let reason = qc
                                    .blocked_reason
                                    .clone()
                                    .unwrap_or_else(|| "quality_check_failed".into());
                                record_remote_failure(&mut mem, &device_id, &device_name, &reason, now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": format!("{route_kind}:{device_id}"),
                                    "ok": false,
                                    "reason": reason,
                                }));
                            }
                            Err(err) => {
                                record_remote_failure(&mut mem, &device_id, &device_name, &err, now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "engine": step.engine.as_str(),
                                    "route": format!("remote:{device_id}"),
                                    "ok": false,
                                    "reason": err,
                                }));
                            }
                        }
                    }
                }
            }
        }

        if memory_dirty {
            let _ = save_search_route_memory(&self.config.data_root, &mem);
        }
        json!({
            "ok": false,
            "query": query,
            "intent": intent.as_str(),
            "error": "all search engines and routes failed or were blocked",
            "attempts": attempts,
            "onlineRemoteNodes": online_nodes,
        })
    }

    pub async fn execute_web_fetch(
        &self,
        task_id: &str,
        project_id: &str,
        args: &Value,
    ) -> Value {
        let raw_url = args
            .get("url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if raw_url.is_empty() {
            return json!({ "ok": false, "error": "web.fetch requires non-empty `url`" });
        }
        let url = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url.to_string()
        } else {
            format!("https://{raw_url}")
        };
        let domain = extract_domain(&url).unwrap_or_else(|| "unknown".into());
        let use_browser = args
            .get("useBrowser")
            .or_else(|| args.get("use_browser"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let skip_browser = args
            .get("noBrowser")
            .or_else(|| args.get("no_browser"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let forced_device = args
            .get("device")
            .or_else(|| args.get("deviceId"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(20_000)
            .clamp(5_000, 60_000);

        let mut mem = load_search_route_memory(&self.config.data_root);
        let online_nodes = self.discover_online_remote_search_nodes().await;
        let routes = plan_execution_routes(&domain, &mem, &online_nodes, forced_device);
        let has_ego = !skip_browser && ego_browser_available();
        let has_system_chrome = !skip_browser && resolve_system_browser_bin().is_some();
        let mut attempts: Vec<Value> = Vec::new();
        let mut local_failed_first = false;
        let mut remote_tried = 0usize;
        let mut memory_dirty = false;

        for route in routes {
            match route {
                ExecutionRoute::Local => {
                    // Tier 1: fast headless HTTP readers unless browser explicitly requested
                    if !use_browser {
                        match self.fetch_via_local_http_readers(&url, timeout_ms).await {
                            Ok(page) => {
                                record_local_success(&mut mem, &domain, "local_http_reader", now_ms());
                                let _ = save_search_route_memory(&self.config.data_root, &mem);
                                return json!({
                                    "ok": true,
                                    "url": page.url,
                                    "domain": domain,
                                    "route": "local_http_reader",
                                    "source": page.source,
                                    "title": page.title,
                                    "content": page.text,
                                    "memoryUpdated": true,
                                    "attempts": attempts,
                                });
                            }
                            Err(err) => {
                                attempts.push(json!({
                                    "route": "local_http_reader",
                                    "ok": false,
                                    "reason": err,
                                }));
                            }
                        }
                    }
                    // Tier 2: local ego-browser -> Tier 3: system headless Chrome -> Tier 4: zero-dep direct HTTP
                    let mut local_candidates: Vec<&'static str> = Vec::new();
                    if has_ego {
                        local_candidates.push("local_ego_browser");
                    }
                    if has_system_chrome {
                        local_candidates.push("local_system_chrome");
                    }
                    local_candidates.push("local_direct_http");

                    for kind in local_candidates {
                        let res = match kind {
                            "local_ego_browser" => run_local_ego_extract(&url, None, timeout_ms).await,
                            "local_system_chrome" => run_local_system_chrome_extract(&url, timeout_ms).await,
                            _ => self.fetch_via_local_direct_http(&url, timeout_ms).await,
                        };
                        match res {
                            Ok(page) => {
                                if let Some(blocked) = detect_block_reason(&page.url, &page.title, &page.text) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &domain, &blocked, now_ms());
                                    memory_dirty = true;
                                    attempts.push(json!({
                                        "route": kind,
                                        "ok": false,
                                        "reason": blocked,
                                    }));
                                } else if page.text.trim().chars().count() >= 40 {
                                    record_local_success(&mut mem, &domain, kind, now_ms());
                                    let _ = save_search_route_memory(&self.config.data_root, &mem);
                                    return json!({
                                        "ok": true,
                                        "url": page.url,
                                        "domain": domain,
                                        "route": kind,
                                        "source": page.source,
                                        "title": page.title,
                                        "content": page.text,
                                        "links": page.links,
                                        "memoryUpdated": true,
                                        "attempts": attempts,
                                    });
                                } else {
                                    attempts.push(json!({
                                        "route": kind,
                                        "ok": false,
                                        "reason": "empty_page_content",
                                    }));
                                }
                            }
                            Err(err) => {
                                if is_network_or_geo_block_error(&err) {
                                    local_failed_first = true;
                                    record_local_network_failure(&mut mem, &domain, &err, now_ms());
                                    memory_dirty = true;
                                }
                                attempts.push(json!({
                                    "route": kind,
                                    "ok": false,
                                    "reason": err,
                                }));
                            }
                        }
                    }
                }
                ExecutionRoute::Remote {
                    device_id,
                    device_name,
                    reason: route_reason,
                    ..
                } => {
                    if remote_tried >= 2 {
                        continue;
                    }
                    remote_tried += 1;
                    let was_overseas_before = mem
                        .vps_nodes
                        .get(&device_id)
                        .map(|v| v.overseas_capable)
                        .unwrap_or(false);
                    let was_remote_site_before = mem
                        .sites
                        .get(&domain)
                        .map(|s| s.requires_remote)
                        .unwrap_or(false);

                    match run_remote_vps_extract(&device_id, &url, None, timeout_ms).await {
                        Ok((page, route_kind)) => {
                            if let Some(blocked) = detect_block_reason(&page.url, &page.title, &page.text) {
                                record_remote_failure(&mut mem, &device_id, &device_name, &blocked, now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "route": format!("{route_kind}:{device_id}"),
                                    "ok": false,
                                    "reason": blocked,
                                }));
                                continue;
                            }
                            if page.text.trim().chars().count() < 40 {
                                record_remote_failure(&mut mem, &device_id, &device_name, "empty_page_content", now_ms());
                                memory_dirty = true;
                                attempts.push(json!({
                                    "route": format!("{route_kind}:{device_id}"),
                                    "ok": false,
                                    "reason": "empty_page_content",
                                }));
                                continue;
                            }
                            let mark_overseas = local_failed_first || is_overseas_domain(&domain);
                            record_remote_success(
                                &mut mem,
                                &domain,
                                &device_id,
                                &device_name,
                                &route_kind,
                                mark_overseas,
                                now_ms(),
                            );
                            let _ = save_search_route_memory(&self.config.data_root, &mem);
                            let is_overseas_now = mem
                                .vps_nodes
                                .get(&device_id)
                                .map(|v| v.overseas_capable)
                                .unwrap_or(false);
                            let is_remote_site_now = mem
                                .sites
                                .get(&domain)
                                .map(|s| s.requires_remote)
                                .unwrap_or(false);
                            self.maybe_commit_learned_route_to_stream_memory(
                                project_id,
                                task_id,
                                &domain,
                                &device_id,
                                &device_name,
                                &route_kind,
                                is_overseas_now && !was_overseas_before,
                                is_remote_site_now && !was_remote_site_before,
                            );
                            return json!({
                                "ok": true,
                                "url": page.url,
                                "domain": domain,
                                "route": format!("{route_kind}:{device_id}"),
                                "remoteDevice": device_id,
                                "remoteDeviceName": device_name,
                                "routeReason": route_reason,
                                "source": page.source,
                                "title": page.title,
                                "content": page.text,
                                "links": page.links,
                                "memoryUpdated": true,
                                "attempts": attempts,
                            });
                        }
                        Err(err) => {
                            record_remote_failure(&mut mem, &device_id, &device_name, &err, now_ms());
                            memory_dirty = true;
                            attempts.push(json!({
                                "route": format!("remote:{device_id}"),
                                "ok": false,
                                "reason": err,
                            }));
                        }
                    }
                }
            }
        }

        if memory_dirty {
            let _ = save_search_route_memory(&self.config.data_root, &mem);
        }
        json!({
            "ok": false,
            "url": url,
            "domain": domain,
            "error": "all local and remote routes failed to fetch page",
            "attempts": attempts,
            "onlineRemoteNodes": online_nodes,
        })
    }
}
