//! A price model that replays recorded bars. One trade per day, from the first to the last bar.
//!
//! A bar does not say whether its high or its low came first, so [`IntrabarOrder`] has to assume it.
//! The default is the worst case for the trader under every rule.

use std::sync::Arc;

use propfirm_simulator_core::{TradeContext, kv, kv::TOL};
use serde::{Deserialize, Serialize};

use crate::rng::Rng;
use crate::traits::MarketModel;

/// One bar. The prices are ticks relative to the entry price of the day.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// Highest price.
    pub high_ticks: f64,
    /// Lowest price.
    pub low_ticks: f64,
    /// Last price.
    pub close_ticks: f64,
}

/// The bars of one day.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayBars {
    /// Date, only used in error messages.
    #[serde(default)]
    pub date: String,
    /// The bars in order. A day without bars has a trade without profit or loss.
    pub bars: Vec<Bar>,
}

/// Which day of the recording a path uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayMode {
    /// All days in order. The path ends after the last one.
    #[default]
    Sequential,
    /// Random blocks of consecutive days. After the last day of the recording a block continues
    /// with the first one.
    BlockBootstrap {
        /// Days per block.
        block_len: usize,
    },
}

/// Assumed order of the prices within a bar. "Worst" and "best" are from the view of the trader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntrabarOrder {
    /// Worst price, best price, worst price again, close.
    ///
    /// The first visit tests the stop and fixed limits before the target. The second one tests a
    /// floor that trails intraday after the best price has raised it. No other order is worse.
    #[default]
    Conservative,
    /// Worst price, best price, close. Optimistic for a floor that trails intraday, because the way
    /// back from the best to the worst price is not tested.
    AdverseFirst,
    /// Best price, worst price, close. Optimistic for the target: it always comes before the stop.
    FavorableFirst,
}

/// Parameters of [`BarReplayModel`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BarReplayConfig {
    /// `1.0` = long, `-1.0` = short, `0.0` = at random every day.
    pub direction: f64,
    /// Target in dollars above the balance at the start of the day (`0.0` = none).
    pub tp_dollars: f64,
    /// Stop in dollars below the balance at the start of the day (`0.0` = none). It fills at its
    /// level, or at the best price of the bar if the whole bar lies beyond it (a gap).
    pub sl_dollars: f64,
    /// `true`: the target fills at its level, also when the whole bar lies beyond it (a real order
    /// would often fill better). `false`: it fills at the best price of the bar, which is more than
    /// a real order can expect.
    pub clamp_tp: bool,
    /// Which day of the recording to use.
    pub mode: ReplayMode,
    /// Assumed order of the prices within a bar.
    #[serde(default)]
    pub intrabar: IntrabarOrder,
}

impl Default for BarReplayConfig {
    fn default() -> Self {
        Self {
            direction: 1.0,
            tp_dollars: 0.0,
            sl_dollars: 0.0,
            clamp_tp: true,
            mode: ReplayMode::Sequential,
            intrabar: IntrabarOrder::Conservative,
        }
    }
}

/// State of a [`BarReplayModel`] within a path.
#[derive(Debug, Default)]
pub struct BarReplayState {
    /// First day of the current block.
    pub block_start: usize,
    /// Days of the current block used so far.
    pub block_offset: usize,
}

/// The price model described in [`crate::bar_replay`].
#[derive(Debug, Clone)]
pub struct BarReplayModel {
    tape: Arc<[DayBars]>,
    cfg: BarReplayConfig,
}

impl BarReplayModel {
    /// Creates the model from a recording. Both arguments are checked when a simulation starts, see
    /// [`Self::validate`].
    pub fn new(tape: Vec<DayBars>, cfg: BarReplayConfig) -> Self {
        Self {
            tape: Arc::from(tape),
            cfg,
        }
    }

    /// Checks that there is at least one day, that `low <= close <= high` in every bar, and that
    /// every parameter is in its range.
    pub fn validate(&self) -> Result<(), String> {
        if self.tape.is_empty() {
            return Err("the bar tape has no sessions".to_string());
        }
        for (d, day) in self.tape.iter().enumerate() {
            for (b, bar) in day.bars.iter().enumerate() {
                let ok = bar.low_ticks.is_finite()
                    && bar.high_ticks.is_finite()
                    && bar.low_ticks <= bar.close_ticks
                    && bar.close_ticks <= bar.high_ticks;
                if !ok {
                    return Err(format!(
                        "session {} ('{}'), bar {}: need finite low <= close <= high, got low {}, close {}, high {}",
                        d + 1,
                        day.date,
                        b + 1,
                        bar.low_ticks,
                        bar.close_ticks,
                        bar.high_ticks
                    ));
                }
            }
        }
        if !self.cfg.direction.is_finite() {
            return Err(format!(
                "direction must be finite, got {}",
                self.cfg.direction
            ));
        }
        kv::check_non_negative("tp_dollars", self.cfg.tp_dollars)?;
        kv::check_non_negative("sl_dollars", self.cfg.sl_dollars)?;
        if self.cfg.mode == (ReplayMode::BlockBootstrap { block_len: 0 }) {
            return Err("block_len must be at least 1".to_string());
        }
        Ok(())
    }

