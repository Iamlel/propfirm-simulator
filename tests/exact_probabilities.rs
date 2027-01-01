//! Compares every bracket engine with exact probabilities from `common::oracle`.
//!
//! The oracle shares no code with the simulator, so an error in the contract rules, in a
//! probability table or in an acceleration shortcut shows up here even when all engines agree
//! with each other. Tolerances use the exact standard error: an engine that reports zero
//! winners cannot shrink its own error bar.
//!
//! `PROPFIRM_TEST_PATHS=5000000 PROPFIRM_TEST_SEED=9 cargo test --release --test exact_probabilities`
//! runs the same comparisons with more paths and fresh random numbers.

mod common;

use common::oracle::{Exact, Oracle, Rules, Scope, Trader, Trail};
use common::{ENGINES, Report, opts, paths, plain_phase, plan_of, run_engine, seed};
use propfirm_simulator::{Billing, Coupon, CouponBill, Phase, PhaseKind, Plan};

const USD: i64 = 100;

fn plan_for(rules: &Rules) -> Plan {
    if rules.funded {
        return plan_of(vec![rules.to_phase()]);
    }
    // A funded phase that cannot breach on its only day, so that breaches, blocks and
    // timeouts all belong to the evaluation.
    let mut funded = plain_phase(PhaseKind::Funded);
    funded.floor.dd = 1e9;
    funded.pay.min_days = 1_000_000;
    plan_of(vec![rules.to_phase(), funded])
}

/// Pearson test of the simulated withdrawal totals against their exact distribution.
fn check_distribution(rep: &mut Report, label: &str, nets: &[f64], exact: &Exact) {
    let n = nets.len() as f64;
    let mut counts = std::collections::BTreeMap::new();
    for &net in nets {
        *counts.entry((net * 100.0).round() as i64).or_insert(0usize) += 1;
    }
    if let Some(value) = counts.keys().find(|v| !exact.gross.contains_key(v)) {
        rep.failures.push(format!(
            "{label}: withdrew {} cents in total, which has probability zero",
            value
        ));
    }
    let (mut chi2, mut bins) = (0.0, 0.0);
    let (mut rest_seen, mut rest_expected) = (0.0, 0.0);
    for (value, p) in &exact.gross {
        let seen = counts.get(value).copied().unwrap_or(0) as f64;
        if p * n >= 10.0 {
            chi2 += (seen - p * n).powi(2) / (p * n);
            bins += 1.0;
        } else {
            rest_seen += seen;
            rest_expected += p * n;
        }
    }
    if rest_expected >= 10.0 {
        chi2 += (rest_seen - rest_expected).powi(2) / rest_expected;
        bins += 1.0;
    }
    if bins >= 2.0 {
        let dof: f64 = bins - 1.0;
        rep.close(
            &format!("{label}: withdrawal distribution (chi-square, {dof} dof)"),
            chi2.max(dof),
            dof,
            7.0 * (2.0 * dof).sqrt() + 14.0,
        );
    }
}

fn compare(rep: &mut Report, label: &str, rules: &Rules, trader: &Trader, n: usize, sd: i64) {
    compare_plan(rep, label, rules, &plan_for(rules), trader, n, sd);
}

