# Architecture

[Documentation](README.md) › Architecture

> **In short:** three packages, one fixed order of checks, and two engines that simulate the same distribution.

**On this page:** [Packages](#packages) · [Order of the checks](#order-of-the-checks) · [Two engines](#two-engines) · [Why the fast engine is exact](#why-the-fast-engine-is-exact) · [From formula to code](#from-formula-to-code) · [Reproducible results](#reproducible-results) · [Tests](#tests)

## Packages

The project has three packages:

```mermaid
flowchart LR
    core["propfirm-simulator-core<br/>rules and file formats"]
    mc["propfirm-simulator-mc<br/>strategies, models, engines"]
    top["propfirm-simulator<br/>library and command line tool"]
    mc --> core
    top --> mc
    top --> core
```

| Package | Content |
|:---|:---|
| `propfirm-simulator-core` | The rules as a state machine, and the file formats. It draws no random numbers and knows no price model |
| `propfirm-simulator-mc` | Strategies, price models, the engines and the statistics |
| `propfirm-simulator` | The library that passes on both, and the command line tool |

## Order of the checks

`account.rs` applies the rules in a fixed order. A strategy or a price model cannot get around them. [The specification](rule_math.tex) defines each step as a formula.

### At the entry

The size is cut to the contract limit of the plan, and the costs are paid. With `breach = intraday`, the account is lost if the costs alone reach the floor.

### After every price

1. A new high raises an intraday trailing floor.
2. The drawdown floor is tested.
3. The daily loss limit is tested.
4. The price model may close the position.

### At the end of the day

1. The daily profit cap removes profit above it.
2. The closing balance is tested against the floor, before this day raises it.
3. A trailing floor rises.
4. The day is counted, for the evaluation or for the payout window.
5. In an evaluation: a day that is too large, then the target, then the time limit.
6. In a funded account: a payout, if one is possible, the strategy wants it and the firm honors it.

A personal account has no step 6. Its final balance goes to the trader when the path ends.

## Two engines

The rules for `bracket` and `session` exist twice. The generic engine is short and works with every strategy and price model. `simulate` and the `run` command use the fast engine for these two models. It simulates the same distribution with fewer random numbers, see [below](#why-the-fast-engine-is-exact).

> [!NOTE]
> The engines use the random numbers differently. Their averages agree within the sampling error, but single paths do not. `trace=1` shows a path of the generic engine, so for a random strategy it is not one of the paths behind the summary.

## Why the fast engine is exact

Exact means that a shortcut has the same probability distribution as the steps it replaces. Section 9 of [the specification](rule_math.tex) states and proves the three reductions used by the fast engine (Theorems 1--3) along with their exact applicability conditions; whenever a condition does not hold (such as an intraday-trailing floor), a slower method automatically takes over.

## From formula to code

| Topic | [Specification](rule_math.tex) | Code | Tests |
|:---|:---|:---|:---|
| Drawdown floor | Section 3 | [`ddfloor.rs`](../crates/propfirm-simulator-core/src/ddfloor.rs) | [`firm_rules.rs`](../tests/firm_rules.rs), [`exact_probabilities.rs`](../tests/exact_probabilities.rs) |
| Order of the checks | Section 4 | [`account.rs`](../crates/propfirm-simulator-core/src/account.rs) | [`account_rules.rs`](../tests/account_rules.rs) |
| Evaluation | Section 5 | [`evalgate.rs`](../crates/propfirm-simulator-core/src/evalgate.rs) | [`firm_rules.rs`](../tests/firm_rules.rs), [`exact_probabilities.rs`](../tests/exact_probabilities.rs) |
| Payouts | Section 6 | [`payout.rs`](../crates/propfirm-simulator-core/src/payout.rs) | [`account_rules.rs`](../tests/account_rules.rs), [`firm_rules.rs`](../tests/firm_rules.rs) |
| Changing volatility | Section 7 | [`stochastic.rs`](../crates/propfirm-simulator-mc/src/stochastic.rs) | [`market_models.rs`](../tests/market_models.rs) |
| A trade in one draw | Theorem 1 | [`exact_barrier.rs`](../crates/propfirm-simulator-mc/src/exact_barrier.rs), [`bracket_fast.rs`](../crates/propfirm-simulator-mc/src/fast/bracket_fast.rs) | [`exact_probabilities.rs`](../tests/exact_probabilities.rs), [`market_models.rs`](../tests/market_models.rs) |
| Many days in one draw | Theorem 2 | [`corridor.rs`](../crates/propfirm-simulator-mc/src/fast/corridor.rs), [`bracket_fast.rs`](../crates/propfirm-simulator-mc/src/fast/bracket_fast.rs) | [`exact_probabilities.rs`](../tests/exact_probabilities.rs), [`market_models.rs`](../tests/market_models.rs) |
| A session in one draw | Theorem 3 | [`session_fast.rs`](../crates/propfirm-simulator-mc/src/fast/session_fast.rs) | [`market_models.rs`](../tests/market_models.rs) |
| Denied payouts | Section 6.4 | [`payout.rs`](../crates/propfirm-simulator-core/src/payout.rs), [`rng.rs`](../crates/propfirm-simulator-mc/src/rng.rs) | [`firm_rules.rs`](../tests/firm_rules.rs), [`exact_probabilities.rs`](../tests/exact_probabilities.rs) |
| Fair-game check | Section 10.2 | [`stats.rs`](../crates/propfirm-simulator-mc/src/stats.rs) | [`market_models.rs`](../tests/market_models.rs), [`gates_and_invariants.rs`](../tests/gates_and_invariants.rs) |
| Personal account | Section 10.3 | [`plan.rs`](../crates/propfirm-simulator-core/src/plan.rs), [`account.rs`](../crates/propfirm-simulator-core/src/account.rs) | [`firm_rules.rs`](../tests/firm_rules.rs), [`exact_probabilities.rs`](../tests/exact_probabilities.rs) |

## Reproducible results

Path `i` gets its random numbers from the seed and `i` only. Whether the firm honors a payout comes from separate numbers, so a path has the same prices for every `honor_prob`. Paths run in blocks of 1,000, and the blocks are added up in order. The result is therefore the same with any number of threads, down to the last bit.

## Tests

```bash
cargo test --release
cargo run --release -- gates
```

| File | What it checks |
|:---|:---|
| `exact_probabilities.rs` | All engines against an independent exact calculation of evaluations, funded accounts, costs, locks, fees and consistency |
| `firm_rules.rs` | The wording of real firms, worked through by hand |
| `account_rules.rs` | Limits hold for uncooperative strategies. Payouts, splits, caps and fees on scripted days |
| `market_models.rs` | Price models and random numbers against closed forms or numerical integration |
| `bar_replay.rs` | Bar replay against hand-computed cases and a plain reference |
| `catalog_validation.rs`, `input_validation.rs` | Every rule arrives unchanged. Unknown, misspelled or impossible input is an error |
| `gates_and_invariants.rs` | The 35 checks of the `gates` command, and the fast engine against the generic one |
| `reporting.rs`, `cli.rs` | Tables, CSV, JSON, order of the paths, threads and exit codes |
| `docs.rs` | The documentation lists every key with its real default, its links work, and its Rust code compiles |

Environment variables for the tests:

| Variable | Effect |
|:---|:---|
| `PROPFIRM_TEST_PATHS=1000000` | More paths per test, for a deeper check |
| `PROPFIRM_TEST_SEED=12345` | Other random numbers |
| `PROPFIRM_FIRMS_DIR=<directory>` | Also checks your own firm files. Without it, those tests print `SKIPPED` |

`tests/difftest_rust.py` compares scripted runs with another implementation of the same rules.
