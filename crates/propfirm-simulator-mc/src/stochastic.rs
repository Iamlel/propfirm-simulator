//! A price model with changing volatility, trends, mean reversion and jumps. One trade per day.
//!
//! ## Price
//! During the day the distance $y$ from the entry, in ticks, follows
//! $dy = (\mu_d - \kappa y)\,dt + \sigma_d\,dW + J\,dN$ in $n$ equal time steps:
//! - **Noise**: a move up or down with the right variance for the step.
//! - **Trend and mean reversion** ($\kappa$ = `mr_kappa`): the exact average change over the step.
//! - **Jumps**: random times with an average number per hour. Each jump is a price of its own.
//!
//! ## Volatility
//! The logarithm of the daily volatility is an AR(1) process, and there is an imprecise forecast of
//! it before each day. `vol_target` uses the forecast for the size of the position. It never changes
//! the market.
//!
//! ## Fills
//! - A stop or a limit of the account ends the trade at the simulated price, which can lie beyond
//!   the level.
//! - With `clamp_tp`, the target is a resting limit order that fills exactly at its level. Close to
//!   the level, the noise becomes normally distributed and the price can touch the level within a
//!   step. The average profit stays correct this way. Only a jump beyond the level is filled at a
//!   worse price than the simulated one, and that difference is recorded with
//!   [`TradeContext::step_fill_equity`].
//!
//! Formulas: Section 7 of `docs/rule_math.tex`.

use std::f64::consts::FRAC_PI_2;

use propfirm_simulator_core::{Account, BreachTiming, DdRef, TradeContext, kv, kv::TOL};
use serde::{Deserialize, Serialize};

use crate::fast::{fmax, fmin};
use crate::rng::{Rng, mix64};
use crate::traits::MarketModel;

/// Fewest time steps per day, so that the limits are also tested during quiet days.
pub const MIN_DAY_STEPS: i64 = 64;
/// Most time steps per day. A day that would need more has larger moves instead.
pub const MAX_DAY_STEPS: i64 = 50_000;
/// A resting limit counts as out of reach within a step if it is further away than the drift plus
/// this many standard deviations. The probability of touching it is then below 1e-4.
const LIMIT_REACH: f64 = 4.0;
/// Largest average number of jumps per day.
pub const MAX_JUMPS_PER_DAY: f64 = 10_000.0;

/// How the strength of the trend varies from day to day. The average factor is 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendDist {
    /// Always the same.
    #[default]
    Fixed,
    /// Exponentially distributed factor.
    Exponential,
    /// Factor $|Z|\sqrt{\pi/2}$ with a normal $Z$.
    HalfNormal,
}

/// How the volatility forecast changes the size of the position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolTargetMode {
    /// Not at all.
    #[default]
    Off,
    /// Smaller before a volatile day, larger before a quiet one.
    Symmetric,
    /// Only smaller before a volatile day.
    CrashCap,
}

/// The volatility of the current day and its forecast, for `vol_phi > 0`.
///
/// The forecast only uses the day before and its own random error. It does not know the volatility
/// of the day it is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolState {
    /// Day of the path, or -1 before the first one.
    pub day: i64,
    /// `g_curr` of the day before.
    pub g_prev: f64,
    /// Forecast of `g_curr`, scaled to a variance of 1.
    pub g_pred: f64,
    /// Forecast of the volatility, as a factor of the base volatility.
    pub v_hat: f64,
    /// State of the AR(1) process, with variance 1. The volatility is an exponential function of it.
    pub g_curr: f64,
}

impl Default for VolState {
    fn default() -> Self {
        Self {
            day: -1,
            g_prev: 0.0,
            g_pred: 0.0,
            v_hat: 1.0,
            g_curr: 0.0,
        }
    }
}

