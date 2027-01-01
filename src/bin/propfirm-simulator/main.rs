//! The command line tool. [`HELP`] describes the commands.
//!
//! Results go to stdout, warnings and errors to stderr.

mod inspect;
mod plans;
mod run;

use std::io::Write;
use std::process::ExitCode;

use propfirm_simulator::gates;

/// Name for messages.
const NAME: &str = env!("CARGO_BIN_NAME");

const HELP: &str = "\
Simulates the accounts of prop firms: how often an account passes its evaluation, what it pays
out, and what one purchase is worth on average.

Usage:
  propfirm-simulator run <plan> <strategy> [<option>=<value>]... [<rule>=<value>]... [--json]
  propfirm-simulator sweep-honor <plan> <strategy> [honor_prob=0.8,0.85,0.9,1] [<option>=<value>]...
                                 [<rule>=<value>]... [--json]
  propfirm-simulator list-plans <file or directory>... [--json]
  propfirm-simulator inspect-rules <plan> [<rule>=<value>]... [--json]
  propfirm-simulator validate-plan <file or directory>...
  propfirm-simulator gates
  propfirm-simulator run-benchmark [paths=200000] [seed=1] [threads=0]
  propfirm-simulator --help | --version

Arguments:
  <plan>       <firm.json>:<plan id>, a .plan file, or a plan exported with inspect-rules --json.
               personal is the trader's own account at a broker, without the rules and fees of a
               firm. It is the baseline for the same strategy: compare ev_per_day
  <strategy>   a .strategy file

Commands:
  run            simulates many purchases of one plan and prints the figures
  sweep-honor    runs one plan once for each probability that the firm really pays a payout
  list-plans     prints the plans of firm files, one per line, in the form that run accepts
  inspect-rules  prints every rule of one plan
  validate-plan  checks firm files and plan files
  gates          runs 35 checks of the simulator itself
  run-benchmark  measures the speed

Options of run and sweep-honor:
  paths=20000    number of simulated purchases
  seed=1         the same seed gives the same result, with any number of threads
  max_days=500   trading days to simulate in the funded or personal account
  accounts=10    accounts that one trader buys in a row, for the figures per trader
  threads=0      0 means the environment variable MC_THREADS, or else all hardware threads
  trace=1        first prints every day of one sample path (only run)
  csv=<file>     appends the figures to a CSV file
  json=<file>    writes the figures to a JSON file
  --json         prints the figures as JSON and nothing else

Rules:
  Every key of a .plan file replaces that rule for this run, for example phase2.floor_cap=none or
  fee.eval=49. phase1 is the first phase. coupon=... is short for fee.coupon=... : 90% or 34.70 for
  every bill, 90%,0% for the first bill only, none for the full price.
  honor_prob=0.9 is the probability that the firm really pays a payout, 1 if nothing else is
  stated. A denied payout ends the account, and the trader can buy a new one. With denial_bans=1
  the firm also bans the trader, who then buys no more accounts. Both are short for the keys
  payout.honor_prob and payout.denial_bans of the funded phase, whatever its number.

Exit codes:
  0  success
  1  validate-plan or gates found a problem
  2  wrong usage, invalid input, or a file that cannot be read or written

Example:
  propfirm-simulator run examples/data/example_firm.json:example.combine.50k \\
      examples/data/coinflip_nq160.strategy paths=200000 --json
";

/// What a command prints to stdout, and whether everything it checked is in order.
struct Output {
    text: String,
    ok: bool,
}

impl From<String> for Output {
    fn from(text: String) -> Self {
        Self { text, ok: true }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(out) => {
            // The reader may stop early, as in `list-plans ... | head`.
            let _ = std::io::stdout().write_all(out.text.as_bytes());
            ExitCode::from(u8::from(!out.ok))
        }
        Err(message) => {
            eprintln!("{NAME}: {message}");
            ExitCode::from(2)
        }
    }
}

fn dispatch(args: &[String]) -> Result<Output, String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(HELP.to_string().into());
    }
    let Some((command, rest)) = args.split_first() else {
        return Err("no command given, see --help".to_string());
    };
    match command.as_str() {
        "run" => run::run(rest),
        "sweep-honor" => run::sweep_honor(rest),
        "list-plans" => plans::list(rest),
        "inspect-rules" => inspect::inspect_rules(rest),
        "validate-plan" => plans::validate(rest),
        "gates" => {
            let report = gates::run_all();
            Ok(Output {
                ok: report.all_passed(),
                text: report.lines.join("\n") + "\n",
            })
        }
        "run-benchmark" => run::benchmark(rest),
        "help" => Ok(HELP.to_string().into()),
        "--version" | "-V" => Ok(format!("{NAME} {}\n", env!("CARGO_PKG_VERSION")).into()),
        _ => Err(format!("unknown command '{command}', see --help")),
    }
}

/// Splits off the flag `--json`.
fn take_json_flag(args: &[String]) -> (Vec<&str>, bool) {
    let rest: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    let json = rest.len() < args.len();
    (rest, json)
}

fn to_json(value: &impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string_pretty(value)
        .map(|text| text + "\n")
        .map_err(|e| format!("cannot write JSON: {e}"))
}
