//! How many contracts an account may trade.
//!
//! A phase has a ladder of limits by profit, read once at the start of the day. A strategy can add a
//! [`ScalingOverride`] for a product with its own limit. The smaller one counts, and the result is
//! rounded down to whole micro contracts.

use serde::{Deserialize, Serialize};

use crate::kv::{self, SetStatus};

/// One row of a contract ladder.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScalingRow {
    /// Profit at the start of the day from which this row applies.
    pub profit: f64,
    /// Largest position in mini contracts.
    pub minis: f64,
}

/// A limit of the firm for one product, on top of the ladder of the plan. It has no effect in a
/// personal account.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScalingOverride {
    /// Only the ladder of the plan.
    #[default]
    None,
    /// The same limit at every profit.
    HardCap {
        /// Largest position in mini contracts, for example `0.2` for 2 micros.
        max_contracts: f64,
    },
    /// 50K account, gold and oil micros: 3.0 in the evaluation, and 1.2, 1.8 and 3.0 in the funded
    /// account from a profit of $0, $1500 and $2000.
    GoldXfa50k,
    /// A second ladder.
    CustomLadder {
        /// Rows in ascending order of profit.
        rows: Vec<ScalingRow>,
    },
}

/// Most rows accepted in a ladder.
pub const MAX_LADDER_ROWS: usize = 256;

/// Checks that a ladder has rows with ascending profit levels and valid sizes.
fn validate_ladder(key: &str, rows: &[ScalingRow]) -> Result<(), String> {
    if rows.is_empty() || rows.len() > MAX_LADDER_ROWS {
        return Err(format!(
            "{key} must have between 1 and {MAX_LADDER_ROWS} rows, got {}",
            rows.len()
        ));
    }
    for (i, row) in rows.iter().enumerate() {
        if !row.profit.is_finite() {
            return Err(format!("{key} row {} has a non-finite profit level", i + 1));
        }
        kv::check_non_negative(&format!("{key} row {} size", i + 1), row.minis)?;
        if i > 0 && row.profit <= rows[i - 1].profit {
            return Err(format!(
                "{key} profit levels must be strictly ascending ({} follows {})",
                row.profit,
                rows[i - 1].profit
            ));
        }
    }
    Ok(())
}

/// Size of the last row whose profit level is reached at `x_day`. Below the first level the first
/// row applies.
#[inline]
fn ladder_size(rows: &[ScalingRow], x_day: f64) -> f64 {
    let Some((first, rest)) = rows.split_first() else {
        return 0.0;
    };
    let mut res = first.minis;
    for row in rest {
        if !kv::le(row.profit, x_day) {
            break;
        }
        res = row.minis;
    }
    res
}

impl ScalingOverride {
    /// Checks that the limit is well formed.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::None | Self::GoldXfa50k => Ok(()),
            Self::HardCap { max_contracts } => {
                if max_contracts.is_finite() && *max_contracts > 0.0 {
                    Ok(())
                } else {
                    Err(format!(
                        "hard cap must be a finite number > 0, got {max_contracts} (use no override for no cap)"
                    ))
                }
            }
            Self::CustomLadder { rows } => validate_ladder("custom ladder", rows),
        }
    }

    /// Largest position in mini contracts for a day that starts with the profit `x_day`.
    #[inline]
    pub fn cap(&self, is_eval: bool, x_day: f64) -> f64 {
        match self {
            Self::None => f64::INFINITY,
            Self::HardCap { max_contracts } => max_contracts.max(0.0),
            Self::GoldXfa50k => {
                if is_eval || kv::ge(x_day, 2000.0) {
                    3.0
                } else if kv::ge(x_day, 1500.0) {
                    1.8
                } else {
                    1.2
                }
            }
            Self::CustomLadder { rows } => ladder_size(rows, x_day),
        }
    }
}

/// Contract limits of one phase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizingRule {
    /// Ladder in ascending order of profit, written as `0:2,1500:3`.
    pub rows: Vec<ScalingRow>,
    /// Micro contracts per mini contract, usually `10`. With `1` only whole minis trade.
    pub micro_ratio: f64,
}

impl Default for SizingRule {
    fn default() -> Self {
        Self {
            rows: vec![ScalingRow {
                profit: 0.0,
                minis: 1.0,
            }],
            micro_ratio: 1.0,
        }
    }
}

/// Required `.plan` keys of a phase.
pub const KEYS: &[&str] = &["contracts", "micro_ratio"];

impl SizingRule {
    /// Reads one `.plan` key.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "micro_ratio" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v > 0.0 {
                    self.micro_ratio = v;
                    true
                } else {
                    false
                }
            })),
            "contracts" => {
                let mut rows: Vec<ScalingRow> = Vec::new();
                for item in val.trim().split(',') {
                    let Some((lhs, rhs)) = item.split_once(':') else {
                        return SetStatus::Bad;
                    };
                    let (Some(pr), Some(mi)) = (kv::parse_num(lhs), kv::parse_num(rhs)) else {
                        return SetStatus::Bad;
                    };
                    if mi < 0.0 || rows.len() >= MAX_LADDER_ROWS {
                        return SetStatus::Bad;
                    }
                    if let Some(prev) = rows.last()
                        && pr <= prev.profit
                    {
                        return SetStatus::Bad;
                    }
                    rows.push(ScalingRow {
                        profit: pr,
                        minis: mi,
                    });
                }
                if rows.is_empty() {
                    return SetStatus::Bad;
                }
                self.rows = rows;
                SetStatus::Ok
            }
            _ => SetStatus::Unknown,
        }
    }

    /// Checks that every value is in its range.
    pub fn validate(&self) -> Result<(), String> {
        if !(self.micro_ratio.is_finite() && self.micro_ratio > 0.0) {
            return Err(format!(
                "micro_ratio must be a finite number > 0, got {}",
                self.micro_ratio
            ));
        }
        validate_ladder("contracts", &self.rows)
    }

    /// Smallest position that can be traded, one micro contract.
    #[inline]
    pub fn min_contracts(&self) -> f64 {
        1.0 / self.micro_ratio
    }

    /// Largest position for a day that starts with the profit `x_day`.
    #[inline(always)]
    pub fn allowed(&self, x_day: f64) -> f64 {
        ladder_size(&self.rows, x_day)
    }

    /// Position for a request of `want` contracts: limited by the ladder and rounded down to whole
    /// micros. It is zero when less than one micro is left.
    #[inline]
    pub fn contracts_for_entry(&self, x_day: f64, want: f64) -> f64 {
        let lim = self.allowed(x_day);
        let q = want.min(lim);
        (q * self.micro_ratio + kv::TOL).floor() / self.micro_ratio
    }

    /// Like [`Self::contracts_for_entry`], with the limit of a product on top.
    #[inline]
    pub fn contracts_for_entry_with_override(
        &self,
        is_eval: bool,
        x_day: f64,
        want: f64,
        override_cap: &ScalingOverride,
    ) -> f64 {
        let lim = self.allowed(x_day).min(override_cap.cap(is_eval, x_day));
        let q = want.min(lim);
        (q * self.micro_ratio + kv::TOL).floor() / self.micro_ratio
    }
}