impl VolState {
    /// Moves on to `target_day`. Does nothing if it is already there.
    ///
    /// `eta` is [`StochasticVolConfig::vol_of_vol`] and `vkey` selects the random numbers. `vol_phi`
    /// is limited to 0.985, and `vol_r2` to the square of that value: a forecast from the day before
    /// cannot be better than the process allows.
    pub fn advance(&mut self, eta: f64, vol_phi: f64, vol_r2: f64, vkey: u64, target_day: i64) {
        if eta <= 0.0 || vol_phi <= 0.0 {
            return;
        }
        if self.day < 0 {
            let mut r0 = Rng::from_seed(mix64(vkey ^ 0x517C_C1B7_2722_0A95));
            self.g_curr = r0.next_gaussian();
        }
        let phi_eff = vol_phi.min(0.985);
        let s_innov = (1.0 - phi_eff * phi_eff).max(0.0).sqrt();
        let r2_eff = vol_r2.min(phi_eff * phi_eff);
        let sr = r2_eff.sqrt();
        let a = if phi_eff > 0.0 {
            (sr / phi_eff).min(1.0)
        } else {
            0.0
        };
        let s_obs = (1.0 - a * a).max(0.0).sqrt();

        while self.day < target_day {
            self.day += 1;
            self.g_prev = self.g_curr;
            let day_mix = (self.day as u64)
                .wrapping_mul(0xA076_1D64_78BD_642F)
                .wrapping_add(0xE703_7ED1_A0B4_28DB);
            let mut vr = Rng::from_seed(mix64(vkey ^ mix64(day_mix)));
            let z_obs = vr.next_gaussian();
            let z_inn = vr.next_gaussian();
            // The correlation of g_pred and g_curr is a * phi_eff = sqrt(r2_eff).
            self.g_pred = a * self.g_prev + s_obs * z_obs;
            self.v_hat = (eta * sr * self.g_pred - eta * eta * r2_eff).exp();
            // The variance stays 1, and the correlation with the day before is phi_eff.
            self.g_curr = phi_eff * self.g_prev + s_innov * z_inn;
        }
    }

    /// The forecast `(g_pred, v_hat)` when the days are independent (`vol_phi` is 0).
    pub fn iid_forecast(eta: f64, vol_r2: f64, vkey: u64, day: i64) -> (f64, f64) {
        let day_mix = (day as u64)
            .wrapping_mul(0xA076_1D64_78BD_642F)
            .wrapping_add(0xE703_7ED1_A0B4_28DB);
        let mut vr = Rng::from_seed(mix64(vkey ^ mix64(day_mix)));
        let g_pred = vr.next_gaussian();
        let sr = vol_r2.sqrt();
        let v_hat = (eta * sr * g_pred - eta * eta * vol_r2).exp();
        (g_pred, v_hat)
    }
}

/// Parameters of [`StochasticVolModel`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StochasticVolConfig {
    /// Standard deviation of the price change over one hour, in ticks.
    pub vol_ticks_per_sqrt_hour: f64,
    /// Length of the trading day in hours.
    pub hours: f64,
    /// Average strength of the trend in ticks per hour.
    pub trend_ticks_per_hour: f64,
    /// How the strength varies from day to day.
    pub trend_dist: TrendDist,
    /// Probability of a day without a trend.
    pub p_flat: f64,
    /// Probability that a trend goes up.
    pub p_up: f64,
    /// Probability that the trader picks the direction of the trend.
    pub p_correct: f64,
    /// Standard deviation of the logarithm of the daily volatility (`0.0` = constant volatility).
    pub vol_of_vol: f64,
    /// Quality of the forecast from 0 to 1: the share of the variance that it explains.
    pub vol_r2: f64,
    /// Correlation of the logarithm of the volatility with the day before, below 1 (`0.0` =
    /// independent days). Values above 0.985 count as 0.985.
    pub vol_phi: f64,
    /// How the forecast changes the size of the position.
    pub vol_target: VolTargetMode,
    /// Mean reversion: how fast the price returns to the entry, per hour.
    pub mr_kappa: f64,
    /// Average number of jumps per hour. Up and down are equally likely.
    pub jump_rate: f64,
    /// Size of a jump in ticks.
    pub jump_ticks: f64,
    /// Target in dollars above the balance at the start of the day (`0.0` = none).
    pub tp_dollars: f64,
    /// Stop in dollars below the balance at the start of the day (`0.0` = none).
    pub sl_dollars: f64,
    /// `true`: the target is a resting limit order that fills exactly at its level. `false`: it
    /// fills at the first simulated price at or beyond the level.
    pub clamp_tp: bool,
    /// Exit from a quiet day: the share of the day after which it is tested (`0.0` = off).
    pub flat_exit_frac: f64,
    /// Exit from a quiet day: the largest profit or loss in dollars that counts as quiet.
    pub flat_band: f64,
    /// Largest move of the noise per time step in ticks, if `step_dollars` is `0.0`. The number of
    /// time steps follows from it, between [`MIN_DAY_STEPS`] and [`MAX_DAY_STEPS`].
    pub step_ticks: f64,
    /// The same in dollars for the whole position (`0.0` = off).
    pub step_dollars: f64,
    /// `1.0`, or `-1.0` for a trader who always takes the opposite side.
    pub role: f64,
}

