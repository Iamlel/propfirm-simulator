//! Errors of `propfirm-simulator-core`: reading files, parsing, and checking contracts.

use std::path::PathBuf;
use thiserror::Error;

/// A plan or strategy that cannot be read or is not well formed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{source_name}:{line}: {message}")]
pub struct ParseError {
    /// File path or another label for where the text came from.
    pub source_name: String,
    /// 1-based line number, or 0 when the error is not about one line.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl ParseError {
    /// Creates an error for `line` of `source_name` (0 for the whole file).
    pub fn new(source_name: impl Into<String>, line: usize, message: impl Into<String>) -> Self {
        Self {
            source_name: source_name.into(),
            line,
            message: message.into(),
        }
    }
}

/// Any error of this crate.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CoreError {
    /// A file or directory could not be read.
    #[error("cannot read file '{}': {source}", path.display())]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The reason given by the operating system.
        #[source]
        source: std::io::Error,
    },

    /// A plan or strategy is not well formed.
    #[error(transparent)]
    Parse(#[from] ParseError),

    /// A JSON file could not be read as a firm catalog, plan or strategy.
    #[error("catalog error in '{source_name}': {message}")]
    Catalog {
        /// File path or another label for where the text came from.
        source_name: String,
        /// What is wrong, usually with the plan and field.
        message: String,
    },
}
