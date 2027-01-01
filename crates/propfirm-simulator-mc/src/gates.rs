//! 35 checks of the installed program, for `propfirm-simulator gates`.
//!
//! - G1 to G8 and F1 simulate plans whose exact result is known.
//! - T1 to T5 and X1 to X19 play fixed daily results through single rules, most of them with the
//!   numbers of an example from a firm.
//! - K1 checks that every documented key is accepted.
//!
//! They write `.plan` and `.strategy` texts and read them as the command line tool does.

use propfirm_simulator_core::{
    EndReason, PathRecord, Phase, Plan, SetStatus, TraceRow, daily, ddfloor, evalgate, fees,
    payout, sizing,
};

use crate::bracket;
use crate::model;
use crate::policy;
use crate::runner::{self, SimOptions};
use crate::stats::{NetStats, Results, Summary};
use crate::strategy::{self, StrategyConfig};

/// Paths of each simulated gate.
const GATE_PATHS: usize = 200_000;
const GATE_SEED: i64 = 1;
/// Trading days until the trader gives up: practically never.
const GIVE_UP: i64 = 1_000_000;

/// The result of [`run_all`].
#[derive(Debug, Clone)]
pub struct GateReport {
    /// Number of gates.
    pub total: usize,
    /// Number of failed gates.
    pub failed: usize,
    /// The table, one line per gate.
    pub lines: Vec<String>,
}

impl GateReport {
    /// Whether every gate passed.
    pub fn all_passed(&self) -> bool {
        self.failed == 0
    }

    /// Prints the table.
    pub fn print(&self) {
        for line in &self.lines {
            println!("{line}");
        }
    }
}

/// The rules of a phase before they are written as text.
#[derive(Clone)]
struct PhaseCfg {
    eval: bool,
    dd: f64,
    dd_ref: String,
    dd_gross: bool,
    floor_cap: String,
    breach: String,
    target: f64,
    consistency: f64,
    cons_action: String,
    pay_min_days: i64,
    pay_min: f64,
    pay_buffer: f64,
    pay_frac: f64,
    pay_max: String,
    pay_split: f64,
    pay_win_days: i64,
    pay_win_day_min: f64,
    pay_consistency: f64,
    pay_cons_scope: String,
    pay_floor_after: String,
    pay_fee: f64,
    contracts: String,
    micro: f64,
    dll: f64,
    dll_hard: bool,
    day_cap: f64,
    max_days: i64,
    min_days: i64,
    cons_target_base: bool,
    split_tiers: String,
    above_level: f64,
    above_share: f64,
    fee_pct: f64,
    max_count: i64,
    cycle_days: i64,
}

impl PhaseCfg {
    fn new(eval: bool, dd_ref: &str, floor_cap: &str) -> Self {
        Self {
            eval,
            dd: 2000.0,
            dd_ref: dd_ref.to_string(),
            dd_gross: false,
            floor_cap: floor_cap.to_string(),
            breach: "intraday".to_string(),
            target: 3000.0,
            consistency: 0.0,
            cons_action: "extend".to_string(),
            pay_min_days: 0,
            pay_min: 0.0,
            pay_buffer: 0.0,
            pay_frac: 1.0,
            pay_max: "none".to_string(),
            pay_split: 1.0,
            pay_win_days: 0,
            pay_win_day_min: 0.0,
            pay_consistency: 0.0,
            pay_cons_scope: "cycle".to_string(),
            pay_floor_after: "none".to_string(),
            pay_fee: 0.0,
            contracts: "0:1".to_string(),
            micro: 1.0,
            dll: 0.0,
            dll_hard: false,
            day_cap: 0.0,
            max_days: 0,
            min_days: 0,
            cons_target_base: false,
            split_tiers: "none".to_string(),
            above_level: 0.0,
            above_share: 0.0,
            fee_pct: 0.0,
            max_count: 0,
            cycle_days: 0,
        }
    }
}

/// The fees before they are written as text.
#[derive(Default, Clone, Copy)]
struct FeeCfg {
    eval: f64,
    monthly: bool,
    activation: f64,
    funded_monthly: f64,
}

