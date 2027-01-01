//! The 35 gates of `propfirm-simulator gates`, and checks of the engines against each other: equal results for any
//! number of threads, fair games, fast against generic engine.

use propfirm_simulator::{
    Bar, BarReplayConfig, BarReplayModel, DayBars, EndReason, Plan, ReplayMode, ScalingOverride,
    SimOptions, StochasticVolConfig, StochasticVolModel, StrategyConfig, TradeFreePayoutStrategy,
    VolTargetMode, gates, simulate, simulate_with, trace_path_with,
};

fn standard_eval_funded_plan() -> Plan {
    let txt = "\
id = test.example.50k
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
";
    Plan::parse(txt, "example-inline").unwrap()
}

fn funded_only_plan(monthly_cap: f64) -> Plan {
    let txt = format!(
        "\
id = test.funded
firm = test
size = 50000
complete = 1
assumed = none
fee.eval = 0
fee.billing = once
fee.reset = 0
fee.activation = 0
fee.funded_monthly = 0
max_accounts = 1
phases = 1

[phase1]
kind = funded
dd = 2000
dd_ref = static
dd_gross = 0
floor_cap = none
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
contracts = 0:5
micro_ratio = 10
payout.min_days = 1
payout.win_days = 0
payout.win_day_min = 0
payout.consistency = 0
payout.cons_scope = cycle
payout.buffer = 0
payout.buffer_withdrawable = 0
payout.min_profit = 0
payout.frac = 1
payout.frac_base = balance
payout.min = 100
payout.max = none
payout.split = 1
payout.split_tiers = none
payout.split_above_level = 0
payout.split_above_size = 0
payout.split_above = 0
payout.cycle_days = 0
payout.max_count = 0
payout.floor_after = none
payout.fee = 0
payout.fee_pct = 0
payout.lifetime_cap = 0
payout.monthly_cap = {monthly_cap}
payout.new_profit_share = 0
"
    );
    Plan::parse(&txt, "funded-inline").unwrap()
}

#[test]
fn all_35_validation_gates_pass() {
    let rep = gates::run_all();
    assert_eq!(rep.total, 35, "expected 35 gates, got {}", rep.total);
    assert!(rep.all_passed(), "gates failed:\n{}", rep.lines.join("\n"));
}

#[test]
fn thread_count_bit_identical() {
    let plan = standard_eval_funded_plan();
    let strat = StrategyConfig::parse(
        "name = coinflip\nmodel = bracket\ntick_value = 5\ncontracts = 1\ncost_rt = 2.58\n\
         slip_ticks = 1\ntrades_per_day = 4\nstop_ticks = 160\ntarget_ticks = 160\n\
         step_ticks = 8\nedge_ticks = 0\ndaily_profit_stop = 750\n",
        "strat",
    )
    .unwrap();

    let out_1 = simulate(
        &plan,
        &strat,
        SimOptions {
            paths: 6_000,
            seed: 99,
            max_days: 300,
            threads: 1,
            ..Default::default()
        },
    );
    let out_4 = simulate(
        &plan,
        &strat,
        SimOptions {
            paths: 6_000,
            seed: 99,
            max_days: 300,
            threads: 4,
            ..Default::default()
        },
    );

    assert_eq!(out_1.nets.len(), out_4.nets.len());
    for (a, b) in out_1.nets.iter().zip(out_4.nets.iter()) {
        assert_eq!(
            a.to_bits(),
            b.to_bits(),
            "nets differed between 1 and 4 threads"
        );
    }
    assert_eq!(
        out_1.results.to_csv_line(),
        out_4.results.to_csv_line(),
        "CSV output must be bit-for-bit identical across thread counts"
    );
}

