//! Native zero-copy Rust chip host replacing the former in-process WASM linear-memory runtime.
//!
//! Preserves the shared wire/role enums, ABI constants, Fail-Closed error mapping (`-1..-5`),
//! and `SealedChipModule` / `SealedChipHost` facade while dispatching directly to the native
//! pure Rust chip implementations (`Effect::Pure`, zero host imports, zero JIT, zero linear-memory copies).

use ha_types::{MessageRole, ProviderProtocol};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Write};
use std::sync::Arc;

struct ByteCounter(usize);

impl Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct SliceWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl Write for SliceWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let Some(end) = self.pos.checked_add(buf.len()) else {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "overflow"));
        };
        if end > self.buf.len() {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "overflow"));
        }
        self.buf[self.pos..end].copy_from_slice(buf);
        self.pos = end;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Shared fail-closed JSON serializer into caller-provided output slice for native chip `eval_bytes`.
pub(super) fn encode_json_fail_closed<T: Serialize>(value: &T, out: &mut [u8]) -> i64 {
    let mut counter = ByteCounter(0);
    if serde_json::to_writer(&mut counter, value).is_err() {
        return ERR_RULE_REFUSED;
    }
    if counter.0 > out.len() {
        return ERR_OUTPUT_TOO_SMALL;
    }
    let mut writer = SliceWriter { buf: out, pos: 0 };
    if serde_json::to_writer(&mut writer, value).is_err() {
        return ERR_OUTPUT_TOO_SMALL;
    }
    writer.pos as i64
}

/// Shared wire/decode protocol discriminant across inference chips.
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

/// Shared lowercase message role discriminant across inference chips.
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

const INITIAL_OUTPUT_CAP: usize = 256 * 1024;
const MAX_OUTPUT_CAP: usize = 64 * 1024 * 1024;

/// No-op compatibility hook retained for external callers after removing the in-process VM pool.
pub fn set_wasm_pool_low_power(_enabled: bool) {}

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
            Self::MissingSealedDir(msg) => write!(f, "native chip registry missing: {msg}"),
            Self::LoadModule {
                chip_id,
                version,
                message,
            } => write!(f, "failed to load native chip {chip_id}@{version}: {message}"),
            Self::ImpureImports { chip_id, version } => write!(
                f,
                "native chip {chip_id}@{version} violates Effect::Pure (non-zero host imports)"
            ),
            Self::AbiMismatch {
                chip_id,
                version,
                actual,
            } => write!(
                f,
                "native chip {chip_id}@{version} ABI version mismatch: expected {EXPECTED_ABI_VERSION}, got {actual}"
            ),
            Self::Instantiate(msg) => write!(f, "failed to instantiate native chip: {msg}"),
            Self::Trap(msg) => write!(f, "native chip execution trapped: {msg}"),
            Self::AllocFailed => write!(f, "native chip buffer allocation failed"),
            Self::MemoryIo(msg) => write!(f, "native chip buffer access failed: {msg}"),
            Self::InvalidPointer => write!(f, "native chip returned ERR_INVALID_POINTER (-1)"),
            Self::InvalidTable => write!(f, "native chip returned ERR_INVALID_TABLE (-2)"),
            Self::InvalidInput => write!(f, "native chip returned ERR_INVALID_INPUT (-3)"),
            Self::OutputTooSmall => write!(f, "native chip returned ERR_OUTPUT_TOO_SMALL (-4)"),
            Self::RuleRefused => write!(f, "native chip returned ERR_RULE_REFUSED (-5)"),
            Self::UnknownReturnCode(code) => write!(f, "native chip returned unknown error {code}"),
            Self::Codec(msg) => write!(f, "native chip codec error: {msg}"),
        }
    }
}

impl std::error::Error for WasmChipError {}

