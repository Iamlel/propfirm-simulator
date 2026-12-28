//! The commands `run` and `run-benchmark`.

use std::fmt::Write;
use std::str::FromStr;
use std::time::Instant;

use propfirm_simulator::{
    ModelKind, SimOptions, StrategyConfig, TraceRow, default_thread_count, parse_firm_json,
    try_simulate, try_trace_path,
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

/// `run`
pub fn run(args: &[String]) -> Result<Output, String> {
    let (args, as_json) = take_json_flag(args);
    let [plan_spec, strategy_path, options @ ..] = &args[..] else {
        return Err("run needs a plan and a strategy, see --help".to_string());
    };
    let mut opts = SimOptions::default();
    let mut csv = None;
    let mut json = None;
    let mut trace = false;
    let mut rules: Vec<(&str, &str)> = Vec::new();
    for arg in options {
        let (key, value) = split_option(arg)?;
        if set_option(&mut opts, key, value)? {
            continue;
        }
        match key {
            "max_days" => opts.max_days = number(key, value, 1)?,
            "csv" | "json" if value.is_empty() => return Err(format!("empty {key} path")),
            "csv" => csv = Some(value),
            "json" => json = Some(value),
            "trace" => {
                trace = match value {
                    "0" => false,
                    "1" => true,
                    _ => return Err(format!("bad trace '{value}', it has to be 0 or 1")),
                }
            }
            _ => match plans::as_rule(key, value) {
                Some(rule) => rules.push(rule),
                None => return Err(plans::unknown_option(key, value)),
            },
        }
    }
    if trace && as_json {
        return Err("trace=1 prints text and cannot be combined with --json".to_string());
    }

    let plan = plans::load_with_rules(plan_spec, &rules)?;
    let strategy = StrategyConfig::load(strategy_path).map_err(|e| e.to_string())?;
    let mut text = String::new();

    if trace {
        let (rows, _) = try_trace_path(&plan, &strategy, opts).map_err(|e| e.to_string())?;
        if strategy.mdl.kind != ModelKind::Script {
            eprintln!(
                "{NAME}: the trace is one sample path of the generic engine; it is not a path of the summary below"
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
    if let Some(file) = csv {
        results
            .append_csv(file)
            .map_err(|e| format!("cannot write '{file}': {e}"))?;
    }
    if let Some(file) = json {
        std::fs::write(file, to_json(&results)?)
            .map_err(|e| format!("cannot write '{file}': {e}"))?;
    }
    if as_json {
        return Ok(to_json(&results)?.into());
    }
    for (key, value) in &rules {
        let _ = writeln!(text, "rule changed: {key} = {value}");
    }
    if let Some(line) = coupon_line(&plan) {
        let _ = writeln!(text, "{line}");
    }
    text += &results.format_table();
    let _ = writeln!(text, "seconds {seconds:.2}");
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
