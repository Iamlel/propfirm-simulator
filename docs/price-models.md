# Price models

[Documentation](README.md) › Price models

A price model moves the price during a trade. The rules of the firm are applied outside of it, after every price.

**On this page:** [The models](#the-models) · [How orders fill](#how-orders-fill) · [The fair-game check](#the-fair-game-check) · [Write your own](#write-your-own)

## The models

| Model | What it does | Where it is available |
|:---|:---|:---|
| [`bracket`](#bracket) | Random walk between a stop and a target | Strategy file and Rust |
| [`session`](#session) | One trade per day with drift and normally distributed steps | Strategy file and Rust |
| [`script`](#script) | A fixed result for each day | Strategy file and Rust |
| [`StochasticVolModel`](#stochasticvolmodel) | Volatility that changes from day to day, with trends, mean reversion and jumps | Rust |
| [`BarReplayModel`](#barreplaymodel) | Recorded price bars | Rust |

[File formats](file-formats.md#price-model) lists the keys and defaults of the first three.

### `bracket`

The price moves up or down in equal steps until it reaches the stop or the target. `edge_ticks` is the average profit of a trade before costs, and `0` is a fair game. This is the fastest model and a good start.

### `session`

The trader picks a direction once per day and is right with probability `p_correct`. The position is closed at the end of the session, or at the stop if there is one.

### `script`

Plays a list of daily results. There is no randomness, so there is only one path. The exception is a plan with an `honor_prob` between 0 and 1, where chance decides which payouts the firm pays. Use it with `trace=1` to see day by day what a rule does.

### `StochasticVolModel`

One trade per day. The volatility changes from day to day, and an imprecise forecast of it is known before each day. `vol_target` uses the forecast for the size of the order. It never changes the market, and the contract limits of the plan still apply.

### `BarReplayModel`

One trade per day. Replays recorded bars in order, or resamples them in blocks of days. A bar does not say whether its high or its low came first, so `IntrabarOrder` has to assume it:

| `IntrabarOrder` | Order of the prices |
|:---|:---|
| `Conservative` (default) | Worst, best, worst again, close. No other order is worse for the trader |
| `AdverseFirst` | Worst, best, close |
| `FavorableFirst` | Best, worst, close |

## How orders fill

| Model | Stop | Target |
|:---|:---|:---|
| `bracket` | At the simulated price | At the simulated price |
| `session` | Exactly at its level, also when the price jumps past it | None |
| `StochasticVolModel` | At the simulated price | With `clamp_tp`, exactly at its level |
| `BarReplayModel` | At its level. If the whole bar lies beyond it, at the best price of that bar | With `clamp_tp`, exactly at its level |

> [!NOTE]
> A stop that always fills at its level is kind to the trader. If it lies above the drawdown floor, it always saves the account, even when the price jumps past both. A real stop order can fill worse.

## The fair-game check

Without drift, no strategy can win or lose on average before costs and fees. Two figures check this for the funded account:

- `fair_game_adj` has to be zero within about three times `fair_game_adj_se`, for every model that simulates prices without drift.
- `fair_game_check` includes the value of assumed fills, such as a stop that fills at its level although the price was already beyond it.

They say nothing about `BarReplayModel`, where the recorded prices decide.

## Write your own

Implement `MarketModel` and pass it to `try_simulate_with`. The model calls `ctx.step(ticks, model_exit)` for every price until it returns `true`:

```rust
use propfirm_simulator::{MarketModel, Rng, TradeContext};

/// Wins or loses 100 ticks with the same probability.
struct CoinFlip;

impl MarketModel for CoinFlip {
    type State = ();

    fn play_trade(&self, ctx: &mut TradeContext<'_>, rng: &mut Rng, _path_seed: u64, _state: &mut ()) {
        let ticks = if rng.next_f64() < 0.5 { 100.0 } else { -100.0 };
        ctx.step(ticks, true);
    }
}
```

- `try_simulate_model` takes a closure instead of a type. [`custom_breakeven_model.rs`](../examples/custom_breakeven_model.rs) shows both.
- Your own `Strategy` decides when to trade, how much, and when to take a payout. [`custom_strategy_and_models.rs`](../examples/custom_strategy_and_models.rs) has one that sizes its trades by the distance to the floor.
- A model that assumes a fill away from its simulated price ends the trade with `ctx.step_fill(fill, mark)`. The fair-game check then stays correct.
