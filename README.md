<div align="center">

# propfirm-simulator

Find out what a prop-firm account is really worth before you buy it.

[![CI](https://github.com/Iamlel/propfirm-simulator/actions/workflows/ci.yml/badge.svg)](https://github.com/Iamlel/propfirm-simulator/actions/workflows/ci.yml)
[![Rust 1.88+](https://img.shields.io/badge/Rust-1.88+-B7410E?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Unsafe code: forbidden](https://img.shields.io/badge/unsafe_code-forbidden-2E7D32)](Cargo.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[Getting started](#getting-started) · [Usage](#usage) · [How it works](#how-it-works) · [Documentation](docs/README.md) · [Guide for AI agents](AGENTS.md)

</div>

<details>
<summary>Contents</summary>

- [What it is](#what-it-is)
- [Features](#features)
- [Getting started](#getting-started)
- [Usage](#usage)
- [Firm rules](#firm-rules)
- [How it works](#how-it-works)
- [Speed](#speed)
- [Project structure](#project-structure)
- [Documentation](#documentation)
- [FAQ](#faq)
- [Contributing](#contributing)
- [License](#license)

</details>

## What it is

A prop firm sells trading accounts with rules. Reach the profit target without
touching the drawdown floor, and you get a funded account that can pay out.
Whether that is a good deal depends on the fees, the drawdown, the payout terms
and how you trade.

propfirm-simulator buys such an account many thousands of times and trades it by
the rules of the firm. It then tells you how often the account passes, what it
pays out, and what one purchase is worth after all fees. It is a command line
tool and a Rust library.

> [!NOTE]
> This is a research tool, not financial advice. Real markets differ from every
> model, and firms change their rules and prices often. The project is not
> connected to any prop firm.

## Features

- The rules of a firm are data. One simulator runs every contract, from static to intraday trailing drawdown, with daily limits, consistency rules, payout caps and profit splits.
- Coupons are part of the price, for every bill or for the first month only.
- Values that a firm doesn't publish are marked as assumed, so you can see what a result rests on.
- A firm that doesn't always pay can be simulated too, with a probability that it honors a payout.
- The same strategy can trade a personal brokerage account without any rules, as a baseline for the firms.
- Any rule can be replaced for one run, to compare two readings of a contract.
- Five price models are included: brackets, sessions, fixed scripts, changing volatility and recorded bars. You can add your own models and strategies in Rust.
- The same seed gives the same result, with any number of threads.
- Results are tested against a separate exact calculation, and 35 built-in checks run with one command.

## Getting started

You need [Rust](https://www.rust-lang.org/tools/install) 1.88 or newer.

1. Clone the repo and install the command.

   ```bash
   git clone https://github.com/Iamlel/propfirm-simulator.git
   cd propfirm-simulator
   cargo install --path . --locked
   ```

2. See which plans the example firm sells.

   ```bash
   propfirm-simulator list-plans examples/data
   ```

3. Simulate 200,000 purchases of one of them, trading a coin flip.

   ```bash
   propfirm-simulator run \
       examples/data/example_firm.json:example.combine.50k \
       examples/data/coinflip_nq160.strategy \
       paths=200000
   ```

The output is a table. These are the lines to look at first:

| Line | Value | Meaning |
|---|--:|---|
| `pass_rate` | 0.2637 | 26% of the purchases reach the funded account |
| `p_paid` | 0.0633 | 6% ever get a payout |
| `fees_per_purchase` | 88.29 | average fees, in dollars |
| `ev` | 87.77 | average profit per purchase, payouts minus fees |
| `ev_se` | 2.15 | standard error of `ev` |
| `net_p50` | -49.00 | the median purchase loses its first bill |

Here the average is positive only because a few purchases pay out a lot. The
firm in `examples/data` is made up. The rules of real firms are not part of this
repository. [Firm files](docs/file-formats.md#firm-files) shows how to write them down.

## Usage

### On the command line

| Command | What it does |
|---|---|
| `run <plan> <strategy>` | Simulates many purchases of one plan and prints the figures |
| `sweep-honor <plan> <strategy>` | Runs one plan with several probabilities that the firm really pays |
| `list-plans <file or directory>` | Prints the plans of firm files, one per line, in the form that `run` accepts |
| `inspect-rules <plan>` | Prints every rule of one plan |
| `validate-plan <file or directory>` | Checks firm files and plan files |
| `gates` | Runs the 35 checks of the simulator itself |
| `run-benchmark` | Measures the speed |

A plan is written as `<firm.json>:<plan id>`, or is a `.plan` file. Put rules
behind it to change them for one run:

```bash
propfirm-simulator run firm.json:some.plan.50k my.strategy coupon=75%
propfirm-simulator run firm.json:some.plan.50k my.strategy coupon=none
propfirm-simulator run firm.json:some.plan.50k my.strategy phase2.floor_cap=none
```

Write `personal` instead of a plan to trade your own account at a broker, with the
same strategy but without the rules and fees of a firm. Compare `ev_per_day`,
because the accounts last differently long:

```bash
propfirm-simulator run personal my.strategy paths=200000
```

`propfirm-simulator --help` lists all options.

<details>
<summary>In scripts and with AI agents</summary>

- `run`, `sweep-honor`, `list-plans` and `inspect-rules` accept `--json`. Stdout then has nothing but JSON. Warnings and errors go to stderr.
- `csv=<file>` appends the figures of a run to a CSV file. Give each run its own `id=...`, so that you can tell the rows apart.
- The exit code is `0` for success, `1` when `validate-plan` or `gates` found a problem, and `2` for wrong usage or invalid input.
- [AGENTS.md](AGENTS.md) tells an agent how to use the tool and how to change the code.

</details>

### As a library

```toml
[dependencies]
propfirm-simulator = { git = "https://github.com/Iamlel/propfirm-simulator" }
```

```rust
use propfirm_simulator::{SimOptions, StrategyConfig, load_firm_json, try_simulate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let firm = load_firm_json("examples/data/example_firm.json")?;
    let strategy = StrategyConfig::load("examples/data/coinflip_nq160.strategy")?;
    let out = try_simulate(&firm.plans[0], &strategy, SimOptions::default())?;
    println!("pass rate {:.3}, value ${:.2}", out.results.pass_rate, out.results.ev);
    Ok(())
}
```

Every function that starts a simulation comes in two versions. `try_simulate`
returns an error for invalid input, and `simulate` panics with the same message.

| Example | What it shows |
|---|---|
| [`minimal.rs`](examples/minimal.rs) | Loads a plan and a strategy and prints the figures |
| [`custom_strategy_and_models.rs`](examples/custom_strategy_and_models.rs) | Your own strategy, with changing volatility and with recorded bars |
| [`custom_breakeven_model.rs`](examples/custom_breakeven_model.rs) | Your own price model, with a stop that moves to breakeven |

Run one with `cargo run --release --example minimal`. `cargo doc --open` shows
the documentation of every type and function.

## Firm rules

No reading of a rule is built in, because firms differ. Each phase of a plan has
its own settings, so the funded account can work differently from the evaluation:

| How firms word it | Setting |
|---|---|
| Drawdown is fixed, trails the close, or trails open profit | `dd_ref = static`, `eod`, `intraday` |
| The floor stops at the start, at start + $100, or never | `floor_cap = 0`, `100`, `none` |
| Drawdown counts in real time, or only at the close | `breach = intraday`, `eod` |
| The daily loss limit pauses the day, or ends the account | `dll_action = soft`, `hard` |
| Too large a day raises the target, or ends the evaluation | `cons_action = extend`, `fail` |
| A payout moves the floor, or leaves it | `payout.floor_after = 100`, `none` |
| A coupon for every bill, or for the first one only | `fee.coupon = 90%`, `90%,0%` |
| After a denied payout the trader can buy a new account, or is banned from the firm | `payout.denial_bans = 0`, `1`, with `payout.honor_prob = 0.9` |

[Firm rules](docs/firm-rules.md) has the rest: prices and coupons, what happens
with values that a firm doesn't state, and how to compare two readings.

## How it works

```mermaid
flowchart LR
    firm["Firm file<br/>rules and prices"] --> plan["Plan<br/>one size, one option"]
    change["Changed rules<br/>phase2.floor_cap=none"] -.-> plan
    plan --> engine
    strategy["Strategy<br/>when, how much, payouts"] --> engine
    model["Price model<br/>random or recorded"] --> engine
    subgraph engine["Simulation, on all cores"]
        rules["Rules of the account<br/>applied to every trade and day"]
    end
    engine --> results["Pass rate, payouts,<br/>fees and value"]
    results --> output["Table, JSON or CSV"]
```

Each simulated purchase goes through the same life as a real account:

```mermaid
stateDiagram-v2
    direction LR
    [*] --> Evaluation: purchase and first bill
    Evaluation --> Funded: target, days and consistency met
    Funded --> Funded: payout
    Evaluation --> Lost: drawdown floor or hard daily limit
    Funded --> Lost: drawdown floor or hard daily limit
    Evaluation --> Ended: out of time, or a day too large
    Funded --> Ended: last payout, a denied one, or end of the simulated days
```

The rules are applied outside of the strategy and the price model, so neither of
them can get around a limit. [Architecture](docs/architecture.md) describes the
order of the checks and the two engines.

### The mathematics

[The specification](docs/rule_math.tex) defines every rule as a formula. The fast
engine draws a whole trade, session or series of days at once, and the
specification proves that this gives the same distribution as walking through
every step. [A table from formula to code and tests](docs/architecture.md#from-formula-to-code)
is on the architecture page.

## Speed

`propfirm-simulator run-benchmark` simulates the example plan with the bracket
strategy. Example with one thread:

| Price model | Purchases per second |
|---|--:|
| `bracket` | 7 million |
| `session` | 2.9 million |
| `session` with a stop | 780,000 |
| `StochasticVolModel` with a target | 150,000 |
| `BarReplayModel` with resampled days of two bars | 87,000 |

The plan and the parameters change these numbers a lot.

## Project structure

```text
propfirm-simulator/
├── src/
│   ├── lib.rs                        the library, passes on the two crates below
│   └── bin/propfirm-simulator/       the command line tool
├── crates/
│   ├── propfirm-simulator-core/      the rules, without any randomness
│   │   └── src/
│   │       ├── plan.rs, catalog.rs   a plan, and the JSON files of the firms
│   │       ├── ddfloor.rs, daily.rs  drawdown floor and daily limits
│   │       ├── evalgate.rs           when an evaluation is passed
│   │       ├── payout.rs, fees.rs    payouts, splits, fees and coupons
│   │       ├── sizing.rs             contract limits
│   │       └── account.rs            applies the rules to trades, days and paths
│   └── propfirm-simulator-mc/        the simulation
│       └── src/
│           ├── traits.rs             Strategy and MarketModel, for your own code
│           ├── strategy.rs           the .strategy format
│           ├── bracket.rs, session.rs, script.rs, stochastic.rs, bar_replay.rs
│           │                         the price models
│           ├── fast/                 the fast engine for brackets and sessions
│           ├── runner.rs, stats.rs   runs the paths in parallel, computes the figures
│           └── gates.rs              the 35 checks
├── docs/                             documentation
├── examples/                         three programs, and data of a made-up firm
├── schemas/firm.schema.json          format of the firm files
└── tests/                            tests, with an exact calculation to compare with
```

## Documentation

| Page | What it covers |
|---|---|
| [Firm rules](docs/firm-rules.md) | How the wording of a firm becomes a setting, prices and coupons, assumed values |
| [Price models](docs/price-models.md) | The five models, how their orders fill, and how to write your own |
| [File formats](docs/file-formats.md) | Every key of the input files, and every figure of the result |
| [Architecture](docs/architecture.md) | Order of the checks, the two engines, why the fast one is exact, and the tests |
| [Specification](docs/rule_math.tex) | The rules as formulas, and the proofs behind the fast engine |
| [AGENTS.md](AGENTS.md) | Building, checking and changing the code, for agents and people |

## FAQ

<details>
<summary>Where do I get the rules of a real firm?</summary>

From its website, written down as a [firm file](docs/file-formats.md#firm-files).
Start from [`examples/data/example_firm.json`](examples/data/example_firm.json)
and check your file with `propfirm-simulator validate-plan <file>`. Write `"?"`
where the firm doesn't state a value.

</details>

<details>
<summary>How sure is a result?</summary>

`ev_se` is the standard error of `ev`. A difference below about three times that
can be chance, so raise `paths`. The random error is often the smaller problem:
look at the `assumed` line, and try your costs and your edge a bit worse.

</details>

<details>
<summary>Why can a strategy without an edge have a positive value?</summary>

Your loss is limited to the fees, while the profits are shared with you. That
works like an option on your own trading results. Whether it is worth more than
its price depends on the rules, which is what the simulator works out.

</details>

<details>
<summary>Can I use my own market data?</summary>

Yes, in Rust. `BarReplayModel` replays recorded bars in order, or resamples them
in blocks of days. See [Price models](docs/price-models.md#barreplaymodel).

</details>

<details>
<summary>Does it place trades?</summary>

No. It only simulates accounts and doesn't connect to a broker or a firm.

</details>

## Contributing

Issues and pull requests are welcome. [AGENTS.md](AGENTS.md) explains how to
build and check the project, and what a change has to keep.

## License

propfirm-simulator is licensed under the [MIT License](LICENSE).

<p align="right"><a href="#propfirm-simulator">Back to top</a></p>
