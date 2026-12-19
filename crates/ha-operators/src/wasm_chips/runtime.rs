//! Strict `appsdk-chip-wasm/v1` linear-memory WASM runtime host over `wasmtime`.
//!
//! Enforces zero host imports (`Effect::Pure`), `chip_abi_version() == 1`, once-per-table
//! linear memory residency `(table_ptr, table_len)`, reusable input/output buffers, and
//! strict Fail-Closed error mapping (`-1..-5`).

use ha_types::{MessageRole, ProviderProtocol};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use wasmtime::{Config, Engine, Instance, Memory, Module, Store, TypedFunc};

/// Shared wire/decode protocol discriminant across sealed WASM inference chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChipWireProtocol {
    Anthropic,
    Responses,
    CodexResponses,
    #[serde(rename = "openai-chat")]
    OpenAiChat,
}

impl From<ProviderProtocol> for ChipWireProtocol {
    fn from(proto: ProviderProtocol) -> Self {
        match proto {
            ProviderProtocol::Anthropic => Self::Anthropic,
            ProviderProtocol::Responses => Self::Responses,
            ProviderProtocol::CodexResponses => Self::CodexResponses,
            ProviderProtocol::OpenAiChat => Self::OpenAiChat,
        }
    }
}

/// Shared lowercase message role discriminant across sealed WASM inference chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChipWireRole {
    System,
    User,
    Assistant,
    Tool,
}

impl From<MessageRole> for ChipWireRole {
    fn from(role: MessageRole) -> Self {
        match role {
            MessageRole::System => Self::System,
            MessageRole::User => Self::User,
            MessageRole::Assistant => Self::Assistant,
            MessageRole::Tool => Self::Tool,
        }
    }
}

impl From<ChipWireRole> for MessageRole {
    fn from(role: ChipWireRole) -> Self {
        match role {
            ChipWireRole::System => Self::System,
            ChipWireRole::User => Self::User,
            ChipWireRole::Assistant => Self::Assistant,
            ChipWireRole::Tool => Self::Tool,
        }
    }
}

pub const EXPECTED_ABI_VERSION: u32 = 1;
pub const ERR_INVALID_POINTER: i64 = -1;
pub const ERR_INVALID_TABLE: i64 = -2;
pub const ERR_INVALID_INPUT: i64 = -3;
pub const ERR_OUTPUT_TOO_SMALL: i64 = -4;
pub const ERR_RULE_REFUSED: i64 = -5;

const INITIAL_INPUT_CAP: u32 = 64 * 1024;
const INITIAL_OUTPUT_CAP: u32 = 256 * 1024;
const LOW_POWER_INITIAL_INPUT_CAP: u32 = 16 * 1024;
const LOW_POWER_INITIAL_OUTPUT_CAP: u32 = 64 * 1024;
const MAX_OUTPUT_CAP: u32 = 64 * 1024 * 1024;
const MAX_CACHED_TABLES: usize = 32;
const MAX_POOL_PER_TABLE: usize = 4;
const MAX_POOLED_LINEAR_CAP: usize = 4 * 1024 * 1024;
const LOW_POWER_MAX_CACHED_TABLES: usize = 8;
const LOW_POWER_MAX_POOL_PER_TABLE: usize = 1;
const LOW_POWER_MAX_POOLED_LINEAR_CAP: usize = 1024 * 1024;

static WASM_POOL_LOW_POWER: AtomicBool = AtomicBool::new(false);

/// Configures sealed WASM instance pool bounds for low-resource hosts.
pub fn set_wasm_pool_low_power(enabled: bool) {
    WASM_POOL_LOW_POWER.store(enabled, Ordering::Relaxed);
}

fn initial_buffer_caps() -> (u32, u32) {
    if WASM_POOL_LOW_POWER.load(Ordering::Relaxed) {
        (LOW_POWER_INITIAL_INPUT_CAP, LOW_POWER_INITIAL_OUTPUT_CAP)
    } else {
        (INITIAL_INPUT_CAP, INITIAL_OUTPUT_CAP)
    }
}

