//! Loads plans from the command line, and the commands `list-plans` and `validate-plan`.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use propfirm_simulator::core::plan::PERSONAL_ID;
use propfirm_simulator::{FirmCatalog, Phase, Plan, SetStatus, load_firm_json};
use serde_json::json;

use crate::{Output, take_json_flag, to_json};

/// Reads `<rule>=<value>` as a replacement of a plan rule. `None` means that `key` is no rule.
pub fn as_rule<'a>(key: &'a str, value: &'a str) -> Option<(&'a str, &'a str)> {
    let is_rule = key.starts_with("phase")
        || key.starts_with("fee.")
        || matches!(key, "id" | "firm" | "size" | "max_accounts")
        || is_honor_key(key);
    match key {
        "coupon" => Some(("fee.coupon", value)),
        _ => is_rule.then_some((key, value)),
    }
}

/// Whether `key` is short for a payout rule of the funded phase, whatever its number.
fn is_honor_key(key: &str) -> bool {
    matches!(key, "honor_prob" | "denial_bans")
}

/// The error for a `key=value` argument that is neither an option nor a rule.
pub fn unknown_option(key: &str, value: &str) -> String {
    if Phase::default().apply_key(key, value) != SetStatus::Unknown {
        return format!("'{key}' is a rule of one phase, write phase1.{key} or phase2.{key}");
    }
    format!("unknown option '{key}', see --help")
}

/// Loads a plan and replaces the given rules in order.
pub fn load_with_rules(spec: &str, rules: &[(&str, &str)]) -> Result<Plan, String> {
    let mut plan = load(spec)?;
    for (key, val) in rules {
        if is_honor_key(key) {
            plan.set_rule(&format!("phase{}.payout.{key}", plan.phases.len()), val)?;
        } else {
            plan.set_rule(key, val)?;
        }
    }
    Ok(plan)
}

/// Loads `<firm.json>:<plan id>`, a `.plan` file, a plan exported as JSON, or `personal`.
fn load(spec: &str) -> Result<Plan, String> {
    if spec == PERSONAL_ID {
        return Ok(Plan::personal_brokerage());
    }
    if let Some((file, id)) = spec.rsplit_once(':')
        && is_json(Path::new(file))
        && Path::new(file).exists()
    {
        let firm = load_firm_json(file).map_err(|e| e.to_string())?;
        let similar = similar_ids(&firm, id);
        return firm
            .plans
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("plan id '{id}' not found in '{file}'; {similar}"));
    }
    match read_file(Path::new(spec))? {
        Source::Plan(plan) => Ok(*plan),
        Source::Firm(firm) => Err(format!(
            "'{spec}' has several plans, write {spec}:<plan id>; {}",
            similar_ids(&firm, "")
        )),
    }
}

