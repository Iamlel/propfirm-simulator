//! The ways real firms word their drawdown, limits and deadlines, each worked through by hand.
//!
//! Firms differ, so none of these variants is "the" right rule. Every one has to be reachable
//! through the plan, and the simulator must follow whichever the plan asks for.

mod common;

use common::{
    ENGINES, coin_strategy, eval_plan, funded_plan, opts, plain_phase, plan_of, run_engine, script,
    strategy,
};
use propfirm_simulator::core::account::{run_path, run_path_with};
use propfirm_simulator::mc::stats::net_stats;
use propfirm_simulator::{
    BreachTiming, ConsAction, ConsBase, DdRef, DllAction, EndReason, EntryDecision,
    ExecutionConfig, PathHooks, PathRecord, PayoutQuote, Phase, PhaseKind, Plan, SimOptions,
    TraceRow, TradeContext, run_single_path, simulate, simulate_raw, sweep_honor, trace_path,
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

/// Gains $100 on every day and asks for every payout. The firm honors them by the given draws.
struct Requests<'a> {
    days: usize,
    draws: std::slice::Iter<'a, f64>,
}

impl PathHooks for Requests<'_> {
    fn decide_entry(&mut self, a: &propfirm_simulator::Account, _: &Phase) -> EntryDecision {
        match a.entries {
            _ if a.rt.day_idx >= self.days => EntryDecision::EndPath,
            0 => EntryDecision::Trade(1.0),
            _ => EntryDecision::StopDay,
        }
    }
    fn play_trade(&mut self, ctx: &mut TradeContext<'_>) {
        ctx.step(100.0, true);
    }
    fn accept_payout(&mut self, _: &propfirm_simulator::Account, _: &PayoutQuote) -> bool {
        true
    }
    fn honor_draw(&mut self) -> f64 {
        *self.draws.next().expect("no draw was expected")
    }
}

/// "Payout denied": the firm closes the account. A payout needs two days here and takes the whole
/// balance, so there is a request every other day.
#[test]
fn a_denied_payout_ends_the_account() {
    let play = |honor: &str, draws: &[f64]| {
        let mut plan = funded_plan();
        plan.set_rule("phase1.payout.min_days", "2").unwrap();
        plan.set_rule("phase1.payout.honor_prob", honor).unwrap();
        let cfg = ExecutionConfig {
            max_days: 1_000,
            tick_value: 1.0,
            ..Default::default()
        };
        let run = |plan: &Plan| {
            let mut hooks = Requests {
                days: 6,
                draws: draws.iter(),
            };
            let mut rows = Vec::new();
            let rec = run_path_with(plan, &cfg, Some(&mut rows), &mut hooks);
            assert_eq!(hooks.draws.len(), 0, "every draw is used");
            let events: Vec<String> = (rows.iter())
                .filter(|r| !r.event.is_empty())
                .map(|r| format!("{} {}", r.day, r.event))
                .collect();
            let sums = (rec.payouts, rec.gross, rec.x_end, rec.t_funded);
            (events, rec.reason, sums)
        };
        let outcome = run(&plan);
        // A ban concerns the next purchase, not this one.
        plan.set_rule("phase1.payout.denial_bans", "1").unwrap();
        assert_eq!(run(&plan), outcome);
        outcome
    };
    // 0.79 is below 0.8 and pays $200 on day 2. 0.8 is not, so day 4 brings no money.
    let (events, reason, sums) = play("0.8", &[0.79, 0.8]);
    assert_eq!(events, ["2 payout 200", "4 denied"]);
    assert_eq!((reason, sums), (EndReason::Denied, (1, 200.0, 200.0, 4)));
    // Nothing is left to chance at 0 and 1.
    let (events, reason, _) = play("1", &[]);
    assert_eq!(events, ["2 payout 200", "4 payout 200", "6 payout 200"]);
    assert_eq!(reason, EndReason::Horizon);
    let (events, reason, sums) = play("0", &[]);
    assert_eq!(events, ["2 denied"]);
    assert_eq!((reason, sums), (EndReason::Denied, (0, 0.0, 200.0, 2)));
}

