//! The `.strategy` file: costs, price model and trader decisions in one [`StrategyConfig`].

use std::collections::HashSet;
use std::path::Path;

use propfirm_simulator_core::kv::{self, SetStatus};
use propfirm_simulator_core::{
    Account, CoreError, EntryDecision, ExecutionConfig, ParseError, PayoutQuote, Phase,
    ScalingOverride,
};
use serde::{Deserialize, Serialize};

use crate::model::BuiltinModel;
use crate::policy::PolicyRule;
use crate::traits::Strategy;

/// The content of a `.strategy` file. It can also be built in code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrategyConfig {
    /// Name for the results.
    pub name: String,
    /// Dollars per tick of one mini contract.
    pub tick_value: f64,
    /// Commission in dollars for one contract, entry and exit together.
    pub cost_rt: f64,
    /// Slippage in ticks per contract and side.
    pub slip_ticks: f64,
    /// Price model.
    pub mdl: BuiltinModel,
    /// Decisions of the trader.
    pub pol: PolicyRule,
    /// Contract limit of the traded product. Not a key of the file format.
    #[serde(default)]
    pub scaling_override: ScalingOverride,
    /// Free numbers for your own closures and models. Not used by the library.
    #[serde(default)]
    pub user: [f64; 16],
}

impl Default for StrategyConfig {
    fn default() -> Self {
        Self {
            name: "strategy".to_string(),
            tick_value: 5.0,
            cost_rt: 0.0,
            slip_ticks: 0.0,
            mdl: BuiltinModel::default(),
            pol: PolicyRule::default(),
            scaling_override: ScalingOverride::None,
            user: [0.0; 16],
        }
    }
}

/// Longest name, in bytes.
pub const MAX_NAME_LEN: usize = 64;

/// Strategy keys read here. The others are in `model` and `policy`.
pub const KEYS: &[&str] = &["name", "tick_value", "cost_rt", "slip_ticks"];

