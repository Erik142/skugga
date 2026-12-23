//! The error type of all engine operations.

use std::io;

use imgtool_format::gpt::{GptError, TableCopy};

/// Why an engine operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid argument: {detail}")]
    InvalidArgument { detail: &'static str },
    /// The source may be intact, but this version cannot back it up.
    #[error("not supported by this version: {what}")]
    Unsupported { what: &'static str },
    /// The source has a damaged partition table. It is not repaired from the other copy.
    #[error("the {table} partition table is invalid: {detail}")]
    InvalidTable {
        table: TableCopy,
        detail: &'static str,
    },
    /// `offset` is where the failed read started, in bytes from the start of the source.
    #[error("reading the source at offset {offset} failed")]
    Source { offset: u64, source: io::Error },
}

impl From<GptError> for Error {
    fn from(error: GptError) -> Self {
        match error {
            GptError::Unsupported { what } => Self::Unsupported { what },
            GptError::Invalid { table, detail } => Self::InvalidTable { table, detail },
        }
    }
}