/// Every account asks once for $100 and gets it with probability 0.8. A trader who buys three
/// accounts earns 3 * $80. With bans, the second one is bought with probability 0.8 and the third
/// one with 0.64: that is 2.44 accounts, $195.20, and a ban for 1 - 0.8^3 of the traders.
#[test]
fn a_ban_ends_the_purchases_of_a_trader() {
    let mut plan = funded_plan();
    plan.phases[0].pay.honor_prob = 0.8;
    let day = script("100");
    let run = |plan: &Plan, paths: usize, seed: i64, accounts: i64| {
        let o = SimOptions {
            accounts,
            ..opts(paths, common::seed(seed), 10)
        };
        simulate(plan, &day, o).results
    };
    let close = |seen: f64, exact: f64, tol: f64| {
        assert!((seen - exact).abs() < tol, "{seen} instead of {exact}");
    };
    let retry = run(&plan, 100_000, 3, 3);
    assert_eq!((retry.accounts_per_trader, retry.p_banned), (3.0, 0.0));
    close(retry.ev_per_trader, 240.0, 2.0);
    close(retry.ev_per_trader_se, 3.0 * retry.ev_se, 1e-9);
    plan.phases[0].pay.denial_bans = true;
    let ban = run(&plan, 100_000, 3, 3);
    // Whoever adds up paths without `simulate` can set the figures per trader as well.
    let out = simulate(&plan, &day, opts(5_000, 3, 10));
    let mut nets = out.nets.clone();
    let (paths, ns) = (nets.len(), net_stats(&mut nets));
    let own = propfirm_simulator::Results::from_summary(
        &plan.id,
        &day.name,
        paths,
        3,
        plan.complete,
        &plan.assumed,
        &out.summary,
        &ns,
    );
    assert_eq!((own.accounts, own.p_banned), (1, 0.0));
    let own = own.with_trader(&out.summary, out.results.accounts, true);
    close(
        own.accounts_per_trader,
        out.results.accounts_per_trader,
        1e-12,
    );
    close(own.p_banned, out.results.p_banned, 1e-12);
    close(own.ev_per_trader, out.results.ev_per_trader, 1e-9);
    close(own.ev_per_trader_se, out.results.ev_per_trader_se, 1e-9);
    // One purchase is the same.
    assert_eq!((ban.ev, ban.to_csv_line()), (retry.ev, retry.to_csv_line()));
    close(ban.accounts_per_trader, 2.44, 0.03);
    close(ban.p_banned, 0.488, 0.02);
    close(ban.ev_per_trader, 195.2, 3.5);
    let one = run(&plan, 100_000, 3, 1);
    assert_eq!((one.accounts_per_trader, one.ev_per_trader), (1.0, one.ev));
    close(one.ev_per_trader_se, one.ev_se, 1e-9);
    // Exactly one, and not one up to the last digit, for every share of denied payouts.
    for i in 1..200 {
        plan.phases[0].pay.honor_prob = f64::from(i) / 200.0;
        let r = run(&plan, 2_000, 3, 1);
        assert_eq!((r.accounts_per_trader, r.p_banned), (1.0, r.frac_denied));
        assert_eq!((r.ev_per_trader, r.ev_per_trader_se), (r.ev, r.ev_se));
    }
    // If every account is denied, the ban is certain and adds nothing to the standard error.
    plan.phases[0].pay.honor_prob = 1e-12;
    plan.fees.eval = 34.70;
    let r = run(&plan, 100_000, 3, 3);
    assert_eq!((r.paths, r.frac_denied, r.p_banned), (100_000, 1.0, 1.0));
    assert_eq!((r.ev_per_trader, r.ev_per_trader_se), (r.ev, r.ev_se));
    plan.fees.eval = 0.0;
    plan.phases[0].pay.honor_prob = 0.8;
    // Without an end, a trader goes on until the ban, after 1 / 0.2 accounts on average.
    close(
        run(&plan, 100_000, 3, 1_000_000).accounts_per_trader,
        5.0,
        0.1,
    );
    // A firm that never pays bans everybody at once, and one that always pays nobody.
    for (h, bought, banned) in [(0.0, 1.0, 1.0), (1.0, 3.0, 0.0)] {
        plan.phases[0].pay.honor_prob = h;
        let r = run(&plan, 100, 3, 3);
        assert_eq!((r.accounts_per_trader, r.p_banned), (bought, banned));
    }
    // The standard error is the spread between runs.
    plan.phases[0].pay.honor_prob = 0.8;
    let runs: Vec<_> = (0..1_500).map(|i| run(&plan, 1_000, 100 + i, 3)).collect();
    let mean = |f: &dyn Fn(&propfirm_simulator::Results) -> f64| {
        runs.iter().map(f).sum::<f64>() / runs.len() as f64
    };
    let center = mean(&|r| r.ev_per_trader);
    let spread = mean(&|r| (r.ev_per_trader - center).powi(2)).sqrt();
    close(mean(&|r| r.ev_per_trader_se) / spread, 1.0, 0.1);
}

