//! The fast engine for `bracket`.
//!
//! `run_bracket_path` tries these shortcuts at the start of each day, from the largest to the
//! smallest one:
//!
//! 1. `try_corridor_jump`: many days in one draw, from a table of all possible outcomes.
//! 2. `run_intra_climb`: days below a floor that trails intraday, in a small loop of their own.
//! 3. `run_daycap_loop`: the same for a funded account with a daily profit cap.
//! 4. `try_multiday_leap`: several days in one draw, while no limit and no target is within reach.
//! 5. One whole day in one draw, under the same condition.
//! 6. `bracket_trade_exact`: single trades, as in [`crate::exact_barrier`].
//!
//! A shortcut may only be used when no rule can act within it. `PhaseFast::build` decides once per
//! simulation which ones the rules of a phase allow, and each function checks the current balance.
//! The first four also need a position that is the same at every balance.
//!
//! Proofs: Theorem 1 (single trades and their peaks) and Theorem 2 (days in one draw) in
//! `docs/rule_math.tex`.

use propfirm_simulator_core::{
    BreachTiming, DdRef, DllAction, EndReason, FracBase, PathRecord, kv,
};

use crate::bracket::win_probability;
use crate::exact_barrier::{invert_peak, steps_to_new_peak, steps_to_threshold};
use crate::fast::corridor::{CorridorOutcome, CorridorTable, MAX_CORRIDOR_TPD, MAX_CORRIDOR_WIDTH};
use crate::fast::{
    FastAccount, FastDayOutcome, FastPhase, FastPlan, FastStrategy, OvKind, end_of_day,
    finish_path_fees, fmax, fmin,
};
use crate::rng::{Rng, path_seed};
use crate::stats::Summary;

/// Distribution of the number of wins in `n` trades (at most 32).
#[derive(Clone, Copy)]
struct BinomCdf {
    n: usize,
    /// Probability of at most `k` wins.
    cdf: [f64; 33],
}

impl BinomCdf {
    fn build(n: usize, p: f64) -> Self {
        let q = 1.0 - p;
        let mut pmf = [0.0f64; 33];
        pmf[0] = q.powi(n as i32);
        let ratio = if q > 0.0 { p / q } else { 0.0 };
        for k in 1..=n {
            pmf[k] = pmf[k - 1] * (((n - k + 1) as f64) / (k as f64)) * ratio;
        }
        let mut cdf = [1.0f64; 33];
        let mut acc = 0.0;
        for k in 0..n {
            acc += pmf[k];
            cdf[k] = acc;
        }
        Self { n, cdf }
    }

