//! Runs the command line tool: exit codes, messages, output files and rule overrides.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Run {
    code: i32,
    out: String,
    err: String,
}

impl Run {
    /// Value of one row of the summary table.
    fn row(&self, name: &str) -> &str {
        self.out
            .lines()
            .filter_map(|l| l.split_once(char::is_whitespace))
            .find(|(key, _)| *key == name)
            .unwrap_or_else(|| panic!("no '{name}' in\n{}", self.out))
            .1
            .trim()
    }
}

fn cli(args: &[&str]) -> Run {
    let out = Command::new(env!("CARGO_BIN_EXE_propfirm-simulator"))
        .args(args)
        .output()
        .unwrap();
    Run {
        code: out.status.code().expect("the program was not killed"),
        out: String::from_utf8(out.stdout).unwrap(),
        err: String::from_utf8(out.stderr).unwrap(),
    }
}

fn data(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/data")
        .join(name);
    path.to_str().unwrap().to_string()
}

fn plan() -> String {
    data("example_firm.json:example.combine.50k")
}

fn coin() -> String {
    data("coinflip_nq160.strategy")
}

/// A fresh directory that is removed again at the end of the test.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("propfirm-cli-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_string()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_run_prints_a_table_and_writes_both_files() {
    let tmp = Temp::new("run");
    let csv = tmp.file("out.csv", "");
    let json = tmp.file("out.json", "");
    let args = [
        "run",
        &plan(),
        &coin(),
        "paths=3000",
        "seed=5",
        "max_days=100",
        "threads=2",
        &format!("csv={csv}"),
        &format!("json={json}"),
    ];
    let first = cli(&args);
    assert_eq!(first.code, 0, "{}", first.err);
    assert!(first.err.is_empty(), "{}", first.err);
    assert_eq!(cli(&args).code, 0);
    let text = std::fs::read_to_string(&csv).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "one header and one row per run");
    assert!(lines[0].starts_with("plan,strategy,paths,seed,"));
    assert!(
        lines[1].starts_with("example.combine.50k,coinflip_nq160,3000,5,"),
        "{}",
        lines[1]
    );
    assert_eq!(lines[1], lines[2], "the same seed gives the same result");
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
    let pass = value["pass_rate"].as_f64().unwrap();
    assert!(pass > 0.05 && pass < 0.95);
    assert_eq!(first.row("pass_rate"), format!("{pass:.4}"));
}