fn current_pool_limits() -> (usize, usize, usize) {
    if WASM_POOL_LOW_POWER.load(Ordering::Relaxed) {
        (
            LOW_POWER_MAX_CACHED_TABLES,
            LOW_POWER_MAX_POOL_PER_TABLE,
            LOW_POWER_MAX_POOLED_LINEAR_CAP,
        )
    } else {
        (
            MAX_CACHED_TABLES,
            MAX_POOL_PER_TABLE,
            MAX_POOLED_LINEAR_CAP,
        )
    }
}

fn shared_wasm_engine() -> Result<Engine, String> {
    static SHARED_ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    SHARED_ENGINE
        .get_or_init(|| {
            let mut cfg = Config::new();
            cfg.signals_based_traps(false);
            Engine::new(&cfg).map_err(|e| e.to_string())
        })
        .clone()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WasmChipError {
    MissingSealedDir(String),
    LoadModule {
        chip_id: String,
        version: String,
        message: String,
    },
    ImpureImports {
        chip_id: String,
        version: String,
    },
    AbiMismatch {
        chip_id: String,
        version: String,
        actual: u32,
    },
    Instantiate(String),
    Trap(String),
    AllocFailed,
    MemoryIo(String),
    InvalidPointer,
    InvalidTable,
    InvalidInput,
    OutputTooSmall,
    RuleRefused,
    UnknownReturnCode(i64),
    Codec(String),
}

impl fmt::Display for WasmChipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSealedDir(msg) => write!(f, "sealed WASM chips directory missing: {msg}"),
            Self::LoadModule {
                chip_id,
                version,
                message,
            } => write!(f, "failed to load WASM chip {chip_id}@{version}: {message}"),
            Self::ImpureImports { chip_id, version } => write!(
                f,
                "WASM chip {chip_id}@{version} violates Effect::Pure (non-zero host imports)"
            ),
            Self::AbiMismatch {
                chip_id,
                version,
                actual,
            } => write!(
                f,
                "WASM chip {chip_id}@{version} ABI version mismatch: expected {EXPECTED_ABI_VERSION}, got {actual}"
            ),
            Self::Instantiate(msg) => write!(f, "failed to instantiate WASM chip: {msg}"),
            Self::Trap(msg) => write!(f, "WASM chip execution trapped: {msg}"),
            Self::AllocFailed => write!(f, "WASM linear memory allocation failed"),
            Self::MemoryIo(msg) => write!(f, "WASM linear memory access failed: {msg}"),
            Self::InvalidPointer => write!(f, "WASM chip returned ERR_INVALID_POINTER (-1)"),
            Self::InvalidTable => write!(f, "WASM chip returned ERR_INVALID_TABLE (-2)"),
            Self::InvalidInput => write!(f, "WASM chip returned ERR_INVALID_INPUT (-3)"),
            Self::OutputTooSmall => write!(f, "WASM chip returned ERR_OUTPUT_TOO_SMALL (-4)"),
            Self::RuleRefused => write!(f, "WASM chip returned ERR_RULE_REFUSED (-5)"),
            Self::UnknownReturnCode(code) => write!(f, "WASM chip returned unknown error {code}"),
            Self::Codec(msg) => write!(f, "WASM chip host codec error: {msg}"),
        }
    }
}

impl std::error::Error for WasmChipError {}

pub(crate) fn sealed_chips_root() -> Result<PathBuf, WasmChipError> {
    if let Some(dir) = std::env::var_os("APPSDK_SEALED_CHIPS_DIR") {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            return Ok(path);
        }
        return Err(WasmChipError::MissingSealedDir(path.display().to_string()));
    }
    let home = std::env::var_os("HOME").ok_or_else(|| {
        WasmChipError::MissingSealedDir("neither APPSDK_SEALED_CHIPS_DIR nor HOME is set".into())
    })?;
    let path = PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("appsdk")
        .join("chips")
        .join("sealed");
    if path.is_dir() {
        Ok(path)
    } else {
        Err(WasmChipError::MissingSealedDir(path.display().to_string()))
    }
}

