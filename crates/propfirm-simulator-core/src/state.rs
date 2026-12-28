//! The state of an account within one phase.
//!
//! The letters in the field comments are the symbols of `docs/rule_math.tex`. The "payout window" is the
//! time since the last payout, or since the start of the phase. In an evaluation it is the whole
//! phase.

use serde::{Deserialize, Serialize};

use crate::kv;

/// Values that belong to the whole path and survive a change of phase.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeRt {
    /// Trading days completed on this path in all phases. It is the index of the current day in a
    /// script or a bar tape.
    pub day_idx: usize,
    /// Random bits left over from the last draw, used for fair coin flips.
    pub bits: u64,
    /// Number of unused bits in `bits`.
    pub nbits: u8,
}

/// Everything the rules know about an account ($S_t$ in `docs/rule_math.tex`, Section 1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// Balance $x$: profit since the start of the phase, net of costs and withdrawals.
    pub x: f64,
    /// Highest value $m$ that the drawdown floor has followed so far.
    pub m: f64,
    /// Level $f_{\min}$ below which the floor cannot be after a payout ($-\infty$ at the start).
    pub f_min: f64,
    /// Best day $b$ of the payout window.
    pub b: f64,
    /// Best day $b_{\mathrm{ever}}$ of the phase. A payout does not reset it.
    pub b_ever: f64,
    /// Profit $p$ of the payout window.
    pub p: f64,
    /// Days with a trade $n$ in the payout window.
    pub n: i64,
    /// Winning days $w$ in the payout window, see [`win_day`].
    pub w: i64,
    /// Payouts $k$ taken in the phase.
    pub k: i64,
    /// Trading days since the payout window started, with or without a trade.
    pub since: i64,
    /// Trading days $t$ of the phase, with or without a trade.
    pub t: i64,
    /// Money $W$ withdrawn in the phase, before the profit split.
    pub wd: f64,
    /// Money withdrawn in the current month of 21 trading days, for the monthly cap.
    pub wd_month: f64,
    /// Trading days of the current month so far, 0 to 21.
    pub day_in_month: u8,
    /// Commissions and slippage paid in the phase.
    pub cost: f64,
    /// Profit lost to `day_profit_cap` in the phase.
    pub forfeit: f64,
    /// Sum of `fill - mark` over trades that did not fill at the simulated price, see
    /// [`crate::account::TradeContext::step_fill`].
    #[serde(default)]
    pub fill_adj: f64,
    /// Balance $x_{\mathrm{day}}$ at the start of the day.
    pub x_day: f64,
    /// Trades entered today.
    pub entries: i64,
    /// A soft daily loss limit was hit, so no more trades today.
    pub dll_hit: bool,
    /// The account is lost: floor breached or hard daily loss limit hit.
    pub failed: bool,
    /// The current trade is settled (set by [`crate::account::TradeContext::step`]).
    pub trade_ended: bool,
    /// Values that survive a change of phase.
    pub rt: TradeRt,
}

impl Default for Account {
    fn default() -> Self {
        Self {
            x: 0.0,
            m: 0.0,
            f_min: f64::NEG_INFINITY,
            b: 0.0,
            b_ever: 0.0,
            p: 0.0,
            n: 0,
            w: 0,
            k: 0,
            since: 0,
            t: 0,
            wd: 0.0,
            wd_month: 0.0,
            day_in_month: 0,
            cost: 0.0,
            forfeit: 0.0,
            fill_adj: 0.0,
            x_day: 0.0,
            entries: 0,
            dll_hit: false,
            failed: false,
            trade_ended: false,
            rt: TradeRt::default(),
        }
    }
}

impl Account {
    /// Resets everything except `rt` for a new phase.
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
        self.trade_ended = false;
    }

    /// Prepares the account for a new day.
    #[inline]
    pub fn start_day(&mut self) {
        self.x_day = self.x;
        self.entries = 0;
        self.dll_hit = false;
    }

    /// Counts a finished day with profit `d`. `q` is the smallest profit of a
    /// winning day in this phase. A day without a trade only counts for `since` and the month.
    #[inline]
    pub fn record_day(&mut self, traded: bool, d: f64, q: f64) {
        if traded {
            self.n += 1;
            self.p += d;
            if d > self.b {
                self.b = d;
            }
            if d > self.b_ever {
                self.b_ever = d;
            }
            if win_day(d, q) {
                self.w += 1;
            }
        }
        self.since += 1;
        // The month changes on day 22, 43, and so on. That is before the payout decision of the day.
        if self.day_in_month == 21 {
            self.day_in_month = 0;
            self.wd_month = 0.0;
        }
        self.day_in_month += 1;
    }

    /// Starts a new payout window. `b_ever` stays.
    #[inline]
    pub fn reset_window(&mut self) {
        self.b = 0.0;
        self.p = 0.0;
        self.n = 0;
        self.w = 0;
        self.since = 0;
    }
}

/// Whether a traded day with profit `d` counts as a winning day. With `q <= 0` every one does.
#[inline]
pub fn win_day(d: f64, q: f64) -> bool {
    q <= 0.0 || kv::ge(d, q)
}