/// Compares a plan with the exact results of `rules`, which must mean the same contract.
fn compare_plan(
    rep: &mut Report,
    label: &str,
    rules: &Rules,
    plan: &Plan,
    trader: &Trader,
    n: usize,
    sd: i64,
) {
    let exact = Oracle::solve(rules, trader);
    let total = exact.passed
        + exact.breach
        + exact.blocked
        + exact.timeout
        + exact.graduated
        + exact.horizon
        + exact.denied;
    assert!((total - 1.0).abs() < 1e-9, "{label}: oracle mass {total}");
    if trader.edge == 0 {
        assert!(
            exact.fair_game.abs() < 1e-6,
            "{label}: the oracle itself is not a fair game ({})",
            exact.fair_game
        );
    }
    let strategy = trader.to_strategy();
    let max_days = if rules.funded { trader.max_days } else { 1 };
    for (i, engine) in ENGINES.into_iter().enumerate() {
        let out = run_engine(
            engine,
            plan,
            &strategy,
            opts(n, seed(sd * 8 + i as i64), max_days),
        );
        let r = &out.results;
        let tag = |what: &str| format!("{label} [{engine}] {what}");
        let nf = n as f64;
        if rules.funded {
            let z = rep.probability(&tag("breach"), r.frac_breach, exact.breach, n);
            rep.joint(z);
            rep.probability(&tag("graduated"), r.frac_graduated, exact.graduated, n);
            rep.probability(&tag("horizon"), r.frac_horizon, exact.horizon, n);
            rep.probability(&tag("denied"), r.frac_denied, exact.denied, n);
            rep.probability(&tag("paid"), r.p_paid, exact.first_pay_day.mass, n);
            let g = exact.gross_moments();
            if rules.personal {
                rep.mean(&tag("ev"), r.ev, g.mean(), g.var(), nf);
                assert_eq!((r.gross_per_purchase, r.fees_per_purchase), (0.0, 0.0));
            } else {
                rep.mean(&tag("gross"), r.gross_per_purchase, g.mean(), g.var(), nf);
            }
            if nf >= 200.0 && !rules.personal {
                let se = r.ev_se.max((exact.net_sq / nf).sqrt());
                let rare = 5.0 * exact.net_max / nf;
                rep.close(&tag("ev"), r.ev, exact.net, 5.0 * se + rare + 1e-6);
            }
            for (what, seen, m) in [
                ("days", r.mean_t_funded, exact.days),
                ("x_end", r.xend_per_funded, exact.x_end),
                ("payouts", r.mean_payouts, exact.payouts),
            ] {
                rep.mean(&tag(what), seen, m.mean(), m.var(), nf);
            }
            let first = exact.first_pay_day;
            rep.mean(
                &tag("first payout day"),
                r.mean_days_first_payout,
                first.mean(),
                first.var(),
                nf * first.mass,
            );
            // The amounts of a nudged plan differ by a cent, which the bins would tell apart.
            if rules.pays_in_full() && *plan == plan_for(rules) {
                check_distribution(rep, &tag(""), &out.nets, &exact);
            }
        } else {
            let z = rep.probability(&tag("pass"), r.pass_rate, exact.passed, n);
            rep.joint(z);
            rep.probability(&tag("breach"), r.frac_breach, exact.breach, n);
            rep.probability(&tag("blocked"), r.frac_blocked, exact.blocked, n);
            rep.probability(&tag("timeout"), r.frac_timeout, exact.timeout, n);
            rep.probability(
                &tag("gave up"),
                r.frac_horizon,
                exact.horizon + exact.passed,
                n,
            );
            let days = exact.days_to_pass;
            rep.mean(
                &tag("days to pass"),
                r.mean_days_eval_pass,
                days.mean(),
                days.var(),
                nf * days.mass,
            );
        }
    }
}

/// Every kind of floor with different distances and trades per day, on every engine.
#[test]
fn unit_step_evaluations_match_exact_pass_rates() {
    let mut rep = Report::default();
    let n = paths(100_000);
    let mut sd = 100;
    for trail in [Trail::Static, Trail::Eod, Trail::Intraday] {
        for (d, t) in [(1, 1), (2, 3), (2, 8), (3, 4), (4, 6), (5, 7), (10, 15)] {
            for tpd in [1, 2, 4] {
                let mut rules = Rules::eval(d * 100 * USD, t * 100 * USD);
                rules.trail = trail;
                sd += 1;
                compare(
                    &mut rep,
                    &format!("{trail:?} dd={d} target={t} tpd={tpd}"),
                    &rules,
                    &Trader::coin(tpd),
                    n,
                    sd,
                );
            }
        }
    }
    rep.finish("unit-step evaluations");
}

/// Floors that lock, including locks below the initial floor and locks already in force.
#[test]
fn locked_floors_match_exact_pass_rates() {
    let mut rep = Report::default();
    let n = paths(60_000);
    let mut sd = 300;
    for trail in [Trail::Static, Trail::Eod, Trail::Intraday] {
        for cap in [-500, -300, -200, 0, 100, 250] {
            for tpd in [1, 3, 8] {
                let mut rules = Rules::eval(300 * USD, 500 * USD);
                rules.trail = trail;
                rules.cap = Some(cap * USD);
                sd += 1;
                compare(
                    &mut rep,
                    &format!("{trail:?} cap={cap} tpd={tpd}"),
                    &rules,
                    &Trader::coin(tpd),
                    n,
                    sd,
                );
            }
        }
    }
    rep.finish("locked floors");
}

/// Trades that need several price steps, asymmetric and biased, with floors that bind inside
/// the trade. These use the peak inversion of `docs/rule_math.tex`.
#[test]
fn multi_step_brackets_match_exact_pass_rates() {
    let mut rep = Report::default();
    let n = paths(60_000);
    let mut sd = 500;
    for trail in [Trail::Static, Trail::Eod, Trail::Intraday] {
        for (stop, target) in [(3, 3), (2, 5), (5, 2)] {
            for edge in [0, 30 * USD, -30 * USD] {
                for (cost, cap) in [(0, None), (0, Some(0)), (1_250, None), (1_250, Some(0))] {
                    let mut rules = Rules::eval(400 * USD, 600 * USD);
                    rules.trail = trail;
                    rules.cap = cap;
                    let mut trader = Trader::coin(2);
                    trader.stop = stop;
                    trader.target = target;
                    trader.edge = edge;
                    trader.cost = cost;
                    trader.give_up_days = 40;
                    sd += 1;
                    compare(
                        &mut rep,
                        &format!("{trail:?} {stop}:{target} edge={edge} cost={cost} cap={cap:?}"),
                        &rules,
                        &trader,
                        n,
                        sd,
                    );
                }
            }
        }
    }
    rep.finish("multi-step brackets");
}

