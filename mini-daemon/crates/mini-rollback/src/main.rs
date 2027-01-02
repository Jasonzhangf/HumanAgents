//! Standalone out-of-band rollback CLI (`mini-rollback`).

use appsdk_table_engine::find_rule;
use mini_rollback::{
    check_slot, flip_to_lkg, json_str, kernel_slot_dir, list_module_slots, module_slot_dir,
    now_ms, read_slot_status, resolve_lkg_binary, DEFAULT_HEARTBEAT_STALE_MS,
};
use std::path::PathBuf;
use std::process::{self, Command};

#[derive(Clone, Copy)]
enum RollbackCmd {
    Force,
    Status,
    Check,
}

// @table:protocols object=RollbackCmd module=mini_rollback dir=in
const ROLLBACK_CMD_TABLE: &[(&str, RollbackCmd)] = &[
    ("force", RollbackCmd::Force),
    ("status", RollbackCmd::Status),
    ("check", RollbackCmd::Check),
];

fn parse_flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].as_str())
}
fn parse_u64_flag(args: &[String], name: &str, default: u64) -> Result<u64, String> {
    parse_flag(args, name).map(|v| v.parse::<u64>().map_err(|e| format!("invalid {name}: {e}"))).transpose().map(|o| o.unwrap_or(default))
}

fn run(args: &[String]) -> Result<String, String> {
    let usage = "usage: mini-rollback <force|status|check> ... --data-root <DIR>";
    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    let root = parse_flag(args, "--data-root").map(PathBuf::from).ok_or(usage)?;
    let Some((_, action)) = find_rule(ROLLBACK_CMD_TABLE, |(name, _)| *name == cmd)
        .map_err(|e| format!("command table error: {e}"))?
    else {
        return Err(usage.to_string());
    };
    match action {
        RollbackCmd::Force => {
            let target = args.get(2).map(String::as_str).ok_or("missing target: kernel or module:<id>")?;
            let (is_kernel, slot) = if target == "kernel" {
                (true, kernel_slot_dir(&root))
            } else if let Some(id) = target.strip_prefix("module:") {
                (false, module_slot_dir(&root, id))
            } else {
                return Err(format!("invalid target '{target}'; expected 'kernel' or 'module:<id>'"));
            };
            let lkg = flip_to_lkg(&slot)?;
            if is_kernel && args.iter().any(|a| a == "--exec-lkg") {
                let bin = resolve_lkg_binary(&root, &lkg).ok_or_else(|| format!("missing LKG binary '{lkg}'"))?;
                #[cfg(unix)]
                { use std::os::unix::process::CommandExt; return Err(format!("exec {}: {}", bin.display(), Command::new(&bin).exec())); }
                #[cfg(not(unix))]
                { Command::new(&bin).spawn().map_err(|e| format!("spawn {}: {e}", bin.display()))?; }
            }
            Ok(format!("{{\"ok\":true,\"target\":{},\"rolledBackTo\":{}}}", json_str(target), json_str(&lkg)))
        }
        RollbackCmd::Status => {
            let kernel = read_slot_status("kernel", &kernel_slot_dir(&root))?;
            let mods: Result<Vec<String>, String> = list_module_slots(&root)?
                .into_iter().map(|(id, p)| read_slot_status(&id, &p).map(|s| s.to_json())).collect();
            Ok(format!("{{\"kernel\":{},\"modules\":[{}]}}", kernel.to_json(), mods?.join(",")))
        }
        RollbackCmd::Check => {
            let max_fail = parse_u64_flag(args, "--max-failures", 3)? as u32;
            let stale_ms = parse_u64_flag(args, "--heartbeat-stale-ms", DEFAULT_HEARTBEAT_STALE_MS)?;
            let ts = now_ms();
            let mut rolled = Vec::new();
            if let Some(lkg) = check_slot(&kernel_slot_dir(&root), max_fail, ts, stale_ms)? {
                rolled.push(format!("{{\"target\":\"kernel\",\"rolledBackTo\":{}}}", json_str(&lkg)));
            }
            for (id, p) in list_module_slots(&root)? {
                if let Some(lkg) = check_slot(&p, max_fail, ts, stale_ms)? {
                    rolled.push(format!("{{\"target\":{},\"rolledBackTo\":{}}}", json_str(&format!("module:{id}")), json_str(&lkg)));
                }
            }
            Ok(format!("{{\"ok\":true,\"checkedAtMs\":{ts},\"rolledBack\":[{}]}}", rolled.join(",")))
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match run(&args) {
        Ok(out) => println!("{out}"),
        Err(err) => { eprintln!("{err}"); process::exit(1); }
    }
}
