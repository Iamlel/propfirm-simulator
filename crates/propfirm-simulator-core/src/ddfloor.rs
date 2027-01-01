//! The drawdown floor: the balance at which an account is lost.
//!
//! The floor lies [`DdFloorRule::dd`] below a peak. [`DdRef`] says what raises the peak,
//! [`DdFloorRule::cap`] where the floor stops rising, and [`BreachTiming`] when the balance is
//! compared with it. A payout can raise the floor as well (`payout.floor_after`).
//!
//! Formulas: Section 3 of `docs/rule_math.tex`.

use serde::{Deserialize, Serialize};

use crate::kv::{self, SetStatus};
use crate::state::Account;

/// What raises the peak that the floor follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DdRef {
    /// Nothing: the floor stays at `-dd`.
    #[default]
    Static,
    /// The balance at the end of the day.
    Eod,
    /// Every new high of the equity, open profit included.
    Intraday,
}

impl DdRef {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Eod => "eod",
            Self::Intraday => "intraday",
        }
    }
}

/// When the balance is compared with the floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreachTiming {
    /// At any time: after the entry costs and after every price step.
    #[default]
    Intraday,
    /// Only at the end of the day, against the floor before that day raises it.
    Eod,
    /// Never: there is no floor. Only for a personal account, see [`crate::PhaseKind::Personal`].
    Never,
}

impl BreachTiming {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Intraday => "intraday",
            Self::Eod => "eod",
            Self::Never => "never",
        }
    }
}

/// Drawdown floor of one phase.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DdFloorRule {
    /// Distance $D$ between the peak and the floor.
    pub dd: f64,
    /// What raises the peak.
    pub ref_kind: DdRef,
    /// The peak follows the profit including withdrawals. After a payout the floor then goes on
    /// rising with the next profit, although the balance is lower.
    #[serde(default)]
    pub gross: bool,
    /// Level $C$ where the floor stops rising (`None` = never), relative to the start.
    #[serde(default)]
    pub cap: Option<f64>,
    /// When the balance is compared with the floor.
    pub breach: BreachTiming,
}

impl Default for DdFloorRule {
    fn default() -> Self {
        Self {
            dd: 0.0,
            ref_kind: DdRef::Static,
            gross: false,
            cap: None,
            breach: BreachTiming::Intraday,
        }
    }
}

/// Required `.plan` keys of a phase. `dd_gross` is optional and `0` by default.
pub const KEYS: &[&str] = &["dd", "dd_ref", "floor_cap", "breach"];

impl DdFloorRule {
    /// Reads one `.plan` key.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "dd" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.dd = v;
                    true
                } else {
                    false
                }
            })),
            "dd_ref" => match val.trim() {
                "static" => {
                    self.ref_kind = DdRef::Static;
                    SetStatus::Ok
                }
                "eod" => {
                    self.ref_kind = DdRef::Eod;
                    SetStatus::Ok
                }
                "intraday" => {
                    self.ref_kind = DdRef::Intraday;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "dd_gross" => SetStatus::from_bool(kv::parse_flag(val).is_some_and(|b| {
                self.gross = b;
                true
            })),
            "floor_cap" => match kv::parse_num_or_none(val) {
                Some(cap) => {
                    self.cap = cap;
                    SetStatus::Ok
                }
                None => SetStatus::Bad,
            },
            "breach" => match val.trim() {
                "intraday" => {
                    self.breach = BreachTiming::Intraday;
                    SetStatus::Ok
                }
                "eod" => {
                    self.breach = BreachTiming::Eod;
                    SetStatus::Ok
                }
                "never" => {
                    self.breach = BreachTiming::Never;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            _ => SetStatus::Unknown,
        }
    }

    /// Checks that every value is in its range.
    pub fn validate(&self) -> Result<(), String> {
        kv::check_non_negative("dd", self.dd)?;
        let without_floor = Self {
            breach: BreachTiming::Never,
            ..Self::default()
        };
        if self.breach == BreachTiming::Never && *self != without_floor {
            return Err(
                "breach = never means no floor and needs dd = 0, dd_ref = static, dd_gross = 0 and \
                 floor_cap = none. To add a floor, set breach to intraday or eod first"
                    .to_string(),
            );
        }
        match self.cap {
            Some(cap) if !cap.is_finite() => {
                Err(format!("floor_cap must be finite or none, got {cap}"))
            }
            _ => Ok(()),
        }
    }

    /// Current floor $f = \max(\min(m - D, C), f_{\min})$, or $-\infty$ if there is none.
    ///
    /// The cap applies to a static floor as well: a cap below `-dd` lowers the floor of a new
    /// account to the cap.
    #[inline]
    pub fn level(&self, a: &Account) -> f64 {
        if self.breach == BreachTiming::Never {
            return f64::NEG_INFINITY;
        }
        let mut f = a.m - self.dd;
        if let Some(cap) = self.cap
            && f > cap
        {
            f = cap;
        }
        if f < a.f_min { a.f_min } else { f }
    }

    /// Raises an intraday trailing peak after a price step.
    #[inline]
    pub fn on_step(&self, a: &mut Account, equity: f64) {
        if self.ref_kind == DdRef::Intraday {
            let reference = if self.gross { equity + a.wd } else { equity };
            if reference > a.m {
                a.m = reference;
            }
        }
    }

    /// Whether the account is lost at this equity. Comes after [`Self::on_step`].
    #[inline]
    pub fn breached_on_step(&self, a: &Account, equity: f64) -> bool {
        self.breach == BreachTiming::Intraday && kv::le(equity, self.level(a))
    }

    /// Whether the closing balance breaches the floor. Comes before
    /// [`Self::on_day_end`], because the day must not raise the floor it is tested against.
    #[inline]
    pub fn breached_at_day_end(&self, a: &Account) -> bool {
        !a.failed && self.breach == BreachTiming::Eod && kv::le(a.x, self.level(a))
    }

    /// Raises a trailing peak to the closing balance.
    #[inline]
    pub fn on_day_end(&self, a: &mut Account) {
        if self.ref_kind != DdRef::Static {
            let reference = if self.gross { a.x + a.wd } else { a.x };
            if reference > a.m {
                a.m = reference;
            }
        }
    }

    /// Raises the lower bound of the floor after a payout.
    #[inline]
    pub fn after_payout(&self, a: &mut Account, floor_after: Option<f64>) {
        if let Some(level) = floor_after
            && level > a.f_min
        {
            a.f_min = level;
        }
    }
}
