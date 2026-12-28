//! Price model `session`: one trade per day with drift and normal steps.
//!
//! The trader picks the right direction with probability `p_correct`. The position is closed at the
//! end of the session or at the stop.
//!
//! A stop fills exactly at its level, also when a step jumped past it. That is optimistic: with a
//! stop, a session without drift has a positive average profit. The value of this assumption is
//! recorded, see [`propfirm_simulator_core::PathRecord::fill_adj_funded`].

use propfirm_simulator_core::TradeContext;
use propfirm_simulator_core::kv::{self, SetStatus};
use serde::{Deserialize, Serialize};

use crate::rng::Rng;
use crate::traits::MarketModel;

/// Parameters of the model.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SessionParams {
    /// Probability of trading in the direction of the drift.
    pub p_correct: f64,
    /// Drift of the price in ticks per hour.
    pub drift_ticks_per_hour: f64,
    /// Standard deviation of the price change over one hour, in ticks.
    pub vol_ticks_per_sqrt_hour: f64,
    /// Length of the session in hours.
    pub hours: f64,
    /// Number of price steps in the session.
    pub steps: i64,
    /// Derived by [`Self::prepare`]: length of a step in hours.
    #[serde(default)]
    pub dt: f64,
    /// Derived by [`Self::prepare`]: standard deviation of a step in ticks.
    #[serde(default)]
    pub vol_dt: f64,
}

impl Default for SessionParams {
    fn default() -> Self {
        Self {
            p_correct: 0.5,
            drift_ticks_per_hour: 0.0,
            vol_ticks_per_sqrt_hour: 20.0,
            hours: 2.0,
            steps: 48,
            dt: 2.0 / 48.0,
            vol_dt: 20.0 * (2.0_f64 / 48.0).sqrt(),
        }
    }
}

/// Most price steps in a session.
pub const MAX_SESSION_STEPS: i64 = 1_000_000;

/// Strategy keys read here.
pub const KEYS: &[&str] = &[
    "p_correct",
    "drift_ticks_per_hour",
    "vol_ticks_per_sqrt_hour",
    "hours",
    "steps",
];

impl SessionParams {
    /// Reads one key of a `.strategy` file.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "p_correct" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if (0.0..=1.0).contains(&v) {
                    self.p_correct = v;
                    true
                } else {
                    false
                }
            })),
            "drift_ticks_per_hour" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.drift_ticks_per_hour = v;
                    true
                } else {
                    false
                }
            })),
            "vol_ticks_per_sqrt_hour" => {
                SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                    if v >= 0.0 {
                        self.vol_ticks_per_sqrt_hour = v;
                        true
                    } else {
                        false
                    }
                }))
            }
            "hours" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v > 0.0 {
                    self.hours = v;
                    true
                } else {
                    false
                }
            })),
            "steps" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
                if v >= 1 {
                    self.steps = v;
                    true
                } else {
                    false
                }
            })),
            _ => SetStatus::Unknown,
        }
    }

    /// Checks the parameters and computes the derived values.
    pub fn prepare(&mut self) -> Result<(), String> {
        if !(0.0..=1.0).contains(&self.p_correct) {
            return Err(format!(
                "p_correct must be between 0 and 1, got {}",
                self.p_correct
            ));
        }
        kv::check_non_negative("drift_ticks_per_hour", self.drift_ticks_per_hour)?;
        kv::check_non_negative("vol_ticks_per_sqrt_hour", self.vol_ticks_per_sqrt_hour)?;
        if !(self.hours.is_finite() && self.hours > 0.0) {
            return Err(format!(
                "hours must be a finite number > 0, got {}",
                self.hours
            ));
        }
        if !(1..=MAX_SESSION_STEPS).contains(&self.steps) {
            return Err(format!(
                "steps must be between 1 and {MAX_SESSION_STEPS}, got {}",
                self.steps
            ));
        }
        self.dt = self.hours / (self.steps as f64);
        self.vol_dt = self.vol_ticks_per_sqrt_hour * self.dt.sqrt();
        Ok(())
    }

    /// Checks the parameters, and that the derived values belong to them.
    pub fn check_prepared(&self, stop_ticks: f64) -> Result<(), String> {
        kv::check_non_negative("stop_ticks", stop_ticks)?;
        let mut fresh = *self;
        fresh.prepare()?;
        if fresh != *self {
            return Err(
                "session parameters changed after they were prepared; call prepare() (or \
                 StrategyConfig::finish()) again"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Plays one trade. A `stop_ticks` of zero means no stop.
    #[inline]
    pub fn trade(&self, stop_ticks: f64, ctx: &mut TradeContext<'_>, rng: &mut Rng) {
        let sign = if rng.next_f64() < self.p_correct {
            1.0
        } else {
            -1.0
        };
        let drift_step = sign * self.drift_ticks_per_hour * self.dt;
        let mut z = 0.0;
        let mut k = 0i64;
        loop {
            z += drift_step + self.vol_dt * rng.next_gaussian();
            k += 1;
            if stop_ticks > 0.0 && z <= -stop_ticks {
                ctx.step_fill(-stop_ticks, z);
                return;
            }
            if ctx.step(z, k >= self.steps) {
                return;
            }
        }
    }
}

/// The model on its own, for use with any [`crate::Strategy`].
#[derive(Debug, Clone, Copy)]
pub struct SessionModel {
    /// The prepared parameters.
    pub params: SessionParams,
    /// Distance of the stop in ticks, or `0.0` for no stop.
    pub stop_ticks: f64,
}

impl SessionModel {
    /// Checks and prepares the parameters.
    pub fn new(mut params: SessionParams, stop_ticks: f64) -> Result<Self, String> {
        params.prepare()?;
        params.check_prepared(stop_ticks)?;
        Ok(Self { params, stop_ticks })
    }
}

impl MarketModel for SessionModel {
    type State = ();

    fn preflight(&self) -> Result<(), String> {
        self.params.check_prepared(self.stop_ticks)
    }

    #[inline]
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        strategy_max.min(1)
    }

    #[inline]
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        _path_seed: u64,
        _state: &mut Self::State,
    ) {
        self.params.trade(self.stop_ticks, ctx, rng);
    }
}
