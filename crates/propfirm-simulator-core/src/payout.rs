//! Payouts of a funded account.
//!
//! At the end of a day [`PayoutRule::quote`] checks every condition and gives the largest amount that
//! can be withdrawn. If the strategy accepts, [`PayoutRule::execute`] books it and returns what the
//! trader gets after the profit split and fees.
//!
//! A firm can also refuse a payout that meets all of its rules. [`PayoutRule::honor_prob`] is the
//! probability that it pays. A refusal closes the account, and [`PayoutRule::denial_bans`] says
//! whether the trader can buy another one.
//!
//! The payout window is the time since the last payout, or since the start of the funded account.
//!
//! Formulas: Section 6 of `docs/rule_math.tex`.

use serde::{Deserialize, Serialize};

use crate::kv::{self, CapList, NumList, SetStatus};
use crate::state::Account;

/// Which day is compared with which profit by the consistency rule for payouts. $c$ is the share in
/// [`PayoutRule::consistency`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsScope {
    /// Best day of the payout window against the profit of the window: $b \le c\,p$.
    #[default]
    Cycle,
    /// Best day of the whole phase against the profit of the window: $b_{\mathrm{ever}} \le c\,p$.
    Perpetual,
    /// Best day of the whole phase against all profit, withdrawals included:
    /// $b_{\mathrm{ever}} \le c\,(x + W)$.
    Gross,
}

impl ConsScope {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cycle => "cycle",
            Self::Perpetual => "perpetual",
            Self::Gross => "gross",
        }
    }
}

/// What [`PayoutRule::frac`] is a share of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FracBase {
    /// The balance $x$.
    #[default]
    Balance,
    /// The profit $p$ of the payout window.
    Cycle,
}

impl FracBase {
    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Balance => "balance",
            Self::Cycle => "cycle",
        }
    }
}

/// One tier of a profit split that depends on the total withdrawn so far.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitTier {
    /// The tier ends when this much was withdrawn in total (`None` = never, for the last tier).
    pub up_to: Option<f64>,
    /// Share of the trader within the tier.
    pub share: f64,
}

/// Result of [`PayoutRule::quote`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PayoutQuote {
    /// All conditions are met and `amount` is at least `payout.min` and above zero.
    pub ok: bool,
    /// Largest amount that can be withdrawn, before the profit split.
    pub amount: f64,
    /// Cap for this payout (`None` = no cap). `payout_policy = max` waits until it is reached.
    pub cap: Option<f64>,
}

/// Most tiers accepted in a profit split.
pub const MAX_SPLIT_TIERS: usize = 64;

