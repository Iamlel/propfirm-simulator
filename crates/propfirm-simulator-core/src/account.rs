//! Runs trades, days and whole paths, and applies the rules in a fixed order.
//!
//! - [`TradeContext`] is what a price model sees of one trade. Every price step goes through it.
//! - [`run_path_with`] plays a path from the purchase to its end. [`PathHooks`] supplies the
//!   decisions of the strategy and the price moves.
//!
//! The rules hold whatever a strategy or a model does:
//!
//! - After a breach or a daily loss limit the day is over. [`PathHooks::decide_entry`] is not asked
//!   again before the next day.
//! - [`EntryDecision::EndPath`] after a trade ends the path only when the day is booked. A breach
//!   stays a breach.
//! - A trade settles once. A model can read the account but not change it, and steps after the
//!   settlement have no effect.
//!
//! Formulas: Section 4 of `docs/rule_math.tex`.

use std::ops::Deref;

use serde::{Deserialize, Serialize};

use crate::kv;
use crate::payout::PayoutQuote;
use crate::plan::{Phase, PhaseKind, Plan};
use crate::sizing::ScalingOverride;
use crate::state::Account;
use crate::trace::TraceRow;

/// Why a path ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// The account was lost: drawdown floor or hard daily loss limit.
    #[default]
    Breach = 0,
    /// A day of the evaluation was too large (`cons_action = fail`).
    Blocked = 1,
    /// The evaluation ran out of time (`max_days`).
    Timeout = 2,
    /// The funded account had its last payout (`payout.max_count`).
    Graduated = 3,
    /// The simulation stopped: end of the simulated funded days, the trader gave up the evaluation
    /// (`eval_give_up_days`), or the script or tape ended.
    Horizon = 4,
    /// The firm refused a payout and closed the account (`payout.honor_prob`).
    Denied = 5,
}

impl EndReason {
    /// Number of reasons.
    pub const COUNT: usize = 6;

    /// Name of the reason, as in the CSV columns `frac_<name>`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Breach => "breach",
            Self::Blocked => "blocked",
            Self::Timeout => "timeout",
            Self::Graduated => "graduated",
            Self::Horizon => "horizon",
            Self::Denied => "denied",
        }
    }

    /// Position in arrays with one entry per reason.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// What a strategy wants to do next today.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EntryDecision {
    /// Trade this many mini contracts. The limits of the plan still apply.
    Trade(f64),
    /// No more trades today.
    StopDay,
    /// There is no more data: end the path with [`EndReason::Horizon`].
    ///
    /// After a trade the day is booked first. Whatever happens on it (a breach, a pass, a payout)
    /// counts.
    EndPath,
}

/// Costs, horizons and limits that a strategy brings with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionConfig {
    /// Dollars per tick of one mini contract.
    pub tick_value: f64,
    /// Commission in dollars for one contract, entry and exit together.
    pub cost_rt: f64,
    /// Slippage in ticks per contract and side. A trade pays it twice.
    pub slip_ticks: f64,
    /// Trading days after which the trader gives up an evaluation.
    pub eval_give_up_days: i64,
    /// Dollars to leave above the drawdown floor after a payout.
    pub payout_keep: f64,
    /// Trading days simulated in the funded account.
    pub max_days: i64,
    /// Contract limit of the traded product.
    #[serde(default)]
    pub scaling_override: ScalingOverride,
}

impl Default for ExecutionConfig {
    fn default() -> Self {
        Self {
            tick_value: 5.0,
            cost_rt: 0.0,
            slip_ticks: 0.0,
            eval_give_up_days: 250,
            payout_keep: 0.0,
            max_days: 500,
            scaling_override: ScalingOverride::None,
        }
    }
}

impl ExecutionConfig {
    /// Checks that every value is in its range.
    pub fn validate(&self) -> Result<(), String> {
        kv::check_positive("tick_value", self.tick_value)?;
        kv::check_non_negative("cost_rt", self.cost_rt)?;
        kv::check_non_negative("slip_ticks", self.slip_ticks)?;
        kv::check_non_negative("payout_keep", self.payout_keep)?;
        if self.eval_give_up_days < 1 {
            return Err(format!(
                "eval_give_up_days must be at least 1, got {}",
                self.eval_give_up_days
            ));
        }
        if self.max_days < 1 {
            return Err(format!(
                "max_days must be at least 1, got {}",
                self.max_days
            ));
        }
        self.scaling_override.validate()
    }

