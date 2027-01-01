//! Runs many paths in parallel and adds them up.
//!
//! ## Same result for any number of threads
//! Path `i` gets its random numbers from `(seed, i)` only. Paths run in blocks of [`BLOCK`], and the
//! blocks are added up in their order, so that every rounding error is the same.
//!
//! ## Engines
//! - [`simulate`] uses [`crate::fast`] for `bracket` and `session`.
//! - [`simulate_generic`], [`simulate_with`], [`simulate_model`], [`run_single_path`] and the
//!   `trace_*` functions use the generic engine.
//!
//! Both simulate the same distribution but use the random numbers differently. Their averages
//! agree within the sampling error, single paths do not.
//!
//! ## Input checks
//! The plan, the strategy, the model and the options are checked before the first path. Every
//! function comes in two versions: `try_*` returns a [`SimError`], the other one panics with the same
//! message.

use propfirm_simulator_core::{
    Account, EntryDecision, ExecutionConfig, PathHooks, PathRecord, PayoutQuote, Phase, Plan,
    TraceRow, TradeContext, account, kv,
};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::SimError;
use crate::fast::{
    FastPlan, FastStrategy,
    bracket_fast::{BracketContext, run_bracket_block_with_ctx},
    session_fast::{SessionContext, run_session_block_with_ctx},
};
use crate::model::ModelKind;
use crate::rng::{HonorDraws, Rng, path_seed};
use crate::stats::{Results, Summary, net_stats_impl};
use crate::strategy::StrategyConfig;
use crate::traits::{MarketModel, Strategy};

/// Paths per block. The last digits of the results depend on it.
pub const BLOCK: usize = 1000;

/// The options of a run, the same as those of `propfirm-simulator run`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimOptions {
    /// Number of paths, one purchase each. Always 1 if nothing is random: neither the model nor
    /// whether the firm pays (`payout.honor_prob`).
    pub paths: usize,
    /// Seed of the random numbers.
    pub seed: i64,
    /// Trading days to simulate in the funded account, or in a personal account.
    pub max_days: i64,
    /// Number of threads. `0` means [`default_thread_count`].
    pub threads: usize,
    /// Accounts that one trader buys from the firm, one after the other. Only used for the figures
    /// per trader, such as [`Results::ev_per_trader`]. A ban ends it earlier.
    #[serde(default = "default_accounts")]
    pub accounts: i64,
}

/// Default of [`SimOptions::accounts`].
fn default_accounts() -> i64 {
    10
}

impl Default for SimOptions {
    fn default() -> Self {
        Self {
            paths: 20_000,
            seed: 1,
            max_days: 500,
            threads: 0,
            accounts: default_accounts(),
        }
    }
}

impl SimOptions {
    /// Checks that there is something to simulate.
    pub fn validate(&self) -> Result<(), SimError> {
        if self.paths == 0 {
            return Err(SimError::Options("paths must be at least 1".to_string()));
        }
        if !(1..=kv::MAX_COUNT).contains(&self.max_days) {
            return Err(SimError::Options(format!(
                "max_days must be between 1 and {}, got {}",
                kv::MAX_COUNT,
                self.max_days
            )));
        }
        if !(1..=kv::MAX_COUNT).contains(&self.accounts) {
            return Err(SimError::Options(format!(
                "accounts must be between 1 and {}, got {}",
                kv::MAX_COUNT,
                self.accounts
            )));
        }
        Ok(())
    }
}

/// The result of a run.
#[derive(Debug, Clone)]
pub struct SimOutput {
    /// The figures for the table and the CSV file.
    pub results: Results,
    /// What each path earned ([`PathRecord::net_total`]), from the lowest to the highest value. For
    /// the order of the paths see [`simulate_raw`].
    pub nets: Vec<f64>,
    /// The sums behind the figures.
    pub summary: Summary,
}

/// The environment variable `MC_THREADS`, or else the number of hardware threads.
pub fn default_thread_count() -> usize {
    if let Ok(val) = std::env::var("MC_THREADS")
        && let Ok(n) = val.trim().parse::<usize>()
        && n >= 1
    {
        return n;
    }
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
}

fn resolved_threads(opts: SimOptions) -> usize {
    if opts.threads >= 1 {
        opts.threads
    } else {
        default_thread_count()
    }
}

