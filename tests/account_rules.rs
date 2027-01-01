//! Contract rules on deterministic paths, with every expected number worked out by hand.
//!
//! The first half uses hooks that do not cooperate: the rule engine, not the strategy, must
//! enforce limits. The second half books payouts, fees and caps on scripted days.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};

use common::{ENGINES, coin_strategy, funded_plan, opts, plain_phase, plan_of, run_engine, script};
use propfirm_simulator::core::account::{run_path, run_trade};
use propfirm_simulator::{
    Account, Billing, BreachTiming, CapList, ConsScope, DdRef, DllAction, EndReason, EntryDecision,
    ExecutionConfig, MarketModel, NumList, PathRecord, PayoutQuote, Phase, PhaseKind, Plan, Rng,
    ScalingOverride, ScalingRow, SplitTier, Strategy, StrategyConfig, TraceRow, TradeContext,
    TradeFreePayoutStrategy, simulate, simulate_generic, simulate_with, trace_path,
    trace_path_with,
};

const EPS: f64 = 1e-9;

fn cfg(max_days: i64) -> ExecutionConfig {
    ExecutionConfig {
        max_days,
        tick_value: 1.0,
        ..Default::default()
    }
}

/// Plays `moves[i]` as the i-th trade of the path, asking for entries without ever stopping.
fn stubborn(plan: &Plan, max_days: i64, moves: &[f64], per_day: i64) -> PathRecord {
    let mut i = 0;
    run_path(
        plan,
        &cfg(max_days),
        None,
        |ctx| {
            assert!(i < moves.len(), "an entry was allowed that must not be");
            ctx.step(moves[i], true);
            i += 1;
        },
        |a, _| {
            if a.entries < per_day {
                EntryDecision::Trade(1.0)
            } else {
                EntryDecision::StopDay
            }
        },
        |_, _| true,
    )
}

/// Closures bring no random numbers. A plan that needs them fails before the first day, not only
/// once a path gets to a payout.
#[test]
#[should_panic(expected = "run_path cannot draw random numbers")]
fn closures_reject_random_denials_before_the_path_starts() {
    let mut plan = funded_plan();
    plan.set_rule("phase1.payout.honor_prob", "0.5").unwrap();
    stubborn(&plan, 1, &[], 0);
}

#[test]
fn soft_daily_limit_ends_the_day_for_every_hook() {
    let mut plan = funded_plan();
    plan.phases[0].daily.dll = 50.0;
    // Three trades requested per day: the limit ends day one after the first of them.
    let rec = stubborn(&plan, 2, &[-50.0, -49.0, 1.0, 1.0], 3);
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Horizon, 2));
    assert_eq!((rec.gross, rec.x_end), (0.0, -97.0));
}

#[test]
fn hard_daily_limit_and_breach_end_the_account() {
    let mut plan = funded_plan();
    plan.phases[0].daily.dll = 50.0;
    plan.phases[0].daily.action = DllAction::Hard;
    let rec = stubborn(&plan, 5, &[-50.0], 3);
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Breach, 1));

    let rec = stubborn(&funded_plan(), 5, &[-100.0], 3);
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Breach, 1));
    assert_eq!(rec.x_end, -100.0);
}

/// Requests the end of the path after `trades` entries on the current day.
fn end_after(plan: &Plan, trades: i64, moves: &[f64]) -> PathRecord {
    let mut i = 0;
    run_path(
        plan,
        &cfg(10),
        None,
        |ctx| {
            ctx.step(moves[i], true);
            i += 1;
        },
        |a, _| {
            if a.entries >= trades {
                EntryDecision::EndPath
            } else {
                EntryDecision::Trade(1.0)
            }
        },
        |_, _| true,
    )
}

#[test]
fn end_path_books_the_day_that_was_traded() {
    // A breach cannot be turned into a clean horizon exit.
    let rec = end_after(&funded_plan(), 1, &[-100.0]);
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Breach, 1));

    // A profitable day is settled and paid before the path ends.
    let rec = end_after(&funded_plan(), 1, &[150.0]);
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Horizon, 1));
    assert_eq!((rec.gross, rec.x_end, rec.payouts), (150.0, 0.0, 1));

    // Without a trade there is nothing to settle.
    let rec = end_after(&funded_plan(), 0, &[]);
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Horizon, 0));

    // Passing on the last day counts as a pass, and no funded day is invented.
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.gate.target = 100.0;
    let plan = plan_of(vec![ev, plain_phase(PhaseKind::Funded)]);
    let rec = end_after(&plan, 1, &[100.0]);
    assert!(rec.passed);
    assert_eq!((rec.t_eval, rec.t_funded), (1, 0));
    assert_eq!(rec.reason, EndReason::Horizon);
}