#[test]
fn invalid_calls_exit_with_code_two_and_a_reason() {
    let (plan, coin) = (plan(), coin());
    for (args, reason) in [
        (vec![], "no command given, see --help"),
        (vec!["nonsense"], "unknown command 'nonsense', see --help"),
        (vec!["run", &plan], "needs a plan and a strategy"),
        (vec!["run", &plan, &coin, "paths=0"], "bad paths"),
        (vec!["run", &plan, &coin, "paths=-1"], "bad paths"),
        (vec!["run", &plan, &coin, "max_days=0"], "bad max_days"),
        (vec!["run", &plan, &coin, "trace=2"], "bad trace"),
        (vec!["run", &plan, &coin, "path=5"], "unknown option 'path'"),
        (
            vec!["run", &plan, &coin, "floor_cap=100"],
            "write phase1.floor_cap or phase2.floor_cap",
        ),
        (
            vec!["run", &plan, &coin, "trace=1", "--json"],
            "cannot be combined",
        ),
        (vec!["run", &plan, &coin, "oops"], "not key=value"),
        (vec!["run", &plan, &coin, "csv="], "empty csv path"),
        (vec!["run", "/does/not/exist.plan", &coin], "exist.plan"),
        (
            vec!["run", &plan, "/does/not/exist.strategy"],
            "exist.strategy",
        ),
        (
            vec!["run", &data("example_firm.json:nope"), &coin],
            "'nope' not found",
        ),
        (
            vec!["run", &data("example_firm.json:example.combine.50"), &coin],
            "it has: example.combine.50k, example.combine.50k.dll, example.combine.100k",
        ),
        (
            vec!["run", &data("example_firm.json"), &coin],
            "example_firm.json:<plan id>; it has: example.combine.50k",
        ),
        (
            vec!["run", &plan, &coin, "phase2.floorcap=1"],
            "unknown plan rule 'phase2.floorcap'",
        ),
        (
            vec!["run", &plan, &coin, "phase2.floor_cap=x"],
            "invalid value 'x'",
        ),
        (vec!["run", &plan, &coin, "phase9.dd=1"], "2 phases"),
        (vec!["run", &plan, &coin, "coupon=0.9"], "such as 90%"),
        (vec!["run", &plan, &coin, "coupon=x"], "invalid value 'x'"),
        (
            vec!["run", &plan, &coin, "honor_prob=1.5"],
            "invalid value '1.5'",
        ),
        (
            vec!["run", &plan, &coin, "denial_bans=no"],
            "invalid value 'no'",
        ),
        (vec!["run", &plan, &coin, "accounts=0"], "bad accounts '0'"),
        (vec!["sweep-honor", &plan], "needs a plan and a strategy"),
        (
            vec!["sweep-honor", &plan, &coin, "honor_prob=0.8,,1"],
            "bad honor_prob ''",
        ),
        (
            vec!["sweep-honor", &plan, &coin, "honor_prob=80"],
            "bad honor_prob '80'",
        ),
        (
            vec!["sweep-honor", &plan, &coin, "phase2.payout.honor_prob=0.5"],
            "write honor_prob=",
        ),
        // Every value is checked, not only the last one.
        (
            vec![
                "sweep-honor",
                &plan,
                &coin,
                "honor_prob=bad",
                "honor_prob=0.5,1",
            ],
            "bad honor_prob 'bad'",
        ),
        (
            vec!["sweep-honor", &plan, &coin, "payout.honor_prob=0.5"],
            "sweep-honor replaces payout.honor_prob, write honor_prob=",
        ),
        (vec!["sweep-honor", &plan, &coin, "trace=1"], "has no trace"),
        (vec!["inspect-rules"], "needs a plan"),
        (
            vec!["inspect-rules", &plan, "--jsn"],
            "unknown option '--jsn'",
        ),
        (vec!["validate-plan"], "needs at least one"),
        (vec!["list-plans"], "needs at least one"),
        (vec!["list-plans", "/does/not/exist.json"], "exist.json"),
        (vec!["run-benchmark", "paths=0"], "bad paths"),
    ] {
        let run = cli(&args);
        assert_eq!(run.code, 2, "{args:?}: {}{}", run.out, run.err);
        assert!(run.err.contains(reason), "{args:?}: {}", run.err);
        assert!(!run.err.contains("panicked"), "{args:?}: {}", run.err);
        assert_eq!(run.out, "", "{args:?}");
    }
}

#[test]
fn help_and_version_go_to_stdout() {
    for args in [&["--help"][..], &["-h"], &["help"], &["run", "--help"]] {
        let help = cli(args);
        assert_eq!((help.code, help.err.as_str()), (0, ""), "{args:?}");
        for command in [
            "run <plan>",
            "sweep-honor",
            "list-plans",
            "inspect-rules",
            "validate-plan",
            "gates",
            "run-benchmark",
            "Exit codes",
        ] {
            assert!(help.out.contains(command), "{args:?}: no {command}");
        }
    }
    let version = cli(&["--version"]);
    assert_eq!(version.code, 0);
    assert_eq!(
        version.out,
        format!("propfirm-simulator {}\n", env!("CARGO_PKG_VERSION"))
    );
}

