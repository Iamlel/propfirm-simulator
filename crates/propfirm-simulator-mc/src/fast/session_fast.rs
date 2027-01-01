//! The fast engine for `session`.
//!
//! **No limit moves during the session** (the floor is static, trails at the end of the day or is
//! locked). The highest one of floor, daily loss limit and stop is the barrier. The final price is
//! drawn first. A continuous path between two prices above the barrier touches it with a known
//! probability (Brownian bridge). If it does not, the steps in between do not matter, and most
//! sessions are done. Otherwise the steps are drawn, to find the first one beyond the barrier.
//!
//! Those steps come from a path that touches the barrier. Mirrored at the barrier from the first
//! touch on, it is an ordinary path to the mirrored end point (reflection principle), which is easy
//! to draw.
//!
//! **The floor trails intraday and is not locked.** Every step is drawn, two at a time.
//!
//! Proof: Theorem 3 in `docs/rule_math.tex`.

use propfirm_simulator_core::{BreachTiming, DdRef, DllAction, EndReason, PathRecord, kv};

use crate::fast::{
    FastAccount, FastDayOutcome, FastPhase, FastPlan, FastStrategy, end_of_day, finish_path_fees,
    fmax, fmin,
};
use crate::rng::{Rng, path_seed};
use crate::stats::Summary;

/// Values that are the same for all sessions of a simulation. Prices are in ticks.
pub struct SessionContext {
    /// Steps per session.
    pub steps: usize,
    /// Drift over the whole session, for a trade in its direction.
    pub mu_total: f64,
    /// Standard deviation of a step.
    pub sigma_step: f64,
    /// Standard deviation of the whole session.
    pub sigma_total: f64,
    /// 1 / variance of a step, or zero.
    pub inv_step_var: f64,
    /// 1 / variance of the whole session, or zero.
    pub inv_total_var: f64,
    /// 1 / dollars per tick.
    pub inv_tv: f64,
    /// `1 / r` for `r` remaining steps.
    pub inv_r: Vec<f64>,
    /// Standard deviation of the next step when the end is known and `r` steps remain.
    pub bridge_sd: Vec<f64>,
}

/// `u >= exp(-x)` for `x > 0`.
///
/// `exp(x)` is larger than the first terms of its series, which decide most cases without the
/// exponential function.
#[inline(always)]
fn uniform_ge_exp_neg(u: f64, x: f64) -> bool {
    if x > 45.0 {
        return true;
    }
    let x2 = x * x;
    let poly = 1.0 + x + 0.5 * x2 + (1.0 / 6.0) * x2 * x;
    if u * poly >= 1.0 {
        return true;
    }
    u >= (-x).exp()
}

impl SessionContext {
    /// Computes the values for a strategy.
    pub fn new(s: &FastStrategy) -> Self {
        let steps = s.se_steps.max(0) as usize;
        let sigma_step = s.se_vol_dt;
        let mu_total = (steps as f64) * s.se_drift_step;
        let sigma_total = (steps as f64).sqrt() * sigma_step;
        let step_var = sigma_step * sigma_step;
        let total_var = (steps as f64) * step_var;
        let inv_step_var = if step_var > 0.0 { 1.0 / step_var } else { 0.0 };
        let inv_total_var = if total_var > 0.0 {
            1.0 / total_var
        } else {
            0.0
        };
        let inv_tv = if s.tick_value > 0.0 {
            1.0 / s.tick_value
        } else {
            0.0
        };

        let mut inv_r = vec![0.0; steps + 1];
        let mut bridge_sd = vec![0.0; steps + 1];
        for r in 2..=steps {
            let rf = r as f64;
            inv_r[r] = 1.0 / rf;
            bridge_sd[r] = ((rf - 1.0) / rf).sqrt() * sigma_step;
        }

        Self {
            steps,
            mu_total,
            sigma_step,
            sigma_total,
            inv_step_var,
            inv_total_var,
            inv_tv,
            inv_r,
            bridge_sd,
        }
    }
}