#[test]
fn unusable_sizes_never_trade() {
    for want in [0.0, -1.0, f64::NAN, 0.05] {
        let rec = run_path(
            &funded_plan(),
            &cfg(3),
            None,
            |_| panic!("size {want} must not trade"),
            |_, _| EntryDecision::Trade(want),
            |_, _| true,
        );
        assert_eq!((rec.reason, rec.t_funded), (EndReason::Horizon, 3));
    }
}

fn one_trade(ph: &Phase, play: impl FnMut(&mut TradeContext<'_>)) -> Account {
    let mut a = Account::default();
    a.start_phase();
    a.start_day();
    run_trade(ph, &cfg(1), &mut a, 1.0, play);
    a
}

#[test]
fn a_trade_settles_exactly_once() {
    let mut ph = plain_phase(PhaseKind::Funded);
    ph.floor.ref_kind = DdRef::Intraday;
    ph.floor.dd = 10.0;
    let a = one_trade(&ph, |ctx| {
        assert!(!ctx.is_settled());
        assert!(!ctx.step(5.0, false));
        assert!(ctx.step(-5.0, false), "the trailing floor is at -5");
        assert!(ctx.is_settled());
        // A model that keeps stepping cannot revive the trade or move the peak.
        assert!(ctx.step(500.0, true));
        assert!(ctx.step_equity(1_000.0, false));
        assert!(ctx.step_fill(300.0, 200.0));
    });
    assert!(a.failed);
    assert_eq!((a.x, a.m, a.fill_adj), (-5.0, 5.0, 0.0));
}

#[test]
fn fills_away_from_the_mark_are_booked_as_adjustments() {
    let ph = plain_phase(PhaseKind::Funded);
    let a = one_trade(&ph, |ctx| {
        // The price jumped to -80, the stop filled at -50.
        assert!(ctx.step_fill(-50.0, -80.0));
    });
    assert_eq!((a.x, a.fill_adj, a.failed), (-50.0, 30.0, false));
    // The fill, not the mark, decides about a breach.
    let a = one_trade(&ph, |ctx| {
        ctx.step_fill(-100.0, -90.0);
    });
    assert_eq!((a.x, a.fill_adj, a.failed), (-100.0, -10.0, true));
}

#[test]
fn broken_models_are_reported() {
    let ph = plain_phase(PhaseKind::Funded);
    let run = |play: fn(&mut TradeContext<'_>)| {
        catch_unwind(AssertUnwindSafe(|| one_trade(&ph, play))).is_err()
    };
    assert!(run(|ctx| {
        ctx.step(f64::NAN, false);
    }));
    assert!(run(|ctx| {
        ctx.step(f64::INFINITY, true);
    }));
    assert!(run(|ctx| {
        ctx.step(1.0, false);
    }));
    assert!(!run(|ctx| {
        ctx.step(1.0, true);
    }));
    // A price that is no number is reported at once under every floor, even when the model
    // goes on with a valid one.
    for ref_kind in [DdRef::Static, DdRef::Eod, DdRef::Intraday] {
        for breach in [BreachTiming::Intraday, BreachTiming::Eod] {
            for cap in [None, Some(0.0)] {
                for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                    let mut ph = plain_phase(PhaseKind::Funded);
                    (ph.floor.ref_kind, ph.floor.breach, ph.floor.cap) = (ref_kind, breach, cap);
                    let run = |play: &dyn Fn(&mut TradeContext<'_>)| {
                        catch_unwind(AssertUnwindSafe(|| one_trade(&ph, play))).is_err()
                    };
                    let case = format!("{ref_kind:?} {breach:?} {cap:?} {bad}");
                    let ignored = run(&|ctx| {
                        let _ = ctx.step(bad, false) || ctx.step(10.0, true);
                    });
                    assert!(ignored, "{case}");
                }
            }
        }
    }
}

/// Ignores both entry limits and the end of the data.
struct Greedy;

