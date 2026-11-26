//! The crate's error type.

use std::fmt;

/// Why a store operation failed.
#[derive(Debug)]
pub enum Error {
    /// The directory or one of its files failed.
    Io(std::io::Error),
    /// A file's contents do not match their checksum or cannot be decoded.
    Corrupt {
        /// The file at fault.
        file: String,
        /// What was wrong with it.
        detail: String,
    },
    /// The store was written by a different revision of the file format.
    Format {
        /// The revision the store carries.
        found: u32,
        /// The revision this build reads and writes.
        expected: u32,
    },
    /// The caller broke a rule of the API, such as writing keys out of order
    /// to a [`SortedWriter`](crate::SortedWriter).
    Usage(&'static str),
}

/// The result of a store operation.
pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "store I/O failed: {e}"),
            Self::Corrupt { file, detail } => write!(f, "store file `{file}` is corrupt: {detail}"),
            Self::Format { found, expected } => {
                write!(f, "store format revision {found}, expected {expected}")
            }
            Self::Usage(what) => write!(f, "store misuse: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