/// With `--json` a program can read stdout as it is. It has the same figures as the table.
#[test]
fn json_output_is_only_json() {
    let args = ["run", &plan(), &coin(), "paths=2000", "coupon=50%"];
    let table = cli(&args);
    let run = cli(&[&args[..], &["--json"]].concat());
    assert_eq!((run.code, run.err.as_str()), (0, ""));
    let value: serde_json::Value = serde_json::from_str(&run.out).unwrap();
    assert_eq!(value["plan"], "example.combine.50k");
    let ev = value["ev"].as_f64().unwrap();
    assert_eq!(table.row("ev"), format!("{ev:.4}"));
}

/// Every plan that `list-plans` names can be passed to `run` as it is.
#[test]
fn listed_plans_can_be_run() {
    let list = cli(&["list-plans", &data("example_firm.json")]);
    assert_eq!((list.code, list.err.as_str()), (0, ""));
    assert_eq!(list.out.lines().count(), 4);
    assert!(list.out.contains("example.combine.50k "), "{}", list.out);
    assert!(list.out.contains("$49.00 monthly\n"), "{}", list.out);
    for line in list.out.lines() {
        let plan = line.split("  ").next().unwrap();
        let run = cli(&["run", plan, &coin(), "paths=100"]);
        assert_eq!(run.code, 0, "{plan}: {}", run.err);
    }
    // A directory works as well. The strategy file in it is skipped.
    let json = cli(&["list-plans", &data(""), "--json"]);
    let rows: Vec<serde_json::Value> = serde_json::from_str(&json.out).unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["id"], "example.combine.50k");
    assert_eq!(rows[0]["first_bill"], 49.0);
    assert_eq!(rows[0]["assumed"], serde_json::json!([]));
}

/// The lock level of the funded trailing floor is a rule like any other: `none` keeps it
/// trailing for good, which can only hurt the trader.
#[test]
fn plan_rules_can_be_replaced_for_one_run() {
    let ev = |lock: &str| {
        let run = cli(&[
            "run",
            &plan(),
            &coin(),
            "paths=40000",
            "max_days=200",
            "phase2.payout.floor_after=none",
            &format!("phase2.floor_cap={lock}"),
        ]);
        assert_eq!(run.code, 0, "{}", run.err);
        assert!(
            run.out
                .contains(&format!("rule changed: phase2.floor_cap = {lock}\n")),
            "{}",
            run.out
        );
        run.row("ev").parse::<f64>().unwrap()
    };
    let (locked, trailing) = (ev("0"), ev("none"));
    assert!(
        locked > trailing + 20.0,
        "locked {locked}, trailing {trailing}"
    );
    let shown = cli(&[
        "inspect-rules",
        &plan(),
        "phase2.floor_cap=100",
        "fee.eval=12.5",
    ]);
    assert_eq!(shown.code, 0);
    assert!(
        shown.out.contains("cap=$100.00") && shown.out.contains("eval=$12.50"),
        "{}",
        shown.out
    );
    // Every key that a plan file has in its header, apart from those describing the file.
    let shown = cli(&[
        "inspect-rules",
        &plan(),
        "id=mine",
        "firm=other",
        "size=75000",
        "max_accounts=7",
    ]);
    assert_eq!(shown.code, 0, "{}", shown.err);
    assert!(
        shown.out.contains("Plan: mine (firm: other, size: $75000)")
            && shown.out.contains("Max funded accounts: 7"),
        "{}",
        shown.out
    );
}