impl Default for StochasticVolConfig {
    fn default() -> Self {
        Self {
            vol_ticks_per_sqrt_hour: 392.0,
            hours: 2.0,
            trend_ticks_per_hour: 0.0,
            trend_dist: TrendDist::Fixed,
            p_flat: 0.0,
            p_up: 0.5,
            p_correct: 0.5,
            vol_of_vol: 0.0,
            vol_r2: 0.60,
            vol_phi: 0.0,
            vol_target: VolTargetMode::Off,
            mr_kappa: 0.0,
            jump_rate: 0.0,
            jump_ticks: 0.0,
            tp_dollars: 0.0,
            sl_dollars: 0.0,
            clamp_tp: false,
            flat_exit_frac: 0.0,
            flat_band: 0.0,
            step_ticks: 8.0,
            step_dollars: 0.0,
            role: 1.0,
        }
    }
}

/// State of a [`StochasticVolModel`] within a path.
#[derive(Debug, Default)]
pub struct StochasticVolState {
    /// Selects the random numbers of the days. Drawn at the first trade.
    pub path_key: Option<u64>,
    /// Volatility and forecast.
    pub vol_state: VolState,
    /// Average profit in dollars from trends and mean reversion in the funded account. Without it,
    /// the trades are a fair game, except for the recorded fill differences.
    pub drift_funded: f64,
    /// Time steps so far.
    pub steps: i64,
}

/// The price model described in [`crate::stochastic`].
#[derive(Debug, Clone, Copy)]
pub struct StochasticVolModel {
    /// The parameters.
    pub cfg: StochasticVolConfig,
}

impl StochasticVolConfig {
    /// Checks that every value is in its range.
    pub fn validate(&self) -> Result<(), String> {
        kv::check_positive("hours", self.hours)?;
        for (name, v) in [
            ("vol_ticks_per_sqrt_hour", self.vol_ticks_per_sqrt_hour),
            ("trend_ticks_per_hour", self.trend_ticks_per_hour),
            ("vol_of_vol", self.vol_of_vol),
            ("mr_kappa", self.mr_kappa),
            ("jump_rate", self.jump_rate),
            ("jump_ticks", self.jump_ticks),
            ("tp_dollars", self.tp_dollars),
            ("sl_dollars", self.sl_dollars),
            ("flat_band", self.flat_band),
            ("step_dollars", self.step_dollars),
        ] {
            kv::check_non_negative(name, v)?;
        }
        for (name, v) in [
            ("p_flat", self.p_flat),
            ("p_up", self.p_up),
            ("p_correct", self.p_correct),
            ("vol_r2", self.vol_r2),
            ("flat_exit_frac", self.flat_exit_frac),
        ] {
            kv::check_share(name, v)?;
        }
        if !(0.0..1.0).contains(&self.vol_phi) {
            return Err(format!(
                "vol_phi must be at least 0 and below 1, got {}",
                self.vol_phi
            ));
        }
        if self.step_dollars == 0.0 {
            kv::check_positive("step_ticks", self.step_ticks)?;
        }
        if self.jump_rate * self.hours > MAX_JUMPS_PER_DAY {
            return Err(format!(
                "jump_rate * hours must be at most {MAX_JUMPS_PER_DAY}, got {}",
                self.jump_rate * self.hours
            ));
        }
        if self.role != 1.0 && self.role != -1.0 {
            return Err(format!("role must be 1 or -1, got {}", self.role));
        }
        Ok(())
    }
}