impl StrategyConfig {
    /// A strategy with the default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one key of a `.strategy` file.
    pub fn set(&mut self, key: &str, val: &str) -> SetStatus {
        match key {
            "name" => {
                let t = val.trim();
                if t.len() > MAX_NAME_LEN {
                    return SetStatus::Bad;
                }
                self.name = t.to_string();
                SetStatus::Ok
            }
            "tick_value" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v > 0.0 {
                    self.tick_value = v;
                    true
                } else {
                    false
                }
            })),
            "cost_rt" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.cost_rt = v;
                    true
                } else {
                    false
                }
            })),
            "slip_ticks" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
                if v >= 0.0 {
                    self.slip_ticks = v;
                    true
                } else {
                    false
                }
            })),
            _ => {
                let s = self.mdl.set(key, val);
                if s != SetStatus::Unknown {
                    return s;
                }
                self.pol.set(key, val)
            }
        }
    }

    /// Like [`Self::set`], with an error message.
    pub fn set_checked(&mut self, key: &str, val: &str) -> Result<(), String> {
        match self.set(key, val) {
            SetStatus::Ok => Ok(()),
            SetStatus::Unknown => Err(format!("unknown strategy key '{key}'")),
            SetStatus::Bad => Err(format!("invalid value '{val}' for strategy key '{key}'")),
        }
    }

    /// Checks the strategy and computes the derived values of its price model.
    ///
    /// [`crate::simulate`] and the other functions that take a `StrategyConfig` do this on their own
    /// copy. It is only needed before passing [`Self::mdl`] to [`crate::simulate_with`].
    pub fn finish(&mut self) -> Result<(), String> {
        self.mdl.prepare()?;
        self.validate_policy()
    }

    /// A copy after [`Self::finish`].
    pub fn prepared(&self) -> Result<Self, String> {
        let mut s = self.clone();
        s.finish()?;
        Ok(s)
    }

    /// Checks everything except the price model, which has no effect when the strategy runs with
    /// another [`crate::MarketModel`].
    pub fn validate_policy(&self) -> Result<(), String> {
        if self.name.len() > MAX_NAME_LEN {
            return Err(format!("name is longer than {MAX_NAME_LEN} bytes"));
        }
        if self.user.iter().any(|v| !v.is_finite()) {
            return Err("user parameters must be finite".to_string());
        }
        self.pol.validate()?;
        self.execution_config(1).validate()
    }

    /// Reads and checks the text of a `.strategy` file. `source` is its name in error messages.
    pub fn parse(text: &str, source: &str) -> Result<Self, ParseError> {
        let entries = kv::read_entries(text, source)?;
        let mut s = Self::default();
        let mut seen: HashSet<&str> = HashSet::new();
        for e in entries {
            if e.header {
                return Err(ParseError::new(
                    source,
                    e.line,
                    format!("unexpected section [{}] in a strategy file", e.key),
                ));
            }
            if !seen.insert(e.key) {
                return Err(ParseError::new(
                    source,
                    e.line,
                    format!("duplicate key '{}'", e.key),
                ));
            }
            match s.set(e.key, e.val) {
                SetStatus::Ok => {}
                SetStatus::Unknown => {
                    return Err(ParseError::new(
                        source,
                        e.line,
                        format!("unknown key '{}'", e.key),
                    ));
                }
                SetStatus::Bad => {
                    return Err(ParseError::new(
                        source,
                        e.line,
                        format!("invalid value '{}' for key '{}'", e.val, e.key),
                    ));
                }
            }
        }
        s.finish().map_err(|msg| ParseError::new(source, 0, msg))?;
        Ok(s)
    }

    /// Loads a `.strategy` file, or a `.json` file with an exported strategy.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| CoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let source_name = path.to_string_lossy();
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            let mut s: Self = serde_json::from_str(&text).map_err(|e| CoreError::Catalog {
                source_name: source_name.to_string(),
                message: e.to_string(),
            })?;
            s.finish()
                .map_err(|msg| ParseError::new(&*source_name, 0, msg))?;
            Ok(s)
        } else {
            Ok(Self::parse(&text, &source_name)?)
        }
    }

    /// The next trade with the strategy's own price model.
    #[inline]
    pub fn default_entry(&self, account: &Account, phase: &Phase) -> EntryDecision {
        let exhausted = self.mdl.exhausted(account.rt.day_idx);
        let max_entries = self.mdl.max_entries(self.pol.trades_per_day);
        self.entry_with(account, phase, max_entries, exhausted)
    }

    /// The next trade. The smaller one of `max_entries` and the limit of the strategy applies.
    #[inline]
    fn entry_with(
        &self,
        account: &Account,
        phase: &Phase,
        max_entries: i64,
        model_exhausted: bool,
    ) -> EntryDecision {
        if model_exhausted && account.entries == 0 {
            return EntryDecision::EndPath;
        }
        if !self
            .pol
            .may_enter(account, max_entries.min(self.pol.trades_per_day))
        {
            return EntryDecision::StopDay;
        }
        match self.pol.entry_size(account, phase) {
            Some(sz) => EntryDecision::Trade(sz),
            None => EntryDecision::StopDay,
        }
    }
}

impl Strategy for StrategyConfig {
    type State = ();

    fn name(&self) -> &str {
        &self.name
    }

    /// Does not check [`StrategyConfig::mdl`]. The runner checks the model that is really used.
    fn preflight(&self) -> Result<(), String> {
        self.validate_policy()
    }

    fn execution_config(&self, max_days: i64) -> ExecutionConfig {
        ExecutionConfig {
            tick_value: self.tick_value,
            cost_rt: self.cost_rt,
            slip_ticks: self.slip_ticks,
            eval_give_up_days: self.pol.eval_give_up_days,
            payout_keep: self.pol.keep(),
            max_days,
            scaling_override: self.scaling_override.clone(),
        }
    }

    #[inline]
    fn on_entry(
        &self,
        account: &Account,
        phase: &Phase,
        max_entries: i64,
        model_exhausted: bool,
        _state: &mut Self::State,
    ) -> EntryDecision {
        self.entry_with(account, phase, max_entries, model_exhausted)
    }

    #[inline]
    fn on_payout(&self, _account: &Account, quote: &PayoutQuote, _state: &mut Self::State) -> bool {
        self.pol.accepts_payout(quote)
    }
}