/// Payout rules of a funded account.
///
/// `0` switches a rule off, except for `frac` and the shares of the profit split.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayoutRule {
    /// Smallest number of days with a trade in the payout window.
    pub min_days: i64,
    /// Smallest number of winning days in the payout window.
    pub win_days: i64,
    /// Profit that makes a day a winning day (`0.0` = every day with a trade).
    pub win_day_min: f64,
    /// Largest share of the profit that one day may have, by payout number (`0.0` = no rule).
    pub consistency: NumList,
    /// Which day and which profit `consistency` compares.
    #[serde(default)]
    pub cons_scope: ConsScope,
    /// Balance that is needed for a payout.
    pub buffer: f64,
    /// Whether a payout may take the buffer as well. If not, only the balance above it.
    pub buffer_withdrawable: bool,
    /// Profit needed in the payout window, by payout number. With `0.0` the window still must not
    /// have lost money.
    pub min_profit: NumList,
    /// Largest share of `frac_base` in one payout.
    pub frac: f64,
    /// What `frac` is a share of.
    pub frac_base: FracBase,
    /// Smallest payout.
    pub min: f64,
    /// Largest payout, by payout number.
    pub max: CapList,
    /// Share of the trader where none of the schedules below applies.
    pub split: f64,
    /// Share of the trader by total withdrawn. Replaces `split` when it is not empty.
    #[serde(default)]
    pub split_tiers: Vec<SplitTier>,
    /// The part of a payout that comes from the balance above this level is split with
    /// `split_above` (`0.0` = off).
    pub split_above_level: f64,
    /// A payout of at least this size is split with `split_above` (`0.0` = off).
    pub split_above_size: f64,
    /// Share of the trader for the two rules above.
    pub split_above: f64,
    /// Calendar days between payouts, see [`Self::cycle_trading_days`].
    pub cycle_days: f64,
    /// Number of payouts after which the account ends as `graduated` (`0` = no limit).
    pub max_count: i64,
    /// Level that the drawdown floor has at least after a payout (`None` = a payout does not move
    /// the floor).
    #[serde(default)]
    pub floor_after: Option<f64>,
    /// Fixed fee per payout, taken from the trader's share.
    pub fee: f64,
    /// Fee as a part of the trader's share.
    pub fee_pct: f64,
    /// Most that can be withdrawn from the account in total.
    pub lifetime_cap: f64,
    /// Most that can be withdrawn per month of 21 trading days.
    #[serde(default)]
    pub monthly_cap: f64,
    /// From the second payout on, the profit of the window has to be at least this share of the
    /// payout. `0.5` allows a payout of twice the new profit.
    pub new_profit_share: f64,
    /// Probability that the firm pays a requested payout (`1.0` = always). Every request is decided
    /// on its own. A denied one ends the account as [`crate::EndReason::Denied`].
    #[serde(default = "always_honored")]
    pub honor_prob: f64,
    /// Whether a denied payout also bans the trader from the firm. If not, the trader can buy a new
    /// account. A single purchase is the same either way, only the figures per trader differ.
    #[serde(default)]
    pub denial_bans: bool,
}

/// Default of [`PayoutRule::honor_prob`], also for exported plans from before it existed.
fn always_honored() -> f64 {
    1.0
}

impl Default for PayoutRule {
    fn default() -> Self {
        Self {
            min_days: 0,
            win_days: 0,
            win_day_min: 0.0,
            consistency: NumList::one(0.0),
            cons_scope: ConsScope::Cycle,
            buffer: 0.0,
            buffer_withdrawable: false,
            min_profit: NumList::one(0.0),
            frac: 0.0,
            frac_base: FracBase::Balance,
            min: 0.0,
            max: CapList::one(None),
            split: 0.0,
            split_tiers: Vec::new(),
            split_above_level: 0.0,
            split_above_size: 0.0,
            split_above: 0.0,
            cycle_days: 0.0,
            max_count: 0,
            floor_after: None,
            fee: 0.0,
            fee_pct: 0.0,
            lifetime_cap: 0.0,
            monthly_cap: 0.0,
            new_profit_share: 0.0,
            honor_prob: always_honored(),
            denial_bans: false,
        }
    }
}

/// Required `.plan` keys of a funded phase. Those in [`OPTIONAL_KEYS`] can be left out.
pub const KEYS: &[&str] = &[
    "payout.min_days",
    "payout.win_days",
    "payout.win_day_min",
    "payout.consistency",
    "payout.buffer",
    "payout.buffer_withdrawable",
    "payout.min_profit",
    "payout.frac",
    "payout.frac_base",
    "payout.min",
    "payout.max",
    "payout.split",
    "payout.split_tiers",
    "payout.split_above_level",
    "payout.split_above_size",
    "payout.split_above",
    "payout.cycle_days",
    "payout.max_count",
    "payout.floor_after",
    "payout.fee",
    "payout.fee_pct",
    "payout.lifetime_cap",
    "payout.new_profit_share",
];

/// Optional `.plan` keys of a funded phase. Their defaults are `cycle`, `0`, `1` and `0`.
pub const OPTIONAL_KEYS: &[&str] = &[
    "payout.cons_scope",
    "payout.monthly_cap",
    "payout.honor_prob",
    "payout.denial_bans",
];

