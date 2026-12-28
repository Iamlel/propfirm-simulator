//! Price model `bracket`: a random walk between a stop and a target.
//!
//! The price moves up or down by `step_ticks` and goes up with probability `u`. `u` follows from
//! `edge_ticks`, the average profit of a trade before costs.

use propfirm_simulator_core::TradeContext;
use propfirm_simulator_core::kv::{self, SetStatus};
use serde::{Deserialize, Serialize};

use crate::rng::Rng;
use crate::traits::MarketModel;

/// Parameters of the model.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BracketParams {
    /// Distance of the target in ticks.
    pub target_ticks: f64,
    /// Size of one step in ticks. The stop and the target have to be multiples of it.
    pub step_ticks: f64,
    /// Average profit of a trade in ticks, before costs. `0.0` is a fair game.
    pub edge_ticks: f64,
    /// Derived by [`Self::prepare`]: distance of the stop in steps.
    #[serde(default)]
    pub a: i64,
    /// Derived by [`Self::prepare`]: distance of the target in steps.
    #[serde(default)]
    pub c: i64,
    /// Derived by [`Self::prepare`]: probability of a step up.
    #[serde(default = "default_u")]
    pub u: f64,
    /// Derived by [`Self::prepare`]: probability of reaching the target before the stop.
    #[serde(default = "default_u")]
    pub p_win_nominal: f64,
}

fn default_u() -> f64 {
    0.5
}

/// Most steps between the stop and the target.
pub const MAX_GRID_STEPS: i64 = 1_000_000;

impl Default for BracketParams {
    /// A fair game with a target of 40 ticks, prepared for the default stop of 40 ticks.
    fn default() -> Self {
        Self {
            target_ticks: 40.0,
            step_ticks: 4.0,
            edge_ticks: 0.0,
            a: 10,
            c: 10,
            u: 0.5,
            p_win_nominal: 0.5,
        }
    }
}

/// Strategy keys read here.
pub const KEYS: &[&str] = &["target_ticks", "step_ticks", "edge_ticks"];

/// Probability that the walk reaches `+c` steps before `-a` steps.
///
/// With $L = \ln((1-u)/u)$ it is $(e^{aL} - 1) / (e^{(a+c)L} - 1)$. `exp_m1` keeps this precise when
/// `u` is close to one half, where both powers are close to 1 and a plain subtraction would leave
/// mostly rounding errors. Needs `0 < u < 1`, `a >= 0` and `c >= 0`.
pub fn win_probability(u: f64, a: i64, c: i64) -> f64 {
    if a <= 0 {
        return 0.0;
    }
    if c <= 0 {
        return 1.0;
    }
    let (af, nf) = (a as f64, (a + c) as f64);
    let l = ((1.0 - 2.0 * u) / u).ln_1p();
    if l == 0.0 {
        return af / nf;
    }
    if l > 0.0 {
        // Divide both parts by e^{(a+c)L}, which could overflow.
        (-(c as f64) * l).exp() * (-af * l).exp_m1() / (-nf * l).exp_m1()
    } else {
        (af * l).exp_m1() / (nf * l).exp_m1()
    }
}

/// Average profit of a trade in ticks when a step goes up with probability `u`.
pub fn expected_ticks(u: f64, a: i64, c: i64, stop_ticks: f64, target_ticks: f64) -> f64 {
    let pw = win_probability(u, a, c);
    pw * target_ticks - (1.0 - pw) * stop_ticks
}