    /// The number of wins for the uniform random number `u`.
    #[inline(always)]
    fn sample(&self, u: f64) -> i64 {
        let mut lo = 0usize;
        let mut hi = self.n;
        while lo < hi {
            let mid = (lo + hi) >> 1;
            if u < self.cdf[mid] {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo as i64
    }
}

/// How far, in dollars, an amount may be from a whole number of trades and still count as one. This
/// is for rounding errors only, and has to be smaller than the tolerance of the account limits.
/// Otherwise a table could move a limit by a whole trade.
const ALIGN_TOL: f64 = 0.1 * kv::TOL;

/// Number of trades of `step` dollars that make up `dist` dollars, if it is a whole number.
#[inline]
fn lattice_index(dist: f64, step: f64) -> Option<i64> {
    let k = (dist / step).round();
    ((k * step - dist).abs() <= ALIGN_TOL).then_some(k as i64)
}

/// [`lattice_index`] for the width of a corridor.
fn exact_int_steps(dist: f64, step: f64) -> Option<usize> {
    if dist <= 0.0 || step <= 0.0 {
        return None;
    }
    let k = usize::try_from(lattice_index(dist, step)?).ok()?;
    (1..=MAX_CORRIDOR_WIDTH).contains(&k).then_some(k)
}

/// Which shortcuts a phase allows, and their values. The `fixed_` values need `single_nc` and are in
/// dollars for the whole position.
#[derive(Clone)]
struct PhaseFast {
    /// Allows [`try_multiday_leap`].
    can_multiday: bool,
    /// Allows one whole day in one draw.
    can_day_popcnt: bool,
    /// Allows [`run_intra_climb`].
    can_intra_fast: bool,
    /// Allows [`run_daycap_loop`].
    can_daycap_fast: bool,
    /// There is a table for [`try_corridor_jump`].
    has_corridor: bool,
    /// The position is the same at every balance.
    single_nc: bool,
    /// Position in mini contracts.
    fixed_nc: f64,
    /// Costs of a trade.
    fixed_ec: f64,
    /// Profit of a win, for shortcuts where a loss is as large as a win.
    fixed_mv: f64,
    /// Profit of a win.
    fixed_win_mv: f64,
    /// Loss of a losing trade.
    fixed_loss_mv: f64,
    /// Profit of one price step.
    fixed_q: f64,
    /// Largest possible loss of a day, with costs.
    day_down_step: f64,
    /// Largest possible profit of a day, after costs. Negative if the costs exceed the target.
    day_up_step: f64,
    /// `1 / day_down_step`, or zero.
    inv_day_down: f64,
    /// `1 / day_up_step`, or zero.
    inv_day_up: f64,
    /// Whole days whose trades fit into 64 random bits.
    d_cap_fair: i64,
    /// Below this balance no payout is possible.
    pay_trigger_x: f64,
    /// Evaluation with a static floor, from its start to the floor or the target.
    eval_static: Option<CorridorTable>,
    /// Distance of the balance from the floor, in trades, when the floor locks.
    eval_locked_h: usize,
    /// Evaluation after the floor has locked, for each balance from `eval_locked_h` on.
    eval_locked: Vec<Option<CorridorTable>>,
    /// Evaluation from the current peak to the floor or the next peak.
    eval_trail_peak: Option<CorridorTable>,
    /// Funded account with a fixed floor, from each balance to the floor or the next payout.
    funded_cycles: Vec<Option<CorridorTable>>,
    /// The same for at most 8 days, for the end of the simulated time.
    funded_cycles_short: Vec<Option<CorridorTable>>,
    /// The floor of these two.
    funded_f_lock: f64,
    /// Distance of the payout level from the floor, in trades.
    funded_width: usize,
    /// Booked result of a day with a profit cap, by the number of wins.
    daycap_d: [f64; 33],
    /// Profit lost to the cap on such a day.
    daycap_f: [f64; 33],
}

impl Default for PhaseFast {
    fn default() -> Self {
        Self {
            can_multiday: false,
            can_day_popcnt: false,
            can_intra_fast: false,
            can_daycap_fast: false,
            has_corridor: false,
            single_nc: false,
            fixed_nc: 0.0,
            fixed_ec: 0.0,
            fixed_mv: 0.0,
            fixed_win_mv: 0.0,
            fixed_loss_mv: 0.0,
            fixed_q: 0.0,
            day_down_step: 0.0,
            day_up_step: 0.0,
            inv_day_down: 0.0,
            inv_day_up: 0.0,
            d_cap_fair: 0,
            pay_trigger_x: 0.0,
            eval_static: None,
            eval_locked_h: 0,
            eval_locked: Vec::new(),
            eval_trail_peak: None,
            funded_cycles: Vec::new(),
            funded_cycles_short: Vec::new(),
            funded_f_lock: 0.0,
            funded_width: 0,
            daycap_d: [0.0; 33],
            daycap_f: [0.0; 33],
        }
    }
}

impl PhaseFast {
    /// Checks the rules and builds the tables.
    fn build(ph: &FastPhase, s: &FastStrategy) -> Self {
        let move_win_per_c = s.tick_value * s.br_step_ticks * (s.br_c as f64);
        let move_loss_per_c = s.tick_value * s.br_step_ticks * (s.br_a as f64);
        let single_nc = ph.nrows == 1 && !matches!(s.ov_kind, OvKind::GoldXfa50k | OvKind::Custom);
        let fixed_nc = if single_nc {
            ph.contracts_for_entry(s, 0.0, s.contracts)
        } else {
            0.0
        };
        let fixed_ec = fixed_nc * s.cost_per_c;
        let fixed_win_mv = fixed_nc * move_win_per_c;
        let fixed_loss_mv = fixed_nc * move_loss_per_c;
        let fixed_mv = fixed_win_mv;
        let fixed_q = fixed_nc * s.tick_value * s.br_step_ticks;

        let no_daily_stops =
            s.daily_profit_stop == 0.0 && s.daily_loss_stop == 0.0 && ph.dll == 0.0;
        let can_day_popcnt = no_daily_stops
            && s.br_u == 0.5
            && s.br_a == s.br_c
            && s.trades_per_day > 1
            && s.trades_per_day <= 32;

        let no_day_counters = if ph.is_eval {
            ph.consistency == 0.0 && ph.win_days == 0
        } else {
            ph.pay_win_days == 0
                && (ph.pay_cons_len == 0 || (ph.pay_cons_len == 1 && ph.pay_cons[0] == 0.0))
        };

        let tpd = s.trades_per_day.max(1);
        // No rule may depend on the result of a single day.
        let can_multiday = single_nc
            && fixed_nc > 0.0
            && no_daily_stops
            && ph.day_profit_cap == 0.0
            && ph.pay_monthly_cap == 0.0
            && no_day_counters
            && (1..=32).contains(&s.trades_per_day);

        let day_down_step = (tpd as f64) * (fixed_loss_mv + fixed_ec);
        let day_up_step = (tpd as f64) * (fixed_win_mv - fixed_ec);
        let inv_day_down = if day_down_step > 0.0 {
            1.0 / day_down_step
        } else {
            0.0
        };
        let inv_day_up = if day_up_step > 0.0 {
            1.0 / day_up_step
        } else {
            0.0
        };

        let mut pay_trigger_x = ph.pay_min;
        if !ph.is_eval {
            let buf_need = if ph.pay_buffer > 0.0 && !ph.pay_buffer_withdrawable {
                ph.pay_buffer + ph.pay_min
            } else {
                ph.pay_buffer
            };
            if buf_need > pay_trigger_x {
                pay_trigger_x = buf_need;
            }
            if let Some(fa) = ph.pay_floor_after {
                let v = fa + s.payout_keep + ph.pay_min;
                if v > pay_trigger_x {
                    pay_trigger_x = v;
                }
            }
        }

        let mut eval_static = None;
        let mut eval_locked_h = 0usize;
        let mut eval_locked = Vec::new();
        let mut eval_trail_peak = None;
        let mut funded_cycles = Vec::new();
        let mut funded_cycles_short = Vec::new();
        let mut funded_f_lock = 0.0;
        let mut funded_width = 0usize;

        let corridor_eligible = can_multiday
            && s.br_a == s.br_c
            && fixed_ec == 0.0
            && fixed_mv > 0.0
            && !ph.dd_gross
            && ph.breach == BreachTiming::Intraday
            && (1..=(MAX_CORRIDOR_TPD as i64)).contains(&tpd)
            && (0.0..1.0).contains(&s.br_p_nom);

        if corridor_eligible {
            let tpd_u = tpd as usize;
            let p_up = s.br_p_nom;

            if ph.is_eval && ph.min_days <= 1 {
                if ph.dd_ref == DdRef::Static && s.stop_at_target {
                    if let (Some(h), Some(up)) = (
                        exact_int_steps(-ph.static_floor, fixed_mv),
                        exact_int_steps(ph.target, fixed_mv),
                    ) && h + up <= MAX_CORRIDOR_WIDTH
                    {
                        eval_static = CorridorTable::build(h + up, h, tpd_u, p_up, true, 1024);
                    }
                } else if ph.dd_ref != DdRef::Static {
                    // The peak has to be a whole number of trades. It is if it only counts at the
                    // end of the day, or if every trade is a single step.
                    let lattice_exact_m = ph.dd_ref == DdRef::Eod || (s.br_a == 1 && s.br_c == 1);
                    // The floor also has to stand still during the day. One that trails intraday
                    // rises after a win, which the later trades of the day would notice. With one
                    // trade per day there are none.
                    let floor_fixed_within_day = ph.dd_ref == DdRef::Eod || tpd == 1;
                    if lattice_exact_m
                        && floor_fixed_within_day
                        && let Some(h) = exact_int_steps(ph.dd, fixed_mv)
                        && h < MAX_CORRIDOR_WIDTH
                    {
                        eval_trail_peak = CorridorTable::build(h + 1, h, tpd_u, p_up, false, 1024);
                    }
                    if lattice_exact_m
                        && ph.has_floor_cap
                        && s.stop_at_target
                        && ph.target > ph.floor_cap
                        && let (Some(h), Some(w)) = (
                            exact_int_steps(ph.dd, fixed_mv),
                            exact_int_steps(ph.target - ph.floor_cap, fixed_mv),
                        )
                        && h < w
                        && w <= MAX_CORRIDOR_WIDTH
                    {
                        eval_locked_h = h;
                        eval_locked = (0..tpd_u)
                            .map(|off| {
                                let st = h + off;
                                if st < w {
                                    CorridorTable::build(w, st, tpd_u, p_up, true, 1024)
                                } else {
                                    None
                                }
                            })
                            .collect();
                    }
                }
            } else if !ph.is_eval
                && ph.pay_min_days <= 1
                && ph.pay_cyc_trading == 0
                && ph.pay_max_count == 0
                && ph.pay_lifetime_cap == 0.0
                && ph.pay_new_profit_share == 0.0
                && ph.pay_frac == 1.0
                && ph.pay_frac_base == FracBase::Balance
                && ph.pay_max[..ph.pay_max_len].iter().all(|v| !v.is_finite())
                && ph.pay_min_profit[..ph.pay_min_profit_len]
                    .iter()
                    .all(|&v| v <= 0.0)
            {
                let maybe_lock = if ph.dd_ref == DdRef::Static {
                    Some(ph.static_floor)
                } else if ph.has_floor_cap {
                    Some(ph.floor_cap)
                } else {
                    None
                };
                if let Some(f_lock) = maybe_lock
                    && ph.pay_floor_after.is_none_or(|fa| fa <= f_lock)
                {
                    let floor_keep = fmax(f_lock + s.payout_keep, 0.0);
                    let x_reset = if ph.pay_buffer > 0.0 && !ph.pay_buffer_withdrawable {
                        fmax(floor_keep, ph.pay_buffer)
                    } else {
                        floor_keep
                    };
                    let x_trig = fmax(x_reset + ph.pay_min, ph.pay_buffer);
                    if let (Some(st), Some(w)) = (
                        exact_int_steps(x_reset - f_lock, fixed_mv),
                        exact_int_steps(x_trig - f_lock, fixed_mv),
                    ) && st < w
                        && w <= MAX_CORRIDOR_WIDTH
                    {
                        let horizon = (s.max_days.clamp(1, 64)) as usize;
                        if let Some(tbls) =
                            CorridorTable::build_all_starts(w, tpd_u, p_up, false, horizon)
                        {
                            funded_cycles = tbls;
                            if horizon > 8
                                && let Some(tbls_s) =
                                    CorridorTable::build_all_starts(w, tpd_u, p_up, false, 8)
                            {
                                funded_cycles_short = tbls_s;
                            }
                            funded_f_lock = f_lock;
                            funded_width = w;
                        }
                    }
                }
            }
        }

        let has_corridor = eval_static.is_some()
            || !eval_locked.is_empty()
            || eval_trail_peak.is_some()
            || !funded_cycles.is_empty();

        let can_intra_fast = can_multiday
            && s.br_a == s.br_c
            && ph.dd_ref == DdRef::Intraday
            && !ph.dd_gross
            && ph.breach == BreachTiming::Intraday
            && s.br_u == 0.5
            && s.br_a > 0
            && s.br_c > 0
            && s.br_c <= 64
            && fixed_q > 0.0;

        let can_daycap_fast = !ph.is_eval
            && ph.dd_ref == DdRef::Static
            && ph.day_profit_cap > 0.0
            && can_day_popcnt
            && single_nc
            && fixed_nc > 0.0
            && ph.pay_monthly_cap == 0.0
            && no_day_counters;

        let mut daycap_d = [0.0f64; 33];
        let mut daycap_f = [0.0f64; 33];
        if can_daycap_fast {
            let cap = ph.day_profit_cap;
            let cap_tol = cap + kv::TOL;
            let day_ec = (tpd as f64) * fixed_ec;
            for wins in 0..=(tpd as usize) {
                let d = ((2 * (wins as i64) - tpd) as f64) * fixed_mv - day_ec;
                if d > cap_tol {
                    daycap_d[wins] = cap;
                    daycap_f[wins] = d - cap;
                } else {
                    daycap_d[wins] = d;
                    daycap_f[wins] = 0.0;
                }
            }
        }

        Self {
            can_multiday,
            can_day_popcnt,
            can_intra_fast,
            can_daycap_fast,
            has_corridor,
            single_nc,
            fixed_nc,
            fixed_ec,
            fixed_mv,
            fixed_win_mv,
            fixed_loss_mv,
            fixed_q,
            day_down_step,
            day_up_step,
            inv_day_down,
            inv_day_up,
            d_cap_fair: 64 / tpd,
            pay_trigger_x,
            eval_static,
            eval_locked_h,
            eval_locked,
            eval_trail_peak,
            funded_cycles,
            funded_cycles_short,
            funded_f_lock,
            funded_width,
            daycap_d,
            daycap_f,
        }
    }
}

/// Tables that are the same for all paths of a simulation.
pub struct BracketContext {
    pfast: [PhaseFast; 4],
    binom16: BinomCdf,
    binom4: BinomCdf,
    /// Probability of reaching `k` steps of profit before the stop, for targets up to 64 steps.
    peak_thresh: [f64; 65],
    has_peak_table: bool,
}

impl BracketContext {
    /// Builds the tables.
    pub fn new(plan: &FastPlan, s: &FastStrategy) -> Self {
        let mut pfast = std::array::from_fn(|_| PhaseFast::default());
        for (i, pf) in pfast.iter_mut().enumerate().take(plan.nphases) {
            *pf = PhaseFast::build(&plan.phases[i], s);
        }
        let binom16 = if s.br_u != 0.5 || s.br_a != s.br_c {
            BinomCdf::build(16, s.br_p_nom)
        } else {
            BinomCdf {
                n: 0,
                cdf: [1.0; 33],
            }
        };
        let binom4 = if s.br_u != 0.5 || s.br_a != s.br_c {
            BinomCdf::build(4, s.br_p_nom)
        } else {
            BinomCdf {
                n: 0,
                cdf: [1.0; 33],
            }
        };

        let mut peak_thresh = [0.0f64; 65];
        let has_peak_table =
            s.br_u > 0.0 && s.br_u < 1.0 && s.br_a > 0 && s.br_c > 0 && s.br_c <= 64;
        if has_peak_table {
            for (k, slot) in peak_thresh
                .iter_mut()
                .enumerate()
                .take((s.br_c as usize) + 1)
            {
                *slot = if k == 0 {
                    1.0
                } else {
                    win_probability(s.br_u, s.br_a, k as i64)
                };
            }
        }
        Self {
            pfast,
            binom16,
            binom4,
            peak_thresh,
            has_peak_table,
        }
    }
}

/// Same as [`propfirm_simulator_core::TradeContext::step`], with the balance `a.x` before the step as the entry
/// price.
#[inline(always)]
fn trade_step(
    ph: &FastPhase,
    a: &mut FastAccount,
    scale: f64,
    z_ticks: f64,
    model_exit: bool,
) -> bool {
    let e = a.x + scale * z_ticks;
    if ph.dd_ref == DdRef::Intraday {
        let reference = if ph.dd_gross { e + a.wd } else { e };
        if reference > a.m {
            a.m = reference;
        }
    }
    if ph.breach == BreachTiming::Intraday && kv::le(e, ph.floor_level(a)) {
        a.x = e;
        a.failed = true;
        return true;
    }
    if ph.dll > 0.0 && kv::le(e - a.x_day, -ph.dll) {
        a.x = e;
        match ph.dll_action {
            DllAction::Hard => a.failed = true,
            DllAction::Soft => a.dll_hit = true,
        }
        return true;
    }
    if model_exit {
        a.x = e;
        return true;
    }
    false
}

/// Same as [`crate::BracketParams::trade_stepwise`].
#[cold]
#[inline(never)]
fn bracket_stepwise(
    ph: &FastPhase,
    s: &FastStrategy,
    a: &mut FastAccount,
    scale: f64,
    rng: &mut Rng,
) {
    let mut zi = 0i64;
    let ba = s.br_a;
    let bc = s.br_c;
    let st = s.br_step_ticks;
    let u = s.br_u;
    if u == 0.5 {
        let mut bits = a.bits;
        let mut nbits = a.nbits;
        loop {
            if nbits == 0 {
                bits = rng.next_u64();
                nbits = 64;
            }
            let dz = ((bits & 1) as i64) * 2 - 1;
            bits >>= 1;
            nbits -= 1;
            zi += dz;
            if trade_step(ph, a, scale, (zi as f64) * st, zi >= bc || zi <= -ba) {
                a.bits = bits;
                a.nbits = nbits;
                return;
            }
        }
    } else {
        loop {
            let dz = if rng.next_f64() < u { 1 } else { -1 };
            zi += dz;
            if trade_step(ph, a, scale, (zi as f64) * st, zi >= bc || zi <= -ba) {
                return;
            }
        }
    }
}

/// Same as the function in [`crate::exact_barrier`].
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn lower_barrier_at_peak(
    ph: &FastPhase,
    a: &FastAccount,
    x0: f64,
    ba: i64,
    q: f64,
    peak: i64,
    dll_step: Option<i64>,
) -> Option<i64> {
    let mut low = -ba;
    if let Some(d_step) = dll_step
        && -d_step > low
    {
        low = -d_step;
    }
    if ph.breach == BreachTiming::Intraday {
        let mut m_peak = a.m;
        if peak > 0 {
            let x_ref = if ph.dd_gross { x0 + a.wd } else { x0 };
            let ref_peak = x_ref + q * (peak as f64);
            if ref_peak > m_peak {
                m_peak = ref_peak;
            }
        }
        let f = fmax(fmin(m_peak - ph.dd, ph.floor_cap), a.f_min);
        let line = f + kv::TOL;
        let eq_peak = x0 + q * (peak as f64);
        if eq_peak <= line {
            return None;
        }
        // The floor only matters when it is reached before the fixed barrier.
        if x0 + q * (low as f64) <= line {
            let limit = peak - low;
            let mut drop = (((eq_peak - f - kv::TOL) / q).ceil() as i64).clamp(1, limit);
            while drop > 1 && x0 + q * ((peak - (drop - 1)) as f64) <= line {
                drop -= 1;
            }
            while drop < limit && x0 + q * ((peak - drop) as f64) > line {
                drop += 1;
            }
            low = peak - drop;
        }
    }
    Some(low)
}

/// Plays a trade that a floor trailing intraday can end, like the last part of
/// [`crate::exact_barrier::trade_exact`].
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn bracket_trade_intraday_binding(
    ph: &FastPhase,
    s: &FastStrategy,
    a: &mut FastAccount,
    scale: f64,
    q: f64,
    dll_step: Option<i64>,
    rng: &mut Rng,
) {
    let ba = s.br_a;
    let bc = s.br_c;
    let st = s.br_step_ticks;
    let u = s.br_u;
    let x0 = a.x;
    let x_ref = if ph.dd_gross { x0 + a.wd } else { x0 };
    let m0 = a.m;

    let b0 = match lower_barrier_at_peak(ph, a, x0, ba, q, 0, dll_step) {
        Some(b0) if b0 < 0 => b0,
        _ => {
            bracket_stepwise(ph, s, a, scale, rng);
            return;
        }
    };

    let first = steps_to_new_peak(x_ref, m0, q, bc);
    let draw = rng.next_f64();
    let mut surv = win_probability(u, -b0, first);
    if draw >= surv {
        trade_step(ph, a, scale, (b0 as f64) * st, true);
        return;
    }

    let mut k = first;
    while k < bc {
        // A new peak at level k, which can already end the trade with `dd_gross`.
        if trade_step(ph, a, scale, (k as f64) * st, false) {
            return;
        }
        let Some(bk) = lower_barrier_at_peak(ph, a, x0, ba, q, k, dll_step) else {
            // Only possible when rounding differs from the check in `trade_step`.
            trade_step(ph, a, scale, (k as f64) * st, true);
            return;
        };
        if fmax(x_ref + q * (k as f64), m0) - ph.dd >= ph.floor_cap {
            // The floor is locked. The barrier stays at bk, the peak can still rise.
            let v = draw / surv;
            let rest = bc - k;
            if v < win_probability(u, k - bk, rest) {
                break;
            }
            let more = invert_peak(u, k - bk, rest, v);
            if more > 0 {
                trade_step(ph, a, scale, ((k + more) as f64) * st, false);
            }
            trade_step(ph, a, scale, (bk as f64) * st, true);
            return;
        }
        surv *= win_probability(u, k - bk, 1);
        if draw >= surv {
            trade_step(ph, a, scale, (bk as f64) * st, true);
            return;
        }
        k += 1;
    }
    trade_step(ph, a, scale, (bc as f64) * st, true);
}

/// Plays one trade after its costs are paid, like [`crate::exact_barrier::trade_exact`].
#[inline(always)]
fn bracket_trade_exact(
    ctx: &BracketContext,
    ph: &FastPhase,
    s: &FastStrategy,
    a: &mut FastAccount,
    nc: f64,
    rng: &mut Rng,
) {
    let ba = s.br_a;
    let bc = s.br_c;
    let st = s.br_step_ticks;
    let u = s.br_u;
    let scale = nc * s.tick_value;

    // The trade is a single step.
    if ba == 1 && bc == 1 {
        let win = if u == 0.5 {
            if a.nbits == 0 {
                a.bits = rng.next_u64();
                a.nbits = 64;
            }
            let w = (a.bits & 1) == 1;
            a.bits >>= 1;
            a.nbits -= 1;
            w
        } else {
            rng.next_f64() < u
        };
        trade_step(ph, a, scale, if win { st } else { -st }, true);
        return;
    }

    let q = scale * st;
    if q <= 0.0 {
        bracket_stepwise(ph, s, a, scale, rng);
        return;
    }
    let x0 = a.x;
    let dll_step = if ph.dll > 0.0 {
        match steps_to_threshold(x0, a.x_day - ph.dll, q, ba) {
            Some(k) => Some(k),
            None => {
                bracket_stepwise(ph, s, a, scale, rng);
                return;
            }
        }
    } else {
        None
    };

    // The floor does not move during the trade.
    if ph.dd_ref != DdRef::Intraday {
        let mut low_dist = ba;
        if let Some(ds) = dll_step
            && ds < low_dist
        {
            low_dist = ds;
        }
        let mut breach_possible = dll_step.is_some();
        if ph.breach == BreachTiming::Intraday {
            let f = ph.floor_level(a);
            if x0 - q * (low_dist as f64) <= f + kv::TOL {
                breach_possible = true;
                let Some(br_step) = steps_to_threshold(x0, f, q, low_dist) else {
                    bracket_stepwise(ph, s, a, scale, rng);
                    return;
                };
                low_dist = br_step;
            }
        }

        let win = if u == 0.5 && low_dist == bc {
            if a.nbits == 0 {
                a.bits = rng.next_u64();
                a.nbits = 64;
            }
            let w = (a.bits & 1) == 1;
            a.bits >>= 1;
            a.nbits -= 1;
            w
        } else {
            let pw = if low_dist == ba {
                s.br_p_nom
            } else {
                win_probability(u, low_dist, bc)
            };
            rng.next_f64() < pw
        };

        if !breach_possible {
            a.x = x0 + (if win { bc } else { -low_dist } as f64) * q;
            return;
        }
        let z_exit = if win {
            (bc as f64) * st
        } else {
            -(low_dist as f64) * st
        };
        trade_step(ph, a, scale, z_exit, true);
        return;
    }

    // The floor trails intraday.
    let x_ref = if ph.dd_gross { x0 + a.wd } else { x0 };
    let m0 = a.m;

    let mut low_fixed = ba;
    if let Some(ds) = dll_step
        && ds < low_fixed
    {
        low_fixed = ds;
    }
    let m_hi = fmax(x_ref + q * ((bc - 1) as f64), m0);
    let f_hi = fmax(fmin(m_hi - ph.dd, ph.floor_cap), a.f_min);

    // The floor stays below the stop or daily loss limit at every level of a losing trade.
    if ph.breach != BreachTiming::Intraday || x0 - q * (low_fixed as f64) > f_hi + kv::TOL {
        let no_dll = dll_step.is_none();
        // The peak of a losing trade does not matter if it is below the old one, or if the floor is
        // locked. Then win or loss is all there is to draw.
        if x_ref + q * ((bc - 1) as f64) <= m0 || ph.floor_is_fixed(a) {
            let win = if u == 0.5 && low_fixed == bc {
                if a.nbits == 0 {
                    a.bits = rng.next_u64();
                    a.nbits = 64;
                }
                let w = (a.bits & 1) == 1;
                a.bits >>= 1;
                a.nbits -= 1;
                w
            } else {
                let pw = if low_fixed == ba {
                    s.br_p_nom
                } else {
                    win_probability(u, low_fixed, bc)
                };
                rng.next_f64() < pw
            };
            if no_dll {
                let e = x0 + (if win { bc } else { -low_fixed } as f64) * q;
                a.x = e;
                if win {
                    let r = if ph.dd_gross { e + a.wd } else { e };
                    if r > a.m {
                        a.m = r;
                    }
                }
                return;
            }
            trade_step(
                ph,
                a,
                scale,
                if win {
                    (bc as f64) * st
                } else {
                    -(low_fixed as f64) * st
                },
                true,
            );
            return;
        }

        let u_draw = rng.next_f64();
        let pw = if low_fixed == ba {
            s.br_p_nom
        } else {
            win_probability(u, low_fixed, bc)
        };
        if u_draw < pw {
            if no_dll {
                let e = x0 + (bc as f64) * q;
                a.x = e;
                let r = if ph.dd_gross { e + a.wd } else { e };
                if r > a.m {
                    a.m = r;
                }
                return;
            }
            trade_step(ph, a, scale, (bc as f64) * st, true);
            return;
        }

        let m_star = if ctx.has_peak_table && low_fixed == ba {
            let mut lo = 0usize;
            let mut hi = (bc as usize) - 1;
            while lo < hi {
                let mid = (lo + hi + 1) >> 1;
                if u_draw < ctx.peak_thresh[mid] {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            lo as i64
        } else {
            invert_peak(u, low_fixed, bc, u_draw)
        };
        if m_star > 0 {
            let ref_star = x_ref + q * (m_star as f64);
            if ref_star > a.m {
                a.m = ref_star;
            }
        }
        if no_dll {
            a.x = x0 - (low_fixed as f64) * q;
            return;
        }
        trade_step(ph, a, scale, -(low_fixed as f64) * st, true);
        return;
    }

    bracket_trade_intraday_binding(ph, s, a, scale, q, dll_step, rng);
}

/// What a shortcut did.
enum AccelResult {
    /// Nothing, it does not apply here.
    NotApplied,
    /// It played some days, and the phase goes on.
    Continue,
    /// It played the last day of the phase.
    Done(FastDayOutcome),
}

/// Plays many days with one draw from a [`CorridorTable`], if one starts at the current balance.
///
/// The simulated time has to be longer than the table (`rem_days > max_days`). It covers four cases:
/// an evaluation with a static floor, with a locked floor, or at its peak, and a funded account
/// between two payouts.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn try_corridor_jump(
    ph: &FastPhase,
    pf: &PhaseFast,
    s: &FastStrategy,
    a: &mut FastAccount,
    rec: &mut PathRecord,
    rng: &mut Rng,
    rem_days: i64,
) -> AccelResult {
    let tpd = s.trades_per_day;

    if let Some(tbl) = &pf.eval_static
        && a.x.abs() <= 1.0e-9
        && rem_days > tbl.max_days
    {
        let f_lock = ph.static_floor;
        return match tbl.sample(rng) {
            CorridorOutcome::Breach { days } => {
                let d = days as i64;
                a.p += f_lock - a.x;
                a.x = f_lock;
                a.t += d;
                a.n += d;
                a.since += d;
                a.failed = true;
                AccelResult::Done(FastDayOutcome::Ended(EndReason::Breach))
            }
            CorridorOutcome::Upper { days, overshoot } => {
                let d = days as i64;
                let new_x = f_lock + ((tbl.width + overshoot as usize) as f64) * pf.fixed_mv;
                a.p += new_x - a.x;
                a.x = new_x;
                a.t += d;
                a.n += d;
                a.since += d;
                AccelResult::Done(FastDayOutcome::Passed)
            }
            CorridorOutcome::Survive { days, state } => {
                let d = days as i64;
                let new_x = f_lock + (state as f64) * pf.fixed_mv;
                a.p += new_x - a.x;
                a.x = new_x;
                a.t += d;
                a.n += d;
                a.since += d;
                AccelResult::Continue
            }
        };
    }

    if !pf.eval_locked.is_empty() && ph.floor_is_fixed(a) {
        let f_lock = ph.floor_cap;
        if let Some(k) = lattice_index(a.x - f_lock, pf.fixed_mv)
            && k >= pf.eval_locked_h as i64
        {
            let off = (k as usize) - pf.eval_locked_h;
            if let Some(Some(tbl)) = pf.eval_locked.get(off)
                && rem_days > tbl.max_days
            {
                return match tbl.sample(rng) {
                    CorridorOutcome::Breach { days } => {
                        let d = days as i64;
                        a.p += f_lock - a.x;
                        a.x = f_lock;
                        a.t += d;
                        a.n += d;
                        a.since += d;
                        a.failed = true;
                        AccelResult::Done(FastDayOutcome::Ended(EndReason::Breach))
                    }
                    CorridorOutcome::Upper { days, overshoot } => {
                        let d = days as i64;
                        let new_x =
                            f_lock + ((tbl.width + overshoot as usize) as f64) * pf.fixed_mv;
                        a.p += new_x - a.x;
                        a.x = new_x;
                        a.t += d;
                        a.n += d;
                        a.since += d;
                        AccelResult::Done(FastDayOutcome::Passed)
                    }
                    CorridorOutcome::Survive { days, state } => {
                        let d = days as i64;
                        let new_x = f_lock + (state as f64) * pf.fixed_mv;
                        a.p += new_x - a.x;
                        a.x = new_x;
                        a.t += d;
                        a.n += d;
                        a.since += d;
                        AccelResult::Continue
                    }
                };
            }
        }
    }

    if let Some(tbl) = &pf.eval_trail_peak
        && !ph.floor_is_fixed(a)
        && (a.x - a.m).abs() <= 1.0e-9
        && rem_days > tbl.max_days
    {
        let target_safe = if tpd == 1 {
            a.m + pf.fixed_mv <= ph.target + 1.0e-9
        } else {
            a.m + (tpd as f64) * pf.fixed_mv < ph.target - 1.0e-6
        };
        if target_safe {
            let f_cur = a.m - ph.dd;
            return match tbl.sample(rng) {
                CorridorOutcome::Breach { days } => {
                    let d = days as i64;
                    a.p += f_cur - a.x;
                    a.x = f_cur;
                    a.t += d;
                    a.n += d;
                    a.since += d;
                    a.failed = true;
                    AccelResult::Done(FastDayOutcome::Ended(EndReason::Breach))
                }
                CorridorOutcome::Upper { days, overshoot } => {
                    let d = days as i64;
                    let gain = ((1 + overshoot as usize) as f64) * pf.fixed_mv;
                    a.x += gain;
                    a.m = a.x;
                    a.p += gain;
                    a.t += d;
                    a.n += d;
                    a.since += d;
                    if kv::ge(a.x, ph.target) {
                        AccelResult::Done(FastDayOutcome::Passed)
                    } else {
                        AccelResult::Continue
                    }
                }
                CorridorOutcome::Survive { days, state } => {
                    let d = days as i64;
                    let new_x = f_cur + (state as f64) * pf.fixed_mv;
                    a.p += new_x - a.x;
                    a.x = new_x;
                    a.t += d;
                    a.n += d;
                    a.since += d;
                    AccelResult::Continue
                }
            };
        }
    }

    if !pf.funded_cycles.is_empty() && ph.floor_is_fixed(a) {
        let f_lock = pf.funded_f_lock;
        if let Some(k) = lattice_index(a.x - f_lock, pf.fixed_mv)
            && k >= 1
            && (k as usize) < pf.funded_width
        {
            let ku = k as usize;
            let maybe_tbl = if let Some(Some(tbl_main)) = pf.funded_cycles.get(ku)
                && rem_days > tbl_main.max_days
            {
                Some(tbl_main)
            } else if let Some(Some(tbl_short)) = pf.funded_cycles_short.get(ku)
                && rem_days > tbl_short.max_days
            {
                Some(tbl_short)
            } else {
                None
            };
            if let Some(tbl) = maybe_tbl {
                return match tbl.sample(rng) {
                    CorridorOutcome::Breach { days } => {
                        let d = days as i64;
                        a.p += f_lock - a.x;
                        a.x = f_lock;
                        a.t += d;
                        a.n += d;
                        a.since += d;
                        a.failed = true;
                        AccelResult::Done(FastDayOutcome::Ended(EndReason::Breach))
                    }
                    CorridorOutcome::Upper { days, overshoot } => {
                        let d_prev = (days as i64) - 1;
                        let new_x =
                            f_lock + ((tbl.width + overshoot as usize) as f64) * pf.fixed_mv;
                        a.t += d_prev;
                        a.n += d_prev;
                        a.since += d_prev;
                        a.x_day = a.x;
                        a.x = new_x;
                        a.entries = tpd;
                        let out = end_of_day(ph, s, a, rec);
                        if out != FastDayOutcome::Continue {
                            AccelResult::Done(out)
                        } else {
                            AccelResult::Continue
                        }
                    }
                    CorridorOutcome::Survive { days, state } => {
                        let d = days as i64;
                        let new_x = f_lock + (state as f64) * pf.fixed_mv;
                        a.p += new_x - a.x;
                        a.x = new_x;
                        a.t += d;
                        a.n += d;
                        a.since += d;
                        AccelResult::Continue
                    }
                };
            }
        }
    }

    AccelResult::NotApplied
}

/// Plays days below a floor that trails intraday, until a limit, the target or a payout comes within
/// reach. Returns whether it played any.
///
/// The variables of the account are kept in local copies, which is much faster than `a`.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn run_intra_climb(
    ctx: &BracketContext,
    ph: &FastPhase,
    pf: &PhaseFast,
    s: &FastStrategy,
    a: &mut FastAccount,
    rng: &mut Rng,
    day_limit: i64,
) -> bool {
    let safe_hi = if ph.is_eval {
        ph.target - 1.0e-6
    } else {
        ph.quick_pay_x - 1.0e-6
    };
    // With costs above the target, `day_up_step` is negative. The balance has to be below the pass or
    // payout level before the day too.
    let day_up_pos = fmax(pf.day_up_step, 0.0);
    if a.x + day_up_pos >= safe_hi || a.t + 1 >= day_limit {
        return false;
    }

    let tpd = s.trades_per_day;
    let mut x = a.x;
    let mut m = a.m;
    let mut t = a.t;
    let mut n_days = 0i64;
    let mut k_trades = 0i64;
    let mut bits = a.bits;
    let mut nbits = a.nbits;
    let mv = pf.fixed_mv;
    let ec = pf.fixed_ec;
    let q = pf.fixed_q;
    let bc_u = s.br_c as usize;

    while t + 1 < day_limit
        && !(ph.has_floor_cap && m - ph.dd >= ph.floor_cap)
        && x + day_up_pos < safe_hi
    {
        let f = fmax(m - ph.dd, a.f_min);
        let down_room = x - f - 1.0e-6;
        // Several days at once must stay below the peak and also below the pass or payout level,
        // because the days in between are not tested. After a payout, or after a trade that came
        // back from the target, the peak is the higher one of the two.
        let up_room = fmin(m, safe_hi) - x;
        if down_room >= pf.day_down_step && up_room >= day_up_pos {
            let d_down = (down_room * pf.inv_day_down) as i64;
            let d_up = if pf.inv_day_up > 0.0 {
                (up_room * pf.inv_day_up) as i64
            } else {
                pf.d_cap_fair
            };
            let d_max = d_down.min(d_up).min(day_limit - t - 1).min(pf.d_cap_fair);
            if d_max >= 1 {
                let k_tr = d_max * tpd;
                let bm = if k_tr == 64 {
                    rng.next_u64()
                } else {
                    let ku = k_tr as u8;
                    if nbits < ku {
                        bits = rng.next_u64();
                        nbits = 64;
                    }
                    let w = bits & ((1u64 << ku) - 1);
                    bits >>= ku;
                    nbits -= ku;
                    w
                };
                let wins = bm.count_ones() as i64;
                x += ((2 * wins - k_tr) as f64) * mv - (k_tr as f64) * ec;
                t += d_max;
                n_days += d_max;
                k_trades += k_tr;
                continue;
            }
        }
        // Highest possible floor during the day.
        let f_max = if x + day_up_pos > m {
            fmax(x + day_up_pos - ph.dd, a.f_min)
        } else {
            f
        };
        if x - pf.day_down_step <= f_max + 1.0e-6 {
            break;
        }
        let mv_minus_q = mv - q;
        for _ in 0..tpd {
            x -= ec;
            if x + mv_minus_q <= m {
                if nbits == 0 {
                    bits = rng.next_u64();
                    nbits = 64;
                }
                let win = (bits & 1) != 0;
                bits >>= 1;
                nbits -= 1;
                if win {
                    x += mv;
                    if x > m {
                        m = x;
                    }
                } else {
                    x -= mv;
                }
            } else {
                let u_draw = rng.next_f64();
                if u_draw < 0.5 {
                    x += mv;
                    if x > m {
                        m = x;
                    }
                } else {
                    let mut lo = 0usize;
                    let mut hi = bc_u - 1;
                    while lo < hi {
                        let mid = (lo + hi + 1) >> 1;
                        if u_draw < ctx.peak_thresh[mid] {
                            lo = mid;
                        } else {
                            hi = mid - 1;
                        }
                    }
                    if lo > 0 {
                        let peak_x = x + q * (lo as f64);
                        if peak_x > m {
                            m = peak_x;
                        }
                    }
                    x -= mv;
                }
            }
        }
        t += 1;
        n_days += 1;
        k_trades += tpd;
    }

    if n_days > 0 {
        a.p += x - a.x;
        a.x = x;
        a.m = m;
        a.t = t;
        a.n += n_days;
        a.since += n_days;
        a.cost += (k_trades as f64) * ec;
        a.bits = bits;
        a.nbits = nbits;
        true
    } else {
        false
    }
}

/// Plays days of a funded account with a static floor and a daily profit cap, until the floor or a
/// payout comes within reach. Returns whether it played any.
#[inline(never)]
fn run_daycap_loop(
    ph: &FastPhase,
    pf: &PhaseFast,
    s: &FastStrategy,
    a: &mut FastAccount,
    rng: &mut Rng,
    day_limit: i64,
    tpd_mask: u64,
) -> bool {
    let f = ph.floor_level(a);
    let safe_lo = f + pf.day_down_step + 1.0e-6;
    let safe_hi = ph.quick_pay_x - ph.day_profit_cap - 1.0e-6;
    if a.t + 1 >= day_limit || a.x <= safe_lo || a.x >= safe_hi {
        return false;
    }

    let tpd = s.trades_per_day;
    let tu = tpd as u8;
    let mut x = a.x;
    let mut forfeit = a.forfeit;
    let mut t = a.t;
    let mut n_days = 0i64;
    let mut bits = a.bits;
    let mut nbits = a.nbits;
    let day_ec = (tpd as f64) * pf.fixed_ec;
    let d_lut = &pf.daycap_d;
    let f_lut = &pf.daycap_f;

    while t + 1 < day_limit && x > safe_lo && x < safe_hi {
        if nbits < tu {
            bits = rng.next_u64();
            nbits = 64;
        }
        let m = bits & tpd_mask;
        bits >>= tu;
        nbits -= tu;
        let wins = m.count_ones() as usize;
        x += d_lut[wins];
        forfeit += f_lut[wins];
        t += 1;
        n_days += 1;
    }

    if n_days > 0 {
        a.p += x - a.x;
        a.x = x;
        a.forfeit = forfeit;
        a.cost += (n_days as f64) * day_ec;
        a.t = t;
        a.n += n_days;
        a.since += n_days;
        a.bits = bits;
        a.nbits = nbits;
        true
    } else {
        false
    }
}

/// Plays several days with one draw, if the balance cannot reach a limit, the target or a payout in
/// that time. Returns whether it did.
///
/// The number of wins comes from random bits if both results of a trade are equally likely, and else
/// from a table for 4 or 16 trades.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn try_multiday_leap(
    ctx: &BracketContext,
    ph: &FastPhase,
    pf: &PhaseFast,
    s: &FastStrategy,
    a: &mut FastAccount,
    rng: &mut Rng,
    rem_days: i64,
    fair_sym: bool,
) -> bool {
    let tpd = s.trades_per_day;
    let f = ph.floor_level(a);
    let down_room = a.x - f - 1.0e-6;

    let mut up_bound = if ph.is_personal {
        f64::INFINITY
    } else if ph.is_eval {
        ph.target - 1.0e-6
    } else {
        let f_after = ph.pay_floor_after.map_or(f, |fa| fmax(fa, f));
        let need_x = fmax(f_after + s.payout_keep + ph.pay_min, pf.pay_trigger_x);
        need_x - 1.0e-6
    };

    if !ph.floor_is_fixed(a) {
        let m_lim = if ph.dd_gross { a.m - a.wd } else { a.m };
        if m_lim < up_bound {
            up_bound = m_lim;
        }
    }

    let up_room = up_bound - a.x;
    let rem_leap = rem_days - 1;
    if down_room < pf.day_down_step || up_room < fmax(pf.day_up_step, 0.0) || rem_leap < 1 {
        return false;
    }

    let d_down = (down_room * pf.inv_day_down) as i64;
    let d_up = if pf.inv_day_up > 0.0 {
        (up_room * pf.inv_day_up) as i64
    } else {
        pf.d_cap_fair
    };
    let mut d_max = d_down.min(d_up).min(rem_leap);

    if fair_sym && d_max >= 1 {
        if d_max > pf.d_cap_fair {
            d_max = pf.d_cap_fair;
        }
        let k_tr = d_max * tpd;
        let bits = if k_tr == 64 {
            rng.next_u64()
        } else {
            let ku = k_tr as u8;
            if a.nbits < ku {
                a.bits = rng.next_u64();
                a.nbits = 64;
            }
            let m = a.bits & ((1u64 << ku) - 1);
            a.bits >>= ku;
            a.nbits -= ku;
            m
        };
        let wins = bits.count_ones() as i64;
        let dx = ((2 * wins - k_tr) as f64) * pf.fixed_mv - (k_tr as f64) * pf.fixed_ec;
        a.x += dx;
        a.p += dx;
        a.cost += (k_tr as f64) * pf.fixed_ec;
        a.n += d_max;
        a.since += d_max;
        a.t += d_max;
        return true;
    }

    if !fair_sym && d_max >= 1 {
        let k_avail = d_max * tpd;
        let (k_tr, wins) = if k_avail >= 16 && (16 % tpd == 0) {
            (16, ctx.binom16.sample(rng.next_f64()))
        } else if k_avail >= 4 && (4 % tpd == 0) {
            (4, ctx.binom4.sample(rng.next_f64()))
        } else {
            (0, 0)
        };
        if k_tr > 0 {
            let d_step = k_tr / tpd;
            let losses = k_tr - wins;
            let dx = (wins as f64) * pf.fixed_win_mv
                - (losses as f64) * pf.fixed_loss_mv
                - (k_tr as f64) * pf.fixed_ec;
            a.x += dx;
            a.p += dx;
            a.cost += (k_tr as f64) * pf.fixed_ec;
            a.n += d_step;
            a.since += d_step;
            a.t += d_step;
            return true;
        }
    }
    false
}

/// Runs one path. The generic version is [`propfirm_simulator_core::account::run_path_with`].
#[inline]
fn run_bracket_path(
    plan: &FastPlan,
    s: &FastStrategy,
    ctx: &BracketContext,
    pseed: u64,
) -> PathRecord {
    let mut rng = Rng::from_seed(pseed);
    let mut a = FastAccount::new(pseed);
    let mut rec = PathRecord::default();
    let mut act_fee = 0.0;
    let mut reason = EndReason::Horizon;

    let tpd = s.trades_per_day;
    let tpd_mask = if tpd <= 32 {
        (1u64 << (tpd as u32)) - 1
    } else {
        0
    };
    let fair_sym = s.br_u == 0.5 && s.br_a == s.br_c;

    for pi in 0..plan.nphases {
        let ph = &plan.phases[pi];
        let pf = &ctx.pfast[pi];
        a.start_phase();
        if !ph.is_eval {
            rec.passed = true;
        }

        let mut day_limit = if ph.is_eval {
            s.eval_give_up_days
        } else {
            s.max_days
        };
        if ph.is_eval
            && let Some(limit) = ph.max_days_trading
        {
            day_limit = day_limit.min(limit);
        }

        let outcome = loop {
            let rem_days = day_limit - a.t;

            if pf.has_corridor {
                match try_corridor_jump(ph, pf, s, &mut a, &mut rec, &mut rng, rem_days) {
                    AccelResult::NotApplied => {}
                    AccelResult::Continue => continue,
                    AccelResult::Done(out) => break out,
                }
            }

            if pf.can_intra_fast
                && !ph.floor_is_fixed(&a)
                && run_intra_climb(ctx, ph, pf, s, &mut a, &mut rng, day_limit)
            {
                continue;
            }

            if pf.can_daycap_fast
                && run_daycap_loop(ph, pf, s, &mut a, &mut rng, day_limit, tpd_mask)
            {
                continue;
            }

            if pf.can_multiday
                && try_multiday_leap(ctx, ph, pf, s, &mut a, &mut rng, rem_days, fair_sym)
            {
                continue;
            }

            a.x_day = a.x;
            a.entries = 0;
            a.dll_hit = false;

            let mut did_day_fast = false;
            if pf.can_day_popcnt {
                let nc = if pf.single_nc {
                    pf.fixed_nc
                } else {
                    ph.contracts_for_entry(s, a.x_day, s.contracts)
                };
                if nc > 0.0 {
                    let (ec, mv, max_loss, max_gain) = if pf.single_nc {
                        (pf.fixed_ec, pf.fixed_mv, pf.day_down_step, pf.day_up_step)
                    } else {
                        let ec = nc * s.cost_per_c;
                        let mv = nc * s.tick_value * s.br_step_ticks * (s.br_c as f64);
                        (ec, mv, (tpd as f64) * (ec + mv), (tpd as f64) * (mv - ec))
                    };
                    // The day starts at the current balance, so its highest one is not below that,
                    // even if the costs exceed the target.
                    let max_gain = fmax(max_gain, 0.0);
                    let safe_trail = ph.dd_ref != DdRef::Intraday
                        || ph.floor_is_fixed(&a)
                        || (if ph.dd_gross { a.x + a.wd } else { a.x }) + max_gain <= a.m;
                    if safe_trail {
                        let f = ph.floor_level(&a);
                        let safe_low =
                            ph.breach != BreachTiming::Intraday || a.x - max_loss > f + kv::TOL;
                        let safe_high = !ph.is_eval
                            || !s.stop_at_target
                            || a.x + max_gain < ph.target - kv::TOL;
                        if safe_low && safe_high {
                            let tu = tpd as u8;
                            if a.nbits < tu {
                                a.bits = rng.next_u64();
                                a.nbits = 64;
                            }
                            let m = a.bits & tpd_mask;
                            a.bits >>= tu;
                            a.nbits -= tu;
                            let wins = m.count_ones() as i64;
                            a.x += ((2 * wins - tpd) as f64) * mv - (tpd as f64) * ec;
                            a.cost += (tpd as f64) * ec;
                            a.entries = tpd;
                            did_day_fast = true;
                        }
                    }
                }
            }

            if !did_day_fast {
                while s.may_enter(&a, tpd) {
                    let Some(want) = s.entry_size(ph, &a) else {
                        break;
                    };
                    let nc = if pf.single_nc && want == s.contracts {
                        pf.fixed_nc
                    } else {
                        ph.contracts_for_entry(s, a.x_day, want)
                    };
                    if nc <= 0.0 {
                        break;
                    }
                    a.entries += 1;
                    let entry_cost = nc * s.cost_per_c;
                    a.x -= entry_cost;
                    a.cost += entry_cost;
                    if entry_cost > 0.0
                        && ph.breach == BreachTiming::Intraday
                        && kv::le(a.x, ph.floor_level(&a))
                    {
                        a.failed = true;
                        break;
                    }
                    bracket_trade_exact(ctx, ph, s, &mut a, nc, &mut rng);
                }
            }

            let out = end_of_day(ph, s, &mut a, &mut rec);
            if out != FastDayOutcome::Continue {
                break out;
            }
        };

        if ph.is_eval {
            rec.t_eval += a.t;
        } else {
            rec.t_funded += a.t;
            rec.x_end = a.x;
            rec.cost_funded = a.cost;
            rec.forfeit_funded = a.forfeit;
            rec.fill_adj_funded = a.fill_adj;
        }
        if ph.is_personal {
            rec.net = a.x;
        }

        match outcome {
            FastDayOutcome::Passed => {
                if pi + 1 < plan.nphases && !plan.phases[pi + 1].is_eval && plan.phases[pi].is_eval
                {
                    act_fee += plan.fee_activation;
                }
            }
            FastDayOutcome::Ended(r) => {
                reason = r;
                break;
            }
            FastDayOutcome::Continue => unreachable!(),
        }
    }

    rec.reason = reason;
    finish_path_fees(plan, &mut rec, act_fee);
    rec
}

/// Runs the paths from `first` on, one for each entry of `nets_out`, which gets what they earned.
pub fn run_bracket_block_with_ctx(
    plan: &FastPlan,
    s: &FastStrategy,
    ctx: &BracketContext,
    seed: u64,
    first: usize,
    nets_out: &mut [f64],
) -> Summary {
    let mut sum = Summary::default();
    for (j, net_slot) in nets_out.iter_mut().enumerate() {
        let rec = run_bracket_path(plan, s, ctx, path_seed(seed, first + j));
        sum.add(&rec);
        *net_slot = rec.net_total();
    }
    sum
}

/// Like [`run_bracket_block_with_ctx`], for a single block.
pub fn run_bracket_block(
    plan: &FastPlan,
    s: &FastStrategy,
    seed: u64,
    first: usize,
    nets_out: &mut [f64],
) -> Summary {
    let ctx = BracketContext::new(plan, s);
    run_bracket_block_with_ctx(plan, s, &ctx, seed, first, nets_out)
}