/// `sweep-honor` gives the same figures as one `run` for each probability.
#[test]
fn a_sweep_equals_single_runs() {
    let tmp = Temp::new("sweep");
    let csv = tmp.file("out.csv", "");
    for mode in ["denial_bans=0", "denial_bans=1"] {
        let common = [&plan(), &coin(), "paths=20000", mode];
        let sweep = |more: &[&str]| cli(&[&["sweep-honor"], &common[..], more].concat());
        let json = sweep(&["honor_prob=0.5,1", "--json"]);
        assert_eq!((json.code, json.err.as_str()), (0, ""));
        let points: Vec<serde_json::Value> = serde_json::from_str(&json.out).unwrap();
        assert_eq!(points.len(), 2);
        for (point, h) in points.iter().zip(["0.5", "1"]) {
            let rule = format!("honor_prob={h}");
            let run = cli(&[&["run"], &common[..], &[&rule, "--json"]].concat());
            let single: serde_json::Value = serde_json::from_str(&run.out).unwrap();
            for (key, value) in single.as_object().unwrap() {
                assert_eq!(&point[key], value, "{rule} {mode}: {key}");
            }
            assert_eq!(
                point["honor_prob"].as_f64().unwrap(),
                h.parse::<f64>().unwrap()
            );
        }
        assert!(points[0]["ev"].as_f64() < points[1]["ev"].as_f64());
        // Without a list there are four probabilities.
        let table = sweep(&[&format!("csv={csv}")]);
        assert_eq!(table.code, 0, "{}", table.err);
        let first: Vec<&str> = (table.out.lines())
            .skip_while(|l| !l.trim_start().starts_with("honor_prob"))
            .skip(1)
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(first, ["0.8", "0.85", "0.9", "1"], "{}", table.out);
    }
    let text = std::fs::read_to_string(&csv).unwrap();
    assert_eq!(text.lines().count(), 9);
    assert!(text.contains("\nexample.combine.50k honor_prob=0.85,"));
    // The short form finds the funded phase, whatever its number.
    let shown = cli(&["inspect-rules", &plan(), "honor_prob=0.9", "--json"]);
    let shown: serde_json::Value = serde_json::from_str(&shown.out).unwrap();
    assert_eq!(shown["phases"][1]["pay"]["honor_prob"], 0.9);
    // A ban is shown even if the firm always pays.
    let shown = cli(&["inspect-rules", &plan(), "denial_bans=1"]);
    assert!(shown.out.contains("honor_prob=1 denial_bans=true"));
    let shown = cli(&["inspect-rules", &plan()]);
    assert!(!shown.out.contains("honor_prob"));
}

/// A script runs one path where nothing is random. The header of a sweep still has the number of
/// paths behind the other rows, whatever their order.
#[test]
fn a_sweep_of_a_script_shows_the_number_of_paths() {
    let tmp = Temp::new("sweep-script");
    let script = tmp.file(
        "s.strategy",
        "name = s\nmodel = script\ntick_value = 1\nscript = 3000,1500,1500,1500,1500,1500\n",
    );
    let sweep = |probs: &str| cli(&["sweep-honor", &plan(), &script, "paths=500", probs]).out;
    for probs in ["honor_prob=1,0.5", "honor_prob=0.5,1"] {
        let out = sweep(probs);
        assert!(out.contains("  paths 500  "), "{out}");
    }
    assert!(sweep("honor_prob=0,1").contains("  paths 1  "));
    // There are other paths than the traced one only if more than one runs.
    for (paths, others) in [("paths=1", false), ("paths=2", true)] {
        let run = cli(&["run", &plan(), &script, "honor_prob=0.5", "trace=1", paths]);
        assert_eq!(run.err.contains("the others differ"), others, "{}", run.err);
    }
}

/// `personal` works wherever a plan does, with the same strategy, options and output.
#[test]
fn a_personal_account_is_a_plan_like_any_other() {
    let run = |plan: &str| {
        let out = cli(&["run", plan, &coin(), "paths=20000", "max_days=21", "--json"]);
        assert_eq!((out.code, out.err.as_str()), (0, ""));
        serde_json::from_str::<serde_json::Value>(&out.out).unwrap()
    };
    let (own, firm) = (run("personal"), run(&plan()));
    let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&own), keys(&firm));
    assert_eq!(
        (&own["plan"], &own["days_per_purchase"]),
        (&"personal".into(), &21.0.into())
    );
    // A coin flip only pays the costs of 2.58 + 2 * 5 per trade. The day ends after 4 trades, or once
    // it is $750 up, which is after WIN or LOSS, WIN, WIN: 1 + 1/2 + 1/2 + 3/8 trades on average.
    let per_day = own["ev_per_day"].as_f64().unwrap();
    let se = own["ev_per_day_se"].as_f64().unwrap();
    assert!((per_day + 2.375 * 12.58).abs() < 5.0 * se, "{per_day}");
    let shown = cli(&["inspect-rules", "personal"]);
    assert!(shown.out.contains("kind=personal") && shown.out.contains("breach=never"));
    for args in [
        vec!["run", "personal", "honor_prob=0.9"],
        vec!["sweep-honor", "personal"],
    ] {
        let mut args = args;
        let coin = coin();
        args.insert(2, &coin);
        let out = cli(&args);
        assert_eq!(out.code, 2, "{args:?}");
        assert!(out.err.contains("a personal account"), "{}", out.err);
    }
}

