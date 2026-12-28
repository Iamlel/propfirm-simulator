//! The ways real firms word their drawdown, limits and deadlines, each worked through by hand.
//!
//! Firms differ, so none of these variants is "the" right rule. Every one has to be reachable
//! through the plan, and the simulator must follow whichever the plan asks for.

mod common;

use common::{ENGINES, coin_strategy, eval_plan, opts, plain_phase, plan_of, run_engine, script};
use propfirm_simulator::core::account::run_path;
use propfirm_simulator::{
    BreachTiming, ConsAction, ConsBase, DdRef, DllAction, EndReason, EntryDecision,
    ExecutionConfig, PathRecord, PhaseKind, Plan, TraceRow, trace_path,
};

/// Trades one position per day through the given marks, in dollars from the day's open. The
/// last mark of a day is its close.
fn walk(plan: &Plan, days: &[&[f64]]) -> (Vec<TraceRow>, PathRecord) {
    let mut rows = Vec::new();
    let mut day = 0;
    let cfg = ExecutionConfig {
        max_days: 1_000,
        tick_value: 1.0,
        ..Default::default()
    };
    let rec = run_path(
        plan,
        &cfg,
        Some(&mut rows),
        |ctx| {
            let marks = days[ctx.account.rt.day_idx];
            for (i, mark) in marks.iter().enumerate() {
                if ctx.step(*mark, i + 1 == marks.len()) {
                    return;
                }
            }
        },
        |a, _| {
            day = a.rt.day_idx;
            if day >= days.len() {
                EntryDecision::EndPath
            } else if a.entries == 0 {
                EntryDecision::Trade(1.0)
            } else {
                EntryDecision::StopDay
            }
        },
        |_, _| true,
    );
    (rows, rec)
}

/// Funded account without payouts, so that only the drawdown matters.
fn funded(dd: f64, trail: DdRef, lock: Option<f64>) -> Plan {
    let mut ph = plain_phase(PhaseKind::Funded);
    ph.floor.dd = dd;
    ph.floor.ref_kind = trail;
    ph.floor.cap = lock;
    ph.pay.min_days = 1_000_000;
    plan_of(vec![ph])
}

fn floors(rows: &[TraceRow]) -> Vec<f64> {
    rows.iter().map(|r| r.f).collect()
}

/// "The floor starts at -dd and locks at $0", "stops at start + $100",
/// "stops at start + $2,100", "never stops trailing in simulation".
#[test]
fn the_trailing_floor_stops_where_the_plan_says() {
    let gains: &[&[f64]] = &[&[900.0], &[900.0], &[900.0], &[900.0], &[900.0]];
    for (lock, expected) in [
        (Some(0.0), [-1_100.0, -200.0, 0.0, 0.0, 0.0]),
        (Some(100.0), [-1_100.0, -200.0, 100.0, 100.0, 100.0]),
        (Some(2_100.0), [-1_100.0, -200.0, 700.0, 1_600.0, 2_100.0]),
        (None, [-1_100.0, -200.0, 700.0, 1_600.0, 2_500.0]),
    ] {
        for trail in [DdRef::Eod, DdRef::Intraday] {
            let (rows, rec) = walk(&funded(2_000.0, trail, lock), gains);
            assert_eq!(floors(&rows), expected, "{trail:?} {lock:?}");
            assert_eq!(rec.reason, EndReason::Horizon);
        }
    }
    // After $4,500 of gains a $4,300 loss leaves $200. Only a floor that locked low survives.
    let crash: &[&[f64]] = &[
        &[900.0],
        &[900.0],
        &[900.0],
        &[900.0],
        &[900.0],
        &[-4_300.0],
    ];
    for (lock, survives) in [
        (Some(0.0), true),
        (Some(100.0), true),
        (Some(2_100.0), false),
        (None, false),
    ] {
        let (_, rec) = walk(&funded(2_000.0, DdRef::Eod, lock), crash);
        assert_eq!(rec.reason == EndReason::Horizon, survives, "{lock:?}");
    }
}

/// "In the evaluation it keeps trailing; in the funded account it stops once it
/// reaches start + $100." The same gains lock one phase and not the other.
#[test]
fn evaluation_and_funded_account_have_their_own_lock() {
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.floor.dd = 2_000.0;
    ev.floor.ref_kind = DdRef::Intraday;
    ev.floor.cap = None;
    ev.gate.target = 3_000.0;
    let mut fu = plain_phase(PhaseKind::Funded);
    fu.floor = ev.floor;
    fu.floor.cap = Some(100.0);
    fu.pay.min_days = 1_000_000;
    let plan = plan_of(vec![ev, fu]);

    // Evaluation: a peak of 2,900 puts the floor at 900, so falling back to 900 fails.
    let (rows, rec) = walk(&plan, &[&[2_900.0, 1_500.0], &[-600.0]]);
    assert_eq!(rows[0].f, 900.0);
    assert_eq!((rec.reason, rec.passed), (EndReason::Breach, false));
    // Funded: the same peak leaves the floor at 100. The balance starts again from zero.
    let (rows, rec) = walk(
        &plan,
        &[&[3_000.0], &[2_900.0, 1_500.0], &[-600.0], &[-799.0]],
    );
    assert_eq!(floors(&rows)[1..], [100.0, 100.0, 100.0]);
    assert_eq!(
        (rec.reason, rec.passed, rec.x_end),
        (EndReason::Horizon, true, 101.0)
    );
    let (_, rec) = walk(
        &plan,
        &[&[3_000.0], &[2_900.0, 1_500.0], &[-600.0], &[-800.0]],
    );
    assert_eq!((rec.reason, rec.passed), (EndReason::Breach, true));
}