/// Costs above the size of a win make every trade lose money.
#[test]
fn costs_larger_than_a_win_match_exact_results() {
    let mut rep = Report::default();
    let n = paths(40_000);
    let mut sd = 700;
    for trail in [Trail::Static, Trail::Eod, Trail::Intraday] {
        for cost in [90 * USD, 100 * USD, 110 * USD, 350 * USD] {
            for (tpd, profit_stop) in [(1, 0), (4, 0), (8, 100 * USD)] {
                for funded in [false, true] {
                    let mut rules = if funded {
                        Rules::funded(900 * USD)
                    } else {
                        Rules::eval(900 * USD, 200 * USD)
                    };
                    rules.trail = trail;
                    let mut trader = Trader::coin(tpd);
                    trader.cost = cost;
                    trader.profit_stop = profit_stop;
                    trader.give_up_days = 30;
                    trader.max_days = 12;
                    sd += 1;
                    compare(
                        &mut rep,
                        &format!(
                            "{trail:?} cost={cost} tpd={tpd} stop={profit_stop} funded={funded}"
                        ),
                        &rules,
                        &trader,
                        n,
                        sd,
                    );
                }
            }
        }
    }
    rep.finish("costs larger than a win");
}

/// Calendar limits convert to at least one trading day.
#[test]
fn calendar_limits_match_exact_results() {
    let mut rep = Report::default();
    let n = paths(40_000);
    let mut sd = 900;
    for max_days in [1, 2, 3, 7, 14, 30] {
        for tpd in [1, 3] {
            for min_days in [0, 2, 5] {
                for trail in [Trail::Static, Trail::Intraday] {
                    let mut rules = Rules::eval(300 * USD, 300 * USD);
                    rules.trail = trail;
                    rules.max_days = max_days;
                    rules.min_days = min_days;
                    sd += 1;
                    compare(
                        &mut rep,
                        &format!("{trail:?} max_days={max_days} min_days={min_days} tpd={tpd}"),
                        &rules,
                        &Trader::coin(tpd),
                        n,
                        sd,
                    );
                }
            }
        }
    }
    rep.finish("calendar limits");
}

/// Small deterministic generator for test configurations (independent of the simulator's).
struct Pick(u64);