impl Strategy for Greedy {
    type State = ();
    fn name(&self) -> &str {
        "greedy"
    }
    fn execution_config(&self, max_days: i64) -> ExecutionConfig {
        cfg(max_days)
    }
    fn on_entry(&self, a: &Account, _: &Phase, _: i64, _: bool, (): &mut ()) -> EntryDecision {
        assert!(
            !a.failed && !a.dll_hit,
            "asked for an entry after a lockout"
        );
        EntryDecision::Trade(1.0)
    }
    fn on_payout(&self, _: &Account, _: &PayoutQuote, (): &mut ()) -> bool {
        true
    }
}

/// Wins $10 per trade, allows two trades a day, and has data for three days.
struct ThreeDays;

impl MarketModel for ThreeDays {
    type State = ();
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        strategy_max.min(2)
    }
    fn is_exhausted(&self, day_idx: usize, (): &()) -> bool {
        day_idx >= 3
    }
    fn play_trade(&self, ctx: &mut TradeContext<'_>, _: &mut Rng, _: u64, (): &mut ()) {
        ctx.step(10.0, true);
    }
}

#[test]
fn runner_enforces_model_limits_on_any_strategy() {
    let mut plan = funded_plan();
    plan.phases[0].pay.min_days = 1_000;
    let out = simulate_with(&plan, &Greedy, &ThreeDays, opts(10, 1, 100));
    assert_eq!(out.results.xend_per_funded, 60.0);
    assert_eq!(out.results.mean_t_funded, 3.0);
    assert_eq!(out.results.frac_horizon, 1.0);
}

#[test]
fn trait_strategies_respect_their_own_daily_limit() {
    // One trade a day although the profit stop of $200 would leave room for more.
    let mut s = common::coin_strategy();
    s.pol.daily_profit_stop = 200.0;
    let (rows, rec) = trace_path_with(&funded_plan(), &s, &s.mdl, opts(1, 1, 1), 0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rec.x_end.abs() + rec.gross, 100.0);
}

// ---------------------------------------------------------------------------------------
// Ledgers
// ---------------------------------------------------------------------------------------

fn ledger(plan: &Plan, s: &StrategyConfig, max_days: i64) -> (Vec<TraceRow>, PathRecord) {
    let o = opts(1, 1, max_days);
    let (rows, rec) = trace_path(plan, s, o);
    // The summary engines must book the same path.
    for out in [simulate(plan, s, o), simulate_generic(plan, s, o)] {
        let r = out.results;
        assert_eq!(r.gross_per_purchase, rec.gross);
        assert!((r.ev - rec.net_total()).abs() < EPS);
        assert!((r.fees_per_purchase - rec.fees).abs() < EPS);
        assert_eq!(r.mean_payouts, rec.payouts as f64);
    }
    (rows, rec)
}

fn payouts(rows: &[TraceRow]) -> Vec<(usize, f64)> {
    let mut previous = 0;
    let mut out = Vec::new();
    for row in rows {
        if row.k > previous {
            let net = row.event.strip_prefix("payout ").expect("payout event");
            out.push((row.day, net.parse().unwrap()));
        }
        previous = row.k;
    }
    out
}

#[test]
fn monthly_cap_and_monthly_fee_follow_21_day_months() {
    let mut plan = funded_plan();
    plan.phases[0].pay.monthly_cap = 100.0;
    plan.fees.funded_monthly = 30.0;
    let s = script(&vec!["100"; 43].join(","));
    for (days, gross, fees) in [
        (21, 100.0, 30.0),
        (22, 200.0, 60.0),
        (42, 200.0, 60.0),
        (43, 300.0, 90.0),
    ] {
        let (_, rec) = ledger(&plan, &s, days);
        assert_eq!((rec.gross, rec.fees), (gross, fees), "after {days} days");
    }
}

