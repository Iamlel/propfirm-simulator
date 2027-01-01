//! Adds up the paths, computes the figures, and writes them as a table or CSV.
//!
//! Two figures check the simulation itself. A price model without drift is a fair game: on average,
//! final balance + withdrawals + costs + lost profit of a funded account is zero.
//! [`Summary::fair_game`] is that average. [`Summary::fair_game_adjusted`] also leaves out the value
//! of assumed fills, see [`PathRecord::fill_adj_funded`]. Section 10 of `docs/rule_math.tex` shows why
//! it is zero.

use std::borrow::Cow;
use std::fs::OpenOptions;
use std::io::Write as IoWrite;
use std::path::Path;

use propfirm_simulator_core::{EndReason, PathRecord};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Header of the CSV file. `tests/difftest_rust.py` and other scripts rely on it.
pub const CSV_HEADER: &str = "plan,strategy,paths,seed,complete,pass_rate,pass_se,mean_days_eval_pass,p_paid,mean_payouts,gross_per_purchase,net_payout_per_purchase,fees_per_purchase,ev,ev_se,net_p05,net_p50,net_p95,net_max,mean_T_funded,gross_per_funded,xend_per_funded,fair_game_check,fair_game_se,frac_breach,frac_blocked,frac_timeout,frac_graduated,frac_horizon,mean_days_first_payout,mean_days_total_first_payout";

/// Sums over some paths, from which all figures except the quantiles are computed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Summary {
    /// Number of paths.
    pub n: i64,
    /// Paths that reached the funded account.
    pub passed: i64,
    /// Paths with at least one payout.
    pub paid: i64,
    /// Evaluation days of the paths that reached the funded account.
    pub sum_t_eval_passed: f64,
    /// Payouts.
    pub sum_payouts: f64,
    /// Funded days up to the first payout.
    pub sum_first_funded: f64,
    /// Days from the purchase to the first payout.
    pub sum_first_total: f64,
    /// Withdrawals before the profit split.
    pub sum_gross: f64,
    /// Payouts to the trader.
    pub sum_net: f64,
    /// Fees.
    pub sum_fees: f64,
    /// Profit of the paths that ended with [`EndReason::Denied`].
    pub sum_profit_denied: f64,
    /// Trading days, evaluation and funded account together.
    pub sum_days: f64,
    /// Squares of the values in `sum_days`.
    pub sumsq_days: f64,
    /// Trading days times profit.
    pub sum_days_profit: f64,
    /// Funded days.
    pub sum_t_funded: f64,
    /// Withdrawals of the paths that reached the funded account.
    pub sum_gross_funded: f64,
    /// Final balances of the funded accounts.
    pub sum_xend_funded: f64,
    /// Fair-game sum: final balance + withdrawals + costs + lost profit.
    pub sum_fg: f64,
    /// Squares of the values in `sum_fg`.
    pub sumsq_fg: f64,
    /// Fair-game sum without the value of assumed fills.
    pub sum_fga: f64,
    /// Squares of the values in `sum_fga`.
    pub sumsq_fga: f64,
    /// Final balance + withdrawals, over all paths.
    pub sum_xw: f64,
    /// Squares of the values in `sum_xw`.
    pub sumsq_xw: f64,
    /// Number of paths by [`EndReason::index`].
    pub reasons: [i64; EndReason::COUNT],
}

impl Summary {
    /// Adds one path.
    #[inline]
    pub fn add(&mut self, r: &PathRecord) {
        self.n += 1;
        if r.passed {
            self.passed += 1;
            self.sum_t_eval_passed += r.t_eval as f64;
            self.sum_t_funded += r.t_funded as f64;
            self.sum_gross_funded += r.gross;
            self.sum_xend_funded += r.x_end;
            let fg = r.x_end + r.gross + r.cost_funded + r.forfeit_funded;
            self.sum_fg += fg;
            self.sumsq_fg += fg * fg;
            let fga = fg - r.fill_adj_funded;
            self.sum_fga += fga;
            self.sumsq_fga += fga * fga;
        }
        if r.payouts > 0 {
            self.paid += 1;
            self.sum_first_funded += r.first_pay_funded as f64;
            self.sum_first_total += (r.first_pay_funded + r.first_pay_eval) as f64;
        }
        self.sum_payouts += r.payouts as f64;
        self.sum_gross += r.gross;
        self.sum_net += r.net;
        self.sum_fees += r.fees;
        if r.reason == EndReason::Denied {
            self.sum_profit_denied += r.net_total();
        }
        let days = (r.t_eval + r.t_funded) as f64;
        self.sum_days += days;
        self.sumsq_days += days * days;
        self.sum_days_profit += days * r.net_total();
        let xw = r.x_end + r.gross;
        self.sum_xw += xw;
        self.sumsq_xw += xw * xw;
        self.reasons[r.reason.index()] += 1;
    }

