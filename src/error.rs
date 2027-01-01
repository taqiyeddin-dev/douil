use std::fmt;

/// Every failure douil reports. Contract violations fail loudly with a
/// stable machine-readable code; data conditions (missing values,
/// non-finite inputs or scores) are not errors and are reported in
/// output statistics instead.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Schema declaration is invalid (duplicate/empty field name,
    /// empty category dictionary, too many fields, ...).
    InvalidSchema(String),
    /// Rule set is invalid (duplicate term/filter/parameter name,
    /// bounds exceeded, non-finite constant, bad declared reference).
    InvalidRules(String),
    /// A rule references a field the schema does not declare.
    UnknownField(String),
    /// A rule references a parameter it does not declare.
    UnknownParameter(String),
    /// Expression type does not match how it is used.
    TypeMismatch(String),
    /// JSON input could not be parsed or has an unsupported version.
    InvalidJson(String),
    /// Chunk shape does not match the schema.
    ChunkMismatch(String),
    /// Request parameters are missing or mistyped.
    InvalidParameters(String),
    /// Rank options out of bounds (for example K).
    InvalidOptions(String),
    /// DSL text could not be parsed. Line and column are 1-based
    /// (columns count Unicode scalar values); offset is the byte
    /// offset of the offending token.
    InvalidDsl {
        line: usize,
        column: usize,
        offset: usize,
        message: String,
    },
}

impl Error {
    /// Stable machine-readable code. Codes never change meaning
    /// across versions; new failures get new codes.
    pub fn code(&self) -> &'static str {
        match self {
            Error::InvalidSchema(_) => "invalid_schema",
            Error::InvalidRules(_) => "invalid_rules",
            Error::UnknownField(_) => "unknown_field",
            Error::UnknownParameter(_) => "unknown_parameter",
            Error::TypeMismatch(_) => "type_mismatch",
            Error::InvalidJson(_) => "invalid_json",
            Error::ChunkMismatch(_) => "chunk_mismatch",
            Error::InvalidParameters(_) => "invalid_parameters",
            Error::InvalidOptions(_) => "invalid_options",
            Error::InvalidDsl { .. } => "invalid_dsl",
        }
    }

    fn message(&self) -> &str {
        match self {
            Error::InvalidDsl { message, .. } => message,
            Error::InvalidSchema(m)
            | Error::InvalidRules(m)
            | Error::UnknownField(m)
            | Error::UnknownParameter(m)
            | Error::TypeMismatch(m)
            | Error::InvalidJson(m)
            | Error::ChunkMismatch(m)
            | Error::InvalidParameters(m)
            | Error::InvalidOptions(m) => m,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidDsl {
                line,
                column,
                message,
                ..
            } => write!(f, "[invalid_dsl] line {line}, column {column}: {message}"),
            _ => write!(f, "[{}] {}", self.code(), self.message()),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
