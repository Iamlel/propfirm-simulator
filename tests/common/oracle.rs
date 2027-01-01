//! Exact outcome probabilities of a bracket strategy on one account phase.
//!
//! This is a second implementation of the contract rules, written from `docs/rule_math.tex` and
//! the rule documentation. It shares no code with the simulator: money is kept in whole
//! cents, every price step of every trade is an explicit branch, and probability mass is
//! propagated over all reachable account states instead of being sampled.

use std::collections::{BTreeMap, HashMap};

use propfirm_simulator::{
    BreachTiming, CapList, ConsAction, ConsBase, ConsScope, DdRef, DllAction, FracBase, NumList,
    Phase, PhaseKind, ScalingRow, SplitTier, StrategyConfig,
};

pub type Cents = i64;
const NO_FLOOR: Cents = i64::MIN / 4;

/// A share as an exact fraction.
pub type Ratio = (i64, i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trail {
    Static,
    Eod,
    Intraday,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Cycle,
    Perpetual,
    Gross,
}

/// Rules of one phase. Dollar amounts are in cents, `0` means "no such rule".
#[derive(Debug, Clone)]
pub struct Rules {
    pub funded: bool,
    /// The trader's own account: no floor and no payouts. The final balance belongs to the trader.
    pub personal: bool,
    pub dd: Cents,
    pub trail: Trail,
    pub gross: bool,
    pub cap: Option<Cents>,
    pub eod_breach: bool,
    pub dll: Cents,
    pub dll_hard: bool,
    pub day_cap: Cents,
    // Evaluation gate.
    pub target: Cents,
    pub min_days: i64,
    pub max_days: i64,
    pub cons: Option<Ratio>,
    pub cons_of_target: bool,
    pub cons_fail: bool,
    pub win_days: i64,
    pub win_day_min: Cents,
    // Payouts.
    pub pay_min_days: i64,
    pub pay_win_days: i64,
    pub pay_win_day_min: Cents,
    pub pay_cons: Vec<Option<Ratio>>,
    pub pay_scope: Scope,
    pub buffer: Cents,
    pub buffer_withdrawable: bool,
    pub min_profit: Vec<Cents>,
    pub frac: Ratio,
    pub frac_of_cycle: bool,
    pub pay_min: Cents,
    pub caps: Vec<Option<Cents>>,
    pub cycle_days: i64,
    pub max_count: i64,
    pub floor_after: Option<Cents>,
    pub lifetime_cap: Cents,
    pub monthly_cap: Cents,
    pub new_profit_share: Option<Ratio>,
    // Trader's share of a payout.
    pub split: Ratio,
    pub split_tiers: Vec<(Option<Cents>, Ratio)>,
    pub split_above_level: Cents,
    pub split_above_size: Cents,
    pub split_above: Ratio,
    pub pay_fee: Cents,
    pub pay_fee_pct: Ratio,
    /// Probability that a requested payout is paid. A refusal closes the account.
    pub honor: f64,
    /// Position limit by start-of-day profit, in tenths of a contract.
    pub ladder: Vec<(Cents, i64)>,
}

impl Rules {
    pub fn eval(dd: Cents, target: Cents) -> Self {
        Self {
            funded: false,
            personal: false,
            dd,
            trail: Trail::Static,
            gross: false,
            cap: None,
            eod_breach: false,
            dll: 0,
            dll_hard: false,
            day_cap: 0,
            target,
            min_days: 0,
            max_days: 0,
            cons: None,
            cons_of_target: false,
            cons_fail: false,
            win_days: 0,
            win_day_min: 0,
            pay_min_days: 0,
            pay_win_days: 0,
            pay_win_day_min: 0,
            pay_cons: vec![None],
            pay_scope: Scope::Cycle,
            buffer: 0,
            buffer_withdrawable: false,
            min_profit: vec![0],
            frac: (1, 1),
            frac_of_cycle: false,
            pay_min: 0,
            caps: vec![None],
            cycle_days: 0,
            max_count: 0,
            floor_after: None,
            lifetime_cap: 0,
            monthly_cap: 0,
            new_profit_share: None,
            split: (1, 1),
            split_tiers: Vec::new(),
            split_above_level: 0,
            split_above_size: 0,
            split_above: (0, 1),
            pay_fee: 0,
            pay_fee_pct: (0, 1),
            honor: 1.0,
            ladder: vec![(0, 50)],
        }
    }

    /// Whether a payout reaches the trader without any deduction.
    pub fn pays_in_full(&self) -> bool {
        self.split == (1, 1)
            && self.split_tiers.is_empty()
            && self.split_above_level == 0
            && self.split_above_size == 0
            && self.pay_fee == 0
            && self.pay_fee_pct.0 == 0
    }

    pub fn funded(dd: Cents) -> Self {
        Self {
            funded: true,
            pay_min: 100,
            ..Self::eval(dd, 0)
        }
    }

    pub fn personal() -> Self {
        Self {
            personal: true,
            ..Self::funded(0)
        }
    }

    /// The same contract in the simulator's types.
    pub fn to_phase(&self) -> Phase {
        let usd = |c: Cents| c as f64 / 100.0;
        let share = |r: Ratio| r.0 as f64 / r.1 as f64;
        let mut ph = Phase {
            kind: if self.personal {
                PhaseKind::Personal
            } else if self.funded {
                PhaseKind::Funded
            } else {
                PhaseKind::Eval
            },
            ..Default::default()
        };
        ph.floor.dd = usd(self.dd);
        ph.floor.ref_kind = match self.trail {
            Trail::Static => DdRef::Static,
            Trail::Eod => DdRef::Eod,
            Trail::Intraday => DdRef::Intraday,
        };
        ph.floor.gross = self.gross;
        ph.floor.cap = self.cap.map(usd);
        ph.floor.breach = if self.personal {
            BreachTiming::Never
        } else if self.eod_breach {
            BreachTiming::Eod
        } else {
            BreachTiming::Intraday
        };
        ph.daily.dll = usd(self.dll);
        ph.daily.action = if self.dll_hard {
            DllAction::Hard
        } else {
            DllAction::Soft
        };
        ph.daily.day_profit_cap = usd(self.day_cap);
        ph.sizing.rows = self
            .ladder
            .iter()
            .map(|&(profit, tenths)| ScalingRow {
                profit: usd(profit),
                minis: tenths as f64 / 10.0,
            })
            .collect();
        ph.sizing.micro_ratio = 10.0;
        ph.gate.target = usd(self.target);
        ph.gate.min_days = self.min_days;
        ph.gate.max_days = self.max_days;
        ph.gate.consistency = self.cons.map_or(0.0, share);
        ph.gate.cons_base = if self.cons_of_target {
            ConsBase::Target
        } else {
            ConsBase::Total
        };
        ph.gate.cons_action = if self.cons_fail {
            ConsAction::Fail
        } else {
            ConsAction::Extend
        };
        ph.gate.win_days = self.win_days;
        ph.gate.win_day_min = usd(self.win_day_min);
        ph.pay.min_days = self.pay_min_days;
        ph.pay.win_days = self.pay_win_days;
        ph.pay.win_day_min = usd(self.pay_win_day_min);
        ph.pay.consistency = NumList(self.pay_cons.iter().map(|c| c.map_or(0.0, share)).collect());
        ph.pay.cons_scope = match self.pay_scope {
            Scope::Cycle => ConsScope::Cycle,
            Scope::Perpetual => ConsScope::Perpetual,
            Scope::Gross => ConsScope::Gross,
        };
        ph.pay.buffer = usd(self.buffer);
        ph.pay.buffer_withdrawable = self.buffer_withdrawable;
        ph.pay.min_profit = NumList(self.min_profit.iter().map(|&c| usd(c)).collect());
        ph.pay.frac = share(self.frac);
        ph.pay.frac_base = if self.frac_of_cycle {
            FracBase::Cycle
        } else {
            FracBase::Balance
        };
        ph.pay.min = usd(self.pay_min);
        ph.pay.max = CapList(self.caps.iter().map(|c| c.map(usd)).collect());
        ph.pay.split = share(self.split);
        ph.pay.split_tiers = self
            .split_tiers
            .iter()
            .map(|&(up_to, s)| SplitTier {
                up_to: up_to.map(usd),
                share: share(s),
            })
            .collect();
        ph.pay.split_above_level = usd(self.split_above_level);
        ph.pay.split_above_size = usd(self.split_above_size);
        ph.pay.split_above = share(self.split_above);
        ph.pay.fee = usd(self.pay_fee);
        ph.pay.fee_pct = share(self.pay_fee_pct);
        ph.pay.cycle_days = self.cycle_days as f64;
        ph.pay.max_count = self.max_count;
        ph.pay.floor_after = self.floor_after.map(usd);
        ph.pay.lifetime_cap = usd(self.lifetime_cap);
        ph.pay.monthly_cap = usd(self.monthly_cap);
        ph.pay.honor_prob = self.honor;
        ph.pay.new_profit_share = self.new_profit_share.map_or(0.0, share);
        ph
    }
}

/// Bracket trader. `edge` is the expected profit per contract and trade before costs.
#[derive(Debug, Clone)]
pub struct Trader {
    /// Requested position in tenths of a contract.
    pub contracts: i64,
    pub trades_per_day: i64,
    /// Stop and target distances in price steps.
    pub stop: i64,
    pub target: i64,
    /// Dollar value of one price step, in cents.
    pub step: Cents,
    pub edge: Cents,
    pub cost: Cents,
    pub profit_stop: Cents,
    pub loss_stop: Cents,
    pub stop_at_target: bool,
    pub keep: Cents,
    pub payout_max_only: bool,
    pub give_up_days: i64,
    pub max_days: i64,
}

impl Trader {
    pub fn coin(trades_per_day: i64) -> Self {
        Self {
            contracts: 10,
            trades_per_day,
            stop: 1,
            target: 1,
            step: 10_000,
            edge: 0,
            cost: 0,
            profit_stop: 0,
            loss_stop: 0,
            stop_at_target: true,
            keep: 0,
            payout_max_only: false,
            give_up_days: 250,
            max_days: 250,
        }
    }

    pub fn to_strategy(&self) -> StrategyConfig {
        let usd = |c: Cents| c as f64 / 100.0;
        StrategyConfig::parse(
            &format!(
                "model = bracket\ntick_value = 1\ncontracts = {}\ncost_rt = {}\nstep_ticks = {}\n\
                 stop_ticks = {}\ntarget_ticks = {}\nedge_ticks = {}\ntrades_per_day = {}\n\
                 daily_profit_stop = {}\ndaily_loss_stop = {}\nstop_at_target = {}\n\
                 payout_keep = {}\npayout_policy = {}\neval_give_up_days = {}\n",
                self.contracts as f64 / 10.0,
                usd(self.cost),
                usd(self.step),
                usd(self.step * self.stop),
                usd(self.step * self.target),
                usd(self.edge),
                self.trades_per_day,
                usd(self.profit_stop),
                usd(self.loss_stop),
                i64::from(self.stop_at_target),
                usd(self.keep),
                if self.payout_max_only { "max" } else { "asap" },
                self.give_up_days,
            ),
            "oracle",
        )
        .expect("oracle trader converts to a strategy")
    }

    /// Per-step up probability that gives the requested edge, found by bisection on the
    /// gambler's-ruin formula.
    fn up_probability(&self) -> f64 {
        if self.edge == 0 && self.stop == self.target {
            return 0.5;
        }
        let (a, c) = (self.stop as f64, self.target as f64);
        let value = |u: f64| {
            let r = (1.0 - u) / u;
            let win = if (r - 1.0).abs() < 1e-9 {
                a / (a + c)
            } else {
                (1.0 - r.powf(a)) / (1.0 - r.powf(a + c))
            };
            win * c - (1.0 - win) * a
        };
        let goal = self.edge as f64 / self.step as f64;
        if goal == 0.0 {
            return 0.5;
        }
        let (mut lo, mut hi) = (1e-6, 1.0 - 1e-6);
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if value(mid) < goal {
                lo = mid
            } else {
                hi = mid
            }
        }
        0.5 * (lo + hi)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct State {
    x: Cents,
    m: Cents,
    f_min: Cents,
    best: Cents,
    best_ever: Cents,
    p: Cents,
    n: i64,
    w: i64,
    k: i64,
    since: i64,
    wd: Cents,
    wd_month: Cents,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Exit {
    Model,
    Failed,
    Locked,
}

/// Weighted first and second moment.
#[derive(Debug, Clone, Copy, Default)]
pub struct Moments {
    pub mass: f64,
    pub m1: f64,
    pub m2: f64,
}

impl Moments {
    fn add(&mut self, v: f64, p: f64) {
        self.mass += p;
        self.m1 += p * v;
        self.m2 += p * v * v;
    }
    pub fn mean(&self) -> f64 {
        if self.mass > 0.0 {
            self.m1 / self.mass
        } else {
            0.0
        }
    }
    pub fn var(&self) -> f64 {
        if self.mass > 0.0 {
            (self.m2 / self.mass - self.mean().powi(2)).max(0.0)
        } else {
            0.0
        }
    }
}

/// Exact outcome of one phase. Dollar moments are in dollars.
#[derive(Debug, Clone, Default)]
pub struct Exact {
    pub passed: f64,
    pub breach: f64,
    pub blocked: f64,
    pub timeout: f64,
    pub graduated: f64,
    pub horizon: f64,
    pub denied: f64,
    pub days_to_pass: Moments,
    pub days: Moments,
    pub x_end: Moments,
    pub payouts: Moments,
    pub first_pay_day: Moments,
    /// Probability of each total withdrawn amount, in cents. In a personal account that is the final
    /// balance.
    pub gross: BTreeMap<Cents, f64>,
    /// `E[x_end + gross + cost + forfeit]`, zero for a fair game.
    pub fair_game: f64,
    /// Expected amount paid to the trader after split and payout fees, in dollars.
    pub net: f64,
    /// Expected sum of squared single payouts to the trader, and the largest one.
    pub net_sq: f64,
    pub net_max: f64,
    /// Probability that the phase ends on each day.
    pub end_day: BTreeMap<i64, f64>,
}

impl Exact {
    pub fn gross_moments(&self) -> Moments {
        let mut m = Moments::default();
        for (&g, &p) in &self.gross {
            m.add(g as f64 / 100.0, p);
        }
        m
    }
}

struct Trade {
    x: Cents,
    m: Cents,
    exit: Exit,
    p: f64,
}

type TradeKey = (Cents, Cents, Cents, Cents, Cents, Cents);

pub struct Oracle<'a> {
    rules: &'a Rules,
    trader: &'a Trader,
    u: f64,
    trades: HashMap<TradeKey, Vec<(Cents, Cents, Exit, f64)>>,
}

impl<'a> Oracle<'a> {
    pub fn solve(rules: &'a Rules, trader: &'a Trader) -> Exact {
        let mut o = Self {
            rules,
            trader,
            u: trader.up_probability(),
            trades: HashMap::new(),
        };
        o.run()
    }

    fn floor(&self, m: Cents, f_min: Cents) -> Cents {
        if self.rules.personal {
            return NO_FLOOR;
        }
        let mut f = m - self.rules.dd;
        if let Some(cap) = self.rules.cap {
            f = f.min(cap);
        }
        f.max(f_min)
    }

    /// All ways one trade can end, starting from balance `x` before costs.
    fn trade(&mut self, s: &State, x: Cents, m: Cents, x_day: Cents, tenths: i64) -> Vec<Trade> {
        let key = (
            x,
            m,
            s.f_min,
            if self.rules.dll > 0 { x_day } else { 0 },
            if self.rules.gross { s.wd } else { 0 },
            tenths,
        );
        if !self.trades.contains_key(&key) {
            let v = self.enumerate_trade(s, x, m, x_day, tenths);
            self.trades.insert(key, v);
        }
        self.trades[&key]
            .iter()
            .map(|&(x, m, exit, p)| Trade { x, m, exit, p })
            .collect()
    }

    fn enumerate_trade(
        &self,
        s: &State,
        x: Cents,
        m0: Cents,
        x_day: Cents,
        tenths: i64,
    ) -> Vec<(Cents, Cents, Exit, f64)> {
        let r = self.rules;
        let cost = self.trader.cost * tenths / 10;
        assert_eq!(
            cost * 10,
            self.trader.cost * tenths,
            "cost must split into tenths"
        );
        let step = self.trader.step * tenths / 10;
        let x = x - cost;
        if cost > 0 && !r.eod_breach && x <= self.floor(m0, s.f_min) {
            return vec![(x, m0, Exit::Failed, 1.0)];
        }
        let wd = if r.gross { s.wd } else { 0 };
        let (a, c) = (self.trader.stop, self.trader.target);
        let peak = |high: i64| {
            if r.trail == Trail::Intraday && high > i64::MIN {
                m0.max(x + high * step + wd)
            } else {
                m0
            }
        };
        // Live mass by (position, highest position). The first step can already be the lowest
        // point, so "no step yet" is a separate highest value (index 0).
        let highs = (a + c + 2) as usize;
        let width = (a + c + 1) as usize;
        let index = |z: i64, h: i64| ((z + a) as usize) * highs + h as usize;
        let high_of = |h: i64| if h == 0 { i64::MIN } else { h - 1 - a };
        let mut live = vec![0.0; width * highs];
        live[index(0, 0)] = 1.0;
        let mut ends: BTreeMap<(Cents, Cents, u8), f64> = BTreeMap::new();
        let mut left = 1.0;
        while left > 1e-15 {
            let mut next = vec![0.0; width * highs];
            left = 0.0;
            for z in -a..=c {
                for h in 0..highs as i64 {
                    let mass = live[index(z, h)];
                    if mass == 0.0 {
                        continue;
                    }
                    for (dz, pr) in [(1, self.u), (-1, 1.0 - self.u)] {
                        let q = mass * pr;
                        let nz = z + dz;
                        let nh = h.max(nz + a + 1);
                        let e = x + nz * step;
                        let m = peak(high_of(nh));
                        let exit = if !r.eod_breach && e <= self.floor(m, s.f_min) {
                            Some(Exit::Failed)
                        } else if r.dll > 0 && e - x_day <= -r.dll {
                            Some(if r.dll_hard {
                                Exit::Failed
                            } else {
                                Exit::Locked
                            })
                        } else if nz == c || nz == -a {
                            Some(Exit::Model)
                        } else {
                            None
                        };
                        match exit {
                            Some(kind) => *ends.entry((e, m, kind as u8)).or_insert(0.0) += q,
                            None => {
                                next[index(nz, nh)] += q;
                                left += q;
                            }
                        }
                    }
                }
            }
            live = next;
        }
        ends.into_iter()
            .map(|((e, m, kind), p)| {
                let exit = match kind {
                    0 => Exit::Model,
                    1 => Exit::Failed,
                    _ => Exit::Locked,
                };
                (e, m, exit, p)
            })
            .collect()
    }

    fn recognized(&self, d: Cents) -> Cents {
        if self.rules.day_cap > 0 {
            d.min(self.rules.day_cap)
        } else {
            d
        }
    }

    /// `best <= ratio * base`, exactly.
    fn within(best: Cents, ratio: Ratio, base: Cents) -> bool {
        best * ratio.1 <= ratio.0 * base
    }

    /// Firms write "the best day may be 40% of the profit" or "a day above 40% of the target
    /// raises the target to best day / 40%". Both ask for a balance of at least `best / share`.
    /// Where a large day ends the evaluation instead, no day may exceed the share of the target.
    fn gate(&self, x: Cents, best: Cents) -> bool {
        let r = self.rules;
        match r.cons {
            None => x >= r.target,
            Some(share) if r.cons_fail => x >= r.target && Self::within(best, share, r.target),
            Some((num, den)) => x >= r.target && x * num >= best * den,
        }
    }

    fn is_win(d: Cents, min: Cents) -> bool {
        min == 0 || d >= min
    }

    /// Size of the next entry in tenths of a contract, or `None` to stop for the day.
    fn next_size(&self, s: &State, x: Cents, x_day: Cents, entries: i64) -> Option<i64> {
        let t = self.trader;
        let r = self.rules;
        if entries >= t.trades_per_day
            || (t.profit_stop > 0 && x - x_day >= t.profit_stop)
            || (t.loss_stop > 0 && x_day - x >= t.loss_stop)
        {
            return None;
        }
        let allowed = r
            .ladder
            .iter()
            .rev()
            .find(|&&(profit, _)| profit <= x_day)
            .unwrap_or(&r.ladder[0])
            .1;
        let sized = |want: i64| Some(want.min(allowed)).filter(|&size| size > 0);
        if r.funded || !t.stop_at_target {
            return sized(t.contracts);
        }
        // Would the evaluation be passed (apart from day counts) if the day ended now?
        let d = self.recognized(x - x_day);
        let traded = entries > 0;
        let best = if traded { s.best.max(d) } else { s.best };
        if !self.gate(x_day + d, best) {
            return sized(t.contracts);
        }
        let n = s.n + i64::from(traded);
        let w = s.w + i64::from(traded && Self::is_win(d, r.win_day_min));
        if traded || (n >= r.min_days && w >= r.win_days) {
            None
        } else {
            sized(1)
        }
    }

    /// Trader's money from a payout, in dollars, with `s` taken before the withdrawal.
    fn net_payout(&self, s: &State, amount: Cents) -> f64 {
        let r = self.rules;
        let share = |ratio: Ratio| ratio.0 as f64 / ratio.1 as f64;
        let gross = if !r.split_tiers.is_empty() {
            // Dollar number `v` of all withdrawals so far falls into the first tier whose
            // limit it does not exceed.
            let mut sum = 0.0;
            let mut from = s.wd;
            for &(up_to, ratio) in &r.split_tiers {
                let to = up_to.map_or(s.wd + amount, |limit| limit.min(s.wd + amount));
                if to > from {
                    sum += (to - from) as f64 * share(ratio);
                    from = to;
                }
            }
            sum
        } else if r.split_above_level > 0 {
            let above = (s.x - r.split_above_level).clamp(0, amount);
            above as f64 * share(r.split_above) + (amount - above) as f64 * share(r.split)
        } else if r.split_above_size > 0 && amount >= r.split_above_size {
            amount as f64 * share(r.split_above)
        } else {
            amount as f64 * share(r.split)
        };
        (gross * (1.0 - share(r.pay_fee_pct)) - r.pay_fee as f64) / 100.0
    }

    /// Drops counters that can no longer influence anything, to merge equivalent states.
    fn canonical(&self, mut s: State) -> State {
        let r = self.rules;
        if r.funded {
            s.n = s.n.min(r.pay_min_days);
            s.w = s.w.min(r.pay_win_days);
            s.since = s.since.min(self.cycle_trading_days());
            // Only the best day that the consistency scope looks at matters.
            let any_cons = r.pay_cons.iter().any(Option::is_some);
            if !any_cons || r.pay_scope != Scope::Cycle {
                s.best = 0;
            }
            if !any_cons || r.pay_scope == Scope::Cycle {
                s.best_ever = 0;
            }
            if r.monthly_cap == 0 {
                s.wd_month = 0;
            }
        } else {
            s.n = s.n.min(r.min_days);
            s.w = s.w.min(r.win_days);
            s.since = 0;
            s.p = 0;
            s.best_ever = 0;
            // A best day within the share of the target itself never raises the target.
            if r.cons
                .is_none_or(|share| Self::within(s.best, share, r.target))
            {
                s.best = 0;
            }
        }
        s
    }

    fn cycle_trading_days(&self) -> i64 {
        let days = self.rules.cycle_days;
        if days == 0 {
            0
        } else {
            // round(days * 5 / 7), at least one
            ((days * 10 + 7) / 14).max(1)
        }
    }

    fn payout_amount(&self, s: &State) -> Option<Cents> {
        let r = self.rules;
        let at = |len: usize| (s.k as usize).min(len - 1);
        if (r.max_count > 0 && s.k >= r.max_count)
            || s.n < r.pay_min_days
            || s.w < r.pay_win_days
            || s.p < r.min_profit[at(r.min_profit.len())]
            || (r.cycle_days > 0 && s.since < self.cycle_trading_days())
            || (r.buffer > 0 && s.x < r.buffer)
        {
            return None;
        }
        if let Some(ratio) = r.pay_cons[at(r.pay_cons.len())] {
            let (best, base) = match r.pay_scope {
                Scope::Cycle => (s.best, s.p),
                Scope::Perpetual => (s.best_ever, s.p),
                Scope::Gross => (s.best_ever, s.x + s.wd),
            };
            if s.p <= 0 || base <= 0 || !Self::within(best, ratio, base) {
                return None;
            }
        }
        let base = if r.frac_of_cycle { s.p } else { s.x };
        assert_eq!(
            base * r.frac.0 % r.frac.1,
            0,
            "payout share must be whole cents"
        );
        let mut amount = base * r.frac.0 / r.frac.1;
        let cap = r.caps[at(r.caps.len())];
        if let Some(cap) = cap {
            amount = amount.min(cap);
        }
        if r.buffer > 0 && !r.buffer_withdrawable {
            amount = amount.min(s.x - r.buffer);
        }
        let floor = self
            .floor(s.m, s.f_min)
            .max(r.floor_after.unwrap_or(NO_FLOOR));
        amount = amount.min(s.x - floor - self.trader.keep);
        if r.lifetime_cap > 0 {
            amount = amount.min(r.lifetime_cap - s.wd);
        }
        if r.monthly_cap > 0 {
            amount = amount.min(r.monthly_cap - s.wd_month);
        }
        if let Some((num, den)) = r.new_profit_share
            && s.k > 0
        {
            assert_eq!(s.p * den % num, 0, "new-profit limit must be whole cents");
            amount = amount.min(s.p * den / num);
        }
        let wanted = !self.trader.payout_max_only || cap.is_none_or(|cap| amount >= cap);
        (amount >= r.pay_min && amount > 0 && wanted).then_some(amount)
    }

    fn run(&mut self) -> Exact {
        let r = self.rules.clone();
        let t = self.trader.clone();
        let mut out = Exact::default();
        let start = State {
            x: 0,
            m: 0,
            f_min: NO_FLOOR,
            best: 0,
            best_ever: 0,
            p: 0,
            n: 0,
            w: 0,
            k: 0,
            since: 0,
            wd: 0,
            wd_month: 0,
        };
        let last_day = if r.funded { t.max_days } else { t.give_up_days };
        let time_limit = (r.max_days > 0).then(|| (r.max_days * 5 / 7).max(1));
        let mut today: HashMap<State, f64> = HashMap::from([(start, 1.0)]);
        for day in 1..=last_day {
            let mut tomorrow: HashMap<State, f64> = HashMap::new();
            // A new 21-day month starts on days 22, 43, ...
            let new_month = day > 1 && (day - 1) % 21 == 0;
            for (mut s, mass) in std::mem::take(&mut today) {
                if new_month {
                    s.wd_month = 0;
                }
                let x_day = s.x;
                // Intraday states: (balance, peak, entries, failed) -> probability.
                let mut open: HashMap<(Cents, Cents), f64> = HashMap::from([((s.x, s.m), mass)]);
                let mut closed: HashMap<(Cents, Cents, bool, bool), f64> = HashMap::new();
                let mut entries = 0;
                while !open.is_empty() {
                    let mut still_open = HashMap::new();
                    for ((x, m), p) in open {
                        let Some(size) = self.next_size(&s, x, x_day, entries) else {
                            *closed.entry((x, m, false, entries > 0)).or_insert(0.0) += p;
                            continue;
                        };
                        out.fair_game += p * (t.cost * size) as f64 / 1000.0;
                        for end in self.trade(&s, x, m, x_day, size) {
                            let q = p * end.p;
                            match end.exit {
                                Exit::Failed => {
                                    *closed.entry((end.x, end.m, true, true)).or_insert(0.0) += q;
                                }
                                Exit::Locked => {
                                    *closed.entry((end.x, end.m, false, true)).or_insert(0.0) += q;
                                }
                                Exit::Model => {
                                    *still_open.entry((end.x, end.m)).or_insert(0.0) += q;
                                }
                            }
                        }
                    }
                    open = still_open;
                    entries += 1;
                }
                for ((x, m, failed, traded), mut p) in closed {
                    let mut e = s;
                    let d = self.recognized(x - x_day);
                    out.fair_game += p * (x - x_day - d) as f64 / 100.0;
                    e.x = x_day + d;
                    e.m = m;
                    let failed = failed || (r.eod_breach && e.x <= self.floor(e.m, e.f_min));
                    if r.trail != Trail::Static {
                        e.m = e.m.max(e.x + if r.gross { e.wd } else { 0 });
                    }
                    let win_min = if r.funded {
                        r.pay_win_day_min
                    } else {
                        r.win_day_min
                    };
                    if traded {
                        e.n += 1;
                        e.p += d;
                        e.best = e.best.max(d);
                        e.best_ever = e.best_ever.max(d);
                        e.w += i64::from(Self::is_win(d, win_min));
                    }
                    e.since += 1;
                    let end = |out: &mut Exact, e: &State, p: f64| {
                        out.days.add(day as f64, p);
                        *out.end_day.entry(day).or_insert(0.0) += p;
                        out.x_end.add(e.x as f64 / 100.0, p);
                        out.payouts.add(e.k as f64, p);
                        out.fair_game += p * (e.x + e.wd) as f64 / 100.0;
                        let total = if r.personal { e.x } else { e.wd };
                        *out.gross.entry(total).or_insert(0.0) += p;
                    };
                    if failed {
                        out.breach += p;
                        end(&mut out, &e, p);
                        continue;
                    }
                    if r.funded {
                        if let Some(amount) = self.payout_amount(&e).filter(|_| !r.personal) {
                            let refused = p * (1.0 - r.honor);
                            if refused > 0.0 {
                                out.denied += refused;
                                end(&mut out, &e, refused);
                            }
                            p *= r.honor;
                            if p == 0.0 {
                                continue;
                            }
                            let net = self.net_payout(&e, amount);
                            out.net += p * net;
                            out.net_sq += p * net * net;
                            out.net_max = out.net_max.max(net.abs());
                            e.x -= amount;
                            e.wd += amount;
                            e.wd_month += amount;
                            e.k += 1;
                            if e.k == 1 {
                                out.first_pay_day.add(day as f64, p);
                            }
                            if let Some(level) = r.floor_after {
                                e.f_min = e.f_min.max(level);
                            }
                            (e.best, e.p, e.n, e.w, e.since) = (0, 0, 0, 0, 0);
                            if r.max_count > 0 && e.k >= r.max_count {
                                out.graduated += p;
                                end(&mut out, &e, p);
                                continue;
                            }
                        }
                    } else {
                        let blocked = r.cons_fail
                            && r.cons
                                .is_some_and(|ratio| !Self::within(d, ratio, r.target));
                        if blocked {
                            out.blocked += p;
                            end(&mut out, &e, p);
                            continue;
                        }
                        if self.gate(e.x, e.best) && e.n >= r.min_days && e.w >= r.win_days {
                            out.passed += p;
                            out.days_to_pass.add(day as f64, p);
                            end(&mut out, &e, p);
                            continue;
                        }
                        if time_limit.is_some_and(|limit| day >= limit) {
                            out.timeout += p;
                            end(&mut out, &e, p);
                            continue;
                        }
                    }
                    if day == last_day {
                        out.horizon += p;
                        end(&mut out, &e, p);
                        continue;
                    }
                    *tomorrow.entry(self.canonical(e)).or_insert(0.0) += p;
                }
            }
            // Dropping states below this mass changes no result by more than 1e-12.
            tomorrow.retain(|_, p| *p > 1e-18);
            today = tomorrow;
            if today.is_empty() {
                break;
            }
        }
        out
    }
}
