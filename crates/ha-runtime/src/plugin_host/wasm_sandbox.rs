//! Track B deterministic `WasmOperator` sandbox powered by `wasmi`.
//!
//! Zero WASI, zero filesystem, zero network, and zero host imports are exposed to operator
//! modules. Execution is fuel-metered and output-bounded so buggy or hostile plugins fail closed.
//!
//! Canonical ABI:
//! - exported linear memory named `memory`
//! - exported allocator `ha_alloc(len: i32) -> i32`
//! - exported entrypoint `ha_eval(ptr: i32, len: i32) -> i64` returning `(out_ptr << 32) | out_len`
//!   where the slice points to UTF-8 JSON bytes inside `memory`.

use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use wasmi::{Config, Engine, Linker, Module, Store};

/// Default deterministic instruction fuel budget per `WasmOperator` invocation.
pub const DEFAULT_WASM_OPERATOR_FUEL: u64 = 2_000_000;

/// Maximum UTF-8 JSON input or output payload size accepted across the sandbox boundary.
pub const MAX_WASM_IO_BYTES: usize = 256 * 1024;

/// Maximum number of compiled `(plugin_id, version)` WASM modules cached in memory.
pub const MAX_WASM_MODULE_CACHE_ENTRIES: usize = 64;

struct WasmModuleCache {
    engine: Engine,
    modules: HashMap<(String, String), Module>,
    order: VecDeque<(String, String)>,
}

fn shared_wasm_cache() -> &'static Mutex<WasmModuleCache> {
    static CACHE: OnceLock<Mutex<WasmModuleCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut cfg = Config::default();
        cfg.consume_fuel(true);
        Mutex::new(WasmModuleCache {
            engine: Engine::new(&cfg),
            modules: HashMap::new(),
            order: VecDeque::new(),
        })
    })
}

/// Returns whether a compiled WASM module for `(plugin_id, version)` is currently cached.
pub fn is_wasm_module_cached(plugin_id: &str, version: &str) -> bool {
    shared_wasm_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .modules
        .contains_key(&(plugin_id.to_string(), version.to_string()))
}

fn get_or_compile_module(
    wasm_path: &Path,
    plugin_id: &str,
    version: &str,
) -> Result<(Engine, Module), String> {
    let key = (plugin_id.to_string(), version.to_string());
    {
        let cache = shared_wasm_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(module) = cache.modules.get(&key) {
            return Ok((cache.engine.clone(), module.clone()));
        }
    }
    let bytes = std::fs::read(wasm_path)
        .map_err(|e| format!("failed to read wasm operator {}: {e}", wasm_path.display()))?;
    let engine = {
        let cache = shared_wasm_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.engine.clone()
    };
    let module = load_and_validate_module(&engine, &bytes)?;
    let mut cache = shared_wasm_cache().lock().unwrap_or_else(|e| e.into_inner());
    if !cache.modules.contains_key(&key) {
        if cache.modules.len() >= MAX_WASM_MODULE_CACHE_ENTRIES {
            if let Some(evicted) = cache.order.pop_front() {
                cache.modules.remove(&evicted);
            }
        }
        cache.order.push_back(key.clone());
        cache.modules.insert(key, module.clone());
    }
    Ok((engine, module))
}

fn sandbox_engine() -> Engine {
    let mut cfg = Config::default();
    cfg.consume_fuel(true);
    Engine::new(&cfg)
}

fn load_and_validate_module(engine: &Engine, wasm_bytes: &[u8]) -> Result<Module, String> {
    let module = Module::new(engine, wasm_bytes)
        .map_err(|e| format!("invalid wasm operator module: {e}"))?;

    if let Some(imp) = module.imports().next() {
        return Err(format!(
            "wasm operator module must be pure with zero host imports (found {}::{})",
            imp.module(),
            imp.name()
        ));
    }

    let mut has_memory = false;
    let mut has_alloc = false;
    let mut has_eval = false;
    for exp in module.exports() {
        match ha_operators::runtime_wire_op::parse_wasm_operator_export_wire(exp.name()) {
            Some(ha_operators::runtime_wire_op::WasmOperatorExportKind::Memory) => {
                has_memory = exp.ty().memory().is_some()
            }
            Some(ha_operators::runtime_wire_op::WasmOperatorExportKind::HaAlloc) => {
                has_alloc = exp.ty().func().is_some()
            }
            Some(ha_operators::runtime_wire_op::WasmOperatorExportKind::HaEval) => {
                has_eval = exp.ty().func().is_some()
            }
            None => {}
        }
    }
    if !has_memory || !has_alloc || !has_eval {
        return Err(format!(
            "wasm operator module missing required ABI exports (memory={has_memory}, ha_alloc={has_alloc}, ha_eval={has_eval})"
        ));
    }
    Ok(module)
}

