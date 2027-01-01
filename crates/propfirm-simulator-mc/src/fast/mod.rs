//! The fast engine for `bracket` and `session`.
//!
//! It simulates the same distribution as the generic engine, not an approximation of it. The speed
//! comes from two things:
//!
//! - **Fewer random numbers.** [`bracket_fast`] draws the end of a trade, of several days or of a
//!   whole evaluation at once. [`session_fast`] draws the end of a session first and looks at the
//!   steps only when they could have touched a limit.
//! - **Simpler data.** [`FastPlan`], [`FastStrategy`] and [`FastAccount`] hold the same values as
//!   the types of `propfirm-simulator-core` in arrays of a fixed size.
//!
//! The rules at the end of the day are therefore written twice: [`end_of_day`] here and
//! [`propfirm_simulator_core::account`] there. Tests compare both, also with exact probabilities.
//!
//! Section 9 of `docs/rule_math.tex` proves that the shortcuts do not change the distribution.

pub mod bracket_fast;
pub mod corridor;
pub mod session_fast;
pub mod zig_table;

/// The smaller number. Faster than `f64::min`, because it does not care about NaN.
#[inline(always)]
pub fn fmin(a: f64, b: f64) -> f64 {
    debug_assert!(!a.is_nan() && !b.is_nan());
    if a < b { a } else { b }
}

/// The larger number. Faster than `f64::max`, because it does not care about NaN.
#[inline(always)]
pub fn fmax(a: f64, b: f64) -> f64 {
    debug_assert!(!a.is_nan() && !b.is_nan());
    if a > b { a } else { b }
}

use propfirm_simulator_core::{
    Billing, BreachTiming, ConsAction, ConsScope, DdRef, DllAction, EndReason, FracBase,
    PathRecord, PayoutRule, Phase, PhaseKind, Plan, ScalingOverride, ScalingRow, SplitTier, kv,
};

use crate::policy::PayoutPolicy;
use crate::rng::HonorDraws;
use crate::strategy::StrategyConfig;
use crate::traits::Strategy;

/// The rules of one [`Phase`]. Names starting with `pay_` come from [`propfirm_simulator_core::PayoutRule`].
#[derive(Debug, Clone, Copy)]
pub struct FastPhase {
    /// Whether this is an evaluation.
    pub is_eval: bool,
    /// Whether this is the trader's own account.
    pub is_personal: bool,
    /// Drawdown distance.
    pub dd: f64,
    /// What the floor follows.
    pub dd_ref: DdRef,
    /// The floor follows the balance plus withdrawals.
    pub dd_gross: bool,
    /// Highest level of the trailing floor, or infinity.
    pub floor_cap: f64,
    /// Whether there is such a level.
    pub has_floor_cap: bool,
    /// Floor of a new account. With `dd_ref = static` it only changes after a payout.
    pub static_floor: f64,
    /// When the floor is tested.
    pub breach: BreachTiming,
    /// Daily loss limit (`0.0` = none).
    pub dll: f64,
    /// What happens at the daily loss limit.
    pub dll_action: DllAction,
    /// Daily profit cap (`0.0` = none).
    pub day_profit_cap: f64,
    /// Used entries of `rows`.
    pub nrows: usize,
    /// Contract ladder.
    pub rows: [ScalingRow; 32],
    /// Micro contracts per mini contract.
    pub micro_ratio: f64,
    /// `1 / micro_ratio`, the smallest position.
    pub inv_micro_ratio: f64,
    /// Profit target.
    pub target: f64,
    /// Days with a trade needed to pass.
    pub min_days: i64,
    /// Trading days until the evaluation runs out of time (`None` = no limit).
    pub max_days_trading: Option<i64>,
    /// Consistency rule of the evaluation (`0.0` = none).
    pub consistency: f64,
    /// What happens after a day that is too large.
    pub cons_action: ConsAction,
    /// Winning days needed to pass.
    pub win_days: i64,
    /// Profit of a winning day.
    pub win_day_min: f64,
    /// Days with a trade needed for a payout.
    pub pay_min_days: i64,
    /// Winning days needed for a payout.
    pub pay_win_days: i64,
    /// Profit of a winning day.
    pub pay_win_day_min: f64,
    /// Used entries of `pay_cons`.
    pub pay_cons_len: usize,
    /// Consistency rule by payout number.
    pub pay_cons: [f64; 8],
    /// Which days and profit the consistency rule compares.
    pub pay_cons_scope: ConsScope,
    /// Balance needed for a payout.
    pub pay_buffer: f64,
    /// Whether a payout may go below the buffer.
    pub pay_buffer_withdrawable: bool,
    /// Used entries of `pay_min_profit`.
    pub pay_min_profit_len: usize,
    /// Profit needed in the payout window by payout number.
    pub pay_min_profit: [f64; 8],
    /// Largest share of the balance or profit to withdraw.
    pub pay_frac: f64,
    /// What `pay_frac` is a share of.
    pub pay_frac_base: FracBase,
    /// Smallest payout.
    pub pay_min: f64,
    /// Used entries of `pay_max`.
    pub pay_max_len: usize,
    /// Largest payout by payout number, or infinity.
    pub pay_max: [f64; 8],
    /// Share of the trader.
    pub pay_split: f64,
    /// Used entries of `pay_tiers`.
    pub pay_ntiers: usize,
    /// Share of the trader by total withdrawals.
    pub pay_tiers: [SplitTier; 8],
    /// Balance above which `pay_above_share` applies (`0.0` = off).
    pub pay_above_level: f64,
    /// Payout size from which `pay_above_share` applies (`0.0` = off).
    pub pay_above_size: f64,
    /// The second share of the trader.
    pub pay_above_share: f64,
    /// Trading days between payouts.
    pub pay_cyc_trading: i64,
    /// Number of payouts after which the account ends (`0` = no limit).
    pub pay_max_count: i64,
    /// Floor after a payout.
    pub pay_floor_after: Option<f64>,
    /// Fee per payout in dollars.
    pub pay_fee: f64,
    /// Fee per payout as a share.
    pub pay_fee_pct: f64,
    /// Limit for all withdrawals together (`0.0` = none).
    pub pay_lifetime_cap: f64,
    /// Limit for the withdrawals of a month (`0.0` = none).
    pub pay_monthly_cap: f64,
    /// Share of a later payout that has to be new profit (`0.0` = off).
    pub pay_new_profit_share: f64,
    /// Probability that the firm pays a requested payout.
    pub pay_honor_prob: f64,
    /// Below this balance no payout is possible, so most days need no further test. Minus infinity
    /// if there is no such level.
    pub quick_pay_x: f64,
    /// Whether any rule uses the largest day or the number of winning days.
    pub track_day_stats: bool,
}