fn phase_text(out: &mut String, n: usize, c: &PhaseCfg) {
    use std::fmt::Write;
    let _ = writeln!(out, "[phase{n}]");
    let _ = writeln!(out, "kind = {}", if c.eval { "eval" } else { "funded" });
    let _ = writeln!(out, "dd = {}", c.dd);
    let _ = writeln!(out, "dd_ref = {}", c.dd_ref);
    let _ = writeln!(out, "dd_gross = {}", if c.dd_gross { 1 } else { 0 });
    let _ = writeln!(out, "floor_cap = {}", c.floor_cap);
    let _ = writeln!(out, "breach = {}", c.breach);
    let _ = writeln!(out, "dll = {}", c.dll);
    let _ = writeln!(
        out,
        "dll_action = {}",
        if c.dll_hard { "hard" } else { "soft" }
    );
    let _ = writeln!(out, "target = {}", if c.eval { c.target } else { 0.0 });
    let _ = writeln!(out, "min_days = {}", c.min_days);
    let _ = writeln!(out, "max_days = {}", c.max_days);
    let _ = writeln!(out, "consistency = {}", c.consistency);
    let _ = writeln!(
        out,
        "cons_base = {}",
        if c.cons_target_base {
            "target"
        } else {
            "total"
        }
    );
    let _ = writeln!(out, "cons_action = {}", c.cons_action);
    let _ = writeln!(out, "win_days = 0");
    let _ = writeln!(out, "win_day_min = 0");
    let _ = writeln!(out, "day_profit_cap = {}", c.day_cap);
    let _ = writeln!(out, "contracts = {}", c.contracts);
    let _ = writeln!(out, "micro_ratio = {}", c.micro);
    if !c.eval {
        let _ = writeln!(out, "payout.min_days = {}", c.pay_min_days);
        let _ = writeln!(out, "payout.win_days = {}", c.pay_win_days);
        let _ = writeln!(out, "payout.win_day_min = {}", c.pay_win_day_min);
        let _ = writeln!(out, "payout.consistency = {}", c.pay_consistency);
        let _ = writeln!(out, "payout.cons_scope = {}", c.pay_cons_scope);
        let _ = writeln!(out, "payout.buffer = {}", c.pay_buffer);
        let _ = writeln!(out, "payout.buffer_withdrawable = 0");
        let _ = writeln!(out, "payout.min_profit = 0");
        let _ = writeln!(out, "payout.frac = {}", c.pay_frac);
        let _ = writeln!(out, "payout.frac_base = balance");
        let _ = writeln!(out, "payout.min = {}", c.pay_min);
        let _ = writeln!(out, "payout.max = {}", c.pay_max);
        let _ = writeln!(out, "payout.split = {}", c.pay_split);
        let _ = writeln!(out, "payout.split_tiers = {}", c.split_tiers);
        let _ = writeln!(out, "payout.split_above_level = {}", c.above_level);
        let _ = writeln!(out, "payout.split_above_size = 0");
        let _ = writeln!(out, "payout.split_above = {}", c.above_share);
        let _ = writeln!(out, "payout.cycle_days = {}", c.cycle_days);
        let _ = writeln!(out, "payout.max_count = {}", c.max_count);
        let _ = writeln!(out, "payout.floor_after = {}", c.pay_floor_after);
        let _ = writeln!(out, "payout.fee = {}", c.pay_fee);
        let _ = writeln!(out, "payout.fee_pct = {}", c.fee_pct);
        let _ = writeln!(out, "payout.lifetime_cap = 0");
        let _ = writeln!(out, "payout.new_profit_share = 0");
    }
}

fn header_text(out: &mut String, id: &str, nphases: usize, fc: FeeCfg) {
    use std::fmt::Write;
    let _ = writeln!(out, "id = {id}");
    let _ = writeln!(out, "firm = test");
    let _ = writeln!(out, "size = 50000");
    let _ = writeln!(out, "complete = 1");
    let _ = writeln!(out, "assumed = none");
    let _ = writeln!(out, "fee.eval = {}", fc.eval);
    let _ = writeln!(
        out,
        "fee.billing = {}",
        if fc.monthly { "monthly" } else { "once" }
    );
    let _ = writeln!(out, "fee.reset = 0");
    let _ = writeln!(out, "fee.activation = {}", fc.activation);
    let _ = writeln!(out, "fee.funded_monthly = {}", fc.funded_monthly);
    let _ = writeln!(out, "max_accounts = 1");
    let _ = writeln!(out, "phases = {nphases}");
}

/// The evaluation `c` and a funded account with a static floor.
fn eval_plan(id: &str, c: &PhaseCfg, fc: FeeCfg) -> String {
    let mut t = String::new();
    header_text(&mut t, id, 2, fc);
    phase_text(&mut t, 1, c);
    let f = PhaseCfg::new(false, "static", "none");
    phase_text(&mut t, 2, &f);
    t
}

/// The evaluation `e` and the funded account `f`.
fn eval_plan2(id: &str, e: &PhaseCfg, f: &PhaseCfg, fc: FeeCfg) -> String {
    let mut t = String::new();
    header_text(&mut t, id, 2, fc);
    phase_text(&mut t, 1, e);
    phase_text(&mut t, 2, f);
    t
}

/// A funded account without an evaluation.
fn funded_plan(id: &str, c: &PhaseCfg, fc: FeeCfg) -> String {
    let mut t = String::new();
    header_text(&mut t, id, 1, fc);
    phase_text(&mut t, 1, c);
    t
}

fn bracket_strategy(step: i64, tpd: i64, edge: f64, keep: f64) -> String {
    format!(
        "name = gate\nmodel = bracket\ntick_value = 1\ncontracts = 1\ncost_rt = 0\nslip_ticks = 0\n\
         trades_per_day = {tpd}\nstop_ticks = 100\ntarget_ticks = 100\nstep_ticks = {step}\n\
         eval_give_up_days = {GIVE_UP}\nedge_ticks = {edge}\npayout_keep = {keep}\n"
    )
}

fn script_strategy(values: &str, contracts: f64, give_up: i64) -> String {
    format!(
        "name = script\nmodel = script\ntick_value = 1\ncontracts = {contracts}\n\
         script = {values}\neval_give_up_days = {give_up}\n"
    )
}

fn must_load(ptext: &str, stext: &str) -> (Plan, StrategyConfig) {
    let p = Plan::parse(ptext, "gate-plan").expect("gate plan must parse");
    let s = StrategyConfig::parse(stext, "gate-strategy").expect("gate strategy must parse");
    (p, s)
}

fn sim_gate(ptext: &str, stext: &str, paths: usize, max_days: i64) -> (Summary, Vec<f64>) {
    let (p, s) = must_load(ptext, stext);
    runner::simulate_raw(
        &p,
        &s,
        SimOptions {
            paths,
            seed: GATE_SEED,
            max_days,
            ..Default::default()
        },
    )
}