/// Panics with the text of the error.
#[track_caller]
fn or_panic<T>(res: Result<T, SimError>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{e}"),
    }
}

// ---------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------

/// Runs all paths in blocks and adds the blocks up in their order.
///
/// `run_block(first, nets)` simulates the paths from `first` on, one for each entry of `nets`. The
/// returned values are in the order of the paths.
fn run_blocks<F>(
    paths: usize,
    threads: usize,
    run_block: F,
) -> Result<(Summary, Vec<f64>), SimError>
where
    F: Fn(usize, &mut [f64]) -> Summary + Sync,
{
    let nblocks = paths.div_ceil(BLOCK);
    let mut nets = vec![0.0f64; paths];
    let run_chunk = |(k, chunk): (usize, &mut [f64])| -> Summary { run_block(k * BLOCK, chunk) };

    let block_sums: Vec<Summary> = if threads <= 1 || nblocks < 2 {
        nets.chunks_mut(BLOCK).enumerate().map(run_chunk).collect()
    } else if threads == rayon::current_num_threads() {
        nets.par_chunks_mut(BLOCK)
            .enumerate()
            .map(run_chunk)
            .collect()
    } else {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads.min(nblocks))
            .build()
            .map_err(|e| SimError::Threads(e.to_string()))?;
        pool.install(|| {
            nets.par_chunks_mut(BLOCK)
                .enumerate()
                .map(run_chunk)
                .collect()
        })
    };

    let mut total = Summary::default();
    for block in &block_sums {
        total.merge(block);
    }
    Ok((total, nets))
}

/// Computes the final figures and sorts the values of the paths.
fn finish_output(
    plan: &Plan,
    strategy_name: &str,
    opts: SimOptions,
    (summary, mut nets): (Summary, Vec<f64>),
) -> SimOutput {
    let ns = net_stats_impl(&mut nets, resolved_threads(opts) > 1);
    let results = Results::from_summary(
        &plan.id,
        strategy_name,
        nets.len(),
        opts.seed,
        plan.complete,
        &plan.assumed,
        &summary,
        &ns,
    )
    .with_trader(
        &summary,
        // Nobody has to buy a personal account again.
        if plan.is_personal() { 1 } else { opts.accounts },
        (plan.funded_phase()).is_some_and(|ph| ph.pay.denial_bans),
    );
    SimOutput {
        results,
        nets,
        summary,
    }
}

// ---------------------------------------------------------------------------
// Generic engine
// ---------------------------------------------------------------------------

/// Checks everything except the options, and returns the costs and limits of the strategy.
fn check_generic<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    max_days: i64,
) -> Result<ExecutionConfig, SimError> {
    plan.validate(&plan.id)?;
    strategy.preflight().map_err(SimError::Strategy)?;
    let cfg = strategy.execution_config(max_days);
    cfg.validate().map_err(SimError::Strategy)?;
    model.preflight().map_err(SimError::Model)?;
    Ok(cfg)
}

