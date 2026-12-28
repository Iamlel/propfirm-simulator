//! When an evaluation is passed, failed or out of time.
//!
//! An evaluation is passed at the end of a day with the profit target reached, enough trading and
//! winning days, and no single day that made too large a share of the profit (consistency).
//!
//! Formulas: Section 5 of `docs/rule_math.tex`.

use serde::{Deserialize, Serialize};

use crate::kv::{self, SetStatus};
use crate::state::{self, Account};

/// How a firm words its evaluation consistency rule.
///
/// Both wordings give the same account behaviour. A share of the target that may be exceeded
/// "raises the target to best day / share", and with the target already reached that is the same
/// condition as "best day <= share of total profit". What a firm does after a day that is too
/// large is set by [`ConsAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsBase {
    /// The best day may be at most `consistency` of the total profit.
    #[default]
    Total,
    /// A day above `consistency * target` raises the target.
    Target,
}

impl ConsBase {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Total => "total",
            Self::Target => "target",
        }
    }
}

/// What happens after a day that is too large for the consistency rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsAction {
    /// Keep trading. The best day `b` raises the target to `max(target, b / consistency)`.
    #[default]
    Extend,
    /// End the evaluation with reason `blocked` on the first day above `consistency * target`.
    Fail,
}

impl ConsAction {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Extend => "extend",
            Self::Fail => "fail",
        }
    }
}

/// What the evaluation would look like if the day ended now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectedEval {
    /// The target is reached and the best day is not too large.
    pub profit_met: bool,
    /// There are enough trading days and winning days.
    pub days_met: bool,
}

/// Pass conditions of an evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalGateRule {
    /// Profit target $G$.
    pub target: f64,
    /// Smallest number of days with a trade.
    pub min_days: i64,
    /// Time limit in calendar days (`0` = none), see [`EvalGateRule::max_trading_days`].
    pub max_days: i64,
    /// Largest share of the profit that one day may have (`0.0` = no rule).
    pub consistency: f64,
    /// How the firm words the rule. It has no effect on the result.
    pub cons_base: ConsBase,
    /// What happens after a day that is too large.
    pub cons_action: ConsAction,
    /// Smallest number of winning days.
    pub win_days: i64,
    /// Profit that makes a day a winning day (`0.0` = every day with a trade).
    pub win_day_min: f64,
}

/// Required `.plan` keys of a phase.
pub const KEYS: &[&str] = &[
    "target",
    "min_days",
    "max_days",
    "consistency",
    "cons_base",
    "cons_action",
    "win_days",
    "win_day_min",
];

impl EvalGateRule {
    /// Reads one `.plan` key.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "target" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.target = v;
                    true
                } else {
                    false
                }
            })),
            "min_days" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                self.min_days = v;
                true
            })),
            "max_days" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                self.max_days = v;
                true
            })),
            "consistency" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if (0.0..=1.0).contains(&v) {
                    self.consistency = v;
                    true
                } else {
                    false
                }
            })),
            "cons_base" => match val.trim() {
                "total" => {
                    self.cons_base = ConsBase::Total;
                    SetStatus::Ok
                }
                "target" => {
                    self.cons_base = ConsBase::Target;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "cons_action" => match val.trim() {
                "extend" => {
                    self.cons_action = ConsAction::Extend;
                    SetStatus::Ok
                }
                "fail" => {
                    self.cons_action = ConsAction::Fail;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "win_days" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                self.win_days = v;
                true
            })),
            "win_day_min" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.win_day_min = v;
                    true
                } else {
                    false
                }
            })),
            _ => SetStatus::Unknown,
        }
    }

    /// Checks that every value is in its range.
    pub fn validate(&self) -> Result<(), String> {
        kv::check_non_negative("target", self.target)?;
        kv::check_count("min_days", self.min_days)?;
        kv::check_count("max_days", self.max_days)?;
        kv::check_share("consistency", self.consistency)?;
        kv::check_count("win_days", self.win_days)?;
        kv::check_non_negative("win_day_min", self.win_day_min)
    }

    /// Trading days allowed by the calendar limit `max_days`, or `None` when there is no limit.
    ///
    /// Seven calendar days count as five trading days, rounded down but at least one.
    #[inline]
    pub fn max_trading_days(&self) -> Option<i64> {
        (self.max_days > 0).then(|| (self.max_days.saturating_mul(5) / 7).max(1))
    }

    /// Profit that makes a day a winning day.
    #[inline]
    pub fn win_day_min(&self) -> f64 {
        self.win_day_min
    }

    /// Whether a day profit of `d` ends the evaluation. Only with
    /// `cons_action = fail`.
    #[inline]
    pub fn blocked(&self, d: f64) -> bool {
        self.cons_action == ConsAction::Fail
            && self.consistency > 0.0
            && !kv::le(d, self.consistency * self.target)
    }

    /// The pass conditions if the day ended now with balance `x` and day profit `d`, both after the
    /// daily profit cap. `entered` says whether there was a trade today.
    #[inline]
    pub fn projected(&self, a: &Account, x: f64, d: f64, entered: bool) -> ProjectedEval {
        let mut b = a.b;
        let mut n = a.n;
        let mut w = a.w;
        if entered {
            if d > b {
                b = d;
            }
            n += 1;
            if state::win_day(d, self.win_day_min) {
                w += 1;
            }
        }
        ProjectedEval {
            profit_met: kv::ge(x, self.target) && self.consistent(x, b),
            days_met: n >= self.min_days && w >= self.win_days,
        }
    }

    /// Whether a best day of `b` allows a pass at balance `x`, when `x` has reached the target.
    ///
    /// With `extend`, `x` has to reach the raised target `b / consistency`. With `fail`, no day may
    /// be larger than the share of the original target.
    #[inline]
    pub fn consistent(&self, x: f64, b: f64) -> bool {
        let base = match self.cons_action {
            ConsAction::Extend => x,
            ConsAction::Fail => self.target,
        };
        self.consistency <= 0.0 || kv::le(b, self.consistency * base)
    }

    /// Whether the evaluation is passed at the end of the day.
    #[inline]
    pub fn passed(&self, a: &Account) -> bool {
        if !kv::ge(a.x, self.target) {
            return false;
        }
        if a.n < self.min_days {
            return false;
        }
        if a.w < self.win_days {
            return false;
        }
        self.consistent(a.x, a.b)
    }

    /// Whether the time limit is used up.
    #[inline]
    pub fn timed_out(&self, a: &Account) -> bool {
        self.max_trading_days().is_some_and(|limit| a.t >= limit)
    }
}