#[test]
fn evaluation_fees_are_billed_per_started_month() {
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.gate.target = 1_000.0;
    let mut plan = plan_of(vec![ev, plain_phase(PhaseKind::Funded)]);
    plan.fees.eval = 49.0;
    plan.fees.activation = 149.0;
    let s = script(&["10"; 60].join(","));
    for (billing, days, fees) in [
        (Billing::Monthly, 21, 49.0),
        (Billing::Monthly, 22, 98.0),
        (Billing::Monthly, 43, 147.0),
        (Billing::Once, 43, 49.0),
    ] {
        plan.fees.billing = billing;
        let mut s = s.clone();
        s.pol.eval_give_up_days = days;
        let (rows, rec) = ledger(&plan, &s, 5);
        assert_eq!(rows.len(), days as usize);
        assert_eq!((rec.fees, rec.passed), (fees, false));
    }
    // Every engine counts the same months, in the evaluation and in the funded account.
    let s = coin_strategy();
    for (days, months) in [
        (1, 1.0),
        (21, 1.0),
        (22, 2.0),
        (42, 2.0),
        (43, 3.0),
        (64, 4.0),
    ] {
        let mut ev = plan.clone();
        (ev.phases[0].floor.dd, ev.phases[0].gate.target) = (1e7, 1e7);
        ev.fees.billing = Billing::Monthly;
        let mut quits = s.clone();
        quits.pol.eval_give_up_days = days;
        let mut fu = funded_plan();
        (fu.phases[0].floor.dd, fu.phases[0].pay.min_days) = (1e7, 1_000_000);
        (fu.fees.eval, fu.fees.funded_monthly) = (10.0, 87.0);
        for engine in ENGINES {
            let r = run_engine(engine, &ev, &quits, opts(50, 1, 5)).results;
            assert_eq!(
                r.fees_per_purchase,
                49.0 * months,
                "{engine}: evaluation of {days} days"
            );
            let r = run_engine(engine, &fu, &s, opts(50, 1, days)).results;
            assert_eq!(
                r.fees_per_purchase,
                10.0 + 87.0 * months,
                "{engine}: funded for {days} days"
            );
        }
    }
    // Passing adds the activation fee once.
    plan.fees.billing = Billing::Monthly;
    let (_, rec) = ledger(&plan, &script("1000,50"), 1);
    assert_eq!((rec.passed, rec.fees), (true, 198.0));
}

/// Elite Trader Funding, 150K: $347 per month. Its coupons take 90% off every bill, off the first
/// bill only, or 90%, 80% and then 70%.
#[test]
fn coupons_reduce_the_evaluation_bills_and_nothing_else() {
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.gate.target = 1_000.0;
    let mut plan = plan_of(vec![ev, plain_phase(PhaseKind::Funded)]);
    // `eval` may already be a sale price. A coupon replaces it and starts from the list price.
    (plan.fees.eval, plan.fees.list) = (104.1, Some(347.0));
    (plan.fees.activation, plan.fees.funded_monthly) = (247.0, 87.0);
    let mut quits = coin_strategy();
    // Totals after 1, 21, 22, 43 and 64 days, which are 1, 1, 2, 3 and 4 bills.
    let every_month = [34.7, 34.7, 69.4, 104.1, 138.8];
    let first_month = [34.7, 34.7, 381.7, 728.7, 1075.7];
    let shrinking = [34.7, 34.7, 104.1, 208.2, 312.3];
    let long = ["90%"; 12].join(",");
    let cases = [
        // Without any entry the recorded price counts. "No coupon" is the full price.
        ("", [104.1, 104.1, 208.2, 312.3, 416.4]),
        ("none", [347.0, 347.0, 694.0, 1041.0, 1388.0]),
        ("0%", [347.0, 347.0, 694.0, 1041.0, 1388.0]),
        ("90%", every_month),
        ("34.70", every_month),
        ("90%,0%", first_month),
        ("34.70,347", first_month),
        ("34.70,0%", first_month),
        ("90%,80%,70%", shrinking),
        ("34.70,69.40,104.10", shrinking),
        ("100%,50%", [0.0, 0.0, 173.5, 347.0, 520.5]),
        // Firms charge whole cents: 33.3% off $347 is $231.449.
        ("33.3%", [231.45, 231.45, 462.9, 694.35, 925.8]),
        // More entries than the fast engine holds.
        (long.as_str(), every_month),
    ];
    for (coupon, totals) in cases {
        plan.fees.coupon = (!coupon.is_empty()).then(|| coupon.parse().unwrap());
        for (days, total) in [1, 21, 22, 43, 64].into_iter().zip(totals) {
            for billing in [Billing::Monthly, Billing::Once] {
                let mut never = plan.clone();
                never.fees.billing = billing;
                (never.phases[0].floor.dd, never.phases[0].gate.target) = (1e7, 1e7);
                quits.pol.eval_give_up_days = days;
                let expected = if billing == Billing::Once {
                    totals[0]
                } else {
                    total
                };
                for engine in ENGINES {
                    let r = run_engine(engine, &never, &quits, opts(20, 1, 5)).results;
                    assert!(
                        (r.fees_per_purchase - expected).abs() < 1e-9,
                        "{engine}: {coupon} {billing:?} {days} days: {} instead of {expected}",
                        r.fees_per_purchase
                    );
                }
            }
        }
        // A list price below the recorded price leaves something out and is not used.
        let mut addon = plan.fees.clone();
        (addon.eval, addon.list) = (347.0, Some(200.0));
        let first = if coupon.is_empty() { 347.0 } else { totals[0] };
        assert_eq!(addon.eval_bill(0), first, "{coupon}");
        // An account without an evaluation is bought once, whatever the billing says.
        let mut instant = funded_plan();
        instant.fees.clone_from(&plan.fees);
        instant.fees.billing = Billing::Monthly;
        let (_, rec) = ledger(&instant, &script("10"), 1);
        assert!((rec.fees - totals[0] - 87.0).abs() < 1e-9, "{coupon}");
        // The activation and the monthly fee of the funded account are not reduced.
        plan.fees.billing = Billing::Monthly;
        let (_, rec) = ledger(&plan, &script("1000,50"), 1);
        assert!(rec.passed);
        assert!(
            (rec.fees - totals[0] - 247.0 - 87.0).abs() < 1e-9,
            "{coupon}"
        );
    }
}

