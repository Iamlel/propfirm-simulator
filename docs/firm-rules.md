# Firm rules

[Documentation](README.md) › Firm rules

Firms differ, so no reading of a rule is built into the simulator. This page shows how the wording of a firm becomes a setting. [File formats](file-formats.md) lists all keys.

**On this page:** [From wording to settings](#from-wording-to-settings) · [Prices and coupons](#prices-and-coupons) · [Values that a firm does not state](#values-that-a-firm-does-not-state) · [Comparing two readings](#comparing-two-readings)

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
