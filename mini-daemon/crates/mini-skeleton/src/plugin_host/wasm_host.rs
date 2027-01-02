//! Fuel-metered zero-import `wasmi` 2.0 sandbox for WasmOperator plugins.
//!
//! Supports BOTH:
//! - Standard `appsdk-chip-wasm/v1` ABI: `memory`, `chip_abi_version() -> i32`,
//!   `chip_alloc(len: i32) -> i32`, `chip_dealloc(ptr: i32, len: i32)`,
//!   `chip_eval(table_ptr: i32, table_len: i32, input_ptr: i32, input_len: i32, out_ptr: i32, out_len: i32) -> i64`
//! - Legacy HumanAgent ABI: `memory`, `ha_alloc(len: i32) -> i32`,
//!   `ha_eval(ptr: i32, len: i32) -> i64` (`(out_ptr << 32) | out_len`)
//!
//! Enforces strict zero-import isolation (rejects WASI or any host import).
//! Consecutive evaluation faults increment `plugins/<id>/crash_count` and trigger
//! unconditional atomic pointer-flip rollback back to `lkg.ptr`.

use crate::util::{atomic_write_ptr, log_warn, now_ms, read_ptr};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use wasmi::{Config, Engine, Linker, Module, Store};

pub const DEFAULT_WASM_FUEL_LIMIT: u64 = 2_000_000;
pub const DEFAULT_WASM_MAX_IO_BYTES: usize = 262_144;
pub const DEFAULT_WASM_MAX_OUT_BYTES: usize = 65_536;

/// Detected ABI variant exported by a verified zero-import WASM module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WasmAbiKind {
    AppsdkChipV1,
    LegacyHaV0,
}

/// Result returned from executing a WASM operator evaluation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmEvalResult {
    pub ok: bool,
    pub plugin_id: String,
    pub version: String,
    pub abi: WasmAbiKind,
    pub fuel_consumed: u64,
    pub output_text: String,
    pub output_json: Option<Value>,
    pub rolled_back_to: Option<String>,
    pub error: Option<String>,
}

/// Pointer-slot status for a WASM plugin slot managed under `<data_root>/plugins/<id>/`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmSlotStatus {
    pub plugin_id: String,
    pub active_version: Option<String>,
    pub lkg_version: Option<String>,
    pub pending_version: Option<String>,
    pub crash_count: u32,
}

/// Fuel-metered zero-import WASM host wired to filesystem pointer slots.
pub struct WasmHost {
    engine: Engine,
    plugins_root: PathBuf,
    fuel_limit: u64,
    max_io_bytes: usize,
}

impl WasmHost {
    pub fn new(plugins_root: PathBuf, fuel_limit: u64, max_io_bytes: usize) -> Self {
        let mut cfg = Config::default();
        cfg.consume_fuel(true);
        Self {
            engine: Engine::new(&cfg),
            plugins_root,
            fuel_limit: fuel_limit.max(10_000),
            max_io_bytes: max_io_bytes.max(1024),
        }
    }

    pub fn slot_dir(&self, plugin_id: &str) -> PathBuf {
        self.plugins_root.join(plugin_id)
    }

    pub fn slot_status(&self, plugin_id: &str) -> WasmSlotStatus {
        let dir = self.slot_dir(plugin_id);
        let crash_count = read_ptr(&dir.join("crash_count"))
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        WasmSlotStatus {
            plugin_id: plugin_id.to_string(),
            active_version: read_ptr(&dir.join("active.ptr")).ok().flatten(),
            lkg_version: read_ptr(&dir.join("lkg.ptr")).ok().flatten(),
            pending_version: read_ptr(&dir.join("pending.ptr")).ok().flatten(),
            crash_count,
        }
    }

