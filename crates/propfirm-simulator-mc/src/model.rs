//! The price models that a `.strategy` file can choose: `bracket`, `session` and `script`.

use propfirm_simulator_core::TradeContext;
use propfirm_simulator_core::kv::{self, SetStatus};
use serde::{Deserialize, Serialize};

use crate::bracket::{self, BracketParams};
use crate::rng::Rng;
use crate::script::{self, ScriptParams};
use crate::session::{self, SessionParams};
use crate::traits::MarketModel;

/// Strategy key `model`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    /// Random walk between a stop and a target.
    #[default]
    Bracket,
    /// A day with drift and normal steps.
    Session,
    /// A fixed list of daily results.
    Script,
}

impl ModelKind {
    /// The text used in `.strategy` files.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bracket => "bracket",
            Self::Session => "session",
            Self::Script => "script",
        }
    }
}

/// The parameters of all three models and which one to use.
///
/// A `.strategy` file may set the keys of the models it does not use. They have no effect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuiltinModel {
    /// The model to use.
    pub kind: ModelKind,
    /// Distance of the stop in ticks, for `bracket` and `session`. `0.0` means no stop, which only
    /// `session` allows.
    pub stop_ticks: f64,
    /// Parameters of `bracket`.
    pub br: BracketParams,
    /// Parameters of `session`.
    pub se: SessionParams,
    /// Parameters of `script`.
    pub sc: ScriptParams,
}

impl Default for BuiltinModel {
    fn default() -> Self {
        Self {
            kind: ModelKind::Bracket,
            stop_ticks: 40.0,
            br: BracketParams::default(),
            se: SessionParams::default(),
            sc: ScriptParams::default(),
        }
    }
}

/// Strategy keys read here. Those of the three models are in their modules.
pub const KEYS: &[&str] = &["model", "stop_ticks"];

impl BuiltinModel {
    /// Reads one key of a `.strategy` file, also those of the three models.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "model" => match val.trim() {
                "bracket" => {
                    self.kind = ModelKind::Bracket;
                    SetStatus::Ok
                }
                "session" => {
                    self.kind = ModelKind::Session;
                    SetStatus::Ok
                }
                "script" => {
                    self.kind = ModelKind::Script;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            },
            "stop_ticks" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.stop_ticks = v;
                    true
                } else {
                    false
                }
            })),
            _ => {
                let s = self.br.set(key, val);
                if s != SetStatus::Unknown {
                    return s;
                }
                let s = self.se.set(key, val);
                if s != SetStatus::Unknown {
                    return s;
                }
                self.sc.set(key, val)
            }
        }
    }

    /// Checks the chosen model and computes its derived values.
    pub fn prepare(&mut self) -> Result<(), String> {
        match self.kind {
            ModelKind::Bracket => self.br.prepare(self.stop_ticks),
            ModelKind::Session => {
                kv::check_non_negative("stop_ticks", self.stop_ticks)?;
                self.se.prepare()
            }
            ModelKind::Script => self.sc.validate(),
        }
    }

    /// Checks the chosen model, and that its derived values are up to date.
    pub fn check_prepared(&self) -> Result<(), String> {
        match self.kind {
            ModelKind::Bracket => self.br.check_prepared(self.stop_ticks),
            ModelKind::Session => self.se.check_prepared(self.stop_ticks),
            ModelKind::Script => self.sc.validate(),
        }
    }

    /// Trades per day with the chosen model: one for `session` and `script`.
    #[inline]
    pub fn max_entries(&self, trades_per_day: i64) -> i64 {
        match self.kind {
            ModelKind::Bracket => trades_per_day,
            ModelKind::Session | ModelKind::Script => trades_per_day.min(1),
        }
    }

    /// Whether the chosen model is a script that ended before the day `day_idx`.
    #[inline]
    pub fn exhausted(&self, day_idx: usize) -> bool {
        self.kind == ModelKind::Script && self.sc.exhausted(day_idx)
    }

    /// Plays one trade with the chosen model.
    #[inline]
    pub fn trade(&self, ctx: &mut TradeContext<'_>, rng: &mut Rng) {
        match self.kind {
            ModelKind::Bracket => self.br.trade(ctx, rng),
            ModelKind::Session => self.se.trade(self.stop_ticks, ctx, rng),
            ModelKind::Script => self.sc.trade(ctx),
        }
    }
}

impl MarketModel for BuiltinModel {
    type State = ();

    fn preflight(&self) -> Result<(), String> {
        self.check_prepared()
    }

    #[inline]
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        self.max_entries(strategy_max)
    }

    #[inline]
    fn is_exhausted(&self, day_idx: usize, _state: &Self::State) -> bool {
        self.exhausted(day_idx)
    }

    #[inline]
    fn is_deterministic(&self) -> bool {
        self.kind == ModelKind::Script
    }

    #[inline]
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        _path_seed: u64,
        _state: &mut Self::State,
    ) {
        self.trade(ctx, rng);
    }
}

/// All keys that [`BuiltinModel::set`] knows. Gate K1 checks that it accepts them.
pub fn all_model_keys() -> impl Iterator<Item = &'static str> {
    KEYS.iter()
        .chain(bracket::KEYS.iter())
        .chain(session::KEYS.iter())
        .chain(script::KEYS.iter())
        .copied()
}