impl Default for FastPhase {
    fn default() -> Self {
        Self {
            is_eval: true,
            is_personal: false,
            dd: 0.0,
            dd_ref: DdRef::Static,
            dd_gross: false,
            floor_cap: f64::INFINITY,
            has_floor_cap: false,
            static_floor: 0.0,
            breach: BreachTiming::Intraday,
            dll: 0.0,
            dll_action: DllAction::Soft,
            day_profit_cap: 0.0,
            nrows: 0,
            rows: [ScalingRow {
                profit: 0.0,
                minis: 0.0,
            }; 32],
            micro_ratio: 1.0,
            inv_micro_ratio: 1.0,
            target: 0.0,
            min_days: 0,
            max_days_trading: None,
            consistency: 0.0,
            cons_action: ConsAction::Extend,
            win_days: 0,
            win_day_min: 0.0,
            pay_min_days: 0,
            pay_win_days: 0,
            pay_win_day_min: 0.0,
            pay_cons_len: 0,
            pay_cons: [0.0; 8],
            pay_cons_scope: ConsScope::Cycle,
            pay_buffer: 0.0,
            pay_buffer_withdrawable: false,
            pay_min_profit_len: 0,
            pay_min_profit: [0.0; 8],
            pay_frac: 0.0,
            pay_frac_base: FracBase::Balance,
            pay_min: 0.0,
            pay_max_len: 0,
            pay_max: [f64::INFINITY; 8],
            pay_split: 0.0,
            pay_ntiers: 0,
            pay_tiers: [SplitTier {
                up_to: None,
                share: 0.0,
            }; 8],
            pay_above_level: 0.0,
            pay_above_size: 0.0,
            pay_above_share: 0.0,
            pay_cyc_trading: 0,
            pay_max_count: 0,
            pay_floor_after: None,
            pay_fee: 0.0,
            pay_fee_pct: 0.0,
            pay_lifetime_cap: 0.0,
            pay_monthly_cap: 0.0,
            pay_new_profit_share: 0.0,
            pay_honor_prob: 1.0,
            quick_pay_x: f64::NEG_INFINITY,
            track_day_stats: false,
        }
    }
}

/// The rules of a [`Plan`].
#[derive(Debug, Clone, Copy)]
pub struct FastPlan {
    /// Sum of the first `k` evaluation bills, for every `k` up to `fee_head_len`. Those bills can
    /// have a coupon.
    pub fee_head: [f64; 8],
    /// Number of bills before the amount stays the same.
    pub fee_head_len: i64,
    /// Amount of every later evaluation bill.
    pub fee_eval: f64,
    /// Whether the evaluation is paid once or every month.
    pub fee_billing: Billing,
    /// Fee for the funded account.
    pub fee_activation: f64,
    /// Monthly fee of the funded account.
    pub fee_funded_monthly: f64,
    /// Used entries of `phases`.
    pub nphases: usize,
    /// The phases in order.
    pub phases: [FastPhase; 4],
}

