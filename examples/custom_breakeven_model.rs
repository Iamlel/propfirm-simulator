//! A price model of your own: a fair bracket whose stop moves to the entry price after some profit.
//!
//! `cargo run --locked --release --example custom_breakeven_model`

use propfirm_simulator::{
    MarketModel, Rng, SimOptions, StrategyConfig, TradeContext, load_firm_json, simulate,
    try_simulate_model, try_simulate_with,
};

/// A fair bracket whose stop moves to the entry price after `trigger_steps` steps of profit.
struct BreakevenBracketModel {
    step_ticks: f64,
    stop_steps: i64,
    target_steps: i64,
    trigger_steps: i64,
}

impl MarketModel for BreakevenBracketModel {
    type State = ();

    fn play_trade(
        &self,
        ctx: &mut TradeContext<'_>,
        rng: &mut Rng,
        _path_seed: u64,
        _state: &mut Self::State,
    ) {
        let mut zi: i64 = 0;
        let mut stop = -self.stop_steps;
        loop {
            zi += if rng.next_f64() < 0.5 { 1 } else { -1 };
            if zi >= self.trigger_steps {
                stop = 0;
            }
            if ctx.step(
                (zi as f64) * self.step_ticks,
                zi >= self.target_steps || zi <= stop,
            ) {
                return;
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Any firm file works the same way.
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/data");
    let catalog = load_firm_json(format!("{data}/example_firm.json"))?;
    let plan = catalog
        .plans
        .iter()
        .find(|p| p.id == "example.combine.50k")
        .ok_or("example.combine.50k is missing from the catalog")?;
    let mut strategy = StrategyConfig::load(format!("{data}/coinflip_nq160.strategy"))?;
    let opts = SimOptions {
        paths: 40_000,
        seed: 5,
        ..Default::default()
    };

    // 1. The built-in bracket model, for comparison.
    let ref_out = simulate(plan, &strategy, opts);

    // 2. A model written as a closure. The trigger lies beyond the target, so it is a plain bracket.
    strategy.user[0] = 1000.0;
    let plain_out = try_simulate_model(plan, &strategy, opts, |s, ctx, rng| {
        let br = s.mdl.br;
        let trigger_steps = (s.user[0] / br.step_ticks).floor() as i64;
        let mut zi: i64 = 0;
        let mut stop = -br.a;
        loop {
            zi += if rng.next_f64() < 0.5 { 1 } else { -1 };
            if zi >= trigger_steps {
                stop = 0;
            }
            if ctx.step((zi as f64) * br.step_ticks, zi >= br.c || zi <= stop) {
                return;
            }
        }
    })?;
    let se = (ref_out.results.pass_se.powi(2) + plain_out.results.pass_se.powi(2)).sqrt();
    assert!(
        (ref_out.results.pass_rate - plain_out.results.pass_rate).abs() <= 4.0 * se,
        "plain breakeven model should match built-in bracket within 4 SE"
    );
    println!(
        "PASS  user bracket == built-in bracket: {:.4} vs {:.4} (SE {:.4})",
        ref_out.results.pass_rate, plain_out.results.pass_rate, se
    );

    // 3. A model written as a type, with the trigger at 80 ticks. Moving the stop does not change the
    //    average profit, so this is still a fair game.
    let mut zero_cost = strategy.clone();
    zero_cost.set_checked("cost_rt", "0")?;
    zero_cost.set_checked("slip_ticks", "0")?;
    let be_model = BreakevenBracketModel {
        step_ticks: strategy.mdl.br.step_ticks,
        stop_steps: strategy.mdl.br.a,
        target_steps: strategy.mdl.br.c,
        trigger_steps: (80.0 / strategy.mdl.br.step_ticks).floor() as i64,
    };
    let be_out = try_simulate_with(plan, &zero_cost, &be_model, opts)?;
    let z = if be_out.results.fair_game_se > 0.0 {
        be_out.results.fair_game_check / be_out.results.fair_game_se
    } else {
        0.0
    };
    assert!(
        z.abs() <= 4.0,
        "zero-cost breakeven model must preserve martingale identity (z={z:.2})"
    );
    println!(
        "PASS  breakeven at +80 ticks: pass={:.4} ev=${:.2} fair_game_z={:.2}",
        be_out.results.pass_rate, be_out.results.ev, z
    );
    Ok(())
}
