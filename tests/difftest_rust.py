#!/usr/bin/env python3
"""Compares `propfirm-simulator` with another implementation of the same rules, on random scripts of
daily results.

Usage:
    cargo build --release
    python3 tests/difftest_rust.py plans=<dir> reference=<program> [scripts_per_plan=4] [seed=1]

`plans` is a directory with `.plan` files. `reference` is a program or a Python script that accepts
`run <plan> <strategy> paths=1 csv=<file>` and writes the same CSV columns. The run fails when there
is nothing to compare.

Scripts replay fixed daily results. They check the contract rules, not the random models or
the fast bracket and session engines; `tests/exact_probabilities.rs` covers those.
"""
import csv
import glob
import math
import os
import random
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
RUST = os.path.join(os.path.dirname(HERE), "target", "release", "propfirm-simulator")

COLS = [
    "pass_rate", "mean_days_eval_pass", "p_paid", "mean_payouts",
    "gross_per_purchase", "net_payout_per_purchase", "fees_per_purchase", "ev",
    "mean_T_funded", "gross_per_funded", "xend_per_funded",
    "frac_breach", "frac_blocked", "frac_timeout", "frac_graduated", "frac_horizon",
    "mean_days_first_payout", "mean_days_total_first_payout",
]


def plan_dd(path):
    with open(path) as f:
        for line in f:
            if line.startswith("dd ="):
                return float(line.split("=")[1])
    return 2000.0


def make_strategy(rng, dd, path):
    days = rng.randint(8, 70)
    style = rng.choice(["grind", "swing", "mixed"])
    vals = []
    for _ in range(days):
        if style == "grind":
            v = rng.choice([-0.1, 0.05, 0.1, 0.15, 0.2, 0.25]) * dd
        elif style == "swing":
            v = rng.choice([-0.5, -0.3, -0.1, 0.2, 0.4, 0.7, 1.0]) * dd
        else:
            v = rng.choice([-0.35, -0.2, -0.05, 0.0, 0.05, 0.1, 0.2, 0.3, 0.5, 0.8]) * dd
        vals.append(round(v / 25.0) * 25.0)
    lines = [
        f"name = {os.path.basename(path)[:-9]}",
        "model = script",
        "tick_value = 1",
        f"contracts = {rng.choice([0.5, 1, 1, 2])}",
        f"cost_rt = {rng.choice([0, 0, 4.5])}",
        "script = " + ",".join(f"{v:g}" for v in vals),
        f"stop_at_target = {rng.choice([0, 1, 1])}",
        f"payout_policy = {rng.choice(['asap', 'asap', 'max'])}",
        f"payout_keep = {rng.choice([0, 0, 250, 1000])}",
        f"eval_give_up_days = {rng.choice([250, 250, 12])}",
    ]
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")


def run_cmd(cmd, csv_path):
    if os.path.exists(csv_path):
        os.remove(csv_path)
    r = subprocess.run(cmd + [f"csv={csv_path}"], capture_output=True, text=True)
    if r.returncode != 0 or not os.path.exists(csv_path):
        return None, (r.stderr or r.stdout).strip()[-300:]
    with open(csv_path) as f:
        rows = list(csv.DictReader(f))
    return rows[-1], ""


def differs(x, y):
    """True unless both values are finite and equal up to rounding."""
    x, y = float(x), float(y)
    if not (math.isfinite(x) and math.isfinite(y)):
        return True
    return abs(x - y) > 1e-6 * max(1.0, abs(y))


def main():
    opts = dict(a.split("=", 1) for a in sys.argv[1:] if "=" in a)
    unknown = [a for a in sys.argv[1:] if "=" not in a]
    unknown += sorted(set(opts) - {"plans", "reference", "scripts_per_plan", "seed"})
    if unknown:
        sys.exit(f"unknown argument: {' '.join(unknown)}\n{__doc__}")
    if "plans" not in opts or "reference" not in opts:
        sys.exit(__doc__)
    per_plan = int(opts.get("scripts_per_plan", 4))
    rng = random.Random(int(opts.get("seed", 1)))
    plans = sorted(glob.glob(os.path.join(opts["plans"], "*.plan")))
    reference = os.path.abspath(opts["reference"])
    ref_cmd_base = [sys.executable, reference] if reference.endswith(".py") else [reference]
    if per_plan < 1 or not plans:
        sys.exit(f"nothing to compare: {len(plans)} plans in {opts['plans']}, {per_plan} scripts each")
    for needed in (RUST, reference):
        if not os.path.exists(needed):
            sys.exit(f"missing {needed}")

    with tempfile.TemporaryDirectory(prefix="propfirm-difftest-") as out:
        sys.exit(compare(plans, per_plan, rng, ref_cmd_base, out))


def compare(plans, per_plan, rng, ref_cmd_base, out):
    total = bad = errors = 0
    for plan in plans:
        dd = plan_dd(plan)
        for j in range(per_plan):
            strat = os.path.join(out, f"s{j}.strategy")
            make_strategy(rng, dd, strat)
            a, ea = run_cmd([RUST, "run", plan, strat, "paths=1"], os.path.join(out, "rust.csv"))
            b, eb = run_cmd(ref_cmd_base + ["run", plan, strat, "paths=1"], os.path.join(out, "ref.csv"))
            total += 1
            if a is None or b is None:
                errors += 1
                print(f"ERROR {os.path.basename(plan)} script {j}: rust='{ea}' reference='{eb}'")
                continue
            diffs = [
                (c, a[c], b[c])
                for c in COLS
                if differs(a[c], b[c])
            ]
            if diffs:
                bad += 1
                print(
                    f"DIFF {os.path.basename(plan)}: "
                    + "; ".join(f"{c} rust={x} reference={y}" for c, x, y in diffs[:4])
                )
    print(
        f"{total} scripted runs over {len(plans)} plans: "
        f"{total - bad - errors} identical, {bad} different, {errors} errors"
    )
    return 1 if bad or errors else 0


if __name__ == "__main__":
    main()