/// "The floor follows the peak balance including unrealized gains" against "the floor moves only
/// at the end of the day".
#[test]
fn open_profit_moves_an_intraday_floor_only() {
    let day: &[&[f64]] = &[&[1_500.0, 200.0]];
    for (trail, floor) in [
        (DdRef::Intraday, -500.0),
        (DdRef::Eod, -1_800.0),
        (DdRef::Static, -2_000.0),
    ] {
        let (rows, _) = walk(&funded(2_000.0, trail, None), day);
        assert_eq!(floors(&rows), [floor], "{trail:?}");
    }
}

/// "Your balance hits it at any point during the trading day, including on unrealized
/// P&L" against "breaches are tested at the close".
#[test]
fn a_dip_below_the_floor_counts_in_real_time_or_at_the_close() {
    let dip: &[&[f64]] = &[&[-2_000.0, 300.0]];
    let mut plan = funded(2_000.0, DdRef::Eod, Some(0.0));
    assert_eq!(walk(&plan, dip).1.reason, EndReason::Breach);
    plan.phases[0].floor.breach = BreachTiming::Eod;
    let (_, rec) = walk(&plan, dip);
    assert_eq!((rec.reason, rec.x_end), (EndReason::Horizon, 300.0));
}

/// "Pauses trading for the day" against "fails the account immediately".
#[test]
fn a_daily_loss_limit_pauses_or_fails_the_account() {
    let days: &[&[f64]] = &[&[-1_000.0, 500.0], &[400.0]];
    let mut plan = funded(2_000.0, DdRef::Eod, Some(0.0));
    plan.phases[0].daily.dll = 1_000.0;
    let (_, rec) = walk(&plan, days);
    assert_eq!((rec.reason, rec.x_end), (EndReason::Horizon, -600.0));
    plan.phases[0].daily.action = DllAction::Hard;
    assert_eq!(walk(&plan, days).1.reason, EndReason::Breach);
}

/// "After the first payout the floor moves to start + $100" against "a payout does not
/// move or lock the floor".
#[test]
fn a_payout_moves_the_floor_or_leaves_it() {
    for (after, floor) in [(Some(100.0), 100.0), (Some(0.0), 0.0), (None, -500.0)] {
        let mut ph = plain_phase(PhaseKind::Funded);
        ph.floor.dd = 2_000.0;
        ph.floor.ref_kind = DdRef::Eod;
        ph.floor.cap = Some(100.0);
        ph.pay.min = 500.0;
        ph.pay.max = propfirm_simulator::CapList(vec![Some(500.0)]);
        ph.pay.floor_after = after;
        let (rows, rec) = walk(&plan_of(vec![ph]), &[&[1_500.0]]);
        assert_eq!((rec.payouts, rec.gross, rec.x_end), (1, 500.0, 1_000.0));
        assert_eq!(floors(&rows), [floor], "{after:?}");
    }
}

/// "40% x profit target is the daily profit threshold; a larger best day raises the target (best
/// day / 0.40) rather than failing the evaluation", "keep trading until your largest day is back
/// within 40% of total profit", and "a day above the threshold ends the evaluation".
///
/// The first two are the same rule in other words.
#[test]
fn a_large_day_raises_the_target_or_ends_the_evaluation() {
    let evaluation = |base: ConsBase, action: ConsAction| {
        let mut ev = plain_phase(PhaseKind::Eval);
        ev.floor.dd = 1_500.0;
        ev.gate.target = 2_500.0;
        ev.gate.min_days = 3;
        ev.gate.consistency = 0.4;
        ev.gate.cons_base = base;
        ev.gate.cons_action = action;
        plan_of(vec![ev, plain_phase(PhaseKind::Funded)])
    };
    // 40% of $2,500 is $1,000 a day. $1,500 on day one asks for 1,500 / 0.4 = $3,750.
    let large: &[&[f64]] = &[&[1_500.0], &[900.0], &[900.0], &[449.0], &[1.0], &[0.0]];
    // $1,000 is still allowed, so $2,500 is enough.
    let allowed: &[&[f64]] = &[&[1_000.0], &[800.0], &[700.0], &[0.0]];
    for base in [ConsBase::Target, ConsBase::Total] {
        let extend = evaluation(base, ConsAction::Extend);
        for (days, passes_on) in [(large, 5), (allowed, 3)] {
            let (_, rec) = walk(&extend, days);
            assert_eq!((rec.passed, rec.t_eval), (true, passes_on), "{base:?}");
        }
        let fail = evaluation(base, ConsAction::Fail);
        let (_, rec) = walk(&fail, large);
        assert_eq!(
            (rec.reason, rec.t_eval),
            (EndReason::Blocked, 1),
            "{base:?}"
        );
        let (_, rec) = walk(&fail, allowed);
        assert_eq!((rec.passed, rec.t_eval), (true, 3), "{base:?}");
    }
}

