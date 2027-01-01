//! Output: aggregation, quantiles, CSV, JSON, tables, path order and thread independence.

mod common;

use common::{coin_strategy, eval_plan, opts, plain_phase, plan_of, script, strategy};
use propfirm_simulator::mc::stats::{net_stats, sort_f64_fast};
use propfirm_simulator::{
    Bar, BarReplayConfig, BarReplayModel, CSV_HEADER, DayBars, DdRef, PhaseKind, Plan, ReplayMode,
    Results, ScalingRow, SimOptions, StochasticVolConfig, StochasticVolModel, StrategyConfig,
    VolTargetMode, run_single_path, simulate, simulate_generic, simulate_raw, simulate_with,
    trace_path, trace_path_with,
};

/// Evaluation and funded phase that both end in many different ways.
fn busy_plan(trail: DdRef) -> Plan {
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.floor.dd = 300.0;
    ev.floor.ref_kind = trail;
    ev.floor.cap = Some(0.0);
    ev.gate.target = 300.0;
    ev.gate.max_days = 30;
    let mut funded = plain_phase(PhaseKind::Funded);
    funded.floor = ev.floor;
    funded.pay.frac = 0.5;
    funded.pay.split = 0.8;
    funded.pay.max_count = 4;
    funded.pay.honor_prob = 0.9;
    let mut plan = plan_of(vec![ev, funded]);
    plan.fees.eval = 49.0;
    plan.fees.activation = 100.0;
    plan
}

fn bracket() -> StrategyConfig {
    strategy(
        "name = busy\nmodel = bracket\ntick_value = 1\nstop_ticks = 100\ntarget_ticks = 150\n\
         step_ticks = 50\ntrades_per_day = 2\ncost_rt = 3",
    )
}

fn session() -> StrategyConfig {
    strategy(
        "name = busy\nmodel = session\ntick_value = 1\nvol_ticks_per_sqrt_hour = 60\nsteps = 12\n\
         hours = 2\nstop_ticks = 90\ncost_rt = 3",
    )
}

/// Splits one RFC 4180 record into its fields.
fn parse_csv(line: &str) -> Vec<String> {
    let (mut fields, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(std::mem::take(&mut field)),
            c => field.push(c),
        }
    }
    fields.push(field);
    fields
}

#[test]
fn csv_rows_have_the_documented_columns_and_survive_awkward_names() {
    let columns: Vec<&str> = CSV_HEADER.split(',').collect();
    assert_eq!(columns.len(), 31);
    let mut plan = busy_plan(DdRef::Eod);
    let base = simulate(&plan, &bracket(), opts(5_000, 7, 60)).results;
    for name in ["plain", "a,b", "say \"hi\"", "two\nlines", ",\",\"\"\r\n"] {
        plan.id = name.to_string();
        let r = Results {
            plan: name.into(),
            strategy: name.into(),
            ..base.clone()
        };
        let fields = parse_csv(&r.to_csv_line());
        assert_eq!(fields.len(), 31, "{name:?}");
        assert_eq!((fields[0].as_str(), fields[1].as_str()), (name, name));
        // Every numeric column carries the value of the same name in the JSON output.
        let json = serde_json::to_value(&r).unwrap();
        for (column, field) in columns.iter().zip(&fields).skip(2) {
            let value = json[*column]
                .as_f64()
                .unwrap_or_else(|| panic!("no {column}"));
            let written: f64 = field.parse().unwrap();
            assert!(
                (written - value).abs() <= 5.1e-7,
                "{column}: {written} vs {value}"
            );
        }
    }
}