    /// Adds the sums of other paths. The order matters for the last digits.
    pub fn merge(&mut self, other: &Self) {
        self.n += other.n;
        self.passed += other.passed;
        self.paid += other.paid;
        self.sum_t_eval_passed += other.sum_t_eval_passed;
        self.sum_payouts += other.sum_payouts;
        self.sum_first_funded += other.sum_first_funded;
        self.sum_first_total += other.sum_first_total;
        self.sum_gross += other.sum_gross;
        self.sum_net += other.sum_net;
        self.sum_fees += other.sum_fees;
        self.sum_profit_denied += other.sum_profit_denied;
        self.sum_days += other.sum_days;
        self.sumsq_days += other.sumsq_days;
        self.sum_days_profit += other.sum_days_profit;
        self.sum_t_funded += other.sum_t_funded;
        self.sum_gross_funded += other.sum_gross_funded;
        self.sum_xend_funded += other.sum_xend_funded;
        self.sum_fg += other.sum_fg;
        self.sumsq_fg += other.sumsq_fg;
        self.sum_fga += other.sum_fga;
        self.sumsq_fga += other.sumsq_fga;
        self.sum_xw += other.sum_xw;
        self.sumsq_xw += other.sumsq_xw;
        for i in 0..EndReason::COUNT {
            self.reasons[i] += other.reasons[i];
        }
    }

    /// Share of the paths that reached the funded account.
    #[inline]
    pub fn pass_rate(&self) -> f64 {
        ratio(self.passed as f64, self.n as f64)
    }

    /// Standard error of [`Self::pass_rate`].
    #[inline]
    pub fn pass_se(&self) -> f64 {
        let q = self.pass_rate();
        if self.n > 0 {
            (q * (1.0 - q) / (self.n as f64)).sqrt()
        } else {
            0.0
        }
    }

    /// Average of final balance + withdrawals + costs + lost profit per funded account.
    ///
    /// Zero, up to the sampling error, for a model without drift that fills at its simulated price.
    #[inline]
    pub fn fair_game(&self) -> f64 {
        ratio(self.sum_fg, self.passed as f64)
    }

    /// Standard error of [`Self::fair_game`].
    #[inline]
    pub fn fair_game_se(&self) -> f64 {
        mean_se(self.sum_fg, self.sumsq_fg, self.passed)
    }

    /// [`Self::fair_game`] without the value of assumed fills. Zero, up to the sampling error, for
    /// every model without drift.
    #[inline]
    pub fn fair_game_adjusted(&self) -> f64 {
        ratio(self.sum_fga, self.passed as f64)
    }

    /// Standard error of [`Self::fair_game_adjusted`].
    #[inline]
    pub fn fair_game_adjusted_se(&self) -> f64 {
        mean_se(self.sum_fga, self.sumsq_fga, self.passed)
    }

    /// Average of final balance + withdrawals over all paths.
    #[inline]
    pub fn mean_x_plus_w(&self) -> f64 {
        ratio(self.sum_xw, self.n as f64)
    }

    /// Standard error of [`Self::mean_x_plus_w`].
    #[inline]
    pub fn mean_x_plus_w_se(&self) -> f64 {
        mean_se(self.sum_xw, self.sumsq_xw, self.n)
    }
}

