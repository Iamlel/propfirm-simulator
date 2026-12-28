//! Random models against closed forms and independent numerical integration.

mod common;

use std::sync::Mutex;

use common::{
    Report, coin_strategy, funded_plan, opts, paths, plain_phase, plan_of, seed, strategy,
};
use propfirm_simulator::mc::bracket::{expected_ticks, solve_u, win_probability};
use propfirm_simulator::mc::fast::corridor::{CorridorOutcome, CorridorTable};
use propfirm_simulator::{
    Account, DdRef, DllAction, MarketModel, PhaseKind, Plan, Rng, SimOutput, StochasticVolConfig,
    StochasticVolModel, StrategyConfig, TradeContext, TrendDist, VolState, VolTargetMode,
    path_seed, simulate, simulate_generic, simulate_with,
};

fn check_z(what: &str, mean: f64, expected: f64, se: f64) {
    let z = (mean - expected) / se;
    assert!(z.abs() < 5.0, "{what}: {mean} vs {expected} (z {z:.2})");
}

/// Standard normal distribution function, by integrating the density.
fn normal_cdf(x: f64) -> f64 {
    let n = 4_000;
    let (lo, hi) = (0.0, x.abs().min(12.0));
    let h = (hi - lo) / n as f64;
    let f = |t: f64| (-0.5 * t * t).exp();
    let mut sum = f(lo) + f(hi);
    for i in 1..n {
        sum += f(lo + h * i as f64) * if i % 2 == 1 { 4.0 } else { 2.0 };
    }
    let area = sum * h / 3.0 / (2.0 * std::f64::consts::PI).sqrt();
    if x < 0.0 { 0.5 - area } else { 0.5 + area }
}

// ---------------------------------------------------------------------------------------
// Random numbers
// ---------------------------------------------------------------------------------------

#[test]
fn normals_have_the_right_moments_and_tails() {
    let n = paths(4_000_000);
    let mut rng = Rng::from_seed(path_seed(seed(5) as u64, 0));
    let mut sums = [0.0f64; 4];
    let cuts = [-3.5, -2.0, -0.7, 0.0, 0.7, 2.0, 3.5, 3.8];
    let mut below = [0usize; 8];
    for _ in 0..n {
        let z = rng.next_gaussian();
        let mut p = 1.0;
        for s in &mut sums {
            p *= z;
            *s += p;
        }
        for (count, cut) in below.iter_mut().zip(cuts) {
            *count += usize::from(z < cut);
        }
    }
    let nf = n as f64;
    // Variances of z, z^2, z^3, z^4 are 1, 2, 15, 96.
    for (i, (expected, var)) in [(0.0, 1.0), (1.0, 2.0), (0.0, 15.0), (3.0, 96.0)]
        .into_iter()
        .enumerate()
    {
        check_z(
            &format!("moment {}", i + 1),
            sums[i] / nf,
            expected,
            f64::sqrt(var / nf),
        );
    }
    for (count, cut) in below.into_iter().zip(cuts) {
        let p = normal_cdf(cut);
        check_z(
            &format!("P(z < {cut})"),
            count as f64 / nf,
            p,
            (p * (1.0 - p) / nf).sqrt(),
        );
    }
}

#[test]
fn uniforms_and_seeds() {
    let n = paths(2_000_000);
    let mut rng = Rng::from_seed(1);
    let mut bins = [0usize; 64];
    for _ in 0..n {
        let u = rng.next_f64();
        assert!((0.0..1.0).contains(&u));
        bins[(u * 64.0) as usize] += 1;
    }
    let e = n as f64 / 64.0;
    let chi2: f64 = bins.iter().map(|&b| (b as f64 - e).powi(2) / e).sum();
    assert!(
        (chi2 - 63.0).abs() < 5.0 * (2.0f64 * 63.0).sqrt(),
        "chi-square {chi2}"
    );
    let mut seeds: Vec<u64> = (0..1_000)
        .flat_map(|s| (0..200).map(move |i| path_seed(s, i)))
        .collect();
    seeds.sort_unstable();
    seeds.dedup();
    assert_eq!(seeds.len(), 200_000, "path seeds collide");
}

// ---------------------------------------------------------------------------------------
// Brackets
// ---------------------------------------------------------------------------------------

#[test]
fn win_probability_matches_the_linear_system() {
    for (a, c) in [(1i64, 1i64), (1, 5), (7, 3), (20, 20), (64, 1), (3, 60)] {
        for u in [0.5, 0.5 + 1e-13, 0.5 + 1e-7, 0.499, 0.3, 0.7, 0.05, 0.95] {
            // Solve p(z) = u p(z+1) + (1-u) p(z-1), p(-a) = 0, p(c) = 1 by elimination:
            // links[i] is p(i) / p(i+1), counting i from the lower barrier.
            let mut links = vec![0.0; (a + c) as usize];
            let mut r = 0.0;
            for link in links.iter_mut().skip(1) {
                r = u / (1.0 - (1.0 - u) * r);
                *link = r;
            }
            let p: f64 = links[a as usize..].iter().product();
            let got = win_probability(u, a, c);
            assert!((got - p).abs() < 1e-12, "a {a} c {c} u {u}: {got} vs {p}");
            assert!((0.0..=1.0).contains(&got));
        }
    }
}

#[test]
fn requested_edge_is_reached() {
    for (a, c) in [(10i64, 10i64), (5, 20), (20, 5), (1, 1)] {
        let (stop, target) = (8.0 * a as f64, 8.0 * c as f64);
        for share in [-0.95, -0.3, 0.0, 0.01, 0.5, 0.95] {
            let edge = if share < 0.0 {
                share * stop
            } else {
                share * target
            };
            let u = solve_u(edge, a, c, stop, target);
            assert!((0.0..=1.0).contains(&u));
            let got = expected_ticks(u, a, c, stop, target);
            assert!((got - edge).abs() < 1e-7, "{a}:{c} edge {edge} got {got}");
        }
    }
}

