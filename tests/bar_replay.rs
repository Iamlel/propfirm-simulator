//! Bar replay against hand-computed cases and an independent reference.

mod common;

use std::sync::Mutex;

use common::{coin_strategy, funded_plan, opts, paths, seed};
use propfirm_simulator::{
    Bar, BarReplayConfig, BarReplayModel, DayBars, DdRef, DllAction, EndReason, IntrabarOrder,
    MarketModel, PathRecord, Plan, ReplayMode, Rng, TradeContext, simulate_with, try_simulate_with,
    try_trace_path_with,
};

const ORDERS: [IntrabarOrder; 3] = [
    IntrabarOrder::Conservative,
    IntrabarOrder::AdverseFirst,
    IntrabarOrder::FavorableFirst,
];

fn bar(low: f64, high: f64, close: f64) -> Bar {
    Bar {
        low_ticks: low,
        high_ticks: high,
        close_ticks: close,
    }
}

fn day(bars: Vec<Bar>) -> DayBars {
    DayBars {
        date: String::new(),
        bars,
    }
}

fn rules(dd: f64, trail: DdRef) -> Plan {
    let mut plan = funded_plan();
    plan.phases[0].floor.dd = dd;
    plan.phases[0].floor.ref_kind = trail;
    plan.phases[0].pay.min_days = 1_000_000;
    plan
}

fn replay(plan: &Plan, tape: Vec<DayBars>, cfg: BarReplayConfig) -> PathRecord {
    let days = tape.len() as i64 + 5;
    let s = coin_strategy();
    try_trace_path_with(
        plan,
        &s,
        &BarReplayModel::new(tape, cfg),
        opts(1, 1, days),
        0,
    )
    .expect("valid replay")
    .1
}

/// One bar with low -5, high +10 and close +5 on a $10 intraday trailing drawdown. The bar alone does not say whether the account survived.
#[test]
fn an_ambiguous_bar_depends_on_the_assumed_order() {
    let run = |intrabar| {
        let cfg = BarReplayConfig {
            intrabar,
            ..Default::default()
        };
        let r = replay(
            &rules(10.0, DdRef::Intraday),
            vec![day(vec![bar(-5.0, 10.0, 5.0)])],
            cfg,
        );
        (r.reason, r.x_end)
    };
    assert_eq!(run(IntrabarOrder::AdverseFirst), (EndReason::Horizon, 5.0));
    assert_eq!(
        run(IntrabarOrder::FavorableFirst),
        (EndReason::Breach, -5.0)
    );
    assert_eq!(run(IntrabarOrder::Conservative), (EndReason::Breach, -5.0));
    assert_eq!(
        BarReplayConfig::default().intrabar,
        IntrabarOrder::Conservative
    );
}

/// When one bar holds both the stop and the target, the default must assume the stop.
#[test]
fn a_bar_with_stop_and_target_is_a_loss_by_default() {
    for (order, expected) in ORDERS.into_iter().zip([-20.0, -20.0, 30.0]) {
        let cfg = BarReplayConfig {
            tp_dollars: 30.0,
            sl_dollars: 20.0,
            intrabar: order,
            ..Default::default()
        };
        let r = replay(
            &rules(1_000.0, DdRef::Static),
            vec![day(vec![bar(-25.0, 40.0, 10.0)])],
            cfg,
        );
        assert_eq!(r.x_end, expected, "{order:?}");
    }
}

