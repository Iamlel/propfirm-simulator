//! Monte Carlo simulation of prop-firm accounts, built on the rules in [`propfirm_simulator_core`].
//!
//! ## Running a simulation
//! - [`try_simulate`] runs a [`StrategyConfig`], the content of a `.strategy` file.
//! - [`try_simulate_with`] runs any [`Strategy`] with any [`MarketModel`].
//! - [`try_simulate_model`] runs a [`StrategyConfig`] with a price model written as a closure.
//!
//! The results do not depend on the number of threads, down to the last bit.
//!
//! Input is checked before the first path. The `try_*` functions return a [`SimError`]. Each has a
//! version without `try_`, such as [`simulate`], that panics with the same message.
//!
//! ## Price models
//! - [`BracketModel`]: random walk on a grid between a stop and a target.
//! - [`SessionModel`]: a day with drift and normal steps, optionally with a stop.
//! - [`ScriptModel`]: a fixed list of daily results.
//! - [`StochasticVolModel`]: volatility that changes from day to day, with mean reversion, trends
//!   and jumps.
//! - [`BarReplayModel`]: recorded price bars, in order or resampled in blocks.
//!
//! ## Engines
//! The code for the first two models exists more than once: [`fast`] is what [`simulate`] uses,
//! [`exact_barrier`] serves the generic engine, and [`BracketParams::trade_stepwise`] walks every
//! step. The slower ones are there to check the faster ones. [`gates::run_all`] is a set of such
//! checks for `propfirm-simulator gates`.

pub mod bar_replay;
pub mod bracket;
pub mod error;
pub mod exact_barrier;
pub mod fast;
pub mod gates;
pub mod model;
pub mod policy;
pub mod rng;
pub mod runner;
pub mod script;
pub mod session;
pub mod stats;
pub mod stochastic;
pub mod strategy;
pub mod traits;

pub use bar_replay::{Bar, BarReplayConfig, BarReplayModel, DayBars, IntrabarOrder, ReplayMode};
pub use bracket::{BracketModel, BracketParams};
pub use error::SimError;
pub use gates::GateReport;
pub use model::{BuiltinModel, ModelKind};
pub use policy::{PayoutPolicy, PolicyRule};
pub use rng::{HonorDraws, Rng, mix64, path_seed};
pub use runner::{
    BLOCK, HonorPoint, SimOptions, SimOutput, default_thread_count, run_single_path, simulate,
    simulate_generic, simulate_model, simulate_raw, simulate_with, sweep_honor, trace_path,
    trace_path_with, try_run_single_path, try_simulate, try_simulate_generic, try_simulate_model,
    try_simulate_raw, try_simulate_with, try_sweep_honor, try_trace_path, try_trace_path_with,
};
pub use script::{ScriptModel, ScriptParams};
pub use session::{SessionModel, SessionParams};
pub use stats::{CSV_HEADER, NetStats, Results, Summary};
pub use stochastic::{
    StochasticVolConfig, StochasticVolModel, StochasticVolState, TrendDist, VolState, VolTargetMode,
};
pub use strategy::StrategyConfig;
pub use traits::{MarketModel, Strategy, TradeFreePayoutStrategy, TradeFreeState};
