//! The two traits for your own code: [`MarketModel`] moves the price, [`Strategy`] decides when and
//! how much to trade. The rules of the firm are applied outside of both.

use propfirm_simulator_core::{
    Account, EntryDecision, ExecutionConfig, PayoutQuote, Phase, TradeContext,
};

use crate::rng::Rng;

/// A price model.
///
/// [`Self::play_trade`] has to call `ctx.step(z_ticks, model_exit)` or
/// `ctx.step_equity(equity, model_exit)` for every price until it returns `true`. A model that
/// assumes a fill away from its simulated price, such as a stop at exactly its level, ends the
/// trade with `ctx.step_fill(fill, mark)`. That way the fair-game check can tell the fill
/// assumption from an error in the accounting.
pub trait MarketModel: Send + Sync {
    /// What the model remembers within a path, for example the current volatility.
    type State: Default + Send;

    /// Checks the parameters, once before the first path.
    fn preflight(&self) -> Result<(), String> {
        Ok(())
    }

    /// Trades per day that this model supports, at most `strategy_max`.
    ///
    /// The runner passes `i64::MAX`, because a [`Strategy`] applies its own daily limit in
    /// [`Strategy::on_entry`]. It allows no more trades than the returned number, whatever the
    /// strategy asks for.
    #[inline]
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        strategy_max
    }

    /// Adjusts the size a strategy asked for, using only what is known before the entry.
    ///
    /// For example, a high volatility forecast can shrink the position. The contract limits of the
    /// plan still apply to the result.
    #[inline]
    fn scale_size(
        &self,
        want: f64,
        _account: &Account,
        _path_seed: u64,
        _state: &mut Self::State,
    ) -> f64 {
        want
    }

    /// Whether the model has no data for the day `day_idx` of the path. The path then ends.
    #[inline]
    fn is_exhausted(&self, _day_idx: usize, _state: &Self::State) -> bool {
        false
    }

    /// Whether the prices are the same on every path. Then only one path is simulated, unless chance
    /// decides which payouts the firm honors (`payout.honor_prob`).
    #[inline]
    fn is_deterministic(&self) -> bool {
        false
    }

    /// Plays one trade. `rng` is the generator of the path. `path_seed` is the seed of the path, for
    /// a model that needs random numbers which do not depend on the course of the trades.
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        path_seed: u64,
        state: &mut Self::State,
    );
}

/// A trading strategy: when to trade, how much, and when to take a payout.
pub trait Strategy: Send + Sync {
    /// What the strategy remembers within a path.
    type State: Default + Send;

    /// Name for [`crate::stats::Results`] and the CSV file.
    fn name(&self) -> &str;

    /// Checks the parameters, once before the first path. The runner checks the
    /// [`ExecutionConfig`] itself.
    fn preflight(&self) -> Result<(), String> {
        Ok(())
    }

    /// Costs and limits of the strategy. `max_days` is the number of funded days to simulate.
    fn execution_config(&self, max_days: i64) -> ExecutionConfig;

    /// Decides about the next trade of the day, with the size in mini contracts.
    ///
    /// `max_entries` is the daily limit of the price model. The smaller one of it and the limit of
    /// the strategy applies.
    fn on_entry(
        &self,
        account: &Account,
        phase: &Phase,
        max_entries: i64,
        model_exhausted: bool,
        state: &mut Self::State,
    ) -> EntryDecision;

    /// Decides whether to take a payout that is possible today.
    fn on_payout(&self, account: &Account, quote: &PayoutQuote, state: &mut Self::State) -> bool;
}

/// Wraps a strategy for a firm that only pays on a day without trades.
///
/// When a payout becomes possible on a day with trades, the next day stays free of trades and the
/// payout is taken then. Only one day is kept free. If the payout is not possible on it after all,
/// trading goes on and the next chance starts over.
#[derive(Debug, Clone)]
pub struct TradeFreePayoutStrategy<S> {
    /// The wrapped strategy.
    pub inner: S,
    /// `false` passes everything on unchanged.
    pub enabled: bool,
}

/// State of a [`TradeFreePayoutStrategy`] within a path.
#[derive(Debug, Default)]
pub struct TradeFreeState<ST> {
    /// State of the wrapped strategy.
    pub inner: ST,
    /// The day of the path ([`propfirm_simulator_core::TradeRt::day_idx`]) that stays free of trades, or
    /// `None` when no payout is waiting.
    pub idle_day: Option<usize>,
}

impl<S: Strategy> Strategy for TradeFreePayoutStrategy<S> {
    type State = TradeFreeState<S::State>;

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn preflight(&self) -> Result<(), String> {
        self.inner.preflight()
    }

    fn execution_config(&self, max_days: i64) -> ExecutionConfig {
        self.inner.execution_config(max_days)
    }

    fn on_entry(
        &self,
        account: &Account,
        phase: &Phase,
        max_entries: i64,
        model_exhausted: bool,
        state: &mut Self::State,
    ) -> EntryDecision {
        if self.enabled && phase.is_funded() && state.idle_day == Some(account.rt.day_idx) {
            return EntryDecision::StopDay;
        }
        self.inner.on_entry(
            account,
            phase,
            max_entries,
            model_exhausted,
            &mut state.inner,
        )
    }

    fn on_payout(&self, account: &Account, quote: &PayoutQuote, state: &mut Self::State) -> bool {
        if !self.inner.on_payout(account, quote, &mut state.inner) {
            return false;
        }
        if self.enabled && account.entries > 0 {
            // `day_idx` already counts today, so it is the index of the next trading day.
            state.idle_day = Some(account.rt.day_idx);
            return false;
        }
        state.idle_day = None;
        true
    }
}