/// After the floor has locked, the peak is irrelevant for the rules but still visible in
/// traces and to strategies. From a peak of 2 the exact weights are 1/3, 1/6 and 1/10.
#[test]
fn peaks_after_the_lock_follow_their_exact_distribution() {
    let mut ph = plain_phase(PhaseKind::Funded);
    ph.floor.ref_kind = DdRef::Intraday;
    ph.floor.dd = 2.0;
    ph.floor.cap = Some(0.0);
    let s = strategy("tick_value = 1\nstop_ticks = 5\ntarget_ticks = 5\nstep_ticks = 1");
    let cfg = propfirm_simulator::Strategy::execution_config(&s, 1);
    let n = paths(300_000);
    for stepwise in [false, true] {
        let mut counts = [0usize; 6];
        for i in 0..n {
            let mut a = Account::default();
            let mut rng = Rng::from_seed(path_seed(seed(1) as u64, i));
            propfirm_simulator::core::account::run_trade(&ph, &cfg, &mut a, 1.0, |ctx| {
                if stepwise {
                    s.mdl.br.trade_stepwise(ctx, &mut rng);
                } else {
                    s.mdl.br.trade(ctx, &mut rng);
                }
            });
            if a.x == 0.0 {
                counts[a.m as usize] += 1;
            }
        }
        let total: usize = counts.iter().sum();
        assert_eq!(counts[0] + counts[1] + counts[5], 0, "{counts:?}");
        for (peak, weight) in [(2, 1.0 / 3.0), (3, 1.0 / 6.0), (4, 0.1)] {
            let p: f64 = weight / 0.6;
            let se = (p * (1.0 - p) / total as f64).sqrt();
            check_z(
                &format!("peak {peak} stepwise {stepwise}"),
                counts[peak] as f64 / total as f64,
                p,
                se,
            );
        }
    }
}

/// Highest price reached by losing trades, for strategies with and without an edge. The chance
/// to reach `j` before the stop is `win_probability(u, stop, j)`, which is tested above.
#[test]
fn peaks_of_losing_trades_follow_their_exact_distribution() {
    let n = paths(300_000);
    let mut ph = plain_phase(PhaseKind::Funded);
    ph.floor.ref_kind = DdRef::Intraday;
    ph.floor.dd = 1_000.0;
    let mut rep = Report::default();
    for (stop, target, edge) in [(5i64, 8i64, 0.0), (5, 8, 1.5), (6, 4, -1.0), (3, 12, 0.6)] {
        let s = strategy(&format!(
            "tick_value = 1\nstop_ticks = {stop}\ntarget_ticks = {target}\nstep_ticks = 1\nedge_ticks = {edge}"
        ));
        let cfg = propfirm_simulator::Strategy::execution_config(&s, 1);
        let u = solve_u(edge, stop, target, stop as f64, target as f64);
        for stepwise in [false, true] {
            let mut counts = vec![0usize; target as usize + 1];
            for i in 0..n {
                let mut a = Account::default();
                let mut rng = Rng::from_seed(path_seed(seed(6) as u64, i));
                propfirm_simulator::core::account::run_trade(&ph, &cfg, &mut a, 1.0, |ctx| {
                    if stepwise {
                        s.mdl.br.trade_stepwise(ctx, &mut rng);
                    } else {
                        s.mdl.br.trade(ctx, &mut rng);
                    }
                });
                counts[a.m as usize] += 1;
            }
            // Reaching `j` but not `j + 1`. Winning trades peak at the target itself.
            for j in 0..=target {
                let reach = |j: i64| match j {
                    0 => 1.0,
                    j if j > target => 0.0,
                    j => win_probability(u, stop, j),
                };
                let p = reach(j) - reach(j + 1);
                let share = counts[j as usize] as f64 / n as f64;
                let z = rep.probability(
                    &format!("{stop}:{target} edge {edge} peak {j} stepwise {stepwise}"),
                    share,
                    p,
                    n,
                );
                rep.joint(z);
            }
        }
    }
    rep.finish("peaks");
}

// ---------------------------------------------------------------------------------------
// Corridor tables
// ---------------------------------------------------------------------------------------

/// Probability of every outcome of a corridor, by brute-force propagation trade by trade.
fn corridor_masses(
    w: usize,
    start: usize,
    tpd: usize,
    p: f64,
    stop_at_top: bool,
    days: usize,
) -> Vec<(CorridorOutcome, f64)> {
    let mut live = vec![0.0; w + tpd + 1];
    live[start] = 1.0;
    let mut out = Vec::new();
    for day in 1..=days {
        let mut dead = 0.0;
        let mut done = 0.0;
        for _ in 0..tpd {
            let mut next = vec![0.0; w + tpd + 2];
            for (x, &mass) in live.iter().enumerate() {
                if mass == 0.0 {
                    continue;
                }
                for (y, q) in [(x + 1, mass * p), (x - 1, mass * (1.0 - p))] {
                    if y == 0 {
                        dead += q;
                    } else if stop_at_top && y >= w {
                        done += q;
                    } else {
                        next[y] += q;
                    }
                }
            }
            next.truncate(w + tpd + 1);
            live = next;
        }
        out.push((CorridorOutcome::Breach { days: day as u16 }, dead));
        if stop_at_top {
            out.push((
                CorridorOutcome::Upper {
                    days: day as u16,
                    overshoot: 0,
                },
                done,
            ));
        } else {
            for over in 0..=tpd {
                let mass = std::mem::take(&mut live[w + over]);
                out.push((
                    CorridorOutcome::Upper {
                        days: day as u16,
                        overshoot: over as u8,
                    },
                    mass,
                ));
            }
        }
    }
    for (state, &mass) in live.iter().enumerate() {
        out.push((
            CorridorOutcome::Survive {
                days: days as u16,
                state: state as u8,
            },
            mass,
        ));
    }
    out
}

/// Rebuilds the probability of each outcome from the slots of the alias table.
#[test]
fn alias_tables_hold_the_exact_probabilities() {
    let mut compared = 0;
    for (w, start) in [
        (2, 1),
        (3, 1),
        (3, 2),
        (4, 2),
        (7, 3),
        (16, 5),
        (33, 32),
        (64, 1),
    ] {
        for tpd in [1, 2, 3, 5, 8] {
            for p in [0.5, 0.25, 0.75, 0.6180339887, 0.05, 1.0 / 3.0] {
                for (stop_at_top, days) in [(true, 8), (false, 8), (true, 64), (false, 40)] {
                    let Some(table) = CorridorTable::build(w, start, tpd, p, stop_at_top, days)
                    else {
                        continue;
                    };
                    let horizon = table.max_days as usize;
                    let exact = corridor_masses(w, start, tpd, p, stop_at_top, horizon);
                    let mut left = table.outcome_probabilities();
                    let total: f64 = left.iter().map(|(_, q)| q).sum();
                    assert!((total - 1.0).abs() < 1e-9);
                    for (outcome, mass) in exact {
                        let got: f64 = left
                            .iter()
                            .filter(|(o, _)| *o == outcome)
                            .map(|(_, q)| q)
                            .sum();
                        assert!(
                            (got - mass).abs() < 1e-9,
                            "w {w} start {start} tpd {tpd} p {p}: {outcome:?} has {got}, exact {mass}"
                        );
                        left.retain(|(o, _)| *o != outcome);
                        compared += 1;
                    }
                    let extra: f64 = left.iter().map(|(_, q)| q).sum();
                    assert!(extra < 1e-9, "impossible outcomes {left:?}");
                }
            }
        }
    }
    assert!(compared > 10_000, "only {compared} outcomes compared");
}