/// The `u` between 0.01 and 0.99 that gives the average profit `edge`, by bisection.
/// Exactly 0.5 for an edge of zero.
pub fn solve_u(edge: f64, a: i64, c: i64, stop_ticks: f64, target_ticks: f64) -> f64 {
    if edge == 0.0 {
        return 0.5;
    }
    let mut lo = 0.01;
    let mut hi = 0.99;
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if expected_ticks(mid, a, c, stop_ticks, target_ticks) < edge {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

impl BracketParams {
    /// Reads one key of a `.strategy` file.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "target_ticks" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v > 0.0 {
                    self.target_ticks = v;
                    true
                } else {
                    false
                }
            })),
            "step_ticks" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v > 0.0 {
                    self.step_ticks = v;
                    true
                } else {
                    false
                }
            })),
            "edge_ticks" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                self.edge_ticks = v;
                true
            })),
            _ => SetStatus::Unknown,
        }
    }

    /// Checks the parameters and computes the derived values.
    ///
    /// Has to be repeated after a change of any parameter. [`crate::simulate`] does it on its own
    /// copy, and [`crate::simulate_with`] rejects a model with outdated values.
    pub fn prepare(&mut self, stop_ticks: f64) -> Result<(), String> {
        for (name, v) in [
            ("stop_ticks", stop_ticks),
            ("target_ticks", self.target_ticks),
            ("step_ticks", self.step_ticks),
        ] {
            if !(v.is_finite() && v > 0.0) {
                return Err(format!("bracket needs a finite {name} > 0, got {v}"));
            }
        }
        if !self.edge_ticks.is_finite() {
            return Err(format!(
                "edge_ticks must be finite, got {}",
                self.edge_ticks
            ));
        }
        let a = stop_ticks / self.step_ticks;
        let c = self.target_ticks / self.step_ticks;
        if a + c > MAX_GRID_STEPS as f64 {
            return Err(format!(
                "the bracket spans {} grid steps, the limit is {MAX_GRID_STEPS} (use a larger step_ticks)",
                a + c
            ));
        }
        if (a - a.round()).abs() > kv::TOL || (c - c.round()).abs() > kv::TOL {
            return Err("stop_ticks and target_ticks must be multiples of step_ticks".to_string());
        }
        self.a = a.round() as i64;
        self.c = c.round() as i64;
        if self.a < 1 || self.c < 1 {
            return Err("stop_ticks and target_ticks must be at least one step".to_string());
        }
        let lo = expected_ticks(0.01, self.a, self.c, stop_ticks, self.target_ticks);
        let hi = expected_ticks(0.99, self.a, self.c, stop_ticks, self.target_ticks);
        if self.edge_ticks < lo || self.edge_ticks > hi {
            return Err(format!(
                "edge_ticks {} is outside the reachable range [{lo}, {hi}]",
                self.edge_ticks
            ));
        }
        self.u = solve_u(
            self.edge_ticks,
            self.a,
            self.c,
            stop_ticks,
            self.target_ticks,
        );
        self.p_win_nominal = win_probability(self.u, self.a, self.c);
        Ok(())
    }

    /// Checks the parameters, and that the derived values belong to them.
    pub fn check_prepared(&self, stop_ticks: f64) -> Result<(), String> {
        let mut fresh = *self;
        fresh.prepare(stop_ticks)?;
        if fresh != *self {
            return Err(
                "bracket parameters changed after they were prepared; call prepare() (or \
                 StrategyConfig::finish()) again"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Plays one trade by drawing its end directly, see [`crate::exact_barrier`].
    #[inline]
    pub fn trade(&self, ctx: &mut TradeContext<'_>, rng: &mut Rng) {
        crate::exact_barrier::trade_exact(self, ctx, rng);
    }

    /// Plays one trade step by step. This is the definition of the model. The faster engines are
    /// tested against it, and use it where their formulas do not apply.
    #[inline]
    pub fn trade_stepwise(&self, ctx: &mut TradeContext<'_>, rng: &mut Rng) {
        let mut zi: i64 = 0;
        loop {
            let up = if self.u == 0.5 {
                ctx.next_coin(|| rng.next_u64())
            } else {
                rng.next_f64() < self.u
            };
            zi += if up { 1 } else { -1 };
            if ctx.step((zi as f64) * self.step_ticks, zi >= self.c || zi <= -self.a) {
                return;
            }
        }
    }
}

/// The model on its own, for use with any [`crate::Strategy`].
#[derive(Debug, Clone, Copy)]
pub struct BracketModel {
    /// The prepared parameters.
    pub params: BracketParams,
    /// Distance of the stop in ticks.
    pub stop_ticks: f64,
}

impl BracketModel {
    /// Creates the model, with all distances in ticks.
    pub fn new(
        stop_ticks: f64,
        target_ticks: f64,
        step_ticks: f64,
        edge_ticks: f64,
    ) -> Result<Self, String> {
        let mut params = BracketParams {
            target_ticks,
            step_ticks,
            edge_ticks,
            ..Default::default()
        };
        params.prepare(stop_ticks)?;
        Ok(Self { params, stop_ticks })
    }
}

impl MarketModel for BracketModel {
    type State = ();

    fn preflight(&self) -> Result<(), String> {
        self.params.check_prepared(self.stop_ticks)
    }

    #[inline]
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        _path_seed: u64,
        _state: &mut Self::State,
    ) {
        self.params.trade(ctx, rng);
    }
}