/// Quotes a CSV field if that is necessary (RFC 4180).
fn csv_field(text: &str) -> Cow<'_, str> {
    if text.contains([',', '"', '\n', '\r']) {
        Cow::Owned(format!("\"{}\"", text.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(text)
    }
}

/// `a / b`, or `0.0` when `b` is not positive.
#[inline]
pub fn ratio(a: f64, b: f64) -> f64 {
    if b > 0.0 { a / b } else { 0.0 }
}

/// Standard error of the average of `n` values, from their sum and the sum of their squares.
#[inline]
pub fn mean_se(sum: f64, sumsq: f64, n: i64) -> f64 {
    if n < 2 {
        return 0.0;
    }
    let nf = n as f64;
    let mean = sum / nf;
    let v = ((sumsq - nf * mean * mean) / (nf - 1.0)).max(0.0);
    (v / nf).sqrt()
}

/// What the paths earned ([`PathRecord::net_total`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct NetStats {
    /// Average.
    pub mean: f64,
    /// Standard error of the average.
    pub se: f64,
    /// 5% quantile.
    pub p05: f64,
    /// Median.
    pub p50: f64,
    /// 95% quantile.
    pub p95: f64,
    /// Highest value.
    pub max: f64,
}

/// Maps a number to an integer with the same order as `f64::total_cmp`: the sign bit is flipped,
/// and for negative numbers all other bits too.
#[inline(always)]
fn f64_to_sortable_u64(x: f64) -> u64 {
    let bits = x.to_bits();
    let mask = ((bits as i64) >> 63) as u64 | 0x8000_0000_0000_0000;
    bits ^ mask
}

/// Inverse of [`f64_to_sortable_u64`].
#[inline(always)]
fn sortable_u64_to_f64(k: u64) -> f64 {
    let mask = (((!k) as i64) >> 63) as u64 | 0x8000_0000_0000_0000;
    f64::from_bits(k ^ mask)
}

/// Sorts in ascending order, as `f64::total_cmp` does.
///
/// 1,024 values and more use a radix sort with one pass per byte, 65,536 and more a parallel sort.
pub fn sort_f64_fast(vals: &mut [f64]) {
    sort_f64_fast_impl(vals, true);
}

pub(crate) fn sort_f64_fast_impl(vals: &mut [f64], allow_parallel: bool) {
    let n = vals.len();
    if n < 1024 {
        vals.sort_unstable_by(f64::total_cmp);
        return;
    }
    if allow_parallel && n >= 65_536 {
        vals.par_sort_unstable_by(f64::total_cmp);
        return;
    }

    let mut keys: Vec<u64> = vals.iter().map(|&x| f64_to_sortable_u64(x)).collect();
    let mut scratch: Vec<u64> = vec![0u64; n];

    // Count the values of all 8 bytes in one go.
    let mut counts = [[0u32; 256]; 8];
    for &k in &keys {
        counts[0][(k & 0xFF) as usize] += 1;
        counts[1][((k >> 8) & 0xFF) as usize] += 1;
        counts[2][((k >> 16) & 0xFF) as usize] += 1;
        counts[3][((k >> 24) & 0xFF) as usize] += 1;
        counts[4][((k >> 32) & 0xFF) as usize] += 1;
        counts[5][((k >> 40) & 0xFF) as usize] += 1;
        counts[6][((k >> 48) & 0xFF) as usize] += 1;
        counts[7][((k >> 56) & 0xFF) as usize] += 1;
    }

    let mut in_keys = true;
    for (pass, hist) in counts.iter().enumerate() {
        // Nothing to do if this byte is the same everywhere.
        if hist.iter().any(|&c| c as usize == n) {
            continue;
        }
        let mut offsets = [0usize; 256];
        let mut sum = 0usize;
        for (o, &c) in offsets.iter_mut().zip(hist.iter()) {
            *o = sum;
            sum += c as usize;
        }
        let shift = pass * 8;
        let (src, dst) = if in_keys {
            (&keys[..], &mut scratch[..])
        } else {
            (&scratch[..], &mut keys[..])
        };
        for &k in src {
            let bucket = ((k >> shift) & 0xFF) as usize;
            let pos = offsets[bucket];
            dst[pos] = k;
            offsets[bucket] = pos + 1;
        }
        in_keys = !in_keys;
    }

    let sorted = if in_keys { &keys[..] } else { &scratch[..] };
    for (out, &k) in vals.iter_mut().zip(sorted.iter()) {
        *out = sortable_u64_to_f64(k);
    }
}

