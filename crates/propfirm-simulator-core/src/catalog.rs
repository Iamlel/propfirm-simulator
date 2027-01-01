//! Reads the JSON file of a firm and turns it into plans.
//!
//! `schemas/firm.schema.json` describes the format. One entry under `plans` is a template for
//! several account sizes and options, and every combination becomes one checked [`Plan`] with the
//! id `<plan>.<size>` or `<plan>.<size>.<option>`.
//!
//! The functions that read a value return a `Field`, which keeps "no such rule", "not confirmed"
//! and a known value apart. `build_fees`, `build_phase` and `build_payout` then decide what the
//! first two mean for each rule.
//!
//! ## Array shapes
//! A template describes several account sizes at once, so a rule can be given once or per
//! size. The shape is decided by nesting, never by comparing lengths with the number of
//! sizes:
//!
//! | Rule | One value for every size | One value per size |
//! | :--- | :--- | :--- |
//! | scalar (`dd`, `target`, `fees.eval`, ...) | `2000` | `[2000, 3000]` |
//! | by payout (`payout.max`, `payout.min_profit`, `payout.consistency`) | `1500` | `[1500, 2000]` or `[[1000, 1500], [2000, 2500]]` |
//! | scaling ladder (`contracts`) | `[[0, 2], [1500, 3]]` | `[[[0, 2], [1500, 3]], [[0, 5]]]` |
//! | split tiers (`payout.split`) | `0.9` or `[[10000, 1.0], [null, 0.9]]` | `[0.8, 0.9]` or `[[[null, 0.8]], 0.9]` |
//!
//! Except for a shared ladder or tier list, the outer array always has exactly one entry per
//! size, also in a template with a single size. Anything else is an error.
//!
//! ## Values for the whole firm
//! `payout` at the top of the file has the values of `honor_prob` and `denial_bans` for every
//! plan. A phase that states them itself replaces them.
//!
//! ## Unconfirmed and unsupported values
//! `"?"` marks a value the firm has not confirmed. It is replaced by a fallback, and the
//! field is listed in [`Plan::assumed`] with [`Plan::complete`] set to `0`. Values of the wrong
//! type, unknown keys and rules the engine cannot represent are errors, because dropping
//! them would silently simulate a different contract.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{Map, Value};

use crate::daily::{DailyRule, DllAction};
use crate::ddfloor::{BreachTiming, DdFloorRule, DdRef};
use crate::error::CoreError;
use crate::evalgate::{ConsAction, ConsBase, EvalGateRule};
use crate::fees::{Billing, Coupon, CouponBill, FeeSchedule};
use crate::kv::{CapList, NumList};
use crate::payout::{ConsScope, FracBase, PayoutRule, SplitTier};
use crate::plan::{Phase, PhaseKind, Plan};
use crate::sizing::{ScalingRow, SizingRule};

/// The content of one firm file.
#[derive(Debug, Clone)]
pub struct FirmCatalog {
    /// Short name of the firm, for example `example`.
    pub firm: String,
    /// Full name of the firm.
    pub name: String,
    /// Website of the firm.
    pub url: String,
    /// Date when the data was collected.
    pub captured: String,
    /// Every combination of product, size and option.
    pub plans: Vec<Plan>,
}

/// Loads the JSON file of a firm.
pub fn load_firm_json(path: impl AsRef<Path>) -> Result<FirmCatalog, CoreError> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|source| CoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_firm_json(&text, &path.to_string_lossy())
}

/// Reads the JSON text of a firm file. `source_name` is its name in error messages.
pub fn parse_firm_json(text: &str, source_name: &str) -> Result<FirmCatalog, CoreError> {
    let root: Value =
        serde_json::from_str(text).map_err(|e| catalog_err(source_name, &e.to_string()))?;
    expand_firm_value(&root, source_name)
}

/// Loads every `*.json` file of a directory, in the order of the file names.
pub fn load_firms_dir(dir: impl AsRef<Path>) -> Result<Vec<FirmCatalog>, CoreError> {
    let dir = dir.as_ref();
    let io_err = |source| CoreError::Io {
        path: dir.to_path_buf(),
        source,
    };
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(io_err)? {
        let path = entry.map_err(io_err)?.path();
        if path.extension().and_then(|s| s.to_str()) == Some("json") {
            paths.push(path);
        }
    }
    paths.sort();
    paths.into_iter().map(load_firm_json).collect()
}

fn expand_firm_value(root: &Value, source_name: &str) -> Result<FirmCatalog, CoreError> {
    let obj = root
        .as_object()
        .ok_or_else(|| catalog_err(source_name, "firm JSON root must be an object"))?;

    for req in ["firm", "name", "url", "captured", "accounts", "plans"] {
        if !obj.contains_key(req) {
            return Err(catalog_err(
                source_name,
                &format!("missing required firm field '{req}'"),
            ));
        }
    }
    let text = |key: &str| {
        obj[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| catalog_err(source_name, &format!("'{key}' must be a string")))
    };
    let firm = text("firm")?;
    let name = text("name")?;
    let url = text("url")?;
    let captured = text("captured")?;

    let accounts = obj["accounts"]
        .as_object()
        .ok_or_else(|| catalog_err(source_name, "'accounts' must be an object"))?;
    let max_funded = match accounts.get("max_funded") {
        None | Some(Value::Null) => None,
        Some(v) if is_unknown(v) => None,
        Some(v) => Some(as_count(v).ok_or_else(|| {
            catalog_err(
                source_name,
                &format!("'accounts.max_funded' must be a whole number, got {v}"),
            )
        })?),
    };

    let honor = firm_honor(obj.get("payout"))
        .map_err(|msg| catalog_err(source_name, &format!("'payout' {msg}")))?;

    let plans_arr = obj["plans"]
        .as_array()
        .ok_or_else(|| catalog_err(source_name, "'plans' must be an array"))?;

    let mut plans = Vec::new();
    for plan_val in plans_arr {
        expand_plan_template(plan_val, &firm, max_funded, honor, source_name, &mut plans)?;
    }
    let mut seen = HashSet::new();
    for plan in &plans {
        if !seen.insert(plan.id.as_str()) {
            return Err(catalog_err(
                source_name,
                &format!("plan id '{}' is produced more than once", plan.id),
            ));
        }
    }

    Ok(FirmCatalog {
        firm,
        name,
        url,
        captured,
        plans,
    })
}

