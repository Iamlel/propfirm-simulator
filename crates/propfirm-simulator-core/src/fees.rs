//! What an account costs: the evaluation bills with their coupon, the activation fee and
//! the monthly fee of a funded account.

use serde::{Deserialize, Serialize};

use std::fmt;
use std::str::FromStr;

use crate::kv::{self, SetStatus};

/// How often the evaluation is billed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    /// Once, at the purchase.
    #[default]
    Once,
    /// For every started month of 21 trading days in the evaluation.
    Monthly,
}

impl Billing {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Monthly => "monthly",
        }
    }
}

/// What a coupon does to one evaluation bill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CouponBill {
    /// Percentage taken off the full price, written as `90%`.
    PercentOff(f64),
    /// Price in USD that is paid instead of the full price, written as `34.70`.
    Price(f64),
}

/// A coupon for evaluation bill 1, 2, ... The last entry repeats, so `90%` lasts for every
/// renewal, `90%,0%` for the first month only, and `34.70,69.40,104.10` gets smaller each month.
/// `none` is the same as `0%`: the full price.
///
/// The text form is the same in firm files, `.plan` files and JSON plans.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Coupon(pub Vec<CouponBill>);

impl fmt::Display for Coupon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, bill) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            match bill {
                CouponBill::PercentOff(percent) => write!(f, "{percent}%")?,
                CouponBill::Price(price) => write!(f, "{price}")?,
            }
        }
        Ok(())
    }
}

impl FromStr for Coupon {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if text.trim() == "none" {
            return Ok(Self::none());
        }
        text.split(',')
            .map(|item| match item.trim().strip_suffix('%') {
                Some(percent) => kv::parse_num(percent).map(CouponBill::PercentOff),
                None => kv::parse_num(item).map(CouponBill::Price),
            })
            .collect::<Option<Vec<_>>>()
            .map(Self)
            .ok_or_else(|| format!("'{text}' is not a coupon"))
    }
}

impl TryFrom<String> for Coupon {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Coupon> for String {
    fn from(coupon: Coupon) -> Self {
        coupon.to_string()
    }
}

impl Coupon {
    /// No coupon: every bill is the full price, even where [`FeeSchedule::eval`] is a sale price.
    pub fn none() -> Self {
        Self(vec![CouponBill::PercentOff(0.0)])
    }

    /// Checks that every entry is a percentage up to 100% or a price of at least $1. A plain
    /// `0.9` could mean 90% or 90 cents and is not accepted.
    pub fn validate(&self) -> Result<(), String> {
        kv::check_list_len("fee.coupon", self.0.len())?;
        for &bill in &self.0 {
            let ok = match bill {
                CouponBill::PercentOff(percent) => (0.0..=100.0).contains(&percent),
                CouponBill::Price(price) => price.is_finite() && price >= 1.0,
            };
            if !ok {
                return Err(format!(
                    "fee.coupon takes percentages such as 90% or prices such as 34.70, got {}",
                    Self(vec![bill])
                ));
            }
        }
        Ok(())
    }

    /// Amount of the bill with the 0-based number `bill`.
    fn apply(&self, full_price: f64, bill: usize) -> f64 {
        match self.0.get(bill).or(self.0.last()) {
            None | Some(&CouponBill::PercentOff(0.0)) => full_price,
            Some(&CouponBill::Price(price)) => price,
            // Firms charge whole cents.
            Some(&CouponBill::PercentOff(percent)) => {
                (full_price * (100.0 - percent)).round() / 100.0
            }
        }
    }
}

/// All fees of a plan.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeeSchedule {
    /// Price of the evaluation (or of an instant-funding account) without the `coupon`.
    pub eval: f64,
    /// Full price where `eval` already is a sale price (`None` = `eval` is the full price).
    #[serde(default)]
    pub list: Option<f64>,
    /// Coupon that the firm currently offers. Every simulation uses it. It lowers the evaluation
    /// bills and no other fee, starting from [`Self::full_price`]. `None` charges `eval`, and
    /// [`Coupon::none`] the full price.
    #[serde(default)]
    pub coupon: Option<Coupon>,
    /// How often the evaluation is billed.
    pub billing: Billing,
    /// Price of a reset. Not used: every path buys a new account instead.
    pub reset: f64,
    /// Paid once when an evaluation is passed and the funded account starts.
    pub activation: f64,
    /// Paid for every started month of 21 trading days in the funded account.
    pub funded_monthly: f64,
}