/// Runs one path. The input is already checked.
#[allow(clippy::too_many_arguments)]
fn run_path_checked<S: Strategy, M: MarketModel>(
    plan: &Plan,
    cfg: &ExecutionConfig,
    strategy: &S,
    model: &M,
    seed: u64,
    path_idx: usize,
    trace_rows: Option<&mut Vec<TraceRow>>,
) -> PathRecord {
    /// Connects the strategy and the model to the account.
    struct Driver<'a, S: Strategy, M: MarketModel> {
        strategy: &'a S,
        model: &'a M,
        rng: Rng,
        pseed: u64,
        model_cap: i64,
        strat_state: S::State,
        model_state: M::State,
        honor: HonorDraws,
    }

    impl<S: Strategy, M: MarketModel> PathHooks for Driver<'_, S, M> {
        #[inline]
        fn decide_entry(&mut self, account: &Account, phase: &Phase) -> EntryDecision {
            let exhausted = self
                .model
                .is_exhausted(account.rt.day_idx, &self.model_state);
            let decision = self.strategy.on_entry(
                account,
                phase,
                self.model_cap,
                exhausted,
                &mut self.strat_state,
            );
            // The limits of the model hold whatever the strategy asks for.
            match decision {
                EntryDecision::Trade(_) if exhausted => {
                    if account.entries == 0 {
                        EntryDecision::EndPath
                    } else {
                        EntryDecision::StopDay
                    }
                }
                EntryDecision::Trade(_) if account.entries >= self.model_cap => {
                    EntryDecision::StopDay
                }
                EntryDecision::Trade(want) => EntryDecision::Trade(self.model.scale_size(
                    want,
                    account,
                    self.pseed,
                    &mut self.model_state,
                )),
                other => other,
            }
        }

        #[inline]
        fn play_trade(&mut self, ctx: &mut TradeContext<'_>) {
            self.model
                .play_trade(ctx, &mut self.rng, self.pseed, &mut self.model_state);
        }

        #[inline]
        fn accept_payout(&mut self, account: &Account, quote: &PayoutQuote) -> bool {
            self.strategy
                .on_payout(account, quote, &mut self.strat_state)
        }

        #[inline]
        fn honor_draw(&mut self) -> f64 {
            self.honor.next_f64()
        }
    }

    let pseed = path_seed(seed, path_idx);
    let mut driver = Driver {
        strategy,
        model,
        rng: Rng::from_seed(pseed),
        pseed,
        model_cap: model.max_entries_per_day(i64::MAX),
        strat_state: S::State::default(),
        model_state: M::State::default(),
        honor: HonorDraws::new(pseed),
    };
    account::run_path_with(plan, cfg, trace_rows, &mut driver)
}

/// All paths with the generic engine. The values are in the order of the paths.
fn simulate_with_raw<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    opts: SimOptions,
) -> Result<(Summary, Vec<f64>), SimError> {
    opts.validate()?;
    let cfg = check_generic(plan, strategy, model, opts.max_days)?;
    let honor_is_random = (plan.funded_phase()).is_some_and(|ph| ph.pay.honor_is_random());
    let paths = if model.is_deterministic() && !honor_is_random {
        1
    } else {
        opts.paths
    };
    run_blocks(
        paths,
        resolved_threads(opts),
        |first, nets_out: &mut [f64]| {
            let mut sum = Summary::default();
            for (j, slot) in nets_out.iter_mut().enumerate() {
                let rec = run_path_checked(
                    plan,
                    &cfg,
                    strategy,
                    model,
                    opts.seed as u64,
                    first + j,
                    None,
                );
                sum.add(&rec);
                *slot = rec.net_total();
            }
            sum
        },
    )
}

/// Runs only the path `path_idx`, with the generic engine. Adds one row per day to `trace_rows`.
pub fn try_run_single_path<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    seed: u64,
    path_idx: usize,
    max_days: i64,
    trace_rows: Option<&mut Vec<TraceRow>>,
) -> Result<PathRecord, SimError> {
    let cfg = check_generic(plan, strategy, model, max_days)?;
    Ok(run_path_checked(
        plan, &cfg, strategy, model, seed, path_idx, trace_rows,
    ))
}

/// Like [`try_run_single_path`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy, the model or `max_days` is invalid.
#[track_caller]
pub fn run_single_path<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    seed: u64,
    path_idx: usize,
    max_days: i64,
    trace_rows: Option<&mut Vec<TraceRow>>,
) -> PathRecord {
    or_panic(try_run_single_path(
        plan, strategy, model, seed, path_idx, max_days, trace_rows,
    ))
}

/// Simulates any strategy with any price model.
pub fn try_simulate_with<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    opts: SimOptions,
) -> Result<SimOutput, SimError> {
    let raw = simulate_with_raw(plan, strategy, model, opts)?;
    Ok(finish_output(plan, strategy.name(), opts, raw))
}

/// Like [`try_simulate_with`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy, the model or the options are invalid.
#[track_caller]
pub fn simulate_with<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    opts: SimOptions,
) -> SimOutput {
    or_panic(try_simulate_with(plan, strategy, model, opts))
}

// ---------------------------------------------------------------------------
// Built-in strategies
// ---------------------------------------------------------------------------