/// Whether the firm pays what its rules promise. Plans without own values use these.
#[derive(Clone, Copy)]
struct FirmHonor {
    honor_prob: Field<f64>,
    denial_bans: Field<bool>,
}

/// Reads the `payout` object at the top of a firm file.
fn firm_honor(node: Option<&Value>) -> Result<FirmHonor, String> {
    let mut honor = FirmHonor {
        honor_prob: Field::Absent,
        denial_bans: Field::Absent,
    };
    let map = match node {
        None | Some(Value::Null) => return Ok(honor),
        Some(Value::Object(map)) => map,
        Some(other) => return Err(format!("must be an object, got {other}")),
    };
    for (key, v) in map {
        match key.as_str() {
            "honor_prob" => {
                honor.honor_prob = Field::read(v, as_share)
                    .ok_or_else(|| format!("needs a share between 0 and 1 as {key}, got {v}"))?;
            }
            "denial_bans" => {
                honor.denial_bans = Field::read(v, Value::as_bool)
                    .ok_or_else(|| format!("needs true or false as {key}, got {v}"))?;
            }
            _ => return Err(format!("has the unknown key '{key}'")),
        }
    }
    Ok(honor)
}

/// Keys of a plan template.
const PLAN_KEYS: &[&str] = &[
    "id",
    "product",
    "sizes",
    "fees",
    "phases",
    "options",
    "sources",
    "verified",
    "notes",
    "open_questions",
];
/// Keys of an option.
const OPTION_KEYS: &[&str] = &["id", "label", "only_sizes", "set"];

/// The first key of `node` that is not in `known`. A misspelled key would otherwise be ignored:
/// `only_size` would apply an option to every size.
fn unknown_key<'a>(node: &'a Value, known: &[&str]) -> Option<&'a str> {
    node.as_object()?
        .keys()
        .map(String::as_str)
        .find(|k| !known.contains(k))
}

/// An option of a template. The template without any option has an empty `id`.
struct PlanVariant {
    id: String,
    only_sizes: Option<Vec<f64>>,
    /// Values that replace those of the template, by their path such as `phases.1.dd`.
    overrides: Map<String, Value>,
}

/// The template without options, then with each of its options.
fn parse_variants(
    plan_val: &Value,
    sizes: &[f64],
    fail: &impl Fn(String) -> CoreError,
) -> Result<Vec<PlanVariant>, CoreError> {
    let mut variants = vec![PlanVariant {
        id: String::new(),
        only_sizes: None,
        overrides: Map::new(),
    }];
    let options = match plan_val.get("options") {
        None | Some(Value::Null) => return Ok(variants),
        Some(Value::Array(opts)) => opts,
        Some(other) => return Err(fail(format!("'options' must be an array, got {other}"))),
    };
    for opt in options {
        let id = opt
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| fail("option missing 'id'".to_string()))?
            .to_string();
        if let Some(k) = unknown_key(opt, OPTION_KEYS) {
            return Err(fail(format!("option '{id}' has the unknown key '{k}'")));
        }
        let only_sizes = match opt.get("only_sizes") {
            None | Some(Value::Null) => None,
            Some(Value::Array(arr)) => {
                let mut picked = Vec::with_capacity(arr.len());
                for v in arr {
                    match v.as_f64() {
                        Some(size) if sizes.contains(&size) => picked.push(size),
                        _ => {
                            return Err(fail(format!(
                                "option '{id}' lists size {v} in 'only_sizes', which is not a size of this plan"
                            )));
                        }
                    }
                }
                Some(picked)
            }
            Some(other) => {
                return Err(fail(format!(
                    "option '{id}' has a malformed 'only_sizes': {other}"
                )));
            }
        };
        let overrides = opt
            .get("set")
            .and_then(Value::as_object)
            .ok_or_else(|| fail(format!("option '{id}' needs a 'set' object")))?
            .clone();
        variants.push(PlanVariant {
            id,
            only_sizes,
            overrides,
        });
    }
    Ok(variants)
}