/// Draws the steps of a path that touches the barrier `eff_lim` and ends above it. Returns the equity
/// at the first step at or beyond the barrier, or `None` if it was only touched between two steps.
///
/// `a0` and `b` are the distances of the start and the end from the barrier in ticks. The loop draws
/// the mirrored path `w`, which ends at `-b`. After the first touch the real path is `-w`.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn session_bridge_reflected(
    ctx: &SessionContext,
    x0: f64,
    eff_lim: f64,
    scale: f64,
    a0: f64,
    b: f64,
    rng: &mut Rng,
) -> Option<f64> {
    let target = -b;
    let mut w = a0;
    let mut crossed = false;
    let steps = ctx.steps;
    let mut k = 1usize;

    while k < steps {
        let r = steps - k + 1;
        let (g0, g1, have_two) = if k + 1 < steps {
            let (u0, u1) = rng.next_gaussian_pair();
            (u0, u1, true)
        } else {
            (rng.next_gaussian(), 0.0, false)
        };

        let w_new = w + (target - w) * ctx.inv_r[r] + ctx.bridge_sd[r] * g0;
        if !crossed {
            if w_new <= 0.0 {
                crossed = true;
                if w_new == 0.0 {
                    return Some(eff_lim);
                }
            } else {
                let ex = 2.0 * w * w_new * ctx.inv_step_var;
                if !uniform_ge_exp_neg(rng.next_f64(), ex) {
                    return Some(x0 + scale * (-w_new - a0));
                }
            }
        } else if w_new >= 0.0 {
            return Some(x0 + scale * (-w_new - a0));
        }
        w = w_new;
        k += 1;

        if !have_two {
            break;
        }

        let r2 = steps - k + 1;
        let w_new2 = w + (target - w) * ctx.inv_r[r2] + ctx.bridge_sd[r2] * g1;
        if !crossed {
            if w_new2 <= 0.0 {
                crossed = true;
                if w_new2 == 0.0 {
                    return Some(eff_lim);
                }
            } else {
                let ex = 2.0 * w * w_new2 * ctx.inv_step_var;
                if !uniform_ge_exp_neg(rng.next_f64(), ex) {
                    return Some(x0 + scale * (-w_new2 - a0));
                }
            }
        } else if w_new2 >= 0.0 {
            return Some(x0 + scale * (-w_new2 - a0));
        }
        w = w_new2;
        k += 1;
    }

    None
}

/// Draws the steps of a path that ends beyond the barrier (`b <= 0`), and returns the equity at the
/// first step at or beyond it. `a0` and `b` are as in [`session_bridge_reflected`].
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn session_bridge_breach(
    ctx: &SessionContext,
    x0: f64,
    scale: f64,
    a0: f64,
    b: f64,
    rng: &mut Rng,
) -> f64 {
    let mut w = a0;
    let steps = ctx.steps;
    let mut k = 1usize;
    while k < steps {
        let r = steps - k + 1;
        if k + 1 < steps {
            let (g0, g1) = rng.next_gaussian_pair();
            w = w + (b - w) * ctx.inv_r[r] + ctx.bridge_sd[r] * g0;
            if w <= 0.0 {
                return x0 + scale * (w - a0);
            }
            let r2 = r - 1;
            w = w + (b - w) * ctx.inv_r[r2] + ctx.bridge_sd[r2] * g1;
            if w <= 0.0 {
                return x0 + scale * (w - a0);
            }
            k += 2;
        } else {
            w = w + (b - w) * ctx.inv_r[r] + ctx.bridge_sd[r] * rng.next_gaussian();
            if w <= 0.0 {
                return x0 + scale * (w - a0);
            }
            k += 1;
        }
    }
    x0 + scale * (b - a0)
}

/// Plays a session in which no limit moves.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn session_trade_bridge(
    ctx: &SessionContext,
    ph: &FastPhase,
    s: &FastStrategy,
    a: &mut FastAccount,
    nc: f64,
    scale: f64,
    intraday_breach: bool,
    rng: &mut Rng,
) {
    let sign = if rng.next_f64() < s.se_p_correct {
        1.0
    } else {
        -1.0
    };
    let x0 = a.x;
    let breach_lim = if intraday_breach {
        ph.floor_level(a) + kv::TOL
    } else {
        f64::NEG_INFINITY
    };
    let dll_lim = if ph.dll > 0.0 {
        a.x_day - ph.dll + kv::TOL
    } else {
        f64::NEG_INFINITY
    };
    let has_stop = s.se_stop_ticks > 0.0;
    let stop_lim = if has_stop {
        x0 - scale * s.se_stop_ticks
    } else {
        f64::NEG_INFINITY
    };
    let risk_lim = fmax(breach_lim, dll_lim);
    let eff_lim = fmax(risk_lim, stop_lim);

    let inv_scale = if nc == 1.0 {
        ctx.inv_tv
    } else {
        ctx.inv_tv / nc
    };
    let a0 = (x0 - eff_lim) * inv_scale;

    if a0 <= 0.0 || ctx.steps < 2 || ctx.sigma_step <= 0.0 {
        session_trade_stepwise_inner(ph, s, a, scale, sign, breach_lim, rng);
        return;
    }

    let b = a0 + sign * ctx.mu_total + ctx.sigma_total * rng.next_gaussian();

    let hit_equity = if b > 0.0 {
        let exponent = 2.0 * a0 * b * ctx.inv_total_var;
        if exponent > 45.0 || uniform_ge_exp_neg(rng.next_f64(), exponent) {
            a.x = x0 + scale * (b - a0);
            return;
        }
        match session_bridge_reflected(ctx, x0, eff_lim, scale, a0, b, rng) {
            Some(e) => e,
            None => {
                a.x = x0 + scale * (b - a0);
                return;
            }
        }
    } else {
        session_bridge_breach(ctx, x0, scale, a0, b, rng)
    };

    // The same order as in the generic engine: the stop fills first, then the floor is tested, then
    // the daily loss limit.
    let e = if has_stop && hit_equity < stop_lim {
        a.fill_adj += stop_lim - hit_equity;
        stop_lim
    } else {
        hit_equity
    };
    a.x = e;
    if intraday_breach && e <= breach_lim {
        a.failed = true;
    } else if ph.dll > 0.0 && e <= dll_lim + 1.0e-6 && kv::le(e - a.x_day, -ph.dll) {
        match ph.dll_action {
            DllAction::Hard => a.failed = true,
            DllAction::Soft => a.dll_hit = true,
        }
    }
}