/// Validates a `WasmOperator` binary on disk without executing it (used by rehearsal gates).
pub fn validate_wasm_operator_module(wasm_path: &Path) -> Result<(), String> {
    if !wasm_path.is_file() {
        return Err(format!(
            "wasm operator entrypoint does not exist: {}",
            wasm_path.display()
        ));
    }
    let bytes = std::fs::read(wasm_path)
        .map_err(|e| format!("failed to read wasm operator {}: {e}", wasm_path.display()))?;
    let engine = sandbox_engine();
    let _module = load_and_validate_module(&engine, &bytes)?;
    Ok(())
}

/// Executes a pure `WasmOperator` binary using the bounded `(plugin_id, version)` module cache
/// and explicit fuel / I/O byte limits.
pub fn execute_wasm_operator_with_limits(
    wasm_path: &Path,
    plugin_id: &str,
    version: &str,
    input_json: &Value,
    fuel_limit: u64,
    max_io_bytes: usize,
) -> Result<Value, String> {
    let (engine, module) = get_or_compile_module(wasm_path, plugin_id, version)?;
    execute_compiled_module(&engine, &module, input_json, fuel_limit, max_io_bytes)
}

/// Executes a pure `WasmOperator` binary deterministically with zero host I/O and bounded fuel.
pub fn execute_wasm_operator(
    wasm_path: &Path,
    input_json: &Value,
    fuel_limit: u64,
) -> Result<Value, String> {
    let bytes = std::fs::read(wasm_path)
        .map_err(|e| format!("failed to read wasm operator {}: {e}", wasm_path.display()))?;
    execute_wasm_operator_bytes(&bytes, input_json, fuel_limit)
}

/// Executes raw WASM bytes deterministically with zero host I/O and bounded fuel.
pub fn execute_wasm_operator_bytes(
    wasm_bytes: &[u8],
    input_json: &Value,
    fuel_limit: u64,
) -> Result<Value, String> {
    execute_wasm_operator_bytes_with_limit(wasm_bytes, input_json, fuel_limit, MAX_WASM_IO_BYTES)
}

/// Executes raw WASM bytes with explicit fuel and I/O byte limit.
pub fn execute_wasm_operator_bytes_with_limit(
    wasm_bytes: &[u8],
    input_json: &Value,
    fuel_limit: u64,
    max_io_bytes: usize,
) -> Result<Value, String> {
    let engine = sandbox_engine();
    let module = load_and_validate_module(&engine, wasm_bytes)?;
    execute_compiled_module(&engine, &module, input_json, fuel_limit, max_io_bytes)
}