    /// Register a `.wasm` binary into an immutable version directory under `plugins/<id>/versions/<ver>/`.
    pub fn install_version(
        &self,
        plugin_id: &str,
        version: &str,
        wasm_bytes: &[u8],
        activate: bool,
        mark_lkg: bool,
    ) -> Result<WasmAbiKind, String> {
        let abi = self.verify_module(wasm_bytes)?;
        let slot = self.slot_dir(plugin_id);
        let ver_dir = slot.join("versions").join(version);
        if ver_dir.exists() {
            return Err(format!(
                "immutable wasm version already exists: {}",
                ver_dir.display()
            ));
        }
        fs::create_dir_all(&ver_dir)
            .map_err(|e| format!("create wasm ver dir {} failed: {e}", ver_dir.display()))?;
        let wasm_path = ver_dir.join("module.wasm");
        crate::util::atomic_write_bytes(&wasm_path, wasm_bytes)?;
        let meta = json!({
            "pluginId": plugin_id,
            "version": version,
            "abi": abi,
            "bytes": wasm_bytes.len(),
            "installedAtMs": now_ms(),
        });
        crate::util::atomic_write_bytes(
            &ver_dir.join("wasm.meta.json"),
            &serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?,
        )?;
        if mark_lkg {
            atomic_write_ptr(&slot.join("lkg.ptr"), version)?;
        }
        if activate {
            let prev = read_ptr(&slot.join("active.ptr"))?;
            if let Some(p) = prev {
                if !mark_lkg && read_ptr(&slot.join("lkg.ptr"))?.is_none() {
                    atomic_write_ptr(&slot.join("lkg.ptr"), &p)?;
                }
            }
            atomic_write_ptr(&slot.join("active.ptr"), version)?;
            atomic_write_ptr(&slot.join("crash_count"), "0")?;
        }
        Ok(abi)
    }

    /// Verify zero host imports and detect supported ABI (`appsdk-chip-wasm/v1` or legacy `ha_*`).
    pub fn verify_module(&self, wasm_bytes: &[u8]) -> Result<WasmAbiKind, String> {
        let module = Module::new(&self.engine, wasm_bytes)
            .map_err(|e| format!("invalid wasm module: {e}"))?;
        if let Some(imp) = module.imports().next() {
            return Err(format!(
                "wasm zero-import violation: forbidden import `{}::{}`",
                imp.module(),
                imp.name()
            ));
        }
        let mut export_flags: u8 = 0;
        for exp in module.exports() {
            if let Some(rule) = appsdk_table_engine::find_rule(
                crate::g15_tables::WASM_EXPORT_FLAG_TABLE,
                |r| r.export_name == exp.name(),
            )
            .ok()
            .flatten()
            {
                export_flags |= rule.bit;
            }
        }
        if export_flags & crate::g15_tables::WASM_EXP_MEMORY == 0 {
            return Err("wasm module missing required `memory` export".to_string());
        }
        let chip_v1_mask = crate::g15_tables::WASM_EXP_CHIP_ABI
            | crate::g15_tables::WASM_EXP_CHIP_EVAL
            | crate::g15_tables::WASM_EXP_CHIP_ALLOC;
        let legacy_mask = crate::g15_tables::WASM_EXP_HA_ALLOC | crate::g15_tables::WASM_EXP_HA_EVAL;
        if export_flags & chip_v1_mask == chip_v1_mask {
            Ok(WasmAbiKind::AppsdkChipV1)
        } else if export_flags & legacy_mask == legacy_mask {
            Ok(WasmAbiKind::LegacyHaV0)
        } else {
            Err("wasm module exports neither appsdk-chip-wasm/v1 nor legacy ha_alloc/ha_eval ABI".to_string())
        }
    }

    /// Evaluate the active version (or explicit `version_override`) of a WASM plugin.
    /// On fault during active execution, updates `crash_count` and triggers unconditional
    /// rollback to `lkg.ptr` once `crash_count >= max_failures`.
    pub fn eval_slot(
        &self,
        plugin_id: &str,
        version_override: Option<&str>,
        table_bytes: &[u8],
        input_bytes: &[u8],
        max_failures: u32,
    ) -> Result<WasmEvalResult, String> {
        let slot = self.slot_dir(plugin_id);
        let version = match version_override {
            Some(v) => v.to_string(),
            None => read_ptr(&slot.join("active.ptr"))?
                .ok_or_else(|| format!("no active wasm version for plugin `{plugin_id}`"))?,
        };
        let wasm_path = slot.join("versions").join(&version).join("module.wasm");
        let wasm_bytes = fs::read(&wasm_path)
            .map_err(|e| format!("read wasm binary {} failed: {e}", wasm_path.display()))?;

        match self.eval_bytes(plugin_id, &version, &wasm_bytes, table_bytes, input_bytes) {
            Ok(res) => {
                if version_override.is_none() {
                    if let Err(err) = atomic_write_ptr(&slot.join("crash_count"), "0") {
                        log_warn("wasm reset crash_count", err);
                    }
                }
                Ok(res)
            }
            Err((abi, err_msg, fuel_consumed)) => {
                let rolled_back_to = if version_override.is_none() {
                    mini_rollback::record_failure_and_maybe_rollback(
                        &slot,
                        max_failures.max(1),
                        now_ms(),
                    )?
                } else {
                    None
                };
                Ok(WasmEvalResult {
                    ok: false,
                    plugin_id: plugin_id.to_string(),
                    version,
                    abi,
                    fuel_consumed,
                    output_text: String::new(),
                    output_json: None,
                    rolled_back_to,
                    error: Some(err_msg),
                })
            }
        }
    }