/// The example plan costs $49 per month. Passing takes at least 30 days here, so there are renewals.
#[test]
fn a_coupon_is_applied_and_shown_bill_by_bill() {
    let slow = "phase1.min_days=30";
    let run = |coupon: &str| {
        let run = cli(&["run", &plan(), &coin(), "paths=20000", slow, coupon]);
        assert_eq!(run.code, 0, "{}", run.err);
        run
    };
    let ev = |run: &Run| run.row("ev").parse::<f64>().unwrap();
    let (none, all, first) = (run("coupon=none"), run("coupon=90%"), run("coupon=90%,0%"));
    assert!(
        none.out
            .contains("without coupon: evaluation $49.00 every month\n"),
        "{}",
        none.out
    );
    assert!(
        all.out
            .contains("with coupon: evaluation $4.90 every month instead of $49.00\n"),
        "{}",
        all.out
    );
    assert!(
        first
            .out
            .contains("with coupon: evaluation $4.90, then $49.00 every month instead of $49.00\n"),
        "{}",
        first.out
    );
    assert_eq!(none.row("pass_rate"), all.row("pass_rate"));
    assert!(ev(&all) > ev(&first) && ev(&first) > ev(&none) + 44.0);
    assert_eq!(
        ev(&run("coupon=0%")),
        ev(&none),
        "$49 is also the list price"
    );
    // The coupon as a price. A forgotten percent sign is easy to see.
    assert_eq!(ev(&run("coupon=4.90")), ev(&all));
    let slip = run("coupon=90");
    assert!(
        slip.out
            .contains("evaluation $90.00 every month instead of $49.00 (more than the full price)"),
        "{}",
        slip.out
    );
    let shown = cli(&["inspect-rules", &plan(), "coupon=50%", "fee.billing=once"]);
    assert_eq!(shown.code, 0, "{}", shown.err);
    assert!(
        shown
            .out
            .contains("with coupon: evaluation $24.50 once instead of $49.00\n"),
        "{}",
        shown.out
    );
}