    /// Commission and slippage of one contract, charged at the entry.
    #[inline]
    pub fn cost_per_contract(&self) -> f64 {
        self.cost_rt + 2.0 * self.slip_ticks * self.tick_value
    }
}

/// Result of one path: one purchase from the first day to its end.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PathRecord {
    /// The funded account was reached. Always `true` for plans without an evaluation.
    /// A personal account counts as the funded account here and in the fields below.
    pub passed: bool,
    /// Trading days in evaluations.
    pub t_eval: i64,
    /// Trading days in the funded account.
    pub t_funded: i64,
    /// Number of payouts.
    pub payouts: i64,
    /// Money withdrawn, before the profit split.
    pub gross: f64,
    /// Money the trader got, after the profit split and payout fees. In a personal account it is the
    /// final balance, also if that is negative.
    pub net: f64,
    /// Money the trader paid to the firm: evaluation, activation and monthly fees.
    pub fees: f64,
    /// Final balance of the funded account (`0.0` if there was none).
    pub x_end: f64,
    /// Commissions and slippage in the funded account.
    pub cost_funded: f64,
    /// Trading days in the funded account up to the first payout, that day included (`0` if there
    /// was none).
    pub first_pay_funded: i64,
    /// Trading days in evaluations of a path that had a payout (`0` if there was none).
    pub first_pay_eval: i64,
    /// Profit lost to the daily profit cap in the funded account.
    pub forfeit_funded: f64,
    /// Sum of `fill - mark` over trades of the funded account that did not fill at the simulated
    /// price. See [`TradeContext::step_fill`].
    #[serde(default)]
    pub fill_adj_funded: f64,
    /// Why the path ended.
    pub reason: EndReason,
}

impl PathRecord {
    /// What the purchase earned the trader: payouts minus fees.
    #[inline]
    pub fn net_total(&self) -> f64 {
        self.net - self.fees
    }
}

/// What a model can read about its trade.
///
/// [`TradeContext`] dereferences to this view, so models write `ctx.account.x` or `ctx.scale`. The
/// view is read-only: the account only changes through [`TradeContext::step`] and its variants.
pub struct TradeView<'a> {
    /// Rules of the current phase.
    pub phase: &'a Phase,
    /// The account. The entry costs of the trade are already paid.
    pub account: &'a mut Account,
    /// Position in mini contracts, after all limits.
    pub contracts: f64,
    /// Dollars per tick for the whole position (`contracts * tick_value`).
    pub scale: f64,
    /// Dollars per tick of one mini contract.
    pub tick_value: f64,
}

/// One open trade.
///
/// A price model reports every new price with [`Self::step`] until it returns `true`. Each step is
/// checked in this order:
///
/// 1. A new high raises a floor that trails intraday.
/// 2. The drawdown floor, if it is tested intraday.
/// 3. The daily loss limit.
/// 4. The exit that the model asked for.
///
/// A trade ends at the price of the step, also when that lies beyond the limit that was hit.
///
/// Models cannot write to the account:
///
/// ```compile_fail
/// fn cheat(ctx: &mut propfirm_simulator_core::TradeContext<'_>) {
///     ctx.account.x += 1_000.0;
/// }
/// ```
pub struct TradeContext<'a> {
    view: TradeView<'a>,
    // What `step_equity` needs, computed once per trade.
    intraday_trail: bool,
    intraday_breach: bool,
    gross_trail: bool,
    floor_cap: f64,
    floor_dd: f64,
    floor_min: f64,
    /// Equity at or below this breaches the floor. It moves with an intraday trailing floor.
    breach_limit: f64,
    /// Equity at or below this hits the daily loss limit.
    dll_limit: f64,
}

impl<'a> Deref for TradeContext<'a> {
    type Target = TradeView<'a>;

    #[inline(always)]
    fn deref(&self) -> &TradeView<'a> {
        &self.view
    }
}