/// Computes the figures and sorts `nets`. The sums are taken in the given order.
pub fn net_stats(nets: &mut [f64]) -> NetStats {
    net_stats_impl(nets, true)
}

pub(crate) fn net_stats_impl(nets: &mut [f64], allow_parallel: bool) -> NetStats {
    let n = nets.len();
    let mean = if n > 0 {
        nets.iter().copied().sum::<f64>() / (n as f64)
    } else {
        0.0
    };
    let se = if n > 1 {
        let ss: f64 = nets.iter().map(|&v| (v - mean) * (v - mean)).sum();
        (ss / ((n - 1) as f64) / (n as f64)).sqrt()
    } else {
        0.0
    };
    sort_f64_fast_impl(nets, allow_parallel);
    NetStats {
        mean,
        se,
        p05: quantile(nets, 0.05),
        p50: quantile(nets, 0.50),
        p95: quantile(nets, 0.95),
        max: nets.last().copied().unwrap_or(0.0),
    }
}

/// The value at position `q * (n - 1)`, rounded down.
#[inline]
fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (q * ((sorted.len() - 1) as f64)).floor() as usize;
    sorted[idx]
}

/// All figures of a run.
///
/// "Per purchase" is an average over all paths, "per funded" over those that reached the funded
/// account. An average over no path at all is stored as `0.0`. [`Self::n_passed`] and
/// [`Self::n_paid`] tell that apart from a true zero, and the table shows `n/a`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Results {
    /// Name of the plan.
    pub plan: String,
    /// Name of the strategy.
    pub strategy: String,
    /// Values that the firm does not state, or `none` (see [`propfirm_simulator_core::Plan::assumed`]).
    pub assumed: String,
    /// Number of paths.
    pub paths: usize,
    /// Seed of the random numbers.
    pub seed: i64,
    /// `1` when the firm states every rule of the plan, else `0`.
    pub complete: i64,
    /// Share of the paths that reached the funded account.
    pub pass_rate: f64,
    /// Standard error of `pass_rate`.
    pub pass_se: f64,
    /// Average evaluation days of the paths that passed.
    pub mean_days_eval_pass: f64,
    /// Share of the paths with at least one payout.
    pub p_paid: f64,
    /// Average number of payouts per purchase.
    pub mean_payouts: f64,
    /// Average withdrawals per purchase, before the profit split.
    pub gross_per_purchase: f64,
    /// Average payouts to the trader per purchase.
    pub net_payout_per_purchase: f64,
    /// Average fees per purchase.
    pub fees_per_purchase: f64,
    /// Average profit of the trader per purchase: payouts minus fees.
    pub ev: f64,
    /// Standard error of `ev`.
    pub ev_se: f64,
    /// 5% quantile of the profit per purchase.
    pub net_p05: f64,
    /// Median of the profit per purchase.
    pub net_p50: f64,
    /// 95% quantile of the profit per purchase.
    pub net_p95: f64,
    /// Highest profit of a purchase.
    pub net_max: f64,
    /// Average trading days per funded account.
    #[serde(rename = "mean_T_funded")]
    pub mean_t_funded: f64,
    /// Average withdrawals per funded account, before the profit split.
    pub gross_per_funded: f64,
    /// Average final balance per funded account.
    pub xend_per_funded: f64,
    /// See [`Summary::fair_game`].
    pub fair_game_check: f64,
    /// Standard error of `fair_game_check`.
    pub fair_game_se: f64,
    /// Share of the paths that ended with [`EndReason::Breach`].
    pub frac_breach: f64,
    /// Share of the paths that ended with [`EndReason::Blocked`].
    pub frac_blocked: f64,
    /// Share of the paths that ended with [`EndReason::Timeout`].
    pub frac_timeout: f64,
    /// Share of the paths that ended with [`EndReason::Graduated`].
    pub frac_graduated: f64,
    /// Share of the paths that ended with [`EndReason::Horizon`].
    pub frac_horizon: f64,
    /// Average funded days up to the first payout.
    pub mean_days_first_payout: f64,
    /// Average days from the purchase to the first payout.
    pub mean_days_total_first_payout: f64,
    /// Paths that reached the funded account.
    #[serde(default)]
    pub n_passed: i64,
    /// Paths with at least one payout.
    #[serde(default)]
    pub n_paid: i64,
    /// See [`Summary::fair_game_adjusted`]. Not a CSV column.
    #[serde(default)]
    pub fair_game_adj: f64,
    /// Standard error of `fair_game_adj`. Not a CSV column.
    #[serde(default)]
    pub fair_game_adj_se: f64,
    /// Share of the paths that ended with [`EndReason::Denied`]. Not a CSV column.
    #[serde(default)]
    pub frac_denied: f64,
    /// Average trading days per purchase, evaluation and funded account together. Not a CSV column,
    /// like all figures below.
    #[serde(default)]
    pub days_per_purchase: f64,
    /// Average profit per trading day: `ev / days_per_purchase`. A trader who always starts the next
    /// account when one ends earns this per day in the long run. It compares plans that last
    /// differently long, and plans with a personal account.
    #[serde(default)]
    pub ev_per_day: f64,
    /// Standard error of `ev_per_day`.
    #[serde(default)]
    pub ev_per_day_se: f64,
    /// Accounts that one trader buys from the firm, one after the other, unless a ban comes first.
    /// Always 1 for a personal account.
    #[serde(default)]
    pub accounts: i64,
    /// Average number of accounts that a trader really buys.
    #[serde(default)]
    pub accounts_per_trader: f64,
    /// Share of the traders that the firm bans, see
    /// [`propfirm_simulator_core::PayoutRule::denial_bans`].
    #[serde(default)]
    pub p_banned: f64,
    /// Average profit of a trader from all of these accounts together.
    #[serde(default)]
    pub ev_per_trader: f64,
    /// Standard error of `ev_per_trader`.
    #[serde(default)]
    pub ev_per_trader_se: f64,
}