/// One time step with the average `mean` and standard deviation `noise` that ends as soon as it has
/// gained `room`. Returns the gain, whether it ended early, and the drift up to then.
///
/// With a drift, the step is cut into two parts at a random time. The drift counts if the first part
/// does not end early. On average, that is the share of the step during which the drift worked.
fn limited_step(mean: f64, noise: f64, room: f64, rng: &mut Rng) -> (f64, bool, f64) {
    let cut = if mean == 0.0 { 0.0 } else { rng.next_f64() };
    let mut gain = 0.0;
    let mut drifted = 0.0;
    for share in [cut, 1.0 - cut] {
        if share > 0.0 {
            let var = noise * noise * share;
            let left = room - gain;
            let part = mean * share + var.sqrt() * rng.next_gaussian();
            // Between two prices below the limit, the path still touches it with the probability
            // exp(-gap). For a gap above 40 that is less than 1e-17.
            let gap = 2.0 * left * (left - part) / var;
            if part >= left || (gap < 40.0 && rng.next_f64() < (-gap).exp()) {
                return (room, true, drifted);
            }
            gain += part;
        }
        drifted = mean;
    }
    (gain, false, drifted)
}

/// Random bits that were drawn but not used yet.
#[derive(Default)]
struct CoinBuffer {
    bits: u64,
    left: u32,
}

impl CoinBuffer {
    /// The next `count` bits (1 to 64), in the low end of the result.
    #[inline(always)]
    fn take(&mut self, count: u32, rng: &mut Rng) -> u64 {
        if count == 64 {
            return rng.next_u64();
        }
        if self.left < count {
            self.bits = rng.next_u64();
            self.left = 64;
        }
        let out = self.bits & ((1u64 << count) - 1);
        self.bits >>= count;
        self.left -= count;
        out
    }
}

impl StochasticVolModel {
    /// Creates the model. The parameters are checked when a simulation starts, see
    /// [`StochasticVolConfig::validate`].
    pub fn new(cfg: StochasticVolConfig) -> Self {
        Self { cfg }
    }

    /// Forecast of the volatility of the day, as a factor of the base volatility.
    fn forecast(&self, path_seed: u64, day: i64, state: &mut StochasticVolState) -> f64 {
        let cfg = &self.cfg;
        if cfg.vol_of_vol <= 0.0 {
            return 1.0;
        }
        let vkey = mix64(path_seed);
        if cfg.vol_phi > 0.0 {
            state
                .vol_state
                .advance(cfg.vol_of_vol, cfg.vol_phi, cfg.vol_r2, vkey, day);
            state.vol_state.v_hat
        } else {
            VolState::iid_forecast(cfg.vol_of_vol, cfg.vol_r2, vkey, day).1
        }
    }

    /// Volatility of the day, as a factor of the base volatility. The average of its square is 1.
    /// `shock` is a normal random number of the day.
    fn realized(
        &self,
        path_seed: u64,
        day: i64,
        shock: f64,
        state: &mut StochasticVolState,
    ) -> f64 {
        let cfg = &self.cfg;
        if cfg.vol_of_vol <= 0.0 {
            return 1.0;
        }
        let vkey = mix64(path_seed);
        let g = if cfg.vol_phi > 0.0 {
            state
                .vol_state
                .advance(cfg.vol_of_vol, cfg.vol_phi, cfg.vol_r2, vkey, day);
            state.vol_state.g_curr
        } else {
            let (g_pred, _) = VolState::iid_forecast(cfg.vol_of_vol, cfg.vol_r2, vkey, day);
            cfg.vol_r2.sqrt() * g_pred + (1.0 - cfg.vol_r2).max(0.0).sqrt() * shock
        };
        (cfg.vol_of_vol * g - cfg.vol_of_vol * cfg.vol_of_vol).exp()
    }
}

impl MarketModel for StochasticVolModel {
    type State = StochasticVolState;

    fn preflight(&self) -> Result<(), String> {
        self.cfg.validate()
    }