#[test]
fn alias_sampling_follows_the_table() {
    let n = paths(400_000);
    for p in [0.25, 0.5, 0.75] {
        let table = CorridorTable::build(2, 1, 1, p, true, 1024).unwrap();
        let mut rng = Rng::from_seed(seed(3) as u64);
        let wins = (0..n)
            .filter(|_| matches!(table.sample(&mut rng), CorridorOutcome::Upper { .. }))
            .count();
        check_z(
            "upper exit",
            wins as f64 / n as f64,
            p,
            (p * (1.0 - p) / n as f64).sqrt(),
        );
    }
}

// ---------------------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------------------

struct Walk {
    /// Probability of a step at or below zero within `steps`.
    crossed: f64,
    /// Mean of the final position over surviving paths (not normalized).
    mean_alive: f64,
    /// Mean position at the first crossing (not normalized).
    mean_crossed: f64,
}

/// A Gaussian walk started at `a` and killed at or below zero, integrated on a grid.
fn killed_walk(a: f64, mu: f64, sigma: f64, steps: usize) -> Walk {
    let phi = |t: f64| (-0.5 * t * t).exp() / (2.0 * std::f64::consts::PI).sqrt();
    let h = sigma / 24.0;
    let top = a + (steps as f64) * mu.max(0.0) + 9.0 * sigma * (steps as f64).sqrt();
    let n = (top / h).ceil() as usize;
    // Midpoint grid on (0, top]; the density is smooth inside, so the rule converges fast.
    let y = |i: usize| (i as f64 + 0.5) * h;
    let mut dens: Vec<f64> = (0..n)
        .map(|i| phi((y(i) - a - mu) / sigma) / sigma)
        .collect();
    let below = |m: f64| {
        // Mass and first moment of N(m, sigma^2) at or below zero.
        let z = -m / sigma;
        let mass = normal_cdf(z);
        (mass, m * mass - sigma * phi(z))
    };
    let (mut crossed, mut mean_crossed) = below(a + mu);
    let reach = (9.0 * sigma / h) as usize;
    let kernel: Vec<f64> = (0..=2 * reach + 2)
        .map(|d| phi(((d as f64 - reach as f64 - 1.0) * h - mu) / sigma) / sigma * h)
        .collect();
    for _ in 1..steps {
        let mut next = vec![0.0; n];
        for (i, &f) in dens.iter().enumerate() {
            if f < 1e-18 {
                continue;
            }
            let mass = f * h;
            if y(i) < 9.0 * sigma - mu {
                let (p, m) = below(y(i) + mu);
                crossed += mass * p;
                mean_crossed += mass * m;
            }
            let lo = i.saturating_sub(reach + 1);
            let hi = (i + reach + 1).min(n - 1);
            for (j, slot) in next.iter_mut().enumerate().take(hi + 1).skip(lo) {
                *slot += f * kernel[j + reach + 1 - i];
            }
        }
        dens = next;
    }
    let mean_alive = dens.iter().enumerate().map(|(i, f)| f * h * y(i)).sum();
    Walk {
        crossed,
        mean_alive,
        mean_crossed,
    }
}

fn session(steps: usize, stop: f64, drift: f64, p_correct: f64) -> StrategyConfig {
    // One hour per step, so drift and volatility are per step.
    strategy(&format!(
        "model = session\ntick_value = 1\nvol_ticks_per_sqrt_hour = 100\nsteps = {steps}\n\
         hours = {steps}\nstop_ticks = {stop}\ndrift_ticks_per_hour = {drift}\np_correct = {p_correct}"
    ))
}

fn one_day_plan(dd: f64, trail: DdRef) -> Plan {
    let mut plan = funded_plan();
    plan.phases[0].floor.dd = dd;
    plan.phases[0].floor.ref_kind = trail;
    plan.phases[0].pay.min_days = 100;
    plan
}

/// The fast engine replaces the 48-step walk by a Brownian bridge. Compare it and
/// the stepwise engine with numerical integration for every barrier type.
#[test]
fn sessions_match_numerical_integration() {
    let n = paths(400_000);
    let mut rep = Report::default();
    let mut sd = 50;
    for steps in [1usize, 2, 8, 24] {
        for (barrier, drift, p_correct) in [
            (100.0, 0.0, 0.5),
            (250.0, 0.0, 0.5),
            (250.0, 20.0, 0.7),
            (60.0, 35.0, 0.0),
        ] {
            let walks = [drift, -drift].map(|mu| killed_walk(barrier, mu, 100.0, steps));
            let mix =
                |f: fn(&Walk) -> f64| p_correct * f(&walks[0]) + (1.0 - p_correct) * f(&walks[1]);
            let crossed = mix(|w| w.crossed);
            let mean = mix(|w| w.mean_alive + w.mean_crossed) - barrier;
            for kind in ["floor", "stop", "soft limit", "hard limit"] {
                let mut plan = one_day_plan(barrier, DdRef::Eod);
                let mut s = session(steps, 0.0, drift, p_correct);
                match kind {
                    "floor" => {}
                    "stop" => {
                        plan.phases[0].floor.dd = 1e7;
                        s = session(steps, barrier, drift, p_correct);
                    }
                    _ => {
                        plan.phases[0].floor.dd = 1e7;
                        plan.phases[0].daily.dll = barrier;
                        if kind == "hard limit" {
                            plan.phases[0].daily.action = DllAction::Hard;
                        }
                    }
                }
                // A stop fills at its level, the other barriers at the first price beyond it.
                let x_end = if kind == "stop" {
                    mix(|w| w.mean_alive) - barrier
                } else {
                    mean
                };
                sd += 2;
                for (engine, out) in [
                    ("fast", simulate(&plan, &s, opts(n, seed(sd), 1))),
                    (
                        "stepwise",
                        simulate_generic(&plan, &s, opts(n, seed(sd + 1), 1)),
                    ),
                ] {
                    let r = &out.results;
                    let tag = format!("{kind} {barrier} drift {drift} steps {steps} [{engine}]");
                    if matches!(kind, "floor" | "hard limit") {
                        let z =
                            rep.probability(&format!("{tag} breach"), r.frac_breach, crossed, n);
                        rep.joint(z);
                    }
                    let se = r.fair_game_se.max(1e-9);
                    rep.close(
                        &format!("{tag} mean"),
                        r.xend_per_funded,
                        x_end,
                        5.0 * se + 1e-3,
                    );
                    // Removing the fill gain restores the drift of the raw price.
                    if kind == "stop" {
                        rep.close(
                            &format!("{tag} adjusted mean"),
                            r.fair_game_adj,
                            mean,
                            5.0 * r.fair_game_adj_se + 1e-3,
                        );
                    }
                }
            }
        }
    }
    rep.finish("sessions");
}