/// A price never changes how an account trades: only the fees and what depends on them move.
#[test]
fn a_coupon_changes_only_the_price() {
    let mut ev = plain_phase(PhaseKind::Eval);
    (ev.floor.dd, ev.gate.target) = (3_000.0, 3_000.0);
    let mut plan = plan_of(vec![ev, plain_phase(PhaseKind::Funded)]);
    (plan.fees.eval, plan.fees.billing) = (347.0, Billing::Monthly);
    let run = |plan: &Plan, engine| {
        run_engine(engine, plan, &coin_strategy(), opts(4_000, 7, 60)).results
    };
    for engine in ENGINES {
        let full = run(&plan, engine);
        let mut cheap = plan.clone();
        cheap.set_rule("fee.coupon", "90%").unwrap();
        let cheap = run(&cheap, engine);
        assert_eq!(
            (cheap.pass_rate, cheap.gross_per_purchase, cheap.p_paid),
            (full.pass_rate, full.gross_per_purchase, full.p_paid),
            "{engine}"
        );
        assert!(full.fees_per_purchase > 347.0, "{engine}: some renew");
        assert!(
            (cheap.fees_per_purchase - 0.1 * full.fees_per_purchase).abs() < 1e-9,
            "{engine}"
        );
        assert!(
            (cheap.ev - full.ev - 0.9 * full.fees_per_purchase).abs() < 1e-9,
            "{engine}"
        );
    }
}

#[test]
fn split_tiers_apply_to_cumulative_withdrawals() {
    let mut plan = funded_plan();
    let pay = &mut plan.phases[0].pay;
    pay.split_tiers = vec![
        SplitTier {
            up_to: Some(150.0),
            share: 1.0,
        },
        SplitTier {
            up_to: Some(300.0),
            share: 0.9,
        },
        SplitTier {
            up_to: None,
            share: 0.8,
        },
    ];
    pay.fee = 5.0;
    pay.fee_pct = 0.1;
    let (rows, rec) = ledger(&plan, &script("100,100,200"), 3);
    // $100 at 100%; $50 at 100% + $50 at 90%; $100 at 90% + $100 at 80%.
    let expected: Vec<f64> = [100.0, 95.0, 170.0].iter().map(|v| v * 0.9 - 5.0).collect();
    let got = payouts(&rows);
    assert_eq!(got.len(), 3);
    for ((_, net), want) in got.iter().zip(&expected) {
        assert!((net - want).abs() < EPS, "{net} vs {want}");
    }
    assert_eq!(rec.gross, 400.0);
}

#[test]
fn split_above_a_level_or_a_size() {
    let mut plan = funded_plan();
    plan.phases[0].pay.split = 0.5;
    plan.phases[0].pay.split_above = 0.8;
    plan.phases[0].pay.split_above_level = 250.0;
    // Balance 400: the top $150 pays 80%, the other $250 pays 50%.
    let (rows, _) = ledger(&plan, &script("400"), 1);
    assert_eq!(payouts(&rows), [(1, 245.0)]);

    plan.phases[0].pay.split_above_level = 0.0;
    plan.phases[0].pay.split_above_size = 300.0;
    let (rows, _) = ledger(&plan, &script("299,300"), 2);
    assert_eq!(payouts(&rows), [(1, 149.5), (2, 240.0)]);
}