/// Adds one plan for every combination of size and option.
fn expand_plan_template(
    plan_val: &Value,
    firm: &str,
    max_funded: Option<i64>,
    honor: FirmHonor,
    source_name: &str,
    out: &mut Vec<Plan>,
) -> Result<(), CoreError> {
    let plan_id = plan_val
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| catalog_err(source_name, "plan missing string 'id'"))?;
    let fail = |msg: String| catalog_err(source_name, &format!("plan '{plan_id}': {msg}"));
    if let Some(k) = unknown_key(plan_val, PLAN_KEYS) {
        return Err(fail(format!("has the unknown key '{k}'")));
    }

    let sizes: Vec<f64> = plan_val
        .get("sizes")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| fail("needs a non-empty 'sizes' array".to_string()))?
        .iter()
        .map(|v| {
            v.as_f64()
                .ok_or_else(|| fail(format!("has non-numeric size {v}")))
        })
        .collect::<Result<_, _>>()?;

    for variant in parse_variants(plan_val, &sizes, &fail)? {
        let mut tpl = plan_val.clone();
        for (path, val) in &variant.overrides {
            set_path(&mut tpl, path, val.clone())
                .map_err(|msg| fail(format!("option '{}': {msg}", variant.id)))?;
        }
        for (i, &size) in sizes.iter().enumerate() {
            if let Some(allowed) = &variant.only_sizes
                && !allowed.contains(&size)
            {
                continue;
            }
            let id = if variant.id.is_empty() {
                format!("{plan_id}.{}", size_tag(size))
            } else {
                format!("{plan_id}.{}.{}", size_tag(size), variant.id)
            };
            let plan = build_plan(
                &tpl,
                &id,
                firm,
                size,
                max_funded,
                honor,
                SizeIndex { i, n: sizes.len() },
                source_name,
            )?;
            // A percentage follows the new price, but a coupon price would hide it.
            let sets = |path: &str| {
                let sized = format!("{path}.{i}");
                (variant.overrides.iter()).any(|(p, _)| p == path || *p == sized)
            };
            let fixed_price = plan
                .fees
                .coupon
                .as_ref()
                .is_some_and(|c| c.0.iter().any(|bill| matches!(bill, CouponBill::Price(_))));
            if fixed_price && sets("fees.eval") && !sets("fees.coupon") {
                return Err(fail(format!(
                    "option '{}' changes fees.eval but keeps the coupon price of the plan; it needs its own fees.coupon",
                    variant.id
                )));
            }
            out.push(plan);
        }
    }
    Ok(())
}

/// Builds the plan for one size of a template whose option is already applied.
#[allow(clippy::too_many_arguments)]
fn build_plan(
    tpl: &Value,
    id: &str,
    firm: &str,
    size: f64,
    max_funded: Option<i64>,
    honor: FirmHonor,
    pick: SizeIndex,
    source_name: &str,
) -> Result<Plan, CoreError> {
    let src = PlanSource {
        source_name,
        id,
        size,
        honor,
    };
    let mut assumed: Vec<String> = Vec::new();

    let fees_section = Section::new(tpl.get("fees"), "fees", pick, &src)?;
    let fees = build_fees(&fees_section, &mut assumed)?;

    let phases_arr = tpl
        .get("phases")
        .and_then(Value::as_array)
        .ok_or_else(|| src.err("needs a 'phases' array"))?;
    let mut phases = Vec::with_capacity(phases_arr.len());
    let mut prev_dd = None;
    for (j, ph_raw) in phases_arr.iter().enumerate() {
        let section = Section::new(Some(ph_raw), &format!("phase{}", j + 1), pick, &src)?;
        phases.push(build_phase(&section, &mut prev_dd, &mut assumed)?);
    }
    let max_accounts = max_funded.unwrap_or_else(|| {
        assumed.push("max_accounts".to_string());
        1
    });

    let plan = Plan {
        id: id.to_string(),
        firm: firm.to_string(),
        size,
        complete: i64::from(assumed.is_empty()),
        assumed: format_assumed(&assumed),
        fees,
        max_accounts,
        phases,
    };
    plan.validate(&format!("{source_name} (plan '{id}')"))?;
    Ok(plan)
}

/// The account size that is being built: number `i` of `n`.
#[derive(Clone, Copy)]
struct SizeIndex {
    i: usize,
    n: usize,
}

/// Profit target assumed for an evaluation that does not state one, as a share of its size.
const UNKNOWN_TARGET_SHARE: f64 = 0.06;
/// Level, relative to the start, where the trailing floor of a funded account is assumed to stop
/// when the firm does not state one. Start + $100 is the most common value.
const UNKNOWN_FUNDED_FLOOR_CAP: f64 = 100.0;
/// Smallest payout assumed where a firm does not state one, unless its payout cap is lower.
const UNKNOWN_MIN_PAYOUT: f64 = 500.0;

/// The plan that is being built.
struct PlanSource<'a> {
    source_name: &'a str,
    id: &'a str,
    /// Nominal account size in USD.
    size: f64,
    /// Values for the whole firm.
    honor: FirmHonor,
}

impl PlanSource<'_> {
    fn err(&self, message: &str) -> CoreError {
        catalog_err(self.source_name, &format!("plan '{}': {message}", self.id))
    }
}

/// A rule value for one account size.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Field<T> {
    /// Missing or `null`: the firm has no such rule.
    Absent,
    /// `"?"`: the firm does not state the value.
    Unconfirmed,
    /// The value.
    Known(T),
}

impl<T> Field<T> {
    /// Reads a value. `None` means that `parse` does not accept it.
    fn read(v: &Value, parse: impl Fn(&Value) -> Option<T>) -> Option<Self> {
        match v {
            Value::Null => Some(Self::Absent),
            v if is_unknown(v) => Some(Self::Unconfirmed),
            v => parse(v).map(Self::Known),
        }
    }

    /// The value, or `other` where there is none.
    fn or(self, other: Self) -> Self {
        match self {
            Self::Absent => other,
            stated => stated,
        }
    }

    /// The value, `absent` for "no such rule", or `fallback` for an unconfirmed one. The last case
    /// is recorded in `assumed` under `label`.
    fn resolve(self, absent: T, fallback: T, label: String, assumed: &mut Vec<String>) -> T {
        match self {
            Self::Absent => absent,
            Self::Unconfirmed => {
                assumed.push(label);
                fallback
            }
            Self::Known(v) => v,
        }
    }
}

