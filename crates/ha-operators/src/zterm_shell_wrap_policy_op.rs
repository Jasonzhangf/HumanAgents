//! Declarative shell-wrapping policy table for zTerm exec commands (zero-IO PDP).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ZTermShellKind {
    #[default]
    Posix,
    PowerShell,
}

impl ZTermShellKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Posix => "posix",
            Self::PowerShell => "powershell",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZTermCommandShape {
    SimpleSingleLine,
    MultilineOrComment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZTermCommandWrapMode {
    PassRaw,
    EvalBase64Posix,
    InvokeBase64PowerShell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZTermShellWrapPolicyRow {
    pub shell: ZTermShellKind,
    pub shape: ZTermCommandShape,
    pub wrap_mode: ZTermCommandWrapMode,
}

// @table:decisions object=ZTermExecCommand module=zterm_bridge_op
pub const ZTERM_SHELL_WRAP_POLICY_TABLE: &[ZTermShellWrapPolicyRow] = &[
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::Posix,
        shape: ZTermCommandShape::SimpleSingleLine,
        wrap_mode: ZTermCommandWrapMode::PassRaw,
    },
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::Posix,
        shape: ZTermCommandShape::MultilineOrComment,
        wrap_mode: ZTermCommandWrapMode::EvalBase64Posix,
    },
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::PowerShell,
        shape: ZTermCommandShape::SimpleSingleLine,
        wrap_mode: ZTermCommandWrapMode::PassRaw,
    },
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::PowerShell,
        shape: ZTermCommandShape::MultilineOrComment,
        wrap_mode: ZTermCommandWrapMode::InvokeBase64PowerShell,
    },
];