pub(crate) fn map_error_code(code: i64) -> WasmChipError {
    match code {
        ERR_INVALID_POINTER => WasmChipError::InvalidPointer,
        ERR_INVALID_TABLE => WasmChipError::InvalidTable,
        ERR_INVALID_INPUT => WasmChipError::InvalidInput,
        ERR_OUTPUT_TOO_SMALL => WasmChipError::OutputTooSmall,
        ERR_RULE_REFUSED => WasmChipError::RuleRefused,
        other => WasmChipError::UnknownReturnCode(other),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeChipKind {
    Budget,
    Hygiene,
    WireEncode,
    SseDecode,
}

impl NativeChipKind {
    fn resolve(chip_id: &str, version: &str) -> Result<Self, WasmChipError> {
        match (chip_id, version) {
            (super::budget::BUDGET_CHIP_ID, super::budget::BUDGET_CHIP_VERSION) => {
                Ok(Self::Budget)
            }
            (super::hygiene::HYGIENE_CHIP_ID, super::hygiene::HYGIENE_CHIP_VERSION) => {
                Ok(Self::Hygiene)
            }
            (super::wire_encode::WIRE_ENCODE_CHIP_ID, super::wire_encode::WIRE_ENCODE_CHIP_VERSION) => {
                Ok(Self::WireEncode)
            }
            (super::sse_decode::SSE_DECODE_CHIP_ID, super::sse_decode::SSE_DECODE_CHIP_VERSION) => {
                Ok(Self::SseDecode)
            }
            _ => Err(WasmChipError::LoadModule {
                chip_id: chip_id.to_string(),
                version: version.to_string(),
                message: "unknown native inference chip".to_string(),
            }),
        }
    }

    fn eval_bytes(self, table: &[u8], input: &[u8], out: &mut [u8]) -> i64 {
        match self {
            Self::Budget => super::native_budget::eval_bytes(table, input, out),
            Self::Hygiene => super::native_hygiene::eval_bytes(table, input, out),
            Self::WireEncode => super::native_wire_encode::eval_bytes(table, input, out),
            Self::SseDecode => super::native_sse_decode::eval_bytes(table, input, out),
        }
    }
}

/// Statically linked pure native Rust inference chip handle (ABI v1 compatible).
pub struct SealedChipModule {
    pub chip_id: String,
    pub version: String,
    kind: NativeChipKind,
}

impl SealedChipModule {
    pub fn load(chip_id: &str, version: &str) -> Result<Arc<Self>, WasmChipError> {
        let kind = NativeChipKind::resolve(chip_id, version)?;
        Ok(Arc::new(Self {
            chip_id: chip_id.to_string(),
            version: version.to_string(),
            kind,
        }))
    }

    /// Evaluates the native chip over byte slices while preserving strict `-1..-5` error contracts.
    pub fn eval_ad_hoc(
        &self,
        table_bytes: &[u8],
        input_bytes: &[u8],
        override_out_cap: Option<u32>,
        corrupt_table_ptr: Option<(u32, u32)>,
    ) -> Result<Vec<u8>, WasmChipError> {
        if corrupt_table_ptr.is_some() {
            return Err(WasmChipError::InvalidPointer);
        }
        let mut cap = override_out_cap
            .map(|c| c as usize)
            .unwrap_or(INITIAL_OUTPUT_CAP);
        let fixed_cap = override_out_cap.is_some();
        loop {
            let mut out = vec![0u8; cap];
            let n = self.kind.eval_bytes(table_bytes, input_bytes, &mut out);
            if n >= 0 {
                let len = usize::try_from(n).map_err(|_| WasmChipError::UnknownReturnCode(n))?;
                out.truncate(len);
                return Ok(out);
            }
            if !fixed_cap && n == ERR_OUTPUT_TOO_SMALL && cap < MAX_OUTPUT_CAP {
                cap = cap.saturating_mul(2).min(MAX_OUTPUT_CAP);
                continue;
            }
            return Err(map_error_code(n));
        }
    }
}

/// Process-wide handle for one native pure Rust inference chip.
pub struct SealedChipHost {
    chip_id: &'static str,
    version: &'static str,
}

impl SealedChipHost {
    pub const fn new(chip_id: &'static str, version: &'static str) -> Self {
        Self { chip_id, version }
    }

    pub fn module(&self) -> Result<Arc<SealedChipModule>, WasmChipError> {
        SealedChipModule::load(self.chip_id, self.version)
    }

    pub(crate) fn eval_bytes(
        &self,
        table_bytes: &[u8],
        input_bytes: &[u8],
    ) -> Result<Vec<u8>, WasmChipError> {
        let module = self.module()?;
        module.eval_ad_hoc(table_bytes, input_bytes, None, None)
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