fn pass_rate_gate(c: &PhaseCfg, step: i64, tpd: i64, edge: f64) -> (Summary, Vec<f64>) {
    let pt = eval_plan("gate", c, FeeCfg::default());
    let st = bracket_strategy(step, tpd, edge, 0.0);
    sim_gate(&pt, &st, GATE_PATHS, 1)
}

/// Standard error of a share `q` of `n` paths.
fn prop_se(q: f64, n: usize) -> f64 {
    (q * (1.0 - q) / (n as f64)).sqrt()
}

/// Average profit of a bracket trade in ticks, found by iteration over all prices.
fn dp_expected_ticks(u: f64, a: usize, c: usize, stop: f64, target: f64) -> f64 {
    let n = a + c;
    let mut v = vec![0.0; n + 1];
    v[n] = 1.0;
    for _ in 0..20_000 {
        for i in 1..n {
            v[i] = u * v[i + 1] + (1.0 - u) * v[i - 1];
        }
    }
    let pw = v[a];
    pw * target - (1.0 - pw) * stop
}

/// The comparisons of one gate.
struct Chk {
    total: usize,
    bad: usize,
    details: Vec<String>,
}

impl Chk {
    fn new() -> Self {
        Self {
            total: 0,
            bad: 0,
            details: Vec::new(),
        }
    }

    fn expect(&mut self, case_name: &str, what: &str, got: f64, want: f64) {
        self.total += 1;
        if (got - want).abs() > 1.0e-9 {
            self.bad += 1;
            self.details
                .push(format!("    {case_name}: {what} = {got}, expected {want}"));
        }
    }

    fn expect_text(&mut self, case_name: &str, what: &str, got: &str, want: &str) {
        self.total += 1;
        if got != want {
            self.bad += 1;
            self.details.push(format!(
                "    {case_name}: {what} = '{got}', expected '{want}'"
            ));
        }
    }
}

/// Plays fixed daily results through a plan.
fn run_script(ptext: &str, values: &str, contracts: f64) -> (Vec<TraceRow>, PathRecord) {
    let st = script_strategy(values, contracts, GIVE_UP);
    let (p, s) = must_load(ptext, &st);
    runner::trace_path(&p, &s, SimOptions::default())
}

fn script_plan_funded(dd: f64, dd_ref: &str, cap: &str) -> String {
    let mut c = PhaseCfg::new(false, dd_ref, cap);
    c.dd = dd;
    c.pay_min_days = 1000;
    funded_plan("script", &c, FeeCfg::default())
}

/// The value `first`, then `n` days without profit or loss.
fn zeros(first: &str, n: usize) -> String {
    let mut t = first.to_string();
    for _ in 0..n {
        t.push_str(",0");
    }
    t
}

fn static_funded(dd: f64) -> PhaseCfg {
    let mut c = PhaseCfg::new(false, "static", "none");
    c.dd = dd;
    c
}

impl GateReport {
    /// Passes if the estimate is close enough to the exact value for its standard error.
    fn report(&mut self, name: &str, est: f64, exact: f64, se: f64) {
        let ok = (est - exact).abs() <= 4.0 * se;
        self.total += 1;
        if !ok {
            self.failed += 1;
        }
        self.lines.push(format!(
            "{name:<6}{est:<12.6}{exact:<14.6}{se:<12.6}{}",
            if ok { "PASS" } else { "FAIL" }
        ));
    }

    fn report_text(&mut self, name: &str, est: &str, exact: &str, se: &str, ok: bool) {
        self.total += 1;
        if !ok {
            self.failed += 1;
        }
        self.lines.push(format!(
            "{name:<6}{est:<12}{exact:<14}{se:<12}{}",
            if ok { "PASS" } else { "FAIL" }
        ));
    }

    fn case_result(&mut self, name: &str, c: Chk) {
        self.total += 1;
        if c.bad > 0 {
            self.failed += 1;
        }
        for d in c.details {
            self.lines.push(d);
        }
        let summary = format!("{}/{} checks", c.total - c.bad, c.total);
        self.lines.push(format!(
            "{name:<6}{summary:<38}{}",
            if c.bad == 0 { "PASS" } else { "FAIL" }
        ));
    }
}