/// Both engines must also agree when several barriers, costs and several days interact.
#[test]
fn session_engines_agree_on_combined_rules() {
    let n = paths(120_000);
    let mut sd = 900;
    let (mut sum, mut count) = (0.0, 0.0);
    for trail in [DdRef::Static, DdRef::Eod, DdRef::Intraday] {
        for (stop, dll) in [
            (0.0, 0.0),
            (150.0, 0.0),
            (0.0, 180.0),
            (150.0, 120.0),
            (300.0, 250.0),
        ] {
            for hard in [false, true] {
                for cap in [None, Some(0.0)] {
                    let mut ev = plain_phase(PhaseKind::Eval);
                    ev.floor.dd = 400.0;
                    ev.floor.ref_kind = trail;
                    ev.floor.cap = cap;
                    ev.daily.dll = dll;
                    ev.daily.action = if hard {
                        DllAction::Hard
                    } else {
                        DllAction::Soft
                    };
                    ev.gate.target = 600.0;
                    ev.gate.min_days = 2;
                    let mut funded = ev.clone();
                    funded.kind = PhaseKind::Funded;
                    funded.gate = Default::default();
                    funded.pay = plain_phase(PhaseKind::Funded).pay;
                    let plan = plan_of(vec![ev, funded]);
                    let mut s = session(6, stop, 10.0, 0.6);
                    s.cost_rt = 4.0;
                    s.slip_ticks = 1.0;
                    s.pol.contracts = 0.7;
                    sd += 2;
                    let a = simulate(&plan, &s, opts(n, seed(sd), 30)).results;
                    let b = simulate_generic(&plan, &s, opts(n, seed(sd + 1), 30)).results;
                    let share_se =
                        |x: f64, y: f64| ((x * (1.0 - x) + y * (1.0 - y)) / n as f64).sqrt();
                    for (what, x, y, se) in [
                        ("pass", a.pass_rate, b.pass_rate, a.pass_se.hypot(b.pass_se)),
                        ("ev", a.ev, b.ev, a.ev_se.hypot(b.ev_se)),
                        ("paid", a.p_paid, b.p_paid, share_se(a.p_paid, b.p_paid)),
                        (
                            "breach",
                            a.frac_breach,
                            b.frac_breach,
                            share_se(a.frac_breach, b.frac_breach),
                        ),
                        (
                            "adjusted",
                            a.fair_game_adj,
                            b.fair_game_adj,
                            a.fair_game_adj_se.hypot(b.fair_game_adj_se),
                        ),
                    ] {
                        let z = (x - y) / se.max(1e-9);
                        assert!(
                            z.abs() < 5.0,
                            "{trail:?} stop {stop} dll {dll} hard {hard} cap {cap:?} {what}: {x} vs {y} (z {z:.1})"
                        );
                        if what == "pass" {
                            sum += z * z;
                            count += 1.0;
                        }
                    }
                }
            }
        }
    }
    let joint: f64 = (sum - count) / f64::sqrt(2.0 * count);
    assert!(joint < 5.0, "mean z^2 {:.2}", sum / count);
}

/// For one normal step and a stop at half a standard deviation it is `pdf(0.5) - 0.5 cdf(-0.5)`.
#[test]
fn a_clamped_stop_is_worth_exactly_its_fill_advantage() {
    let n = paths(1_000_000);
    let out = simulate(
        &one_day_plan(1e6, DdRef::Static),
        &session(1, 50.0, 0.0, 0.5),
        opts(n, seed(4), 1),
    );
    let r = out.results;
    let gain =
        100.0 * ((-0.125f64).exp() / (2.0 * std::f64::consts::PI).sqrt() - 0.5 * normal_cdf(-0.5));
    assert!((gain - 19.779_656).abs() < 1e-5);
    check_z("raw residual", r.fair_game_check, gain, r.fair_game_se);
    check_z(
        "adjusted residual",
        r.fair_game_adj,
        0.0,
        r.fair_game_adj_se,
    );
}

// ---------------------------------------------------------------------------------------
// Stochastic volatility
// ---------------------------------------------------------------------------------------

fn vol(edit: impl FnOnce(&mut StochasticVolConfig)) -> StochasticVolModel {
    let mut cfg = StochasticVolConfig {
        vol_ticks_per_sqrt_hour: 10.0,
        hours: 4.0,
        step_ticks: 2.0,
        ..Default::default()
    };
    edit(&mut cfg);
    StochasticVolModel::new(cfg)
}

fn run_vol(model: &StochasticVolModel, n: usize, sd: i64) -> SimOutput {
    let s = coin_strategy();
    simulate_with(
        &one_day_plan(1e6, DdRef::Static),
        &s,
        model,
        opts(n, seed(sd), 1),
    )
}

/// Mean and variance of the final profit of one day, with their standard errors.
fn day_moments(out: &SimOutput) -> (f64, f64, f64) {
    let n = out.summary.n as f64;
    let mean = out.summary.sum_xw / n;
    let var = out.summary.sumsq_xw / n - mean * mean;
    (mean, (var / n).sqrt(), var)
}

#[test]
fn zero_volatility_means_no_noise() {
    for step_ticks in [0.01, 1.0, 1e6] {
        let flat = run_vol(
            &vol(|c| (c.vol_ticks_per_sqrt_hour, c.step_ticks) = (0.0, step_ticks)),
            200,
            1,
        );
        assert_eq!((flat.summary.sum_xw, flat.summary.sumsq_xw), (0.0, 0.0));
        // Drift alone gives the exact deterministic profit.
        let trend = vol(|c| {
            c.vol_ticks_per_sqrt_hour = 0.0;
            c.step_ticks = step_ticks;
            c.trend_ticks_per_hour = 7.0;
            (c.p_up, c.p_correct) = (1.0, 1.0);
        });
        let (mean, _, var) = day_moments(&run_vol(&trend, 200, 1));
        assert!(
            (mean - 28.0).abs() < 1e-9 && var.abs() < 1e-9,
            "{mean} {var}"
        );
    }
}