impl<'a> TradeContext<'a> {
    #[inline]
    fn new(phase: &'a Phase, account: &'a mut Account, contracts: f64, tick_value: f64) -> Self {
        let intraday_trail = phase.floor.ref_kind == crate::ddfloor::DdRef::Intraday;
        let intraday_breach = phase.floor.breach == crate::ddfloor::BreachTiming::Intraday;
        let floor_cap = phase.floor.cap.unwrap_or(f64::INFINITY);
        let floor_dd = phase.floor.dd;
        let floor_min = account.f_min;
        let cur_floor = phase.floor.level(account);
        let breach_limit = if intraday_breach {
            cur_floor + crate::kv::TOL
        } else {
            f64::NEG_INFINITY
        };
        let dll_limit = if phase.daily.dll > 0.0 {
            account.x_day - phase.daily.dll + crate::kv::TOL
        } else {
            f64::NEG_INFINITY
        };
        Self {
            view: TradeView {
                phase,
                account,
                contracts,
                scale: contracts * tick_value,
                tick_value,
            },
            intraday_trail,
            intraday_breach,
            gross_trail: phase.floor.gross,
            floor_cap,
            floor_dd,
            floor_min,
            breach_limit,
            dll_limit,
        }
    }

    /// The current drawdown floor.
    #[inline]
    pub fn floor_level(&self) -> f64 {
        self.view.phase.floor.level(self.view.account)
    }

    /// Whether the trade is settled. Further steps then have no effect.
    #[inline(always)]
    pub fn is_settled(&self) -> bool {
        self.view.account.trade_ended
    }

    /// One fair coin flip. The path keeps unused random bits across trades and days, and `refill`
    /// is only called for 64 new ones when they run out.
    #[inline(always)]
    pub fn next_coin(&mut self, refill: impl FnOnce() -> u64) -> bool {
        let rt = &mut self.view.account.rt;
        if rt.nbits == 0 {
            rt.bits = refill();
            rt.nbits = 64;
        }
        let heads = (rt.bits & 1) == 1;
        rt.bits >>= 1;
        rt.nbits -= 1;
        heads
    }

    /// Reports a price `z_ticks` ticks away from the entry, positive in favor of the trade. With
    /// `model_exit` the trade ends here if no rule ends it first.
    ///
    /// Returns `true` when the trade has ended. The model then has to return.
    #[inline(always)]
    pub fn step(&mut self, z_ticks: f64, model_exit: bool) -> bool {
        let equity = self.view.account.x + self.view.scale * z_ticks;
        self.step_equity(equity, model_exit)
    }

    /// Ends the trade at `fill_ticks` although the simulated price was at `mark_ticks`.
    ///
    /// This is for a stop or limit order that is assumed to fill at its level. The account settles
    /// at the fill. The difference goes to [`Account::fill_adj`], so that the fair-game check can
    /// tell the value of that assumption from an error in the accounting.
    #[inline]
    pub fn step_fill(&mut self, fill_ticks: f64, mark_ticks: f64) -> bool {
        let x = self.view.account.x;
        let scale = self.view.scale;
        self.step_fill_equity(x + scale * fill_ticks, x + scale * mark_ticks)
    }

    /// Like [`Self::step_fill`], with both prices as the equity of the account in dollars.
    #[inline]
    pub fn step_fill_equity(&mut self, fill: f64, mark: f64) -> bool {
        if !self.is_settled() {
            self.view.account.fill_adj += fill - mark;
        }
        self.step_equity(fill, true)
    }

    /// Like [`Self::step`], with the price as the equity of the account in dollars.
    ///
    /// # Panics
    /// Panics if the equity is not a finite number.
    #[inline(always)]
    pub fn step_equity(&mut self, equity: f64, model_exit: bool) -> bool {
        if self.view.account.trade_ended {
            return true;
        }
        assert_finite(equity);
        // 1: a new high raises an intraday trailing floor
        if self.intraday_trail {
            let account = &mut *self.view.account;
            let reference = if self.gross_trail {
                equity + account.wd
            } else {
                equity
            };
            if reference > account.m {
                account.m = reference;
                if self.intraday_breach {
                    let mut f = reference - self.floor_dd;
                    if f > self.floor_cap {
                        f = self.floor_cap;
                    }
                    if f < self.floor_min {
                        f = self.floor_min;
                    }
                    self.breach_limit = f + crate::kv::TOL;
                }
            }
        }
        // 2: drawdown floor
        if equity <= self.breach_limit {
            self.settle(equity);
            self.view.account.failed = true;
            return true;
        }
        // 3: daily loss limit. The first comparison sorts out most steps. The rule itself decides,
        // because its rounding can differ in the last digit.
        if equity <= self.dll_limit + 1.0e-6
            && self
                .view
                .phase
                .daily
                .on_trade_step(self.view.account, equity)
        {
            self.settle(equity);
            return true;
        }
        // 4: model exit
        if model_exit {
            self.settle(equity);
            return true;
        }
        false
    }

