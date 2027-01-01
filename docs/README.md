# Documentation

> New here? Start with the [README](../README.md#getting-started) to install the tool and run a first simulation.

## Pages

| Page | Read it to |
|:---|:---|
| [Firm rules](firm-rules.md) | turn the wording of a firm into settings, enter prices and coupons, and handle values that the firm does not state |
| [Price models](price-models.md) | choose a price model, know how its orders fill, and write your own |
| [File formats](file-formats.md) | look up a key of a strategy, firm or plan file, or a figure of the result |
| [Architecture](architecture.md) | understand the order of the checks, the two engines and why the fast one is exact, and find the code and tests of a formula |
| [Specification](rule_math.tex) | see every rule as a formula, with the proofs behind the fast engine |

`cargo doc --open` builds the documentation of the Rust library. [AGENTS.md](../AGENTS.md) is the guide for changing the code.

## Terms

| Term | Meaning |
|:---|:---|
| **Plan** | One contract that can be bought: a product of a firm in one account size, with one set of options |
| **Phase** | A part of a plan with its own rules: one or more evaluations, then the funded account |
| **Personal account** | The trader's own account at a broker, without rules and fees. The baseline for the plans of firms |
| **Purchase**, **path** | One simulated account, from the first bill to its end |
| **Floor** | The balance at which the account is lost |
| **Breach** | The balance reaches the floor, or a hard daily loss limit |
| **Consistency rule** | A limit on how much of the profit may come from a single day |
| **Payout window** | The time since the last payout, or since the start of the funded account |
| **Edge** | Average profit of a trade before costs |
