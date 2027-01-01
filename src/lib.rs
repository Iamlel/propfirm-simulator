//! Simulates the accounts of prop firms: what does it cost to buy one, how often does it pass, and
//! what does it pay out?
//!
//! This crate only passes on the content of two others: [`propfirm_simulator_core`] has the rules of the firms
//! and reads their files, [`propfirm_simulator_mc`] has the price models and runs the simulation. To add your
//! own strategy or price model, implement [`Strategy`] or [`MarketModel`].
//!
//! ```
//! use propfirm_simulator::{SimOptions, StrategyConfig, load_firm_json, try_simulate};
//!
//! let firm = load_firm_json("examples/data/example_firm.json")?;
//! let strategy = StrategyConfig::load("examples/data/coinflip_nq160.strategy")?;
//! let out = try_simulate(&firm.plans[0], &strategy, SimOptions::default())?;
//! println!("pass rate {:.3}, value {:.2} USD", out.results.pass_rate, out.results.ev);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

/// Compiles the Rust code in the documentation.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
#[doc = include_str!("../docs/price-models.md")]
struct Documentation;

pub use propfirm_simulator_core as core;
pub use propfirm_simulator_mc as mc;

pub use propfirm_simulator_core::{
    Account, Billing, BreachTiming, CapList, ConsAction, ConsBase, ConsScope, CoreError, Coupon,
    CouponBill, DailyRule, DdFloorRule, DdRef, DllAction, EndReason, EntryDecision, EvalGateRule,
    ExecutionConfig, FeeSchedule, FirmCatalog, FracBase, NumList, ParseError, PathHooks,
    PathRecord, PayoutQuote, PayoutRule, Phase, PhaseKind, Plan, ProjectedEval, ScalingOverride,
    ScalingRow, SetStatus, SizingRule, SplitTier, TOL, TraceRow, TradeContext, TradeRt,
    load_firm_json, load_firms_dir, parse_firm_json,
};
pub use propfirm_simulator_mc::{
    BLOCK, Bar, BarReplayConfig, BarReplayModel, BracketModel, BracketParams, BuiltinModel,
    CSV_HEADER, DayBars, GateReport, HonorDraws, HonorPoint, IntrabarOrder, MarketModel, ModelKind,
    NetStats, PayoutPolicy, PolicyRule, ReplayMode, Results, Rng, ScriptModel, ScriptParams,
    SessionModel, SessionParams, SimError, SimOptions, SimOutput, StochasticVolConfig,
    StochasticVolModel, StochasticVolState, Strategy, StrategyConfig, Summary,
    TradeFreePayoutStrategy, TradeFreeState, TrendDist, VolState, VolTargetMode,
    default_thread_count, gates, mix64, path_seed, run_single_path, simulate, simulate_generic,
    simulate_model, simulate_raw, simulate_with, sweep_honor, trace_path, trace_path_with,
    try_run_single_path, try_simulate, try_simulate_generic, try_simulate_model, try_simulate_raw,
    try_simulate_with, try_sweep_honor, try_trace_path, try_trace_path_with,
};