/// Runs all gates.
pub fn run_all() -> GateReport {
    let mut rep = GateReport {
        total: 0,
        failed: 0,
        lines: vec![format!(
            "{:<6}{:<12}{:<14}{:<12}result",
            "gate", "estimate", "exact", "SE"
        )],
    };
    let n = GATE_PATHS;

    // G1: static floor
    let c1 = PhaseCfg::new(true, "static", "none");
    let (s1, n1) = pass_rate_gate(&c1, 25, 4, 0.0);
    rep.report("G1", s1.pass_rate(), 0.4, prop_se(0.4, n));

    // G2: trailing intraday floor without cap, one-step trades
    let c2 = PhaseCfg::new(true, "intraday", "none");
    let (s2, _) = pass_rate_gate(&c2, 100, 1, 0.0);
    let g2 = (2000.0_f64 / 2100.0).powi(30);
    rep.report("G2", s2.pass_rate(), g2, prop_se(g2, n));

    // G3: trailing intraday floor with cap 100
    let c3 = PhaseCfg::new(true, "intraday", "100");
    let (s3, _) = pass_rate_gate(&c3, 100, 1, 0.0);
    let g3 = (2000.0_f64 / 2100.0).powi(21) * 2000.0 / 2900.0;
    rep.report("G3", s3.pass_rate(), g3, prop_se(g3, n));

    // G4: static floor with edge_ticks = 2
    let c4 = PhaseCfg::new(true, "static", "none");
    let (s4, _) = pass_rate_gate(&c4, 25, 4, 2.0);
    let u = bracket::solve_u(2.0, 4, 4, 100.0, 100.0);
    let r = (1.0 - u) / u;
    let g4 = (1.0 - r.powi(80)) / (1.0 - r.powi(200));
    rep.report("G4", s4.pass_rate(), g4, prop_se(g4, n));

    // G4u: the step probability of G4, checked with a different method
    let e_dp = dp_expected_ticks(u, 4, 4, 100.0, 100.0);
    rep.report_text(
        "G4u",
        &format!("{e_dp:.9}"),
        "2.000000000",
        "tol 1e-9",
        (e_dp - 2.0).abs() < 1.0e-9,
    );

    // G5: floor trailing at the end of the day, with cap 100: easier than G3, harder than G1
    let c5 = PhaseCfg::new(true, "eod", "100");
    let (s5, _) = pass_rate_gate(&c5, 25, 4, 0.0);
    let p5 = s5.pass_rate();
    let se5 = s5.pass_se();
    rep.report_text(
        "G5",
        &format!("{p5:.6}"),
        &format!("({g3:.4}, 0.4)"),
        &format!("{se5:.6}"),
        p5 - g3 > 4.0 * se5 && 0.4 - p5 > 4.0 * se5,
    );

    // G6: funded account with a static floor: final balance + withdrawals are 0 on average
    let mut c6 = PhaseCfg::new(false, "static", "none");
    c6.pay_min = 100.0;
    let (s6, _) = sim_gate(
        &funded_plan("g6", &c6, FeeCfg::default()),
        &bracket_strategy(25, 4, 0.0, 500.0),
        n,
        300,
    );
    rep.report("G6", s6.mean_x_plus_w(), 0.0, s6.mean_x_plus_w_se());

    // G7: the same with a floor trailing intraday, cap 100 and buffer 2100
    let mut c7 = PhaseCfg::new(false, "intraday", "100");
    c7.pay_min = 100.0;
    c7.pay_buffer = 2100.0;
    let (s7, _) = sim_gate(
        &funded_plan("g7", &c7, FeeCfg::default()),
        &bracket_strategy(25, 4, 0.0, 500.0),
        n,
        300,
    );
    rep.report("G7", s7.mean_x_plus_w(), 0.0, s7.mean_x_plus_w_se());

    // F1: fair game with a daily profit cap
    let mut cf = PhaseCfg::new(false, "static", "none");
    cf.pay_min = 100.0;
    cf.day_cap = 50.0;
    let (sf, _) = sim_gate(
        &funded_plan("f1", &cf, FeeCfg::default()),
        &bracket_strategy(25, 4, 0.0, 0.0),
        n,
        300,
    );
    rep.report("F1", sf.fair_game(), 0.0, sf.fair_game_se());

    // G8: the same seed gives exactly the same result as in G1
    let (s8, n8) = pass_rate_gate(&c1, 25, 4, 0.0);
    let same = n8 == n1
        && s8.n == s1.n
        && s8.passed == s1.passed
        && s8.sum_t_eval_passed.to_bits() == s1.sum_t_eval_passed.to_bits();
    rep.report_text(
        "G8",
        if same { "identical" } else { "DIFFERENT" },
        "identical",
        "-",
        same,
    );

    // T1 to T5 (G9 of the specification)
    run_script_t1_t5(&mut rep);

    run_extra_x1_x19(&mut rep);

    // K1: known keys
    run_keys_k1(&mut rep);

    rep.lines.push(format!(
        "{} of {} gates pass",
        rep.total - rep.failed,
        rep.total
    ));
    rep
}