/// The figures per trader are computed from single purchases. Here, traders buy one account after
/// the other until the ban, with fees, an evaluation, and several payouts per account.
#[test]
fn figures_per_trader_match_traders_who_buy_one_account_after_the_other() {
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.gate.target = 100.0;
    let mut plan = plan_of(vec![ev, plain_phase(PhaseKind::Funded)]);
    plan.fees.eval = 10.0;
    plan.phases[1].pay.honor_prob = 0.7;
    plan.phases[1].pay.denial_bans = true;
    let (s, accounts) = (coin_strategy(), 4);
    let o = SimOptions {
        accounts,
        ..opts(100_000, common::seed(11), 20)
    };
    let r = simulate(&plan, &s, o).results;
    let traders = 25_000;
    let (mut bought, mut banned, mut sum, mut sumsq) = (0, 0, 0.0, 0.0);
    for trader in 0..traders {
        let mut profit = 0.0;
        for i in 0..accounts as usize {
            let path = trader * accounts as usize + i;
            let rec = run_single_path(&plan, &s, &s.mdl, common::seed(12) as u64, path, 20, None);
            bought += 1;
            profit += rec.net_total();
            if rec.reason == EndReason::Denied {
                banned += 1;
                break;
            }
        }
        sum += profit;
        sumsq += profit * profit;
    }
    let n = traders as f64;
    let mean = sum / n;
    let se = ((sumsq / n - mean * mean) / n).sqrt();
    let z = (r.ev_per_trader - mean) / se.hypot(r.ev_per_trader_se);
    assert!(z.abs() < 4.5, "{} and {mean}, z = {z}", r.ev_per_trader);
    let (bought, banned) = (f64::from(bought) / n, f64::from(banned) / n);
    assert!((r.accounts_per_trader - bought).abs() < 0.05, "{bought}");
    assert!((r.p_banned - banned).abs() < 0.02, "{banned}");
    assert!(r.p_banned > 0.05 && r.p_banned < 0.95);
}

/// A script always plays the same days, but the firm does not always pay. Three payouts of $100 in a
/// row happen with probabilities 0.8, 0.64 and 0.512.
#[test]
fn a_script_runs_many_paths_when_payouts_are_uncertain() {
    let mut plan = funded_plan();
    let days = script("100,100,100");
    assert_eq!(simulate(&plan, &days, opts(40_000, 1, 10)).results.paths, 1);
    plan.phases[0].pay.honor_prob = 0.8;
    let r = simulate(&plan, &days, opts(40_000, common::seed(1), 10)).results;
    assert_eq!(r.paths, 40_000);
    for (seen, exact) in [
        (r.p_paid, 0.8),
        (r.mean_payouts, 0.8 + 0.64 + 0.512),
        (r.frac_denied, 1.0 - 0.512),
        (r.frac_horizon, 0.512),
        (r.ev / 100.0, 0.8 + 0.64 + 0.512),
    ] {
        assert!((seen - exact).abs() < 0.035, "{seen} instead of {exact}");
    }
    // A trace shows the first of these paths.
    let (_, first) = trace_path(&plan, &days, opts(1, 1, 10));
    assert_eq!(
        first,
        run_single_path(&plan, &days, &days.mdl, 1, 0, 10, None)
    );
}

/// The prices of a path do not depend on `honor_prob`. A more reliable firm therefore never pays less
/// on any path, on either engine.
#[test]
fn sweeping_the_honor_probability_compares_the_same_paths() {
    let probs = [0.0, 0.8, 0.85, 0.9, 1.0];
    let mut plan = funded(300.0, DdRef::Eod, Some(0.0));
    plan.phases[0].pay.min_days = 1;
    let session = strategy(
        "model = session\ntick_value = 1\nvol_ticks_per_sqrt_hour = 60\nsteps = 6\nstop_ticks = 90",
    );
    // More rows than the fast engine holds, so the generic one runs.
    let mut long = plan.clone();
    let row = long.phases[0].sizing.rows[0];
    long.phases[0].sizing.rows = (0..40)
        .map(|i| propfirm_simulator::ScalingRow {
            profit: f64::from(i),
            ..row
        })
        .collect();
    for s in [coin_strategy(), session] {
        let mut means = Vec::new();
        for plan in [&plan, &long] {
            let o: SimOptions = opts(common::paths(40_000), common::seed(5), 40);
            let nets = probs.map(|h| {
                let mut plan = plan.clone();
                plan.phases[0].pay.honor_prob = h;
                simulate_raw(&plan, &s, o).1
            });
            for pair in nets.windows(2) {
                assert!(pair[0].iter().zip(&pair[1]).all(|(a, b)| a <= b));
                assert_ne!(pair[0], pair[1]);
            }
            assert!(nets[0].iter().all(|&net| net == 0.0));
            assert_eq!(nets[4], simulate_raw(plan, &s, o).1);
            let points = sweep_honor(plan, &s, o, &probs);
            for (point, h) in points.iter().zip(probs) {
                let mut plan = plan.clone();
                plan.phases[0].pay.honor_prob = h;
                assert_eq!(point.honor_prob, h);
                assert_eq!(point.results, simulate(&plan, &s, o).results);
            }
            means.push((points[1].results.ev, points[1].results.ev_se));
        }
        let ((a, sa), (b, sb)) = (means[0], means[1]);
        assert!((a - b).abs() < 5.0 * sa.hypot(sb), "fast {a}, generic {b}");
    }
}