/// The higher split applies to the whole payout, so a rounding error in the last digit must not
/// decide it: 29% of $100 is 28.999999999999996 in floating point.
#[test]
fn split_above_a_size_ignores_rounding() {
    let mut plan = funded_plan();
    let pay = &mut plan.phases[0].pay;
    (pay.split, pay.split_above, pay.min) = (0.8, 0.9, 1.0);
    for percent in 1..=99 {
        for engine in ENGINES {
            let pay = &mut plan.phases[0].pay;
            pay.frac = f64::from(percent) / 100.0;
            pay.split_above_size = f64::from(percent);
            // One fair trade: the winners hold $100 and withdraw `percent` dollars.
            let r = run_engine(engine, &plan, &coin_strategy(), opts(20, 3, 1)).results;
            assert!(r.gross_per_purchase > 0.0);
            let share = r.net_payout_per_purchase / r.gross_per_purchase;
            assert!((share - 0.9).abs() < EPS, "{engine} {percent}%: {share}");
            // One cent short still earns the lower share.
            plan.phases[0].pay.split_above_size += 0.01;
            let r = run_engine(engine, &plan, &coin_strategy(), opts(20, 3, 1)).results;
            let share = r.net_payout_per_purchase / r.gross_per_purchase;
            assert!((share - 0.8).abs() < EPS, "{engine} {percent}%: {share}");
        }
    }
    // Ten days of $200.10 add up to 2000.9999999999995.
    let pay = &mut plan.phases[0].pay;
    (pay.frac, pay.min_days, pay.split_above_size) = (1.0, 10, 2_001.0);
    let (rows, _) = ledger(&plan, &script(&["200.1"; 10].join(",")), 10);
    let net = payouts(&rows);
    assert_eq!(net.len(), 1);
    assert!((net[0].1 - 0.9 * 2_001.0).abs() < 1e-6, "{net:?}");
}

#[test]
fn caps_by_payout_number_repeat_the_last_entry() {
    let mut plan = funded_plan();
    plan.phases[0].pay.max = CapList(vec![Some(100.0), Some(250.0)]);
    let (rows, rec) = ledger(&plan, &script("1000,0,0,0,0"), 5);
    assert_eq!(
        payouts(&rows),
        [(1, 100.0), (2, 250.0), (3, 250.0), (4, 250.0), (5, 150.0)]
    );
    assert_eq!((rec.gross, rec.x_end), (1_000.0, 0.0));

    // `none` in the middle of a list means no cap for that payout.
    plan.phases[0].pay.max = CapList(vec![Some(100.0), None]);
    let (rows, _) = ledger(&plan, &script("1000,0"), 2);
    assert_eq!(payouts(&rows), [(1, 100.0), (2, 900.0)]);
}

#[test]
fn buffer_lifetime_cap_and_new_profit_share_limit_the_amount() {
    let mut plan = funded_plan();
    plan.phases[0].pay.buffer = 200.0;
    let (rows, _) = ledger(&plan, &script("250,100"), 2);
    assert_eq!(
        payouts(&rows),
        [(2, 150.0)],
        "$50 above the buffer is below the minimum"
    );
    plan.phases[0].pay.buffer_withdrawable = true;
    let (rows, _) = ledger(&plan, &script("150,100"), 2);
    assert_eq!(payouts(&rows), [(2, 250.0)]);

    let mut plan = funded_plan();
    plan.phases[0].pay.lifetime_cap = 250.0;
    let (rows, rec) = ledger(&plan, &script("150,150,150"), 3);
    assert_eq!(payouts(&rows), [(1, 150.0), (2, 100.0)]);
    assert_eq!(rec.x_end, 200.0);

    // From the second payout on, new profit must be at least half of the amount.
    let mut plan = funded_plan();
    plan.phases[0].pay.max = CapList::one(Some(400.0));
    plan.phases[0].pay.new_profit_share = 0.5;
    let (rows, _) = ledger(&plan, &script("1000,100,300"), 3);
    assert_eq!(payouts(&rows), [(1, 400.0), (2, 200.0), (3, 400.0)]);
}