/// Reads the values of one JSON object: `fees`, a phase, or the `payout` of a phase.
struct Section<'a> {
    map: &'a Map<String, Value>,
    label: String,
    pick: SizeIndex,
    src: &'a PlanSource<'a>,
}

impl<'a> Section<'a> {
    fn new(
        node: Option<&'a Value>,
        label: &str,
        pick: SizeIndex,
        src: &'a PlanSource<'a>,
    ) -> Result<Self, CoreError> {
        let map = node
            .and_then(Value::as_object)
            .ok_or_else(|| src.err(&format!("needs a '{label}' object")))?;
        Ok(Self {
            map,
            label: label.to_string(),
            pick,
            src,
        })
    }

    fn err(&self, key: &str, message: &str) -> CoreError {
        self.src.err(&format!("{}.{key} {message}", self.label))
    }

    /// Name of a field in `assumed`, for example `phase2.payout.max`.
    fn tag(&self, key: &str) -> String {
        format!("{}.{key}", self.label)
    }

    /// Rejects keys that are misspelled or not supported, instead of ignoring a rule.
    fn check_keys(&self, known: &[&str]) -> Result<(), CoreError> {
        match self.map.keys().find(|k| !known.contains(&k.as_str())) {
            Some(k) => Err(self.err(k, "is not a known rule")),
            None => Ok(()),
        }
    }

    /// The JSON value for the current size. An array has one entry per size.
    fn per_size(&self, key: &str) -> Result<&'a Value, CoreError> {
        match self.map.get(key) {
            None => Ok(&Value::Null),
            Some(Value::Array(arr)) => self.entry_for_size(key, arr),
            Some(v) => Ok(v),
        }
    }

    fn entry_for_size(&self, key: &str, arr: &'a [Value]) -> Result<&'a Value, CoreError> {
        if arr.len() != self.pick.n {
            return Err(self.err(
                key,
                &format!(
                    "has {} entries but the plan has {} sizes (an array needs one entry per size)",
                    arr.len(),
                    self.pick.n
                ),
            ));
        }
        Ok(&arr[self.pick.i])
    }

    /// Reads a single value. `expected` describes what `parse` accepts, for the error message.
    fn scalar<T>(
        &self,
        key: &str,
        expected: &str,
        parse: impl Fn(&Value) -> Option<T>,
    ) -> Result<Field<T>, CoreError> {
        let v = self.per_size(key)?;
        Field::read(v, parse).ok_or_else(|| self.err(key, &format!("must be {expected}, got {v}")))
    }

    fn num(&self, key: &str) -> Result<Field<f64>, CoreError> {
        self.scalar(key, "a number", Value::as_f64)
    }

    /// A number for a rule that zero would turn into something no firm offers.
    fn positive(&self, key: &str) -> Result<Field<f64>, CoreError> {
        self.scalar(key, "a number above 0", |v| v.as_f64().filter(|&v| v > 0.0))
    }

    fn count(&self, key: &str) -> Result<Field<i64>, CoreError> {
        self.scalar(key, "a whole number >= 0", as_count)
    }

    fn flag(&self, key: &str) -> Result<Field<bool>, CoreError> {
        self.scalar(key, "true or false", Value::as_bool)
    }

    fn choice<T: Copy>(&self, key: &str, options: &[(&str, T)]) -> Result<Field<T>, CoreError> {
        let names: Vec<&str> = options.iter().map(|(name, _)| *name).collect();
        self.scalar(key, &format!("one of {}", names.join(", ")), |v| {
            let name = v.as_str()?;
            options
                .iter()
                .find(|(option, _)| *option == name)
                .map(|&(_, t)| t)
        })
    }

    /// Reads a list by payout number. `none` stands for `null` and `fallback` for `"?"`.
    fn by_payout<T: Copy>(
        &self,
        key: &str,
        none: T,
        fallback: T,
        known: impl Fn(f64) -> T,
        assumed: &mut Vec<String>,
    ) -> Result<Vec<T>, CoreError> {
        let value = self.per_size(key)?;
        let entries = match value {
            Value::Array(list) if list.is_empty() => {
                return Err(self.err(key, "has an empty by-payout list"));
            }
            Value::Array(list) => list.as_slice(),
            single => std::slice::from_ref(single),
        };
        if entries.iter().any(is_unknown) {
            assumed.push(self.tag(key));
        }
        entries
            .iter()
            .map(|v| match v {
                Value::Null => Ok(none),
                v if is_unknown(v) => Ok(fallback),
                v => v
                    .as_f64()
                    .map(&known)
                    .ok_or_else(|| self.err(key, &format!("must be a number, got {v}"))),
            })
            .collect()
    }

    /// The JSON value of a ladder for the current size. `[[a, b], ...]` is one ladder for all
    /// sizes, and any other array has one entry per size.
    fn ladder_node(&self, key: &str) -> Result<&'a Value, CoreError> {
        match self.map.get(key) {
            Some(v @ Value::Array(arr)) if !arr.is_empty() && arr.iter().all(is_pair) => Ok(v),
            _ => self.per_size(key),
        }
    }
}

/// Whether the value is one row of a ladder: `[x, y]` with numbers or `null`.
fn is_pair(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|p| p.len() == 2 && p.iter().all(|x| x.is_number() || x.is_null()))
}