impl FastPlan {
    /// Copies the rules. `None` means that a list is too long: more than 32 rows in the contract
    /// ladder, or more than 8 entries in a list by payout number, the split tiers or the coupons. The
    /// generic engine has no such limits.
    pub fn try_from_plan(plan: &Plan) -> Option<Self> {
        if plan.phases.is_empty() || plan.phases.len() > 4 {
            return None;
        }
        let mut phases = [FastPhase::default(); 4];
        for (i, ph) in plan.phases.iter().enumerate() {
            phases[i] = FastPhase::try_from_phase(ph)?;
        }
        let mut fee_head = [0.0; 8];
        let head = plan.fees.eval_bills_before_last();
        if head >= fee_head.len() {
            return None;
        }
        for bill in 0..head {
            fee_head[bill + 1] = fee_head[bill] + plan.fees.eval_bill(bill);
        }
        Some(Self {
            fee_head,
            fee_head_len: head as i64,
            fee_eval: plan.fees.eval_bill(head),
            fee_billing: plan.fees.billing,
            fee_activation: plan.fees.activation,
            fee_funded_monthly: plan.fees.funded_monthly,
            nphases: plan.phases.len(),
            phases,
        })
    }
}

impl FastPhase {
    fn try_from_phase(ph: &Phase) -> Option<Self> {
        if ph.is_personal() {
            // The payout rules have no effect. Without a payout, no balance is too high for a
            // shortcut.
            let ph = Phase {
                kind: PhaseKind::Funded,
                pay: PayoutRule::default(),
                ..ph.clone()
            };
            return Some(Self {
                is_personal: true,
                pay_min: f64::INFINITY,
                quick_pay_x: f64::INFINITY,
                ..Self::try_from_phase(&ph)?
            });
        }
        // Without a floor, no balance is too low either.
        let dd = if ph.floor.breach == BreachTiming::Never {
            f64::INFINITY
        } else {
            ph.floor.dd
        };
        if ph.sizing.rows.len() > 32
            || ph.pay.consistency.as_slice().len() > 8
            || ph.pay.min_profit.as_slice().len() > 8
            || ph.pay.max.as_slice().len() > 8
            || ph.pay.split_tiers.len() > 8
        {
            return None;
        }
        let mut fp = Self {
            is_eval: ph.is_eval(),
            dd,
            dd_ref: ph.floor.ref_kind,
            dd_gross: ph.floor.gross,
            floor_cap: ph.floor.cap.unwrap_or(f64::INFINITY),
            has_floor_cap: ph.floor.cap.is_some(),
            static_floor: fmin(-dd, ph.floor.cap.unwrap_or(f64::INFINITY)),
            breach: ph.floor.breach,
            dll: ph.daily.dll,
            dll_action: ph.daily.action,
            day_profit_cap: ph.daily.day_profit_cap,
            nrows: ph.sizing.rows.len(),
            micro_ratio: ph.sizing.micro_ratio,
            inv_micro_ratio: 1.0 / ph.sizing.micro_ratio,
            target: ph.gate.target,
            min_days: ph.gate.min_days,
            max_days_trading: ph.gate.max_trading_days(),
            consistency: ph.gate.consistency,
            cons_action: ph.gate.cons_action,
            win_days: ph.gate.win_days,
            win_day_min: ph.gate.win_day_min,
            pay_min_days: ph.pay.min_days,
            pay_win_days: ph.pay.win_days,
            pay_win_day_min: ph.pay.win_day_min,
            pay_cons_len: ph.pay.consistency.as_slice().len(),
            pay_cons_scope: ph.pay.cons_scope,
            pay_buffer: ph.pay.buffer,
            pay_buffer_withdrawable: ph.pay.buffer_withdrawable,
            pay_min_profit_len: ph.pay.min_profit.as_slice().len(),
            pay_frac: ph.pay.frac,
            pay_frac_base: ph.pay.frac_base,
            pay_min: ph.pay.min,
            pay_max_len: ph.pay.max.as_slice().len(),
            pay_split: ph.pay.split,
            pay_ntiers: ph.pay.split_tiers.len(),
            pay_above_level: ph.pay.split_above_level,
            pay_above_size: ph.pay.split_above_size,
            pay_above_share: ph.pay.split_above,
            pay_cyc_trading: ph.pay.cycle_trading_days().unwrap_or(0),
            pay_max_count: ph.pay.max_count,
            pay_floor_after: ph.pay.floor_after,
            pay_fee: ph.pay.fee,
            pay_fee_pct: ph.pay.fee_pct,
            pay_lifetime_cap: ph.pay.lifetime_cap,
            pay_monthly_cap: ph.pay.monthly_cap,
            pay_new_profit_share: ph.pay.new_profit_share,
            pay_honor_prob: ph.pay.honor_prob,
            quick_pay_x: if !ph.is_eval()
                && ph.pay.frac_base == FracBase::Balance
                && ph.pay.frac > 0.0
                && ph.pay.frac <= 1.0
            {
                let buf_need = if ph.pay.buffer > 0.0 && !ph.pay.buffer_withdrawable {
                    ph.pay.buffer + ph.pay.min
                } else {
                    ph.pay.buffer
                };
                fmax(ph.pay.min, buf_need) - kv::TOL
            } else {
                f64::NEG_INFINITY
            },
            track_day_stats: if ph.is_eval() {
                ph.gate.consistency > 0.0 || ph.gate.win_days > 0
            } else {
                ph.pay.win_days > 0 || ph.pay.consistency.as_slice().iter().any(|&v| v != 0.0)
            },
            ..Default::default()
        };
        for (i, &r) in ph.sizing.rows.iter().enumerate() {
            fp.rows[i] = r;
        }
        for (i, &v) in ph.pay.consistency.as_slice().iter().enumerate() {
            fp.pay_cons[i] = v;
        }
        for (i, &v) in ph.pay.min_profit.as_slice().iter().enumerate() {
            fp.pay_min_profit[i] = v;
        }
        for (i, &v) in ph.pay.max.as_slice().iter().enumerate() {
            fp.pay_max[i] = v.unwrap_or(f64::INFINITY);
        }
        for (i, &t) in ph.pay.split_tiers.iter().enumerate() {
            fp.pay_tiers[i] = t;
        }
        Some(fp)
    }