#[test]
fn zero_edge_martingale_with_ar1_vol_jumps_and_clamp_tp() {
    let plan = funded_only_plan(0.0);
    let mut strat = StrategyConfig::new();
    strat.set_checked("name", "zero_edge_sv").unwrap();
    strat.set_checked("tick_value", "5").unwrap();
    strat.set_checked("contracts", "1").unwrap();
    strat.set_checked("cost_rt", "0").unwrap();
    strat.set_checked("slip_ticks", "0").unwrap();
    strat.set_checked("payout_keep", "500").unwrap();
    strat.finish().unwrap();

    let model = StochasticVolModel::new(StochasticVolConfig {
        vol_ticks_per_sqrt_hour: 180.0,
        hours: 2.0,
        trend_ticks_per_hour: 0.0,
        vol_of_vol: 0.35,
        vol_phi: 0.72,
        vol_r2: 0.45,
        vol_target: VolTargetMode::Off,
        mr_kappa: 0.0,
        jump_rate: 1.5,
        jump_ticks: 20.0,
        tp_dollars: 1000.0,
        sl_dollars: 0.0,
        clamp_tp: true,
        step_dollars: 25.0,
        ..Default::default()
    });

    let out = simulate_with(
        &plan,
        &strat,
        &model,
        SimOptions {
            paths: 25_000,
            seed: 7,
            max_days: 200,
            threads: 0,
            ..Default::default()
        },
    );

    // A jump can go beyond the target, which still fills at its level. Only the adjusted check
    // accounts for that difference.
    let z = out.results.fair_game_adj / out.results.fair_game_adj_se;
    assert!(
        z.abs() < 4.0,
        "zero-edge martingale violated: mean={:.4}, se={:.4}, z={:.3}",
        out.results.fair_game_adj,
        out.results.fair_game_adj_se,
        z
    );
}

#[test]
fn gold_xfa_cap_and_monthly_cap_and_trade_free_payout() {
    // 1. Contract limit for gold: 3 in the evaluation. Funded: 1.2, from $1,500 on 1.8, from $2,000
    //    on 3.
    let mut plan = funded_only_plan(0.0);
    plan.phases[0].pay.min_days = 1000;
    let mut strat = StrategyConfig::parse(
        "name = gold\nmodel = script\ntick_value = 1\ncontracts = 5\nscript = 1000,1000,1000\n",
        "gold",
    )
    .unwrap();
    strat.scaling_override = ScalingOverride::GoldXfa50k;
    let (rows, _) = trace_path_with(&plan, &strat, &strat.mdl, SimOptions::default(), 0);
    // Day 1: x=0 -> cap 1.2 -> +1200; Day 2: x=1200 (<1500) -> cap 1.2 -> +1200 (x=2400);
    // Day 3: x=2400 (>=2000) -> cap 3.0 -> +3000 (x=5400)
    assert!((rows[0].x - 1200.0).abs() < 1e-9);
    assert!((rows[1].x - 2400.0).abs() < 1e-9);
    assert!((rows[2].x - 5400.0).abs() < 1e-9);

    // 2. Monthly payout cap ($1000 per 21-day month)
    let mplan = funded_only_plan(1000.0);
    let mstrat = StrategyConfig::parse(
        "name = mcap\nmodel = script\ntick_value = 1\ncontracts = 1\nscript = 700,700,700\n",
        "mcap",
    )
    .unwrap();
    let (_, rec) = trace_path_with(&mplan, &mstrat, &mstrat.mdl, SimOptions::default(), 0);
    // Day 1: payout 700 (wd_month=700); Day 2: remaining monthly cap=300 -> payout 300 (wd_month=1000);
    // Day 3: remaining monthly cap=0 -> no payout. Total gross = 1000.
    assert_eq!(rec.payouts, 2);
    assert!((rec.gross - 1000.0).abs() < 1e-9);

    // 3. Payout on a day without trades
    let tf_plan = funded_only_plan(0.0);
    let tf_base = StrategyConfig::parse(
        "name = tf\nmodel = script\ntick_value = 1\ncontracts = 1\nscript = 600,600\n",
        "tf",
    )
    .unwrap();
    let tf_strat = TradeFreePayoutStrategy {
        inner: tf_base.clone(),
        enabled: true,
    };
    let (rows, rec) = trace_path_with(&tf_plan, &tf_strat, &tf_base.mdl, SimOptions::default(), 0);
    // Day 1: trades +600, eligible but deferred (entries > 0) -> k=0, x=600
    // Day 2: skips entry (StopDay), executes payout 600 -> k=1, x=0
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].k, 0);
    assert!((rows[0].x - 600.0).abs() < 1e-9);
    assert_eq!(rows[1].k, 1);
    assert!((rows[1].x - 0.0).abs() < 1e-9);
    assert!((rec.gross - 600.0).abs() < 1e-9);
}