/// Builds the fees. An unconfirmed fee is replaced by a typical one.
fn build_fees(s: &Section<'_>, assumed: &mut Vec<String>) -> Result<FeeSchedule, CoreError> {
    s.check_keys(&[
        "eval",
        "list",
        "coupon",
        "billing",
        "reset",
        "activation",
        "funded_monthly",
    ])?;
    let tag = |key: &str| format!("fee.{key}");

    let (list, list_unconfirmed) = match s.num("list")? {
        Field::Known(list) => (Some(list), false),
        Field::Absent => (None, false),
        Field::Unconfirmed => (None, true),
    };
    // An unconfirmed price is the list price where the firm states one, never a free account.
    let eval = match s.num("eval")? {
        Field::Absent => return Err(s.err("eval", "is required")),
        known => known.resolve(0.0, list.unwrap_or(0.0), tag("eval"), assumed),
    };
    if list_unconfirmed {
        assumed.push(tag("list"));
    }
    let coupon = s.scalar(
        "coupon",
        "a percentage such as \"90%\", a price such as 34.70, or a list such as \"90%,80%\"",
        |v| match v.as_f64() {
            Some(price) => Some(Coupon(vec![CouponBill::Price(price)])),
            None => v.as_str()?.parse().ok(),
        },
    )?;
    let coupon = match coupon {
        Field::Known(coupon) => Some(coupon),
        Field::Absent => None,
        Field::Unconfirmed => {
            assumed.push(tag("coupon"));
            None
        }
    };
    let billing = s
        .choice(
            "billing",
            &[("once", Billing::Once), ("monthly", Billing::Monthly)],
        )?
        .resolve(Billing::Once, Billing::Monthly, tag("billing"), assumed);
    let reset = s
        .scalar("reset", "a number or \"eval\"", |v| {
            if v.as_str() == Some("eval") {
                Some(eval)
            } else {
                v.as_f64()
            }
        })?
        .resolve(eval, eval, tag("reset"), assumed);
    let activation = s
        .num("activation")?
        .resolve(0.0, 150.0, tag("activation"), assumed);
    let funded_monthly = s
        .num("funded_monthly")?
        .resolve(0.0, 0.0, tag("funded_monthly"), assumed);

    Ok(FeeSchedule {
        eval,
        list,
        coupon,
        billing,
        reset,
        activation,
        funded_monthly,
    })
}

/// Consistency rule of an evaluation: a share, or a rule that is only approximated.
#[derive(Clone, Copy, PartialEq)]
enum Consistency {
    Share(f64),
    Special,
}

/// `cons_base` as written in a firm file.
#[derive(Clone, Copy, PartialEq)]
enum BaseName {
    Total,
    Target,
    Top3VsBest,
}