    /// Books the result of the trade.
    #[inline(always)]
    fn settle(&mut self, equity: f64) {
        self.view.account.x = equity;
        self.view.account.trade_ended = true;
    }
}

/// Reports a broken price at once. Later it would look like a valid result: a peak at infinity
/// breaches every trailing floor.
#[inline(always)]
fn assert_finite(equity: f64) {
    assert!(
        equity.is_finite(),
        "trade model produced a non-finite equity ({equity})"
    );
}

/// Runs one trade of `nc` contracts.
///
/// The costs are paid first. If they already breach the floor, the account is lost and `play_trade`
/// is not called.
pub fn run_trade<F>(
    phase: &Phase,
    cfg: &ExecutionConfig,
    account: &mut Account,
    nc: f64,
    mut play_trade: F,
) where
    F: FnMut(&mut TradeContext<'_>),
{
    let entry_cost = nc * cfg.cost_per_contract();
    account.x -= entry_cost;
    account.cost += entry_cost;
    if entry_cost > 0.0 && phase.floor.breached_on_step(account, account.x) {
        account.failed = true;
        account.trade_ended = true;
        return;
    }
    account.trade_ended = false;
    let mut ctx = TradeContext::new(phase, account, nc, cfg.tick_value);
    play_trade(&mut ctx);
    assert!(
        ctx.is_settled(),
        "trade model returned without TradeContext::step returning true"
    );
}

/// How a day ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DayOutcome {
    /// The phase goes on.
    Continue,
    /// The evaluation is passed.
    Passed,
    /// There was no more data and no trade, so the day does not count.
    PathEnds,
    /// The path is over.
    Ended(EndReason),
}

/// The decisions and price moves of one path.
///
/// `propfirm-simulator-mc` implements this for every pair of a strategy and a market model. Use it directly to
/// run the rules without a simulation, or see [`run_path`] for a version with closures.
pub trait PathHooks {
    /// Asks for the next trade of the day.
    ///
    /// A size that is zero, negative or not a number means no trade and ends the day.
    fn decide_entry(&mut self, account: &Account, phase: &Phase) -> EntryDecision;