    /// Number of recorded days.
    #[inline]
    pub fn len(&self) -> usize {
        self.tape.len()
    }

    /// Whether the recording has no days.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.tape.is_empty()
    }
}

impl MarketModel for BarReplayModel {
    type State = BarReplayState;

    fn preflight(&self) -> Result<(), String> {
        self.validate()
    }

    #[inline]
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        strategy_max.min(1)
    }

    #[inline]
    fn is_exhausted(&self, day_idx: usize, _state: &Self::State) -> bool {
        if self.tape.is_empty() {
            return true;
        }
        match self.cfg.mode {
            ReplayMode::Sequential => day_idx >= self.tape.len(),
            ReplayMode::BlockBootstrap { .. } => false,
        }
    }

    #[inline]
    fn is_deterministic(&self) -> bool {
        self.cfg.mode == ReplayMode::Sequential && self.cfg.direction != 0.0
    }

    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        _path_seed: u64,
        state: &mut Self::State,
    ) {
        let tape_len = self.tape.len();
        let day_bars = match self.cfg.mode {
            ReplayMode::Sequential => &self.tape[ctx.account.rt.day_idx],
            ReplayMode::BlockBootstrap { block_len } => {
                let blen = block_len.max(1);
                if state.block_offset == 0 || state.block_offset >= blen {
                    state.block_start = (rng.next_u64() as usize) % tape_len;
                    state.block_offset = 0;
                }
                let idx = (state.block_start + state.block_offset) % tape_len;
                state.block_offset += 1;
                &self.tape[idx]
            }
        };

        let dir = if self.cfg.direction == 0.0 {
            if (rng.next_u64() & 1) == 1 { 1.0 } else { -1.0 }
        } else {
            self.cfg.direction.signum()
        };

        if day_bars.bars.is_empty() {
            ctx.step(0.0, true);
            return;
        }

        let x0 = ctx.account.x;
        let x_day = ctx.account.x_day;
        let tp_lvl = if self.cfg.tp_dollars > 0.0 {
            x_day + self.cfg.tp_dollars
        } else {
            f64::INFINITY
        };
        let sl_lvl = if self.cfg.sl_dollars > 0.0 {
            x_day - self.cfg.sl_dollars
        } else {
            f64::NEG_INFINITY
        };

        let clamp_tp = self.cfg.clamp_tp;
        // Reports the best price of the bar. Returns `true` when the trade has ended.
        let visit_favorable = |ctx: &mut TradeContext<'_>, favorable: f64| {
            if favorable >= tp_lvl - TOL {
                ctx.step_equity(if clamp_tp { tp_lvl } else { favorable }, true)
            } else {
                ctx.step_equity(favorable, false)
            }
        };
        // Reports the worst price of the bar.
        let visit_adverse = |ctx: &mut TradeContext<'_>, adverse: f64, favorable: f64| {
            if adverse >= tp_lvl - TOL {
                // The whole bar lies beyond the target. The order filled before the account saw
                // these prices, so they must not raise a trailing floor.
                visit_favorable(ctx, favorable)
            } else if adverse <= sl_lvl + TOL {
                // If the whole bar lies beyond the stop, the best price is what one could get.
                ctx.step_equity(sl_lvl.min(favorable).max(adverse), true)
            } else {
                ctx.step_equity(adverse, false)
            }
        };

        let last_idx = day_bars.bars.len() - 1;
        for (idx, bar) in day_bars.bars.iter().enumerate() {
            let equity = |z: f64| x0 + ctx.scale * dir * z;
            let (adverse, favorable) = if dir >= 0.0 {
                (equity(bar.low_ticks), equity(bar.high_ticks))
            } else {
                (equity(bar.high_ticks), equity(bar.low_ticks))
            };
            let close = equity(bar.close_ticks);

            let ended = match self.cfg.intrabar {
                IntrabarOrder::Conservative => {
                    visit_adverse(ctx, adverse, favorable)
                        || visit_favorable(ctx, favorable)
                        || visit_adverse(ctx, adverse, favorable)
                }
                IntrabarOrder::AdverseFirst => {
                    visit_adverse(ctx, adverse, favorable) || visit_favorable(ctx, favorable)
                }
                IntrabarOrder::FavorableFirst => {
                    visit_favorable(ctx, favorable) || visit_adverse(ctx, adverse, favorable)
                }
            };
            if ended || ctx.step_equity(close, idx == last_idx) {
                return;
            }
        }
    }
}
