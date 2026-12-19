use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct ShellRequest {
    pub command: String,
    pub cwd: Option<PathBuf>,
    pub env: HashMap<String, String>,
    pub timeout: Option<Duration>,
    /// Force UTF-8 output (prevents GBK mojibake on Windows).
    pub force_utf8: bool,
    /// Terminate the spawned child when its handle is dropped.
    pub kill_on_drop: bool,
}

impl ShellRequest {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            cwd: None,
            env: HashMap::new(),
            timeout: None,
            force_utf8: true,
            kill_on_drop: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ShellOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug)]
pub enum PlatformError {
    Io(std::io::Error),
    Process(String),
    Path(String),
    Timeout(Duration),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Process(msg) => write!(f, "process error: {msg}"),
            Self::Path(msg) => write!(f, "path error: {msg}"),
            Self::Timeout(dur) => write!(f, "timeout after {dur:?}"),
        }
    }
}

impl std::error::Error for PlatformError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for PlatformError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

pub type PlatformResult<T> = Result<T, PlatformError>;