/// The days of a script in the trader's own account: everything is kept, also a loss that would
/// close any account of a firm. The costs are those of the strategy.
#[test]
fn a_personal_account_keeps_profits_and_losses() {
    let plan = Plan::personal_brokerage();
    plan.validate("personal").unwrap();
    let mut s = strategy(
        "model = script\ntick_value = 1\nscript = 4000,-90000,700\ncost_rt = 4\nslip_ticks = 3\ncontracts = 2.5",
    );
    // Commission 4 and slippage 2 * 3 per contract, so 25 per trade. The script moves per contract.
    let expected = 2.5 * (4000.0 - 90000.0 + 700.0) - 3.0 * 25.0;
    // A limit of the firm for one product does not count either.
    s.scaling_override = propfirm_simulator::ScalingOverride::HardCap { max_contracts: 0.5 };
    let (rows, rec) = trace_path(&plan, &s, opts(1, 1, 100));
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|r| r.f == f64::NEG_INFINITY && r.event.is_empty())
    );
    assert_eq!(
        (rec.reason, rec.passed, rec.payouts),
        (EndReason::Horizon, true, 0)
    );
    assert_eq!(
        (rec.net, rec.x_end, rec.fees, rec.cost_funded),
        (expected, expected, 0.0, 75.0)
    );
    let r = simulate(&plan, &s, opts(10, 1, 100)).results;
    assert_eq!(
        (r.ev, r.net_p50, r.days_per_purchase),
        (expected, expected, 3.0)
    );
    assert!((r.ev_per_day - expected / 3.0).abs() < 1e-9);
    // One account is all there is.
    assert_eq!((r.accounts, r.ev_per_trader), (1, r.ev));
    // `max_days` ends it, on the same day as a funded account.
    assert_eq!(
        simulate(&plan, &s, opts(10, 1, 2))
            .results
            .days_per_purchase,
        2.0
    );

    // Single rules can be added. With a floor, the trader loses the capital and no more.
    let mut limited = plan.clone();
    limited.set_rule("phase1.breach", "intraday").unwrap();
    limited.set_rule("phase1.dd", "5000").unwrap();
    limited.set_rule("fee.funded_monthly", "30").unwrap();
    let coin = strategy(
        "model = bracket\ntick_value = 5\nstop_ticks = 100\ntarget_ticks = 100\nstep_ticks = 100",
    );
    for engine in ENGINES {
        let r = run_engine(engine, &limited, &coin, opts(4_000, common::seed(3), 2_000)).results;
        assert!(r.frac_breach > 0.7, "{engine}: {}", r.frac_breach);
        assert!(r.net_p05 < -5_000.0 && r.fees_per_purchase > 30.0);
        assert_eq!(
            (r.p_paid, r.mean_payouts, r.gross_per_purchase),
            (0.0, 0.0, 0.0)
        );
    }
    // Nothing is ignored without a word.
    for (key, value, reason) in [
        ("phase1.dd", "5000", "set breach to"),
        ("phase1.floor_cap", "0", "set breach to"),
        ("phase1.dd_ref", "eod", "set breach to"),
        ("phase1.dd_gross", "1", "set breach to"),
        ("phase1.payout.split", "0.9", "a personal account"),
    ] {
        let err = plan.clone().set_rule(key, value).unwrap_err();
        assert!(err.contains(reason), "{key}: {err}");
    }
    let err = limited.set_rule("phase1.breach", "never").unwrap_err();
    assert!(err.contains("needs dd = 0"), "{err}");
    let err = funded_plan()
        .set_rule("phase1.breach", "never")
        .unwrap_err();
    assert!(err.contains("only for a personal account"), "{err}");
    let mut two = funded_plan();
    two.phases.insert(0, plan.phases[0].clone());
    assert!(
        two.validate("two")
            .unwrap_err()
            .to_string()
            .contains("only phase")
    );
    assert!(propfirm_simulator::try_sweep_honor(&plan, &coin, opts(1, 1, 1), &[0.5]).is_err());
}