#[test]
fn bar_replay_adverse_first_and_clamp_tp() {
    let mut plan = funded_only_plan(0.0);
    plan.phases[0].pay.min_days = 1000;
    let mut strat = StrategyConfig::new();
    strat.set_checked("tick_value", "5").unwrap();
    strat.set_checked("contracts", "1").unwrap();
    strat.finish().unwrap();

    // Case A: the bar reaches $1000, and the target at $600 fills at $600.
    let tape_tp = vec![DayBars {
        date: "2024-01-02".to_string(),
        bars: vec![Bar {
            high_ticks: 200.0,
            low_ticks: -20.0,
            close_ticks: 150.0,
        }],
    }];
    let model_tp = BarReplayModel::new(
        tape_tp,
        BarReplayConfig {
            direction: 1.0,
            tp_dollars: 600.0,
            sl_dollars: 0.0,
            clamp_tp: true,
            mode: ReplayMode::Sequential,
            ..Default::default()
        },
    );
    let (rows, rec) = trace_path_with(&plan, &strat, &model_tp, SimOptions::default(), 0);
    assert_eq!(rows.len(), 1);
    assert!((rows[0].x - 600.0).abs() < 1e-9);
    assert_eq!(rec.reason, EndReason::Horizon);

    // Case B: the worst price of the bar breaches the floor at -$2000 before the target can fill.
    let tape_breach = vec![DayBars {
        date: "2024-01-03".to_string(),
        bars: vec![Bar {
            high_ticks: 200.0,
            low_ticks: -420.0,
            close_ticks: 100.0,
        }],
    }];
    let model_breach = BarReplayModel::new(
        tape_breach,
        BarReplayConfig {
            direction: 1.0,
            tp_dollars: 600.0,
            sl_dollars: 0.0,
            clamp_tp: true,
            mode: ReplayMode::Sequential,
            ..Default::default()
        },
    );
    let (_, rec) = trace_path_with(&plan, &strat, &model_breach, SimOptions::default(), 0);
    assert_eq!(rec.reason, EndReason::Breach);
}

#[test]
fn session_model_informed_beats_coinflip_and_fair_game_holds() {
    let plan = standard_eval_funded_plan();
    let make = |p_correct: f64, drift: f64, cost: f64, slip: f64| {
        let mut s = StrategyConfig::new();
        s.set_checked("model", "session").unwrap();
        s.set_checked("tick_value", "5.0").unwrap();
        s.set_checked("contracts", "1").unwrap();
        s.set_checked("cost_rt", &cost.to_string()).unwrap();
        s.set_checked("slip_ticks", &slip.to_string()).unwrap();
        s.set_checked("p_correct", &p_correct.to_string()).unwrap();
        s.set_checked("drift_ticks_per_hour", &drift.to_string())
            .unwrap();
        s.set_checked("vol_ticks_per_sqrt_hour", "392").unwrap();
        s.set_checked("hours", "2.0").unwrap();
        s.set_checked("steps", "48").unwrap();
        s.set_checked("stop_ticks", "0").unwrap();
        s.finish().unwrap();
        s
    };
    let opts = SimOptions {
        paths: 20_000,
        seed: 11,
        max_days: 500,
        threads: 0,
        ..Default::default()
    };
    let r_inf = simulate(&plan, &make(0.65, 100.0, 3.5, 1.0), opts);
    let r_coin = simulate(&plan, &make(0.5, 0.0, 3.5, 1.0), opts);
    assert!(r_inf.results.pass_rate > r_coin.results.pass_rate);
    assert!(r_inf.results.ev > r_coin.results.ev);

    let r_fair = simulate(&plan, &make(0.5, 0.0, 0.0, 0.0), opts);
    let z = r_fair.results.fair_game_check / r_fair.results.fair_game_se;
    assert!(z.abs() <= 4.0, "session fair-game check failed: z={z:.2}");
}

