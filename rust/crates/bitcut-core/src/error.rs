use std::fmt;
use std::io;

/// Every failure the engine can report. The UI only ever sees `code()` + `to_string()`.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Valid file, but something BitCut cannot (yet) stream-copy.
    Unsupported(String),
    /// File is damaged / truncated / not what it claims to be.
    Corrupt(String),
    /// Bad parameters from the caller (e.g. end <= start).
    InvalidArg(String),
    /// User pressed cancel.
    Cancelled,
    /// Not enough free space on the destination.
    NoSpace { need: u64, free: u64 },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Error::Io(_) => "io",
            Error::Unsupported(_) => "unsupported",
            Error::Corrupt(_) => "corrupt",
            Error::InvalidArg(_) => "invalid_arg",
            Error::Cancelled => "cancelled",
            Error::NoSpace { .. } => "no_space",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Unsupported(s) => write!(f, "Unsupported: {s}"),
            Error::Corrupt(s) => write!(f, "Damaged or unexpected file data: {s}"),
            Error::InvalidArg(s) => write!(f, "{s}"),
            Error::Cancelled => write!(f, "Cancelled"),
            Error::NoSpace { need, free } => write!(
                f,
                "Not enough free space (need about {} MB, have {} MB)",
                need / 1_000_000 + 1,
                free / 1_000_000
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub(crate) fn corrupt<T>(msg: &str) -> Result<T> {
    Err(Error::Corrupt(msg.to_string()))
}

pub(crate) fn unsupported<T>(msg: &str) -> Result<T> {
    Err(Error::Unsupported(msg.to_string()))
}