/// The ids that share the longest beginning with `id`.
fn similar_ids(firm: &FirmCatalog, id: &str) -> String {
    let shared = |p: &str| {
        p.bytes()
            .zip(id.bytes())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let mut ids: Vec<&str> = firm.plans.iter().map(|p| p.id.as_str()).collect();
    ids.sort_by_key(|p| std::cmp::Reverse(shared(p)));
    let shown = ids[..ids.len().min(5)].join(", ");
    if ids.len() > 5 {
        format!("similar: {shown} (list-plans shows all {})", ids.len())
    } else {
        format!("it has: {shown}")
    }
}

fn is_json(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

/// The content of a file with plans.
enum Source {
    Firm(FirmCatalog),
    Plan(Box<Plan>),
}

impl Source {
    fn plans(&self) -> &[Plan] {
        match self {
            Self::Firm(firm) => &firm.plans,
            Self::Plan(plan) => std::slice::from_ref(plan),
        }
    }
}

/// Reads a firm file, a `.plan` file, or a plan exported as JSON.
fn read_file(path: &Path) -> Result<Source, String> {
    let plan_error = match Plan::load(path) {
        Ok(plan) => return Ok(Source::Plan(Box::new(plan))),
        Err(e) => e,
    };
    if !is_json(path) || !path.exists() {
        return Err(plan_error.to_string());
    }
    load_firm_json(path)
        .map(Source::Firm)
        .map_err(|firm_error| {
            format!("not a firm file ({firm_error}) and not a single plan ({plan_error})")
        })
}

/// The file itself, or the `.plan` and `.json` files of a directory in the order of their names.
fn files_of(target: &str) -> Result<Vec<PathBuf>, String> {
    let path = Path::new(target);
    if !path.is_dir() {
        return Ok(vec![path.to_path_buf()]);
    }
    let entries = std::fs::read_dir(path).map_err(|e| format!("cannot read '{target}': {e}"))?;
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|p| is_json(p) || p.extension().is_some_and(|ext| ext == "plan"))
        .collect();
    files.sort();
    Ok(files)
}

/// Whether the plan contains an assumed value for `field`.
pub fn is_assumed(plan: &Plan, field: &str) -> bool {
    plan.assumed.split(';').any(|f| f == field)
}

/// Whether nothing is known about the price. The plan would look like a free account.
pub fn price_is_unknown(plan: &Plan) -> bool {
    is_assumed(plan, "fee.eval") && plan.fees.full_price() == 0.0 && plan.fees.eval_bill(0) == 0.0
}

/// `list-plans`
pub fn list(args: &[String]) -> Result<Output, String> {
    let (targets, as_json) = take_json_flag(args);
    if targets.is_empty() {
        return Err("list-plans needs at least one file or directory".to_string());
    }
    let mut plans: Vec<(String, Plan)> = Vec::new();
    for target in targets {
        for path in files_of(target)? {
            let file = path.display();
            match read_file(&path).map_err(|e| format!("{file}: {e}"))? {
                Source::Firm(firm) => {
                    plans.extend(
                        firm.plans
                            .into_iter()
                            .map(|p| (format!("{file}:{}", p.id), p)),
                    );
                }
                Source::Plan(plan) => plans.push((file.to_string(), *plan)),
            }
        }
    }
    if plans.is_empty() {
        return Err("found no .plan or .json files".to_string());
    }
    if as_json {
        let rows: Vec<_> = plans
            .iter()
            .map(|(spec, p)| {
                let price = (!price_is_unknown(p)).then(|| p.fees.eval_bill(0));
                let assumed: Vec<&str> = p.assumed.split(';').filter(|f| *f != "none").collect();
                json!({
                    "plan": spec,
                    "id": p.id,
                    "firm": p.firm,
                    "size": p.size,
                    "first_bill": price,
                    "billing": p.fees.billing,
                    "assumed": assumed,
                })
            })
            .collect();
        return Ok(to_json(&rows)?.into());
    }
    let width = plans.iter().map(|(spec, _)| spec.len()).max().unwrap_or(0);
    let mut text = String::new();
    for (spec, p) in &plans {
        let price = if price_is_unknown(p) {
            "price unknown".to_string()
        } else {
            format!("${:.2} {}", p.fees.eval_bill(0), p.fees.billing.as_str())
        };
        let assumed = match p.assumed.as_str() {
            "none" => String::new(),
            fields => format!("  assumed: {fields}"),
        };
        let _ = writeln!(text, "{spec:<width$}  {price}{assumed}");
    }
    Ok(text.into())
}

/// `validate-plan`
pub fn validate(targets: &[String]) -> Result<Output, String> {
    if targets.is_empty() {
        return Err("validate-plan needs at least one file or directory".to_string());
    }
    let (mut total, mut complete, mut errors) = (0, 0, 0);
    let mut text = String::new();
    for target in targets {
        for path in files_of(target)? {
            let file = path.display();
            let source = match read_file(&path) {
                Ok(source) => source,
                Err(e) => {
                    eprintln!("ERROR {file}: {e}");
                    errors += 1;
                    continue;
                }
            };
            total += source.plans().len();
            complete += source.plans().iter().filter(|p| p.complete == 1).count();
            let _ = match &source {
                Source::Firm(firm) => writeln!(
                    text,
                    "OK    {file} (firm '{}': {} plans)",
                    firm.firm,
                    firm.plans.len()
                ),
                Source::Plan(plan) => writeln!(text, "OK    {file} (plan '{}')", plan.id),
            };
        }
    }
    if total == 0 && errors == 0 {
        return Err("found no .plan or .json files".to_string());
    }
    let _ = writeln!(
        text,
        "validated {total} plans ({complete} complete, {} with assumed fields, {errors} errors)",
        total - complete
    );
    Ok(Output {
        text,
        ok: errors == 0,
    })
}