/// Whether `key` belongs to the payout rules, optional keys included.
pub fn is_payout_key(key: &str) -> bool {
    KEYS.contains(&key) || OPTIONAL_KEYS.contains(&key)
}

impl PayoutRule {
    /// Reads one `.plan` key.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "payout.min_days" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                self.min_days = v;
                true
            })),
            "payout.win_days" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                self.win_days = v;
                true
            })),
            "payout.win_day_min" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.win_day_min = v;
                    true
                } else {
                    false
                }
            })),
            "payout.consistency" => {
                SetStatus::from_bool(kv::parse_num_list(val).is_some_and(|l| {
                    if l.as_slice().iter().all(|v| (0.0..=1.0).contains(v)) {
                        self.consistency = l;
                        true
                    } else {
                        false
                    }
                }))
            }
            "payout.cons_scope" => match val.trim() {
                "cycle" => {
                    self.cons_scope = ConsScope::Cycle;
                    SetStatus::Ok
                }
                "perpetual" => {
                    self.cons_scope = ConsScope::Perpetual;
                    SetStatus::Ok
                }
                "gross" => {
                    self.cons_scope = ConsScope::Gross;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "payout.buffer" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.buffer = v;
                    true
                } else {
                    false
                }
            })),
            "payout.buffer_withdrawable" => {
                SetStatus::from_bool(kv::parse_flag(val).is_some_and(|b| {
                    self.buffer_withdrawable = b;
                    true
                }))
            }
            "payout.min_profit" => SetStatus::from_bool(kv::parse_num_list(val).is_some_and(|l| {
                if l.as_slice().iter().all(|&v| v >= 0.0) {
                    self.min_profit = l;
                    true
                } else {
                    false
                }
            })),
            "payout.frac" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if (0.0..=1.0).contains(&v) {
                    self.frac = v;
                    true
                } else {
                    false
                }
            })),
            "payout.frac_base" => match val.trim() {
                "balance" => {
                    self.frac_base = FracBase::Balance;
                    SetStatus::Ok
                }
                "cycle" => {
                    self.frac_base = FracBase::Cycle;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "payout.min" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.min = v;
                    true
                } else {
                    false
                }
            })),
            "payout.max" => SetStatus::from_bool(kv::parse_cap_list(val).is_some_and(|l| {
                if l.as_slice().iter().flatten().all(|&v| v > 0.0) {
                    self.max = l;
                    true
                } else {
                    false
                }
            })),
            "payout.split" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if (0.0..=1.0).contains(&v) {
                    self.split = v;
                    true
                } else {
                    false
                }
            })),
            "payout.split_tiers" => {
                let t = val.trim();
                if t == "none" {
                    self.split_tiers.clear();
                    return SetStatus::Ok;
                }
                let mut tiers = Vec::new();
                let mut prev_amt = 0.0;
                for item in t.split(',') {
                    let Some((lhs, rhs)) = item.split_once(':') else {
                        return SetStatus::Bad;
                    };
                    let Some(up_to) = kv::parse_num_or_none(lhs) else {
                        return SetStatus::Bad;
                    };
                    let Some(share) = kv::parse_num(rhs) else {
                        return SetStatus::Bad;
                    };
                    if !(0.0..=1.0).contains(&share) || tiers.len() >= MAX_SPLIT_TIERS {
                        return SetStatus::Bad;
                    }
                    let cur_val = up_to.unwrap_or(f64::INFINITY);
                    if cur_val <= prev_amt {
                        return SetStatus::Bad;
                    }
                    prev_amt = cur_val;
                    tiers.push(SplitTier { up_to, share });
                }
                // The last tier must be open-ended (`None` / `inf`).
                if tiers.is_empty() || tiers.last().is_none_or(|last| last.up_to.is_some()) {
                    return SetStatus::Bad;
                }
                self.split_tiers = tiers;
                SetStatus::Ok
            }
            "payout.split_above_level" => {
                SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                    if v >= 0.0 {
                        self.split_above_level = v;
                        true
                    } else {
                        false
                    }
                }))
            }
            "payout.split_above_size" => {
                SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                    if v >= 0.0 {
                        self.split_above_size = v;
                        true
                    } else {
                        false
                    }
                }))
            }
            "payout.split_above" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if (0.0..=1.0).contains(&v) {
                    self.split_above = v;
                    true
                } else {
                    false
                }
            })),
            "payout.cycle_days" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.cycle_days = v;
                    true
                } else {
                    false
                }
            })),
            "payout.max_count" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                self.max_count = v;
                true
            })),
            "payout.floor_after" => {
                let t = val.trim();
                if t == "none" {
                    self.floor_after = None;
                    return SetStatus::Ok;
                }
                SetStatus::from_bool(kv::parse_num(t).is_some_and(|v| {
                    self.floor_after = Some(v);
                    true
                }))
            }
            "payout.fee" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.fee = v;
                    true
                } else {
                    false
                }
            })),
            "payout.fee_pct" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if (0.0..=1.0).contains(&v) {
                    self.fee_pct = v;
                    true
                } else {
                    false
                }
            })),
            "payout.lifetime_cap" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.lifetime_cap = v;
                    true
                } else {
                    false
                }
            })),
            "payout.monthly_cap" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.monthly_cap = v;
                    true
                } else {
                    false
                }
            })),
            "payout.new_profit_share" => {
                SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                    if (0.0..=1.0).contains(&v) {
                        self.new_profit_share = v;
                        true
                    } else {
                        false
                    }
                }))
            }
            "payout.honor_prob" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if (0.0..=1.0).contains(&v) {
                    self.honor_prob = v;
                    true
                } else {
                    false
                }
            })),
            "payout.denial_bans" => SetStatus::from_bool(kv::parse_flag(val).is_some_and(|b| {
                self.denial_bans = b;
                true
            })),
            _ => SetStatus::Unknown,
        }
    }

    /// Checks that every value is in its range and that at most one split schedule is used.
    pub fn validate(&self) -> Result<(), String> {
        kv::check_count("payout.min_days", self.min_days)?;
        kv::check_count("payout.win_days", self.win_days)?;
        kv::check_non_negative("payout.win_day_min", self.win_day_min)?;
        kv::check_list_len("payout.consistency", self.consistency.as_slice().len())?;
        for &v in self.consistency.as_slice() {
            kv::check_share("payout.consistency", v)?;
        }
        kv::check_non_negative("payout.buffer", self.buffer)?;
        kv::check_list_len("payout.min_profit", self.min_profit.as_slice().len())?;
        for &v in self.min_profit.as_slice() {
            kv::check_non_negative("payout.min_profit", v)?;
        }
        kv::check_share("payout.frac", self.frac)?;
        kv::check_non_negative("payout.min", self.min)?;
        kv::check_list_len("payout.max", self.max.as_slice().len())?;
        for &v in self.max.as_slice().iter().flatten() {
            if !(v.is_finite() && v > 0.0) {
                return Err(format!(
                    "payout.max must be a finite number > 0, got {v} (use none for no cap)"
                ));
            }
        }
        kv::check_share("payout.split", self.split)?;
        self.validate_tiers()?;
        kv::check_non_negative("payout.split_above_level", self.split_above_level)?;
        kv::check_non_negative("payout.split_above_size", self.split_above_size)?;
        kv::check_share("payout.split_above", self.split_above)?;
        let schedules = [
            !self.split_tiers.is_empty(),
            self.split_above_level > 0.0,
            self.split_above_size > 0.0,
        ];
        if schedules.iter().filter(|&&used| used).count() > 1 {
            return Err(
                "payout.split_tiers, payout.split_above_level and payout.split_above_size exclude each other"
                    .to_string(),
            );
        }
        kv::check_non_negative("payout.cycle_days", self.cycle_days)?;
        if self.cycle_days > kv::MAX_COUNT as f64 {
            return Err(format!(
                "payout.cycle_days is too large: {}",
                self.cycle_days
            ));
        }
        kv::check_count("payout.max_count", self.max_count)?;
        if let Some(level) = self.floor_after
            && !level.is_finite()
        {
            return Err(format!(
                "payout.floor_after must be finite or none, got {level}"
            ));
        }
        kv::check_non_negative("payout.fee", self.fee)?;
        kv::check_share("payout.fee_pct", self.fee_pct)?;
        kv::check_non_negative("payout.lifetime_cap", self.lifetime_cap)?;
        kv::check_non_negative("payout.monthly_cap", self.monthly_cap)?;
        kv::check_share("payout.new_profit_share", self.new_profit_share)?;
        kv::check_share("payout.honor_prob", self.honor_prob)
    }

    /// Checks that the tiers ascend and that the last one has no end.
    fn validate_tiers(&self) -> Result<(), String> {
        let Some((last, _)) = self.split_tiers.split_last() else {
            return Ok(());
        };
        if self.split_tiers.len() > MAX_SPLIT_TIERS {
            return Err(format!(
                "payout.split_tiers has more than {MAX_SPLIT_TIERS} tiers"
            ));
        }
        if last.up_to.is_some() {
            return Err("the last tier of payout.split_tiers must be open-ended".to_string());
        }
        let mut prev = 0.0;
        for (i, tier) in self.split_tiers.iter().enumerate() {
            kv::check_share("payout.split_tiers share", tier.share)?;
            match tier.up_to {
                Some(up_to) if up_to.is_finite() && up_to > prev => prev = up_to,
                None if i + 1 == self.split_tiers.len() => {}
                _ => {
                    return Err(
                        "payout.split_tiers thresholds must be positive, finite and ascending"
                            .to_string(),
                    );
                }
            }
        }
        Ok(())
    }

    /// Trading days between payouts, or `None` without such a rule.
    ///
    /// Seven calendar days count as five trading days, rounded to the nearest day but at least one.
    #[inline]
    pub fn cycle_trading_days(&self) -> Option<i64> {
        (self.cycle_days > 0.0).then(|| ((self.cycle_days * 5.0 / 7.0 + 0.5).floor() as i64).max(1))
    }

    /// Profit that makes a day a winning day.
    #[inline]
    pub fn win_day_min(&self) -> f64 {
        self.win_day_min
    }

    /// Whether a payout is possible today, and how much can be withdrawn.
    ///
    /// `floor` is the current drawdown floor. `keep` is the distance to the floor that the strategy
    /// wants to have left after the payout (`payout_keep`).
    pub fn quote(&self, a: &Account, floor: f64, keep: f64) -> PayoutQuote {
        let k = a.k.max(0) as usize;
        let cap = self.max.at(k);
        let ineligible = PayoutQuote {
            ok: false,
            amount: 0.0,
            cap,
        };
        if self.max_count > 0 && a.k >= self.max_count {
            return ineligible;
        }
        if a.n < self.min_days {
            return ineligible;
        }
        if a.w < self.win_days {
            return ineligible;
        }
        let c = self.consistency.at(k);
        if c != 0.0 {
            if kv::le(a.p, 0.0) {
                return ineligible;
            }
            match self.cons_scope {
                ConsScope::Perpetual => {
                    if !kv::le(a.b_ever, c * a.p) {
                        return ineligible;
                    }
                }
                ConsScope::Gross => {
                    let gross_profit = a.x + a.wd;
                    if kv::le(gross_profit, 0.0) || !kv::le(a.b_ever, c * gross_profit) {
                        return ineligible;
                    }
                }
                ConsScope::Cycle => {
                    if !kv::le(a.b, c * a.p) {
                        return ineligible;
                    }
                }
            }
        }
        if !kv::ge(a.p, self.min_profit.at(k)) {
            return ineligible;
        }
        if self.cycle_trading_days().is_some_and(|cyc| a.since < cyc) {
            return ineligible;
        }
        if self.buffer != 0.0 && !kv::ge(a.x, self.buffer) {
            return ineligible;
        }

        let base = match self.frac_base {
            FracBase::Cycle => a.p,
            FracBase::Balance => a.x,
        };
        let mut amt = self.frac * base;
        if let Some(c_cap) = cap
            && c_cap < amt
        {
            amt = c_cap;
        }
        if self.buffer > 0.0 && !self.buffer_withdrawable {
            let v = a.x - self.buffer;
            if v < amt {
                amt = v;
            }
        }
        let f_after = match self.floor_after {
            Some(fa) if fa > floor => fa,
            _ => floor,
        };
        let room = a.x - f_after - keep;
        if room < amt {
            amt = room;
        }
        if self.lifetime_cap > 0.0 {
            let v = self.lifetime_cap - a.wd;
            if v < amt {
                amt = v;
            }
        }
        if self.monthly_cap > 0.0 {
            let v = self.monthly_cap - a.wd_month;
            if v < amt {
                amt = v;
            }
        }
        if self.new_profit_share > 0.0 && a.k >= 1 {
            let v = a.p / self.new_profit_share;
            if v < amt {
                amt = v;
            }
        }
        PayoutQuote {
            ok: kv::ge(amt, self.min) && !kv::le(amt, 0.0),
            amount: amt,
            cap,
        }
    }

    /// The trader's part of a payout of `amt`, before payout fees.
    pub fn share_of(&self, a: &Account, amt: f64) -> f64 {
        if !self.split_tiers.is_empty() {
            let mut s = 0.0;
            let mut lo = 0.0;
            let w0 = a.wd;
            let w1 = a.wd + amt;
            for tier in &self.split_tiers {
                let hi = tier.up_to.unwrap_or(f64::INFINITY);
                let from = w0.max(lo);
                let to = w1.min(hi);
                if to > from {
                    s += (to - from) * tier.share;
                }
                lo = hi;
            }
            return s;
        }
        if self.split_above_level > 0.0 {
            let hi = (a.x - self.split_above_level).clamp(0.0, amt);
            return hi * self.split_above + (amt - hi) * self.split;
        }
        if self.split_above_size > 0.0 {
            return if kv::ge(amt, self.split_above_size) {
                amt * self.split_above
            } else {
                amt * self.split
            };
        }
        amt * self.split
    }

    /// Books a payout of `amt` and returns what the trader gets after split and fees.
    ///
    /// The account loop does the rest:
    /// [`crate::ddfloor::DdFloorRule::after_payout`], [`Account::reset_window`] and
    /// [`Self::graduated`].
    pub fn execute(&self, a: &mut Account, amt: f64) -> f64 {
        let share = self.share_of(a, amt);
        let net = share * (1.0 - self.fee_pct) - self.fee;
        a.x -= amt;
        a.wd += amt;
        a.wd_month += amt;
        a.k += 1;
        net
    }

    /// Level that the floor has at least after a payout.
    #[inline]
    pub fn floor_after(&self) -> Option<f64> {
        self.floor_after
    }

    /// Whether chance decides if a payout is paid. It does not at 0 and 1.
    #[inline]
    pub fn honor_is_random(&self) -> bool {
        self.honor_prob > 0.0 && self.honor_prob < 1.0
    }

    /// Whether the firm pays a requested payout. `draw` gives a uniform number in `[0, 1)` and is
    /// only called if chance decides.
    #[inline]
    pub fn honors(&self, draw: impl FnOnce() -> f64) -> bool {
        if self.honor_is_random() {
            draw() < self.honor_prob
        } else {
            self.honor_prob > 0.0
        }
    }

    /// Whether the account has had its last payout.
    #[inline]
    pub fn graduated(&self, a: &Account) -> bool {
        self.max_count > 0 && a.k >= self.max_count
    }
}