fn run_script_t1_t5(rep: &mut GateReport) {
    // T1: EOD trailing floor with lock at 0
    {
        let mut c = Chk::new();
        let (rows, rec) = run_script(&script_plan_funded(2000.0, "eod", "0"), "500,1500", 1.0);
        c.expect("T1", "rows", rows.len() as f64, 2.0);
        c.expect("T1", "day1 x", rows[0].x, 500.0);
        c.expect("T1", "day1 f", rows[0].f, -1500.0);
        c.expect("T1", "day2 x", rows[1].x, 2000.0);
        c.expect("T1", "day2 f", rows[1].f, 0.0);
        c.expect(
            "T1",
            "reason horizon",
            rec.reason.index() as f64,
            EndReason::Horizon.index() as f64,
        );
        rep.case_result("T1", c);
    }
    // T2: EOD trailing floor with dip and recovery
    {
        let mut c = Chk::new();
        let (rows, _) = run_script(
            &script_plan_funded(3000.0, "eod", "0"),
            "2000,-1500,3000",
            1.0,
        );
        c.expect("T2", "rows", rows.len() as f64, 3.0);
        c.expect("T2", "day1 f", rows[0].f, -1000.0);
        c.expect("T2", "day2 f", rows[1].f, -1000.0);
        c.expect("T2", "day3 f", rows[2].f, 0.0);
        c.expect("T2", "day1 x", rows[0].x, 2000.0);
        c.expect("T2", "day2 x", rows[1].x, 500.0);
        c.expect("T2", "day3 x", rows[2].x, 3500.0);
        rep.case_result("T2", c);
    }
    // T3: floor never falls
    {
        let mut c = Chk::new();
        let (rows, _) = run_script(
            &script_plan_funded(3000.0, "intraday", "0"),
            "1000,-1000",
            1.0,
        );
        c.expect("T3", "rows", rows.len() as f64, 2.0);
        c.expect("T3", "day1 x", rows[0].x, 1000.0);
        c.expect("T3", "day1 f", rows[0].f, -2000.0);
        c.expect("T3", "day2 x", rows[1].x, 0.0);
        c.expect("T3", "day2 f", rows[1].f, -2000.0);
        rep.case_result("T3", c);
    }
    // T4: evaluation consistency (extend)
    {
        let mut c = Chk::new();
        let mut e = PhaseCfg::new(true, "eod", "0");
        e.consistency = 0.55;
        let mut f = PhaseCfg::new(false, "static", "none");
        f.pay_min_days = 1000;
        let pt = eval_plan2("script", &e, &f, FeeCfg::default());
        let st = "name = script\nmodel = script\ntick_value = 1\ncontracts = 1\nstop_at_target = 0\neval_give_up_days = 1000000\nscript = 2200,800,500,500\n";
        let (p, s) = must_load(&pt, st);
        let (rows, rec) = runner::trace_path(&p, &s, SimOptions::default());
        c.expect("T4", "rows", rows.len() as f64, 4.0);
        c.expect("T4", "day1 x", rows[0].x, 2200.0);
        c.expect("T4", "day2 x", rows[1].x, 3000.0);
        c.expect("T4", "day3 x", rows[2].x, 3500.0);
        c.expect("T4", "day4 x", rows[3].x, 4000.0);
        c.expect_text("T4", "day1 event", &rows[0].event, "");
        c.expect_text("T4", "day2 event", &rows[1].event, "");
        c.expect_text("T4", "day3 event", &rows[2].event, "");
        c.expect_text("T4", "day4 event", &rows[3].event, "passed");
        c.expect(
            "T4",
            "reached funded",
            if rec.passed { 1.0 } else { 0.0 },
            1.0,
        );
        rep.case_result("T4", c);
    }
    // T5: payout with floor reset
    {
        let mut c = Chk::new();
        let mut f = PhaseCfg::new(false, "eod", "0");
        f.pay_min_days = 5;
        f.pay_win_days = 5;
        f.pay_win_day_min = 150.0;
        f.pay_frac = 0.5;
        f.pay_max = "2000".to_string();
        f.pay_min = 125.0;
        f.pay_split = 0.9;
        f.pay_fee = 30.0;
        f.pay_floor_after = "0".to_string();
        f.contracts = "0:2,1500:3,2000:5".to_string();
        f.micro = 10.0;
        let (rows, rec) = run_script(
            &funded_plan("script", &f, FeeCfg::default()),
            "1200,1200,1200,1200,1200",
            1.0,
        );
        c.expect("T5", "rows", rows.len() as f64, 5.0);
        c.expect("T5", "day4 x", rows[3].x, 4800.0);
        c.expect("T5", "day4 k", rows[3].k as f64, 0.0);
        c.expect("T5", "day5 x", rows[4].x, 4000.0);
        c.expect("T5", "day5 f", rows[4].f, 0.0);
        c.expect("T5", "day5 k", rows[4].k as f64, 1.0);
        c.expect("T5", "day5 b", rows[4].b, 0.0);
        c.expect("T5", "day5 p", rows[4].p, 0.0);
        c.expect("T5", "day5 n", rows[4].n as f64, 0.0);
        c.expect("T5", "day5 w", rows[4].w as f64, 0.0);
        c.expect("T5", "payouts", rec.payouts as f64, 1.0);
        c.expect("T5", "gross", rec.gross, 2000.0);
        c.expect("T5", "net", rec.net, 1770.0);
        rep.case_result("T5", c);
    }
}