#[test]
fn daily_variance_does_not_depend_on_the_lattice() {
    let n = paths(200_000);
    for (i, step_ticks) in [0.5, 3.0, 25.0, 1e4].into_iter().enumerate() {
        let out = run_vol(&vol(|c| c.step_ticks = step_ticks), n, 20 + i as i64);
        let (mean, se, var) = day_moments(&out);
        check_z("mean", mean, 0.0, se);
        // Variance 10^2 * 4 hours; the estimate has relative error sqrt(2 / n).
        check_z("variance", var, 400.0, 400.0 * (2.0 / n as f64).sqrt());
    }
}

#[test]
fn trend_and_mean_reversion_match_their_closed_forms() {
    let n = paths(200_000);
    let (drift, kappa, t) = (6.0, 0.8f64, 4.0f64);
    // dy = (drift - kappa y) dt + sigma dW.
    let model = vol(|c| {
        c.trend_ticks_per_hour = drift;
        c.mr_kappa = kappa;
        (c.p_up, c.p_correct) = (1.0, 1.0);
    });
    let (mean, se, var) = day_moments(&run_vol(&model, n, 31));
    let decay = (-kappa * t).exp();
    check_z("OU mean", mean, drift / kappa * (1.0 - decay), se);
    let exact = 100.0 * (1.0 - decay * decay) / (2.0 * kappa);
    check_z("OU variance", var, exact, exact * (2.0 / n as f64).sqrt());

    // Direction calls: 70% right on trending days, coin flips on the 40% flat days.
    let model = vol(|c| {
        c.trend_ticks_per_hour = drift;
        (c.p_flat, c.p_correct) = (0.4, 0.7);
    });
    let (mean, se, _) = day_moments(&run_vol(&model, n, 32));
    check_z("informed mean", mean, 0.6 * 0.4 * drift * t, se);

    // Random trend strengths have mean one.
    for dist in [TrendDist::Exponential, TrendDist::HalfNormal] {
        let model = vol(|c| {
            c.trend_ticks_per_hour = drift;
            c.trend_dist = dist;
            (c.p_up, c.p_correct) = (1.0, 1.0);
        });
        let (mean, se, _) = day_moments(&run_vol(&model, n, 33));
        check_z(&format!("{dist:?} trend"), mean, drift * t, se);
    }
}

/// The jump count must be Poisson: several jumps per step are possible, and so is none.
#[test]
fn jumps_form_a_compound_poisson_process() {
    let n = paths(300_000);
    for (i, (rate, hours)) in [(0.25, 4.0), (0.5, 4.0), (100.0, 1.0)]
        .into_iter()
        .enumerate()
    {
        let lambda: f64 = rate * hours;
        let model = vol(|c| {
            (c.vol_ticks_per_sqrt_hour, c.hours) = (0.0, hours);
            (c.jump_rate, c.jump_ticks) = (rate, 3.0);
        });
        let out = run_vol(&model, n, 40 + i as i64);
        let (mean, se, var) = day_moments(&out);
        check_z("jump mean", mean, 0.0, se);
        // Fourth moment of the sum: 81 (lambda + 3 lambda^2).
        let var_se = 9.0 * ((lambda + 2.0 * lambda * lambda) / n as f64).sqrt();
        check_z("jump variance", var, 9.0 * lambda, var_se);
        if lambda < 5.0 {
            // P(sum = 0) = exp(-lambda) I0(lambda), from equal numbers of ups and downs.
            let (mut term, mut bessel) = (1.0, 0.0);
            for k in 1..60 {
                bessel += term;
                term *= (lambda / 2.0).powi(2) / f64::from(k * k);
            }
            let p = (-lambda).exp() * bessel;
            let count = Mutex::new(0usize);
            let probe = Recorder {
                inner: model,
                visit: |z: f64, _| *count.lock().unwrap() += usize::from(z == 0.0),
            };
            let s = coin_strategy();
            simulate_with(
                &one_day_plan(1e6, DdRef::Static),
                &s,
                &probe,
                opts(n, seed(45), 1),
            );
            let share = count.into_inner().unwrap() as f64 / n as f64;
            check_z("no net jump", share, p, (p * (1.0 - p) / n as f64).sqrt());
        }
    }
}

/// Passes the price move per contract and the position of every trade to `visit`.
struct Recorder<M, F> {
    inner: M,
    visit: F,
}

impl<M: MarketModel, F: Fn(f64, f64) + Sync + Send> MarketModel for Recorder<M, F> {
    type State = M::State;
    fn preflight(&self) -> Result<(), String> {
        self.inner.preflight()
    }
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        self.inner.max_entries_per_day(strategy_max)
    }
    fn scale_size(&self, want: f64, a: &Account, path_seed: u64, state: &mut M::State) -> f64 {
        self.inner.scale_size(want, a, path_seed, state)
    }
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        path_seed: u64,
        state: &mut M::State,
    ) {
        let x0 = ctx.account.x;
        self.inner.play_trade(ctx, rng, path_seed, state);
        (self.visit)((ctx.account.x - x0) / ctx.scale, ctx.contracts);
    }
}

/// Reports the profit of every trade together with the drift that the model booked for it.
struct DriftProbe<F> {
    inner: StochasticVolModel,
    visit: F,
}

impl<F: Fn(f64, f64) + Sync + Send> MarketModel for DriftProbe<F> {
    type State = <StochasticVolModel as MarketModel>::State;
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        path_seed: u64,
        state: &mut Self::State,
    ) {
        let (x0, drift) = (ctx.account.x, state.drift_funded);
        self.inner.play_trade(ctx, rng, path_seed, state);
        (self.visit)(ctx.account.x - x0, state.drift_funded - drift);
    }
}

#[test]
fn resting_limits_are_free_of_drift_bias() {
    let n = paths(300_000);
    // Without jumps the price is continuous: no overshoot, so the raw identity holds too.
    for (i, (tp, step)) in [
        (0.25, 1.0),
        (7.0, 3.0),
        (20.0, 8.0),
        (20.0, 100.0),
        (50.0, 0.7),
    ]
    .into_iter()
    .enumerate()
    {
        let model = vol(|c| {
            (c.tp_dollars, c.clamp_tp, c.step_ticks) = (tp, true, step);
        });
        let r = run_vol(&model, n, 60 + i as i64).results;
        check_z(
            &format!("tp {tp} step {step}"),
            r.fair_game_check,
            0.0,
            r.fair_game_se,
        );
        check_z("adjusted", r.fair_game_adj, 0.0, r.fair_game_adj_se);
    }
    // Jumps carry the price through the limit. The account gives that up, by a known amount.
    let model = vol(|c| {
        (c.tp_dollars, c.clamp_tp) = (15.0, true);
        (c.jump_rate, c.jump_ticks) = (1.0, 25.0);
    });
    let r = run_vol(&model, n, 70).results;
    assert!(
        r.fair_game_check < -20.0 * r.fair_game_se,
        "{}",
        r.fair_game_check
    );
    check_z(
        "adjusted with jumps",
        r.fair_game_adj,
        0.0,
        r.fair_game_adj_se,
    );
    // Without the clamp the trade books the price it saw.
    let model = vol(|c| {
        c.tp_dollars = 15.0;
        (c.jump_rate, c.jump_ticks) = (1.0, 25.0);
    });
    let r = run_vol(&model, n, 71).results;
    check_z(
        "unclamped with jumps",
        r.fair_game_check,
        0.0,
        r.fair_game_se,
    );
}

