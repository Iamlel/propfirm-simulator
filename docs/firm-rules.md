# Firm rules

[Documentation](README.md) › Firm rules

Firms differ, so no reading of a rule is built into the simulator. This page shows how the wording of a firm becomes a setting. [File formats](file-formats.md) lists all keys.

**On this page:** [From wording to settings](#from-wording-to-settings) · [Prices and coupons](#prices-and-coupons) · [Firms that do not always pay](#firms-that-do-not-always-pay) · [Comparing with a personal account](#comparing-with-a-personal-account) · [Values that a firm does not state](#values-that-a-firm-does-not-state) · [Comparing two readings](#comparing-two-readings)

## From wording to settings

Each phase of a plan has its own settings. The funded account can work differently from the evaluation, and often does.

| How firms word it | Plan key |
|:---|:---|
| Fixed drawdown, trailing at the close, or trailing on open profit | `dd_ref = static`, `eod`, `intraday` |
| The trailing floor stops at the start, at start + $100, or never | `floor_cap = 0`, `100`, `none` |
| Drawdown tested in real time or only at the close | `breach = intraday`, `eod` |
| Daily loss limit pauses the day or fails the account | `dll_action = soft`, `hard` |
| A payout moves the floor, or leaves it | `payout.floor_after = 100`, `none` |
| The floor trails gross profit, withdrawals included | `dd_gross = 1` |
| Profit above a daily cap is forfeited | `day_profit_cap` |
| A day above the consistency share raises the target, or ends the evaluation | `cons_action = extend`, `fail` |
| Days to pass, in calendar days | `max_days` |
| A coupon for every bill, or for the first month only | `fee.coupon = 90%` or `34.70`, `90%,0%` |

> [!NOTE]
> `cons_base` records how a firm words its consistency rule for the evaluation. "Best day at most 40% of total profit" and "a day above 40% of the target raises the target" have the same effect, so `total` and `target` give the same result.

## Prices and coupons

Firms run a coupon nearly all the time, so the coupon is part of the data. Every simulation of a plan uses the coupon in its firm file:

```json
"fees": { "eval": [207, 257, 347], "coupon": "90%,80%,70%", "billing": "monthly", "activation": [177, 247, 247] }
```

`eval` is the full price. `coupon` is one value for all sizes, or an array with one value per size:

| `coupon` | Meaning |
|:---|:---|
| `"90%"` | 90% off every bill |
| `34.70` | The price paid with the coupon, for every bill |
| `"90%,0%"` | 90% off the first month, then the full price |
| `"90%,80%,70%"`, `"34.70,69.40,104.10"` | One entry per monthly bill. The last one repeats |
| `"none"` | No coupon: the full price |
| `null` or missing | The price in `eval` |

- When a firm changes its offer, only this field changes.
- The coupon lowers the evaluation price. If it also lowers the activation fee, write the lower amount in `activation`.
- An option that changes `fees.eval` keeps a percentage, but has to set its own `fees.coupon` when the plan has a coupon price.
- Some files have a sale price in `eval` and the full price in `list`. Then the sale price counts for every bill, and a coupon starts from the higher of the two.

`run` prints the bills it used. Try another offer without touching the data:

```bash
propfirm-simulator run firm.json:some.plan.150k my.strategy                  # the coupon in the data
propfirm-simulator run firm.json:some.plan.150k my.strategy coupon=75%
propfirm-simulator run firm.json:some.plan.150k my.strategy coupon=34.70,347
propfirm-simulator run firm.json:some.plan.150k my.strategy coupon=none      # the full price
```

`coupon` is short for `fee.coupon`, which is the key in a `.plan` file and in `Plan::set_rule`.

## Firms that do not always pay

A firm can refuse a payout although the trader kept every rule. The account is then closed, and the trader gets nothing for it. Two settings describe this:

| Setting | Meaning |
|:---|:---|
| `honor_prob` | Probability that the firm pays a requested payout, from `0` to `1`. The default is `1` |
| `denial_bans` | What comes after a denied payout. `false` (the default): the trader can buy a new account and try again. `true`: the firm bans the trader, who never gets another account there |

Every request is decided on its own. Three payouts in a row with `honor_prob = 0.9` therefore have a probability of 0.9³ = 0.73.

A ban does not change what one purchase is worth, so `ev` is the same for both values of `denial_bans`. It changes how many purchases there are. `accounts=10`, an option of `run` and `sweep-honor`, is the number of accounts that one trader buys from the firm, one after the other and whatever happened to the last one. With `denial_bans = true`, the first denied payout ends this:

| Figure | Meaning |
|:---|:---|
| `accounts_per_trader` | Accounts that a trader really buys on average. Always `accounts` without bans |
| `p_banned` | Share of the traders that the firm bans |
| `ev_per_trader` | Average profit of a trader from all of these accounts, which is `ev` × `accounts_per_trader` |

If `ev` is negative, a ban saves the trader money, and `ev_per_trader` is higher with it.

With bans, use far more `paths` than `accounts`, or a rare denial has a large effect that the paths do not show. If no path is denied, `p_banned` is 0, although it can be up to about 3 × `accounts` / `paths`. The standard error does not include that risk.

The value can be set in three places. The first one in this list that has it counts:

1. For one run, on the command line: `honor_prob=0.9 denial_bans=1`. This works for every plan of every firm.
2. For one plan, in the `payout` of its funded phase. It can have one value per account size, and an option can change it.
3. For all plans of a firm, at the top level of the firm file, next to `firm` and `plans`:

```json
"payout": { "honor_prob": 0.9, "denial_bans": true }
```

`sweep-honor` runs a plan with several probabilities:

```bash
propfirm-simulator sweep-honor firm.json:some.plan.50k my.strategy                              # 0.8, 0.85, 0.9 and 1
propfirm-simulator sweep-honor firm.json:some.plan.50k my.strategy honor_prob=0.5,0.7,1 denial_bans=1 accounts=20
```

All of them use the same prices, so the difference between two rows is more precise than between two unrelated runs. This helps most for similar values, such as 0.85 and 0.9. In Rust, use `try_sweep_honor`.

> [!NOTE]
> No firm publishes this number. It is your own estimate, so look at a range of values.

## Comparing with a personal account

`personal` is a built-in plan: the trader's own account at a broker. It works wherever a plan does, and in Rust it is `Plan::personal_brokerage()`.

```bash
propfirm-simulator run firm.json:some.plan.50k my.strategy paths=200000
propfirm-simulator run personal my.strategy paths=200000
```

| Stays the same | Is gone |
|:---|:---|
| Commission and slippage | Profit target, drawdown floor and daily limits |
| Price model and its volatility | Contract limits, also those for a single product |
| Size in whole micro contracts, trades per day, and the daily stops of the trader | Payout conditions, profit split and denied payouts |
| Seed and random number generator | All fees |

The account trades for `max_days` days, or until the script or the recorded prices end. Its balance at the end is the profit of the trader. A loss counts in full, while a firm bears the losses in its own accounts.

**Compare `ev_per_day`.** A purchase from a firm often ends after a few days, but a personal account usually lasts all of `max_days`, so `ev` covers different periods. `ev_per_day` is `ev` divided by the average number of trading days. It is what a trader earns per day in the long run who always starts the next account when one ends. The table and the JSON output show it, CSV files do not.

There is no lower limit for the balance. To end the account once a capital of $50,000 is lost, add a floor. Other rules can be added in the same way, to see what a single one costs:

```bash
propfirm-simulator run personal my.strategy phase1.breach=intraday phase1.dd=50000
propfirm-simulator run personal my.strategy phase1.dll=1000
```

> [!NOTE]
> Path `i` starts with the same random numbers for every plan. After that the prices of single paths differ, because the fast engine uses the numbers differently under different rules, and an account that ends early uses fewer of them. The distribution of the prices is the same, so averages and quantiles can be compared, but not path `i` with path `i`.

## Values that a firm does not state

Write `"?"` for such a value in the firm file. The loader fills in an assumption, sets `complete = 0`, and lists the field under `assumed`. Assumptions are mostly the harsher reading for the trader. An assumed payout minimum or cap never contradicts the limits that the firm does state.

| Unknown value | Assumption |
|:---|:---|
| `floor_cap` of a funded account | The trailing floor stops at start + $100, the most common value |
| `floor_cap` of an evaluation | The trailing floor never stops |
| `target` | 6% of the account size, the most common value |
| `fees.eval` | The list price. If that is missing too, the price is left out of the result, and a warning says so |

> [!IMPORTANT]
> An assumed `floor_cap` can turn a negative value into a positive one. Compare it with `floor_cap=none` for that phase before you trust the result.

## Comparing two readings

Any rule can be replaced for one run. Keep the seed, and only the rule changes:

```bash
propfirm-simulator run firm.json:some.plan.50k my.strategy phase2.floor_cap=none
propfirm-simulator run firm.json:some.plan.50k my.strategy phase2.floor_cap=100 id=some.plan.50k.lock100
propfirm-simulator inspect-rules firm.json:some.plan.50k phase2.breach=eod
```

`phase1` is the first phase of the plan. Set `id=...` when you write to a CSV file, so that the rows can be told apart. In Rust, use `Plan::set_rule`.
