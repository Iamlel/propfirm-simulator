//! The decisions of the trader in a `.strategy` file: size, daily limits, and when to take a payout.

use propfirm_simulator_core::kv::{self, SetStatus};
use propfirm_simulator_core::payout::PayoutQuote;
use propfirm_simulator_core::plan::Phase;
use propfirm_simulator_core::state::Account;
use serde::{Deserialize, Serialize};

/// Strategy key `payout_policy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutPolicy {
    /// Take every payout as soon as it is possible.
    #[default]
    Asap,
    /// Wait until the payout reaches the cap. Without a cap this is the same as `asap`.
    Max,
}

impl PayoutPolicy {
    /// The text used in `.strategy` files.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asap => "asap",
            Self::Max => "max",
        }
    }
}

/// What the trader wants to do.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PolicyRule {
    /// Mini contracts per trade. A fraction means micro contracts.
    pub contracts: f64,
    /// Most trades per day.
    pub trades_per_day: i64,
    /// No further trade once the day has made this profit (`0.0` = off).
    pub daily_profit_stop: f64,
    /// No further trade once the day has made this loss (`0.0` = off).
    pub daily_loss_stop: f64,
    /// Evaluation: stop once the profit target and the consistency rule are met.
    pub stop_at_target: bool,
    /// Evaluation: size of the trades that only collect missing trading days. A size below the
    /// smallest possible position is raised to it, because an order of zero contracts would not
    /// count as a trading day.
    pub coast_contracts: f64,
    /// Evaluation: give up after this many trading days.
    pub eval_give_up_days: i64,
    /// When to take a payout.
    pub payout_policy: PayoutPolicy,
    /// Dollars to leave above the drawdown floor after a payout.
    pub payout_keep: f64,
}

impl Default for PolicyRule {
    fn default() -> Self {
        Self {
            contracts: 1.0,
            trades_per_day: 1,
            daily_profit_stop: 0.0,
            daily_loss_stop: 0.0,
            stop_at_target: true,
            coast_contracts: 0.1,
            eval_give_up_days: 250,
            payout_policy: PayoutPolicy::Asap,
            payout_keep: 0.0,
        }
    }
}

/// Strategy keys read here.
pub const KEYS: &[&str] = &[
    "contracts",
    "trades_per_day",
    "daily_profit_stop",
    "daily_loss_stop",
    "stop_at_target",
    "coast_contracts",
    "eval_give_up_days",
    "payout_policy",
    "payout_keep",
];

impl PolicyRule {
    /// Reads one key of a `.strategy` file.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "contracts" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.contracts = v;
                    true
                } else {
                    false
                }
            })),
            "trades_per_day" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                if v >= 1 {
                    self.trades_per_day = v;
                    true
                } else {
                    false
                }
            })),
            "daily_profit_stop" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.daily_profit_stop = v;
                    true
                } else {
                    false
                }
            })),
            "daily_loss_stop" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.daily_loss_stop = v;
                    true
                } else {
                    false
                }
            })),
            "stop_at_target" => SetStatus::from_bool(kv::parse_flag(val).is_some_and(|b| {
                self.stop_at_target = b;
                true
            })),
            "coast_contracts" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.coast_contracts = v;
                    true
                } else {
                    false
                }
            })),
            "eval_give_up_days" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                if v >= 1 {
                    self.eval_give_up_days = v;
                    true
                } else {
                    false
                }
            })),
            "payout_policy" => match val.trim() {
                "asap" => {
                    self.payout_policy = PayoutPolicy::Asap;
                    SetStatus::Ok
                }
                "max" => {
                    self.payout_policy = PayoutPolicy::Max;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "payout_keep" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.payout_keep = v;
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
        kv::check_non_negative("contracts", self.contracts)?;
        kv::check_non_negative("daily_profit_stop", self.daily_profit_stop)?;
        kv::check_non_negative("daily_loss_stop", self.daily_loss_stop)?;
        kv::check_non_negative("coast_contracts", self.coast_contracts)?;
        kv::check_non_negative("payout_keep", self.payout_keep)?;
        for (name, v) in [
            ("trades_per_day", self.trades_per_day),
            ("eval_give_up_days", self.eval_give_up_days),
        ] {
            if !(1..=kv::MAX_COUNT).contains(&v) {
                return Err(format!(
                    "{name} must be between 1 and {}, got {v}",
                    kv::MAX_COUNT
                ));
            }
        }
        Ok(())
    }

    /// Whether the daily limits allow another trade.
    #[inline]
    pub fn may_enter(&self, a: &Account, max_entries: i64) -> bool {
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

    /// Size of the next trade, or `None` for no more trades today.
    #[inline]
    pub fn entry_size(&self, a: &Account, phase: &Phase) -> Option<f64> {
        if !phase.is_eval() || !self.stop_at_target {
            return Some(self.contracts);
        }
        let entered = a.entries > 0;
        let proj = phase.projected_eval(a, entered);
        if !proj.profit_met {
            return Some(self.contracts);
        }
        if proj.days_met || entered {
            return None;
        }
        Some(self.coast_size(phase.sizing.min_contracts()))
    }

    /// Size of a trade that only collects a trading day, see [`Self::coast_contracts`].
    /// `min_contracts` is the smallest possible position.
    #[inline]
    pub fn coast_size(&self, min_contracts: f64) -> f64 {
        if self.coast_contracts > 0.0 {
            self.coast_contracts.max(min_contracts)
        } else {
            0.0
        }
    }

    /// Whether to take the payout. With `max` it has to reach the cap.
    #[inline]
    pub fn accepts_payout(&self, q: &PayoutQuote) -> bool {
        if self.payout_policy == PayoutPolicy::Max
            && let Some(cap) = q.cap
        {
            return kv::ge(q.amount, cap);
        }
        true
    }

    /// The same as [`Self::payout_keep`].
    #[inline]
    pub fn keep(&self) -> f64 {
        self.payout_keep
    }
}
