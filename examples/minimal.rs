//! Minimal example: load a plan and a strategy, simulate, print the results.
//!
//! `cargo run --locked --release --example minimal`

use propfirm_simulator::{SimOptions, StrategyConfig, load_firm_json, try_simulate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Any firm file works the same way.
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/data");
    let catalog = load_firm_json(format!("{data}/example_firm.json"))?;
    let plan = catalog
        .plans
        .iter()
        .find(|p| p.id == "example.combine.50k")
        .ok_or("example.combine.50k is missing from the catalog")?;
    let strategy = StrategyConfig::load(format!("{data}/coinflip_nq160.strategy"))?;

    let opts = SimOptions {
        paths: 20_000,
        seed: 1,
        ..Default::default()
    };
    let out = try_simulate(plan, &strategy, opts)?;

    println!(
        "pass rate {:.4} +- {:.4}",
        out.results.pass_rate, out.results.pass_se
    );
    println!(
        "EV per purchase ${:.2} +- ${:.2}",
        out.results.ev, out.results.ev_se
    );
    println!(
        "5% / 50% / 95% quantile: {:.2} / {:.2} / {:.2}",
        out.results.net_p05, out.results.net_p50, out.results.net_p95
    );
    println!(
        "worst path {:.2}, best path {:.2}",
        out.nets.first().copied().unwrap_or(0.0),
        out.nets.last().copied().unwrap_or(0.0)
    );
    out.results.print_table();
    Ok(())
}