/// Chance that a price with the given trend and volatility touches `level` within `hours`: the
/// integral of the first-passage density.
fn touch_probability(trend: f64, sigma: f64, level: f64, hours: f64) -> f64 {
    let n = 20_000;
    let h = hours / f64::from(n);
    let density = |i: i32| {
        let t = h * f64::from(i);
        let gap = level - trend * t;
        let peak = level / (sigma * (2.0 * std::f64::consts::PI * t * t * t).sqrt());
        peak * (-gap * gap / (2.0 * sigma * sigma * t)).exp()
    };
    // Simpson's rule. The density vanishes at time zero.
    let inner: f64 = (1..n)
        .map(|i| density(i) * if i % 2 == 1 { 4.0 } else { 2.0 })
        .sum();
    (inner + density(n)) * h / 3.0
}

/// Plays one trade per path with a limit at `tp`. Checks the share of paths that touch it against
/// `exact`, and that the profit is nothing but the drift up to that moment.
fn check_limit(rep: &mut Report, label: &str, model: StochasticVolModel, exact: f64, sd: i64) {
    let n = paths(400_000);
    let tp = model.cfg.tp_dollars;
    // Hits, then the sum and the squares of the profit beyond the drift.
    let seen = Mutex::new((0usize, 0.0, 0.0));
    let probe = DriftProbe {
        inner: model,
        visit: |gain: f64, drift: f64| {
            let mut seen = seen.lock().unwrap();
            seen.0 += usize::from((gain - tp).abs() < 1e-6);
            seen.1 += gain - drift;
            seen.2 += (gain - drift) * (gain - drift);
        },
    };
    let plan = one_day_plan(1e6, DdRef::Static);
    simulate_with(&plan, &coin_strategy(), &probe, opts(n, seed(sd), 1));
    let nf = n as f64;
    let (hits, sum, squares) = seen.into_inner().unwrap();
    // Away from the limit the price moves by coin flips. With 64 of them a day that shifts the
    // share by up to 0.0012 (measured with four million paths); with 1024 it cannot be seen.
    let tolerance = 5.0 * (exact * (1.0 - exact) / nf).sqrt() + 5.0 / nf + 0.002;
    rep.close(label, hits as f64 / nf, exact, tolerance);
    rep.close(
        &format!("{label}: profit beyond the drift"),
        sum / nf,
        0.0,
        5.0 * squares.sqrt() / nf + 1e-9,
    );
}

/// Without a trend the chance to touch a limit within the time `t` is `2 cdf(-tp / sd(t))` by the
/// reflection principle.
///
/// The trade ends at the flat exit, from one step after the entry up to the close. Close to the
/// limit the order must not get more time than that.
#[test]
fn limits_match_the_reflection_principle() {
    let mut rep = Report::default();
    let (mut sd, sigma) = (80, 10.0);
    for (step, steps) in [(1e4, 64.0f64), (2.0, 100.0)] {
        for flat in [1.0, 2.0, 5.0, 16.0, steps] {
            let noise = sigma * (4.0 / steps).sqrt();
            let spread = noise * flat.sqrt();
            for tp in [0.01, 0.05, 0.5, 0.9, 1.0, 1.5, 3.7]
                .map(|z| z * noise)
                .into_iter()
                .chain([0.5, 1.0, 2.0].map(|z| z * spread + 0.01))
            {
                let model = vol(|c| {
                    (c.vol_ticks_per_sqrt_hour, c.hours, c.step_ticks) = (sigma, 4.0, step);
                    (c.tp_dollars, c.clamp_tp) = (tp, true);
                    (c.flat_exit_frac, c.flat_band) = (flat / steps, 1e6);
                });
                let exact = 2.0 * normal_cdf(-tp / spread);
                sd += 1;
                let label = format!("{flat} of {steps} steps, limit {tp:.3}");
                check_limit(&mut rep, &label, model, exact, sd);
            }
        }
    }
    rep.finish("limits without a trend");
}

/// A limit order in a trending market is reached as often as the first-passage formula says.
///
/// The strong trends move the price by more than its noise in each of the 64 steps, so that a
/// limit is often reached during the last step or just missed. Such an order must not go on
/// working after the session has closed.
#[test]
fn limits_with_a_trend_match_the_first_passage_formula() {
    let mut rep = Report::default();
    let mut sd = 90;
    let sigma = 8.0;
    // `ratio` is the drift of a step in units of its noise.
    for ratio in [-0.05, 0.02, 0.2, 0.5, 1.0, 1.67, 3.0, 10.0] {
        let trend = ratio * sigma * 8.0;
        for tp in [-2.0, -1.0, 0.03, 0.2, 1.0, 2.0].map(|z| trend + z * sigma) {
            if tp <= 0.0 {
                continue;
            }
            let model = vol(|c| {
                (c.vol_ticks_per_sqrt_hour, c.hours, c.step_ticks) = (sigma, 1.0, 1e4);
                (c.trend_ticks_per_hour, c.p_up, c.p_correct) = (trend, 1.0, 1.0);
                (c.tp_dollars, c.clamp_tp) = (tp, true);
            });
            let exact = touch_probability(trend, sigma, tp, 1.0);
            sd += 1;
            let label = format!("drift {ratio} per step, limit {tp:.2}");
            check_limit(&mut rep, &label, model, exact, sd);
        }
    }
    rep.finish("limits with a trend");
}

