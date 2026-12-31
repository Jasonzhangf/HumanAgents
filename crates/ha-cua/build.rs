use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// G15 one-way ratchet for legacy handwritten string-literal branches in `ha-cua`.
const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[
    "engine.rs::CuaEngine::execute_op",
    "engine.rs::parse_button",
    "engine.rs::parse_state_down",
    "main.rs::run",
    "mcp.rs::handle_tool_call",
    "mcp.rs::run_stdio_server",
    "platform/macos.rs::MacosBackend::capture_window_png",
    "types.rs::ConsentMode::from_env_str",
];

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=src/platform/macos_objc_shim.m");

    let manifest_dir = match env::var("CARGO_MANIFEST_DIR") {
        Ok(val) => PathBuf::from(val),
        Err(err) => {
            eprintln!("ha-cua build gate error: CARGO_MANIFEST_DIR missing: {err}");
            std::process::exit(1);
        }
    };
    if let Err(violations) = check_crate_dir(&manifest_dir) {
        eprintln!("COMPILE_GATE_VIOLATION ha-cua: {} violation(s) detected:", violations.len());
        for v in violations {
            eprintln!("  - {v}");
        }
        std::process::exit(1);
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        build_macos_shim(&manifest_dir);
    }
}

pub fn check_crate_dir(crate_dir: &Path) -> Result<(), Vec<String>> {
    let src_dir = crate_dir.join("src");
    if !src_dir.exists() {
        return Ok(());
    }
    let mut rs_files = Vec::new();
    ha_compile_gate::collect_rs_files(&src_dir, &mut rs_files);
    rs_files.sort();

    let mut violations = Vec::new();
    for path in &rs_files {
        let rel = path
            .strip_prefix(&src_dir)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let raw = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) => {
                violations.push(format!("{}: read failed: {err}", path.display()));
                continue;
            }
        };
        let stripped = ha_compile_gate::strip_comments_and_cfg_test(&raw);
        let lines: Vec<&str> = stripped.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            if ha_compile_gate::contains_let_discard(line) {
                violations.push(format!(
                    "{}:{}: forbidden discard binding in ha-cua",
                    path.display(),
                    idx + 1
                ));
            }
            if ha_compile_gate::contains_manual_table_scan(&lines, idx) {
                violations.push(format!(
                    "COMPILE_GATE_VIOLATION [G1]: src/{rel}:{}: forbidden manual `_TABLE` scan; use appsdk_table_engine",
                    idx + 1
                ));
            }
        }
        if !rel.ends_with("/tests.rs")
            && rel != "tests.rs"
            && !rel.ends_with("_test.rs")
            && !rel.contains("/tests/")
        {
            violations.extend(ha_compile_gate::check_forbidden_proof_struct_literals(&rel, &raw));
            violations.extend(ha_compile_gate::check_forbidden_mint_seal_usage(&rel, &raw));
            violations.extend(ha_compile_gate::check_handwritten_string_match(
                &rel,
                &raw,
                ALLOWED_G15_LEGACY_STRING_MATCH_FNS,
            ));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn build_macos_shim(manifest_dir: &Path) {
    let out_dir = match env::var("OUT_DIR") {
        Ok(val) => PathBuf::from(val),
        Err(err) => {
            eprintln!("ha-cua build error: OUT_DIR missing: {err}");
            std::process::exit(1);
        }
    };
    let shim_src = manifest_dir.join("src/platform/macos_objc_shim.m");
    let obj_path = out_dir.join("macos_objc_shim.o");
    let lib_path = out_dir.join("libha_cua_objc.a");

    let clang_status = Command::new("/usr/bin/clang")
        .args([
            "-ObjC",
            "-fobjc-arc",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-mmacosx-version-min=14.0",
            "-c",
        ])
        .arg(&shim_src)
        .arg("-o")
        .arg(&obj_path)
        .status();

    match clang_status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("ha-cua clang failed with status {status}");
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!("ha-cua failed to invoke /usr/bin/clang: {err}");
            std::process::exit(1);
        }
    }

    let ar_status = Command::new("/usr/bin/ar")
        .arg("rcs")
        .arg(&lib_path)
        .arg(&obj_path)
        .status();

    match ar_status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("ha-cua ar failed with status {status}");
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!("ha-cua failed to invoke /usr/bin/ar: {err}");
            std::process::exit(1);
        }
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=ha_cua_objc");
    if let Ok(rt_out) = Command::new("/usr/bin/clang")
        .arg("--print-file-name=libclang_rt.osx.a")
        .output()
    {
        let rt_str = String::from_utf8_lossy(&rt_out.stdout).trim().to_string();
        if rt_out.status.success() && !rt_str.is_empty() {
            let rt_path = Path::new(&rt_str);
            if let Some(parent) = rt_path.parent() {
                if parent.exists() {
                    println!("cargo:rustc-link-search=native={}", parent.display());
                    println!("cargo:rustc-link-lib=static=clang_rt.osx");
                }
            }
        }
    }
    for fw in [
        "Foundation",
        "AppKit",
        "ApplicationServices",
        "CoreGraphics",
        "CoreFoundation",
        "ImageIO",
        "ScreenCaptureKit",
        "UniformTypeIdentifiers",
    ] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
}