    /// Same decision as [`propfirm_simulator_core::EvalGateRule::consistent`].
    #[inline(always)]
    pub fn consistent(&self, x: f64, b: f64) -> bool {
        let base = match self.cons_action {
            ConsAction::Extend => x,
            ConsAction::Fail => self.target,
        };
        self.consistency <= 0.0 || kv::le(b, self.consistency * base)
    }

    /// Whether a new high no longer moves the floor: it is static, or it has reached `floor_cap`.
    #[inline(always)]
    pub fn floor_is_fixed(&self, a: &FastAccount) -> bool {
        self.dd_ref == DdRef::Static || (self.has_floor_cap && a.m - self.dd >= self.floor_cap)
    }

    /// The current drawdown floor.
    #[inline(always)]
    pub fn floor_level(&self, a: &FastAccount) -> f64 {
        fmax(fmin(a.m - self.dd, self.floor_cap), a.f_min)
    }

    /// Contracts allowed by the ladder at the balance `x_day`.
    #[inline(always)]
    pub fn sizing_allowed(&self, x_day: f64) -> f64 {
        if self.nrows == 0 {
            return 0.0;
        }
        let mut res = self.rows[0].minis;
        if self.nrows == 1 {
            return res;
        }
        for r in &self.rows[1..self.nrows] {
            if kv::le(r.profit, x_day) {
                res = r.minis;
            } else {
                break;
            }
        }
        res
    }

    /// Position in mini contracts when the trader wants `want`, after all limits.
    #[inline(always)]
    pub fn contracts_for_entry(&self, s: &FastStrategy, x_day: f64, want: f64) -> f64 {
        let mut lim = self.sizing_allowed(x_day);
        if s.ov_kind != OvKind::None && !self.is_personal {
            let ov = s.ov_cap(self.is_eval, x_day);
            if ov < lim {
                lim = ov;
            }
        }
        let q = fmin(want, lim);
        (q * self.micro_ratio + kv::TOL).floor() / self.micro_ratio
    }
}

/// The kinds of [`ScalingOverride`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OvKind {
    /// [`ScalingOverride::None`].
    None,
    /// [`ScalingOverride::HardCap`].
    HardCap,
    /// [`ScalingOverride::GoldXfa50k`].
    GoldXfa50k,
    /// [`ScalingOverride::CustomLadder`].
    Custom,
}