fn map_error_code(code: i64) -> WasmChipError {
    match code {
        ERR_INVALID_POINTER => WasmChipError::InvalidPointer,
        ERR_INVALID_TABLE => WasmChipError::InvalidTable,
        ERR_INVALID_INPUT => WasmChipError::InvalidInput,
        ERR_OUTPUT_TOO_SMALL => WasmChipError::OutputTooSmall,
        ERR_RULE_REFUSED => WasmChipError::RuleRefused,
        other => WasmChipError::UnknownReturnCode(other),
    }
}

/// Compiled pure WASM chip module verified at load time to have 0 imports and ABI v1.
pub struct SealedChipModule {
    pub chip_id: String,
    pub version: String,
    engine: Engine,
    module: Module,
}

impl SealedChipModule {
    pub fn load(chip_id: &str, version: &str) -> Result<Arc<Self>, WasmChipError> {
        let root = sealed_chips_root()?;
        let chip_dir = root.join(chip_id).join(version);
        let cwasm_path = chip_dir.join(format!("{chip_id}.cwasm"));
        let wasm_path = chip_dir.join(format!("{chip_id}.wasm"));
        let engine = shared_wasm_engine().map_err(|message| WasmChipError::LoadModule {
            chip_id: chip_id.to_string(),
            version: version.to_string(),
            message,
        })?;
        let module = if cwasm_path.is_file() {
            // SAFETY: `.cwasm` artifacts are precompiled ahead-of-time inside the trusted sealed chip store.
            unsafe { Module::deserialize_file(&engine, &cwasm_path) }.map_err(|e| {
                WasmChipError::LoadModule {
                    chip_id: chip_id.to_string(),
                    version: version.to_string(),
                    message: format!("{}: {e}", cwasm_path.display()),
                }
            })?
        } else {
            #[cfg(feature = "wasm-jit")]
            {
                let wasm_bytes =
                    std::fs::read(&wasm_path).map_err(|e| WasmChipError::LoadModule {
                        chip_id: chip_id.to_string(),
                        version: version.to_string(),
                        message: format!("{}: {e}", wasm_path.display()),
                    })?;
                Module::from_binary(&engine, &wasm_bytes).map_err(|e| {
                    WasmChipError::LoadModule {
                        chip_id: chip_id.to_string(),
                        version: version.to_string(),
                        message: e.to_string(),
                    }
                })?
            }
            #[cfg(not(feature = "wasm-jit"))]
            {
                return Err(WasmChipError::LoadModule {
                    chip_id: chip_id.to_string(),
                    version: version.to_string(),
                    message: format!(
                        "precompiled AOT chip missing at {} (and `wasm-jit` feature is disabled); checked {}",
                        cwasm_path.display(),
                        wasm_path.display()
                    ),
                });
            }
        };
        if module.imports().next().is_some() {
            return Err(WasmChipError::ImpureImports {
                chip_id: chip_id.to_string(),
                version: version.to_string(),
            });
        }
        let compiled = Arc::new(Self {
            chip_id: chip_id.to_string(),
            version: version.to_string(),
            engine,
            module,
        });
        // Probe instantiate + verify ABI version immediately at load time.
        let _ = compiled.instantiate_raw()?;
        Ok(compiled)
    }