fn run_extra_x1_x19(rep: &mut GateReport) {
    // X1: tiered split, fee, fee_pct
    {
        let mut c = Chk::new();
        let mut f = static_funded(5000.0);
        f.pay_min = 100.0;
        f.pay_fee = 10.0;
        f.fee_pct = 0.1;
        f.split_tiers = "1000:1,inf:0.5".to_string();
        let (_, rec) = run_script(&funded_plan("x", &f, FeeCfg::default()), "600,600,600", 1.0);
        c.expect("X1", "payouts", rec.payouts as f64, 3.0);
        c.expect("X1", "gross", rec.gross, 1800.0);
        c.expect("X1", "net", rec.net, 1230.0);
        rep.case_result("X1", c);
    }
    // X2: split above balance level
    {
        let mut c = Chk::new();
        let mut f = static_funded(5000.0);
        f.pay_min = 100.0;
        f.above_level = 4000.0;
        f.above_share = 0.8;
        f.pay_split = 0.9;
        let (_, rec) = run_script(&funded_plan("x", &f, FeeCfg::default()), "5000", 1.0);
        c.expect("X2", "net", rec.net, 4400.0);
        rep.case_result("X2", c);
    }
    // X3: fees
    {
        let mut c = Chk::new();
        let e = PhaseCfg::new(true, "static", "none");
        let mut f = PhaseCfg::new(false, "static", "none");
        f.pay_min_days = 1000;
        let fc = FeeCfg {
            eval: 49.0,
            monthly: true,
            activation: 149.0,
            funded_monthly: 10.0,
        };
        let (_, rec) = run_script(&eval_plan2("x", &e, &f, fc), &zeros("0", 44), 1.0);
        c.expect("X3", "monthly eval fee", rec.fees, 147.0);
        c.expect("X3", "not funded", if rec.passed { 1.0 } else { 0.0 }, 0.0);
        let (_, rec) = run_script(&eval_plan2("x", &e, &f, fc), &zeros("3000", 22), 1.0);
        c.expect("X3", "eval+act+2mo funded", rec.fees, 218.0);
        c.expect("X3", "T_eval", rec.t_eval as f64, 1.0);
        c.expect("X3", "T_funded", rec.t_funded as f64, 22.0);
        let fc_once = FeeCfg {
            eval: 49.0,
            monthly: false,
            activation: 0.0,
            funded_monthly: 0.0,
        };
        let (_, rec) = run_script(&eval_plan2("x", &e, &f, fc_once), &zeros("0", 44), 1.0);
        c.expect("X3", "one-off eval fee", rec.fees, 49.0);
        rep.case_result("X3", c);
    }
    // X4: graduation
    {
        let mut c = Chk::new();
        let mut f = static_funded(5000.0);
        f.pay_min = 100.0;
        f.max_count = 1;
        let (rows, rec) = run_script(&funded_plan("x", &f, FeeCfg::default()), "600,600", 1.0);
        c.expect(
            "X4",
            "reason",
            rec.reason.index() as f64,
            EndReason::Graduated.index() as f64,
        );
        c.expect("X4", "days", rows.len() as f64, 1.0);
        rep.case_result("X4", c);
    }
    // X5: DLL hard & soft
    {
        let mut c = Chk::new();
        let mut f = static_funded(5000.0);
        f.dll = 600.0;
        f.dll_hard = true;
        let (_, rec) = run_script(&funded_plan("x", &f, FeeCfg::default()), "-600", 1.0);
        c.expect(
            "X5",
            "hard breach",
            rec.reason.index() as f64,
            EndReason::Breach.index() as f64,
        );
        let mut g = static_funded(5000.0);
        g.dll = 600.0;
        let (_, rec) = run_script(&funded_plan("x", &g, FeeCfg::default()), "-600", 1.0);
        c.expect(
            "X5",
            "soft no breach",
            rec.reason.index() as f64,
            EndReason::Horizon.index() as f64,
        );
        let mut h = static_funded(5000.0);
        h.dll = 601.0;
        h.dll_hard = true;
        let (_, rec) = run_script(&funded_plan("x", &h, FeeCfg::default()), "-600", 1.0);
        c.expect(
            "X5",
            "hard below limit",
            rec.reason.index() as f64,
            EndReason::Horizon.index() as f64,
        );
        rep.case_result("X5", c);
    }
    // X6: day_profit_cap
    {
        let mut c = Chk::new();
        let mut f = static_funded(5000.0);
        f.day_cap = 400.0;
        f.pay_min_days = 1000;
        let (rows, _) = run_script(&funded_plan("x", &f, FeeCfg::default()), "1000,1000", 1.0);
        c.expect("X6", "day1 x", rows[0].x, 400.0);
        c.expect("X6", "day1 d", rows[0].d, 400.0);
        c.expect("X6", "day2 x", rows[1].x, 800.0);
        rep.case_result("X6", c);
    }
    // X7: scaling table
    {
        let mut c = Chk::new();
        let mut f = static_funded(100_000.0);
        f.pay_min_days = 1000;
        f.micro = 10.0;
        f.contracts = "0:2,1500:3,2000:5".to_string();
        let (rows, _) = run_script(
            &funded_plan("x", &f, FeeCfg::default()),
            "1000,1000,1000",
            10.0,
        );
        c.expect("X7", "day1 x", rows[0].x, 2000.0);
        c.expect("X7", "day2 x", rows[1].x, 7000.0);
        c.expect("X7", "day3 x", rows[2].x, 12000.0);
        let (rows, _) = run_script(&funded_plan("x", &f, FeeCfg::default()), "-100,1000", 10.0);
        c.expect("X7", "neg day1 x", rows[0].x, -200.0);
        c.expect("X7", "neg uses first row", rows[1].x, 1800.0);
        rep.case_result("X7", c);
    }
    // X8: eval timeout
    {
        let mut c = Chk::new();
        let mut e = PhaseCfg::new(true, "static", "none");
        e.max_days = 14;
        let f = PhaseCfg::new(false, "static", "none");
        let (_, rec) = run_script(
            &eval_plan2("x", &e, &f, FeeCfg::default()),
            &zeros("0", 14),
            1.0,
        );
        c.expect(
            "X8",
            "timeout",
            rec.reason.index() as f64,
            EndReason::Timeout.index() as f64,
        );
        c.expect("X8", "t_eval", rec.t_eval as f64, 10.0);
        rep.case_result("X8", c);
    }
    // X9: cons_action = fail
    {
        let mut c = Chk::new();
        let mut e = PhaseCfg::new(true, "static", "none");
        e.target = 1000.0;
        e.consistency = 0.5;
        e.cons_action = "fail".to_string();
        let f = PhaseCfg::new(false, "static", "none");
        let (_, rec) = run_script(&eval_plan2("x", &e, &f, FeeCfg::default()), "600", 1.0);
        c.expect(
            "X9",
            "blocked",
            rec.reason.index() as f64,
            EndReason::Blocked.index() as f64,
        );
        rep.case_result("X9", c);
    }
    // X10: payout cycle_days = 7 -> 5 trading days
    {
        let mut c = Chk::new();
        let mut f = static_funded(5000.0);
        f.pay_min = 100.0;
        f.cycle_days = 7;
        let (rows, rec) = run_script(
            &funded_plan("x", &f, FeeCfg::default()),
            "100,100,100,100,100,100",
            1.0,
        );
        c.expect("X10", "day4 k", rows[3].k as f64, 0.0);
        c.expect("X10", "day5 k", rows[4].k as f64, 1.0);
        c.expect("X10", "gross", rec.gross, 500.0);
        rep.case_result("X10", c);
    }
    // X11: EOD breach before today's peak update
    {
        let mut c = Chk::new();
        let mut f = PhaseCfg::new(false, "eod", "none");
        f.dd = 2000.0;
        f.pay_min_days = 1000;
        f.breach = "eod".to_string();
        let (_, rec) = run_script(&funded_plan("x", &f, FeeCfg::default()), "2000,-4000", 1.0);
        c.expect(
            "X11",
            "breach",
            rec.reason.index() as f64,
            EndReason::Breach.index() as f64,
        );
        let (_, rec) = run_script(&funded_plan("x", &f, FeeCfg::default()), "2000,-1999", 1.0);
        c.expect(
            "X11",
            "no breach",
            rec.reason.index() as f64,
            EndReason::Horizon.index() as f64,
        );
        rep.case_result("X11", c);
    }
    // X12: evaluation coasting
    {
        let mut c = Chk::new();
        let mut e = PhaseCfg::new(true, "static", "none");
        e.target = 1000.0;
        e.min_days = 3;
        e.micro = 10.0;
        let mut f = PhaseCfg::new(false, "static", "none");
        f.pay_min_days = 1000;
        let (rows, rec) = run_script(
            &eval_plan2("x", &e, &f, FeeCfg::default()),
            "1000,100,100",
            1.0,
        );
        c.expect("X12", "rows", rows.len() as f64, 3.0);
        c.expect("X12", "day1 x", rows[0].x, 1000.0);
        c.expect("X12", "day2 x", rows[1].x, 1010.0);
        c.expect("X12", "day3 x", rows[2].x, 1020.0);
        c.expect("X12", "day3 n", rows[2].n as f64, 3.0);
        c.expect_text("X12", "day2 ev", &rows[1].event, "");
        c.expect_text("X12", "day3 ev", &rows[2].event, "passed");
        c.expect("X12", "passed", if rec.passed { 1.0 } else { 0.0 }, 1.0);
        rep.case_result("X12", c);
    }
    // X13: eval_give_up_days
    {
        let mut c = Chk::new();
        let e = PhaseCfg::new(true, "static", "none");
        let f = PhaseCfg::new(false, "static", "none");
        let pt = eval_plan2("x", &e, &f, FeeCfg::default());
        let st = script_strategy(&zeros("0", 9), 1.0, 5);
        let (p, s) = must_load(&pt, &st);
        let (rows, rec) = runner::trace_path(&p, &s, SimOptions::default());
        c.expect(
            "X13",
            "horizon",
            rec.reason.index() as f64,
            EndReason::Horizon.index() as f64,
        );
        c.expect("X13", "days", rows.len() as f64, 5.0);
        c.expect("X13", "t_eval", rec.t_eval as f64, 5.0);
        c.expect("X13", "not funded", if rec.passed { 1.0 } else { 0.0 }, 0.0);
        rep.case_result("X13", c);
    }
    // X15: first-payout waiting time
    {
        let mut c = Chk::new();
        let mut e = PhaseCfg::new(true, "static", "none");
        e.target = 1000.0;
        let mut f = static_funded(5000.0);
        f.pay_min = 100.0;
        f.pay_min_days = 5;
        let (_, rec) = run_script(
            &eval_plan2("x", &e, &f, FeeCfg::default()),
            "1000,100,100,100,100,100,100",
            1.0,
        );
        c.expect("X15", "payouts", rec.payouts as f64, 1.0);
        c.expect("X15", "first_pay_funded", rec.first_pay_funded as f64, 5.0);
        c.expect("X15", "first_pay_eval", rec.first_pay_eval as f64, 1.0);
        let mut sm = Summary::default();
        sm.add(&rec);
        let res = Results::from_summary("x", "x", 1, 1, 1, "none", &sm, &NetStats::default());
        c.expect(
            "X15",
            "mean_days_first_payout",
            res.mean_days_first_payout,
            5.0,
        );
        c.expect(
            "X15",
            "mean_days_total_first_payout",
            res.mean_days_total_first_payout,
            6.0,
        );
        rep.case_result("X15", c);
    }
    // X14: static floor with floor_after
    {
        let mut c = Chk::new();
        let mut f = static_funded(2000.0);
        f.pay_min = 100.0;
        f.pay_frac = 0.5;
        f.pay_win_days = 1;
        f.pay_win_day_min = 500.0;
        f.pay_floor_after = "300".to_string();
        let (rows, rec) = run_script(
            &funded_plan("x", &f, FeeCfg::default()),
            "1000,-100,-100",
            1.0,
        );
        c.expect("X14", "rows", rows.len() as f64, 3.0);
        c.expect("X14", "day1 f", rows[0].f, 300.0);
        c.expect("X14", "day1 x", rows[0].x, 500.0);
        c.expect("X14", "day1 k", rows[0].k as f64, 1.0);
        c.expect("X14", "day2 x", rows[1].x, 400.0);
        c.expect("X14", "day2 f", rows[1].f, 300.0);
        c.expect("X14", "day3 x", rows[2].x, 300.0);
        c.expect(
            "X14",
            "breach",
            rec.reason.index() as f64,
            EndReason::Breach.index() as f64,
        );
        c.expect("X14", "net", rec.net, 500.0);
        rep.case_result("X14", c);
    }
    // X16: gross trailing drawdown (dd_gross = 1)
    {
        let mut c = Chk::new();
        let mut f = PhaseCfg::new(false, "intraday", "0");
        f.dd = 2000.0;
        f.dd_gross = true;
        f.pay_min_days = 1;
        f.pay_min = 250.0;
        f.pay_frac = 1.0;
        f.pay_split = 0.5;
        let (rows, rec) = run_script(
            &funded_plan("x", &f, FeeCfg::default()),
            "500,300,-1200",
            1.0,
        );
        c.expect("X16", "day1 x", rows[0].x, 0.0);
        c.expect("X16", "day1 f", rows[0].f, -1500.0);
        c.expect("X16", "day2 f", rows[1].f, -1200.0);
        c.expect("X16", "day2 x", rows[1].x, 0.0);
        c.expect(
            "X16",
            "breach",
            rec.reason.index() as f64,
            EndReason::Breach.index() as f64,
        );
        c.expect("X16", "gross", rec.gross, 800.0);
        c.expect("X16", "net", rec.net, 400.0);
        rep.case_result("X16", c);
    }
    // X17: perpetual consistency
    {
        let mut c = Chk::new();
        let mut f = PhaseCfg::new(false, "eod", "100");
        f.dd = 2000.0;
        f.pay_min_days = 5;
        f.cycle_days = 5;
        f.pay_consistency = 0.2;
        f.pay_cons_scope = "perpetual".to_string();
        f.pay_buffer = 2100.0;
        f.pay_min = 800.0;
        f.pay_max = "1200".to_string();
        f.pay_split = 0.9;
        f.max_count = 5;
        f.pay_floor_after = "100".to_string();
        let (rows, rec) = run_script(
            &funded_plan("x", &f, FeeCfg::default()),
            "600,600,600,600,600,200,200,200,200,200,500,500,500,500",
            1.0,
        );
        c.expect("X17", "day5 k", rows[4].k as f64, 1.0);
        c.expect("X17", "day10 blocked", rows[9].k as f64, 1.0);
        c.expect("X17", "day14 k", rows[13].k as f64, 2.0);
        c.expect("X17", "gross", rec.gross, 2100.0);
        rep.case_result("X17", c);
    }
    // X18: gross consistency
    {
        let mut c = Chk::new();
        let mut f = PhaseCfg::new(false, "eod", "0");
        f.dd = 2000.0;
        f.pay_min_days = 5;
        f.pay_win_days = 5;
        f.pay_win_day_min = 150.0;
        f.pay_consistency = 0.45;
        f.pay_cons_scope = "gross".to_string();
        f.pay_frac = 0.5;
        f.pay_min = 250.0;
        f.pay_max = "1500".to_string();
        f.pay_split = 0.8;
        f.max_count = 5;
        f.pay_floor_after = "0".to_string();
        let (rows, rec) = run_script(
            &funded_plan("x", &f, FeeCfg::default()),
            "300,300,300,300,300,200,200,200,200,200",
            1.0,
        );
        c.expect("X18", "day5 x", rows[4].x, 750.0);
        c.expect("X18", "day5 f", rows[4].f, 0.0);
        c.expect("X18", "day10 x", rows[9].x, 875.0);
        c.expect("X18", "gross", rec.gross, 1625.0);
        rep.case_result("X18", c);
    }
    // X19: entry cost causing immediate intraday breach before step 1
    {
        let mut c = Chk::new();
        let mut f = static_funded(10.0);
        f.pay_min_days = 1000;
        let pt = funded_plan("x", &f, FeeCfg::default());
        let st =
            "name = s\nmodel = script\ntick_value = 1\ncontracts = 1\ncost_rt = 12\nscript = 500\n";
        let (p, s) = must_load(&pt, st);
        let (_, rec) = runner::trace_path(&p, &s, SimOptions::default());
        c.expect(
            "X19",
            "breach",
            rec.reason.index() as f64,
            EndReason::Breach.index() as f64,
        );
        c.expect("X19", "x_end", rec.x_end, -12.0);
        rep.case_result("X19", c);
    }
}