/// The values of a [`StrategyConfig`]. Names starting with `br_` belong to the `bracket` model and
/// those with `se_` to `session`.
#[derive(Debug, Clone, Copy)]
pub struct FastStrategy {
    /// Dollars per tick of one mini contract.
    pub tick_value: f64,
    /// Commission and slippage of one mini contract.
    pub cost_per_c: f64,
    /// Mini contracts per trade.
    pub contracts: f64,
    /// Most trades per day.
    pub trades_per_day: i64,
    /// Daily profit that ends the day (`0.0` = off).
    pub daily_profit_stop: f64,
    /// Daily loss that ends the day (`0.0` = off).
    pub daily_loss_stop: f64,
    /// Stop trading once the evaluation can be passed.
    pub stop_at_target: bool,
    /// Size of trades that only collect trading days.
    pub coast_contracts: f64,
    /// Trading days until the trader gives up the evaluation.
    pub eval_give_up_days: i64,
    /// Only take a payout that reaches the cap.
    pub payout_max: bool,
    /// Dollars to leave above the floor after a payout.
    pub payout_keep: f64,
    /// Trading days simulated in the funded account.
    pub max_days: i64,
    /// Contract limit of the product.
    pub ov_kind: OvKind,
    /// Its value for [`OvKind::HardCap`].
    pub ov_hard_cap: f64,
    /// Used entries of `ov_rows`.
    pub ov_nrows: usize,
    /// The ladder for [`OvKind::Custom`].
    pub ov_rows: [ScalingRow; 32],
    /// Distance of the stop in steps.
    pub br_a: i64,
    /// Distance of the target in steps.
    pub br_c: i64,
    /// Size of a step in ticks.
    pub br_step_ticks: f64,
    /// Probability of a step up.
    pub br_u: f64,
    /// Probability of reaching the target before the stop.
    pub br_p_nom: f64,
    /// Probability of trading in the direction of the drift.
    pub se_p_correct: f64,
    /// Drift per step in ticks.
    pub se_drift_step: f64,
    /// Standard deviation of a step in ticks.
    pub se_vol_dt: f64,
    /// Distance of the stop in ticks (`0.0` = none).
    pub se_stop_ticks: f64,
    /// Steps per session.
    pub se_steps: i64,
}

impl FastStrategy {
    /// Copies the values of a prepared strategy. `None` means that the ladder of the product has more
    /// than 32 rows.
    pub fn try_from_strategy(s: &StrategyConfig, max_days: i64) -> Option<Self> {
        let mut fs = Self {
            tick_value: s.tick_value,
            cost_per_c: s.execution_config(max_days).cost_per_contract(),
            contracts: s.pol.contracts,
            trades_per_day: s.pol.trades_per_day,
            daily_profit_stop: s.pol.daily_profit_stop,
            daily_loss_stop: s.pol.daily_loss_stop,
            stop_at_target: s.pol.stop_at_target,
            coast_contracts: s.pol.coast_contracts,
            eval_give_up_days: s.pol.eval_give_up_days,
            payout_max: s.pol.payout_policy == PayoutPolicy::Max,
            payout_keep: s.pol.payout_keep,
            max_days,
            ov_kind: OvKind::None,
            ov_hard_cap: 0.0,
            ov_nrows: 0,
            ov_rows: [ScalingRow {
                profit: 0.0,
                minis: 0.0,
            }; 32],
            br_a: s.mdl.br.a,
            br_c: s.mdl.br.c,
            br_step_ticks: s.mdl.br.step_ticks,
            br_u: s.mdl.br.u,
            br_p_nom: s.mdl.br.p_win_nominal,
            se_p_correct: s.mdl.se.p_correct,
            se_drift_step: s.mdl.se.drift_ticks_per_hour * s.mdl.se.dt,
            se_vol_dt: s.mdl.se.vol_dt,
            se_stop_ticks: s.mdl.stop_ticks,
            se_steps: s.mdl.se.steps,
        };
        match &s.scaling_override {
            ScalingOverride::None => {}
            ScalingOverride::HardCap { max_contracts } => {
                fs.ov_kind = OvKind::HardCap;
                fs.ov_hard_cap = *max_contracts;
            }
            ScalingOverride::GoldXfa50k => {
                fs.ov_kind = OvKind::GoldXfa50k;
            }
            ScalingOverride::CustomLadder { rows } => {
                if rows.len() > 32 {
                    return None;
                }
                fs.ov_kind = OvKind::Custom;
                fs.ov_nrows = rows.len();
                for (i, &r) in rows.iter().enumerate() {
                    fs.ov_rows[i] = r;
                }
            }
        }
        Some(fs)
    }

    /// Same as [`ScalingOverride::cap`].
    #[inline(always)]
    pub fn ov_cap(&self, is_eval: bool, x_day: f64) -> f64 {
        match self.ov_kind {
            OvKind::None => f64::INFINITY,
            OvKind::HardCap => fmax(self.ov_hard_cap, 0.0),
            OvKind::GoldXfa50k => {
                if is_eval || kv::ge(x_day, 2000.0) {
                    3.0
                } else if kv::ge(x_day, 1500.0) {
                    1.8
                } else {
                    1.2
                }
            }
            OvKind::Custom => {
                if self.ov_nrows == 0 {
                    return 0.0;
                }
                let mut res = self.ov_rows[0].minis;
                for r in &self.ov_rows[1..self.ov_nrows] {
                    if kv::le(r.profit, x_day) {
                        res = r.minis;
                    } else {
                        break;
                    }
                }
                res
            }
        }
    }

