//! Plays a `bracket` trade without walking its steps: draws where it ends, and its highest price.
//!
//! The walk starts at 0 and gains or loses one step at a time, up with probability $u$. It wins at
//! $+c$ and loses at a lower barrier: the stop at $-a$, the daily loss limit or the drawdown floor,
//! whichever is closest. $P(l, c)$ is the probability of reaching $+c$ before $-l$, see
//! [`win_probability`].
//!
//! **The floor does not move during the trade** (`dd_ref` is `static` or `eod`). The barrier is a
//! fixed number of steps $l$ away, and the trade wins with probability $P(l, c)$. One random number
//! decides.
//!
//! **The floor trails intraday.** The barrier $B(k)$ depends on the highest level $k$ so far. A walk
//! at a new high $k$ reaches $k + 1$ before the barrier with probability $P(k - B(k), 1)$. If it does
//! not, its highest level is exactly $k$ and it ends at $B(k)$. The product of these probabilities is
//! the probability of reaching each level, so one random number again decides the highest level and
//! the end. While the barrier stands still (below the old peak, or after the floor has locked),
//! many levels are one step of this calculation, and `invert_peak` finds the highest one.
//!
//! Proof: Theorem 1 in `docs/rule_math.tex`.

use propfirm_simulator_core::kv::TOL;
use propfirm_simulator_core::{BreachTiming, DdRef, TradeContext};

use crate::bracket::{BracketParams, win_probability};
use crate::rng::Rng;

/// Number of steps of `q` dollars from the balance `x0` down to the level `thresh`, at most `limit`.
///
/// `limit` is the distance of another barrier, usually the stop. It also keeps the number small
/// enough for an `i64` when the level is very far away. `None` means that the balance is already at
/// the level.
#[inline(always)]
pub(crate) fn steps_to_threshold(x0: f64, thresh: f64, q: f64, limit: i64) -> Option<i64> {
    let line = thresh + TOL;
    if x0 <= line {
        return None;
    }
    if x0 - q * (limit as f64) > line {
        return Some(limit);
    }
    // The division can be off by one because of rounding. The comparison is what counts.
    let mut k = (((x0 - thresh - TOL) / q).ceil() as i64).clamp(1, limit);
    while k > 1 && x0 - q * ((k - 1) as f64) <= line {
        k -= 1;
    }
    while k < limit && x0 - q * (k as f64) > line {
        k += 1;
    }
    Some(k)
}

/// Number of steps of `q` dollars from `x_ref` until the peak `m0` is exceeded, at most `limit`.
#[inline(always)]
pub(crate) fn steps_to_new_peak(x_ref: f64, m0: f64, q: f64, limit: i64) -> i64 {
    if x_ref >= m0 {
        return 1;
    }
    if x_ref + q * (limit as f64) <= m0 {
        return limit;
    }
    let mut k = (((m0 - x_ref) / q).floor() as i64)
        .saturating_add(1)
        .clamp(1, limit);
    while k > 1 && x_ref + q * ((k - 1) as f64) > m0 {
        k -= 1;
    }
    while k < limit && x_ref + q * (k as f64) <= m0 {
        k += 1;
    }
    k
}