/// Like [`try_simulate`], but returns the sums and what each path earned, in the order of the paths.
pub fn try_simulate_raw(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
) -> Result<(Summary, Vec<f64>), SimError> {
    opts.validate()?;
    plan.validate(&plan.id)?;
    let strategy = strategy.prepared().map_err(SimError::Strategy)?;
    let fast = match strategy.mdl.kind {
        ModelKind::Bracket | ModelKind::Session => FastPlan::try_from_plan(plan)
            .zip(FastStrategy::try_from_strategy(&strategy, opts.max_days)),
        ModelKind::Script => None,
    };
    let Some((fplan, fstrat)) = fast else {
        return simulate_with_raw(plan, &strategy, &strategy.mdl, opts);
    };

    let threads = resolved_threads(opts);
    let seed = opts.seed as u64;
    // The tables are built once and shared by all threads.
    if strategy.mdl.kind == ModelKind::Bracket {
        let ctx = BracketContext::new(&fplan, &fstrat);
        run_blocks(opts.paths, threads, |first, nets: &mut [f64]| {
            run_bracket_block_with_ctx(&fplan, &fstrat, &ctx, seed, first, nets)
        })
    } else {
        let ctx = SessionContext::new(&fstrat);
        run_blocks(opts.paths, threads, |first, nets: &mut [f64]| {
            run_session_block_with_ctx(&fplan, &fstrat, &ctx, seed, first, nets)
        })
    }
}

/// Like [`try_simulate_raw`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy or the options are invalid.
#[track_caller]
pub fn simulate_raw(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
) -> (Summary, Vec<f64>) {
    or_panic(try_simulate_raw(plan, strategy, opts))
}

/// Simulates a plan with the content of a `.strategy` file.
///
/// `bracket` and `session` run on the fast engine. The generic engine is used for `script` and for
/// plans with longer lists than the fast engine can hold, see [`FastPlan::try_from_plan`].
pub fn try_simulate(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
) -> Result<SimOutput, SimError> {
    let raw = try_simulate_raw(plan, strategy, opts)?;
    Ok(finish_output(plan, &strategy.name, opts, raw))
}

/// Like [`try_simulate`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy or the options are invalid.
#[track_caller]
pub fn simulate(plan: &Plan, strategy: &StrategyConfig, opts: SimOptions) -> SimOutput {
    or_panic(try_simulate(plan, strategy, opts))
}

/// Like [`try_simulate`], but always on the generic engine. Useful to check the fast engine.
pub fn try_simulate_generic(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
) -> Result<SimOutput, SimError> {
    let strategy = strategy.prepared().map_err(SimError::Strategy)?;
    try_simulate_with(plan, &strategy, &strategy.mdl, opts)
}

/// Like [`try_simulate_generic`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy or the options are invalid.
#[track_caller]
pub fn simulate_generic(plan: &Plan, strategy: &StrategyConfig, opts: SimOptions) -> SimOutput {
    or_panic(try_simulate_generic(plan, strategy, opts))
}

/// Like [`try_simulate`], with a closure in place of the price model.
///
/// The closure plays one trade, as described at [`MarketModel`]. It gets a checked copy of the
/// strategy. The chosen model still sets the trades per day: one for `session` and `script`.
pub fn try_simulate_model<F>(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
    trade_fn: F,
) -> Result<SimOutput, SimError>
where
    F: Fn(&StrategyConfig, &mut TradeContext<'_>, &mut Rng) + Send + Sync,
{
    struct ClosureModel<'a, F> {
        strategy: &'a StrategyConfig,
        trade_fn: F,
    }
    impl<F> MarketModel for ClosureModel<'_, F>
    where
        F: Fn(&StrategyConfig, &mut TradeContext<'_>, &mut Rng) + Send + Sync,
    {
        type State = ();
        fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
            self.strategy.mdl.max_entries(strategy_max)
        }
        fn play_trade(
            &self,
            ctx: &mut TradeContext<'_>,
            rng: &mut Rng,
            _path_seed: u64,
            _state: &mut Self::State,
        ) {
            (self.trade_fn)(self.strategy, ctx, rng);
        }
    }

    let strategy = strategy.prepared().map_err(SimError::Strategy)?;
    let model = ClosureModel {
        strategy: &strategy,
        trade_fn,
    };
    try_simulate_with(plan, &strategy, &model, opts)
}