    /// Same decision as [`crate::policy::PolicyRule::may_enter`].
    #[inline(always)]
    pub fn may_enter(&self, a: &FastAccount, max_entries: i64) -> bool {
        if a.entries >= max_entries || a.dll_hit || a.failed {
            return false;
        }
        if self.daily_profit_stop != 0.0 && kv::ge(a.x - a.x_day, self.daily_profit_stop) {
            return false;
        }
        if self.daily_loss_stop != 0.0 && kv::ge(a.x_day - a.x, self.daily_loss_stop) {
            return false;
        }
        true
    }

    /// Same decision as [`crate::policy::PolicyRule::entry_size`].
    #[inline(always)]
    pub fn entry_size(&self, ph: &FastPhase, a: &FastAccount) -> Option<f64> {
        if !ph.is_eval || !self.stop_at_target {
            return Some(self.contracts);
        }
        // The day as it would be booked now, after the daily profit cap.
        let mut d_now = a.x - a.x_day;
        if ph.day_profit_cap > 0.0 && !kv::le(d_now, ph.day_profit_cap) {
            d_now = ph.day_profit_cap;
        }
        let x_now = a.x_day + d_now;
        if !kv::ge(x_now, ph.target) {
            return Some(self.contracts);
        }
        let mut b = a.b;
        let mut n = a.n;
        let mut w = a.w;
        let entered = a.entries > 0;
        if entered {
            if d_now > b {
                b = d_now;
            }
            n += 1;
            if ph.win_day_min <= 0.0 || kv::ge(d_now, ph.win_day_min) {
                w += 1;
            }
        }
        if !ph.consistent(x_now, b) {
            return Some(self.contracts);
        }
        if (n >= ph.min_days && w >= ph.win_days) || entered {
            return None;
        }
        Some(if self.coast_contracts > 0.0 {
            fmax(self.coast_contracts, ph.inv_micro_ratio)
        } else {
            0.0
        })
    }
}

/// The state of the account, with the names of [`propfirm_simulator_core::Account`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FastAccount {
    /// Balance, starting at 0.
    pub x: f64,
    /// Peak that the trailing floor follows.
    pub m: f64,
    /// Lowest level of the floor, set by a payout.
    pub f_min: f64,
    /// Largest daily profit in the payout window, or in the evaluation.
    pub b: f64,
    /// Largest daily profit in this phase.
    pub b_ever: f64,
    /// Profit in the payout window.
    pub p: f64,
    /// Days with a trade in the payout window, or in the evaluation.
    pub n: i64,
    /// Winning days, counted like `n`.
    pub w: i64,
    /// Number of payouts.
    pub k: i64,
    /// Trading days since the last payout.
    pub since: i64,
    /// Trading days in this phase.
    pub t: i64,
    /// Total withdrawals.
    pub wd: f64,
    /// Withdrawals in the current month.
    pub wd_month: f64,
    /// Trading day of the month, up to 21.
    pub day_in_month: u8,
    /// Commissions and slippage.
    pub cost: f64,
    /// Profit lost to the daily profit cap.
    pub forfeit: f64,
    /// Sum of `fill - mark`, see [`propfirm_simulator_core::TradeContext::step_fill`].
    pub fill_adj: f64,
    /// Balance at the start of the day.
    pub x_day: f64,
    /// Trades today.
    pub entries: i64,
    /// The daily loss limit was hit today.
    pub dll_hit: bool,
    /// The account is lost.
    pub failed: bool,
    /// Random bits that were drawn but not used yet.
    pub bits: u64,
    /// Number of those bits.
    pub nbits: u8,
    /// Decides whether the firm pays a payout.
    pub honor: HonorDraws,
}

impl FastAccount {
    /// The account at the start of the path with the seed `path_seed`.
    #[inline(always)]
    pub fn new(path_seed: u64) -> Self {
        Self {
            honor: HonorDraws::new(path_seed),
            ..Default::default()
        }
    }

    /// Whether the firm pays a requested payout, as [`propfirm_simulator_core::PayoutRule::honors`].
    #[inline(always)]
    fn is_honored(&mut self, ph: &FastPhase) -> bool {
        let h = ph.pay_honor_prob;
        h >= 1.0 || (h > 0.0 && self.honor.next_f64() < h)
    }

    /// Starts the next phase with a new account. Only the random numbers stay.
    #[inline(always)]
    pub fn start_phase(&mut self) {
        self.x = 0.0;
        self.m = 0.0;
        self.f_min = f64::NEG_INFINITY;
        self.b = 0.0;
        self.b_ever = 0.0;
        self.p = 0.0;
        self.n = 0;
        self.w = 0;
        self.k = 0;
        self.since = 0;
        self.t = 0;
        self.wd = 0.0;
        self.wd_month = 0.0;
        self.day_in_month = 0;
        self.cost = 0.0;
        self.forfeit = 0.0;
        self.fill_adj = 0.0;
        self.x_day = 0.0;
        self.entries = 0;
        self.dll_hit = false;
        self.failed = false;
    }
}