/// Builds one phase. `prev_dd` is the drawdown of the phase before, which stands in for an
/// unconfirmed one.
fn build_phase(
    s: &Section<'_>,
    prev_dd: &mut Option<f64>,
    assumed: &mut Vec<String>,
) -> Result<Phase, CoreError> {
    s.check_keys(&[
        "kind",
        "dd",
        "dd_ref",
        "dd_gross",
        "floor_cap",
        "breach",
        "dll",
        "dll_action",
        "target",
        "min_days",
        "max_days",
        "consistency",
        "cons_base",
        "cons_action",
        "cons_ratio",
        "win_days",
        "win_day_min",
        "day_profit_cap",
        "contracts",
        "micro_ratio",
        "payout",
    ])?;
    let kind = match s.map.get("kind").and_then(Value::as_str) {
        Some("eval") => PhaseKind::Eval,
        Some("funded") => PhaseKind::Funded,
        _ => return Err(s.err("kind", "must be \"eval\" or \"funded\"")),
    };

    let dd = match (s.positive("dd")?, *prev_dd) {
        (Field::Known(v), _) => v,
        (Field::Unconfirmed, Some(prev)) => {
            assumed.push(s.tag("dd"));
            prev
        }
        (Field::Unconfirmed, None) => {
            return Err(s.err("dd", "is unconfirmed and no earlier phase has one to copy"));
        }
        (Field::Absent, _) => return Err(s.err("dd", "is required")),
    };
    *prev_dd = Some(dd);

    let ref_kind = match s.choice(
        "dd_ref",
        &[
            ("static", DdRef::Static),
            ("eod", DdRef::Eod),
            ("intraday", DdRef::Intraday),
        ],
    )? {
        Field::Absent => return Err(s.err("dd_ref", "is required")),
        known => known.resolve(DdRef::Intraday, DdRef::Intraday, s.tag("dd_ref"), assumed),
    };
    let floor_cap = s.num("floor_cap")?;
    let cap = match floor_cap {
        Field::Known(cap) => Some(cap),
        Field::Unconfirmed if kind == PhaseKind::Funded => Some(UNKNOWN_FUNDED_FLOOR_CAP),
        _ => None,
    };
    if floor_cap == Field::Unconfirmed {
        assumed.push(s.tag("floor_cap"));
    }
    let breach = s
        .choice(
            "breach",
            &[
                ("intraday", BreachTiming::Intraday),
                ("eod", BreachTiming::Eod),
            ],
        )?
        .resolve(
            BreachTiming::Intraday,
            BreachTiming::Intraday,
            s.tag("breach"),
            assumed,
        );
    let dll = s.num("dll")?.resolve(0.0, 0.0, s.tag("dll"), assumed);
    let action = s
        .choice(
            "dll_action",
            &[("soft", DllAction::Soft), ("hard", DllAction::Hard)],
        )?
        .resolve(
            DllAction::Soft,
            DllAction::Hard,
            s.tag("dll_action"),
            assumed,
        );
    let min_days = s
        .count("min_days")?
        .resolve(0, 5, s.tag("min_days"), assumed);
    let consistency = s
        .scalar("consistency", "a share or \"special\"", |v| {
            if v.as_str() == Some("special") {
                Some(Consistency::Special)
            } else {
                v.as_f64().map(Consistency::Share)
            }
        })?
        .resolve(
            Consistency::Share(0.0),
            Consistency::Share(0.3),
            s.tag("consistency"),
            assumed,
        );
    let rows = contract_rows(s, assumed)?;
    let target = match kind {
        PhaseKind::Eval => s.positive("target")?,
        // `kind` above only accepts the two kinds that a firm can sell.
        PhaseKind::Funded | PhaseKind::Personal => s.num("target")?,
    };
    let target = match (kind, target) {
        (PhaseKind::Eval, Field::Absent) => {
            return Err(s.err("target", "is required in an evaluation phase"));
        }
        // Futures firms mostly ask for 6% of the account size, whatever the drawdown.
        (_, known) => known.resolve(
            0.0,
            UNKNOWN_TARGET_SHARE * s.src.size,
            s.tag("target"),
            assumed,
        ),
    };
    let win_days = s
        .count("win_days")?
        .resolve(0, 5, s.tag("win_days"), assumed);
    let win_day_min = s
        .num("win_day_min")?
        .resolve(0.0, 200.0, s.tag("win_day_min"), assumed);
    let base_name = s
        .choice(
            "cons_base",
            &[
                ("total", BaseName::Total),
                ("target", BaseName::Target),
                ("top3_vs_best", BaseName::Top3VsBest),
            ],
        )?
        .resolve(
            BaseName::Total,
            BaseName::Total,
            s.tag("cons_base"),
            assumed,
        );
    let cons_action = s
        .choice(
            "cons_action",
            &[("extend", ConsAction::Extend), ("fail", ConsAction::Fail)],
        )?
        .resolve(
            ConsAction::Extend,
            ConsAction::Extend,
            s.tag("cons_action"),
            assumed,
        );
    let max_days = s
        .count("max_days")?
        .resolve(0, 30, s.tag("max_days"), assumed);
    let day_profit_cap =
        s.num("day_profit_cap")?
            .resolve(0.0, 0.0, s.tag("day_profit_cap"), assumed);
    let micro_ratio = s
        .num("micro_ratio")?
        .resolve(10.0, 10.0, s.tag("micro_ratio"), assumed);
    // Trailing the gross balance is the harsher reading, so it stands in for an unknown.
    let gross = s
        .flag("dd_gross")?
        .resolve(false, true, s.tag("dd_gross"), assumed);

    let has_ratio = s.num("cons_ratio")? != Field::Absent;
    let (consistency, cons_base) = match (consistency, base_name) {
        (Consistency::Special, _) => {
            assumed.push(format!(
                "{}(special rule approximated as 0.5 of total)",
                s.tag("consistency")
            ));
            (0.5, ConsBase::Total)
        }
        (_, BaseName::Top3VsBest) => {
            return Err(s.err(
                "cons_base",
                "\"top3_vs_best\" is not supported by the engine (use consistency \"special\" to approximate it)",
            ));
        }
        _ if has_ratio => {
            return Err(s.err(
                "cons_ratio",
                "is only meaningful together with consistency \"special\"",
            ));
        }
        (Consistency::Share(v), BaseName::Total) => (v, ConsBase::Total),
        (Consistency::Share(v), BaseName::Target) => (v, ConsBase::Target),
    };

    let floor = DdFloorRule {
        dd,
        ref_kind,
        gross,
        cap,
        breach,
    };
    let pay = match (kind, s.map.get("payout")) {
        (PhaseKind::Eval, None | Some(Value::Null)) => PayoutRule::default(),
        (PhaseKind::Eval, Some(_)) => {
            return Err(s.err("payout", "is not allowed in an evaluation phase"));
        }
        (PhaseKind::Funded | PhaseKind::Personal, node) => {
            let section = Section::new(node, &s.tag("payout"), s.pick, s.src)?;
            build_payout(&section, &floor, assumed)?
        }
    };

    Ok(Phase {
        kind,
        floor,
        daily: DailyRule {
            dll,
            action,
            day_profit_cap,
        },
        sizing: SizingRule { rows, micro_ratio },
        gate: EvalGateRule {
            target,
            min_days,
            max_days,
            consistency,
            cons_base,
            cons_action,
            win_days,
            win_day_min,
        },
        pay,
    })
}