/// The same rule in every engine: the wording changes nothing, the consequence does.
#[test]
fn every_engine_applies_the_raised_target() {
    let run = |engine: &str, base: ConsBase, action: ConsAction| {
        let mut plan = eval_plan();
        plan.phases[0].floor.dd = 300.0;
        plan.phases[0].gate.target = 300.0;
        plan.phases[0].gate.consistency = 0.5;
        plan.phases[0].gate.cons_base = base;
        plan.phases[0].gate.cons_action = action;
        let mut s = coin_strategy();
        s.pol.contracts = 3.0;
        run_engine(engine, &plan, &s, opts(2_000, 7, 1)).results
    };
    for engine in ENGINES {
        // Days of +-$300, drawdown and target $300, no day above half of the profit. The first
        // win asks for $600. With p the chance from $0 and q from $300: p = q / 2 and
        // q = 1/2 + p / 2, so p = 1/3.
        let total = run(engine, ConsBase::Total, ConsAction::Extend);
        let target = run(engine, ConsBase::Target, ConsAction::Extend);
        assert_eq!(total.pass_rate, target.pass_rate, "{engine}");
        assert_eq!(total.ev, target.ev, "{engine}");
        let exact: f64 = 1.0 / 3.0;
        let se = (exact * (1.0 - exact) / 2_000.0).sqrt();
        assert!(
            (target.pass_rate - exact).abs() < 5.0 * se,
            "{engine}: {} vs {exact}",
            target.pass_rate
        );
        let fail = run(engine, ConsBase::Target, ConsAction::Fail);
        assert_eq!(fail.pass_rate, 0.0, "{engine}");
        assert!((fail.frac_blocked - 0.5).abs() < 0.06, "{engine}");
    }
}

/// "30 days to pass" counts calendar days: 21 trading days, not 30 and never unlimited.
#[test]
fn a_deadline_in_calendar_days_leaves_five_trading_days_a_week() {
    for (calendar, trading) in [(1, 1), (7, 5), (14, 10), (30, 21), (90, 64)] {
        let mut plan = eval_plan();
        plan.phases[0].gate.max_days = calendar;
        let (rows, rec) = trace_path(&plan, &script(&["0"; 200].join(",")), opts(1, 1, 5));
        assert_eq!(
            (rec.reason, rows.len()),
            (EndReason::Timeout, trading),
            "{calendar} days"
        );
    }
}

/// Rules that a firm does not publish can be tried both ways without editing its file.
#[test]
fn single_rules_can_be_replaced() {
    let base = funded(2_000.0, DdRef::Intraday, None);
    let mut plan = base.clone();
    plan.set_rule("phase1.floor_cap", "100").unwrap();
    assert_eq!(plan, funded(2_000.0, DdRef::Intraday, Some(100.0)));
    plan.set_rule("phase1.floor_cap", "none").unwrap();
    assert_eq!(plan, base);
    for (key, value) in [
        ("phase1.dd_ref", "eod"),
        ("phase1.breach", "eod"),
        ("phase1.dll", "1000"),
        ("phase1.dll_action", "hard"),
        ("phase1.payout.floor_after", "100"),
        ("phase1.payout.max", "2000,3000"),
        ("fee.eval", "49"),
        ("id", "what-if"),
    ] {
        let before = plan.clone();
        plan.set_rule(key, value)
            .unwrap_or_else(|e| panic!("{key}: {e}"));
        assert_ne!(plan, before, "{key} had no effect");
        let line = format!("{} = {value}", key.trim_start_matches("phase1."));
        assert!(
            plan.to_plan_text().lines().any(|l| l == line),
            "{line}\n{}",
            plan.to_plan_text()
        );
    }
    let good = plan.clone();
    for (key, value) in [
        ("phase1.floor_cap", "abc"),
        ("phase1.dd", "-5"),
        ("phase1.nope", "1"),
        ("phase1.kind", "eval"),
        ("phase0.dd", "1"),
        ("phase2.dd", "1"),
        ("phase1", "1"),
        ("phases", "2"),
        ("complete", "1"),
        ("payout.max", "1"),
        ("", ""),
    ] {
        assert!(
            plan.set_rule(key, value).is_err(),
            "{key}={value} was accepted"
        );
        assert_eq!(plan, good, "{key} changed the plan although it failed");
    }
    let mut ev = eval_plan();
    assert!(ev.set_rule("phase1.payout.max", "5").is_err());
}