/// Average number of accounts of a trader who buys up to `n >= 1`, and its derivative by `q`. After
/// each account, the firm bans the trader with the probability `q`.
fn accounts_until_ban(n: f64, q: f64) -> (f64, f64) {
    if q <= 0.0 {
        return (n, -0.5 * n * (n - 1.0));
    }
    // 1 + (1 - q) + (1 - q)^2 + ..., n terms. Rounding must not make it less than one account or
    // more than n.
    let bought = (-(n * (-q).ln_1p()).exp_m1() / q).clamp(1.0, n);
    (bought, (n * (1.0 - q).powf(n - 1.0) - bought) / q)
}

impl Results {
    /// Computes the figures from the sums and the quantiles. Those per trader are for one account
    /// and no ban, see [`Self::with_trader`].
    #[allow(clippy::too_many_arguments)]
    pub fn from_summary(
        plan_id: &str,
        strategy_name: &str,
        paths: usize,
        seed: i64,
        complete: i64,
        assumed: &str,
        s: &Summary,
        ns: &NetStats,
    ) -> Self {
        let nf = s.n as f64;
        let pf = s.passed as f64;
        let paidf = s.paid as f64;
        let days = ratio(s.sum_days, nf);
        let ev_per_day = ratio(ns.mean, days);
        // Standard error of a quotient of two averages over the same paths (delta method).
        let var_days = ratio(s.sumsq_days - nf * days * days, nf - 1.0);
        let cov = ratio(s.sum_days_profit - nf * days * ns.mean, nf - 1.0);
        let var = ns.se * ns.se + ratio(ev_per_day * (ev_per_day * var_days - 2.0 * cov), nf);
        Self {
            plan: plan_id.to_string(),
            strategy: strategy_name.to_string(),
            assumed: assumed.to_string(),
            paths,
            seed,
            complete,
            pass_rate: s.pass_rate(),
            pass_se: s.pass_se(),
            mean_days_eval_pass: ratio(s.sum_t_eval_passed, pf),
            p_paid: ratio(paidf, nf),
            mean_payouts: ratio(s.sum_payouts, nf),
            gross_per_purchase: ratio(s.sum_gross, nf),
            net_payout_per_purchase: ratio(s.sum_net, nf),
            fees_per_purchase: ratio(s.sum_fees, nf),
            ev: ns.mean,
            ev_se: ns.se,
            net_p05: ns.p05,
            net_p50: ns.p50,
            net_p95: ns.p95,
            net_max: ns.max,
            mean_t_funded: ratio(s.sum_t_funded, pf),
            gross_per_funded: ratio(s.sum_gross_funded, pf),
            xend_per_funded: ratio(s.sum_xend_funded, pf),
            fair_game_check: s.fair_game(),
            fair_game_se: s.fair_game_se(),
            frac_breach: ratio(s.reasons[EndReason::Breach.index()] as f64, nf),
            frac_blocked: ratio(s.reasons[EndReason::Blocked.index()] as f64, nf),
            frac_timeout: ratio(s.reasons[EndReason::Timeout.index()] as f64, nf),
            frac_graduated: ratio(s.reasons[EndReason::Graduated.index()] as f64, nf),
            frac_horizon: ratio(s.reasons[EndReason::Horizon.index()] as f64, nf),
            mean_days_first_payout: ratio(s.sum_first_funded, paidf),
            mean_days_total_first_payout: ratio(s.sum_first_total, paidf),
            n_passed: s.passed,
            n_paid: s.paid,
            fair_game_adj: s.fair_game_adjusted(),
            fair_game_adj_se: s.fair_game_adjusted_se(),
            frac_denied: ratio(s.reasons[EndReason::Denied.index()] as f64, nf),
            days_per_purchase: days,
            ev_per_day,
            ev_per_day_se: ratio(var.max(0.0).sqrt(), days),
            ..Self::default()
        }
        .with_trader(s, 1, false)
    }