    #[inline]
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        strategy_max.min(1)
    }

    fn scale_size(
        &self,
        want: f64,
        account: &Account,
        path_seed: u64,
        state: &mut Self::State,
    ) -> f64 {
        let day = account.rt.day_idx as i64;
        match self.cfg.vol_target {
            VolTargetMode::Off => want,
            VolTargetMode::Symmetric => want / self.forecast(path_seed, day, state),
            VolTargetMode::CrashCap => want / self.forecast(path_seed, day, state).max(1.0),
        }
    }

    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        path_seed: u64,
        state: &mut Self::State,
    ) {
        let cfg = &self.cfg;
        let path_key = *state.path_key.get_or_insert_with(|| rng.next_u64());

        // Every day has its own random numbers.
        let day_idx = ctx.account.rt.day_idx as i64;
        let day_mix = (day_idx as u64)
            .wrapping_mul(0xD6E8_FEB8_6659_FD93)
            .wrapping_add(0x2545_F491_4F6C_DD1D);
        let mut dr = Rng::from_seed(mix64(path_key ^ mix64(day_mix)));

        let u1 = dr.next_f64();
        let u2 = dr.next_f64();
        let u3 = dr.next_f64();
        let g1 = dr.next_gaussian();
        let g2 = dr.next_gaussian();
        let u4 = dr.next_f64();

        // Trend, volatility and direction of the day.
        let regime = if u1 < cfg.p_flat {
            0.0
        } else if u2 < cfg.p_up {
            1.0
        } else {
            -1.0
        };
        let v = self.realized(path_seed, day_idx, g1, state);
        let sigma = cfg.vol_ticks_per_sqrt_hour * v;
        let xi = match cfg.trend_dist {
            TrendDist::Fixed => 1.0,
            TrendDist::Exponential => -(1.0 - u4).ln(),
            TrendDist::HalfNormal => g2.abs() * FRAC_PI_2.sqrt(),
        };
        let drift_rate = regime * cfg.trend_ticks_per_hour * xi * v;
        let call = if regime != 0.0 {
            if u3 < cfg.p_correct { regime } else { -regime }
        } else if u3 < 0.5 {
            1.0
        } else {
            -1.0
        };
        let dir = call * cfg.role;

        // Number of time steps, and average and standard deviation of the change per step.
        let scale = ctx.scale;
        let max_move = if cfg.step_dollars > 0.0 {
            cfg.step_dollars / scale
        } else {
            cfg.step_ticks
        };
        let kappa = cfg.mr_kappa;
        let steps_for_move = cfg.hours * sigma * sigma / (max_move * max_move);
        let n_steps = (steps_for_move
            .max(64.0 * kappa * cfg.hours)
            .min(MAX_DAY_STEPS as f64)
            .ceil() as i64)
            .max(MIN_DAY_STEPS);
        let dt = cfg.hours / (n_steps as f64);
        let has_mr = kappa > 0.0;
        let pull = -(-kappa * dt).exp_m1();
        let noise = if has_mr {
            sigma * (-(-2.0 * kappa * dt).exp_m1() / (2.0 * kappa)).sqrt()
        } else {
            sigma * dt.sqrt()
        };
        let step_mean = |y: f64| -> f64 {
            if has_mr {
                (drift_rate / kappa - y) * pull
            } else {
                drift_rate * dt
            }
        };
        let fair = !has_mr && drift_rate == 0.0;

        // Target and stop as the equity of the account.
        let x0 = ctx.account.x;
        let x_day = ctx.account.x_day;
        let target = if cfg.tp_dollars > 0.0 {
            x_day + cfg.tp_dollars
        } else {
            f64::INFINITY
        };
        let stop = if cfg.sl_dollars > 0.0 {
            x_day - cfg.sl_dollars
        } else {
            f64::NEG_INFINITY
        };
        let clamp = cfg.clamp_tp && target.is_finite();
        let flat_step = if cfg.flat_exit_frac > 0.0 {
            ((cfg.flat_exit_frac * (n_steps as f64)).round() as i64).max(1)
        } else {
            i64::MAX
        };

        // Time of the next jump in hours.
        let has_jump = cfg.jump_rate > 0.0 && cfg.jump_ticks > 0.0;
        let next_wait = |dr: &mut Rng| -(1.0 - dr.next_f64()).ln() / cfg.jump_rate;
        let mut next_jump = if has_jump {
            next_wait(&mut dr)
        } else {
            f64::INFINITY
        };

        // Lower limits that do not move during the day.
        let intraday_breach = ctx.phase.floor.breach == BreachTiming::Intraday;
        let intraday_trail = ctx.phase.floor.ref_kind == DdRef::Intraday;
        let dll = ctx.phase.daily.dll;
        let dll_level = if dll > 0.0 {
            x_day - dll
        } else {
            f64::NEG_INFINITY
        };
        let lo_base = fmax(stop, dll_level) + TOL;
        let step_usd = scale * noise;
        // A price this close to the target has reached it.
        let hit_tol = TOL + 1.0e-7 * step_usd;

        let funded = ctx.phase.is_funded();
        let mut coins = CoinBuffer::default();
        let mut drift_usd = 0.0;
        let mut y = 0.0;
        let mut k: i64 = 0;

        'trade: loop {
            // The jumps before the end of the next step, one after the other.
            while next_jump <= dt * ((k + 1) as f64) {
                next_jump += next_wait(&mut dr);
                y += if dr.next_f64() < 0.5 {
                    cfg.jump_ticks
                } else {
                    -cfg.jump_ticks
                };
                let equity = x0 + scale * dir * y;
                let tp_hit = equity >= target - hit_tol;
                let ended = if tp_hit && clamp {
                    ctx.step_fill_equity(target, equity)
                } else {
                    ctx.step_equity(equity, tp_hit || equity <= stop + TOL)
                };
                if ended {
                    break 'trade;
                }
            }

            // Up to 64 moves at once, as long as nothing can happen in between: no limit, no new
            // trailing peak, no jump and no exit from a quiet day.
            if fair && step_usd > 0.0 {
                let until_jump = if next_jump.is_finite() {
                    (next_jump / dt).ceil() as i64 - 1 - k
                } else {
                    i64::MAX
                };
                let until_flat = if k < flat_step {
                    flat_step - 1 - k
                } else {
                    i64::MAX
                };
                let max_s = (n_steps - 1 - k).min(until_jump).min(until_flat).min(64);
                if max_s >= 2 {
                    let equity = x0 + scale * dir * y;
                    let mut lo = lo_base;
                    if intraday_breach {
                        lo = fmax(lo, ctx.floor_level() + TOL);
                    }
                    // With a resting limit, stop where it comes within reach of a single step.
                    // Without one, stop where the test below counts the target as reached.
                    let mut hi = if clamp {
                        target - LIMIT_REACH * step_usd
                    } else {
                        target - hit_tol
                    };
                    if intraday_trail {
                        let rule = &ctx.phase.floor;
                        let locked = rule.cap.is_some_and(|cap| ctx.account.m - rule.dd >= cap);
                        if !locked {
                            let offset = if rule.gross { ctx.account.wd } else { 0.0 };
                            hi = fmin(hi, ctx.account.m - offset);
                        }
                    }
                    let room = fmin(equity - lo, hi - equity) - 1.0e-9;
                    let s = max_s.min((room / step_usd) as i64);
                    if s >= 2 {
                        let ups = coins.take(s as u32, &mut dr).count_ones() as i64;
                        y += ((2 * ups - s) as f64) * noise;
                        k += s;
                        continue;
                    }
                }
            }

            let equity = x0 + scale * dir * y;
            let mean = dir * step_mean(y);
            let before = k;
            let room = (target - equity) / scale;
            if clamp && noise > 0.0 && room < fmax(mean, 0.0) + LIMIT_REACH * noise {
                // The step can touch the limit.
                let (gain, hit, drifted) = limited_step(mean, noise, room, &mut dr);
                drift_usd += scale * drifted;
                k += 1;
                if hit {
                    ctx.step_equity(target, true);
                    break 'trade;
                }
                y += dir * gain;
            } else if clamp && noise == 0.0 && scale * (mean - room) > hit_tol {
                // Without noise the price is certain to reach the limit in this step.
                drift_usd += scale * room;
                ctx.step_equity(target, true);
                k += 1;
                break 'trade;
            } else {
                drift_usd += scale * mean;
                y += dir * mean;
                if noise > 0.0 {
                    y += if coins.take(1, &mut dr) == 1 {
                        noise
                    } else {
                        -noise
                    };
                }
                k += 1;
            }

            let equity = x0 + scale * dir * y;
            let tp_hit = equity >= target - hit_tol;
            let flat_out = before < flat_step
                && k >= flat_step
                && (equity - x_day).abs() <= cfg.flat_band + TOL;
            let ended = if tp_hit && clamp {
                ctx.step_fill_equity(target, equity)
            } else {
                let done = tp_hit || equity <= stop + TOL || flat_out || k >= n_steps;
                ctx.step_equity(equity, done)
            };
            if ended {
                break 'trade;
            }
        }
        if funded {
            state.drift_funded += drift_usd;
        }
        state.steps += k;
    }
}