#[test]
fn fast_engine_exact_barrier_and_stepwise_statistical_equivalence() {
    use propfirm_simulator::{simulate_generic, simulate_model};

    let eod_plan = standard_eval_funded_plan();
    let strat = StrategyConfig::parse(
        "name = eq_test\nmodel = bracket\ntick_value = 5\ncontracts = 1\ncost_rt = 2.58\n\
         slip_ticks = 1\ntrades_per_day = 4\nstop_ticks = 160\ntarget_ticks = 160\n\
         step_ticks = 8\nedge_ticks = 0\ndaily_profit_stop = 750\n",
        "eq",
    )
    .unwrap();
    let opts = SimOptions {
        paths: 40_000,
        seed: 21,
        max_days: 300,
        threads: 0,
        ..Default::default()
    };

    let k_out = simulate(&eod_plan, &strat, opts);
    let r_out = simulate_generic(&eod_plan, &strat, opts);
    let s_out = simulate_model(&eod_plan, &strat, opts, |st, ctx, rng| {
        st.mdl.br.trade_stepwise(ctx, rng);
    });

    for (label, a, b) in [
        ("kernel vs pure-rust (EOD)", &k_out.results, &r_out.results),
        ("kernel vs stepwise (EOD)", &k_out.results, &s_out.results),
    ] {
        let se_p = (a.pass_se.powi(2) + b.pass_se.powi(2)).sqrt().max(1e-6);
        assert!(
            (a.pass_rate - b.pass_rate).abs() <= 4.0 * se_p,
            "{label}: pass_rate {:.5} vs {:.5} (se {:.5})",
            a.pass_rate,
            b.pass_rate,
            se_p
        );
        let se_ev = (a.ev_se.powi(2) + b.ev_se.powi(2)).sqrt().max(1e-6);
        assert!(
            (a.ev - b.ev).abs() <= 4.0 * se_ev,
            "{label}: ev {:.2} vs {:.2} (se {:.2})",
            a.ev,
            b.ev,
            se_ev
        );
    }

    // Floor trailing intraday up to 100: fast engine against single steps
    let mut intra_plan = standard_eval_funded_plan();
    intra_plan.phases[0].floor.ref_kind = propfirm_simulator::DdRef::Intraday;
    intra_plan.phases[0].floor.cap = Some(100.0);
    intra_plan.phases[1].floor.ref_kind = propfirm_simulator::DdRef::Intraday;
    intra_plan.phases[1].floor.cap = Some(100.0);

    let ik = simulate(&intra_plan, &strat, opts);
    let is = simulate_model(&intra_plan, &strat, opts, |st, ctx, rng| {
        st.mdl.br.trade_stepwise(ctx, rng);
    });
    let se_p = (ik.results.pass_se.powi(2) + is.results.pass_se.powi(2)).sqrt();
    let se_ev = (ik.results.ev_se.powi(2) + is.results.ev_se.powi(2)).sqrt();
    assert!(
        (ik.results.pass_rate - is.results.pass_rate).abs() <= 4.0 * se_p,
        "intraday kernel vs stepwise pass_rate {:.5} vs {:.5}",
        ik.results.pass_rate,
        is.results.pass_rate
    );
    assert!(
        (ik.results.ev - is.results.ev).abs() <= 4.0 * se_ev,
        "intraday kernel vs stepwise ev {:.2} vs {:.2}",
        ik.results.ev,
        is.results.ev
    );

    // Session: fast engine against 48 steps
    let ses = StrategyConfig::parse(
        "name = ses_eq\nmodel = session\ntick_value = 5\ncontracts = 1\ncost_rt = 3.5\n\
         slip_ticks = 1\np_correct = 0.65\ndrift_ticks_per_hour = 100\n\
         vol_ticks_per_sqrt_hour = 392\nhours = 2\nsteps = 48\nstop_ticks = 0\n",
        "ses",
    )
    .unwrap();
    let sk = simulate(&eod_plan, &ses, opts);
    let sr = simulate_generic(&eod_plan, &ses, opts);
    let se_p = (sk.results.pass_se.powi(2) + sr.results.pass_se.powi(2)).sqrt();
    let se_ev = (sk.results.ev_se.powi(2) + sr.results.ev_se.powi(2)).sqrt();
    let se_fg = (sk.results.fair_game_se.powi(2) + sr.results.fair_game_se.powi(2)).sqrt();
    assert!(
        (sk.results.pass_rate - sr.results.pass_rate).abs() <= 4.0 * se_p,
        "session bridge vs 48-step pass_rate {:.5} vs {:.5}",
        sk.results.pass_rate,
        sr.results.pass_rate
    );
    assert!(
        (sk.results.ev - sr.results.ev).abs() <= 4.0 * se_ev,
        "session bridge vs 48-step ev {:.2} vs {:.2}",
        sk.results.ev,
        sr.results.ev
    );
    assert!(
        (sk.results.fair_game_check - sr.results.fair_game_check).abs() <= 4.0 * se_fg,
        "session bridge vs 48-step fair_game {:.2} vs {:.2}",
        sk.results.fair_game_check,
        sr.results.fair_game_check
    );
    assert!(
        (sk.results.frac_breach - sr.results.frac_breach).abs() < 0.005,
        "session bridge vs 48-step frac_breach {:.5} vs {:.5}",
        sk.results.frac_breach,
        sr.results.frac_breach
    );
    assert!(
        (sk.results.mean_days_eval_pass - sr.results.mean_days_eval_pass).abs() < 0.25,
        "session bridge vs 48-step mean_days_eval_pass {:.3} vs {:.3}",
        sk.results.mean_days_eval_pass,
        sr.results.mean_days_eval_pass
    );

    // Corridor tables against the generic engine
    let corr_plan = Plan::parse(
        "id = test.corr\nfirm = test\nsize = 50000\ncomplete = 1\nassumed = none\n\
         fee.eval = 0\nfee.billing = once\nfee.reset = 0\nfee.activation = 0\n\
         fee.funded_monthly = 0\nmax_accounts = 1\nphases = 2\n\
         [phase1]\nkind = eval\ndd = 2000\ndd_ref = eod\ndd_gross = 0\nfloor_cap = 100\n\
         breach = intraday\ndll = 0\ndll_action = soft\ntarget = 3000\nmin_days = 0\n\
         max_days = 0\nconsistency = 0\ncons_base = total\ncons_action = extend\n\
         win_days = 0\nwin_day_min = 0\nday_profit_cap = 0\ncontracts = 0:1\nmicro_ratio = 1\n\
         [phase2]\nkind = funded\ndd = 2000\ndd_ref = static\ndd_gross = 0\nfloor_cap = none\n\
         breach = intraday\ndll = 0\ndll_action = soft\ntarget = 0\nmin_days = 0\n\
         max_days = 0\nconsistency = 0\ncons_base = total\ncons_action = extend\n\
         win_days = 0\nwin_day_min = 0\nday_profit_cap = 0\ncontracts = 0:1\nmicro_ratio = 1\n\
         payout.min_days = 0\npayout.win_days = 0\npayout.win_day_min = 0\n\
         payout.consistency = 0\npayout.cons_scope = cycle\npayout.buffer = 0\n\
         payout.buffer_withdrawable = 0\npayout.min_profit = 0\npayout.frac = 1\n\
         payout.frac_base = balance\npayout.min = 100\npayout.max = none\npayout.split = 1\n\
         payout.split_tiers = none\npayout.split_above_level = 0\npayout.split_above_size = 0\n\
         payout.split_above = 0\npayout.cycle_days = 0\npayout.max_count = 0\n\
         payout.floor_after = none\npayout.fee = 0\npayout.fee_pct = 0\n\
         payout.lifetime_cap = 0\npayout.new_profit_share = 0\n",
        "corr",
    )
    .unwrap();
    let corr_strat = StrategyConfig::parse(
        "name = corr\nmodel = bracket\ntick_value = 1\ncontracts = 1\ncost_rt = 0\n\
         slip_ticks = 0\ntrades_per_day = 4\nstop_ticks = 100\ntarget_ticks = 100\n\
         step_ticks = 25\nedge_ticks = 0\npayout_keep = 500\n",
        "corr",
    )
    .unwrap();
    let corr_opts = SimOptions {
        paths: 20_000,
        seed: 77,
        max_days: 150,
        threads: 0,
        ..Default::default()
    };
    let ck = simulate(&corr_plan, &corr_strat, corr_opts);
    let cr = simulate_generic(&corr_plan, &corr_strat, corr_opts);
    let se_cp = (ck.results.pass_se.powi(2) + cr.results.pass_se.powi(2)).sqrt();
    assert!(
        (ck.results.pass_rate - cr.results.pass_rate).abs() <= 4.0 * se_cp,
        "corridor vs pure-rust pass_rate {:.5} vs {:.5}",
        ck.results.pass_rate,
        cr.results.pass_rate
    );
    assert!(
        (ck.results.mean_days_eval_pass - cr.results.mean_days_eval_pass).abs() < 6.0,
        "corridor vs pure-rust mean_days_eval_pass {:.2} vs {:.2}",
        ck.results.mean_days_eval_pass,
        cr.results.mean_days_eval_pass
    );
    assert!(
        (ck.results.mean_t_funded - cr.results.mean_t_funded).abs() < 6.0,
        "corridor vs pure-rust mean_t_funded {:.2} vs {:.2}",
        ck.results.mean_t_funded,
        cr.results.mean_t_funded
    );

    // Session with a daily loss limit and a stop: fast engine against 48 steps
    let mut dll_plan = eod_plan.clone();
    dll_plan.phases[0].daily.dll = 1000.0;
    dll_plan.phases[1].daily.dll = 1000.0;
    let ses_stop = StrategyConfig::parse(
        "name = ses_stop\nmodel = session\ntick_value = 5\ncontracts = 1\ncost_rt = 3.5\n\
         slip_ticks = 1\np_correct = 0.60\ndrift_ticks_per_hour = 80\n\
         vol_ticks_per_sqrt_hour = 350\nhours = 2\nsteps = 48\nstop_ticks = 180\n",
        "ses_stop",
    )
    .unwrap();
    let dsk = simulate(&dll_plan, &ses_stop, opts);
    let dsr = simulate_generic(&dll_plan, &ses_stop, opts);
    let se_dp = (dsk.results.pass_se.powi(2) + dsr.results.pass_se.powi(2)).sqrt();
    let se_dev = (dsk.results.ev_se.powi(2) + dsr.results.ev_se.powi(2)).sqrt();
    assert!(
        (dsk.results.pass_rate - dsr.results.pass_rate).abs() <= 4.0 * se_dp,
        "session bridge (dll+stop) pass_rate {:.5} vs {:.5}",
        dsk.results.pass_rate,
        dsr.results.pass_rate
    );
    assert!(
        (dsk.results.ev - dsr.results.ev).abs() <= 4.0 * se_dev,
        "session bridge (dll+stop) ev {:.2} vs {:.2}",
        dsk.results.ev,
        dsr.results.ev
    );

    // Bracket with an edge and a target twice as far as the stop
    let asym_strat = StrategyConfig::parse(
        "name = asym\nmodel = bracket\ntick_value = 5\ncontracts = 1\ncost_rt = 2.58\n\
         slip_ticks = 1\ntrades_per_day = 4\nstop_ticks = 80\ntarget_ticks = 160\n\
         step_ticks = 8\nedge_ticks = 4\n",
        "asym",
    )
    .unwrap();
    let ak = simulate(&intra_plan, &asym_strat, opts);
    let as_ref = simulate_model(&intra_plan, &asym_strat, opts, |st, ctx, rng| {
        st.mdl.br.trade_stepwise(ctx, rng);
    });
    let se_ap = (ak.results.pass_se.powi(2) + as_ref.results.pass_se.powi(2)).sqrt();
    let se_aev = (ak.results.ev_se.powi(2) + as_ref.results.ev_se.powi(2)).sqrt();
    assert!(
        (ak.results.pass_rate - as_ref.results.pass_rate).abs() <= 4.0 * se_ap,
        "asymmetric biased intraday pass_rate {:.5} vs {:.5}",
        ak.results.pass_rate,
        as_ref.results.pass_rate
    );
    assert!(
        (ak.results.ev - as_ref.results.ev).abs() <= 4.0 * se_aev,
        "asymmetric biased intraday ev {:.2} vs {:.2}",
        ak.results.ev,
        as_ref.results.ev
    );

    // The same result with 1 and 4 threads
    let s1 = simulate(
        &eod_plan,
        &ses,
        SimOptions {
            paths: 4_000,
            seed: 55,
            max_days: 200,
            threads: 1,
            ..Default::default()
        },
    );
    let s4 = simulate(
        &eod_plan,
        &ses,
        SimOptions {
            paths: 4_000,
            seed: 55,
            max_days: 200,
            threads: 4,
            ..Default::default()
        },
    );
    assert_eq!(s1.results.to_csv_line(), s4.results.to_csv_line());
    for (a, b) in s1.nets.iter().zip(s4.nets.iter()) {
        assert_eq!(a.to_bits(), b.to_bits());
    }
}

#[test]
fn fast_f64_radix_sort_matches_total_cmp() {
    use propfirm_simulator::Rng;
    use propfirm_simulator::mc::stats::sort_f64_fast;

    let mut rng = Rng::from_seed(42);
    let mut a: Vec<f64> = (0..5000)
        .map(|i| {
            if i % 100 == 0 {
                0.0
            } else if i % 100 == 1 {
                -0.0
            } else {
                (rng.next_f64() - 0.5) * 100_000.0
            }
        })
        .collect();
    let mut b = a.clone();
    sort_f64_fast(&mut a);
    b.sort_by(f64::total_cmp);
    for (x, y) in a.iter().zip(b.iter()) {
        assert_eq!(x.to_bits(), y.to_bits());
    }
}