/// Builds the payout rules of a funded phase with the drawdown rules `floor`.
fn build_payout(
    s: &Section<'_>,
    floor: &DdFloorRule,
    assumed: &mut Vec<String>,
) -> Result<PayoutRule, CoreError> {
    s.check_keys(&[
        "min_days",
        "win_days",
        "win_day_min",
        "consistency",
        "cons_scope",
        "buffer",
        "buffer_withdrawable",
        "min_profit",
        "frac",
        "frac_base",
        "min",
        "max",
        "split",
        "split_above",
        "cycle_days",
        "max_count",
        "floor_after",
        "fee",
        "fee_pct",
        "lifetime_cap",
        "monthly_cap",
        "new_profit_share",
        "honor_prob",
        "denial_bans",
    ])?;
    let dd = floor.dd;

    let min_days = s
        .count("min_days")?
        .resolve(0, 5, s.tag("min_days"), assumed);
    let win_days = s
        .count("win_days")?
        .resolve(0, 5, s.tag("win_days"), assumed);
    let win_day_min = s
        .num("win_day_min")?
        .resolve(0.0, 200.0, s.tag("win_day_min"), assumed);
    let consistency = s.by_payout("consistency", 0.0, 0.3, |v| v, assumed)?;
    let buffer = s
        .num("buffer")?
        .resolve(0.0, dd + 100.0, s.tag("buffer"), assumed);
    let min_profit = s.by_payout("min_profit", 0.0, 1.5 * dd, |v| v, assumed)?;
    // An assumed limit must leave the terms the firm does state usable: a cap below the smallest
    // payout, or below the size that earns the higher split, would switch those terms off.
    let min = s.num("min")?;
    let known_min = match min {
        Field::Known(v) => v,
        _ => 0.0,
    };
    let (mut max_assumed, mut above_assumed) = (Vec::new(), Vec::new());
    let above = split_above(s, &mut above_assumed)?;
    let unknown_cap = dd.max(known_min).max(above.size);
    let max = s.by_payout("max", None, Some(unknown_cap), Some, &mut max_assumed)?;
    let smallest_cap = max.iter().flatten().copied().fold(f64::INFINITY, f64::min);
    let min = min.resolve(
        0.0,
        UNKNOWN_MIN_PAYOUT.min(smallest_cap),
        s.tag("min"),
        assumed,
    );
    assumed.append(&mut max_assumed);
    let (split, split_tiers) = split_schedule(s, assumed)?;
    // Without a confirmed value assume the floor rises to its lock level after a payout.
    let floor_after_fallback = if floor.ref_kind == DdRef::Static {
        None
    } else {
        Some(floor.cap.unwrap_or(0.0))
    };
    let floor_after = s
        .scalar("floor_after", "a number", |v| v.as_f64().map(Some))?
        .resolve(None, floor_after_fallback, s.tag("floor_after"), assumed);
    let cycle_days = s
        .num("cycle_days")?
        .resolve(0.0, 5.0, s.tag("cycle_days"), assumed);
    let max_count = s
        .count("max_count")?
        .resolve(0, 5, s.tag("max_count"), assumed);
    let frac = s.num("frac")?.resolve(1.0, 0.5, s.tag("frac"), assumed);
    let frac_base = s
        .choice(
            "frac_base",
            &[("balance", FracBase::Balance), ("cycle", FracBase::Cycle)],
        )?
        .resolve(
            FracBase::Balance,
            FracBase::Balance,
            s.tag("frac_base"),
            assumed,
        );
    let fee = s.num("fee")?.resolve(0.0, 0.0, s.tag("fee"), assumed);
    // The all-time best day against window profit is the strictest scope.
    let cons_scope = s
        .choice(
            "cons_scope",
            &[
                ("cycle", ConsScope::Cycle),
                ("perpetual", ConsScope::Perpetual),
                ("gross", ConsScope::Gross),
            ],
        )?
        .resolve(
            ConsScope::Cycle,
            ConsScope::Perpetual,
            s.tag("cons_scope"),
            assumed,
        );
    let buffer_withdrawable =
        s.flag("buffer_withdrawable")?
            .resolve(false, false, s.tag("buffer_withdrawable"), assumed);
    assumed.append(&mut above_assumed);
    let fee_pct = s
        .num("fee_pct")?
        .resolve(0.0, 0.0, s.tag("fee_pct"), assumed);
    let lifetime_cap = s
        .num("lifetime_cap")?
        .resolve(0.0, 0.0, s.tag("lifetime_cap"), assumed);
    let monthly_cap = s
        .num("monthly_cap")?
        .resolve(0.0, 0.0, s.tag("monthly_cap"), assumed);
    let new_profit_share =
        s.num("new_profit_share")?
            .resolve(0.0, 0.0, s.tag("new_profit_share"), assumed);
    let honor_prob = s
        .scalar("honor_prob", "a share between 0 and 1", as_share)?
        .or(s.src.honor.honor_prob)
        .resolve(1.0, 1.0, s.tag("honor_prob"), assumed);
    let denial_bans = s.flag("denial_bans")?.or(s.src.honor.denial_bans).resolve(
        false,
        false,
        s.tag("denial_bans"),
        assumed,
    );

    Ok(PayoutRule {
        min_days,
        win_days,
        win_day_min,
        consistency: NumList(consistency),
        cons_scope,
        buffer,
        buffer_withdrawable,
        min_profit: NumList(min_profit),
        frac,
        frac_base,
        min,
        max: CapList(max),
        split,
        split_tiers,
        split_above_level: above.level,
        split_above_size: above.size,
        split_above: above.share,
        cycle_days,
        max_count,
        floor_after,
        fee,
        fee_pct,
        lifetime_cap,
        monthly_cap,
        new_profit_share,
        honor_prob,
        denial_bans,
    })
}

/// Reads the contract ladder.
fn contract_rows(s: &Section<'_>, assumed: &mut Vec<String>) -> Result<Vec<ScalingRow>, CoreError> {
    let node = s.ladder_node("contracts")?;
    if is_unknown(node) {
        assumed.push(s.tag("contracts"));
        return Ok(vec![ScalingRow {
            profit: 0.0,
            minis: 1.0,
        }]);
    }
    let malformed = || {
        s.err(
            "contracts",
            &format!("must be a ladder like [[0, 2], [1500, 3]], got {node}"),
        )
    };
    let items = node
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(malformed)?;
    items
        .iter()
        .map(|item| {
            let pair = item.as_array().filter(|p| p.len() == 2);
            match pair.map(|p| (p[0].as_f64(), p[1].as_f64())) {
                Some((Some(profit), Some(minis))) => Ok(ScalingRow { profit, minis }),
                _ => Err(malformed()),
            }
        })
        .collect()
}

