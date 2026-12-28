//! Price model `script`: a fixed result for each day. It is used to check the rules.

use propfirm_simulator_core::TradeContext;
use propfirm_simulator_core::kv::{self, SetStatus};
use serde::{Deserialize, Serialize};

use crate::rng::Rng;
use crate::traits::MarketModel;

/// Parameters of the model.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ScriptParams {
    /// Profit or loss of each day in dollars per contract. The path ends after the last one.
    pub values: Vec<f64>,
}

/// Most values in a `.strategy` file.
pub const MAX_SCRIPT_LEN: usize = 1024;

/// Strategy keys read here.
pub const KEYS: &[&str] = &["script"];

impl ScriptParams {
    /// Reads one key of a `.strategy` file.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        if key != "script" {
            return SetStatus::Unknown;
        }
        let mut values = Vec::new();
        for item in val.trim().split(',') {
            let Some(v) = kv::parse_num(item) else {
                return SetStatus::Bad;
            };
            if values.len() >= MAX_SCRIPT_LEN {
                return SetStatus::Bad;
            }
            values.push(v);
        }
        if values.is_empty() {
            return SetStatus::Bad;
        }
        self.values = values;
        SetStatus::Ok
    }

    /// Checks that there is at least one value and that all are finite.
    pub fn validate(&self) -> Result<(), String> {
        if self.values.is_empty() {
            return Err(
                "the script model needs at least one daily value (key `script`)".to_string(),
            );
        }
        match self.values.iter().position(|v| !v.is_finite()) {
            Some(i) => Err(format!("script value {} is not finite", i + 1)),
            None => Ok(()),
        }
    }

    /// Whether there is no value for the day `day_idx`.
    #[inline]
    pub fn exhausted(&self, day_idx: usize) -> bool {
        day_idx >= self.values.len()
    }

    /// Plays one trade, in a single step.
    #[inline]
    pub fn trade(&self, ctx: &mut TradeContext<'_>) {
        let day_idx = ctx.account.rt.day_idx;
        let z = self.values[day_idx] / ctx.tick_value;
        ctx.step(z, true);
    }
}

/// The model on its own, for use with any [`crate::Strategy`].
#[derive(Debug, Clone)]
pub struct ScriptModel {
    /// The daily results.
    pub params: ScriptParams,
}

impl ScriptModel {
    /// Creates the model from daily results in dollars per contract.
    pub fn new(values: Vec<f64>) -> Self {
        Self {
            params: ScriptParams { values },
        }
    }
}

impl MarketModel for ScriptModel {
    type State = ();

    fn preflight(&self) -> Result<(), String> {
        self.params.validate()
    }

    #[inline]
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        strategy_max.min(1)
    }

    #[inline]
    fn is_exhausted(&self, day_idx: usize, _state: &Self::State) -> bool {
        self.params.exhausted(day_idx)
    }

    #[inline]
    fn is_deterministic(&self) -> bool {
        true
    }

    #[inline]
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        _rng: &mut Rng,
        _path_seed: u64,
        _state: &mut Self::State,
    ) {
        self.params.trade(ctx);
    }
}