    fn instantiate_raw(&self) -> Result<RawInstance, WasmChipError> {
        let mut store = Store::new(&self.engine, ());
        let instance = Instance::new(&mut store, &self.module, &[])
            .map_err(|e| WasmChipError::Instantiate(e.to_string()))?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| WasmChipError::Instantiate("missing exported `memory`".into()))?;
        let abi_fn = instance
            .get_typed_func::<(), u32>(&mut store, "chip_abi_version")
            .map_err(|e| WasmChipError::Instantiate(format!("chip_abi_version: {e}")))?;
        let abi_ver = abi_fn
            .call(&mut store, ())
            .map_err(|e| WasmChipError::Trap(e.to_string()))?;
        if abi_ver != EXPECTED_ABI_VERSION {
            return Err(WasmChipError::AbiMismatch {
                chip_id: self.chip_id.clone(),
                version: self.version.clone(),
                actual: abi_ver,
            });
        }
        let chip_alloc = instance
            .get_typed_func::<u32, u32>(&mut store, "chip_alloc")
            .map_err(|e| WasmChipError::Instantiate(format!("chip_alloc: {e}")))?;
        let chip_dealloc = instance
            .get_typed_func::<(u32, u32), ()>(&mut store, "chip_dealloc")
            .map_err(|e| WasmChipError::Instantiate(format!("chip_dealloc: {e}")))?;
        let chip_eval = instance
            .get_typed_func::<(u32, u32, u32, u32, u32, u32), i64>(&mut store, "chip_eval")
            .map_err(|e| WasmChipError::Instantiate(format!("chip_eval: {e}")))?;
        Ok(RawInstance {
            store,
            memory,
            chip_alloc,
            chip_dealloc,
            chip_eval,
        })
    }

    /// Low-level one-shot evaluation helper useful for adversarial ABI boundary verification.
    pub fn eval_ad_hoc(
        &self,
        table_bytes: &[u8],
        input_bytes: &[u8],
        override_out_cap: Option<u32>,
        corrupt_table_ptr: Option<(u32, u32)>,
    ) -> Result<Vec<u8>, WasmChipError> {
        let mut raw = self.instantiate_raw()?;
        let (table_ptr, table_len) = if let Some((p, l)) = corrupt_table_ptr {
            (p, l)
        } else if table_bytes.is_empty() {
            (0, 0)
        } else {
            let len = u32::try_from(table_bytes.len()).map_err(|_| WasmChipError::AllocFailed)?;
            let ptr = raw.alloc(len)?;
            raw.write(ptr, table_bytes)?;
            (ptr, len)
        };
        let (in_ptr, in_len) = if input_bytes.is_empty() {
            (0, 0)
        } else {
            let len = u32::try_from(input_bytes.len()).map_err(|_| WasmChipError::AllocFailed)?;
            let ptr = raw.alloc(len)?;
            raw.write(ptr, input_bytes)?;
            (ptr, len)
        };
        let out_cap = override_out_cap.unwrap_or(INITIAL_OUTPUT_CAP);
        let out_ptr = if out_cap == 0 {
            0
        } else {
            raw.alloc(out_cap)?
        };
        let n = raw
            .chip_eval
            .call(
                &mut raw.store,
                (table_ptr, table_len, in_ptr, in_len, out_ptr, out_cap),
            )
            .map_err(|e| WasmChipError::Trap(e.to_string()))?;
        if n < 0 {
            return Err(map_error_code(n));
        }
        let len = usize::try_from(n).map_err(|_| WasmChipError::UnknownReturnCode(n))?;
        raw.read(out_ptr, len)
    }
}

struct RawInstance {
    store: Store<()>,
    memory: Memory,
    chip_alloc: TypedFunc<u32, u32>,
    chip_dealloc: TypedFunc<(u32, u32), ()>,
    chip_eval: TypedFunc<(u32, u32, u32, u32, u32, u32), i64>,
}

impl RawInstance {
    fn alloc(&mut self, len: u32) -> Result<u32, WasmChipError> {
        if len == 0 {
            return Ok(0);
        }
        let ptr = self
            .chip_alloc
            .call(&mut self.store, len)
            .map_err(|e| WasmChipError::Trap(e.to_string()))?;
        if ptr == 0 {
            Err(WasmChipError::AllocFailed)
        } else {
            Ok(ptr)
        }
    }

    fn dealloc(&mut self, ptr: u32, len: u32) -> Result<(), WasmChipError> {
        if ptr == 0 || len == 0 {
            return Ok(());
        }
        self.chip_dealloc
            .call(&mut self.store, (ptr, len))
            .map_err(|e| WasmChipError::Trap(e.to_string()))
    }

