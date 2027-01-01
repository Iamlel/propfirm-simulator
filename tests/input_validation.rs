//! Every input route applies the same checks, and nothing is reinterpreted silently.

mod common;

use std::panic::catch_unwind;

use common::{
    ENGINES, coin_strategy, eval_plan, funded_plan, opts, plain_phase, run_engine, script, strategy,
};
use propfirm_simulator::core::account::run_trade;
use propfirm_simulator::mc::exact_barrier::trade_exact;
use propfirm_simulator::mc::runner::{try_simulate, try_simulate_with};
use propfirm_simulator::{
    Account, BarReplayConfig, BarReplayModel, CapList, Coupon, CouponBill, DdRef, ExecutionConfig,
    NumList, Phase, PhaseKind, Plan, Rng, ScalingOverride, ScalingRow, SimError, SimOptions,
    SimOutput, SplitTier, StochasticVolConfig, StochasticVolModel, StrategyConfig, run_single_path,
    simulate, simulate_generic, simulate_model, simulate_raw, simulate_with, sweep_honor,
    trace_path, trace_path_with, try_run_single_path, try_simulate_generic, try_simulate_model,
    try_simulate_raw, try_sweep_honor, try_trace_path, try_trace_path_with,
};

type Damage = (&'static str, fn(&mut Plan));

/// Plans that no route may accept.
const BAD_PLANS: &[Damage] = &[
    ("negative drawdown", |p| p.phases[0].floor.dd = -1.0),
    ("NaN drawdown", |p| p.phases[0].floor.dd = f64::NAN),
    ("negative daily limit", |p| p.phases[0].daily.dll = -5.0),
    ("NaN daily cap", |p| {
        p.phases[0].daily.day_profit_cap = f64::NAN
    }),
    ("empty ladder", |p| p.phases[0].sizing.rows.clear()),
    ("unordered ladder", |p| {
        p.phases[0].sizing.rows = vec![
            ScalingRow {
                profit: 10.0,
                minis: 1.0,
            },
            ScalingRow {
                profit: 5.0,
                minis: 2.0,
            },
        ];
    }),
    ("negative size", |p| p.phases[0].sizing.rows[0].minis = -1.0),
    ("zero micro ratio", |p| p.phases[0].sizing.micro_ratio = 0.0),
    ("negative minimum days", |p| p.phases[0].pay.min_days = -1),
    ("split above one", |p| p.phases[0].pay.split = 1.5),
    ("negative split", |p| p.phases[0].pay.split = -0.1),
    ("payout share above one", |p| p.phases[0].pay.frac = 2.0),
    ("empty cap list", |p| p.phases[0].pay.max = CapList(vec![])),
    ("zero cap", |p| {
        p.phases[0].pay.max = CapList::one(Some(0.0))
    }),
    ("endless cap list", |p| {
        p.phases[0].pay.max = CapList(vec![None; 65])
    }),
    ("empty consistency list", |p| {
        p.phases[0].pay.consistency = NumList(vec![])
    }),
    ("consistency above one", |p| {
        p.phases[0].pay.consistency = NumList(vec![1.2])
    }),
    ("empty minimum profit", |p| {
        p.phases[0].pay.min_profit = NumList(vec![])
    }),
    ("bounded last tier", |p| {
        p.phases[0].pay.split_tiers = vec![SplitTier {
            up_to: Some(10.0),
            share: 0.9,
        }];
    }),
    ("unordered tiers", |p| {
        p.phases[0].pay.split_tiers = vec![
            SplitTier {
                up_to: Some(10.0),
                share: 0.9,
            },
            SplitTier {
                up_to: Some(10.0),
                share: 0.8,
            },
            SplitTier {
                up_to: None,
                share: 0.7,
            },
        ];
    }),
    ("tiers and a split above a level", |p| {
        p.phases[0].pay.split_tiers = vec![SplitTier {
            up_to: None,
            share: 0.9,
        }];
        (
            p.phases[0].pay.split_above_level,
            p.phases[0].pay.split_above,
        ) = (500.0, 0.9);
    }),
    ("split above a level and a size", |p| {
        let pay = &mut p.phases[0].pay;
        (pay.split_above_level, pay.split_above_size, pay.split_above) = (500.0, 500.0, 0.9);
    }),
    ("new profit share above one", |p| {
        p.phases[0].pay.new_profit_share = 1.5
    }),
    ("honor probability above one", |p| {
        p.phases[0].pay.honor_prob = 1.1
    }),
    ("negative honor probability", |p| {
        p.phases[0].pay.honor_prob = -0.1
    }),
    ("NaN honor probability", |p| {
        p.phases[0].pay.honor_prob = f64::NAN
    }),
    ("negative payout fee", |p| p.phases[0].pay.fee = -1.0),
    ("payout fee share above one", |p| {
        p.phases[0].pay.fee_pct = 1.1
    }),
    ("negative fee", |p| p.fees.eval = -1.0),
    ("coupon above 100%", |p| {
        p.fees.coupon = Some(Coupon(vec![
            CouponBill::PercentOff(90.0),
            CouponBill::PercentOff(101.0),
        ]))
    }),
    ("negative coupon", |p| {
        p.fees.coupon = Some(Coupon(vec![CouponBill::PercentOff(-1.0)]))
    }),
    ("NaN coupon", |p| {
        p.fees.coupon = Some(Coupon(vec![CouponBill::PercentOff(f64::NAN)]))
    }),
    ("coupon price that looks like a share", |p| {
        p.fees.coupon = Some(Coupon(vec![CouponBill::Price(0.9)]))
    }),
    ("endless coupon price", |p| {
        p.fees.coupon = Some(Coupon(vec![CouponBill::Price(f64::INFINITY)]))
    }),
    ("empty coupon", |p| p.fees.coupon = Some(Coupon(vec![]))),
    ("endless coupon", |p| {
        p.fees.coupon = Some(Coupon(vec![CouponBill::PercentOff(50.0); 65]))
    }),
    ("no phases", |p| p.phases.clear()),
    ("evaluation last", |p| {
        let ev = eval_plan().phases[0].clone();
        p.phases.push(ev);
    }),
    ("two funded phases", |p| {
        let extra: Phase = p.phases[0].clone();
        p.phases.push(extra);
    }),
];

#[test]
fn bad_plans_are_rejected_on_every_route() {
    for (what, damage) in BAD_PLANS {
        let mut plan = funded_plan();
        damage(&mut plan);
        assert!(plan.validate("test").is_err(), "{what}: validate");
        assert!(
            Plan::parse(&plan.to_plan_text(), "test").is_err(),
            "{what}: .plan text"
        );
        let result = try_simulate(&plan, &coin_strategy(), opts(10, 1, 1));
        assert!(result.is_err(), "{what}: simulate");
        let result = try_simulate_with(
            &plan,
            &coin_strategy(),
            &coin_strategy().mdl,
            opts(10, 1, 1),
        );
        assert!(result.is_err(), "{what}: simulate_with");

        // Concrete JSON plans go through the same validator. (NaN has no JSON form and already
        // fails to decode.)
        let dir = std::env::temp_dir().join(format!("propfirm-bad-plan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("plan.json");
        std::fs::write(&file, serde_json::to_string(&plan).unwrap()).unwrap();
        let loaded = Plan::load(&file);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(loaded.is_err(), "{what}: concrete JSON");
    }
}

/// "No lock" is `None`. The text format also accepts `inf` for it, the struct does not.
#[test]
fn an_infinite_lock_is_not_a_lock() {
    let mut plan = funded_plan();
    plan.phases[0].floor.cap = Some(f64::INFINITY);
    assert!(try_simulate(&plan, &coin_strategy(), opts(10, 1, 1)).is_err());
    let parsed = Plan::parse(&plan.to_plan_text(), "test").unwrap();
    assert_eq!(parsed.phases[0].floor.cap, None);
}

#[test]
fn unknown_json_fields_are_rejected() {
    let good = serde_json::to_string(&funded_plan()).unwrap();
    assert!(serde_json::from_str::<Plan>(&good).is_ok());
    let typo = good.replace("\"day_profit_cap\"", "\"day_profit_cop\"");
    assert_ne!(good, typo);
    assert!(serde_json::from_str::<Plan>(&typo).is_err());
}

#[test]
fn bad_strategies_are_rejected() {
    for text in [
        "model = script",
        "model = script\nscript = ",
        "model = script\nscript = 1,nan",
        "tick_value = 0",
        "tick_value = -5",
        "cost_rt = -1",
        "slip_ticks = inf",
        "trades_per_day = 0",
        "eval_give_up_days = 0",
        "contracts = -1",
        "stop_ticks = 100\nstep_ticks = 30",
        "stop_ticks = 0\nstep_ticks = 8",
        "step_ticks = 0",
        "target_ticks = 1e18\nstop_ticks = 160\nstep_ticks = 8",
        "stop_ticks = 160\ntarget_ticks = 160\nstep_ticks = 8\nedge_ticks = 161",
        "model = session\nsteps = 0",
        "model = session\nsteps = 2000000000",
        "model = session\nhours = 0",
        "model = session\np_correct = 1.5",
        "model = session\nvol_ticks_per_sqrt_hour = -1",
        "model = lottery",
        "contract = 1",
        "contracts = 1\ncontracts = 2",
    ] {
        assert!(
            StrategyConfig::parse(text, "test").is_err(),
            "accepted {text:?}"
        );
    }
}

#[test]
fn strategies_edited_in_code_are_checked_and_refreshed() {
    // Fields set directly bypass the parser, so the runner validates them again.
    type Edit = fn(&mut StrategyConfig);
    let edits: [(&str, Edit); 6] = [
        ("NaN contracts", |s| s.pol.contracts = f64::NAN),
        ("zero trades per day", |s| s.pol.trades_per_day = 0),
        ("negative cost", |s| s.cost_rt = -1.0),
        ("zero step", |s| s.mdl.br.step_ticks = 0.0),
        ("NaN user value", |s| s.user[3] = f64::NAN),
        ("zero hard cap", |s| {
            s.scaling_override = ScalingOverride::HardCap { max_contracts: 0.0 };
        }),
    ];
    for (what, edit) in edits {
        let mut s = coin_strategy();
        edit(&mut s);
        assert!(
            try_simulate(&funded_plan(), &s, opts(10, 1, 1)).is_err(),
            "{what}"
        );
    }
    // A changed stop must not run with grid sizes derived from the old one.
    let mut edited = coin_strategy();
    edited.mdl.stop_ticks = 200.0;
    let fresh = strategy("tick_value = 1\nstop_ticks = 200\ntarget_ticks = 100\nstep_ticks = 100");
    let mut plan = funded_plan();
    plan.phases[0].floor.dd = 1_000.0;
    let run = |s: &StrategyConfig| simulate(&plan, s, opts(5_000, 3, 5)).results.ev;
    assert_eq!(run(&edited), run(&fresh));
}

#[test]
fn bad_options_and_models_are_errors_not_empty_results() {
    let (plan, s) = (funded_plan(), coin_strategy());
    for o in [opts(0, 1, 5), opts(10, 1, 0), opts(10, 1, -3)] {
        assert!(try_simulate(&plan, &s, o).is_err(), "{o:?}");
    }
    let vol = |edit: fn(&mut StochasticVolConfig)| {
        let mut cfg = StochasticVolConfig::default();
        edit(&mut cfg);
        try_simulate_with(&plan, &s, &StochasticVolModel::new(cfg), opts(4, 1, 2)).is_err()
    };
    assert!(!vol(|_| {}));
    assert!(vol(|c| c.vol_ticks_per_sqrt_hour = -1.0));
    assert!(vol(|c| c.vol_phi = 1.0));
    assert!(vol(|c| c.vol_r2 = 1.5));
    assert!(vol(|c| c.p_up = f64::NAN));
    assert!(vol(|c| c.hours = 0.0));
    assert!(vol(|c| c.step_ticks = 0.0));
    assert!(vol(|c| c.role = 0.5));
    assert!(vol(|c| (c.jump_rate, c.jump_ticks) = (1e9, 1.0)));
    let empty = BarReplayModel::new(Vec::new(), BarReplayConfig::default());
    assert!(try_simulate_with(&plan, &s, &empty, opts(4, 1, 2)).is_err());
    let o = SimOptions::default();
    assert!(o.validate().is_ok());
}

/// Every way to start a simulation, once with an error and once with a panic for invalid input. The
/// results are compared as text.
#[test]
fn each_try_function_matches_the_one_that_panics() {
    type Call<T> = fn(&Plan, &StrategyConfig, SimOptions) -> T;
    type Pair = (&'static str, Call<Result<String, SimError>>, Call<String>);
    let calls: [Pair; 9] = [
        (
            "simulate",
            |p, s, o| try_simulate(p, s, o).map(show),
            |p, s, o| show(simulate(p, s, o)),
        ),
        (
            "simulate_raw",
            |p, s, o| try_simulate_raw(p, s, o).map(|r| format!("{r:?}")),
            |p, s, o| format!("{:?}", simulate_raw(p, s, o)),
        ),
        (
            "simulate_generic",
            |p, s, o| try_simulate_generic(p, s, o).map(show),
            |p, s, o| show(simulate_generic(p, s, o)),
        ),
        (
            "simulate_with",
            |p, s, o| try_simulate_with(p, s, &s.mdl, o).map(show),
            |p, s, o| show(simulate_with(p, s, &s.mdl, o)),
        ),
        (
            "simulate_model",
            |p, s, o| try_simulate_model(p, s, o, |s, ctx, rng| s.mdl.br.trade(ctx, rng)).map(show),
            |p, s, o| {
                show(simulate_model(p, s, o, |s, ctx, rng| {
                    s.mdl.br.trade(ctx, rng)
                }))
            },
        ),
        (
            "sweep_honor",
            |p, s, o| try_sweep_honor(p, s, o, &[0.5, 1.0]).map(|r| format!("{r:?}")),
            |p, s, o| format!("{:?}", sweep_honor(p, s, o, &[0.5, 1.0])),
        ),
        (
            "run_single_path",
            |p, s, o| {
                try_run_single_path(p, s, &s.mdl, 1, 3, o.max_days, None).map(|r| format!("{r:?}"))
            },
            |p, s, o| {
                format!(
                    "{:?}",
                    run_single_path(p, s, &s.mdl, 1, 3, o.max_days, None)
                )
            },
        ),
        (
            "trace_path",
            |p, s, o| try_trace_path(p, s, o).map(|r| format!("{r:?}")),
            |p, s, o| format!("{:?}", trace_path(p, s, o)),
        ),
        (
            "trace_path_with",
            |p, s, o| try_trace_path_with(p, s, &s.mdl, o, 3).map(|r| format!("{r:?}")),
            |p, s, o| format!("{:?}", trace_path_with(p, s, &s.mdl, o, 3)),
        ),
    ];
    fn show(out: SimOutput) -> String {
        format!("{out:?}")
    }
    let (plan, s, o) = (funded_plan(), coin_strategy(), opts(3_000, 1, 5));
    let mut bad_plan = plan.clone();
    bad_plan.phases[0].floor.dd = -1.0;
    let mut bad_strategy = s.clone();
    bad_strategy.cost_rt = f64::NAN;
    for (name, fallible, panicking) in calls {
        assert_eq!(
            fallible(&plan, &s, o).unwrap(),
            panicking(&plan, &s, o),
            "{name}"
        );
        for (what, plan, s, o) in [
            ("plan", &bad_plan, &s, o),
            ("strategy", &plan, &bad_strategy, o),
            ("options", &plan, &s, opts(3_000, 1, 0)),
        ] {
            let error = fallible(plan, s, o).expect_err(name).to_string();
            let panic = catch_unwind(|| panicking(plan, s, o)).expect_err(name);
            assert_eq!(
                panic.downcast_ref::<String>(),
                Some(&error),
                "{name}: {what}"
            );
        }
    }
}

#[test]
fn coupons_are_percentages_or_prices() {
    use CouponBill::{PercentOff, Price};
    let mut plan = eval_plan();
    plan.fees.eval = 347.0;
    for (text, bills) in [
        ("90%", vec![PercentOff(90.0)]),
        ("34.70", vec![Price(34.7)]),
        (
            " 90 % , 80%,104.1 ",
            vec![PercentOff(90.0), PercentOff(80.0), Price(104.1)],
        ),
        ("33.3%,0%", vec![PercentOff(33.3), PercentOff(0.0)]),
        ("100%", vec![PercentOff(100.0)]),
    ] {
        plan.set_rule("fee.coupon", text).unwrap();
        assert_eq!(plan.fees.coupon, Some(Coupon(bills)), "'{text}'");
    }
    let before = plan.clone();
    for bad in [
        "0.9", "0", "-5%", "-5", "101%", "", "%", "90%,", "x", "NaN", "inf", "$34.70",
    ] {
        assert!(plan.set_rule("fee.coupon", bad).is_err(), "'{bad}'");
        assert_eq!(plan, before, "'{bad}' changed the plan");
    }
    // No coupon means the full price, also where the recorded price is a sale price.
    (plan.fees.eval, plan.fees.list) = (59.0, Some(590.0));
    plan.set_rule("fee.coupon", "none").unwrap();
    assert_eq!(plan.fees.coupon, Some(Coupon::none()));
    assert_eq!(plan.fees.eval_bill(0), 590.0);
    // Files written before coupons existed still load.
    plan.fees.coupon = None;
    assert_eq!(plan.fees.eval_bill(0), 59.0);
    assert!(!plan.to_plan_text().contains("coupon"));
    let mut json: serde_json::Value = serde_json::to_value(&plan).unwrap();
    json["fees"].as_object_mut().unwrap().remove("coupon");
    assert_eq!(serde_json::from_value::<Plan>(json).unwrap(), plan);
}

#[test]
fn plan_text_and_json_round_trip_exactly() {
    let mut plan = eval_plan();
    plan.id = "round.trip".into();
    // The text format has no payout rules in an evaluation phase.
    plan.phases[0].pay = Default::default();
    plan.fees.eval = 1.0 / 3.0;
    plan.fees.list = Some(123_456_789.123_456_7);
    plan.fees.coupon = Some(Coupon(vec![
        CouponBill::PercentOff(100.0 / 3.0),
        CouponBill::Price(100.0 / 7.0),
        CouponBill::PercentOff(0.1 + 0.2),
    ]));
    let last = plan.phases.len() - 1;
    let pay = &mut plan.phases[last].pay;
    pay.split = 1.0 / 3.0;
    pay.split_tiers = vec![
        SplitTier {
            up_to: Some(0.1 + 0.2),
            share: 2.0 / 3.0,
        },
        SplitTier {
            up_to: None,
            share: 1e-17,
        },
    ];
    pay.max = CapList(vec![Some(1e-7), None, Some(1e15 + 0.125)]);
    pay.min_profit = NumList(vec![0.01, std::f64::consts::PI]);
    pay.floor_after = Some(-0.1);
    (pay.honor_prob, pay.denial_bans) = (0.1 + 0.2, true);
    plan.phases[0].floor.cap = Some(-1.0 / 7.0);
    plan.phases[0].sizing.rows = vec![
        ScalingRow {
            profit: -1e3 / 7.0,
            minis: 0.7,
        },
        ScalingRow {
            profit: 1e6 / 3.0,
            minis: 1.0 / 3.0,
        },
    ];
    plan.validate("test").unwrap();
    let text = plan.to_plan_text();
    assert_eq!(Plan::parse(&text, "test").unwrap(), plan);
    let json = serde_json::to_string(&plan).unwrap();
    assert_eq!(serde_json::from_str::<Plan>(&json).unwrap(), plan);
}

#[test]
fn a_personal_account_round_trips_as_text_and_json() {
    let plan = Plan::personal_brokerage();
    let text = plan.to_plan_text();
    assert!(text.contains("kind = personal") && text.contains("breach = never"));
    assert!(!text.contains("payout."));
    assert_eq!(Plan::parse(&text, "text").unwrap(), plan);
    let json = serde_json::to_string(&plan).unwrap();
    assert_eq!(serde_json::from_str::<Plan>(&json).unwrap(), plan);
    let err = Plan::parse(&format!("{text}payout.split = 1\n"), "text").unwrap_err();
    assert!(err.to_string().contains("a personal account"), "{err}");
}

/// Plans that were exported before a firm could deny a payout always pay.
#[test]
fn plans_without_an_honor_probability_always_pay() {
    let mut json = serde_json::to_value(funded_plan()).unwrap();
    let pay = json["phases"][0]["pay"].as_object_mut().unwrap();
    pay.remove("honor_prob").unwrap();
    pay.remove("denial_bans").unwrap();
    assert_eq!(serde_json::from_value::<Plan>(json).unwrap(), funded_plan());
    assert!(!funded_plan().to_plan_text().contains("honor_prob"));
    let bad = [0.5, 1.5];
    let result = try_sweep_honor(&funded_plan(), &coin_strategy(), opts(10, 1, 1), &bad);
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("payout.honor_prob")
    );
    let result = try_sweep_honor(&funded_plan(), &coin_strategy(), opts(10, 1, 1), &[]);
    assert!(result.is_err());
}

#[test]
fn numbers_that_overflow_or_are_not_finite_are_rejected() {
    let text = funded_plan().to_plan_text();
    for (from, to) in [
        ("dd = 100", "dd = 1e999"),
        ("dd = 100", "dd = NaN"),
        ("dd = 100", "dd = 1_00"),
        ("payout.min_days = 1", "payout.min_days = 1.5"),
        (
            "payout.min_days = 1",
            "payout.min_days = 99999999999999999999",
        ),
        ("max_accounts = 1", "max_accounts = -1"),
    ] {
        let line = format!("\n{from}\n");
        assert!(text.contains(&line), "{from} is in the exported text");
        let broken = text.replacen(&line, &format!("\n{to}\n"), 1);
        assert!(Plan::parse(&broken, "test").is_err(), "accepted {to}");
    }
}

/// Runs `f` on its own thread and fails if it panics or is still running after 20 seconds.
fn finishes<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(f()));
    rx.recv_timeout(std::time::Duration::from_secs(20))
        .unwrap_or_else(|e| panic!("{what}: {e}"))
}

/// People write "no limit" as a huge number. The distance in price steps then does not fit an
/// integer, which once made the release build loop forever.
#[test]
fn huge_limits_behave_like_limits_that_are_never_reached() {
    type Edit = fn(&mut Plan, f64);
    let edits: [(&str, Edit); 5] = [
        ("daily limit", |p, v| p.phases[0].daily.dll = v),
        ("static drawdown", |p, v| p.phases[0].floor.dd = v),
        ("trailing drawdown", |p, v| {
            p.phases[0].floor.dd = v;
            p.phases[0].floor.ref_kind = DdRef::Intraday;
        }),
        ("trailing drawdown and daily limit", |p, v| {
            p.phases[0].floor.ref_kind = DdRef::Intraday;
            p.phases[0].floor.dd = v;
            p.phases[0].floor.gross = true;
            p.phases[0].daily.dll = v;
        }),
        ("lock", |p, v| {
            p.phases[0].floor.ref_kind = DdRef::Intraday;
            p.phases[0].floor.dd = 500.0;
            p.phases[0].floor.cap = Some(v);
        }),
    ];
    let text = "model = bracket\ntick_value = 1\nstop_ticks = 30\ntarget_ticks = 50\n\
                step_ticks = 10\ntrades_per_day = 3";
    for engine in ENGINES {
        for (what, edit) in edits {
            let run = move |v: f64| {
                finishes(&format!("{engine}, {what} {v:e}"), move || {
                    let mut plan = funded_plan();
                    edit(&mut plan, v);
                    plan.validate("huge limit").unwrap();
                    run_engine(engine, &plan, &strategy(text), opts(300, 5, 30)).results
                })
            };
            let far = run(1e9);
            for huge in [1e13, 9.2e18, 9.3e19, 1e20, 1e300] {
                let r = run(huge);
                assert_eq!(
                    (r.ev, r.frac_breach),
                    (far.ev, far.frac_breach),
                    "{what} {huge:e}"
                );
            }
        }
    }
}

/// A tick value so small that its reciprocal is infinite.
#[test]
fn tiny_positions_finish() {
    for engine in ENGINES {
        for tick in ["1e-300", "1e-310"] {
            let r = finishes(&format!("{engine} {tick}"), move || {
                let mut plan = funded_plan();
                plan.phases[0].daily.dll = 50.0;
                let s = strategy(&format!(
                    "model = bracket\ntick_value = {tick}\nstop_ticks = 10\ntarget_ticks = 10\n\
                     step_ticks = 1\ntrades_per_day = 1"
                ));
                run_engine(engine, &plan, &s, opts(20, 5, 3)).results
            });
            assert_eq!((r.ev, r.frac_horizon), (0.0, 1.0));
        }
    }
}

/// A custom model can be handed any account. The next new peak may lie further away than an
/// integer can count, and the trailing floor still has to be found.
#[test]
fn a_distant_peak_does_not_overflow() {
    let mut ph = plain_phase(PhaseKind::Funded);
    ph.floor.ref_kind = DdRef::Intraday;
    let s = strategy(
        "model = bracket\ntick_value = 1\nstop_ticks = 10\ntarget_ticks = 10\nstep_ticks = 1",
    );
    for far in [1e6, 1e20, 1e300] {
        let (exact, steps) = finishes(&format!("peak {far:e}"), {
            let (mut ph, br) = (ph.clone(), s.mdl.br);
            ph.floor.dd = far;
            move || {
                let mut wins = [0u32; 2];
                let cfg = ExecutionConfig {
                    tick_value: 1.0,
                    ..Default::default()
                };
                for (i, won) in wins.iter_mut().enumerate() {
                    let mut rng = Rng::from_seed(9);
                    for _ in 0..4_000 {
                        let mut a = Account {
                            x: 4.0,
                            x_day: 4.0,
                            m: far,
                            f_min: 0.0,
                            ..Default::default()
                        };
                        run_trade(&ph, &cfg, &mut a, 1.0, |ctx| {
                            if i == 0 {
                                trade_exact(&br, ctx, &mut rng);
                            } else {
                                br.trade_stepwise(ctx, &mut rng);
                            }
                        });
                        assert!(a.x == 14.0 || (a.x == 0.0 && a.failed), "{}", a.x);
                        *won += u32::from(a.x == 14.0);
                    }
                }
                (f64::from(wins[0]) / 4_000.0, f64::from(wins[1]) / 4_000.0)
            }
        });
        // Four dollars above the floor, ten below the target.
        for p in [exact, steps] {
            assert!((p - 4.0 / 14.0).abs() < 0.036, "peak {far:e}: {p}");
        }
    }
}

#[test]
fn script_length_is_bounded_and_its_end_is_a_horizon() {
    let long = vec!["1"; 1025].join(",");
    assert!(StrategyConfig::parse(&format!("model = script\nscript = {long}"), "t").is_err());
    let out = simulate(&funded_plan(), &script("1,2"), opts(1, 1, 100));
    assert_eq!(out.results.mean_t_funded, 2.0);
    assert_eq!(out.results.frac_horizon, 1.0);
}
