//! A strategy of your own with two price models of the library.
//!
//! The strategy trades less when the balance is close to the drawdown floor, and takes payouts only
//! on days without trades. It runs with `StochasticVolModel`, and with `BarReplayModel` once for each
//! assumed order of the prices within a bar.
//!
//! `cargo run --locked --release --example custom_strategy_and_models`

use propfirm_simulator::{
    Account, Bar, BarReplayConfig, BarReplayModel, DayBars, EntryDecision, ExecutionConfig,
    IntrabarOrder, PayoutQuote, Phase, ReplayMode, ScalingOverride, SimOptions,
    StochasticVolConfig, StochasticVolModel, Strategy, TradeFreePayoutStrategy, load_firm_json,
    try_simulate_with,
};

/// Trades `eval_size` in the evaluation. In the funded account, the size grows with the distance from
/// the drawdown floor.
struct CushionStrategy {
    eval_size: f64,
    funded_max_size: f64,
    cushion_per_contract: f64,
}

impl Strategy for CushionStrategy {
    type State = ();

    fn name(&self) -> &str {
        "cushion_scaler"
    }

    fn execution_config(&self, max_days: i64) -> ExecutionConfig {
        ExecutionConfig {
            tick_value: 5.0,
            cost_rt: 0.0,
            slip_ticks: 0.0,
            eval_give_up_days: 250,
            payout_keep: 500.0,
            max_days,
            scaling_override: ScalingOverride::None,
        }
    }

    fn on_entry(
        &self,
        account: &Account,
        phase: &Phase,
        max_entries: i64,
        model_exhausted: bool,
        _state: &mut Self::State,
    ) -> EntryDecision {
        if model_exhausted && account.entries == 0 {
            return EntryDecision::EndPath;
        }
        if account.entries >= max_entries || account.dll_hit || account.failed {
            return EntryDecision::StopDay;
        }
        if phase.is_eval() {
            return EntryDecision::Trade(self.eval_size);
        }
        let cushion = (account.x - phase.floor.level(account)).max(0.0);
        let scaled = (cushion / self.cushion_per_contract).clamp(0.1, self.funded_max_size);
        EntryDecision::Trade(scaled)
    }

    fn on_payout(
        &self,
        _account: &Account,
        _quote: &PayoutQuote,
        _state: &mut Self::State,
    ) -> bool {
        true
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

    let strat = TradeFreePayoutStrategy {
        inner: CushionStrategy {
            eval_size: 1.0,
            funded_max_size: 2.0,
            cushion_per_contract: 2000.0,
        },
        enabled: true,
    };

    // 1. Changing volatility, and a target that is a resting limit order.
    let sv_model = StochasticVolModel::new(StochasticVolConfig {
        vol_ticks_per_sqrt_hour: 200.0,
        hours: 2.0,
        vol_of_vol: 0.35,
        vol_phi: 0.72,
        vol_r2: 0.40,
        tp_dollars: 1500.0,
        clamp_tp: true,
        step_dollars: 25.0,
        ..Default::default()
    });
    let sv_out = try_simulate_with(
        plan,
        &strat,
        &sv_model,
        SimOptions {
            paths: 10_000,
            seed: 42,
            max_days: 250,
            threads: 0,
            ..Default::default()
        },
    )?;
    println!(
        "AR(1) StochasticVol: pass={:.4} ev=${:.2} fair_game_adj=${:.2} (SE {:.2})",
        sv_out.results.pass_rate,
        sv_out.results.ev,
        sv_out.results.fair_game_adj,
        sv_out.results.fair_game_adj_se
    );

    // 2. Recorded bars. These are made up: 60 days with two bars each.
    let tape: Vec<DayBars> = (0..60)
        .map(|d| DayBars {
            date: format!("day-{d}"),
            bars: vec![
                Bar {
                    high_ticks: 80.0,
                    low_ticks: -60.0,
                    close_ticks: 40.0,
                },
                Bar {
                    high_ticks: 160.0,
                    low_ticks: if d % 3 == 0 { -100.0 } else { -30.0 },
                    close_ticks: if d % 3 == 0 { -90.0 } else { 120.0 },
                },
            ],
        })
        .collect();
    // Bars do not say whether the high or the low came first, so show every assumption.
    for intrabar in [
        IntrabarOrder::Conservative,
        IntrabarOrder::AdverseFirst,
        IntrabarOrder::FavorableFirst,
    ] {
        let replay_model = BarReplayModel::new(
            tape.clone(),
            BarReplayConfig {
                direction: 1.0,
                tp_dollars: 750.0,
                sl_dollars: 500.0,
                clamp_tp: true,
                mode: ReplayMode::BlockBootstrap { block_len: 5 },
                intrabar,
            },
        );
        let replay_out = try_simulate_with(
            plan,
            &strat,
            &replay_model,
            SimOptions {
                paths: 5_000,
                seed: 7,
                max_days: 250,
                threads: 0,
                ..Default::default()
            },
        )?;
        println!(
            "BarReplay {intrabar:?}: pass={:.4} p_paid={:.4} ev=${:.2}",
            replay_out.results.pass_rate, replay_out.results.p_paid, replay_out.results.ev
        );
    }
    Ok(())
}