/// How a day ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastDayOutcome {
    /// The phase goes on.
    Continue,
    /// The evaluation is passed.
    Passed,
    /// The path is over.
    Ended(EndReason),
}

/// The entry for payout number `k`. The last one repeats, and an empty list means zero.
#[inline(always)]
fn num_at(arr: &[f64; 8], len: usize, k: i64) -> f64 {
    if len == 0 {
        return 0.0;
    }
    let idx = (k.max(0) as usize).min(len - 1);
    arr[idx]
}

/// Same as [`propfirm_simulator_core::PayoutRule::share_of`]: what the trader gets of a payout of `amt`.
#[inline(always)]
fn payout_share(ph: &FastPhase, a: &FastAccount, amt: f64) -> f64 {
    if ph.pay_ntiers > 0 {
        let mut s = 0.0;
        let mut lo = 0.0;
        let w0 = a.wd;
        let w1 = a.wd + amt;
        for tier in &ph.pay_tiers[..ph.pay_ntiers] {
            let hi = tier.up_to.unwrap_or(f64::INFINITY);
            let from = w0.max(lo);
            let to = w1.min(hi);
            if to > from {
                s += (to - from) * tier.share;
            }
            lo = hi;
        }
        return s;
    }
    if ph.pay_above_level > 0.0 {
        let hi = (a.x - ph.pay_above_level).clamp(0.0, amt);
        return hi * ph.pay_above_share + (amt - hi) * ph.pay_split;
    }
    if ph.pay_above_size > 0.0 {
        return if kv::ge(amt, ph.pay_above_size) {
            amt * ph.pay_above_share
        } else {
            amt * ph.pay_split
        };
    }
    amt * ph.pay_split
}

/// Books the day and takes a payout if possible, as
/// [`propfirm_simulator_core::account::run_path_with`] does at the end of each day.
#[inline(always)]
pub fn end_of_day(
    ph: &FastPhase,
    s: &FastStrategy,
    a: &mut FastAccount,
    rec: &mut PathRecord,
) -> FastDayOutcome {
    let traded = a.entries > 0;
    let mut d = a.x - a.x_day;
    if ph.day_profit_cap > 0.0 && !kv::le(d, ph.day_profit_cap) {
        let ex = d - ph.day_profit_cap;
        a.forfeit += ex;
        a.x -= ex;
        d = ph.day_profit_cap;
    }
    if !a.failed && ph.breach == BreachTiming::Eod && kv::le(a.x, ph.floor_level(a)) {
        a.failed = true;
    }
    if ph.dd_ref != DdRef::Static {
        let reference = if ph.dd_gross { a.x + a.wd } else { a.x };
        if reference > a.m {
            a.m = reference;
        }
    }
    if traded {
        a.n += 1;
        a.p += d;
        if ph.track_day_stats {
            if d > a.b {
                a.b = d;
            }
            if d > a.b_ever {
                a.b_ever = d;
            }
            let q = if ph.is_eval {
                ph.win_day_min
            } else {
                ph.pay_win_day_min
            };
            if q <= 0.0 || kv::ge(d, q) {
                a.w += 1;
            }
        }
    }
    a.since += 1;
    if ph.pay_monthly_cap > 0.0 {
        if a.day_in_month == 21 {
            a.day_in_month = 0;
            a.wd_month = 0.0;
        }
        a.day_in_month += 1;
    }
    a.t += 1;

    if a.failed {
        return FastDayOutcome::Ended(EndReason::Breach);
    }

    if ph.is_eval {
        if ph.cons_action == ConsAction::Fail
            && ph.consistency > 0.0
            && !kv::le(d, ph.consistency * ph.target)
        {
            return FastDayOutcome::Ended(EndReason::Blocked);
        }
        if kv::ge(a.x, ph.target)
            && a.n >= ph.min_days
            && a.w >= ph.win_days
            && ph.consistent(a.x, a.b)
        {
            return FastDayOutcome::Passed;
        }
        if ph.max_days_trading.is_some_and(|limit| a.t >= limit) {
            return FastDayOutcome::Ended(EndReason::Timeout);
        }
        if a.t >= s.eval_give_up_days {
            return FastDayOutcome::Ended(EndReason::Horizon);
        }
        return FastDayOutcome::Continue;
    }

    // Payout. The first comparison sorts out most days.
    if a.x >= ph.quick_pay_x
        && a.n >= ph.pay_min_days
        && a.w >= ph.pay_win_days
        && let Some(amt) = quote_payout(ph, s, a)
    {
        if !a.is_honored(ph) {
            return FastDayOutcome::Ended(EndReason::Denied);
        }
        let share = payout_share(ph, a, amt);
        let net = share * (1.0 - ph.pay_fee_pct) - ph.pay_fee;
        a.x -= amt;
        a.wd += amt;
        a.wd_month += amt;
        a.k += 1;
        if let Some(fa) = ph.pay_floor_after
            && fa > a.f_min
        {
            a.f_min = fa;
        }
        a.b = 0.0;
        a.p = 0.0;
        a.n = 0;
        a.w = 0;
        a.since = 0;
        if rec.payouts == 0 {
            rec.first_pay_funded = a.t;
            rec.first_pay_eval = rec.t_eval;
        }
        rec.payouts += 1;
        rec.gross += amt;
        rec.net += net;
        if ph.pay_max_count > 0 && a.k >= ph.pay_max_count {
            return FastDayOutcome::Ended(EndReason::Graduated);
        }
    }

    if a.t >= s.max_days {
        return FastDayOutcome::Ended(EndReason::Horizon);
    }
    FastDayOutcome::Continue
}

