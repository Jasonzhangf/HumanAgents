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
use std::path::Path;
use wasmi::{Config, Engine, Linker, Module, Store};

/// Default deterministic instruction fuel budget per `WasmOperator` invocation.
pub const DEFAULT_WASM_OPERATOR_FUEL: u64 = 2_000_000;

/// Maximum UTF-8 JSON input or output payload size accepted across the sandbox boundary.
pub const MAX_WASM_IO_BYTES: usize = 256 * 1024;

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
        match exp.name() {
            "memory" => has_memory = exp.ty().memory().is_some(),
            "ha_alloc" => has_alloc = exp.ty().func().is_some(),
            "ha_eval" => has_eval = exp.ty().func().is_some(),
            _ => {}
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
    let input_bytes = serde_json::to_vec(input_json)
        .map_err(|e| format!("failed to serialize wasm operator input: {e}"))?;
    if input_bytes.len() > MAX_WASM_IO_BYTES {
        return Err(format!(
            "wasm operator input exceeds {MAX_WASM_IO_BYTES} bytes ({})",
            input_bytes.len()
        ));
    }

    let engine = sandbox_engine();
    let module = load_and_validate_module(&engine, wasm_bytes)?;
    let mut store = Store::new(&engine, ());
    store
        .set_fuel(fuel_limit.max(1))
        .map_err(|e| format!("failed to configure wasm operator fuel: {e}"))?;

    let linker = <Linker<()>>::new(&engine);
    let instance = linker
        .instantiate_and_start(&mut store, &module)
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
    if out_len > MAX_WASM_IO_BYTES {
        return Err(format!(
            "wasm operator output exceeds {MAX_WASM_IO_BYTES} bytes ({out_len})"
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
}