    fn write(&mut self, ptr: u32, bytes: &[u8]) -> Result<(), WasmChipError> {
        self.memory
            .write(&mut self.store, ptr as usize, bytes)
            .map_err(|e| WasmChipError::MemoryIo(e.to_string()))
    }

    fn read(&self, ptr: u32, len: usize) -> Result<Vec<u8>, WasmChipError> {
        let mut out = vec![0u8; len];
        self.memory
            .read(&self.store, ptr as usize, &mut out)
            .map_err(|e| WasmChipError::MemoryIo(e.to_string()))?;
        Ok(out)
    }
}

/// Long-lived chip instance holding a resident cold table in WASM linear memory
/// plus pre-allocated, grow-on-demand hot input and output buffers.
pub struct ResidentChipInstance {
    raw: RawInstance,
    table_ptr: u32,
    table_len: u32,
    in_ptr: u32,
    in_cap: u32,
    out_ptr: u32,
    out_cap: u32,
}

impl ResidentChipInstance {
    pub fn new(module: &SealedChipModule, table_bytes: &[u8]) -> Result<Self, WasmChipError> {
        let mut raw = module.instantiate_raw()?;
        let table_len = u32::try_from(table_bytes.len()).map_err(|_| WasmChipError::AllocFailed)?;
        let table_ptr = if table_len == 0 {
            0
        } else {
            let p = raw.alloc(table_len)?;
            raw.write(p, table_bytes)?;
            p
        };
        let (in_cap, out_cap) = initial_buffer_caps();
        let in_ptr = raw.alloc(in_cap)?;
        let out_ptr = raw.alloc(out_cap)?;
        Ok(Self {
            raw,
            table_ptr,
            table_len,
            in_ptr,
            in_cap,
            out_ptr,
            out_cap,
        })
    }

    fn linear_memory_bytes(&self) -> usize {
        self.raw.memory.data_size(&self.raw.store)
    }

    pub fn eval(&mut self, input_bytes: &[u8]) -> Result<Vec<u8>, WasmChipError> {
        let in_len = u32::try_from(input_bytes.len()).map_err(|_| WasmChipError::AllocFailed)?;
        if in_len > self.in_cap {
            let new_cap = in_len.checked_next_power_of_two().unwrap_or(in_len);
            let old_ptr = self.in_ptr;
            let old_cap = self.in_cap;
            self.raw.dealloc(old_ptr, old_cap)?;
            self.in_ptr = self.raw.alloc(new_cap)?;
            self.in_cap = new_cap;
        }
        if in_len > 0 {
            self.raw.write(self.in_ptr, input_bytes)?;
        }

        loop {
            let n = self
                .raw
                .chip_eval
                .call(
                    &mut self.raw.store,
                    (
                        self.table_ptr,
                        self.table_len,
                        if in_len == 0 { 0 } else { self.in_ptr },
                        in_len,
                        self.out_ptr,
                        self.out_cap,
                    ),
                )
                .map_err(|e| WasmChipError::Trap(e.to_string()))?;
            if n >= 0 {
                let len = usize::try_from(n).map_err(|_| WasmChipError::UnknownReturnCode(n))?;
                return self.raw.read(self.out_ptr, len);
            }
            if n == ERR_OUTPUT_TOO_SMALL && self.out_cap < MAX_OUTPUT_CAP {
                let next_cap = self.out_cap.saturating_mul(2).min(MAX_OUTPUT_CAP);
                if next_cap > self.out_cap {
                    let old_ptr = self.out_ptr;
                    let old_cap = self.out_cap;
                    self.raw.dealloc(old_ptr, old_cap)?;
                    self.out_ptr = self.raw.alloc(next_cap)?;
                    self.out_cap = next_cap;
                    continue;
                }
            }
            return Err(map_error_code(n));
        }
    }
}