/// A mean-reverting price that starts away from its mean touches the mean with twice the chance
/// to end beyond it, by symmetry.
#[test]
fn limits_at_the_mean_of_a_reverting_price_match_the_reflection_principle() {
    let mut rep = Report::default();
    let sigma = 8.0;
    for (i, (kappa, mean)) in [
        (0.3, 5.0),
        (1.0, 5.0),
        (3.0, 12.0),
        (3.0, 20.0),
        (8.0, 15.0),
    ]
    .into_iter()
    .enumerate()
    {
        let model = vol(|c| {
            (c.vol_ticks_per_sqrt_hour, c.hours, c.step_ticks) = (sigma, 1.0, 0.5);
            (c.trend_ticks_per_hour, c.p_up, c.p_correct) = (kappa * mean, 1.0, 1.0);
            (c.mr_kappa, c.tp_dollars, c.clamp_tp) = (kappa, mean, true);
        });
        let left = mean * (-kappa).exp();
        let spread = sigma * ((1.0 - (-2.0 * kappa).exp()) / (2.0 * kappa)).sqrt();
        let exact = 2.0 * normal_cdf(-left / spread);
        let label = format!("reversion {kappa} towards {mean}");
        check_limit(&mut rep, &label, model, exact, 140 + i as i64);
    }
    rep.finish("limits with mean reversion");
}

/// Many limit levels together reveal a bias that is too small to show in any one of them.
#[test]
fn limits_are_jointly_free_of_drift_bias() {
    let mut rep = Report::default();
    let n = paths(400_000);
    for i in 1..=32 {
        let tp = 0.93 * f64::from(i);
        let model = vol(|c| (c.tp_dollars, c.clamp_tp, c.step_ticks) = (tp, true, 1e4));
        let r = run_vol(&model, n, 600 + i64::from(i)).results;
        let z = r.fair_game_check / r.fair_game_se;
        rep.close(&format!("tp {tp}"), z, 0.0, 5.0);
        rep.joint(z);
    }
    rep.finish("limits");
}

/// Rules of one day on a price that moves by one dollar per step, 64 steps a day.
#[derive(Debug, Clone, Copy, Default)]
struct Lattice {
    dd: f64,
    intraday: bool,
    lock: Option<f64>,
    dll: f64,
    stop: f64,
    target: f64,
    /// Exit at half time when the result is within this many dollars of zero.
    flat: Option<f64>,
}

impl Lattice {
    /// Exact chance of a breach and mean squared result, over all positions and peaks.
    fn solve(&self) -> (f64, f64) {
        const N: usize = 64;
        // live[x + N][peak]
        let mut live = vec![vec![0.0f64; N + 1]; 2 * N + 1];
        live[N][0] = 1.0;
        let (mut breach, mut square) = (0.0, 0.0);
        for step in 1..=N {
            let mut next = vec![vec![0.0f64; N + 1]; 2 * N + 1];
            for (i, row) in live.iter().enumerate() {
                for (peak, &mass) in row.iter().enumerate().filter(|(_, m)| **m > 0.0) {
                    for j in [i - 1, i + 1] {
                        let q = 0.5 * mass;
                        let x = j as f64 - N as f64;
                        let peak = if self.intraday {
                            peak.max(j.saturating_sub(N))
                        } else {
                            peak
                        };
                        let floor = (peak as f64 - self.dd).min(self.lock.unwrap_or(f64::INFINITY));
                        let done = (self.dll > 0.0 && x <= -self.dll)
                            || (self.stop > 0.0 && x <= -self.stop)
                            || (self.target > 0.0 && x >= self.target)
                            || (step == N / 2 && self.flat.is_some_and(|band| x.abs() <= band))
                            || step == N;
                        if x <= floor {
                            breach += q;
                            square += q * x * x;
                        } else if done {
                            square += q * x * x;
                        } else {
                            next[j][peak] += q;
                        }
                    }
                }
            }
            live = next;
        }
        (breach, square)
    }
}

/// The model jumps over up to 64 price steps at once when no barrier is within reach. A jump
/// must never pass a stop, a limit, a floor or a new peak that raises the floor.
#[test]
fn leaps_match_an_exact_calculation_on_the_lattice() {
    let mut rep = Report::default();
    let n = paths(100_000);
    let mut sd = 2_000;
    for (dd, intraday, lock) in [
        (6.0, false, None),
        (9.5, false, None),
        (5.0, true, None),
        (8.5, true, None),
        (14.0, true, None),
        (8.0, true, Some(0.0)),
        (8.0, true, Some(-4.0)),
        (9.0, true, Some(3.0)),
        (60.0, true, None),
    ] {
        for (dll, stop, target, flat) in [
            (0.0, 0.0, 0.0, None),
            (4.0, 0.0, 0.0, None),
            (0.0, 5.5, 7.0, None),
            (0.0, 0.0, 11.0, Some(2.0)),
            (7.0, 0.0, 3.0, Some(5.0)),
        ] {
            let case = Lattice {
                dd,
                intraday,
                lock,
                dll,
                stop,
                target,
                flat,
            };
            let (breach, square) = case.solve();
            let mut plan = one_day_plan(
                dd,
                if intraday {
                    DdRef::Intraday
                } else {
                    DdRef::Static
                },
            );
            plan.phases[0].floor.cap = lock;
            plan.phases[0].daily.dll = dll;
            let model = vol(|c| {
                (c.vol_ticks_per_sqrt_hour, c.hours, c.step_ticks) = (8.0, 1.0, 1e4);
                (c.sl_dollars, c.tp_dollars) = (stop, target);
                (c.flat_exit_frac, c.flat_band) =
                    (if flat.is_some() { 0.5 } else { 0.0 }, flat.unwrap_or(0.0));
            });
            sd += 1;
            let s = coin_strategy();
            let out = simulate_with(&plan, &s, &model, opts(n, seed(sd), 1));
            let z = rep.probability(&format!("{case:?}"), out.results.frac_breach, breach, n);
            rep.joint(z);
            // The result never exceeds 64, usually it stays below 30.
            let mean = out.summary.sumsq_xw / n as f64;
            rep.close(
                &format!("{case:?} square"),
                mean,
                square,
                5.0 * 1.5 * square / (n as f64).sqrt() + 0.02,
            );
        }
    }
    rep.finish("lattice leaps");
}

