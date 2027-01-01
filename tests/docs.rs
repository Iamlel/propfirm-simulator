//! The documentation against the code. `docs/file-formats.md` lists every key and every figure, its
//! default values are the real ones, and its examples load. All links lead somewhere.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use propfirm_simulator::core::{daily, ddfloor, evalgate, fees, payout, plan, sizing};
use propfirm_simulator::mc::{bracket, model, policy, script, session, strategy};
use propfirm_simulator::{
    CSV_HEADER, Plan, Results, SetStatus, StrategyConfig, load_firm_json, parse_firm_json,
};

const DOC: &str = include_str!("../docs/file-formats.md");

/// The text below the heading `## <title>`, up to the next heading of that level.
fn section(title: &str) -> &'static str {
    let (_, text) = DOC
        .split_once(&format!("\n## {title}\n"))
        .unwrap_or_else(|| panic!("no section '{title}'"));
    text.split("\n## ").next().unwrap()
}

/// The cells of every table row that describes a key.
fn rows(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines()
        .filter(|line| line.starts_with("| `"))
        .map(|line| line.trim_matches('|').split(" | ").map(str::trim).collect())
}

/// The words in backticks in the first cell of every row.
fn listed(text: &str) -> BTreeSet<&str> {
    rows(text)
        .flat_map(|cells| cells[0].split('`').skip(1).step_by(2).collect::<Vec<_>>())
        .collect()
}

/// The first code block of the language after `marker`.
fn example<'a>(text: &'a str, marker: &str, language: &str) -> &'a str {
    let (_, rest) = text.split_once(marker).unwrap();
    let (_, code) = rest.split_once(&format!("```{language}\n")).unwrap();
    code.split("```").next().unwrap()
}

#[test]
fn strategy_keys_and_defaults_are_documented() {
    let text = section("Strategy files");
    let keys: BTreeSet<&str> = [
        strategy::KEYS,
        policy::KEYS,
        model::KEYS,
        bracket::KEYS,
        session::KEYS,
        script::KEYS,
    ]
    .concat()
    .into_iter()
    .collect();
    assert_eq!(listed(text), keys);
    for cells in rows(text) {
        let (key, default) = (cells[0].trim_matches('`'), cells[1].trim_matches('`'));
        if key == "script" {
            continue;
        }
        let mut config = StrategyConfig::default();
        assert_eq!(config.set(key, default), SetStatus::Ok, "{key}");
        assert_eq!(config, StrategyConfig::default(), "{key} = {default}");
    }
    StrategyConfig::parse(example(text, "", "ini"), "example").unwrap();
}

#[test]
fn plan_keys_are_documented() {
    let text = section("Plan files");
    let optional = ["fee.list", "fee.coupon", "dd_gross"];
    let optional = [&optional[..], payout::OPTIONAL_KEYS].concat();
    let required = [
        plan::HEADER_KEYS,
        fees::KEYS,
        &["kind"],
        ddfloor::KEYS,
        daily::KEYS,
        sizing::KEYS,
        evalgate::KEYS,
        payout::KEYS,
    ]
    .concat();
    let keys: BTreeSet<&str> = required
        .into_iter()
        .chain(optional.iter().copied())
        .collect();
    assert_eq!(listed(text), keys);
    for cells in rows(text) {
        let says_optional = cells[1].starts_with("Optional: ");
        assert_eq!(
            says_optional,
            optional.contains(&cells[0].trim_matches('`')),
            "{}",
            cells[0]
        );
    }
    let mut documented = Plan::parse(example(text, "### Example", "ini"), "example").unwrap();
    let firm = load_firm_json("examples/data/example_firm.json").unwrap();
    assert_eq!(documented, firm.plans[0]);
    // Values that the tables give as examples.
    for (rule, value) in [
        ("fee.coupon", "90%,0%"),
        ("phase1.contracts", "0:2,1500:3"),
        ("phase2.payout.split_tiers", "10000:1,none:0.9"),
        ("phase2.payout.max", "1500,2000"),
    ] {
        documented.set_rule(rule, value).unwrap();
    }
}

#[test]
fn every_figure_is_documented() {
    let json = serde_json::to_value(Results::default()).unwrap();
    let figures: BTreeSet<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let documented = listed(section("Results"));
    let missing: Vec<_> = figures.difference(&documented).collect();
    assert!(missing.is_empty(), "{missing:?}");

    let csv: BTreeSet<&str> = CSV_HEADER.split(',').collect();
    let only_json: Vec<_> = figures.difference(&csv).copied().collect();
    assert_eq!(
        only_json,
        [
            "accounts",
            "accounts_per_trader",
            "assumed",
            "days_per_purchase",
            "ev_per_day",
            "ev_per_day_se",
            "ev_per_trader",
            "ev_per_trader_se",
            "fair_game_adj",
            "fair_game_adj_se",
            "frac_denied",
            "n_paid",
            "n_passed",
            "p_banned"
        ]
    );
    assert!(csv.is_subset(&figures));
}

#[test]
fn the_firm_file_in_the_documentation_loads() {
    let json = example(section("Firm files"), "", "json");
    let firm = parse_firm_json(json, "example").unwrap();
    let ids: Vec<&str> = firm.plans.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["demo.standard.50k", "demo.standard.100k"]);
    assert_eq!(firm.plans[0].fees.eval_bill(0), 75.0);
    assert!(firm.plans[0].assumed.contains("phase2.floor_cap"));
}

/// The anchor that GitHub gives a heading.
fn anchor(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// Every relative link in the Markdown files leads to a file, and to a heading if it names one.
#[test]
fn links_work() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut pages: Vec<PathBuf> = ["README.md", "AGENTS.md"].map(|p| root.join(p)).into();
    for entry in std::fs::read_dir(root.join("docs")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "md") {
            pages.push(path);
        }
    }
    let mut checked = 0;
    for page in &pages {
        let text = std::fs::read_to_string(page).unwrap();
        for part in text.split("](").skip(1) {
            let link = part.split(')').next().unwrap();
            if link.starts_with("http") {
                continue;
            }
            let (file, heading) = link.split_once('#').unwrap_or((link, ""));
            let target = if file.is_empty() {
                page.clone()
            } else {
                page.parent().unwrap().join(file)
            };
            assert!(target.exists(), "{}: {link}", page.display());
            if !heading.is_empty() {
                let found = std::fs::read_to_string(&target)
                    .unwrap()
                    .lines()
                    .filter(|line| line.starts_with('#'))
                    .any(|line| anchor(line.trim_start_matches('#').trim()) == heading);
                assert!(found, "{}: {link}", page.display());
            }
            checked += 1;
        }
    }
    assert!(checked > 50, "only {checked} links found");
}