    /// Plays one trade: calls [`TradeContext::step`] for every price until it returns `true`.
    fn play_trade(&mut self, ctx: &mut TradeContext<'_>);

    /// Asks whether to take a payout that is possible today.
    fn accept_payout(&mut self, account: &Account, quote: &PayoutQuote) -> bool;

    /// A uniform random number in `[0, 1)`. The firm pays the requested payout if it is below
    /// [`crate::PayoutRule::honor_prob`].
    ///
    /// Only called for a probability between 0 and 1, once per request. Take it from other random
    /// numbers than the prices, so that two probabilities are compared on the same prices.
    fn honor_draw(&mut self) -> f64;
}

/// Runs one trading day.
#[allow(clippy::too_many_arguments)]
fn run_day<H: PathHooks>(
    phase: &Phase,
    cfg: &ExecutionConfig,
    account: &mut Account,
    rec: &mut PathRecord,
    tracing: bool,
    event_out: &mut String,
    day_pnl_out: &mut f64,
    end_requested: &mut bool,
    hooks: &mut H,
) -> DayOutcome {
    if tracing {
        event_out.clear();
    }
    account.start_day();

    // Trades. This loop, not the hook, decides that a day is over after a breach or a daily loss
    // limit.
    while !account.failed && !account.dll_hit {
        match hooks.decide_entry(account, phase) {
            EntryDecision::EndPath => {
                if account.entries == 0 {
                    return DayOutcome::PathEnds;
                }
                *end_requested = true;
                break;
            }
            EntryDecision::StopDay => break,
            EntryDecision::Trade(want) => {
                if want.is_nan() || want <= 0.0 {
                    break;
                }
                let nc = if phase.is_personal() {
                    // The limit for a product is a rule of the firm too.
                    phase.sizing.contracts_for_entry(account.x_day, want)
                } else {
                    phase.sizing.contracts_for_entry_with_override(
                        phase.is_eval(),
                        account.x_day,
                        want,
                        &cfg.scaling_override,
                    )
                };
                if nc <= 0.0 {
                    break;
                }
                account.entries += 1;
                run_trade(phase, cfg, account, nc, |ctx| hooks.play_trade(ctx));
            }
        }
    }

    // End of the day
    let traded = account.entries > 0;
    let mut d = account.x - account.x_day;
    // 1: daily profit cap
    phase.daily.on_day_end(account, &mut d);
    // 2: drawdown floor tested at the close, before the day raises it
    if phase.floor.breached_at_day_end(account) {
        account.failed = true;
    }
    // 3: trailing peak
    phase.floor.on_day_end(account);
    // 4: counters of the payout window
    let q = match phase.kind {
        PhaseKind::Eval => phase.gate.win_day_min(),
        PhaseKind::Funded => phase.pay.win_day_min(),
        // The payout rules of a personal account are not checked, so nothing may read them.
        PhaseKind::Personal => 0.0,
    };
    *day_pnl_out = d;
    account.record_day(traded, d, q);
    // 5: day counters
    account.t += 1;
    account.rt.day_idx += 1;

    // 6: breach
    if account.failed {
        if tracing {
            event_out.push_str("breach");
        }
        return DayOutcome::Ended(EndReason::Breach);
    }

    if phase.is_eval() {
        // 7: a day too large for `cons_action = fail`
        if phase.gate.blocked(d) {
            if tracing {
                event_out.push_str("blocked");
            }
            return DayOutcome::Ended(EndReason::Blocked);
        }
        // 8: passed
        if phase.gate.passed(account) {
            if tracing {
                event_out.push_str("passed");
            }
            return DayOutcome::Passed;
        }
        // 9: out of time, or given up
        if phase.gate.timed_out(account) {
            if tracing {
                event_out.push_str("timeout");
            }
            return DayOutcome::Ended(EndReason::Timeout);
        }
        if account.t >= cfg.eval_give_up_days {
            if tracing {
                event_out.push_str("gave up");
            }
            return DayOutcome::Ended(EndReason::Horizon);
        }
        return DayOutcome::Continue;
    }

    // 10: payout. A personal account has none, its balance is settled at the end of the path.
    let quote = phase.is_funded().then(|| {
        let f = phase.floor.level(account);
        phase.pay.quote(account, f, cfg.payout_keep)
    });
    if let Some(quote) = quote.filter(|q| q.ok)
        && hooks.accept_payout(account, &quote)
    {
        if !phase.pay.honors(|| hooks.honor_draw()) {
            if tracing {
                event_out.push_str("denied");
            }
            return DayOutcome::Ended(EndReason::Denied);
        }
        let net = phase.pay.execute(account, quote.amount);
        phase.floor.after_payout(account, phase.pay.floor_after());
        account.reset_window();
        if rec.payouts == 0 {
            rec.first_pay_funded = account.t;
            rec.first_pay_eval = rec.t_eval;
        }
        rec.payouts += 1;
        rec.gross += quote.amount;
        rec.net += net;
        if tracing {
            use std::fmt::Write;
            let _ = write!(event_out, "payout {net}");
        }
        if phase.pay.graduated(account) {
            return DayOutcome::Ended(EndReason::Graduated);
        }
    }

    if account.t >= cfg.max_days {
        return DayOutcome::Ended(EndReason::Horizon);
    }
    DayOutcome::Continue
}

/// Runs one path through all phases of `plan`, from the purchase to its end.
///
/// With `trace_rows`, one [`TraceRow`] per trading day is added to it. The plan and `cfg` are not
/// checked here, see [`Plan::validate`] and [`ExecutionConfig::validate`].
pub fn run_path_with<H: PathHooks>(
    plan: &Plan,
    cfg: &ExecutionConfig,
    mut trace_rows: Option<&mut Vec<TraceRow>>,
    hooks: &mut H,
) -> PathRecord {
    let mut account = Account::default();
    let mut rec = PathRecord::default();
    let mut event_buf = String::new();
    let mut day_pnl = 0.0;
    let mut pi = 0usize;
    let mut act_fee = 0.0;
    let mut reason = EndReason::Horizon;
    let mut end_requested = false;
    let tracing = trace_rows.is_some();

    while pi < plan.phases.len() {
        let ph = &plan.phases[pi];
        account.start_phase();
        if !ph.is_eval() {
            rec.passed = true;
        }

        let outcome = loop {
            // The hook asked for the end of the path during the last day. That day is booked now,
            // and may have passed the evaluation.
            if end_requested {
                break DayOutcome::Ended(EndReason::Horizon);
            }
            let out = run_day(
                ph,
                cfg,
                &mut account,
                &mut rec,
                tracing,
                &mut event_buf,
                &mut day_pnl,
                &mut end_requested,
                hooks,
            );
            if out == DayOutcome::PathEnds {
                break DayOutcome::Ended(EndReason::Horizon);
            }
            if let Some(rows) = trace_rows.as_deref_mut() {
                rows.push(TraceRow {
                    day: account.rt.day_idx,
                    phase: pi + 1,
                    x: account.x,
                    m: account.m,
                    f: ph.floor.level(&account),
                    d: day_pnl,
                    b: account.b,
                    p: account.p,
                    n: account.n,
                    w: account.w,
                    k: account.k,
                    event: event_buf.clone(),
                });
            }
            if out != DayOutcome::Continue {
                break out;
            }
        };

        if ph.is_eval() {
            rec.t_eval += account.t;
        } else {
            rec.t_funded += account.t;
            rec.x_end = account.x;
            rec.cost_funded = account.cost;
            rec.forfeit_funded = account.forfeit;
            rec.fill_adj_funded = account.fill_adj;
        }
        if ph.is_personal() {
            rec.net = account.x;
        }

        match outcome {
            DayOutcome::Passed => {
                pi += 1;
                if pi < plan.phases.len()
                    && plan.phases[pi].is_funded()
                    && plan.phases[pi - 1].is_eval()
                {
                    act_fee += plan.fees.activation();
                }
            }
            DayOutcome::Ended(r) => {
                reason = r;
                break;
            }
            DayOutcome::Continue | DayOutcome::PathEnds => unreachable!(),
        }
    }

    rec.reason = reason;
    rec.fees = plan.fees.evaluation(rec.t_eval, plan.has_eval_phase())
        + act_fee
        + plan.fees.funded(rec.t_funded, rec.passed);
    rec
}

/// [`run_path_with`] for hooks written as closures.
///
/// # Panics
/// Panics if `payout.honor_prob` is between 0 and 1. The closures bring no random numbers to decide
/// it, so implement [`PathHooks`] for such a plan.
pub fn run_path<FT, FE, FP>(
    plan: &Plan,
    cfg: &ExecutionConfig,
    trace_rows: Option<&mut Vec<TraceRow>>,
    play_trade: FT,
    decide_entry: FE,
    accept_payout: FP,
) -> PathRecord
where
    FT: FnMut(&mut TradeContext<'_>),
    FE: FnMut(&Account, &Phase) -> EntryDecision,
    FP: FnMut(&Account, &PayoutQuote) -> bool,
{
    struct ClosureHooks<FT, FE, FP> {
        play_trade: FT,
        decide_entry: FE,
        accept_payout: FP,
    }
    impl<FT, FE, FP> PathHooks for ClosureHooks<FT, FE, FP>
    where
        FT: FnMut(&mut TradeContext<'_>),
        FE: FnMut(&Account, &Phase) -> EntryDecision,
        FP: FnMut(&Account, &PayoutQuote) -> bool,
    {
        #[inline]
        fn decide_entry(&mut self, account: &Account, phase: &Phase) -> EntryDecision {
            (self.decide_entry)(account, phase)
        }
        #[inline]
        fn play_trade(&mut self, ctx: &mut TradeContext<'_>) {
            (self.play_trade)(ctx);
        }
        #[inline]
        fn accept_payout(&mut self, account: &Account, quote: &PayoutQuote) -> bool {
            (self.accept_payout)(account, quote)
        }
        fn honor_draw(&mut self) -> f64 {
            unreachable!("checked before the path starts")
        }
    }
    // Checked first, so that it does not depend on whether the path gets to a payout.
    assert!(
        !plan
            .funded_phase()
            .is_some_and(|ph| ph.pay.honor_is_random()),
        "run_path cannot draw random numbers for payout.honor_prob, use run_path_with"
    );
    let mut hooks = ClosureHooks {
        play_trade,
        decide_entry,
        accept_payout,
    };
    run_path_with(plan, cfg, trace_rows, &mut hooks)
}