#[test]
fn csv_files_get_one_header() {
    let dir = std::env::temp_dir().join(format!("propfirm-reporting-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let r = simulate(&eval_plan(), &coin_strategy(), opts(100, 1, 5)).results;
    for existing in [false, true] {
        let file = dir.join(format!("out-{existing}.csv"));
        if existing {
            std::fs::write(&file, "").unwrap();
        }
        for _ in 0..3 {
            r.append_csv(&file).unwrap();
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], CSV_HEADER);
        assert!(lines[1..].iter().all(|l| *l == r.to_csv_line()));
        assert!(text.ends_with('\n'));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An average over nobody is not zero. Accounts that never pass have no funded figures.
#[test]
fn tables_mark_averages_without_any_path() {
    let row = |r: &Results, name: &str| {
        let table = r.format_table();
        let line = table
            .lines()
            .find(|l| l.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("no {name} in\n{table}"));
        line.split_whitespace().nth(1).unwrap().to_string()
    };
    let lost = simulate(&eval_plan(), &script("-100"), opts(1, 1, 5)).results;
    assert_eq!((lost.n_passed, lost.n_paid), (0, 0));
    for name in [
        "mean_days_eval_pass",
        "xend_per_funded",
        "fair_game_check",
        "paid_if_funded",
        "mean_days_first_payout",
    ] {
        assert_eq!(row(&lost, name), "n/a", "{name}");
    }
    assert_eq!(row(&lost, "pass_rate"), "0.0000");

    let won = simulate(&eval_plan(), &script("100,0"), opts(1, 1, 5)).results;
    assert_eq!((won.n_passed, won.n_paid), (1, 0));
    assert_eq!(row(&won, "xend_per_funded"), "0.0000");
    assert_eq!(row(&won, "mean_days_first_payout"), "n/a");

    let mut plan = eval_plan();
    assert!(
        !simulate(&plan, &script("0"), opts(1, 1, 5))
            .results
            .format_table()
            .contains("assumed")
    );
    plan.complete = 0;
    plan.assumed = "split,dll".into();
    let table = simulate(&plan, &script("0"), opts(1, 1, 5))
        .results
        .format_table();
    assert!(table.contains("assumed values: split,dll"), "{table}");
}

#[test]
fn json_results_round_trip_and_accept_older_files() {
    let r = simulate(&busy_plan(DdRef::Eod), &bracket(), opts(3_000, 2, 60)).results;
    let text = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<Results>(&text).unwrap(), r);
    let mut old: serde_json::Value = serde_json::from_str(&text).unwrap();
    for added in [
        "n_passed",
        "n_paid",
        "fair_game_adj",
        "fair_game_adj_se",
        "frac_denied",
        "days_per_purchase",
        "ev_per_day",
        "ev_per_day_se",
        "accounts",
        "accounts_per_trader",
        "p_banned",
        "ev_per_trader",
        "ev_per_trader_se",
    ] {
        old.as_object_mut().unwrap().remove(added).unwrap();
    }
    let back: Results = serde_json::from_value(old).unwrap();
    assert_eq!(back.to_csv_line(), r.to_csv_line());
}

/// The figures of one run have to fit together, whatever the plan.
#[test]
fn figures_are_consistent_with_each_other() {
    for trail in [DdRef::Static, DdRef::Eod, DdRef::Intraday] {
        for s in [bracket(), session()] {
            for out in [
                simulate(&busy_plan(trail), &s, opts(20_000, 5, 80)),
                simulate_generic(&busy_plan(trail), &s, opts(20_000, 5, 80)),
            ] {
                let r = &out.results;
                let ends = r.frac_breach
                    + r.frac_blocked
                    + r.frac_timeout
                    + r.frac_graduated
                    + r.frac_horizon
                    + r.frac_denied;
                assert!((ends - 1.0).abs() < 1e-12);
                assert!((r.ev - (r.net_payout_per_purchase - r.fees_per_purchase)).abs() < 1e-9);
                assert!((r.net_payout_per_purchase - 0.8 * r.gross_per_purchase).abs() < 1e-9);
                assert!((r.gross_per_funded * r.pass_rate - r.gross_per_purchase).abs() < 1e-9);
                assert!((r.fees_per_purchase - 49.0 - 100.0 * r.pass_rate).abs() < 1e-9);
                assert!(
                    r.p_paid <= r.pass_rate && r.p_paid <= r.mean_payouts && r.mean_payouts <= 4.0
                );
                assert!(r.net_p05 <= r.net_p50 && r.net_p50 <= r.net_p95 && r.net_p95 <= r.net_max);
                assert!(out.nets.is_sorted());
                assert_eq!(
                    (r.n_passed, r.n_paid),
                    (out.summary.passed, out.summary.paid)
                );
                let mean = out.nets.iter().sum::<f64>() / out.nets.len() as f64;
                assert!((mean - r.ev).abs() < 1e-9);
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Path order and determinism
// ---------------------------------------------------------------------------------------

/// A ladder with more rows than the fast engine holds inline.
fn long_ladder(mut plan: Plan) -> Plan {
    for ph in &mut plan.phases {
        ph.sizing.rows = (0..64)
            .map(|i| ScalingRow {
                profit: f64::from(i) * 25.0,
                minis: 5.0,
            })
            .collect();
    }
    plan
}

/// `simulate_raw` promises that entry `i` belongs to path `i`, on the fast and the generic engine.
#[test]
fn raw_values_stay_in_path_order() {
    for (name, plan) in [
        ("fast", busy_plan(DdRef::Intraday)),
        ("fallback", long_ladder(busy_plan(DdRef::Intraday))),
    ] {
        for s in [bracket(), session()] {
            let o = opts(6_500, 4, 60);
            let (summary, raw) = simulate_raw(&plan, &s, o);
            assert!(!raw.is_sorted(), "{name}: values are sorted");
            // Path `i` does not depend on how many paths run.
            let (_, fewer) = simulate_raw(&plan, &s, SimOptions { paths: 1_700, ..o });
            assert_eq!(raw[..1_700], fewer[..], "{name}");
            let out = simulate(&plan, &s, o);
            let mut sorted = raw.clone();
            sorted.sort_by(f64::total_cmp);
            assert_eq!(sorted, out.nets, "{name}");
            assert_eq!(summary, out.summary, "{name}");
            if name == "fallback" {
                for i in [0usize, 1, 999, 1_000, 6_499] {
                    let rec = run_single_path(&plan, &s, &s.mdl, 4, i, 60, None);
                    assert_eq!(raw[i], rec.net_total(), "path {i}");
                }
            }
        }
    }
}

#[test]
fn results_do_not_depend_on_the_thread_count() {
    let vol = StochasticVolModel::new(StochasticVolConfig {
        vol_ticks_per_sqrt_hour: 60.0,
        vol_of_vol: 0.4,
        vol_phi: 0.7,
        vol_target: VolTargetMode::Symmetric,
        jump_rate: 0.5,
        jump_ticks: 30.0,
        ..Default::default()
    });
    let bars = |i: i32| {
        let c = f64::from(i * 37 % 200 - 95);
        vec![Bar {
            low_ticks: c.min(0.0) - 20.0,
            high_ticks: c.max(0.0) + 20.0,
            close_ticks: c,
        }]
    };
    let replay = BarReplayModel::new(
        (0..23)
            .map(|i| DayBars {
                date: String::new(),
                bars: bars(i),
            })
            .collect(),
        BarReplayConfig {
            direction: 0.0,
            mode: ReplayMode::BlockBootstrap { block_len: 3 },
            ..Default::default()
        },
    );
    let plan = busy_plan(DdRef::Intraday);
    let run = |threads: usize| {
        let o = SimOptions {
            paths: 5_321,
            seed: 9,
            max_days: 50,
            threads,
            ..Default::default()
        };
        let long = long_ladder(plan.clone());
        [
            simulate(&plan, &bracket(), o),
            simulate(&plan, &session(), o),
            simulate_generic(&plan, &bracket(), o),
            simulate_generic(&plan, &session(), o),
            simulate(&long, &bracket(), o),
            simulate_with(&plan, &bracket(), &vol, o),
            simulate_with(&plan, &bracket(), &replay, o),
        ]
        .map(|out| (out.results, out.summary, out.nets))
    };
    let one = run(1);
    for (i, (r, ..)) in one.iter().enumerate() {
        assert!(
            r.pass_rate > 0.01 && r.pass_rate < 0.99,
            "case {i} is not informative: {r:?}"
        );
    }
    for threads in [2, 3, 8, 0] {
        assert!(run(threads) == one, "{threads} threads change the result");
    }
}

#[test]
fn seeds_matter_and_repeat() {
    let run = |seed| simulate(&busy_plan(DdRef::Eod), &bracket(), opts(3_000, seed, 50)).nets;
    assert_eq!(run(1), run(1));
    assert_ne!(run(1), run(2));
    assert_ne!(run(1), run(-1));
}

/// A trace must describe the path it belongs to.
#[test]
fn traces_agree_with_the_records() {
    let plan = busy_plan(DdRef::Intraday);
    for s in [bracket(), session()] {
        for i in 0..200 {
            let o = opts(1, 3, 40);
            let (rows, rec) = trace_path_with(&plan, &s, &s.mdl, o, i);
            assert_eq!(rec, run_single_path(&plan, &s, &s.mdl, 3, i, 40, None));
            assert_eq!(rows.len() as i64, rec.t_eval + rec.t_funded);
            assert!(rows.iter().enumerate().all(|(d, row)| row.day == d + 1));
            let paid = rows.iter().filter(|r| r.event.contains("payout")).count();
            assert_eq!(paid as i64, rec.payouts);
            if rec.passed && rec.t_funded > 0 {
                assert!((rows.last().unwrap().x - rec.x_end).abs() < 1e-9);
            }
            if i == 0 {
                assert_eq!(trace_path(&plan, &s, o), (rows, rec));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Quantiles
// ---------------------------------------------------------------------------------------

#[test]
fn quantiles_match_a_plain_sort() {
    let mut state = 1u64;
    let mut next = || {
        state = propfirm_simulator::mix64(state.wrapping_add(0x9E37_79B9_7F4A_7C15));
        state
    };
    for n in [
        1usize, 2, 19, 20, 21, 1_023, 1_024, 1_025, 40_000, 65_535, 65_536, 70_001,
    ] {
        for ties in [1.0, 1e3, 1e-9] {
            let values: Vec<f64> = (0..n)
                .map(|_| ((next() % 2_000_001) as f64 - 1_000_000.0) / 7.0)
                .map(|v| (v / ties).round() * ties)
                .collect();
            let mut plain = values.clone();
            plain.sort_by(f64::total_cmp);
            let mut fast = values.clone();
            sort_f64_fast(&mut fast);
            assert!(
                plain
                    .iter()
                    .zip(&fast)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
            let ns = net_stats(&mut values.clone());
            let at = |q: f64| plain[(q * (n - 1) as f64).floor() as usize];
            assert_eq!(
                (ns.p05, ns.p50, ns.p95, ns.max),
                (at(0.05), at(0.5), at(0.95), plain[n - 1])
            );
            let mean = values.iter().sum::<f64>() / n as f64;
            assert!((ns.mean - mean).abs() <= 1e-9 * (1.0 + mean.abs()));
            if n > 1 {
                let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
                assert!((ns.se - (var / n as f64).sqrt()).abs() <= 1e-9 * (1.0 + ns.se));
            }
        }
    }
    assert_eq!(net_stats(&mut []), Default::default());
}

#[test]
fn merged_blocks_equal_a_direct_sum() {
    let plan = busy_plan(DdRef::Eod);
    let s = bracket();
    let o = opts(2_500, 8, 40);
    let out = simulate_generic(&plan, &s, o);
    let mut direct = propfirm_simulator::Summary::default();
    for i in 0..o.paths {
        direct.add(&run_single_path(&plan, &s, &s.mdl, 8, i, 40, None));
    }
    assert_eq!(
        (direct.n, direct.passed, direct.paid),
        (out.summary.n, out.summary.passed, out.summary.paid)
    );
    assert_eq!(direct.reasons, out.summary.reasons);
    for (a, b) in [
        (direct.sum_net, out.summary.sum_net),
        (direct.sum_gross, out.summary.sum_gross),
        (direct.sumsq_fg, out.summary.sumsq_fg),
        (direct.sum_t_funded, out.summary.sum_t_funded),
    ] {
        assert!((a - b).abs() <= 1e-9 * (1.0 + a.abs()), "{a} vs {b}");
    }
}