/// Process-wide pool for one sealed WASM chip, keyed by exact cold table bytes so
/// each HumanAgent policy table is serialized and uploaded into linear memory once
/// per resident instance without holding locks across `chip_eval`.
pub struct SealedChipHost {
    chip_id: &'static str,
    version: &'static str,
    module: OnceLock<Mutex<Option<Arc<SealedChipModule>>>>,
    instances: OnceLock<Mutex<HashMap<Vec<u8>, Vec<ResidentChipInstance>>>>,
}

impl SealedChipHost {
    pub const fn new(chip_id: &'static str, version: &'static str) -> Self {
        Self {
            chip_id,
            version,
            module: OnceLock::new(),
            instances: OnceLock::new(),
        }
    }

    pub fn module(&self) -> Result<Arc<SealedChipModule>, WasmChipError> {
        let cell = self.module.get_or_init(|| Mutex::new(None));
        let mut guard = cell
            .lock()
            .map_err(|_| WasmChipError::Codec("WASM module cache lock poisoned".into()))?;
        if let Some(ref existing) = *guard {
            return Ok(Arc::clone(existing));
        }
        let loaded = SealedChipModule::load(self.chip_id, self.version)?;
        *guard = Some(Arc::clone(&loaded));
        Ok(loaded)
    }

    pub(crate) fn eval_bytes(&self, table_bytes: &[u8], input_bytes: &[u8]) -> Result<Vec<u8>, WasmChipError> {
        let module = self.module()?;
        if table_bytes.is_empty() {
            return module.eval_ad_hoc(table_bytes, input_bytes, None, None);
        }
        let cache = self
            .instances
            .get_or_init(|| Mutex::new(HashMap::new()));
        let pooled = {
            let mut guard = cache
                .lock()
                .map_err(|_| WasmChipError::Codec("WASM instance cache lock poisoned".into()))?;
            guard.get_mut(table_bytes).and_then(Vec::pop)
        };
        let mut inst = match pooled {
            Some(inst) => inst,
            None => ResidentChipInstance::new(&module, table_bytes)?,
        };
        let eval_res = inst.eval(input_bytes);
        let (max_cached_tables, max_pool_per_table, max_linear_cap) = current_pool_limits();
        if eval_res.is_ok() && inst.linear_memory_bytes() <= max_linear_cap {
            if let Ok(mut guard) = cache.lock() {
                if !guard.contains_key(table_bytes) && guard.len() >= max_cached_tables {
                    guard.clear();
                }
                let bucket = guard.entry(table_bytes.to_vec()).or_default();
                if bucket.len() < max_pool_per_table {
                    bucket.push(inst);
                }
            }
        }
        eval_res
    }

    pub fn eval_json<T, I, O>(&self, table: &T, input: &I) -> Result<O, WasmChipError>
    where
        T: serde::Serialize,
        I: serde::Serialize,
        O: serde::de::DeserializeOwned,
    {
        let table_bytes =
            serde_json::to_vec(table).map_err(|e| WasmChipError::Codec(e.to_string()))?;
        let input_bytes =
            serde_json::to_vec(input).map_err(|e| WasmChipError::Codec(e.to_string()))?;
        let out_bytes = self.eval_bytes(&table_bytes, &input_bytes)?;
        serde_json::from_slice(&out_bytes).map_err(|e| WasmChipError::Codec(e.to_string()))
    }
}

#[cfg(test)]
fn should_pool_instance(eval_ok: bool, linear_memory_bytes: usize) -> bool {
    let (_, _, max_linear_cap) = current_pool_limits();
    eval_ok && linear_memory_bytes <= max_linear_cap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oversized_linear_memory_instances_above_4mib_cap() {
        assert_eq!(MAX_POOLED_LINEAR_CAP, 4 * 1024 * 1024);
        assert!(should_pool_instance(true, 256 * 1024));
        assert!(should_pool_instance(true, MAX_POOLED_LINEAR_CAP));
        assert!(!should_pool_instance(true, MAX_POOLED_LINEAR_CAP + 1));
        assert!(!should_pool_instance(false, 256 * 1024));
    }
}
