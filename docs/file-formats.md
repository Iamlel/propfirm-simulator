# File formats

[Documentation](README.md) › File formats

`propfirm-simulator` reads two inputs: a plan, which is the contract of a firm, and a strategy, which is what the trader does. This page lists every key, and every figure of the result.

**On this page:** [Strategy files](#strategy-files) · [Firm files](#firm-files) · [Plan files](#plan-files) · [Results](#results)

> [!NOTE]
> **Units.** Money is in USD. Balances, targets and floors are profit or loss relative to the starting balance, so a new account is at `0`. Sizes are in mini contracts: with `micro_ratio = 10`, one micro contract is `0.1`. Days are trading days unless a key says calendar days, and a month has 21 trading days.

## Strategy files

A `.strategy` file has one `key = value` pair per line. `#` starts a comment. Every key is optional. An unknown or repeated key is an error.

```ini
name = two_trades
model = bracket
tick_value = 5          # one mini contract of the Nasdaq-100 future
cost_rt = 4.50
slip_ticks = 1
stop_ticks = 80
target_ticks = 160
step_ticks = 8
contracts = 0.5         # five micro contracts
trades_per_day = 2
```

### Costs and trader

| Key | Default | Meaning |
| :--- | :--- | :--- |
| `name` | `strategy` | Name in the results, at most 64 bytes |
| `tick_value` | `5` | Dollars per tick of one mini contract |
| `cost_rt` | `0` | Commission of one contract, entry and exit together |
| `slip_ticks` | `0` | Slippage per contract and side, in ticks |
| `contracts` | `1` | Size of each trade. The contract limit of the plan still applies |
| `trades_per_day` | `1` | Most trades per day |
| `daily_profit_stop` | `0` | No further trade once the day has made this profit. `0` is off |
| `daily_loss_stop` | `0` | No further trade once the day has made this loss. `0` is off |
| `stop_at_target` | `1` | Evaluation: `1` stops trading once the target and the consistency rule are met |
| `coast_contracts` | `0.1` | Evaluation: size of the trades that only collect missing trading days |
| `eval_give_up_days` | `250` | Evaluation: give up after this many trading days |
| `payout_policy` | `asap` | `asap` takes every payout, `max` waits until the payout reaches its cap |
| `payout_keep` | `0` | Dollars to leave above the drawdown floor after a payout |

### Price model

`model` chooses one of three models. The keys of the other two have no effect.

| Key | Default | Meaning |
| :--- | :--- | :--- |
| `model` | `bracket` | `bracket`, `session` or `script` |
| `stop_ticks` | `40` | Distance of the stop, for `bracket` and `session`. `0` means no stop, which only `session` allows |

#### `bracket`

Moves the price in equal steps until it reaches the stop or the target.

| Key | Default | Meaning |
| :--- | :--- | :--- |
| `target_ticks` | `40` | Distance of the target |
| `step_ticks` | `4` | Size of a step. The stop and the target have to be multiples of it |
| `edge_ticks` | `0` | Average profit of a trade before costs. `0` is a fair game |

#### `session`

Plays one trade per day, with a drift and normally distributed steps.

| Key | Default | Meaning |
| :--- | :--- | :--- |
| `p_correct` | `0.5` | Probability of trading in the direction of the drift |
| `drift_ticks_per_hour` | `0` | Drift of the price |
| `vol_ticks_per_sqrt_hour` | `20` | Standard deviation of the price change over one hour |
| `hours` | `2` | Length of the session |
| `steps` | `48` | Number of price steps |

#### `script`

Plays a fixed result for each day. It shows what the rules of a plan do.

| Key | Default | Meaning |
| :--- | :--- | :--- |
| `script` | | Profit or loss of each day per contract, such as `500,-200,350`. Required for this model |

> [!NOTE]
> [Price models](price-models.md) explains how the orders of each model fill. The models for changing volatility and for recorded bars are only available in Rust.

## Firm files

A firm file is JSON and describes all plans of one firm. This is a complete one:

```json
{
  "firm": "demo",
  "name": "Demo Futures (fictional)",
  "url": "https://example.org",
  "captured": "2026-12-01",
  "accounts": { "max_funded": 5 },
  "plans": [
    {
      "id": "demo.standard",
      "product": "Evaluation, then a funded account",
      "sizes": [50000, 100000],
      "fees": { "eval": [150, 250], "coupon": "50%", "billing": "monthly", "activation": 100 },
      "phases": [
        {
          "kind": "eval",
          "target": [3000, 6000],
          "dd": [2000, 3000],
          "dd_ref": "eod",
          "floor_cap": 0,
          "consistency": 0.5,
          "contracts": [[[0, 5]], [[0, 10]]]
        },
        {
          "kind": "funded",
          "dd": [2000, 3000],
          "dd_ref": "eod",
          "floor_cap": "?",
          "contracts": [[[0, 2], [1500, 5]], [[0, 5], [3000, 10]]],
          "payout": { "win_days": 5, "win_day_min": 150, "max": [2000, 3000], "split": 0.9 }
        }
      ]
    }
  ]
}
```

The rules have the same names as in the [plan files](#plan-files) below, without the prefixes `fee.` and `payout.`. `contracts` is a list of `[balance, contracts]` pairs for each size.

| Rule | How it is written |
|:---|:---|
| Several sizes | One entry under `plans` covers several account sizes. A rule is one value for all of them, or an array with exactly one entry per size |
| Ids | Each size becomes one plan, `<plan>.<size>`. Here they are `demo.standard.50k` and `demo.standard.100k`. `propfirm-simulator list-plans <file>` prints them |
| Options | `options` describes variants of a plan, such as one with a daily loss limit. Each becomes a plan `<plan>.<size>.<option>` |
| No such rule | `null`, or leave the key out |
| Not stated by the firm | `"?"`. The loader fills in [an assumption](firm-rules.md#values-that-a-firm-does-not-state) and lists the field under `assumed` |
| Coupons | See [Prices and coupons](firm-rules.md#prices-and-coupons) |
| Denied payouts | `honor_prob` and `denial_bans` in the `payout` of a phase, or for all plans in a `payout` object at the top of the file. See [Firms that do not always pay](firm-rules.md#firms-that-do-not-always-pay) |

> [!TIP]
> An unknown key, a value of the wrong type or a wrong number of entries is an error. Check a file with `propfirm-simulator validate-plan <file>`.

[`schemas/firm.schema.json`](../schemas/firm.schema.json) defines the format for editors and other programs. [`examples/data/example_firm.json`](../examples/data/example_firm.json) is an example with an option.

## Plan files

A `.plan` file is one plan with every value written out. It has the same syntax as a strategy file, with a header and one section per phase. All keys are required, except where the tables say optional.

The same keys replace a rule for one run, with the phase in front: `phase2.floor_cap=none`, `fee.eval=49`. `honor_prob` and `denial_bans` also work without the phase.

### Header

| Key | Meaning |
| :--- | :--- |
| `id`, `firm` | Names, at most 64 bytes each |
| `size` | Account size |
| `complete` | `1` when the firm states every rule, else `0` |
| `assumed` | Assumed fields separated by semicolons, or `none` |
| `max_accounts` | Funded accounts per person. Not used by the simulation |
| `phases` | Number of phases, from 1 to 4. The last one is the funded account. A personal account has only one |
| `fee.eval` | Price of the evaluation, or of an account without one |
| `fee.list` | Optional: the full price, where `fee.eval` is a sale price |
| `fee.coupon` | Optional: the coupon of the firm, such as `90%`, `34.70`, `90%,0%` or `none` |
| `fee.billing` | `once`, or `monthly` for every started month of the evaluation |
| `fee.reset` | Price of a reset. Not used, because every path buys a new account |
| `fee.activation` | Paid once when the funded account starts |
| `fee.funded_monthly` | Paid for every started month of the funded account |

### Every phase

| Key | Meaning |
| :--- | :--- |
| `kind` | `eval`, `funded`, or `personal` for the trader's own account. See [Comparing with a personal account](firm-rules.md#comparing-with-a-personal-account) |
| `dd` | Distance between the peak and the drawdown floor |
| `dd_ref` | What raises the peak: `static` (nothing), `eod` (the closing balance), `intraday` (open profit) |
| `dd_gross` | Optional: `1` when the peak follows the profit including withdrawals. `0` by default |
| `floor_cap` | Level where the floor stops rising, or `none` |
| `breach` | When the balance is compared with the floor: `intraday` or `eod`. A personal account can also have `never`, which means no floor. `dd` and `dd_gross` are then `0`, `dd_ref` is `static` and `floor_cap` is `none` |
| `dll` | Daily loss limit. `0` is off |
| `dll_action` | `soft` ends the day, `hard` ends the account |
| `day_profit_cap` | Largest profit that counts per day. `0` is off |
| `contracts` | Largest position by balance at the start of the day, such as `0:2,1500:3` |
| `micro_ratio` | Micro contracts per mini contract. With `1` only whole mini contracts trade |

### Evaluation

These keys are required in every phase and only have an effect in an evaluation.

| Key | Meaning |
| :--- | :--- |
| `target` | Profit target |
| `min_days` | Smallest number of days with a trade |
| `max_days` | Time limit in calendar days. `0` is no limit |
| `consistency` | Largest share of the profit that one day may have. `0` is off |
| `cons_base` | How the firm words that rule: `total` or `target`. Both have the same effect |
| `cons_action` | After a day that is too large: `extend` raises the target, `fail` ends the evaluation |
| `win_days` | Smallest number of winning days |
| `win_day_min` | Profit that makes a winning day. `0` counts every day with a trade |

### Payouts

These keys are only used in a funded phase, and a personal account must not have them. A list such as `1500,2000` has one entry per payout, and the last one repeats.

| Key | Meaning |
| :--- | :--- |
| `payout.min_days` | Days with a trade since the last payout |
| `payout.win_days` | Winning days since the last payout |
| `payout.win_day_min` | Profit that makes a winning day. `0` counts every day with a trade |
| `payout.consistency` | List: largest share of the profit that one day may have. `0` is off |
| `payout.cons_scope` | Optional: which day and which profit are compared, `cycle` (default), `perpetual` or `gross` |
| `payout.buffer` | Balance that is needed for a payout |
| `payout.buffer_withdrawable` | `1` when a payout may take the buffer as well |
| `payout.min_profit` | List: profit needed since the last payout |
| `payout.frac` | Largest share of `payout.frac_base` in one payout |
| `payout.frac_base` | `balance`, or `cycle` for the profit since the last payout |
| `payout.min` | Smallest payout |
| `payout.max` | List: largest payout, or `none` |
| `payout.split` | Share of the trader |
| `payout.split_tiers` | Share of the trader by total withdrawn, such as `10000:1,none:0.9`, or `none` |
| `payout.split_above_level` | The part of a payout above this balance is split with `payout.split_above`. `0` is off |
| `payout.split_above_size` | A payout of at least this size is split with `payout.split_above`. `0` is off |
| `payout.split_above` | Share of the trader for the two rules above |
| `payout.cycle_days` | Calendar days between payouts |
| `payout.max_count` | The account ends after this many payouts. `0` is no limit |
| `payout.floor_after` | Lowest level of the drawdown floor after a payout, or `none` when a payout does not move it |
| `payout.fee` | Fixed fee per payout |
| `payout.fee_pct` | Fee as a part of the trader's share |
| `payout.lifetime_cap` | Most that can be withdrawn in total. `0` is off |
| `payout.monthly_cap` | Optional: most that can be withdrawn per month. `0` is off, the default |
| `payout.new_profit_share` | From the second payout on, new profit has to be at least this share of the payout. `0` is off |
| `payout.honor_prob` | Optional: probability that the firm pays a requested payout, from `0` to `1`. `1` by default. A denied payout ends the account |
| `payout.denial_bans` | Optional: `1` when a denied payout also bans the trader from the firm. With `0`, the default, the trader can buy a new account |

### Example

This is `example.combine.50k` from the example firm:

<details>
<summary>Show the complete plan file</summary>

```ini
id = example.combine.50k
firm = example
size = 50000
complete = 1
assumed = none
fee.eval = 49
fee.billing = monthly
fee.reset = 49
fee.activation = 149
fee.funded_monthly = 0
max_accounts = 5
phases = 2

[phase1]
kind = eval
dd = 2000
dd_ref = eod
dd_gross = 0
floor_cap = 0
breach = intraday
dll = 0
dll_action = soft
target = 3000
min_days = 2
max_days = 0
consistency = 0.55
cons_base = total
cons_action = extend
win_days = 0
win_day_min = 0
day_profit_cap = 0
contracts = 0:5
micro_ratio = 10

[phase2]
kind = funded
dd = 2000
dd_ref = eod
dd_gross = 0
floor_cap = 0
breach = intraday
dll = 0
dll_action = soft
target = 0
min_days = 0
max_days = 0
consistency = 0
cons_base = total
cons_action = extend
win_days = 0
win_day_min = 0
day_profit_cap = 0
contracts = 0:2,1500:3,2000:5
micro_ratio = 10
payout.min_days = 5
payout.win_days = 5
payout.win_day_min = 150
payout.consistency = 0
payout.cons_scope = cycle
payout.buffer = 0
payout.buffer_withdrawable = 0
payout.min_profit = 0.01
payout.frac = 0.5
payout.frac_base = balance
payout.min = 125
payout.max = 2000
payout.split = 0.9
payout.split_tiers = none
payout.split_above_level = 0
payout.split_above_size = 0
payout.split_above = 0
payout.cycle_days = 0
payout.max_count = 0
payout.floor_after = 0
payout.fee = 30
payout.fee_pct = 0
payout.lifetime_cap = 0
payout.new_profit_share = 0
```

</details>

## Results

`run` prints these figures as a table, or as one JSON object with `--json`.

> [!NOTE]
> In JSON, a figure that is an average over no path at all is `0`: look at `n_passed` and `n_paid`, or at the table, which prints `n/a`.

"Per purchase" is an average over all paths. "Per funded account" is an average over the paths that reached the funded account. A personal account counts as one purchase and as a funded account.

| Key | Meaning |
| :--- | :--- |
| `plan`, `strategy`, `paths`, `seed` | The input |
| `complete`, `assumed` | Whether the firm states every rule, and which values are assumed |
| `pass_rate`, `pass_se` | Share of the purchases that reach the funded account, and its standard error |
| `mean_days_eval_pass` | Evaluation days of the paths that passed |
| `p_paid` | Share of the purchases with at least one payout |
| `mean_payouts` | Payouts per purchase |
| `gross_per_purchase` | Withdrawals per purchase, before the profit split |
| `net_payout_per_purchase` | What the trader gets per purchase, after the split and payout fees. In a personal account: the final balance, also if it is negative |
| `fees_per_purchase` | What the trader pays per purchase |
| `ev`, `ev_se` | Average profit per purchase, payouts minus fees, and its standard error |
| `days_per_purchase` | Trading days per purchase, evaluation and funded account together |
| `ev_per_day`, `ev_per_day_se` | Average profit per trading day, `ev / days_per_purchase`, and its standard error. Use it to compare plans that last differently long |
| `accounts` | Accounts that one trader buys from the firm in a row, as set by `accounts=10`. Always `1` for a personal account |
| `accounts_per_trader` | How many of them a trader really buys on average. Fewer than `accounts` only with `payout.denial_bans` |
| `p_banned` | Share of the traders that the firm bans |
| `ev_per_trader`, `ev_per_trader_se` | Average profit of a trader from all of these accounts together, and its standard error. With bans, it needs [far more paths than accounts](firm-rules.md#firms-that-do-not-always-pay) |
| `net_p05`, `net_p50`, `net_p95`, `net_max` | 5%, 50% and 95% quantile, and the highest profit of a purchase |
| `mean_T_funded` | Trading days per funded account |
| `gross_per_funded` | Withdrawals per funded account, before the profit split |
| `xend_per_funded` | Final balance per funded account |
| `fair_game_check`, `fair_game_se` | Final balance + withdrawals + costs + lost profit per funded account, and its standard error. Close to zero for a price model without drift |
| `fair_game_adj`, `fair_game_adj_se` | The same without the value of assumed fills, such as a stop that always fills at its level |
| `frac_breach` | Share of the paths that lost the account |
| `frac_blocked` | Share that had too large a day in an evaluation with `cons_action = fail` |
| `frac_timeout` | Share that ran out of time in the evaluation |
| `frac_graduated` | Share that took the last payout of the account |
| `frac_horizon` | Share still running at the end: after `max_days`, after `eval_give_up_days`, or without more script or bar data |
| `frac_denied` | Share whose account the firm closed instead of paying, see `payout.honor_prob` |
| `mean_days_first_payout` | Funded days up to the first payout |
| `mean_days_total_first_payout` | Days from the purchase to the first payout |
| `n_passed`, `n_paid` | Number of paths that reached the funded account, and number with a payout |

The table also shows `paid_if_funded`, which is `n_paid / n_passed`. A CSV file has the same columns as the JSON object except `assumed`, `n_passed`, `n_paid`, `fair_game_adj`, `fair_game_adj_se`, `frac_denied` and the eight figures from `days_per_purchase` to `ev_per_trader_se`. For `ev_per_day`, use the table or JSON. The other `frac_` columns therefore add up to `1 - frac_denied`.

`sweep-honor` prints a JSON array with one such object per probability, which has `honor_prob` as an additional key. In a CSV file, the name of the plan is followed by the probability, such as `some.plan.50k honor_prob=0.9`.

### Trace

With `trace=1`, `run` first prints one line per day:

| Column | Meaning |
| :--- | :--- |
| `day`, `phase` | Day of the path, and number of the phase |
| `x`, `m`, `f` | Balance, peak for the drawdown, and drawdown floor (`-inf` without one) |
| `d` | Profit of the day |
| `b`, `p` | Best day and profit since the last payout |
| `n`, `w` | Trading days and winning days since the last payout |
| `k` | Payouts so far |
| `event` | `passed`, `breach`, `blocked`, `timeout`, `gave up`, `payout <amount for the trader>`, `denied` when the firm refused a payout, or nothing |
