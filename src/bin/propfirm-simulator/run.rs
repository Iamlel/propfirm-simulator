//! The commands `run`, `sweep-honor` and `run-benchmark`.

use std::fmt::Write;
use std::str::FromStr;
use std::time::Instant;

use propfirm_simulator::{
    HonorPoint, ModelKind, Plan, Results, SimOptions, StrategyConfig, TraceRow,
    default_thread_count, parse_firm_json, try_simulate, try_sweep_honor, try_trace_path,
};

use crate::inspect::{coupon_line, warn_about_missing_price};
use crate::{NAME, Output, plans, take_json_flag, to_json};

/// Reads the value of an option that has to be a whole number of at least `min`.
fn number<T: FromStr + PartialOrd + std::fmt::Display>(
    key: &str,
    value: &str,
    min: T,
) -> Result<T, String> {
    match value.parse() {
        Ok(n) if n >= min => Ok(n),
        _ => Err(format!(
            "bad {key} '{value}', it has to be a whole number of at least {min}"
        )),
    }
}

/// Reads an option that both commands have. Returns `false` for any other key.
fn set_option(opts: &mut SimOptions, key: &str, value: &str) -> Result<bool, String> {
    match key {
        "paths" => opts.paths = number(key, value, 1)?,
        "seed" => opts.seed = number(key, value, i64::MIN)?,
        "threads" => opts.threads = number(key, value, 0)?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn split_option(arg: &str) -> Result<(&str, &str), String> {
    arg.split_once('=')
        .ok_or_else(|| format!("option '{arg}' is not key=value"))
}

/// The arguments of `run` and `sweep-honor` after the plan and the strategy.
#[derive(Default)]
struct RunOptions<'a> {
    sim: SimOptions,
    csv: Option<&'a str>,
    json: Option<&'a str>,
    trace: bool,
    rules: Vec<(&'a str, &'a str)>,
}

impl<'a> RunOptions<'a> {
    fn parse(args: &[&'a str]) -> Result<Self, String> {
        let mut opts = Self::default();
        for arg in args {
            let (key, value) = split_option(arg)?;
            if set_option(&mut opts.sim, key, value)? {
                continue;
            }
            match key {
                "max_days" => opts.sim.max_days = number(key, value, 1)?,
                "accounts" => opts.sim.accounts = number(key, value, 1)?,
                "csv" | "json" if value.is_empty() => return Err(format!("empty {key} path")),
                "csv" => opts.csv = Some(value),
                "json" => opts.json = Some(value),
                "trace" => {
                    opts.trace = match value {
                        "0" => false,
                        "1" => true,
                        _ => return Err(format!("bad trace '{value}', it has to be 0 or 1")),
                    }
                }
                _ => match plans::as_rule(key, value) {
                    Some(rule) => opts.rules.push(rule),
                    None => return Err(plans::unknown_option(key, value)),
                },
            }
        }
        Ok(opts)
    }

    /// The changed rules and the coupon, for the text output.
    fn notes(&self, plan: &Plan) -> String {
        let mut text = String::new();
        for (key, value) in &self.rules {
            let _ = writeln!(text, "rule changed: {key} = {value}");
        }
        if let Some(line) = coupon_line(plan) {
            let _ = writeln!(text, "{line}");
        }
        text
    }
}

fn append_csv(results: &Results, file: &str) -> Result<(), String> {
    results
        .append_csv(file)
        .map_err(|e| format!("cannot write '{file}': {e}"))
}

fn write_json(value: &impl serde::Serialize, file: &str) -> Result<(), String> {
    std::fs::write(file, to_json(value)?).map_err(|e| format!("cannot write '{file}': {e}"))
}

/// `run`
pub fn run(args: &[String]) -> Result<Output, String> {
    let (args, as_json) = take_json_flag(args);
    let [plan_spec, strategy_path, options @ ..] = &args[..] else {
        return Err("run needs a plan and a strategy, see --help".to_string());
    };
    let options = RunOptions::parse(options)?;
    let opts = options.sim;
    if options.trace && as_json {
        return Err("trace=1 prints text and cannot be combined with --json".to_string());
    }

    let plan = plans::load_with_rules(plan_spec, &options.rules)?;
    let strategy = StrategyConfig::load(strategy_path).map_err(|e| e.to_string())?;
    let mut text = String::new();

    if options.trace {
        let (rows, _) = try_trace_path(&plan, &strategy, opts).map_err(|e| e.to_string())?;
        let honor_is_random = (plan.funded_phase()).is_some_and(|ph| ph.pay.honor_is_random());
        if strategy.mdl.kind != ModelKind::Script {
            eprintln!(
                "{NAME}: the trace is one sample path of the generic engine; it is not a path of the summary below"
            );
        } else if honor_is_random && opts.paths > 1 {
            eprintln!(
                "{NAME}: the trace is the first path of the summary below; the others differ in which payouts the firm honors"
            );
        }
        let _ = writeln!(text, "{}", TraceRow::HEADER);
        for row in rows {
            let _ = writeln!(text, "{row}");
        }
    }

    let start = Instant::now();
    let results = try_simulate(&plan, &strategy, opts)
        .map_err(|e| e.to_string())?
        .results;
    let seconds = start.elapsed().as_secs_f64();

    warn_about_missing_price(&plan);
    if let Some(file) = options.csv {
        append_csv(&results, file)?;
    }
    if let Some(file) = options.json {
        write_json(&results, file)?;
    }
    if as_json {
        return Ok(to_json(&results)?.into());
    }
    text += &options.notes(&plan);
    text += &results.format_table();
    let _ = writeln!(text, "seconds {seconds:.2}");
    Ok(text.into())
}

/// Probabilities that `sweep-honor` simulates if none are given.
const HONOR_PROBS: &str = "0.8,0.85,0.9,1";

/// Reads a list of probabilities.
fn parse_honor_probs(list: &str) -> Result<Vec<f64>, String> {
    list.split(',')
        .map(|item| match item.trim().parse::<f64>() {
            Ok(h) if (0.0..=1.0).contains(&h) => Ok(h),
            _ => Err(format!(
                "bad honor_prob '{item}', it has to be a list of numbers from 0 to 1 such as {HONOR_PROBS}"
            )),
        })
        .collect()
}

/// `sweep-honor`
pub fn sweep_honor(args: &[String]) -> Result<Output, String> {
    let (args, as_json) = take_json_flag(args);
    let [plan_spec, strategy_path, options @ ..] = &args[..] else {
        return Err("sweep-honor needs a plan and a strategy, see --help".to_string());
    };
    let mut honor_probs = parse_honor_probs(HONOR_PROBS)?;
    let mut rest = Vec::new();
    for arg in options {
        match arg.split_once('=') {
            Some(("honor_prob", value)) => honor_probs = parse_honor_probs(value)?,
            Some((key, _)) if key.ends_with("payout.honor_prob") => {
                return Err(format!(
                    "sweep-honor replaces {key}, write honor_prob={HONOR_PROBS}"
                ));
            }
            _ => rest.push(*arg),
        }
    }
    let options = RunOptions::parse(&rest)?;
    if options.trace {
        return Err("sweep-honor has no trace, use run".to_string());
    }

    let plan = plans::load_with_rules(plan_spec, &options.rules)?;
    let strategy = StrategyConfig::load(strategy_path).map_err(|e| e.to_string())?;
    let points =
        try_sweep_honor(&plan, &strategy, options.sim, &honor_probs).map_err(|e| e.to_string())?;

    warn_about_missing_price(&plan);
    if let Some(file) = options.csv {
        for point in &points {
            // The CSV columns do not say which probability a row belongs to.
            let mut row = point.results.clone();
            row.plan = format!("{} honor_prob={}", row.plan, point.honor_prob);
            append_csv(&row, file)?;
        }
    }
    if let Some(file) = options.json {
        write_json(&points, file)?;
    }
    if as_json {
        return Ok(to_json(&points)?.into());
    }

    let mut text = options.notes(&plan);
    let first = &points[0].results;
    // A script runs only one path for a probability of 0 or 1.
    let paths = points.iter().map(|p| p.results.paths).max().unwrap_or(0);
    let _ = writeln!(
        text,
        "plan {}  strategy {}  paths {}  seed {}  accounts {}",
        first.plan, first.strategy, paths, first.seed, first.accounts
    );
    if plan.complete == 0 {
        let _ = writeln!(
            text,
            "note: this plan contains assumed values: {}",
            plan.assumed
        );
    }
    let bans = plan.funded_phase().is_some_and(|ph| ph.pay.denial_bans);
    let _ = writeln!(
        text,
        "a denied payout ends the account, and the trader {}",
        if bans {
            "is banned from the firm"
        } else {
            "can buy a new one"
        }
    );
    let _ = writeln!(
        text,
        "{:>10} {:>8} {:>12} {:>11} {:>9} {:>7} {:>19} {:>8} {:>13} {:>16}",
        "honor_prob",
        "p_paid",
        "mean_payouts",
        "frac_denied",
        "ev",
        "ev_se",
        "accounts_per_trader",
        "p_banned",
        "ev_per_trader",
        "ev_per_trader_se"
    );
    for HonorPoint {
        honor_prob,
        results: r,
    } in &points
    {
        let _ = writeln!(
            text,
            "{honor_prob:>10} {:>8.4} {:>12.4} {:>11.4} {:>9.2} {:>7.2} {:>19.2} {:>8.4} {:>13.2} {:>16.2}",
            r.p_paid,
            r.mean_payouts,
            r.frac_denied,
            r.ev,
            r.ev_se,
            r.accounts_per_trader,
            r.p_banned,
            r.ev_per_trader,
            r.ev_per_trader_se
        );
    }
    Ok(text.into())
}

/// `run-benchmark`: the first plan of the example firm.
pub fn benchmark(args: &[String]) -> Result<Output, String> {
    const FIRM: &str = include_str!("../../../examples/data/example_firm.json");
    const STRATEGY: &str = include_str!("../../../examples/data/coinflip_nq160.strategy");

    let mut opts = SimOptions {
        paths: 200_000,
        ..Default::default()
    };
    for arg in args {
        let (key, value) = split_option(arg)?;
        if !set_option(&mut opts, key, value)? {
            return Err(format!("unknown option '{key}', see --help"));
        }
    }
    let firm = parse_firm_json(FIRM, "example_firm.json").map_err(|e| e.to_string())?;
    let strategy =
        StrategyConfig::parse(STRATEGY, "coinflip_nq160.strategy").map_err(|e| e.to_string())?;
    if opts.threads == 0 {
        opts.threads = default_thread_count();
    }

    let start = Instant::now();
    let results = try_simulate(&firm.plans[0], &strategy, opts)
        .map_err(|e| e.to_string())?
        .results;
    let seconds = start.elapsed().as_secs_f64();
    Ok(format!(
        "benchmark: {} paths on {} thread(s) in {seconds:.3}s ({:.0} paths/sec) | pass_rate={:.4} ev=${:.2} +- {:.2}\n",
        opts.paths,
        opts.threads,
        opts.paths as f64 / seconds.max(1e-9),
        results.pass_rate,
        results.ev,
        results.ev_se
    )
    .into())
}