/// Like [`try_simulate_model`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy or the options are invalid.
#[track_caller]
pub fn simulate_model<F>(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
    trade_fn: F,
) -> SimOutput
where
    F: Fn(&StrategyConfig, &mut TradeContext<'_>, &mut Rng) + Send + Sync,
{
    or_panic(try_simulate_model(plan, strategy, opts, trade_fn))
}

// ---------------------------------------------------------------------------
// Firms that do not always pay
// ---------------------------------------------------------------------------

/// The figures for one value of [`propfirm_simulator_core::PayoutRule::honor_prob`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HonorPoint {
    /// Probability that the firm pays a requested payout.
    pub honor_prob: f64,
    /// The figures of the run with it.
    #[serde(flatten)]
    pub results: Results,
}

/// Runs [`try_simulate`] once for each probability that the firm pays a requested payout, in the
/// given order.
///
/// Everything else stays the same, also the prices of each path. The difference between two points
/// is therefore more precise than between two unrelated runs, above all for similar probabilities.
pub fn try_sweep_honor(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
    honor_probs: &[f64],
) -> Result<Vec<HonorPoint>, SimError> {
    if honor_probs.is_empty() {
        return Err(SimError::Options("no honor_prob to simulate".to_string()));
    }
    if plan.is_personal() {
        return Err(SimError::Options(
            "a personal account has no payouts that a firm could deny".to_string(),
        ));
    }
    // All plans are checked first, so that a bad value does not show up after a long run.
    let mut plans = Vec::with_capacity(honor_probs.len());
    for &honor_prob in honor_probs {
        let mut plan = plan.clone();
        if let Some(funded) = plan.phases.last_mut() {
            funded.pay.honor_prob = honor_prob;
        }
        plan.validate(&plan.id)?;
        plans.push(plan);
    }
    (plans.iter().zip(honor_probs))
        .map(|(plan, &honor_prob)| {
            Ok(HonorPoint {
                honor_prob,
                results: try_simulate(plan, strategy, opts)?.results,
            })
        })
        .collect()
}

/// Like [`try_sweep_honor`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy, the options or a probability are invalid.
#[track_caller]
pub fn sweep_honor(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
    honor_probs: &[f64],
) -> Vec<HonorPoint> {
    or_panic(try_sweep_honor(plan, strategy, opts, honor_probs))
}

// ---------------------------------------------------------------------------
// Tracing
// ---------------------------------------------------------------------------

/// Runs one path and returns every day of it.
///
/// It is path 0 of [`simulate_generic`]. With a random model it is not one of the paths of
/// [`simulate`], which uses the random numbers differently.
pub fn try_trace_path(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
) -> Result<(Vec<TraceRow>, PathRecord), SimError> {
    let strategy = strategy.prepared().map_err(SimError::Strategy)?;
    try_trace_path_with(plan, &strategy, &strategy.mdl, opts, 0)
}

/// Like [`try_trace_path`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy or the options are invalid.
#[track_caller]
pub fn trace_path(
    plan: &Plan,
    strategy: &StrategyConfig,
    opts: SimOptions,
) -> (Vec<TraceRow>, PathRecord) {
    or_panic(try_trace_path(plan, strategy, opts))
}

/// Runs the path `path_idx` with any strategy and price model, and returns every day of it.
pub fn try_trace_path_with<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    opts: SimOptions,
    path_idx: usize,
) -> Result<(Vec<TraceRow>, PathRecord), SimError> {
    opts.validate()?;
    let cfg = check_generic(plan, strategy, model, opts.max_days)?;
    let mut rows = Vec::new();
    let rec = run_path_checked(
        plan,
        &cfg,
        strategy,
        model,
        opts.seed as u64,
        path_idx,
        Some(&mut rows),
    );
    Ok((rows, rec))
}

/// Like [`try_trace_path_with`], for input that is known to be valid.
///
/// # Panics
/// Panics if the plan, the strategy, the model or the options are invalid.
#[track_caller]
pub fn trace_path_with<S: Strategy, M: MarketModel>(
    plan: &Plan,
    strategy: &S,
    model: &M,
    opts: SimOptions,
    path_idx: usize,
) -> (Vec<TraceRow>, PathRecord) {
    or_panic(try_trace_path_with(plan, strategy, model, opts, path_idx))
}
