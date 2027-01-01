//! Shared helpers for the integration tests.
//!
//! [`oracle`] computes exact outcome probabilities without calling any simulator code. The
//! rest builds small plans and compares simulation results with exact values.

#![allow(dead_code)]

pub mod oracle;

use propfirm_simulator::{
    BreachTiming, DdRef, FracBase, Phase, PhaseKind, Plan, ScalingRow, SimOptions, SimOutput,
    StrategyConfig, simulate, simulate_generic, simulate_model, simulate_with,
};

/// Paths per Monte Carlo run. `PROPFIRM_TEST_PATHS` overrides it for a deeper soak run.
pub fn paths(release: usize) -> usize {
    if let Ok(text) = std::env::var("PROPFIRM_TEST_PATHS") {
        return text.parse().expect("PROPFIRM_TEST_PATHS must be a number");
    }
    if cfg!(debug_assertions) {
        (release / 10).max(2_000)
    } else {
        release
    }
}

/// Offset added to every simulation seed, so a soak run can use fresh random numbers.
pub fn seed(base: i64) -> i64 {
    std::env::var("PROPFIRM_TEST_SEED").map_or(base, |text| {
        base + text
            .parse::<i64>()
            .expect("PROPFIRM_TEST_SEED must be a number")
    })
}

pub fn opts(paths: usize, seed: i64, max_days: i64) -> SimOptions {
    SimOptions {
        paths,
        seed,
        max_days,
        ..Default::default()
    }
}

/// A phase with a static $100 drawdown and no other active rule.
pub fn plain_phase(kind: PhaseKind) -> Phase {
    let mut ph = Phase {
        kind,
        ..Default::default()
    };
    ph.sizing.rows = vec![ScalingRow {
        profit: 0.0,
        minis: 5.0,
    }];
    ph.sizing.micro_ratio = 10.0;
    ph.floor.dd = 100.0;
    ph.floor.ref_kind = DdRef::Static;
    ph.floor.breach = BreachTiming::Intraday;
    ph.pay.min = 100.0;
    ph.pay.min_days = 1;
    ph.pay.frac = 1.0;
    ph.pay.frac_base = FracBase::Balance;
    ph.pay.split = 1.0;
    ph
}

pub fn plan_of(phases: Vec<Phase>) -> Plan {
    let plan = Plan {
        id: "test".into(),
        firm: "test".into(),
        assumed: "none".into(),
        complete: 1,
        size: 50_000.0,
        max_accounts: 1,
        phases,
        ..Default::default()
    };
    plan.validate("test plan").expect("test plan is valid");
    plan
}

/// Instant funded plan: static $100 drawdown, whole balance paid out from $100 on.
pub fn funded_plan() -> Plan {
    plan_of(vec![plain_phase(PhaseKind::Funded)])
}

/// Evaluation with a static $100 drawdown and a $100 target, then a funded phase that
/// cannot breach in the horizons used here. End reasons other than `horizon` therefore
/// belong to the evaluation.
pub fn eval_plan() -> Plan {
    let mut ev = plain_phase(PhaseKind::Eval);
    ev.gate.target = 100.0;
    let mut funded = plain_phase(PhaseKind::Funded);
    funded.floor.dd = 1e9;
    funded.pay.min_days = 1_000_000;
    plan_of(vec![ev, funded])
}

pub fn strategy(text: &str) -> StrategyConfig {
    StrategyConfig::parse(text, "test strategy").expect("test strategy is valid")
}

/// One fair trade of +-$100 per day.
pub fn coin_strategy() -> StrategyConfig {
    strategy(
        "model = bracket\ntick_value = 1\nstop_ticks = 100\ntarget_ticks = 100\nstep_ticks = 100\n\
         trades_per_day = 1",
    )
}

pub fn script(values: &str) -> StrategyConfig {
    strategy(&format!(
        "model = script\ntick_value = 1\nscript = {values}"
    ))
}

/// Every engine that can run a bracket strategy.
pub const ENGINES: [&str; 4] = ["fast", "generic", "traits", "stepwise"];

pub fn run_engine(engine: &str, plan: &Plan, s: &StrategyConfig, o: SimOptions) -> SimOutput {
    match engine {
        "fast" => simulate(plan, s, o),
        "generic" => simulate_generic(plan, s, o),
        "traits" => simulate_with(plan, s, &s.mdl, o),
        "stepwise" => simulate_model(plan, s, o, |st, ctx, rng| {
            st.mdl.br.trade_stepwise(ctx, rng);
        }),
        other => panic!("unknown engine {other}"),
    }
}

/// Collects mismatches so that one failing run reports every affected case at once.
#[derive(Default)]
pub struct Report {
    pub checks: usize,
    pub failures: Vec<String>,
    /// Sum of squared z-scores of the first statistic of each case, a joint test for small
    /// biases that no single case would reveal.
    pub sum_z2: f64,
    pub n_z2: usize,
}

impl Report {
    /// Compares an observed frequency with the exact probability `p`.
    pub fn probability(&mut self, label: &str, observed: f64, p: f64, n: usize) -> f64 {
        let n = n as f64;
        let se = (p * (1.0 - p) / n).max(0.0).sqrt();
        self.close(label, observed, p, 5.0 * se + 5.0 / n);
        if n * p.min(1.0 - p) > 25.0 {
            (observed - p) / se
        } else {
            0.0
        }
    }

    /// Compares an observed mean with the exact mean and variance.
    pub fn mean(&mut self, label: &str, observed: f64, mean: f64, var: f64, n: f64) {
        if n < 200.0 {
            return;
        }
        let se = (var.max(0.0) / n).sqrt();
        // The second term allows for a few rare paths, where the normal approximation fails.
        self.close(
            label,
            observed,
            mean,
            5.0 * se + 5.0 * mean.abs().max(1.0) / n,
        );
    }

    pub fn close(&mut self, label: &str, observed: f64, expected: f64, tolerance: f64) {
        self.checks += 1;
        // A NaN must fail, so the test is written as "not within tolerance".
        let within = (observed - expected).abs() <= tolerance;
        if !within {
            self.failures.push(format!(
                "{label}: observed {observed:.6}, exact {expected:.6}, allowed +-{tolerance:.6}"
            ));
        }
    }

    pub fn joint(&mut self, z: f64) {
        if z != 0.0 {
            self.sum_z2 += z * z;
            self.n_z2 += 1;
        }
    }

    pub fn finish(self, what: &str) {
        assert!(self.checks > 0, "{what}: nothing was compared");
        assert!(
            self.failures.is_empty(),
            "{what}: {} of {} comparisons failed\n{}",
            self.failures.len(),
            self.checks,
            self.failures.join("\n")
        );
        if self.n_z2 >= 20 {
            let n = self.n_z2 as f64;
            let z = (self.sum_z2 - n) / (2.0 * n).sqrt();
            assert!(
                z < 5.0,
                "{what}: {n} cases deviate jointly more than chance allows (mean z^2 {:.2})",
                self.sum_z2 / n
            );
        }
    }
}