/// The amount of a payout today, or `None` if it is not possible or the trader waits.
#[inline(always)]
fn quote_payout(ph: &FastPhase, s: &FastStrategy, a: &FastAccount) -> Option<f64> {
    let k = a.k;
    if ph.pay_max_count > 0 && k >= ph.pay_max_count {
        return None;
    }
    if a.n < ph.pay_min_days || a.w < ph.pay_win_days {
        return None;
    }
    let c = num_at(&ph.pay_cons, ph.pay_cons_len, k);
    if c != 0.0 {
        if kv::le(a.p, 0.0) {
            return None;
        }
        match ph.pay_cons_scope {
            ConsScope::Perpetual => {
                if !kv::le(a.b_ever, c * a.p) {
                    return None;
                }
            }
            ConsScope::Gross => {
                let gp = a.x + a.wd;
                if kv::le(gp, 0.0) || !kv::le(a.b_ever, c * gp) {
                    return None;
                }
            }
            ConsScope::Cycle => {
                if !kv::le(a.b, c * a.p) {
                    return None;
                }
            }
        }
    }
    if !kv::ge(a.p, num_at(&ph.pay_min_profit, ph.pay_min_profit_len, k)) {
        return None;
    }
    if ph.pay_cyc_trading > 0 && a.since < ph.pay_cyc_trading {
        return None;
    }
    if ph.pay_buffer != 0.0 && !kv::ge(a.x, ph.pay_buffer) {
        return None;
    }

    let f = ph.floor_level(a);
    let cap = num_at(&ph.pay_max, ph.pay_max_len, k);
    let base = match ph.pay_frac_base {
        FracBase::Cycle => a.p,
        FracBase::Balance => a.x,
    };
    let mut amt = fmin(ph.pay_frac * base, cap);
    if ph.pay_buffer > 0.0 && !ph.pay_buffer_withdrawable {
        amt = fmin(amt, a.x - ph.pay_buffer);
    }
    let f_after = ph.pay_floor_after.map_or(f, |fa| fmax(fa, f));
    amt = fmin(amt, a.x - f_after - s.payout_keep);
    if ph.pay_lifetime_cap > 0.0 {
        amt = fmin(amt, ph.pay_lifetime_cap - a.wd);
    }
    if ph.pay_monthly_cap > 0.0 {
        amt = fmin(amt, ph.pay_monthly_cap - a.wd_month);
    }
    if ph.pay_new_profit_share > 0.0 && k >= 1 {
        amt = fmin(amt, a.p / ph.pay_new_profit_share);
    }
    if !kv::ge(amt, ph.pay_min) || kv::le(amt, 0.0) {
        return None;
    }
    if s.payout_max && cap.is_finite() && !kv::ge(amt, cap) {
        return None;
    }
    Some(amt)
}

/// Adds up the fees of a finished path. A month has 21 trading days.
#[inline(always)]
pub fn finish_path_fees(plan: &FastPlan, rec: &mut PathRecord, act_fee: f64) {
    let bills = if plan.fee_billing == Billing::Once || !plan.phases[0].is_eval {
        1
    } else {
        1 + (rec.t_eval.max(1) - 1) / 21
    };
    let head = plan.fee_head_len.min(bills);
    let ev_fee = plan.fee_head[head as usize] + plan.fee_eval * ((bills - head) as f64);
    let fu_fee = if plan.fee_funded_monthly <= 0.0 || !rec.passed {
        0.0
    } else {
        let d = (rec.t_funded.max(1) - 1) as u64;
        let months = 1 + (d / 21);
        plan.fee_funded_monthly * (months as f64)
    };
    rec.fees = ev_fee + act_fee + fu_fee;
}