/// Reads the profit split: one share, or tiers. With tiers the share is that of the last tier.
fn split_schedule(
    s: &Section<'_>,
    assumed: &mut Vec<String>,
) -> Result<(f64, Vec<SplitTier>), CoreError> {
    let node = s.ladder_node("split")?;
    if is_unknown(node) {
        assumed.push(s.tag("split"));
        return Ok((0.8, Vec::new()));
    }
    if let Some(share) = node.as_f64() {
        return Ok((share, Vec::new()));
    }
    let malformed = || {
        s.err(
            "split",
            &format!("must be a share or tiers like [[10000, 1.0], [null, 0.9]], got {node}"),
        )
    };
    let items = node
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(malformed)?;
    let tiers = items
        .iter()
        .map(|item| {
            let (up_to, share) = match item.as_array().map(Vec::as_slice) {
                Some([up_to, share]) => (up_to, share),
                _ => return Err(malformed()),
            };
            match (up_to, up_to.as_f64(), share.as_f64()) {
                (Value::Null, _, Some(share)) => Ok(SplitTier { up_to: None, share }),
                (_, Some(level), Some(share)) => Ok(SplitTier {
                    up_to: Some(level),
                    share,
                }),
                _ => Err(malformed()),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let top_share = tiers.last().map_or(1.0, |t| t.share);
    Ok((top_share, tiers))
}

/// A second split above a balance level or a payout size. All zero when there is none.
#[derive(Default)]
struct SplitAbove {
    level: f64,
    size: f64,
    share: f64,
}

/// Reads the second split, which needs exactly one of the two thresholds.
fn split_above(s: &Section<'_>, assumed: &mut Vec<String>) -> Result<SplitAbove, CoreError> {
    let node = s.per_size("split_above")?;
    if node.is_null() {
        return Ok(SplitAbove::default());
    }
    if is_unknown(node) {
        assumed.push(s.tag("split_above"));
        return Ok(SplitAbove::default());
    }
    let inner = Section::new(Some(node), &s.tag("split_above"), s.pick, s.src)?;
    inner.check_keys(&["profit_level", "payout_size", "split"])?;
    match (
        inner.positive("profit_level")?,
        inner.positive("payout_size")?,
        inner.num("split")?,
    ) {
        (Field::Known(level), Field::Absent, Field::Known(share)) => Ok(SplitAbove {
            level,
            size: 0.0,
            share,
        }),
        (Field::Absent, Field::Known(size), Field::Known(share)) => Ok(SplitAbove {
            level: 0.0,
            size,
            share,
        }),
        _ => Err(s.err(
            "split_above",
            "needs 'split' and exactly one of 'profit_level' or 'payout_size'",
        )),
    }
}

/// Replaces the value at a path such as `phases.1.payout.max`, where numbers are array indices.
fn set_path(obj: &mut Value, path: &str, value: Value) -> Result<(), String> {
    let keys: Vec<&str> = path.split('.').collect();
    if keys.is_empty() {
        return Err("empty override path".to_string());
    }
    let mut cur = obj;
    for &k in &keys[..keys.len() - 1] {
        cur = match cur {
            Value::Array(arr) => {
                let idx: usize = k
                    .parse()
                    .map_err(|_| format!("non-integer index '{k}' in path '{path}'"))?;
                arr.get_mut(idx)
                    .ok_or_else(|| format!("index {idx} out of bounds in path '{path}'"))?
            }
            Value::Object(map) => map
                .get_mut(k)
                .ok_or_else(|| format!("missing key '{k}' in path '{path}'"))?,
            _ => return Err(format!("cannot traverse '{k}' in path '{path}'")),
        };
    }
    let last = keys[keys.len() - 1];
    match cur {
        Value::Array(arr) => {
            let idx: usize = last
                .parse()
                .map_err(|_| format!("non-integer index '{last}' in path '{path}'"))?;
            if idx >= arr.len() {
                return Err(format!("index {idx} out of bounds in path '{path}'"));
            }
            arr[idx] = value;
            Ok(())
        }
        Value::Object(map) => {
            map.insert(last.to_string(), value);
            Ok(())
        }
        _ => Err(format!("cannot set '{last}' in path '{path}'")),
    }
}

/// Whether the value is `"?"`.
fn is_unknown(v: &Value) -> bool {
    v.as_str() == Some("?")
}

/// The value as a share.
fn as_share(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| (0.0..=1.0).contains(x))
}

/// The value as a whole number of days or payouts.
fn as_count(v: &Value) -> Option<i64> {
    v.as_f64()
        .filter(|x| x.fract() == 0.0 && (0.0..=crate::kv::MAX_COUNT as f64).contains(x))
        .map(|x| x as i64)
}

/// Account size as part of a plan id: `50k`, `2500`.
fn size_tag(size: f64) -> String {
    let i = size.round() as i64;
    if (size - i as f64).abs() < 1e-9 && i % 1000 == 0 {
        format!("{}k", i / 1000)
    } else if (size - i as f64).abs() < 1e-9 {
        i.to_string()
    } else {
        format!("{size}")
    }
}

/// The text for [`Plan::assumed`]. A long list ends with the number of fields left out.
fn format_assumed(assumed: &[String]) -> String {
    if assumed.is_empty() {
        return "none".to_string();
    }
    let mut text = String::new();
    let mut shown = 0usize;
    for name in assumed {
        if text.len() + name.len() + 1 > 440 {
            break;
        }
        if !text.is_empty() {
            text.push(';');
        }
        text.push_str(name);
        shown += 1;
    }
    if shown < assumed.len() {
        use std::fmt::Write;
        let _ = write!(text, ";(+{} more: see data/firms)", assumed.len() - shown);
    }
    text
}

fn catalog_err(source_name: &str, message: &str) -> CoreError {
    CoreError::Catalog {
        source_name: source_name.to_string(),
        message: message.to_string(),
    }
}