/// What makes the comparison fair: until a rule of the firm acts, both accounts have the same days,
/// with every price model of the generic engine. A firm whose rules never act is the same as no firm.
#[test]
fn a_personal_account_trades_like_an_account_without_active_rules() {
    let personal = Plan::personal_brokerage();
    let mut firm = funded(1e9, DdRef::Eod, None);
    firm.phases[0].pay.min_days = 1_000_000;
    let mut tight = funded(1_000.0, DdRef::Eod, Some(0.0));
    tight.phases[0].pay.min_days = 1_000_000;
    let costs = "tick_value = 5\ncost_rt = 2.58\nslip_ticks = 1\ncontracts = 2";
    let models = [
        "model = bracket\nstop_ticks = 40\ntarget_ticks = 60\nstep_ticks = 4\ntrades_per_day = 3\nedge_ticks = 1",
        "model = session\nvol_ticks_per_sqrt_hour = 60\nsteps = 26\nstop_ticks = 90",
        "model = session\nvol_ticks_per_sqrt_hour = 60\nsteps = 26\nstop_ticks = 0",
    ];
    let mut cut_short = 0;
    for model in models {
        let s = strategy(&format!("{costs}\n{model}"));
        for path in 0..200 {
            let trace = |plan: &Plan| {
                let mut rows = Vec::new();
                let rec = run_single_path(plan, &s, &s.mdl, 7, path, 30, Some(&mut rows));
                (rows.iter().map(|r| r.d).collect::<Vec<f64>>(), rec)
            };
            let (own, rec) = trace(&personal);
            let (free, free_rec) = trace(&firm);
            assert_eq!(own, free);
            assert_eq!(
                (rec.x_end, rec.cost_funded),
                (free_rec.x_end, free_rec.cost_funded)
            );
            // Only the firm takes the balance away.
            assert_eq!((rec.net, free_rec.net), (rec.x_end, 0.0));
            let (days, end) = trace(&tight);
            if s.mdl.kind == propfirm_simulator::ModelKind::Session
                && end.reason == EndReason::Breach
            {
                cut_short += 1;
                let last = days.len() - 1;
                assert_eq!(days[..last], own[..last]);
            }
        }
        // The fast engine: the same distribution, up to the sampling error.
        let o = opts(common::paths(100_000), common::seed(9), 30);
        let (fast, generic) = (
            simulate(&personal, &s, o),
            run_engine("generic", &personal, &s, o),
        );
        let (a, b) = (&fast.results, &generic.results);
        assert!((a.ev - b.ev).abs() < 5.0 * a.ev_se.hypot(b.ev_se));
        assert!((a.ev_se / b.ev_se - 1.0).abs() < 0.03);
        assert!(a.fair_game_adj.abs() < 5.0 * a.fair_game_adj_se || model.contains("edge"));
        assert_eq!(
            (a.pass_rate, a.frac_horizon, a.days_per_purchase),
            (1.0, 1.0, 30.0)
        );
        assert_eq!(a.ev_per_day, a.ev / 30.0);
        assert!((a.ev_per_day_se * 30.0 / a.ev_se - 1.0).abs() < 1e-6);
    }
    assert!(cut_short > 20, "{cut_short}");
}

/// The profit per day of accounts that last differently long, and its standard error, against the
/// spread between runs.
#[test]
fn profit_per_day_has_the_right_standard_error() {
    let mut plan = eval_plan();
    plan.phases[1] = plain_phase(PhaseKind::Funded);
    plan.fees.eval = 20.0;
    let s = coin_strategy();
    let runs: Vec<_> = (0..1_500)
        .map(|i| simulate(&plan, &s, opts(1_000, common::seed(500 + i), 30)))
        .collect();
    let mean = |f: &dyn Fn(&propfirm_simulator::Results) -> f64| {
        runs.iter().map(|o| f(&o.results)).sum::<f64>() / runs.len() as f64
    };
    let center = mean(&|r| r.ev_per_day);
    let spread = mean(&|r| (r.ev_per_day - center).powi(2)).sqrt();
    let ratio = mean(&|r| r.ev_per_day_se) / spread;
    assert!((ratio - 1.0).abs() < 0.1, "{ratio}");
    let total: f64 = runs.iter().map(|o| o.summary.sum_days).sum::<f64>() / 1.5e6;
    assert!((center - mean(&|r| r.ev) / total).abs() < 0.1 * spread);
}