/// Plays a session step by step. `breach_lim` is the floor at the start.
#[inline(never)]
fn session_trade_stepwise_inner(
    ph: &FastPhase,
    s: &FastStrategy,
    a: &mut FastAccount,
    scale: f64,
    sign: f64,
    mut breach_lim: f64,
    rng: &mut Rng,
) {
    let drift = sign * s.se_drift_step;
    let vol_dt = s.se_vol_dt;
    let stop_ticks = s.se_stop_ticks;
    let steps = s.se_steps;
    let x0 = a.x;

    let intraday_trail = ph.dd_ref == DdRef::Intraday;
    let intraday_breach = ph.breach == BreachTiming::Intraday;

    // Only the floor can end the session, and it does not move.
    if !intraday_trail && ph.dll <= 0.0 && stop_ticks <= 0.0 {
        let drift_usd = scale * drift;
        let vol_usd = scale * vol_dt;
        let mut eq = x0;
        let pairs = steps >> 1;
        for _ in 0..pairs {
            let (g0, g1) = rng.next_gaussian_pair();
            eq += drift_usd + vol_usd * g0;
            if eq <= breach_lim {
                a.x = eq;
                a.failed = true;
                return;
            }
            eq += drift_usd + vol_usd * g1;
            if eq <= breach_lim {
                a.x = eq;
                a.failed = true;
                return;
            }
        }
        if (steps & 1) != 0 {
            eq += drift_usd + vol_usd * rng.next_gaussian();
            if eq <= breach_lim {
                a.x = eq;
                a.failed = true;
                return;
            }
        }
        a.x = eq;
        return;
    }

    // All limits.
    let dll_lim = if ph.dll > 0.0 {
        a.x_day - ph.dll + kv::TOL
    } else {
        f64::NEG_INFINITY
    };
    let has_dll = ph.dll > 0.0;
    let has_stop = stop_ticks > 0.0;
    let stop_neg = -stop_ticks;
    let wd_off = if ph.dd_gross { a.wd } else { 0.0 };
    let mut m = a.m;
    let mut z = 0.0;

    let mut rem = steps;
    while rem > 0 {
        let (g0, g1, two) = if rem >= 2 {
            let (a0, a1) = rng.next_gaussian_pair();
            (a0, a1, true)
        } else {
            (rng.next_gaussian(), 0.0, false)
        };

        rem -= 1;
        z += drift + vol_dt * g0;
        let mut model_exit = rem == 0;
        if has_stop && z <= stop_neg {
            a.fill_adj += scale * (stop_neg - z);
            z = stop_neg;
            model_exit = true;
        }
        let e = x0 + scale * z;
        if intraday_trail {
            let reference = e + wd_off;
            if reference > m {
                m = reference;
                if intraday_breach {
                    breach_lim = fmax(fmin(reference - ph.dd, ph.floor_cap), a.f_min) + kv::TOL;
                }
            }
        }
        if e <= breach_lim {
            a.m = m;
            a.x = e;
            a.failed = true;
            return;
        }
        if has_dll && e <= dll_lim + 1.0e-6 && kv::le(e - a.x_day, -ph.dll) {
            a.m = m;
            a.x = e;
            match ph.dll_action {
                DllAction::Hard => a.failed = true,
                DllAction::Soft => a.dll_hit = true,
            }
            return;
        }
        if model_exit {
            a.m = m;
            a.x = e;
            return;
        }

        if !two {
            break;
        }

        rem -= 1;
        z += drift + vol_dt * g1;
        let mut model_exit = rem == 0;
        if has_stop && z <= stop_neg {
            a.fill_adj += scale * (stop_neg - z);
            z = stop_neg;
            model_exit = true;
        }
        let e = x0 + scale * z;
        if intraday_trail {
            let reference = e + wd_off;
            if reference > m {
                m = reference;
                if intraday_breach {
                    breach_lim = fmax(fmin(reference - ph.dd, ph.floor_cap), a.f_min) + kv::TOL;
                }
            }
        }
        if e <= breach_lim {
            a.m = m;
            a.x = e;
            a.failed = true;
            return;
        }
        if has_dll && e <= dll_lim + 1.0e-6 && kv::le(e - a.x_day, -ph.dll) {
            a.m = m;
            a.x = e;
            match ph.dll_action {
                DllAction::Hard => a.failed = true,
                DllAction::Soft => a.dll_hit = true,
            }
            return;
        }
        if model_exit {
            a.m = m;
            a.x = e;
            return;
        }
    }
}

