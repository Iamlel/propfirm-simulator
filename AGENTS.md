# Guide for agents and contributors

`propfirm-simulator` simulates prop-firm accounts. The rules of a firm are data, never code. [README.md](README.md) shows how to use it and has a map of the source files. [docs/file-formats.md](docs/file-formats.md) lists every input key and every figure, and [docs/architecture.md](docs/architecture.md) describes the order of the checks, the two engines and the tests.

## Use it

```bash
cargo build --release                                   # makes target/release/propfirm-simulator
propfirm-simulator --help                               # all commands, options and exit codes
propfirm-simulator list-plans <file or directory> --json
propfirm-simulator inspect-rules <firm.json>:<plan id> --json
propfirm-simulator run <firm.json>:<plan id> <file.strategy> paths=200000 seed=1 --json
```

- Compare two values of a rule by running twice with the same seed and another `<rule>=<value>`, such as `phase2.floor_cap=none`.
- `sweep-honor <plan> <strategy> honor_prob=0.8,0.9,1` shows what a plan is worth if the firm denies some payouts. The default is that it always pays.
- `run personal <strategy>` trades an own account at a broker without rules and fees, as a baseline. Compare `ev_per_day`, not `ev`.
- A difference in `ev` below about three times `ev_se` can be chance. Raise `paths`.
- Look at `assumed` before trusting a result. It lists the values that the firm does not state.
- `trace=1` with `model = script` shows day by day what a rule does.

## Check a change

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --release                                    # under a minute, also run it without --release
cargo run --release -- gates                            # has to print 35 of 35
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
```

One test: `cargo test --release --test firm_rules <name>`. The statistical tests use fixed seeds and give the same answer every time. If your change uses the random numbers differently, one can fail by chance. `PROPFIRM_TEST_SEED=<n>` and `PROPFIRM_TEST_PATHS=1000000` show whether it did.

## What a change has to keep

- **Firms differ.** Before you call a behaviour a bug, check whether a real firm works that way. If firms differ, add a setting and keep the present behaviour as its default.
- **Firm files are input.** The library only reads them. Do not change a price, a coupon or a rule in a firm file to make a test pass, and do not write a test that needs a certain price of a real firm.
- **Unknown is not zero.** A value that a firm does not state is `"?"`. The loader assumes a value and lists the field in `assumed`. Unknown keys and values of the wrong type are errors.
- **One order of checks.** `account.rs` applies the rules, and [docs/rule_math.tex](docs/rule_math.tex) defines them as formulas. Strategies and price models cannot get around them.
- **Two engines, one distribution.** `crates/propfirm-simulator-mc/src/fast/` repeats the rules in a faster form for `bracket` and `session`. A changed rule has to change there as well. Single paths of the two engines differ, averages agree within the sampling error.
- **Same result with any number of threads,** down to the last bit.
- **Compare money with `kv::le` and `kv::ge`.** They allow for rounding errors.
- **Every public function that starts a simulation has a `try_` version,** and the other one panics with the same message.
- **No unsafe code, and no new dependency without a good reason.**

## Add a rule

1. Add the field to its rule group in `crates/propfirm-simulator-core/src/` (`ddfloor`, `daily`, `sizing`, `evalgate`, `payout` or `fees`), with its key in `KEYS`, `set` and `validate`. The value that switches the rule off is the default. A key that older `.plan` files do not have is optional: leave it out of `KEYS`.
2. Apply it in the function of that module that `account.rs` calls.
3. Write it in `Plan::to_plan_text` (`plan.rs`). Read it from firm files in `catalog.rs`, and describe it in `schemas/firm.schema.json`.
4. Add it to the fast engine, or let `FastPlan::try_from_plan` return `None` for plans that use it. The generic engine then takes over.
5. Add it to `docs/file-formats.md`, `docs/firm-rules.md` and the specification. The account rules are in `docs/part1_state_machine.tex`, the price models and the engine in `docs/part2_mc_engine.tex`. Part 1 has to make sense without part 2 and without the code. Put names of modules and keys in `\simref{…}` there, and other text about the simulator only, or references to part 2, in `\simonly{…}`. Rebuild the PDF with `latexmk -pdf rule_math.tex` in `docs/`. Code comments cite its sections and theorems by number, so update them if a number changes.
6. Test it in `tests/firm_rules.rs` with an example that is worked out by hand. If it changes a probability, add it to the exact calculation in `tests/common/oracle.rs` as well.

## Add a price model or strategy

Implement `MarketModel` or `Strategy` and pass it to `try_simulate_with`. `examples/custom_strategy_and_models.rs` does both. A price model calls `ctx.step(ticks, model_exit)` for every price until it returns `true`. Without drift, `fair_game_adj` has to be zero within about three times `fair_game_adj_se`.

## Style

`tests/docs.rs` checks that the documentation lists every key with its real default, and that its links work. `cargo test` also compiles the Rust code in it.

Short, plain sentences in comments and documentation. Say what something does, in which unit, and why. Every public item has a comment. Error messages name the value and say what is allowed.