#[test]
fn a_missing_price_is_never_silent() {
    let tmp = Temp::new("price");
    let text = std::fs::read_to_string(data("example_firm.json")).unwrap();
    let known = r#""eval": [49, 99],"#;
    assert!(text.contains(known));
    let firm = |fees: &str| {
        let file = tmp.file("firm.json", &text.replace(known, fees));
        format!("{file}:example.combine.50k")
    };
    let run = |plan: &str, rule: &str| cli(&["run", plan, &coin(), "paths=100", rule]);
    let unknown = firm(r#""eval": "?","#);
    assert!(
        run(&unknown, "seed=1")
            .err
            .contains("price of example.combine.50k is not known")
    );
    assert_eq!(run(&unknown, "fee.eval=49").err, "");
    // The list price stands in where there is one, and a coupon says what it starts from.
    let listed = firm(r#""eval": "?", "list": 80,"#);
    let shown = run(&listed, "coupon=50%");
    assert_eq!(shown.err, "");
    assert!(
        shown.out.contains("$40.00 every month instead of $80.00\n"),
        "{}",
        shown.out
    );
    // "none" removes a coupon and a sale price alike.
    for fees in [
        r#""eval": 80, "coupon": "90%","#,
        r#""eval": 8, "list": 80,"#,
    ] {
        let shown = run(&firm(fees), "coupon=none");
        assert!(
            shown
                .out
                .contains("without coupon: evaluation $80.00 every month\n"),
            "{fees}: {}",
            shown.out
        );
    }
    // A coupon in the data is used without being asked for.
    let sale = firm(r#""eval": 80, "coupon": "90%,0%","#);
    let shown = run(&sale, "seed=1");
    assert!(
        shown
            .out
            .contains("evaluation $8.00, then $80.00 every month instead of $80.00\n"),
        "{}",
        shown.out
    );
    let doubtful = firm(r#""eval": 49, "list": "?","#);
    assert!(
        run(&doubtful, "coupon=50%")
            .out
            .contains("the full price is not certain")
    );
}

#[test]
fn inspect_rules_prints_text_or_a_loadable_plan() {
    let text = cli(&["inspect-rules", &plan()]);
    assert_eq!(text.code, 0);
    assert!(text.out.contains("[phase1] kind=eval") && text.out.contains("[phase2] kind=funded"));
    let json = cli(&["inspect-rules", &plan(), "--json"]);
    assert_eq!(json.code, 0);
    let tmp = Temp::new("inspect");
    let file = tmp.file("plan.json", &json.out);
    let args = |p: &str| {
        cli(&["run", p, &coin(), "paths=2000"])
            .out
            .lines()
            .filter(|l| !l.starts_with("seconds"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(args(&file), args(&plan()));
}

#[test]
fn traces_say_what_they_are() {
    let random = cli(&["run", &plan(), &coin(), "paths=100", "trace=1"]);
    assert_eq!(random.code, 0);
    assert!(
        random
            .out
            .starts_with("day phase x m f d b p n w k event\n")
    );
    assert!(random.err.contains("one sample path"), "{}", random.err);
    // A script has only one path, so its trace is the simulated path.
    let tmp = Temp::new("trace");
    let script = tmp.file(
        "s.strategy",
        "name = s\nmodel = script\ntick_value = 1\nscript = 100,-50\n",
    );
    let fixed = cli(&["run", &plan(), &script, "trace=1"]);
    assert_eq!((fixed.code, fixed.err.as_str()), (0, ""));
    assert!(fixed.out.contains("\n1 1 100.00 "), "{}", fixed.out);
    assert!(fixed.out.contains("\n2 1 50.00 "), "{}", fixed.out);
}

/// A check that looked at nothing must not report success.
#[test]
fn validate_plan_reports_errors_and_empty_directories() {
    let ok = cli(&["validate-plan", &data("example_firm.json")]);
    assert_eq!(ok.code, 0, "{}", ok.err);
    assert!(ok.out.contains("0 errors"), "{}", ok.out);

    let tmp = Temp::new("validate");
    let dir = tmp.0.to_str().unwrap();
    let empty = cli(&["validate-plan", dir]);
    assert_eq!(empty.code, 2);
    assert!(empty.err.contains("found no"), "{}", empty.err);

    tmp.file("broken.json", "{\"firm\": \"x\"}");
    tmp.file("broken.plan", "id = x\n");
    let broken = cli(&["validate-plan", dir]);
    assert_eq!(broken.code, 1);
    assert!(
        broken.err.contains("broken.json") && broken.err.contains("broken.plan"),
        "{}",
        broken.err
    );
    assert!(broken.out.contains("2 errors"), "{}", broken.out);
}

#[test]
fn the_benchmark_runs() {
    let run = cli(&["run-benchmark", "paths=2000", "threads=1"]);
    assert_eq!(run.code, 0);
    assert!(
        run.out.starts_with("benchmark: 2000 paths on 1 thread(s)"),
        "{}",
        run.out
    );
}
