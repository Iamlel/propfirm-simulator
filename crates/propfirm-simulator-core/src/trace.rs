//! The rows printed by `propfirm-simulator run ... trace=1`.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The account at the end of one trading day. A day with a payout shows the state after it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceRow {
    /// Trading day of the path, starting at 1 and counted through all phases.
    pub day: usize,
    /// Phase, starting at 1.
    pub phase: usize,
    /// Balance $x$.
    pub x: f64,
    /// Peak $m$ that the floor follows.
    pub m: f64,
    /// Drawdown floor $f$, or `-inf` if there is none. JSON has no infinity and shows `null`.
    pub f: f64,
    /// Profit $d$ of the day, after the daily profit cap.
    pub d: f64,
    /// Best day $b$ of the payout window.
    pub b: f64,
    /// Profit $p$ of the payout window.
    pub p: f64,
    /// Days with a trade $n$ in the payout window.
    pub n: i64,
    /// Winning days $w$ in the payout window.
    pub w: i64,
    /// Payouts $k$ taken in the phase.
    pub k: i64,
    /// What happened: `passed`, `breach`, `blocked`, `timeout`, `gave up`, `payout <net amount>`,
    /// `denied` when the firm refused a payout, or nothing.
    pub event: String,
}

impl TraceRow {
    /// Column names, in the order of [`Self::format_line`].
    pub const HEADER: &'static str = "day phase x m f d b p n w k event";

    /// The row as text, as `propfirm-simulator run` prints it.
    pub fn format_line(&self) -> String {
        format!("{self}")
    }
}

impl fmt::Display for TraceRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} {} {} {} {}",
            self.day,
            self.phase,
            self.x,
            self.m,
            self.f,
            self.d,
            self.b,
            self.p,
            self.n,
            self.w,
            self.k,
            self.event
        )
    }
}