impl Pick {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32
    }
    fn of<T: Clone>(&mut self, items: &[T]) -> T {
        items[(self.next() % items.len() as u64) as usize].clone()
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// Random contracts per shard. Shards are separate tests so that they run in parallel.
const CASES: i64 = 50;

fn random_trader(pick: &mut Pick) -> Trader {
    let mut t = Trader::coin(pick.of(&[1, 1, 2, 3, 4, 6, 8]));
    (t.stop, t.target) = pick.of(&[(1, 1), (1, 1), (2, 2), (1, 2), (2, 1), (3, 2), (2, 4)]);
    t.edge = pick.of(&[0, 0, 0, 20 * USD, -20 * USD]);
    t.cost = pick.of(&[0, 0, 0, 10 * USD, 25 * USD, 130 * USD]);
    t.profit_stop = pick.of(&[0, 0, 100 * USD, 200 * USD]);
    t.loss_stop = pick.of(&[0, 0, 0, 100 * USD, 200 * USD]);
    t.stop_at_target = pick.chance(80);
    t
}

fn random_ladder(pick: &mut Pick, r: &mut Rules, trader: &mut Trader) {
    r.ladder = pick.of(&[
        vec![(0, 50)],
        vec![(0, 50)],
        vec![(0, 10)],
        vec![(0, 5), (100 * USD, 10), (250 * USD, 20)],
        vec![(-100 * USD, 5), (0, 10), (50 * USD, 0), (200 * USD, 10)],
    ]);
    trader.contracts = pick.of(&[10, 10, 10, 5, 20]);
}

fn random_floor(pick: &mut Pick, r: &mut Rules) {
    r.trail = pick.of(&[Trail::Static, Trail::Eod, Trail::Intraday]);
    r.cap = pick.of(&[
        None,
        None,
        Some(0),
        Some(100 * USD),
        Some(-100 * USD),
        Some(-600 * USD),
    ]);
    r.eod_breach = pick.chance(15);
    r.dll = pick.of(&[0, 0, 0, 100 * USD, 150 * USD, 200 * USD]);
    r.dll_hard = pick.chance(40);
    r.day_cap = pick.of(&[0, 0, 0, 100 * USD, 150 * USD]);
}

fn random_evaluations(shard: i64) {
    let mut rep = Report::default();
    let n = paths(40_000);
    let mut pick = Pick(0x9E37_79B9_7F4A_7C15 ^ shard as u64);
    for case in shard * CASES..(shard + 1) * CASES {
        let mut trader = random_trader(&mut pick);
        trader.give_up_days = pick.of(&[5, 12, 25]);
        let mut r = Rules::eval(
            pick.of(&[100, 200, 250, 300, 400, 500, 800]) * USD,
            pick.of(&[100, 200, 300, 450]) * USD,
        );
        random_floor(&mut pick, &mut r);
        random_ladder(&mut pick, &mut r, &mut trader);
        r.min_days = pick.of(&[0, 0, 1, 3]);
        r.max_days = pick.of(&[0, 0, 1, 10]);
        r.cons = pick.of(&[None, None, Some((1, 2)), Some((2, 5))]);
        r.cons_of_target = pick.chance(40);
        r.cons_fail = pick.chance(40);
        r.win_days = pick.of(&[0, 0, 0, 2]);
        r.win_day_min = pick.of(&[0, 50 * USD, 100 * USD]);
        if trader.cost > 0 {
            // Every number of trades leaves its own set of balances to follow.
            trader.trades_per_day = trader.trades_per_day.min(4);
        }
        compare(
            &mut rep,
            &format!("case {case}: {r:?} {trader:?}"),
            &r,
            &trader,
            n,
            2_000 + case,
        );
    }
    rep.finish("random evaluations");
}

#[test]
fn random_evaluations_match_exact_results_1() {
    random_evaluations(0);
}

#[test]
fn random_evaluations_match_exact_results_2() {
    random_evaluations(1);
}

#[test]
fn random_evaluations_match_exact_results_3() {
    random_evaluations(2);
}

/// With `denials`, the firm does not honor every payout.
fn random_funded_accounts(shard: i64, denials: bool) {
    let mut rep = Report::default();
    let mut honor = Pick(0x8CB9_2BA7_2F3D_8DD7 ^ shard as u64);
    let n = paths(40_000);
    let mut pick = Pick(0xD1B5_4A32_D192_ED03 ^ shard as u64);
    for case in shard * CASES..(shard + 1) * CASES {
        let mut trader = random_trader(&mut pick);
        trader.cost = pick.of(&[0, 0, 0, 10 * USD, 130 * USD]);
        trader.max_days = pick.of(&[1, 3, 5, 9]);
        if trader.max_days > 5 {
            trader.trades_per_day = trader.trades_per_day.min(3);
        }
        trader.keep = pick.of(&[0, 0, 100 * USD, 150 * USD]);
        trader.payout_max_only = pick.chance(15);
        let mut r = Rules::funded(pick.of(&[100, 200, 300, 400, 700, 900]) * USD);
        random_floor(&mut pick, &mut r);
        random_ladder(&mut pick, &mut r, &mut trader);
        match pick.of(&[0, 0, 0, 1, 2, 3]) {
            1 => {
                r.split_tiers = vec![
                    (Some(150 * USD), (1, 1)),
                    (Some(300 * USD), (9, 10)),
                    (None, (4, 5)),
                ];
            }
            2 => {
                r.split = (4, 5);
                (r.split_above_level, r.split_above) = (150 * USD, (9, 10));
            }
            3 => {
                r.split = (4, 5);
                (r.split_above_size, r.split_above) = (150 * USD, (1, 1));
            }
            _ => {}
        }
        r.pay_fee = pick.of(&[0, 0, 0, 30 * USD]);
        r.pay_fee_pct = pick.of(&[(0, 1), (0, 1), (3, 100)]);
        r.gross = pick.chance(30);
        r.pay_min_days = pick.of(&[0, 1, 2, 3]);
        r.pay_win_days = pick.of(&[0, 0, 1, 2]);
        r.pay_win_day_min = pick.of(&[0, 100 * USD]);
        r.pay_cons = pick.of(&[
            vec![None],
            vec![None],
            vec![Some((1, 2))],
            vec![None, Some((3, 5))],
        ]);
        r.pay_scope = pick.of(&[Scope::Cycle, Scope::Perpetual, Scope::Gross]);
        r.buffer = pick.of(&[0, 0, 100 * USD, 200 * USD]);
        r.buffer_withdrawable = pick.chance(40);
        r.min_profit = pick.of(&[vec![0], vec![0], vec![100 * USD], vec![200 * USD, 0]]);
        r.frac = pick.of(&[(1, 1), (1, 1), (1, 2)]);
        if r.frac.1 > 1 {
            // Halving more often than this leaves fractions of a cent.
            trader.max_days = trader.max_days.min(3);
        }
        r.frac_of_cycle = pick.chance(25);
        r.pay_min = pick.of(&[1, 50 * USD, 100 * USD]);
        r.caps = pick.of(&[
            vec![None],
            vec![Some(100 * USD)],
            vec![Some(100 * USD), Some(200 * USD), None],
        ]);
        r.cycle_days = pick.of(&[0, 0, 3, 5]);
        r.max_count = pick.of(&[0, 0, 0, 1, 2]);
        r.floor_after = pick.of(&[None, None, Some(0), Some(100 * USD), Some(-50 * USD)]);
        r.lifetime_cap = pick.of(&[0, 0, 0, 250 * USD]);
        r.monthly_cap = pick.of(&[0, 0, 0, 200 * USD]);
        r.new_profit_share = pick.of(&[None, None, None, Some((1, 2)), Some((1, 1))]);
        if denials {
            r.honor = honor.of(&[0.0, 0.3, 0.5, 0.8, 0.95]);
        }
        compare(
            &mut rep,
            &format!("case {case}: {r:?} {trader:?}"),
            &r,
            &trader,
            n,
            4_000 + case,
        );
    }
    rep.finish("random funded accounts");
}

#[test]
fn random_funded_accounts_match_exact_results_1() {
    random_funded_accounts(0, false);
}

#[test]
fn random_funded_accounts_match_exact_results_2() {
    random_funded_accounts(1, false);
}

#[test]
fn random_funded_accounts_match_exact_results_3() {
    random_funded_accounts(2, false);
}

#[test]
fn random_accounts_with_denied_payouts_match_exact_results_1() {
    random_funded_accounts(3, true);
}

#[test]
fn random_accounts_with_denied_payouts_match_exact_results_2() {
    random_funded_accounts(4, true);
}

/// The shortcuts of the fast engine jump to the end of a corridor, where a payout follows. The firm
/// can deny that one as well.
#[test]
fn denied_payouts_match_exact_results_on_every_shortcut() {
    let mut rep = Report::default();
    let n = paths(40_000);
    let mut sd = 10_000;
    for trail in [Trail::Static, Trail::Eod, Trail::Intraday] {
        for (stop, tpd, max_days, dd) in [(1, 1, 12, 200), (1, 2, 8, 200), (3, 2, 7, 900)] {
            for (cap, day_cap) in [(None, 0), (Some(0), 0), (None, 100 * USD)] {
                for honor in [0.6, 0.0] {
                    let mut r = Rules::funded(dd * USD);
                    (r.trail, r.cap, r.day_cap) = (trail, cap, day_cap);
                    r.honor = honor;
                    r.pay_min = 100 * USD;
                    let mut trader = Trader::coin(tpd);
                    (trader.stop, trader.target, trader.max_days) = (stop, stop, max_days);
                    sd += 1;
                    compare(
                        &mut rep,
                        &format!(
                            "{trail:?} {stop}:{stop} tpd={tpd} cap={cap:?} day cap={day_cap} honor={honor}"
                        ),
                        &r,
                        &trader,
                        n,
                        sd,
                    );
                }
            }
        }
    }
    rep.finish("denied payouts");
}

/// The trader's own account, with every combination of what the trader brings. Nothing ends it
/// early, and the whole distribution of the final balance is exact.
#[test]
fn personal_accounts_match_exact_results() {
    let mut rep = Report::default();
    let n = paths(40_000);
    let mut sd = 12_000;
    for (stop, target, tpd, max_days) in [(1, 1, 1, 40), (1, 1, 4, 23), (3, 2, 3, 9), (2, 5, 1, 12)]
    {
        for (edge, cost) in [(0, 0), (0, 1_250), (20 * USD, 500), (-30 * USD, 0)] {
            for (profit_stop, loss_stop) in [(0, 0), (150 * USD, 0), (100 * USD, 200 * USD)] {
                let mut trader = Trader::coin(tpd);
                (trader.stop, trader.target, trader.max_days) = (stop, target, max_days);
                (trader.edge, trader.cost) = (edge, cost);
                (trader.profit_stop, trader.loss_stop) = (profit_stop, loss_stop);
                sd += 1;
                compare(
                    &mut rep,
                    &format!(
                        "{stop}:{target} tpd={tpd} edge={edge} cost={cost} stops={profit_stop}/{loss_stop}"
                    ),
                    &Rules::personal(),
                    &trader,
                    n,
                    sd,
                );
            }
        }
    }
    rep.finish("personal accounts");
}

/// Funded accounts simple enough for the precomputed corridor tables.
#[test]
fn funded_corridors_match_exact_results() {
    let mut rep = Report::default();
    let n = paths(40_000);
    let mut sd = 7_000;
    for trail in [Trail::Static, Trail::Eod, Trail::Intraday] {
        for dd in [100, 200, 500] {
            for (tpd, max_days) in [(1, 10), (2, 8), (4, 5)] {
                for (cap, keep) in [(None, 0), (Some(0), 0), (None, 200 * USD)] {
                    let mut r = Rules::funded(dd * USD);
                    r.trail = trail;
                    r.cap = cap;
                    r.pay_min = 100 * USD;
                    let mut trader = Trader::coin(tpd);
                    trader.keep = keep;
                    trader.max_days = max_days;
                    sd += 1;
                    compare(
                        &mut rep,
                        &format!("{trail:?} dd={dd} tpd={tpd} cap={cap:?} keep={keep}"),
                        &r,
                        &trader,
                        n,
                        sd,
                    );
                }
            }
        }
    }
    // Limits that start with a later payout: the first payout looks like a plain corridor.
    for (caps, min_profit) in [
        (vec![None, Some(100 * USD)], vec![0]),
        (vec![None], vec![0, 300 * USD]),
        (vec![None, Some(200 * USD)], vec![0, 200 * USD]),
    ] {
        for (tpd, max_days) in [(1, 12), (2, 8)] {
            for payout_max_only in [false, true] {
                let mut r = Rules::funded(200 * USD);
                r.pay_min = 100 * USD;
                r.caps.clone_from(&caps);
                r.min_profit.clone_from(&min_profit);
                let mut trader = Trader::coin(tpd);
                trader.max_days = max_days;
                trader.payout_max_only = payout_max_only;
                sd += 1;
                compare(
                    &mut rep,
                    &format!(
                        "caps {caps:?} min profit {min_profit:?} tpd={tpd} max only {payout_max_only}"
                    ),
                    &r,
                    &trader,
                    n,
                    sd,
                );
            }
        }
    }
    rep.finish("funded corridors");
}

/// A limit that lies a hair beside a multiple of the trade size behaves like one that lies a cent
/// beside it. A shortcut that takes it for an exact multiple moves the limit by a whole trade.
#[test]
fn limits_beside_the_lattice_match_exact_results() {
    type Nudge = (&'static str, fn(&mut Rules, i64), fn(&mut Phase, f64));
    const NUDGES: [Nudge; 7] = [
        ("dd", |r, c| r.dd += c, |p, e| p.floor.dd += e),
        ("target", |r, c| r.target += c, |p, e| p.gate.target += e),
        (
            "cap",
            |r, c| r.cap = r.cap.map(|v| v + c),
            |p, e| p.floor.cap = p.floor.cap.map(|v| v + e),
        ),
        ("dll", |r, c| r.dll += c, |p, e| p.daily.dll += e),
        ("min payout", |r, c| r.pay_min += c, |p, e| p.pay.min += e),
        ("buffer", |r, c| r.buffer += c, |p, e| p.pay.buffer += e),
        (
            "floor after",
            |r, c| r.floor_after = r.floor_after.map(|v| v + c),
            |p, e| p.pay.floor_after = p.pay.floor_after.map(|v| v + e),
        ),
    ];
    let mut rep = Report::default();
    let n = paths(40_000);
    let unit = 500 * USD;
    let mut cases = Vec::new();
    for (trail, cap, tpd) in [
        (Trail::Static, None, 1),
        (Trail::Static, None, 2),
        (Trail::Eod, None, 2),
        (Trail::Eod, Some(0), 1),
        (Trail::Eod, Some(0), 2),
        (Trail::Intraday, None, 1),
        (Trail::Intraday, Some(0), 1),
        (Trail::Intraday, Some(0), 3),
    ] {
        let mut ev = Rules::eval(2 * unit, 3 * unit);
        (ev.trail, ev.cap) = (trail, cap);
        cases.push((ev.clone(), tpd));
        ev.dll = unit;
        cases.push((ev, tpd));
        let mut fu = Rules::funded(2 * unit);
        (fu.trail, fu.cap, fu.pay_min) = (trail, cap, unit);
        cases.push((fu.clone(), tpd));
        (fu.buffer, fu.floor_after) = (unit, Some(0));
        cases.push((fu, tpd));
    }
    let mut sd = 7_500;
    for (rules, tpd) in &cases {
        let mut trader = Trader::coin(*tpd);
        (trader.step, trader.max_days) = (unit, 10);
        for (what, cents, dollars) in NUDGES {
            for sign in [-1, 1] {
                let mut near = rules.clone();
                cents(&mut near, sign);
                let active = match what {
                    "dd" => true,
                    "target" => !rules.funded,
                    "cap" => rules.cap.is_some(),
                    "dll" => rules.dll > 0,
                    "min payout" => rules.funded,
                    "buffer" => rules.buffer > 0,
                    _ => rules.floor_after.is_some(),
                };
                if !active {
                    continue;
                }
                let mut plan = plan_for(rules);
                dollars(&mut plan.phases[0], f64::from(sign as i32) * 1e-7);
                sd += 1;
                compare_plan(
                    &mut rep,
                    &format!(
                        "{:?} cap={:?} tpd={tpd} dll={} buffer={} funded={}: {what} {sign:+}",
                        rules.trail, rules.cap, rules.dll, rules.buffer, rules.funded
                    ),
                    &near,
                    &plan,
                    &trader,
                    n,
                    sd,
                );
            }
        }
    }
    rep.finish("limits beside the lattice");
}

/// Drawdowns that are wide compared with the bracket let the fast engine leap over several
/// days at once. A leap must not skip a day end on which the account passes or is paid.
#[test]
fn wide_drawdowns_match_exact_results() {
    let mut rep = Report::default();
    let n = paths(30_000);
    let mut sd = 9_000;
    for trail in [Trail::Static, Trail::Eod, Trail::Intraday] {
        for (stop, target) in [(1, 1), (3, 3), (2, 3)] {
            for tpd in [1, 2] {
                for (cost, cap) in [(0, None), (0, Some(100 * USD)), (10 * USD, None)] {
                    for funded in [false, true] {
                        let mut r = if funded {
                            Rules::funded(900 * USD)
                        } else {
                            Rules::eval(900 * USD, 400 * USD)
                        };
                        r.trail = trail;
                        r.cap = cap;
                        r.pay_min = 100 * USD;
                        let mut trader = Trader::coin(tpd);
                        trader.stop = stop;
                        trader.target = target;
                        trader.cost = cost;
                        trader.give_up_days = 25;
                        trader.max_days = 8;
                        sd += 1;
                        compare(
                            &mut rep,
                            &format!(
                                "{trail:?} wide {stop}:{target} tpd={tpd} cost={cost} cap={cap:?} funded={funded}"
                            ),
                            &r,
                            &trader,
                            n,
                            sd,
                        );
                    }
                }
            }
        }
    }
    rep.finish("wide drawdowns");
}

/// With `dd_gross`, withdrawals count towards the peak. Once they reach the drawdown, the
/// price step that sets a new peak can itself be at or below the new floor.
#[test]
fn gross_trailing_matches_exact_results() {
    let mut rep = Report::default();
    let n = paths(40_000);
    let mut sd = 8_000;
    for trail in [Trail::Eod, Trail::Intraday] {
        for (stop, target) in [(1, 1), (3, 3), (2, 4)] {
            for cap in [None, Some(0), Some(150 * USD)] {
                for (dd, keep, cost) in [
                    (100, 0, 0),
                    (200, 0, 0),
                    (200, 50, 0),
                    (300, 100, 0),
                    (200, 100, 5),
                ] {
                    let mut r = Rules::funded(dd * USD);
                    r.trail = trail;
                    r.gross = true;
                    r.cap = cap;
                    r.pay_min = 50 * USD;
                    let mut trader = Trader::coin(2);
                    trader.stop = stop;
                    trader.target = target;
                    trader.keep = keep * USD;
                    trader.cost = cost * USD;
                    trader.max_days = 5;
                    sd += 1;
                    compare(
                        &mut rep,
                        &format!(
                            "{trail:?} gross {stop}:{target} dd={dd} cap={cap:?} keep={keep} cost={cost}"
                        ),
                        &r,
                        &trader,
                        n,
                        sd,
                    );
                }
            }
        }
    }
    rep.finish("gross trailing");
}

/// Fees follow the number of trading days: a new month is billed on days 22, 43, ...
#[test]
fn plan_fees_match_exact_expectations() {
    let mut rep = Report::default();
    let n = paths(40_000);
    let months = |day: i64| (1 + (day - 1) / 21) as f64;
    for (i, (trail, tpd, monthly, coupon)) in [
        (Trail::Static, 1, true, None),
        (Trail::Eod, 1, true, None),
        (Trail::Intraday, 1, true, None),
        (Trail::Eod, 3, true, None),
        (Trail::Static, 1, false, None),
        (Trail::Static, 1, true, Some([0.9, 0.8, 0.7])),
        (Trail::Eod, 1, true, Some([0.9, 0.0, 0.0])),
        (Trail::Static, 1, false, Some([0.9, 0.0, 0.0])),
    ]
    .into_iter()
    .enumerate()
    {
        let mut r = Rules::eval(500 * USD, 500 * USD);
        r.trail = trail;
        let mut trader = Trader::coin(tpd);
        trader.give_up_days = 70;
        let exact = Oracle::solve(&r, &trader);
        let mut plan = plan_for(&r);
        plan.fees.eval = 50.0;
        plan.fees.billing = if monthly {
            Billing::Monthly
        } else {
            Billing::Once
        };
        plan.fees.activation = 130.0;
        plan.fees.funded_monthly = 20.0;
        // One funded day after a pass, so one funded month and one activation.
        plan.fees.coupon = coupon.map(|c| {
            Coupon(
                c.map(|share| CouponBill::PercentOff(100.0 * share))
                    .to_vec(),
            )
        });
        let eval_fee = |day: i64| {
            let bills = if monthly { months(day) as usize } else { 1 };
            (0..bills)
                .map(|b| 50.0 * (1.0 - coupon.map_or(0.0, |c| c[b.min(2)])))
                .sum::<f64>()
        };
        let expected = exact
            .end_day
            .iter()
            .map(|(&day, p)| p * eval_fee(day))
            .sum::<f64>()
            + 150.0 * exact.passed;
        for (j, engine) in ENGINES.into_iter().enumerate() {
            let o = opts(n, seed(9_500 + (8 * i + j) as i64), 1);
            let out = run_engine(engine, &plan, &trader.to_strategy(), o);
            rep.close(
                &format!("fees {i} [{engine}]"),
                out.results.fees_per_purchase,
                expected,
                5.0 * out.results.ev_se,
            );
        }
    }
    rep.finish("plan fees");
}

/// Passing two evaluations in a row multiplies their exact probabilities, and the funded
/// phase starts from a clean account.
#[test]
fn chained_phases_match_exact_results() {
    let mut rep = Report::default();
    let n = paths(100_000);
    let mut first = Rules::eval(300 * USD, 400 * USD);
    first.trail = Trail::Eod;
    first.min_days = 3;
    let mut second = Rules::eval(200 * USD, 300 * USD);
    second.trail = Trail::Intraday;
    second.cap = Some(0);
    let mut funded = Rules::funded(300 * USD);
    funded.trail = Trail::Eod;
    funded.pay_min = 100 * USD;
    let mut trader = Trader::coin(2);
    trader.max_days = 7;
    let exact = [&first, &second, &funded].map(|r| Oracle::solve(r, &trader));
    let pass = exact[0].passed * exact[1].passed;
    let days = exact[0].days_to_pass.mean() + exact[1].days_to_pass.mean();
    let plan = plan_of(vec![first.to_phase(), second.to_phase(), funded.to_phase()]);
    for (i, engine) in ENGINES.into_iter().enumerate() {
        let out = run_engine(
            engine,
            &plan,
            &trader.to_strategy(),
            opts(n, seed(9_700 + i as i64), 7),
        );
        let r = &out.results;
        rep.probability(&format!("{engine} pass"), r.pass_rate, pass, n);
        rep.probability(
            &format!("{engine} paid"),
            r.p_paid,
            pass * exact[2].first_pay_day.mass,
            n,
        );
        rep.mean(
            &format!("{engine} days"),
            r.mean_days_eval_pass,
            days,
            exact[0].days_to_pass.var() + exact[1].days_to_pass.var(),
            n as f64 * pass,
        );
        let g = exact[2].gross_moments();
        rep.mean(
            &format!("{engine} gross if funded"),
            r.gross_per_funded,
            g.mean(),
            g.var(),
            n as f64 * pass,
        );
    }
    rep.finish("chained phases");
}

/// Month and cycle boundaries only matter over longer horizons.
#[test]
fn long_funded_horizons_match_exact_results() {
    let mut rep = Report::default();
    let n = paths(40_000);
    for (i, (monthly, cycle, trail)) in [
        (300 * USD, 0, Trail::Static),
        (300 * USD, 7, Trail::Eod),
        (0, 14, Trail::Intraday),
        (100 * USD, 5, Trail::Static),
    ]
    .into_iter()
    .enumerate()
    {
        let mut r = Rules::funded(300 * USD);
        r.trail = trail;
        r.cap = Some(0);
        r.monthly_cap = monthly;
        r.cycle_days = cycle;
        r.pay_min = 100 * USD;
        r.caps = vec![Some(200 * USD)];
        let mut trader = Trader::coin(1);
        trader.max_days = 45;
        compare(
            &mut rep,
            &format!("long {i}"),
            &r,
            &trader,
            n,
            6_000 + i as i64,
        );
    }
    rep.finish("long funded horizons");
}