/// The barrier $B(k)$ in steps from the entry when the highest level so far is `peak`. `None` means
/// that the walk is already at the barrier when it reaches `peak`.
#[inline(always)]
fn lower_barrier_at_peak(
    ctx: &TradeContext<'_>,
    a: i64,
    q: f64,
    peak: i64,
    dll_step: Option<i64>,
) -> Option<i64> {
    let x0 = ctx.account.x;
    let mut low = -a;
    if let Some(d_step) = dll_step
        && -d_step > low
    {
        low = -d_step;
    }
    if ctx.phase.floor.breach == BreachTiming::Intraday {
        let mut m_peak = ctx.account.m;
        if peak > 0 {
            let x_ref = if ctx.phase.floor.gross {
                x0 + ctx.account.wd
            } else {
                x0
            };
            let ref_peak = x_ref + q * (peak as f64);
            if ref_peak > m_peak {
                m_peak = ref_peak;
            }
        }
        let mut f = m_peak - ctx.phase.floor.dd;
        if let Some(cap) = ctx.phase.floor.cap
            && f > cap
        {
            f = cap;
        }
        if f < ctx.account.f_min {
            f = ctx.account.f_min;
        }
        // The first step below `peak` that reaches the floor, if it comes before `low`.
        let line = f + TOL;
        let eq_at_peak = x0 + q * (peak as f64);
        if eq_at_peak <= line {
            return None;
        }
        if x0 + q * (low as f64) <= line {
            let limit = peak - low;
            let mut drop = (((eq_at_peak - f - TOL) / q).ceil() as i64).clamp(1, limit);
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

/// Highest level of a walk that starts `a` steps above a fixed barrier and does not reach `+c`: the
/// largest `j` below `c` with `v < P(a, j)`.
///
/// `v` is the random number that decided against the target, so `v >= P(a, c)`.
#[inline]
pub(crate) fn invert_peak(u: f64, a: i64, c: i64, v: f64) -> i64 {
    if u == 0.5 {
        let af = a as f64;
        // Here P(a, j) = a / (a + j), which can be solved for j.
        let mut j = (af / v - af).floor().clamp(0.0, (c - 1) as f64) as i64;
        while j > 0 && v * ((a + j) as f64) >= af {
            j -= 1;
        }
        while j + 1 < c && v * ((a + j + 1) as f64) < af {
            j += 1;
        }
        return j;
    }
    let (mut lo, mut hi) = (0i64, c - 1);
    while lo < hi {
        let mid = (lo + hi + 1) >> 1;
        if v < win_probability(u, a, mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// Plays one trade. It walks step by step only when the entry is already at a barrier.
#[inline]
pub fn trade_exact(p: &BracketParams, ctx: &mut TradeContext<'_>, rng: &mut Rng) {
    let a = p.a;
    let c = p.c;
    let step_ticks = p.step_ticks;
    let u = p.u;
    let at = |k: i64| (k as f64) * step_ticks;

    // Win or loss with a barrier `low` steps below. If both are equally likely, one bit is enough.
    let draw_win = |ctx: &mut TradeContext<'_>, rng: &mut Rng, low: i64| -> bool {
        if u == 0.5 && low == c {
            ctx.next_coin(|| rng.next_u64())
        } else if low == a {
            rng.next_f64() < p.p_win_nominal
        } else {
            rng.next_f64() < win_probability(u, low, c)
        }
    };

    // The trade is a single step, whatever the barriers.
    if a == 1 && c == 1 {
        let win = draw_win(ctx, rng, 1);
        ctx.step(at(if win { 1 } else { -1 }), true);
        return;
    }

    let q = ctx.scale * step_ticks;
    if q <= 0.0 {
        p.trade_stepwise(ctx, rng);
        return;
    }

    let x0 = ctx.account.x;
    let dll = ctx.phase.daily.dll;
    let dll_step = if dll > 0.0 {
        match steps_to_threshold(x0, ctx.account.x_day - dll, q, a) {
            Some(k) => Some(k),
            None => {
                p.trade_stepwise(ctx, rng);
                return;
            }
        }
    } else {
        None
    };
    // Distance to the stop or the daily loss limit, whichever is closer.
    let low_fixed = dll_step.map_or(a, |d| d.min(a));
    let intraday_breach = ctx.phase.floor.breach == BreachTiming::Intraday;

    // The floor does not move during the trade.
    if ctx.phase.floor.ref_kind != DdRef::Intraday {
        let mut low = low_fixed;
        if intraday_breach {
            let f = ctx.phase.floor.level(ctx.account);
            // The floor only matters if it is reached before the other barriers.
            if x0 - q * (low as f64) <= f + TOL {
                let Some(br_step) = steps_to_threshold(x0, f, q, low) else {
                    p.trade_stepwise(ctx, rng);
                    return;
                };
                low = br_step;
            }
        }
        let win = draw_win(ctx, rng, low);
        ctx.step(at(if win { c } else { -low }), true);
        return;
    }

    // The floor trails intraday.
    let x_ref = if ctx.phase.floor.gross {
        x0 + ctx.account.wd
    } else {
        x0
    };
    let m0 = ctx.account.m;
    let dd = ctx.phase.floor.dd;
    let cap = ctx.phase.floor.cap.unwrap_or(f64::INFINITY);

    // The floor stays below the stop or daily loss limit even at the highest level of a losing trade
    // (c - 1). The barrier does not move then, but the peak still has to be drawn.
    let m_hi = (x_ref + q * ((c - 1) as f64)).max(m0);
    let f_hi = (m_hi - dd).min(cap).max(ctx.account.f_min);
    if !intraday_breach || x0 - q * (low_fixed as f64) > f_hi + TOL {
        if x_ref + q * (c as f64) <= m0 {
            // The trade cannot make a new peak.
            let win = draw_win(ctx, rng, low_fixed);
            ctx.step(at(if win { c } else { -low_fixed }), true);
            return;
        }
        let v = rng.next_f64();
        let p_win = if low_fixed == a {
            p.p_win_nominal
        } else {
            win_probability(u, low_fixed, c)
        };
        if v < p_win {
            ctx.step(at(c), true);
            return;
        }
        let peak = invert_peak(u, low_fixed, c, v);
        if peak > 0 {
            ctx.step(at(peak), false);
        }
        ctx.step(at(-low_fixed), true);
        return;
    }

    // The floor can end the trade.
    let b0 = match lower_barrier_at_peak(ctx, a, q, 0, dll_step) {
        Some(b0) if b0 < 0 => b0,
        _ => {
            p.trade_stepwise(ctx, rng);
            return;
        }
    };

    // First level above the old peak, at most the target.
    let first = steps_to_new_peak(x_ref, m0, q, c);

    // `surv` is the probability of reaching level k.
    let draw = rng.next_f64();
    let mut surv = win_probability(u, -b0, first);
    if draw >= surv {
        // Lost without a new peak.
        ctx.step(at(b0), true);
        return;
    }

    let mut k = first;
    while k < c {
        // The walk is at level k for the first time. This can already end the trade: with
        // `dd_gross`, earlier withdrawals can put the raised floor above the balance.
        if ctx.step(at(k), false) {
            return;
        }
        let Some(bk) = lower_barrier_at_peak(ctx, a, q, k, dll_step) else {
            // Only possible when rounding differs from the check in `step`.
            ctx.step(at(k), true);
            return;
        };
        if (x_ref + q * (k as f64)).max(m0) - dd >= cap {
            // The floor is locked. The barrier stays at bk, the peak can still rise.
            let v = draw / surv;
            let rest = c - k;
            if v < win_probability(u, k - bk, rest) {
                break;
            }
            let more = invert_peak(u, k - bk, rest, v);
            if more > 0 {
                ctx.step(at(k + more), false);
            }
            ctx.step(at(bk), true);
            return;
        }
        surv *= win_probability(u, k - bk, 1);
        if draw >= surv {
            // Level k was the highest.
            ctx.step(at(bk), true);
            return;
        }
        k += 1;
    }
    ctx.step(at(c), true);
}