    /// Sets the figures per trader. A trader buys `accounts` accounts, at least one, one after the
    /// other. With `bans`, the first denied payout is the end of it.
    ///
    /// The accounts are independent, and whether to go on only depends on the past ones. By Wald's
    /// identity, the average profit is therefore the average number of accounts times `ev`. This is
    /// more precise than simulating such traders, because it uses every path.
    ///
    /// With `bans`, the figures depend on the share of denied paths. They and the first-order
    /// standard error are only reliable if there are far more paths than `accounts`. Without a denied
    /// path among them, `p_banned` is 0, although it can be up to about `3 * accounts / paths`.
    ///
    /// `s` has to be the summary that these figures were computed from. [`crate::simulate`] and the
    /// similar functions already call this.
    ///
    /// # Panics
    /// Panics if `accounts` is less than 1.
    #[track_caller]
    pub fn with_trader(mut self, s: &Summary, accounts: i64, bans: bool) -> Self {
        assert!(accounts >= 1, "accounts must be at least 1, got {accounts}");
        let nf = s.n as f64;
        let n = accounts as f64;
        let q = if bans { self.frac_denied } else { 0.0 };
        let (bought, slope) = accounts_until_ban(n, q);
        self.accounts = accounts;
        self.accounts_per_trader = bought;
        self.p_banned = (q * bought).min(1.0);
        self.ev_per_trader = self.ev * bought;
        // `ev` and `q` are averages over the same paths (delta method). If all or none of them were
        // denied, `q` does not vary.
        let by_q = if q > 0.0 && q < 1.0 {
            self.ev * slope
        } else {
            0.0
        };
        let covariance = ratio(s.sum_profit_denied, nf) - q * self.ev;
        let var = (bought * self.ev_se).powi(2)
            + ratio(
                2.0 * bought * by_q * covariance + by_q * by_q * q * (1.0 - q),
                nf - 1.0,
            );
        self.ev_per_trader_se = var.max(0.0).sqrt();
        self
    }