#[test]
fn consistency_scopes_use_different_best_days_and_bases() {
    let mut plan = funded_plan();
    plan.phases[0].pay.consistency = NumList(vec![0.5]);
    let run = |plan: &Plan, days: &str| {
        let n = days.split(',').count() as i64;
        payouts(&ledger(plan, &script(days), n).0)
    };
    // Cycle: day one is 100% of profit. After day two it is 60%, after day three 50%.
    assert_eq!(run(&plan, "300,200,100"), [(3, 600.0)]);
    // The window restarts after a payout: 200 of 400.
    assert_eq!(run(&plan, "300,300,200,200"), [(2, 600.0), (4, 400.0)]);
    // Perpetual: the old $300 day still counts against the new window.
    plan.phases[0].pay.cons_scope = ConsScope::Perpetual;
    assert_eq!(run(&plan, "300,300,200,200,200"), [(2, 600.0), (5, 600.0)]);
    // Gross: the $300 day is measured against balance plus withdrawals.
    plan.phases[0].pay.cons_scope = ConsScope::Gross;
    assert_eq!(
        run(&plan, "300,300,200,200"),
        [(2, 600.0), (3, 200.0), (4, 200.0)]
    );
}

#[test]
fn winning_days_with_a_zero_threshold_count_every_traded_day() {
    let mut plan = funded_plan();
    plan.phases[0].pay.win_days = 1;
    plan.phases[0].pay.max = CapList::one(Some(100.0));
    let (rows, _) = ledger(&plan, &script("200,0"), 2);
    assert_eq!(payouts(&rows).len(), 2);
    plan.phases[0].pay.win_day_min = 0.01;
    let (rows, _) = ledger(&plan, &script("200,0"), 2);
    assert_eq!(payouts(&rows).len(), 1);
}

#[test]
fn a_payout_raises_the_floor_and_graduation_ends_the_account() {
    let mut plan = funded_plan();
    plan.phases[0].pay.max = CapList::one(Some(100.0));
    plan.phases[0].pay.floor_after = Some(0.0);
    let (rows, rec) = ledger(&plan, &script("250,-150"), 5);
    assert_eq!((rows[0].f, rows[0].x), (0.0, 150.0));
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Breach, 2));

    plan.phases[0].pay.max_count = 2;
    let (_, rec) = ledger(&plan, &script("250,50,50"), 5);
    assert_eq!((rec.reason, rec.payouts), (EndReason::Graduated, 2));
}

#[test]
fn profit_cap_forfeits_the_excess_at_day_end() {
    let mut plan = funded_plan();
    plan.phases[0].floor.dd = 500.0;
    plan.phases[0].daily.day_profit_cap = 100.0;
    let (_, rec) = ledger(&plan, &script("1000"), 1);
    assert_eq!((rec.gross, rec.forfeit_funded), (100.0, 900.0));

    // The intraday peak keeps the forfeited $1000, so the account ends day one below its own
    // floor of $500 and fails on the first check of day two (documented on `DailyRule`).
    plan.phases[0].floor.ref_kind = DdRef::Intraday;
    let (rows, rec) = ledger(&plan, &script("1000,0"), 2);
    assert_eq!(
        (rows[0].x, rows[0].f, rows[0].event.as_str()),
        (100.0, 500.0, "")
    );
    assert_eq!((rec.reason, rec.t_funded), (EndReason::Breach, 2));
}

#[test]
fn end_of_day_breach_ignores_intraday_lows() {
    let mut plan = funded_plan();
    let play = |plan: &Plan, low: f64, close: f64| {
        run_path(
            plan,
            &cfg(1),
            None,
            |ctx| {
                if !ctx.step(low, false) {
                    ctx.step(close, true);
                }
            },
            |a, _| {
                if a.entries == 0 {
                    EntryDecision::Trade(1.0)
                } else {
                    EntryDecision::StopDay
                }
            },
            |_, _| false,
        )
        .reason
    };
    assert_eq!(play(&plan, -100.0, 50.0), EndReason::Breach);
    plan.phases[0].floor.breach = BreachTiming::Eod;
    assert_eq!(play(&plan, -100.0, 50.0), EndReason::Horizon);
    assert_eq!(play(&plan, -100.0, -100.0), EndReason::Breach);
}