fn execute_compiled_module(
    engine: &Engine,
    module: &Module,
    input_json: &Value,
    fuel_limit: u64,
    max_io_bytes: usize,
) -> Result<Value, String> {
    let limit = max_io_bytes.max(1);
    let input_bytes = serde_json::to_vec(input_json)
        .map_err(|e| format!("failed to serialize wasm operator input: {e}"))?;
    if input_bytes.len() > limit {
        return Err(format!(
            "wasm operator input exceeds {limit} bytes ({})",
            input_bytes.len()
        ));
    }

    let mut store = Store::new(engine, ());
    store
        .set_fuel(fuel_limit.max(1))
        .map_err(|e| format!("failed to configure wasm operator fuel: {e}"))?;

    let linker = <Linker<()>>::new(engine);
    let instance = linker
        .instantiate_and_start(&mut store, module)
        .map_err(|e| format!("failed to instantiate wasm operator: {e}"))?;

    let memory = instance
        .get_memory(&store, "memory")
        .ok_or_else(|| "wasm operator missing exported `memory`".to_string())?;
    let ha_alloc = instance
        .get_typed_func::<i32, i32>(&store, "ha_alloc")
        .map_err(|e| format!("wasm operator invalid `ha_alloc` signature: {e}"))?;
    let ha_eval = instance
        .get_typed_func::<(i32, i32), i64>(&store, "ha_eval")
        .map_err(|e| format!("wasm operator invalid `ha_eval` signature: {e}"))?;

    let in_len = i32::try_from(input_bytes.len())
        .map_err(|_| "wasm operator input length overflow".to_string())?;
    let in_ptr = ha_alloc
        .call(&mut store, in_len)
        .map_err(|e| format!("wasm operator `ha_alloc` trapped: {e}"))?;
    if in_ptr < 0 {
        return Err(format!("wasm operator `ha_alloc` returned negative pointer {in_ptr}"));
    }
    let in_ptr_usize = usize::try_from(in_ptr)
        .map_err(|_| "wasm operator input pointer overflow".to_string())?;
    memory
        .write(&mut store, in_ptr_usize, &input_bytes)
        .map_err(|e| format!("wasm operator memory write out of bounds: {e}"))?;

    let packed = ha_eval
        .call(&mut store, (in_ptr, in_len))
        .map_err(|e| format!("wasm operator `ha_eval` trapped: {e}"))?;
    let out_ptr = ((packed as u64) >> 32) as usize;
    let out_len = ((packed as u64) & 0xffff_ffff) as usize;
    if out_len > limit {
        return Err(format!(
            "wasm operator output exceeds {limit} bytes ({out_len})"
        ));
    }
    let mut out_bytes = vec![0u8; out_len];
    memory
        .read(&store, out_ptr, &mut out_bytes)
        .map_err(|e| format!("wasm operator memory read out of bounds: {e}"))?;

    serde_json::from_slice(&out_bytes)
        .map_err(|e| format!("wasm operator returned invalid UTF-8 JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ECHO_WAT: &str = r#"
        (module
            (memory (export "memory") 1)
            (global $bump (mut i32) (i32.const 1024))
            (func (export "ha_alloc") (param $len i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (global.get $bump) (local.get $len)))
                (local.get $ptr)
            )
            (func (export "ha_eval") (param $ptr i32) (param $len i32) (result i64)
                (i64.or
                    (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
                    (i64.extend_i32_u (local.get $len))
                )
            )
        )
    "#;

    const INFINITE_LOOP_WAT: &str = r#"
        (module
            (memory (export "memory") 1)
            (func (export "ha_alloc") (param i32) (result i32) (i32.const 64))
            (func (export "ha_eval") (param i32) (param i32) (result i64)
                (loop $spin (br $spin))
                (i64.const 0)
            )
        )
    "#;

    const FORBIDDEN_IMPORT_WAT: &str = r#"
        (module
            (import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (func (export "ha_alloc") (param i32) (result i32) (i32.const 0))
            (func (export "ha_eval") (param i32) (param i32) (result i64) (i64.const 0))
        )
    "#;

    #[test]
    fn wasm_sandbox_executes_pure_echo_operator_and_enforces_fuel_and_zero_imports() {
        let input = json!({ "op": "echo", "value": 42 });
        let out = execute_wasm_operator_bytes(ECHO_WAT.as_bytes(), &input, DEFAULT_WASM_OPERATOR_FUEL)
            .expect("pure echo wasm should execute");
        assert_eq!(out, input);

        let fuel_err = execute_wasm_operator_bytes(INFINITE_LOOP_WAT.as_bytes(), &input, 500)
            .expect_err("infinite loop must trap out of fuel");
        assert!(fuel_err.contains("trapped"), "unexpected fuel error: {fuel_err}");

        let imp_err = execute_wasm_operator_bytes(FORBIDDEN_IMPORT_WAT.as_bytes(), &input, 10_000)
            .expect_err("host imports must be rejected");
        assert!(imp_err.contains("zero host imports"), "unexpected import error: {imp_err}");
    }

    #[test]
    fn wasm_sandbox_caches_compiled_module_and_enforces_custom_io_limit() {
        let dir = std::path::PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-wasm-cache-{}", uuid::Uuid::new_v4().simple()));
        ha_store::ensure_dir_exists(&dir).expect("create temp dir");
        let wasm_path = dir.join("echo.wasm");
        ha_store::write_file_atomic(&wasm_path, ECHO_WAT).expect("write wasm");

        let plugin_id = format!("cache-echo-{}", uuid::Uuid::new_v4().simple());
        assert!(!is_wasm_module_cached(&plugin_id, "1.0.0"));

        let input = json!({ "ok": true, "n": 1 });
        let out1 = execute_wasm_operator_with_limits(
            &wasm_path,
            &plugin_id,
            "1.0.0",
            &input,
            DEFAULT_WASM_OPERATOR_FUEL,
            4_096,
        )
        .expect("first cached exec");
        assert_eq!(out1, input);
        assert!(is_wasm_module_cached(&plugin_id, "1.0.0"));

        // Remove source file: second invocation must succeed solely from compiled module cache.
        ha_store::remove_file_if_exists(&wasm_path).expect("remove wasm file");
        let input2 = json!({ "ok": true, "n": 2 });
        let out2 = execute_wasm_operator_with_limits(
            &wasm_path,
            &plugin_id,
            "1.0.0",
            &input2,
            DEFAULT_WASM_OPERATOR_FUEL,
            4_096,
        )
        .expect("second cached exec must reuse module");
        assert_eq!(out2, input2);

        // Enforce custom small max_io_bytes fail-closed.
        let big = json!({ "blob": "x".repeat(512) });
        let limit_err = execute_wasm_operator_with_limits(
            &wasm_path,
            &plugin_id,
            "1.0.0",
            &big,
            DEFAULT_WASM_OPERATOR_FUEL,
            64,
        )
        .expect_err("oversized payload must be rejected");
        assert!(limit_err.contains("exceeds 64 bytes"), "unexpected error: {limit_err}");

        if let Err(err) = ha_store::remove_dir_all_if_exists(&dir) {
            eprintln!("warning: failed to remove test temp dir {}: {err}", dir.display());
        }
    }
}