/// A target that the lattice meets except for a rounding-sized difference is met, whether the
/// price gets there by a single move, by a leap of many moves or by a jump. A resting limit
/// (`clamp_tp`) does not depend on the lattice; see `limits_match_the_reflection_principle`.
#[test]
fn a_target_is_reached_the_same_way_by_moves_leaps_and_jumps() {
    let n = paths(40_000).min(40_000);
    for (jump_rate, jump_ticks) in [(0.0, 0.0), (3.0, 2.0)] {
        for target in [2.0, 3.0, 7.0, 12.0] {
            let run = |offset: f64| {
                // Moves of exactly $1, for which the tolerance is 1.01e-7.
                let model = vol(|c| {
                    (c.vol_ticks_per_sqrt_hour, c.hours, c.step_ticks) = (8.0, 1.0, 1e4);
                    (c.jump_rate, c.jump_ticks) = (jump_rate, jump_ticks);
                    c.tp_dollars = target + offset;
                });
                run_vol(&model, n, 77).summary
            };
            let what = format!("target {target} jumps {jump_rate}");
            let exact = run(0.0);
            for offset in [-5e-8, 5e-8, 9e-8] {
                let near = run(offset);
                let gap = (near.sumsq_xw - exact.sumsq_xw).abs() / n as f64;
                assert!(
                    gap < 1e-4,
                    "{what} offset {offset}: E[x^2] differs by {gap}"
                );
            }
            // A target that is really further away needs one more move.
            let next = run(0.5);
            assert!(next.sumsq_xw > exact.sumsq_xw, "{what}");
        }
    }
}

/// Random volatility must not change the average daily variance.
#[test]
fn random_volatility_keeps_the_mean_variance() {
    let n = paths(1_000_000);
    for (i, (eta, phi)) in [(0.3, 0.0), (0.3, 0.7), (0.5, 0.0), (0.5, 0.9)]
        .into_iter()
        .enumerate()
    {
        let model = vol(|c| (c.vol_of_vol, c.vol_phi, c.step_ticks) = (eta, phi, 1e4));
        let (mean, se, var) = day_moments(&run_vol(&model, n, 700 + i as i64));
        check_z("mean", mean, 0.0, se);
        // E[x^4] = 3 * 400^2 * exp(4 eta^2) for a lognormal multiplier with E[v^2] = 1.
        let var_se = 400.0 * ((3.0 * (4.0 * eta * eta).exp() - 1.0) / n as f64).sqrt();
        check_z(&format!("variance eta {eta} phi {phi}"), var, 400.0, var_se);
    }
}

#[test]
fn volatility_state_has_the_documented_statistics() {
    let n = paths(200_000);
    for (phi, r2) in [(0.7, 0.4), (0.9, 0.9), (0.5, 0.0)] {
        let eta = 0.4;
        let mut v = VolState::default();
        let (mut m2, mut lag, mut cross, mut v2, mut last) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for day in 0..n as i64 {
            v.advance(eta, phi, r2, 99, day);
            m2 += v.g_curr * v.g_curr;
            lag += v.g_curr * last;
            cross += v.g_curr * v.g_pred;
            v2 += (2.0 * (eta * v.g_curr - eta * eta)).exp();
            last = v.g_curr;
        }
        let nf = n as f64;
        // Autocorrelation inflates the errors by about (1 + phi) / (1 - phi).
        let tol = 6.0 * ((1.0f64 + phi) / (1.0 - phi) * 2.0 / nf).sqrt();
        let r2_eff = f64::min(r2, phi * phi);
        for (what, got, want) in [
            ("variance", m2 / nf, 1.0),
            ("lag-1 autocorrelation", lag / nf, phi),
            ("forecast correlation", cross / nf, r2_eff.sqrt()),
            ("mean squared multiplier", v2 / nf, 1.0),
        ] {
            assert!(
                (got - want).abs() < tol,
                "phi {phi} r2 {r2} {what}: {got} vs {want}"
            );
        }
    }
}

/// Targeting changes the position, never the market, for both the AR(1) and the IID variant.
#[test]
fn volatility_targeting_moves_the_size_and_not_the_market() {
    for phi in [0.0, 0.72] {
        let days = |mode: VolTargetMode| {
            let model = vol(|c| {
                (c.vol_of_vol, c.vol_r2, c.vol_phi, c.vol_target) = (0.5, 0.45, phi, mode);
            });
            let seen = Mutex::new(Vec::new());
            let probe = Recorder {
                inner: model,
                visit: |z, size| seen.lock().unwrap().push((z, size)),
            };
            let mut plan = one_day_plan(1e7, DdRef::Static);
            plan.phases[0].sizing.rows[0].minis = 1e6;
            plan.phases[0].sizing.micro_ratio = 1e6;
            let mut s = coin_strategy();
            s.pol.contracts = 10.0;
            let mut o = opts(20, 7, 60);
            o.threads = 1;
            simulate_with(&plan, &s, &probe, o);
            let seen = seen.into_inner().unwrap();
            assert_eq!(seen.len(), 1_200);
            seen
        };
        let off = days(VolTargetMode::Off);
        let symmetric = days(VolTargetMode::Symmetric);
        let crash = days(VolTargetMode::CrashCap);
        let (mut up, mut down) = (0, 0);
        for ((a, s), c) in off.iter().zip(&symmetric).zip(&crash) {
            assert!(
                (a.0 - s.0).abs() < 1e-6 && (a.0 - c.0).abs() < 1e-6,
                "the market moved: {a:?} {s:?} {c:?}"
            );
            assert_eq!(a.1, 10.0);
            // The crash cap only ever cuts, and then by the same factor.
            assert!((c.1 - s.1.min(10.0)).abs() < 1e-5, "{s:?} {c:?}");
            up += i32::from(s.1 > 10.0);
            down += i32::from(s.1 < 10.0);
        }
        assert!(up > 100 && down > 100, "sizes never moved: {up} {down}");
    }
}

#[test]
fn stochastic_accounts_are_fair_games_under_every_floor() {
    let n = paths(60_000);
    for (i, trail) in [DdRef::Static, DdRef::Eod, DdRef::Intraday]
        .into_iter()
        .enumerate()
    {
        let model = vol(|c| {
            (c.vol_of_vol, c.vol_phi, c.vol_target) = (0.4, 0.7, VolTargetMode::Symmetric);
            (c.jump_rate, c.jump_ticks) = (0.5, 12.0);
            (c.tp_dollars, c.sl_dollars, c.clamp_tp) = (18.0, 15.0, true);
            (c.flat_exit_frac, c.flat_band) = (0.5, 4.0);
        });
        let mut plan = one_day_plan(60.0, trail);
        plan.phases[0].floor.cap = Some(0.0);
        plan.phases[0].daily.dll = 25.0;
        plan.phases[0].pay.min_days = 2;
        plan.phases[0].pay.min = 20.0;
        let s = coin_strategy();
        let r = simulate_with(&plan, &s, &model, opts(n, seed(90 + i as i64), 25)).results;
        assert!(r.p_paid > 0.05 && r.frac_breach > 0.05, "{r:?}");
        check_z(
            &format!("{trail:?}"),
            r.fair_game_adj,
            0.0,
            r.fair_game_adj_se,
        );
    }
}