#[test]
fn entry_costs_breach_before_the_first_step() {
    let mut s = script("500");
    s.cost_rt = 60.0;
    s.slip_ticks = 20.0;
    let (_, rec) = ledger(&funded_plan(), &s, 3);
    assert_eq!(
        (rec.reason, rec.x_end, rec.cost_funded),
        (EndReason::Breach, -100.0, 100.0)
    );
    s.cost_rt = 59.0;
    let (_, rec) = ledger(&funded_plan(), &s, 1);
    assert_eq!((rec.reason, rec.gross), (EndReason::Horizon, 401.0));
}

#[test]
fn evaluation_gates_on_scripted_days() {
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.floor.dd = 1_000.0;
    ev.gate.target = 300.0;
    let run = |ev: &Phase, days: &str| {
        let plan = plan_of(vec![ev.clone(), plain_phase(PhaseKind::Funded)]);
        ledger(&plan, &script(days), 1).1
    };
    // Calendar limits: one day is one trading day, 7 calendar days are 5.
    for (max_days, t) in [(1, 1), (2, 1), (3, 2), (7, 5)] {
        ev.gate.max_days = max_days;
        let rec = run(&ev, &["10"; 10].join(","));
        assert_eq!(
            (rec.reason, rec.t_eval),
            (EndReason::Timeout, t),
            "max_days {max_days}"
        );
    }
    // The target reached on the last allowed day still passes.
    ev.gate.max_days = 1;
    assert!(run(&ev, "300").passed);
    ev.gate.max_days = 0;

    ev.gate.consistency = 0.5;
    assert_eq!(run(&ev, "200,100,99,1,5").t_eval, 4, "200 is half of 400");
    ev.gate.cons_action = propfirm_simulator::ConsAction::Fail;
    let rec = run(&ev, "150,151,10");
    assert_eq!((rec.reason, rec.t_eval), (EndReason::Blocked, 2));
}

#[test]
fn coasting_position_is_never_rounded_to_zero() {
    // Three micros per mini: the default token size of 0.1 contracts would round to nothing,
    // and an account at its target could never complete its minimum days.
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.gate.target = 100.0;
    ev.gate.min_days = 3;
    ev.sizing.micro_ratio = 3.0;
    let plan = plan_of(vec![ev, plain_phase(PhaseKind::Funded)]);
    let (rows, rec) = ledger(&plan, &script("120,3,3,0"), 1);
    assert!(rec.passed);
    assert_eq!(rec.t_eval, 3);
    assert!(
        (rows[1].x - 121.0).abs() < EPS,
        "a third of a contract earned $1"
    );
}

#[test]
fn scaling_ladders_and_overrides_limit_the_position() {
    let mut plan = funded_plan();
    plan.phases[0].floor.dd = 5_000.0;
    plan.phases[0].pay.min_days = 100;
    plan.phases[0].sizing.rows = vec![
        ScalingRow {
            profit: 0.0,
            minis: 1.0,
        },
        ScalingRow {
            profit: 500.0,
            minis: 2.0,
        },
    ];
    let mut s = script("499,1,100,-200");
    s.pol.contracts = 3.0;
    let x: Vec<f64> = ledger(&plan, &s, 4).0.iter().map(|r| r.x).collect();
    assert_eq!(x, [499.0, 500.0, 700.0, 300.0]);

    s.scaling_override = ScalingOverride::HardCap {
        max_contracts: 0.55,
    };
    let x: Vec<f64> = ledger(&plan, &s, 2).0.iter().map(|r| r.x).collect();
    assert_eq!(x, [249.5, 250.0], "0.55 minis are 5 micros");
}

#[test]
fn trade_free_payout_waits_for_one_idle_day() {
    let base = script("600,0,50,600,0");
    let strategy = TradeFreePayoutStrategy {
        inner: base.clone(),
        enabled: true,
    };
    let mut plan = funded_plan();
    let (rows, rec) = trace_path_with(&plan, &strategy, &base.mdl, opts(1, 1, 5), 0);
    assert_eq!(
        rows.iter().map(|r| r.k).collect::<Vec<_>>(),
        [0, 1, 1, 1, 2]
    );
    assert_eq!((rec.gross, rec.x_end), (1_250.0, 0.0));

    // An idle day that does not lead to a payout must not stop the account from trading.
    plan.phases[0].pay.max_count = 1;
    plan.phases[0].pay.cycle_days = 7.0;
    let (rows, rec) = trace_path_with(&plan, &strategy, &base.mdl, opts(1, 1, 5), 0);
    assert!(rows.iter().filter(|r| r.d != 0.0).count() >= 2, "{rows:?}");
    assert_eq!(rec.payouts, 0);
}