/// Required `.plan` keys of the header. `fee.list` and `fee.coupon` are optional.
pub const KEYS: &[&str] = &[
    "fee.eval",
    "fee.billing",
    "fee.reset",
    "fee.activation",
    "fee.funded_monthly",
];

/// Started months of 21 trading days in `t` trading days, at least one.
#[inline]
pub fn months(t: i64) -> i64 {
    1 + (t.max(1) - 1).div_euclid(21)
}

impl FeeSchedule {
    /// Reads one `.plan` key.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "fee.eval" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.eval = v;
                    true
                } else {
                    false
                }
            })),
            "fee.list" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.list = Some(v);
                    true
                } else {
                    false
                }
            })),
            "fee.coupon" => SetStatus::from_bool(val.parse().is_ok_and(|coupon| {
                self.coupon = Some(coupon);
                true
            })),
            "fee.billing" => match val.trim() {
                "once" => {
                    self.billing = Billing::Once;
                    SetStatus::Ok
                }
                "monthly" => {
                    self.billing = Billing::Monthly;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "fee.reset" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.reset = v;
                    true
                } else {
                    false
                }
            })),
            "fee.activation" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.activation = v;
                    true
                } else {
                    false
                }
            })),
            "fee.funded_monthly" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.funded_monthly = v;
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
        kv::check_non_negative("fee.eval", self.eval)?;
        if let Some(list) = self.list {
            kv::check_non_negative("fee.list", list)?;
        }
        if let Some(coupon) = &self.coupon {
            coupon.validate()?;
        }
        kv::check_non_negative("fee.reset", self.reset)?;
        kv::check_non_negative("fee.activation", self.activation)?;
        kv::check_non_negative("fee.funded_monthly", self.funded_monthly)
    }

    /// The recorded price without the coupon: `list` if it is asked for and known, else `eval`. See
    /// [`Self::eval_bill`] for what a simulation charges.
    #[inline]
    pub fn effective_eval_price(&self, use_list_price: bool) -> f64 {
        if use_list_price {
            self.list.unwrap_or(self.eval)
        } else {
            self.eval
        }
    }

    /// Price that a coupon is taken off: the list price, or `eval` when that is higher. A list
    /// price below `eval` leaves something out, such as an add-on.
    #[inline]
    pub fn full_price(&self) -> f64 {
        self.list.map_or(self.eval, |list| list.max(self.eval))
    }

    /// Amount of the evaluation bill with the 0-based number `bill`.
    #[inline]
    pub fn eval_bill(&self, bill: usize) -> f64 {
        match &self.coupon {
            None => self.eval,
            Some(coupon) => coupon.apply(self.full_price(), bill),
        }
    }

    /// Number of leading evaluation bills that can differ from all later ones.
    #[inline]
    pub fn eval_bills_before_last(&self) -> usize {
        self.coupon
            .as_ref()
            .map_or(0, |c| c.0.len().saturating_sub(1))
    }

    /// Everything paid for an evaluation of `t_eval` trading days. A plan without an evaluation
    /// (`has_eval_phase == false`) is billed once.
    pub fn evaluation(&self, t_eval: i64, has_eval_phase: bool) -> f64 {
        if self.billing == Billing::Once || !has_eval_phase {
            return self.eval_bill(0);
        }
        let months = months(t_eval);
        let head = (self.eval_bills_before_last() as i64).min(months);
        let first: f64 = (0..head as usize).map(|bill| self.eval_bill(bill)).sum();
        first + self.eval_bill(self.eval_bills_before_last()) * ((months - head) as f64)
    }

    /// Fee for the step from the evaluation to the funded account.
    #[inline]
    pub fn activation(&self) -> f64 {
        self.activation
    }

    /// Monthly fees of `t_funded` trading days in the funded account, if it was `reached`.
    #[inline]
    pub fn funded(&self, t_funded: i64, reached: bool) -> f64 {
        if self.funded_monthly <= 0.0 || !reached {
            return 0.0;
        }
        self.funded_monthly * (months(t_funded) as f64)
    }
}