#[test]
fn stops_never_fill_at_a_price_the_bar_did_not_trade() {
    let cfg = BarReplayConfig {
        sl_dollars: 20.0,
        ..Default::default()
    };
    let plan = rules(1_000.0, DdRef::Static);
    // Gap through the stop: the best price of the bar is -30.
    assert_eq!(
        replay(
            &plan,
            vec![day(vec![bar(-5.0, 5.0, 0.0), bar(-50.0, -30.0, -40.0)])],
            cfg
        )
        .x_end,
        -30.0
    );
    // Touched inside the bar: filled at the level.
    assert_eq!(
        replay(&plan, vec![day(vec![bar(-50.0, 5.0, -40.0)])], cfg).x_end,
        -20.0
    );
    // The same tape is a gain for a short.
    let short = BarReplayConfig {
        direction: -1.0,
        ..cfg
    };
    assert_eq!(
        replay(&plan, vec![day(vec![bar(-50.0, 5.0, -40.0)])], short).x_end,
        40.0
    );
    // Resting limits fill at their level, never better.
    let limit = BarReplayConfig {
        tp_dollars: 10.0,
        ..Default::default()
    };
    assert_eq!(
        replay(&plan, vec![day(vec![bar(25.0, 50.0, 30.0)])], limit).x_end,
        10.0
    );
}

/// A bar that opens beyond the target fills the order. The account never holds a position at the
/// prices of that bar, so they must not raise a trailing floor.
#[test]
fn a_gap_through_the_target_does_not_raise_the_floor() {
    for direction in [1.0, -1.0] {
        let bar = |low: f64, high: f64, close: f64| {
            if direction > 0.0 {
                bar(low, high, close)
            } else {
                bar(-high, -low, -close)
            }
        };
        for (order, dd) in ORDERS.into_iter().flat_map(|o| [(o, 100.0), (o, 200.0)]) {
            let cfg = BarReplayConfig {
                direction,
                tp_dollars: 50.0,
                intrabar: order,
                ..Default::default()
            };
            let plan = rules(dd, DdRef::Intraday);
            let gap = day(vec![bar(-5.0, 5.0, 0.0), bar(150.0, 200.0, 180.0)]);
            let r = replay(&plan, vec![gap.clone()], cfg);
            assert_eq!((r.reason, r.x_end), (EndReason::Horizon, 50.0), "{order:?}");
            // The floor of the next day trails the balance of 50, not the high of the gap.
            for (fall, expected) in [(dd - 1.0, EndReason::Horizon), (dd, EndReason::Breach)] {
                let next = day(vec![bar(-fall, 0.0, 0.0)]);
                let r = replay(&plan, vec![gap.clone(), next], cfg);
                assert_eq!(r.reason, expected, "{order:?} drawdown {dd} fall {fall}");
            }
        }
    }
}

/// A plain re-implementation of the rules for one contract, one trade per day, no costs.
fn reference(
    tape: &[DayBars],
    cfg: &BarReplayConfig,
    dd: f64,
    trail: DdRef,
    cap: f64,
    dll: f64,
    hard: bool,
) -> (EndReason, f64) {
    let (mut x, mut peak) = (0.0f64, 0.0f64);
    for day in tape {
        let open = x;
        let level = |on: f64, v: f64, off: f64| if on > 0.0 { v } else { off };
        let target = level(cfg.tp_dollars, open + cfg.tp_dollars, f64::INFINITY);
        let stop = level(cfg.sl_dollars, open - cfg.sl_dollars, f64::NEG_INFINITY);
        // All prices of the day in order, with a flag for exits by the trader.
        let mut marks = Vec::new();
        for (i, b) in day.bars.iter().enumerate() {
            let (worst, best) = if cfg.direction > 0.0 {
                (open + b.low_ticks, open + b.high_ticks)
            } else {
                (open - b.high_ticks, open - b.low_ticks)
            };
            let good = if best >= target {
                (if cfg.clamp_tp { target } else { best }, true)
            } else {
                (best, false)
            };
            let bad = if worst >= target {
                // The order was filled before the account could see any price of this bar.
                good
            } else if worst <= stop {
                (stop.min(best), true)
            } else {
                (worst, false)
            };
            match cfg.intrabar {
                IntrabarOrder::Conservative => marks.extend([bad, good, bad]),
                IntrabarOrder::AdverseFirst => marks.extend([bad, good]),
                IntrabarOrder::FavorableFirst => marks.extend([good, bad]),
            }
            marks.push((
                open + cfg.direction * b.close_ticks,
                i + 1 == day.bars.len(),
            ));
        }
        for (price, exit) in marks {
            x = price;
            if trail == DdRef::Intraday {
                peak = peak.max(price);
            }
            if price <= (peak - dd).min(cap) {
                return (EndReason::Breach, x);
            }
            if dll > 0.0 && price - open <= -dll {
                if hard {
                    return (EndReason::Breach, x);
                }
                break;
            }
            if exit {
                break;
            }
        }
        if trail == DdRef::Eod {
            peak = peak.max(x);
        }
    }
    (EndReason::Horizon, x)
}