    /// The figures as a CSV line with the columns of [`CSV_HEADER`], without a line break at the end.
    pub fn to_csv_line(&self) -> String {
        format!(
            "{},{},{},{},{},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6}",
            csv_field(&self.plan),
            csv_field(&self.strategy),
            self.paths,
            self.seed,
            self.complete,
            self.pass_rate,
            self.pass_se,
            self.mean_days_eval_pass,
            self.p_paid,
            self.mean_payouts,
            self.gross_per_purchase,
            self.net_payout_per_purchase,
            self.fees_per_purchase,
            self.ev,
            self.ev_se,
            self.net_p05,
            self.net_p50,
            self.net_p95,
            self.net_max,
            self.mean_t_funded,
            self.gross_per_funded,
            self.xend_per_funded,
            self.fair_game_check,
            self.fair_game_se,
            self.frac_breach,
            self.frac_blocked,
            self.frac_timeout,
            self.frac_graduated,
            self.frac_horizon,
            self.mean_days_first_payout,
            self.mean_days_total_first_payout
        )
    }

    /// Adds a line to a CSV file. A new or empty file gets [`CSV_HEADER`] first.
    pub fn append_csv(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let mut text = String::new();
        if file.metadata()?.len() == 0 {
            text.push_str(CSV_HEADER);
            text.push('\n');
        }
        text.push_str(&self.to_csv_line());
        text.push('\n');
        file.write_all(text.as_bytes())
    }

    /// The table of `propfirm-simulator run`, with a note if the plan contains assumed values.
    pub fn format_table(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "plan {}  strategy {}  paths {}  seed {}  accounts {}",
            self.plan, self.strategy, self.paths, self.seed, self.accounts
        );
        if self.complete == 0 {
            let _ = writeln!(
                out,
                "note: this plan contains assumed values: {}",
                self.assumed
            );
        }
        let all = self.paths as i64;
        let (funded, paid) = (self.n_passed, self.n_paid);
        let rows: [(&str, f64, i64); 37] = [
            ("pass_rate", self.pass_rate, all),
            ("pass_se", self.pass_se, all),
            ("mean_days_eval_pass", self.mean_days_eval_pass, funded),
            ("p_paid", self.p_paid, all),
            ("mean_payouts", self.mean_payouts, all),
            ("gross_per_purchase", self.gross_per_purchase, all),
            ("net_payout_per_purchase", self.net_payout_per_purchase, all),
            ("fees_per_purchase", self.fees_per_purchase, all),
            ("ev", self.ev, all),
            ("ev_se", self.ev_se, all),
            ("days_per_purchase", self.days_per_purchase, all),
            ("ev_per_day", self.ev_per_day, all),
            ("ev_per_day_se", self.ev_per_day_se, all),
            ("accounts_per_trader", self.accounts_per_trader, all),
            ("p_banned", self.p_banned, all),
            ("ev_per_trader", self.ev_per_trader, all),
            ("ev_per_trader_se", self.ev_per_trader_se, all),
            ("net_p05", self.net_p05, all),
            ("net_p50", self.net_p50, all),
            ("net_p95", self.net_p95, all),
            ("net_max", self.net_max, all),
            ("mean_T_funded", self.mean_t_funded, funded),
            ("gross_per_funded", self.gross_per_funded, funded),
            ("xend_per_funded", self.xend_per_funded, funded),
            ("fair_game_check", self.fair_game_check, funded),
            ("fair_game_se", self.fair_game_se, funded),
            ("fair_game_adj", self.fair_game_adj, funded),
            ("fair_game_adj_se", self.fair_game_adj_se, funded),
            ("frac_breach", self.frac_breach, all),
            ("frac_blocked", self.frac_blocked, all),
            ("frac_timeout", self.frac_timeout, all),
            ("frac_graduated", self.frac_graduated, all),
            ("frac_horizon", self.frac_horizon, all),
            ("frac_denied", self.frac_denied, all),
            ("paid_if_funded", ratio(self.p_paid, self.pass_rate), funded),
            ("mean_days_first_payout", self.mean_days_first_payout, paid),
            (
                "mean_days_total_first_payout",
                self.mean_days_total_first_payout,
                paid,
            ),
        ];
        for (label, v, group) in rows {
            if group > 0 {
                let _ = writeln!(out, "{label:<30}{v:.4}");
            } else {
                let _ = writeln!(out, "{label:<30}n/a");
            }
        }
        out
    }

    /// Prints [`Self::format_table`].
    pub fn print_table(&self) {
        print!("{}", self.format_table());
    }
}