fn run_keys_k1(rep: &mut GateReport) {
    let mut c = Chk::new();
    let mut ph = Phase::default();
    for &k in ddfloor::KEYS {
        c.expect(
            "K1",
            k,
            if ph.floor.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    for &k in daily::KEYS {
        c.expect(
            "K1",
            k,
            if ph.daily.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    for &k in sizing::KEYS {
        c.expect(
            "K1",
            k,
            if ph.sizing.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    for &k in evalgate::KEYS {
        c.expect(
            "K1",
            k,
            if ph.gate.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    for &k in payout::KEYS {
        c.expect(
            "K1",
            k,
            if ph.pay.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    let mut fe = fees::FeeSchedule::default();
    for &k in fees::KEYS {
        c.expect(
            "K1",
            k,
            if fe.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    let mut po = policy::PolicyRule::default();
    for &k in policy::KEYS {
        c.expect(
            "K1",
            k,
            if po.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    let mut st = StrategyConfig::default();
    for &k in strategy::KEYS {
        c.expect(
            "K1",
            k,
            if st.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    for k in model::all_model_keys() {
        c.expect(
            "K1",
            k,
            if st.mdl.set(k, "x") == SetStatus::Unknown {
                1.0
            } else {
                0.0
            },
            0.0,
        );
    }
    rep.case_result("K1", c);
}