/// Plays a session after its costs are paid.
#[inline(always)]
fn session_trade_fast(
    ctx: &SessionContext,
    ph: &FastPhase,
    s: &FastStrategy,
    a: &mut FastAccount,
    nc: f64,
    scale: f64,
    rng: &mut Rng,
) {
    let intraday_trail =
        ph.dd_ref == DdRef::Intraday && !(ph.has_floor_cap && a.m - ph.dd >= ph.floor_cap);
    let intraday_breach = ph.breach == BreachTiming::Intraday;

    // Nothing is tested during the session, so only its end matters.
    if !intraday_trail && !intraday_breach && ph.dll <= 0.0 && s.se_stop_ticks <= 0.0 {
        let sign = if rng.next_f64() < s.se_p_correct {
            1.0
        } else {
            -1.0
        };
        let z = sign * ctx.mu_total + ctx.sigma_total * rng.next_gaussian();
        a.x += scale * z;
        return;
    }

    // No limit moves during the session.
    if !intraday_trail {
        session_trade_bridge(ctx, ph, s, a, nc, scale, intraday_breach, rng);
        return;
    }

    // The floor trails intraday.
    let sign = if rng.next_f64() < s.se_p_correct {
        1.0
    } else {
        -1.0
    };
    let breach_lim = if intraday_breach {
        ph.floor_level(a) + kv::TOL
    } else {
        f64::NEG_INFINITY
    };
    session_trade_stepwise_inner(ph, s, a, scale, sign, breach_lim, rng);
}

/// Runs one path. The generic version is [`propfirm_simulator_core::account::run_path_with`].
#[inline]
fn run_session_path(
    plan: &FastPlan,
    s: &FastStrategy,
    ctx: &SessionContext,
    pseed: u64,
) -> PathRecord {
    let mut rng = Rng::from_seed(pseed);
    let mut a = FastAccount::new(pseed);
    let mut rec = PathRecord::default();
    let mut act_fee = 0.0;
    let mut reason = EndReason::Horizon;

    for pi in 0..plan.nphases {
        let ph = &plan.phases[pi];
        a.start_phase();
        if !ph.is_eval {
            rec.passed = true;
        }
        let outcome = loop {
            a.x_day = a.x;
            a.entries = 0;
            a.dll_hit = false;

            if s.may_enter(&a, 1)
                && let Some(want) = s.entry_size(ph, &a)
            {
                let nc = ph.contracts_for_entry(s, a.x_day, want);
                if nc > 0.0 {
                    a.entries = 1;
                    let ec = nc * s.cost_per_c;
                    a.x -= ec;
                    a.cost += ec;
                    if ec > 0.0
                        && ph.breach == BreachTiming::Intraday
                        && kv::le(a.x, ph.floor_level(&a))
                    {
                        a.failed = true;
                    } else {
                        session_trade_fast(ctx, ph, s, &mut a, nc, nc * s.tick_value, &mut rng);
                    }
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
pub fn run_session_block_with_ctx(
    plan: &FastPlan,
    s: &FastStrategy,
    ctx: &SessionContext,
    seed: u64,
    first: usize,
    nets_out: &mut [f64],
) -> Summary {
    let mut sum = Summary::default();
    for (j, net_slot) in nets_out.iter_mut().enumerate() {
        let rec = run_session_path(plan, s, ctx, path_seed(seed, first + j));
        sum.add(&rec);
        *net_slot = rec.net_total();
    }
    sum
}

/// Like [`run_session_block_with_ctx`], for a single block.
pub fn run_session_block(
    plan: &FastPlan,
    s: &FastStrategy,
    seed: u64,
    first: usize,
    nets_out: &mut [f64],
) -> Summary {
    let ctx = SessionContext::new(s);
    run_session_block_with_ctx(plan, s, &ctx, seed, first, nets_out)
}
