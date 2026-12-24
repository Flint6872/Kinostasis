use std::fmt;
use std::io;
use std::path::PathBuf;

#[derive(Debug)]
pub enum CoreError {
    Io { path: PathBuf, source: io::Error },
    Serialize(serde_json::Error),
    Deserialize(serde_json::Error),
    InvalidPath { path: String, reason: &'static str },
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    InvalidFps(u16),
    InvalidHoldFrames(u32),
    LockPoisoned(&'static str),
    NotImplemented(&'static str),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "I/O error for '{}': {source}", path.display()),
            Self::Serialize(err) => write!(f, "JSON serialize error: {err}"),
            Self::Deserialize(err) => write!(f, "JSON deserialize error: {err}"),
            Self::InvalidPath { path, reason } => {
                write!(f, "invalid relative path '{path}': {reason}")
            }
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                f,
                "unsupported schema_version {found} (max supported: {supported})"
            ),
            Self::InvalidFps(fps) => write!(f, "invalid FPS value: {fps} (must be > 0)"),
            Self::InvalidHoldFrames(n) => write!(f, "invalid hold_frames: {n} (must be >= 1)"),
            Self::LockPoisoned(what) => write!(f, "lock poisoned: {what}"),
            Self::NotImplemented(what) => write!(f, "not implemented: {what}"),
        }
    }
}

impl std::error::Error for CoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Serialize(err) | Self::Deserialize(err) => Some(err),
            _ => None,
        }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;