    /// Execute raw WASM module bytes under strict zero-import + fuel metering.
    pub fn eval_bytes(
        &self,
        plugin_id: &str,
        version: &str,
        wasm_bytes: &[u8],
        table_bytes: &[u8],
        input_bytes: &[u8],
    ) -> Result<WasmEvalResult, (WasmAbiKind, String, u64)> {
        if table_bytes.len() > self.max_io_bytes || input_bytes.len() > self.max_io_bytes {
            return Err((
                WasmAbiKind::AppsdkChipV1,
                format!("wasm IO payload exceeds max {} bytes", self.max_io_bytes),
                0,
            ));
        }
        let abi = self
            .verify_module(wasm_bytes)
            .map_err(|e| (WasmAbiKind::AppsdkChipV1, e, 0))?;
        let module = Module::new(&self.engine, wasm_bytes)
            .map_err(|e| (abi, format!("compile wasm failed: {e}"), 0))?;
        let mut store = Store::new(&self.engine, ());
        store
            .set_fuel(self.fuel_limit)
            .map_err(|e| (abi, format!("set fuel failed: {e}"), 0))?;
        let linker: Linker<()> = Linker::new(&self.engine);
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| (abi, format!("instantiate wasm failed: {e}"), 0))?;

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| (abi, "missing exported linear memory".to_string(), 0))?;

        let out_bytes_res = match abi {
            WasmAbiKind::AppsdkChipV1 => {
                self.run_chip_v1(&mut store, &instance, &memory, table_bytes, input_bytes)
            }
            WasmAbiKind::LegacyHaV0 => {
                self.run_legacy_ha(&mut store, &instance, &memory, input_bytes)
            }
        };

        let fuel_left = store.get_fuel().unwrap_or(0);
        let fuel_consumed = self.fuel_limit.saturating_sub(fuel_left);

        match out_bytes_res {
            Ok(out_bytes) => {
                let output_text = String::from_utf8_lossy(&out_bytes).to_string();
                let output_json = serde_json::from_str::<Value>(&output_text).ok();
                Ok(WasmEvalResult {
                    ok: true,
                    plugin_id: plugin_id.to_string(),
                    version: version.to_string(),
                    abi,
                    fuel_consumed,
                    output_text,
                    output_json,
                    rolled_back_to: None,
                    error: None,
                })
            }
            Err(err) => Err((abi, err, fuel_consumed)),
        }
    }

    fn run_chip_v1(
        &self,
        store: &mut Store<()>,
        instance: &wasmi::Instance,
        memory: &wasmi::Memory,
        table_bytes: &[u8],
        input_bytes: &[u8],
    ) -> Result<Vec<u8>, String> {
        let abi_fn = instance
            .get_typed_func::<(), i32>(&*store, "chip_abi_version")
            .map_err(|e| format!("missing chip_abi_version: {e}"))?;
        let abi_ver = abi_fn
            .call(&mut *store, ())
            .map_err(|e| format!("chip_abi_version trapped: {e}"))?;
        if abi_ver != 1 {
            return Err(format!("unsupported chip_abi_version={abi_ver} (expected 1)"));
        }

        let alloc_fn = instance
            .get_typed_func::<i32, i32>(&*store, "chip_alloc")
            .map_err(|e| format!("missing chip_alloc: {e}"))?;
        let dealloc_opt = instance
            .get_typed_func::<(i32, i32), ()>(&*store, "chip_dealloc")
            .ok();
        let eval_fn = instance
            .get_typed_func::<(i32, i32, i32, i32, i32, i32), i64>(&*store, "chip_eval")
            .map_err(|e| format!("missing chip_eval: {e}"))?;

        let table_len = table_bytes.len() as i32;
        let input_len = input_bytes.len() as i32;
        let out_cap = DEFAULT_WASM_MAX_OUT_BYTES.min(self.max_io_bytes) as i32;

        let table_ptr = alloc_fn
            .call(&mut *store, table_len.max(1))
            .map_err(|e| format!("chip_alloc table failed: {e}"))?;
        let input_ptr = alloc_fn
            .call(&mut *store, input_len.max(1))
            .map_err(|e| format!("chip_alloc input failed: {e}"))?;
        let out_ptr = alloc_fn
            .call(&mut *store, out_cap)
            .map_err(|e| format!("chip_alloc out failed: {e}"))?;

        if !table_bytes.is_empty() {
            memory
                .write(&mut *store, table_ptr as usize, table_bytes)
                .map_err(|e| format!("write table bytes failed: {e}"))?;
        }
        if !input_bytes.is_empty() {
            memory
                .write(&mut *store, input_ptr as usize, input_bytes)
                .map_err(|e| format!("write input bytes failed: {e}"))?;
        }

        let rc = eval_fn
            .call(
                &mut *store,
                (table_ptr, table_len, input_ptr, input_len, out_ptr, out_cap),
            )
            .map_err(|e| format!("chip_eval trapped: {e}"))?;

        let out_result = if rc < 0 {
            Err(format!("chip_eval returned error code {rc}"))
        } else {
            let written = rc as usize;
            if written > out_cap as usize {
                Err(format!(
                    "chip_eval reported output len {written} > capacity {out_cap}"
                ))
            } else {
                let mut buf = vec![0u8; written];
                memory
                    .read(&*store, out_ptr as usize, &mut buf)
                    .map_err(|e| format!("read chip_eval output failed: {e}"))?;
                Ok(buf)
            }
        };

        if let Some(dealloc) = dealloc_opt {
            for (ptr, len) in [
                (table_ptr, table_len.max(1)),
                (input_ptr, input_len.max(1)),
                (out_ptr, out_cap),
            ] {
                if let Err(err) = dealloc.call(&mut *store, (ptr, len)) {
                    log_warn("wasm chip_dealloc", err);
                }
            }
        }
        out_result
    }

    fn run_legacy_ha(
        &self,
        store: &mut Store<()>,
        instance: &wasmi::Instance,
        memory: &wasmi::Memory,
        input_bytes: &[u8],
    ) -> Result<Vec<u8>, String> {
        let alloc_fn = instance
            .get_typed_func::<i32, i32>(&*store, "ha_alloc")
            .map_err(|e| format!("missing ha_alloc: {e}"))?;
        let eval_fn = instance
            .get_typed_func::<(i32, i32), i64>(&*store, "ha_eval")
            .map_err(|e| format!("missing ha_eval: {e}"))?;

        let input_len = input_bytes.len() as i32;
        let ptr = alloc_fn
            .call(&mut *store, input_len.max(1))
            .map_err(|e| format!("ha_alloc failed: {e}"))?;
        if !input_bytes.is_empty() {
            memory
                .write(&mut *store, ptr as usize, input_bytes)
                .map_err(|e| format!("write ha_eval input failed: {e}"))?;
        }
        let packed = eval_fn
            .call(&mut *store, (ptr, input_len))
            .map_err(|e| format!("ha_eval trapped: {e}"))?;
        if packed < 0 {
            return Err(format!("ha_eval returned error code {packed}"));
        }
        let out_ptr = ((packed as u64) >> 32) as usize;
        let out_len = ((packed as u64) & 0xFFFF_FFFF) as usize;
        if out_len > self.max_io_bytes {
            return Err(format!("ha_eval output len {out_len} exceeds max {}", self.max_io_bytes));
        }
        let mut buf = vec![0u8; out_len];
        memory
            .read(&*store, out_ptr, &mut buf)
            .map_err(|e| format!("read ha_eval output failed: {e}"))?;
        Ok(buf)
    }
}

/// Convenience helper checking whether a directory holds a `.wasm` file.
pub fn find_wasm_file(dir: &Path) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("wasm") {
            return Some(p);
        }
    }
    None
}