#[test]
fn random_tapes_match_the_reference() {
    let mut rng = Rng::from_seed(77);
    let mut pick = |n: u64| (rng.next_u64() % n) as f64;
    let mut seen = [0usize; 2];
    for case in 0..6_000 {
        let tape: Vec<DayBars> = (0..1 + pick(6) as usize)
            .map(|_| {
                let mut price = 0.0;
                let bars = (0..1 + pick(5) as usize)
                    .map(|_| {
                        let open = price + pick(5) * 5.0 - 10.0;
                        let (low, high) = (open - pick(12) * 5.0, open + pick(12) * 5.0);
                        price = low + pick(((high - low) / 5.0) as u64 + 1) * 5.0;
                        bar(low, high, price)
                    })
                    .collect();
                day(bars)
            })
            .collect();
        let trail = [DdRef::Static, DdRef::Eod, DdRef::Intraday][case % 3];
        let cfg = BarReplayConfig {
            direction: if pick(2) == 0.0 { 1.0 } else { -1.0 },
            tp_dollars: [0.0, 15.0, 40.0][pick(3) as usize],
            sl_dollars: [0.0, 10.0, 35.0][pick(3) as usize],
            clamp_tp: pick(4) != 0.0,
            mode: ReplayMode::Sequential,
            intrabar: ORDERS[pick(3) as usize],
        };
        let dd = 20.0 + 10.0 * pick(8);
        let cap = [f64::INFINITY, 0.0, 15.0][pick(3) as usize];
        let dll = [0.0, 25.0][pick(2) as usize];
        let hard = pick(2) == 0.0;
        // A floor cap needs room below the start.
        let mut plan = rules(dd, trail);
        plan.phases[0].floor.cap = cap.is_finite().then_some(cap);
        plan.phases[0].daily.dll = dll;
        plan.phases[0].daily.action = if hard {
            DllAction::Hard
        } else {
            DllAction::Soft
        };
        if plan.validate("case").is_err() {
            continue;
        }
        let r = replay(&plan, tape.clone(), cfg);
        let expected = reference(&tape, &cfg, dd, trail, cap, dll, hard);
        assert_eq!(
            (r.reason, r.x_end),
            expected,
            "case {case}: {trail:?} dd {dd} cap {cap} dll {dll} hard {hard} {cfg:?}\n{tape:?}"
        );
        seen[usize::from(r.reason == EndReason::Breach)] += 1;
    }
    assert!(seen[0] > 1_000 && seen[1] > 1_000, "{seen:?}");
}

struct DayLog<'a>(BarReplayModel, &'a Mutex<Vec<f64>>);

impl MarketModel for DayLog<'_> {
    type State = <BarReplayModel as MarketModel>::State;
    fn max_entries_per_day(&self, strategy_max: i64) -> i64 {
        self.0.max_entries_per_day(strategy_max)
    }
    fn is_exhausted(&self, day_idx: usize, state: &Self::State) -> bool {
        self.0.is_exhausted(day_idx, state)
    }
    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        path_seed: u64,
        state: &mut Self::State,
    ) {
        let x0 = ctx.account.x;
        self.0.play_trade(ctx, rng, path_seed, state);
        self.1.lock().unwrap().push(ctx.account.x - x0);
    }
}

