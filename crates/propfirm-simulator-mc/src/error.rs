//! The error for invalid input.

use propfirm_simulator_core::ParseError;
use thiserror::Error;

/// Why a simulation did not start.
///
/// Everything is checked before the first path, so bad input cannot turn into a number that looks
/// plausible.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SimError {
    /// The plan is invalid, see [`propfirm_simulator_core::Plan::validate`].
    #[error("invalid plan: {0}")]
    Plan(#[from] ParseError),
    /// The strategy is invalid.
    #[error("invalid strategy: {0}")]
    Strategy(String),
    /// The price model is invalid.
    #[error("invalid market model: {0}")]
    Model(String),
    /// The options are invalid.
    #[error("invalid simulation options: {0}")]
    Options(String),
    /// The operating system did not start the requested number of threads.
    #[error("cannot start the threads: {0}")]
    Threads(String),
}
