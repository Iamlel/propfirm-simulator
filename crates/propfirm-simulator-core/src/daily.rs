//! Daily loss limit (DLL) and daily profit cap.

use serde::{Deserialize, Serialize};

use crate::kv::{self, SetStatus};
use crate::state::Account;

/// What happens when the daily loss limit is hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DllAction {
    /// The trade is closed and there are no more trades today.
    #[default]
    Soft,
    /// The account is lost.
    Hard,
}

impl DllAction {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Soft => "soft",
            Self::Hard => "hard",
        }
    }
}

/// Daily limits of one phase.
///
/// Two details follow from the order of the checks:
/// - The profit cap changes the balance at the end of the day, but not a peak that open profit has
///   already set. With `dd_ref = intraday` a day that forfeits most of its gain can therefore close
///   at or below its own floor. Such an account is lost at the first check of the next trade.
/// - Entry costs are compared with the drawdown floor at once, and with the daily loss limit on the
///   first price step.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyRule {
    /// Loss since the start of the day that triggers `action` (`0.0` = no limit).
    pub dll: f64,
    /// What happens at `dll`.
    pub action: DllAction,
    /// Largest profit that counts per day (`0.0` = no cap). The rest is lost.
    pub day_profit_cap: f64,
}

/// Required `.plan` keys of a phase.
pub const KEYS: &[&str] = &["dll", "dll_action", "day_profit_cap"];

impl DailyRule {
    /// Reads one `.plan` key.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "dll" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.dll = v;
                    true
                } else {
                    false
                }
            })),
            "dll_action" => match val.trim() {
                "soft" => {
                    self.action = DllAction::Soft;
                    SetStatus::Ok
                }
                "hard" => {
                    self.action = DllAction::Hard;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "day_profit_cap" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.day_profit_cap = v;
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
        kv::check_non_negative("dll", self.dll)?;
        kv::check_non_negative("day_profit_cap", self.day_profit_cap)
    }

    /// What counts of a day profit `d` after the daily profit cap.
    #[inline]
    pub fn recognized_profit(&self, d: f64) -> f64 {
        if self.day_profit_cap > 0.0 && !kv::le(d, self.day_profit_cap) {
            self.day_profit_cap
        } else {
            d
        }
    }

    /// Applies the daily loss limit after a price step. Returns `true` when it is
    /// hit and the trade has to end.
    #[inline]
    pub fn on_trade_step(&self, a: &mut Account, equity: f64) -> bool {
        if self.dll > 0.0 && kv::le(equity - a.x_day, -self.dll) {
            match self.action {
                DllAction::Hard => a.failed = true,
                DllAction::Soft => a.dll_hit = true,
            }
            return true;
        }
        false
    }

    /// Removes profit above the daily cap from the balance and from the day profit `d`.
    #[inline]
    pub fn on_day_end(&self, a: &mut Account, d: &mut f64) {
        if self.day_profit_cap > 0.0 && !kv::le(*d, self.day_profit_cap) {
            let excess = *d - self.day_profit_cap;
            a.forfeit += excess;
            a.x -= excess;
            *d = self.day_profit_cap;
        }
    }
}
