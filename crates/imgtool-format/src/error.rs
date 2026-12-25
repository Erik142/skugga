//! Errors returned by parsers and by constructors of format values.

/// Why bytes or values were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    /// The caller asked for a value the format cannot represent.
    #[error("invalid argument: {detail}")]
    InvalidArgument { detail: &'static str },
    /// The bytes may be valid, but only a newer program can interpret them.
    #[error("not supported by this version: {what}")]
    Unsupported { what: Feature },
    /// The bytes violate the format.
    #[error("corrupt data: {detail}")]
    Corrupt { detail: &'static str },
}

impl FormatError {
    pub(crate) const fn corrupt(detail: &'static str) -> Self {
        Self::Corrupt { detail }
    }
}

/// The part of a file that this version cannot handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Feature {
    #[error("format major version {0}")]
    MajorVersion(u16),
    /// A higher minor version can be read, unless it uses values that this version does not
    /// know. Writing to it is refused.
    #[error("format minor version {0}")]
    MinorVersion(u16),
    /// Contains the unknown bits only.
    #[error("incompatible feature flags {0:#010x}")]
    IncompatibleFlags(u32),
    #[error("critical section {0}")]
    Section(u16),
    /// A value the format names but reserves for a later version.
    #[error("{field} {value}")]
    ReservedValue { field: &'static str, value: u32 },
}