/// Bootstrap blocks are runs of consecutive sessions that start uniformly on the tape, and
/// a direction of zero picks long or short with equal chances.
#[test]
fn block_bootstrap_and_random_direction() {
    let (sessions, block) = (7usize, 3usize);
    // Session `i` always moves by `i + 1`, so the result identifies the session.
    let tape: Vec<DayBars> = (0..sessions)
        .map(|i| {
            let v = (i + 1) as f64;
            day(vec![bar(v, v, v)])
        })
        .collect();
    let cfg = BarReplayConfig {
        direction: 0.0,
        mode: ReplayMode::BlockBootstrap { block_len: block },
        ..Default::default()
    };
    let log = Mutex::new(Vec::new());
    let n = paths(40_000);
    let s = coin_strategy();
    let mut o = opts(n, seed(3), block as i64 * 2);
    o.threads = 1;
    simulate_with(
        &rules(1e9, DdRef::Static),
        &s,
        &DayLog(BarReplayModel::new(tape, cfg), &log),
        o,
    );
    let log = log.into_inner().unwrap();
    assert_eq!(log.len(), n * block * 2);
    let mut starts = vec![0usize; sessions];
    let mut longs = 0usize;
    for run in log.chunks(block) {
        let first = run[0].abs() as usize - 1;
        starts[first] += 1;
        for (i, v) in run.iter().enumerate() {
            assert_eq!(v.abs() as usize - 1, (first + i) % sessions, "{run:?}");
            longs += usize::from(*v > 0.0);
        }
    }
    let e = (2 * n) as f64 / sessions as f64;
    let chi2: f64 = starts.iter().map(|&c| (c as f64 - e).powi(2) / e).sum();
    assert!(chi2 < 40.0, "starts are not uniform: {starts:?}");
    let share = longs as f64 / log.len() as f64;
    assert!(
        (share - 0.5).abs() < 5.0 * 0.5 / (log.len() as f64).sqrt(),
        "long share {share}"
    );
}

#[test]
fn a_finished_tape_ends_the_path_and_bad_input_is_rejected() {
    let plan = rules(100.0, DdRef::Static);
    let quiet = vec![day(vec![bar(-1.0, 1.0, 1.0)]); 4];
    let r = replay(&plan, quiet.clone(), BarReplayConfig::default());
    assert_eq!(
        (r.t_funded, r.x_end, r.reason),
        (4, 4.0, EndReason::Horizon)
    );
    // A session without bars is a day without a price move.
    assert_eq!(
        replay(&plan, vec![day(vec![])], BarReplayConfig::default()).x_end,
        0.0
    );

    let s = coin_strategy();
    let ok = BarReplayConfig::default();
    let err = |tape: Vec<DayBars>, cfg: BarReplayConfig| {
        try_simulate_with(&plan, &s, &BarReplayModel::new(tape, cfg), opts(1, 1, 10)).is_err()
    };
    assert!(!err(quiet.clone(), ok));
    assert!(err(vec![], ok));
    for bad in [
        bar(1.0, -1.0, 0.0),
        bar(-1.0, 1.0, 2.0),
        bar(-1.0, 1.0, -2.0),
        bar(f64::NAN, 1.0, 0.0),
        bar(-1.0, f64::INFINITY, 0.0),
    ] {
        assert!(err(vec![day(vec![bad])], ok), "{bad:?}");
    }
    for cfg in [
        BarReplayConfig {
            tp_dollars: -1.0,
            ..ok
        },
        BarReplayConfig {
            sl_dollars: f64::NAN,
            ..ok
        },
        BarReplayConfig {
            direction: f64::NAN,
            ..ok
        },
        BarReplayConfig {
            mode: ReplayMode::BlockBootstrap { block_len: 0 },
            ..ok
        },
    ] {
        assert!(err(quiet.clone(), cfg), "{cfg:?}");
    }
}
