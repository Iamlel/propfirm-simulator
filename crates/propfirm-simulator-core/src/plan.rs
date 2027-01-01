//! One contract of a firm ([`Plan`]) and the `.plan` file format.
//!
//! A plan has 1 to 4 phases. The last one is the funded account, all others are evaluations. The
//! only exception is a personal account ([`Plan::personal_brokerage`]), which is a single phase. A plan
//! file has to state every rule, because a rule that was forgotten must not turn into a default
//! without a word.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::daily::{self, DailyRule};
use crate::ddfloor::{self, BreachTiming, DdFloorRule};
use crate::error::{CoreError, ParseError};
use crate::evalgate::{self, EvalGateRule, ProjectedEval};
use crate::fees::{self, FeeSchedule};
use crate::kv::{self, SetStatus};
use crate::payout::{self, PayoutRule};
use crate::sizing::{self, ScalingRow, SizingRule};
use crate::state::Account;

/// Kind of a phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseKind {
    /// Evaluation: passing it leads to the next phase.
    #[default]
    Eval,
    /// Funded account, with payouts.
    Funded,
    /// The trader's own account at a broker. There are no payouts. The balance at the end belongs to
    /// the trader, also if it is a loss.
    Personal,
}

impl PhaseKind {
    /// For error messages.
    const fn with_article(self) -> &'static str {
        match self {
            Self::Eval => "an evaluation",
            Self::Funded => "a funded account",
            Self::Personal => "a personal account",
        }
    }

    /// Canonical `.plan` text representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eval => "eval",
            Self::Funded => "funded",
            Self::Personal => "personal",
        }
    }
}

/// The rules of one phase.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Phase {
    /// Evaluation, funded account or personal account.
    pub kind: PhaseKind,
    /// Drawdown floor.
    pub floor: DdFloorRule,
    /// Daily loss limit and daily profit cap.
    pub daily: DailyRule,
    /// Contract limits.
    pub sizing: SizingRule,
    /// Pass conditions (only used in an evaluation).
    pub gate: EvalGateRule,
    /// Payout rules (only used in a funded phase).
    pub pay: PayoutRule,
}

impl Phase {
    /// Whether this is an evaluation.
    #[inline]
    pub fn is_eval(&self) -> bool {
        self.kind == PhaseKind::Eval
    }

    /// Whether this is the funded account.
    #[inline]
    pub fn is_funded(&self) -> bool {
        self.kind == PhaseKind::Funded
    }

    /// Whether this is the trader's own account.
    #[inline]
    pub fn is_personal(&self) -> bool {
        self.kind == PhaseKind::Personal
    }

    /// Reads one `.plan` key of a phase, whichever rule group it belongs to.
    pub fn apply_key(&mut self, key: &str, val: &str) -> SetStatus {
        if key == "kind" {
            return match val.trim() {
                "eval" => {
                    self.kind = PhaseKind::Eval;
                    SetStatus::Ok
                }
                "funded" => {
                    self.kind = PhaseKind::Funded;
                    SetStatus::Ok
                }
                "personal" => {
                    self.kind = PhaseKind::Personal;
                    SetStatus::Ok
                }
                _ => SetStatus::Bad,
            };
        }
        let s = self.floor.set(key, val);
        if s != SetStatus::Unknown {
            return s;
        }
        let s = self.daily.set(key, val);
        if s != SetStatus::Unknown {
            return s;
        }
        let s = self.sizing.set(key, val);
        if s != SetStatus::Unknown {
            return s;
        }
        let s = self.gate.set(key, val);
        if s != SetStatus::Unknown {
            return s;
        }
        self.pay.set(key, val)
    }

    /// Checks every rule group that applies to this phase.
    pub fn validate(&self) -> Result<(), String> {
        if self.floor.breach == BreachTiming::Never && !self.is_personal() {
            return Err("breach = never is only for a personal account".to_string());
        }
        self.floor.validate()?;
        self.daily.validate()?;
        self.sizing.validate()?;
        self.gate.validate()?;
        if self.is_funded() {
            self.pay.validate()?;
        }
        Ok(())
    }

    /// The pass conditions if the day ended now, after the daily profit cap. `entered`
    /// says whether there was a trade today.
    #[inline]
    pub fn projected_eval(&self, a: &Account, entered: bool) -> ProjectedEval {
        let d = self.daily.recognized_profit(a.x - a.x_day);
        self.gate.projected(a, a.x_day + d, d, entered)
    }
}

/// One contract that can be bought: a product in one account size, with one set of options.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// Name of the plan, for example `example.combine.50k`.
    pub id: String,
    /// Short name of the firm, for example `example`.
    pub firm: String,
    /// Account size in USD.
    pub size: f64,
    /// `1` when the firm states every rule, `0` when some values are assumed.
    pub complete: i64,
    /// The assumed fields, separated by semicolons, or `none`.
    pub assumed: String,
    /// All fees.
    pub fees: FeeSchedule,
    /// Funded accounts that one person may have at the same time. Not used by the simulation.
    pub max_accounts: i64,
    /// Evaluations in order, then the funded account.
    pub phases: Vec<Phase>,
}

/// Name of [`Plan::personal_brokerage`].
pub const PERSONAL_ID: &str = "personal";
/// Contract limit of [`Plan::personal_brokerage`], more than any strategy trades.
const UNLIMITED_CONTRACTS: f64 = 1e9;

/// Longest `id` or `firm`, in bytes.
pub const MAX_NAME_LEN: usize = 64;
/// Longest `assumed` list, in bytes.
pub const MAX_ASSUMED_LEN: usize = 512;

/// Required keys of the header, without the fees.
pub const HEADER_KEYS: &[&str] = &[
    "id",
    "firm",
    "size",
    "complete",
    "assumed",
    "max_accounts",
    "phases",
];

impl Plan {
    /// Reads and checks the text of a `.plan` file. `source` is its name in error messages.
    pub fn parse(text: &str, source: &str) -> Result<Self, ParseError> {
        let entries = kv::read_entries(text, source)?;
        let mut plan = Plan::default();
        let mut phases_declared: i64 = 0;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut cur: Option<usize> = None;
        let mut section_line: usize = 0;

        for e in entries {
            if e.header {
                match cur {
                    None => {
                        if let Some(miss) = header_missing(&seen) {
                            return Err(ParseError::new(
                                source,
                                e.line,
                                format!("missing header key '{miss}'"),
                            ));
                        }
                    }
                    Some(idx) => {
                        if let Some(miss) = phase_missing(&plan.phases[idx], &seen) {
                            return Err(ParseError::new(
                                source,
                                section_line,
                                format!("[phase{}] is missing key '{miss}'", idx + 1),
                            ));
                        }
                    }
                }
                let want = format!("phase{}", plan.phases.len() + 1);
                if e.key != want {
                    return Err(ParseError::new(
                        source,
                        e.line,
                        format!("expected section [{want}], found [{}]", e.key),
                    ));
                }
                if plan.phases.len() >= 4 {
                    return Err(ParseError::new(
                        source,
                        e.line,
                        "at most 4 phases are supported",
                    ));
                }
                plan.phases.push(Phase::default());
                cur = Some(plan.phases.len() - 1);
                seen.clear();
                section_line = e.line;
                continue;
            }

            if !seen.insert(e.key) {
                return Err(ParseError::new(
                    source,
                    e.line,
                    format!("duplicate key '{}'", e.key),
                ));
            }

            let st = match cur {
                None => set_header(&mut plan, &mut phases_declared, e.key, e.val),
                Some(idx) => {
                    if e.key != "kind" && !seen.contains("kind") {
                        return Err(ParseError::new(
                            source,
                            e.line,
                            "`kind` must be the first key of a phase",
                        ));
                    }
                    if payout::is_payout_key(e.key) && !plan.phases[idx].is_funded() {
                        return Err(ParseError::new(
                            source,
                            e.line,
                            format!(
                                "key '{}' is a payout rule but this phase is {}",
                                e.key,
                                plan.phases[idx].kind.with_article()
                            ),
                        ));
                    }
                    plan.phases[idx].apply_key(e.key, e.val)
                }
            };

            match st {
                SetStatus::Ok => {}
                SetStatus::Unknown => {
                    let loc = match cur {
                        None => "the header".to_string(),
                        Some(idx) => format!("[phase{}]", idx + 1),
                    };
                    return Err(ParseError::new(
                        source,
                        e.line,
                        format!("unknown key '{}' in {loc}", e.key),
                    ));
                }
                SetStatus::Bad => {
                    return Err(ParseError::new(
                        source,
                        e.line,
                        format!("invalid value '{}' for key '{}'", e.val, e.key),
                    ));
                }
            }
        }

        match cur {
            None => {
                if let Some(miss) = header_missing(&seen) {
                    return Err(ParseError::new(
                        source,
                        0,
                        format!("missing header key '{miss}'"),
                    ));
                }
                return Err(ParseError::new(
                    source,
                    0,
                    "the plan has no [phase1] section",
                ));
            }
            Some(idx) => {
                if let Some(miss) = phase_missing(&plan.phases[idx], &seen) {
                    return Err(ParseError::new(
                        source,
                        section_line,
                        format!("[phase{}] is missing key '{miss}'", idx + 1),
                    ));
                }
            }
        }

        if plan.phases.len() as i64 != phases_declared {
            return Err(ParseError::new(
                source,
                0,
                format!(
                    "header says phases = {phases_declared} but the file has {} phase sections",
                    plan.phases.len()
                ),
            ));
        }

        plan.validate(source)?;
        Ok(plan)
    }

    /// Checks the order of the phases and the range of every value. `source` is the name of the plan
    /// in error messages.
    ///
    /// Every way to load a plan and every simulation calls this function, so a plan built in code
    /// has to meet the same conditions as one from a file.
    pub fn validate(&self, source: &str) -> Result<(), ParseError> {
        let fail = |message: String| Err(ParseError::new(source, 0, message));
        for (key, text, max_len) in [
            ("id", &self.id, MAX_NAME_LEN),
            ("firm", &self.firm, MAX_NAME_LEN),
            ("assumed", &self.assumed, MAX_ASSUMED_LEN),
        ] {
            if text.len() > max_len {
                return fail(format!("{key} is longer than {max_len} bytes"));
            }
            if text.contains(|c: char| c == '#' || c.is_control()) || text.trim() != text {
                return fail(format!(
                    "{key} must not contain '#', control characters or surrounding spaces"
                ));
            }
        }
        if let Err(msg) = kv::check_non_negative("size", self.size)
            .and_then(|()| kv::check_count("max_accounts", self.max_accounts))
            .and_then(|()| self.fees.validate())
        {
            return fail(msg);
        }
        if !(0..=1).contains(&self.complete) {
            return fail(format!("complete must be 0 or 1, got {}", self.complete));
        }
        if self.phases.is_empty() || self.phases.len() > 4 {
            return Err(ParseError::new(
                source,
                0,
                format!(
                    "plan must have between 1 and 4 phases, found {}",
                    self.phases.len()
                ),
            ));
        }
        let last_idx = self.phases.len() - 1;
        if last_idx > 0 && self.phases.iter().any(Phase::is_personal) {
            return fail("a personal account has to be the only phase".to_string());
        }
        for (i, ph) in self.phases.iter().enumerate() {
            if i == last_idx && ph.is_eval() {
                return Err(ParseError::new(source, 0, "the last phase must be funded"));
            }
            if i != last_idx && ph.is_funded() {
                return Err(ParseError::new(
                    source,
                    0,
                    "only the last phase may be funded",
                ));
            }
            if let Err(msg) = ph.validate() {
                return fail(format!("[phase{}] {msg}", i + 1));
            }
        }
        Ok(())
    }

    /// Changes one rule by its `.plan` key and checks the plan again.
    ///
    /// Rules of a phase are written as `phase2.floor_cap`, header keys as in a plan file
    /// (`id`, `size`, `max_accounts`, `fee.eval`). This makes it easy to compare two readings of a
    /// contract where the firm does not state a detail, such as the level where a trailing floor
    /// stops. On an error the plan is unchanged.
    pub fn set_rule(&mut self, key: &str, val: &str) -> Result<(), String> {
        let mut plan = self.clone();
        let phase = key
            .strip_prefix("phase")
            .and_then(|rest| rest.split_once('.'))
            .and_then(|(index, rule)| Some((index.parse::<usize>().ok()?, rule)));
        let status = match phase {
            Some((index, rule)) => {
                let count = plan.phases.len();
                let Some(phase) = index.checked_sub(1).and_then(|i| plan.phases.get_mut(i)) else {
                    return Err(format!("'{key}': the plan has {count} phases"));
                };
                if rule == "kind" {
                    return Err(format!("'{key}': the kind of a phase cannot be changed"));
                }
                if payout::is_payout_key(rule) && !phase.is_funded() {
                    return Err(format!(
                        "'{key}': phase {index} is {}",
                        phase.kind.with_article()
                    ));
                }
                phase.apply_key(rule, val)
            }
            None if matches!(key, "phases" | "complete" | "assumed") => SetStatus::Unknown,
            None => set_header(&mut plan, &mut 0, key, val),
        };
        match status {
            SetStatus::Ok => {}
            SetStatus::Unknown => return Err(format!("unknown plan rule '{key}'")),
            SetStatus::Bad => return Err(format!("invalid value '{val}' for '{key}'")),
        }
        plan.validate(key).map_err(|e| e.to_string())?;
        *self = plan;
        Ok(())
    }

    /// Loads a `.plan` file, or a `.json` file with one exported plan. For the JSON file of a firm
    /// see [`crate::catalog::load_firm_json`].
    pub fn load(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| CoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let source_name = path.to_string_lossy();
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            let plan: Self = serde_json::from_str(&text).map_err(|e| CoreError::Catalog {
                source_name: source_name.to_string(),
                message: e.to_string(),
            })?;
            plan.validate(&source_name)?;
            Ok(plan)
        } else {
            Ok(Self::parse(&text, &source_name)?)
        }
    }

    /// The trader's own account at a broker, without the rules and fees of a firm: no profit target,
    /// drawdown floor, daily limit, payout condition or profit split, and no contract limit below a
    /// billion.
    ///
    /// This is the baseline for the plans of firms. The strategy brings its costs, its price model and
    /// its size, so run it with the same strategy and options. The account trades for
    /// [`crate::ExecutionConfig::max_days`] days. Micro contracts are a tenth of a mini contract, as at
    /// most firms.
    pub fn personal_brokerage() -> Self {
        Self {
            id: PERSONAL_ID.to_string(),
            firm: PERSONAL_ID.to_string(),
            complete: 1,
            assumed: "none".to_string(),
            max_accounts: 1,
            phases: vec![Phase {
                kind: PhaseKind::Personal,
                floor: DdFloorRule {
                    breach: BreachTiming::Never,
                    ..Default::default()
                },
                sizing: SizingRule {
                    rows: vec![ScalingRow {
                        profit: 0.0,
                        minis: UNLIMITED_CONTRACTS,
                    }],
                    micro_ratio: 10.0,
                },
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// Whether this is the trader's own account.
    #[inline]
    pub fn is_personal(&self) -> bool {
        self.phases.last().is_some_and(Phase::is_personal)
    }

    /// Whether the plan starts with an evaluation.
    #[inline]
    pub fn has_eval_phase(&self) -> bool {
        self.phases.first().is_some_and(Phase::is_eval)
    }

    /// The funded account.
    #[inline]
    pub fn funded_phase(&self) -> Option<&Phase> {
        self.phases.last().filter(|p| p.is_funded())
    }

    /// The plan as the text of a `.plan` file, which [`Self::parse`] reads back unchanged.
    pub fn to_plan_text(&self) -> String {
        let mut out = String::new();
        use std::fmt::Write;
        let _ = writeln!(out, "id = {}", self.id);
        let _ = writeln!(out, "firm = {}", self.firm);
        let _ = writeln!(out, "size = {}", fmt_num(self.size));
        let _ = writeln!(out, "complete = {}", self.complete);
        let _ = writeln!(out, "assumed = {}", self.assumed);
        let _ = writeln!(out, "fee.eval = {}", fmt_num(self.fees.eval));
        if let Some(list) = self.fees.list {
            let _ = writeln!(out, "fee.list = {}", fmt_num(list));
        }
        if let Some(coupon) = &self.fees.coupon {
            let _ = writeln!(out, "fee.coupon = {coupon}");
        }
        let _ = writeln!(out, "fee.billing = {}", self.fees.billing.as_str());
        let _ = writeln!(out, "fee.reset = {}", fmt_num(self.fees.reset));
        let _ = writeln!(out, "fee.activation = {}", fmt_num(self.fees.activation));
        let _ = writeln!(
            out,
            "fee.funded_monthly = {}",
            fmt_num(self.fees.funded_monthly)
        );
        let _ = writeln!(out, "max_accounts = {}", self.max_accounts);
        let _ = writeln!(out, "phases = {}", self.phases.len());

        for (i, ph) in self.phases.iter().enumerate() {
            let _ = writeln!(out, "\n[phase{}]", i + 1);
            let _ = writeln!(out, "kind = {}", ph.kind.as_str());
            let _ = writeln!(out, "dd = {}", fmt_num(ph.floor.dd));
            let _ = writeln!(out, "dd_ref = {}", ph.floor.ref_kind.as_str());
            let _ = writeln!(out, "dd_gross = {}", if ph.floor.gross { 1 } else { 0 });
            let _ = writeln!(out, "floor_cap = {}", fmt_opt(ph.floor.cap));
            let _ = writeln!(out, "breach = {}", ph.floor.breach.as_str());
            let _ = writeln!(out, "dll = {}", fmt_num(ph.daily.dll));
            let _ = writeln!(out, "dll_action = {}", ph.daily.action.as_str());
            let _ = writeln!(out, "target = {}", fmt_num(ph.gate.target));
            let _ = writeln!(out, "min_days = {}", ph.gate.min_days);
            let _ = writeln!(out, "max_days = {}", ph.gate.max_days);
            let _ = writeln!(out, "consistency = {}", fmt_num(ph.gate.consistency));
            let _ = writeln!(out, "cons_base = {}", ph.gate.cons_base.as_str());
            let _ = writeln!(out, "cons_action = {}", ph.gate.cons_action.as_str());
            let _ = writeln!(out, "win_days = {}", ph.gate.win_days);
            let _ = writeln!(out, "win_day_min = {}", fmt_num(ph.gate.win_day_min));
            let _ = writeln!(out, "day_profit_cap = {}", fmt_num(ph.daily.day_profit_cap));
            let contracts: Vec<String> = ph
                .sizing
                .rows
                .iter()
                .map(|r| format!("{}:{}", fmt_num(r.profit), fmt_num(r.minis)))
                .collect();
            let _ = writeln!(out, "contracts = {}", contracts.join(","));
            let _ = writeln!(out, "micro_ratio = {}", fmt_num(ph.sizing.micro_ratio));

            if ph.is_funded() {
                let p = &ph.pay;
                let _ = writeln!(out, "payout.min_days = {}", p.min_days);
                let _ = writeln!(out, "payout.win_days = {}", p.win_days);
                let _ = writeln!(out, "payout.win_day_min = {}", fmt_num(p.win_day_min));
                let _ = writeln!(
                    out,
                    "payout.consistency = {}",
                    p.consistency
                        .as_slice()
                        .iter()
                        .map(|&v| fmt_num(v))
                        .collect::<Vec<_>>()
                        .join(",")
                );
                let _ = writeln!(out, "payout.cons_scope = {}", p.cons_scope.as_str());
                let _ = writeln!(out, "payout.buffer = {}", fmt_num(p.buffer));
                let _ = writeln!(
                    out,
                    "payout.buffer_withdrawable = {}",
                    if p.buffer_withdrawable { 1 } else { 0 }
                );
                let _ = writeln!(
                    out,
                    "payout.min_profit = {}",
                    p.min_profit
                        .as_slice()
                        .iter()
                        .map(|&v| fmt_num(v))
                        .collect::<Vec<_>>()
                        .join(",")
                );
                let _ = writeln!(out, "payout.frac = {}", fmt_num(p.frac));
                let _ = writeln!(out, "payout.frac_base = {}", p.frac_base.as_str());
                let _ = writeln!(out, "payout.min = {}", fmt_num(p.min));
                let _ = writeln!(
                    out,
                    "payout.max = {}",
                    p.max
                        .as_slice()
                        .iter()
                        .map(|&v| fmt_opt(v))
                        .collect::<Vec<_>>()
                        .join(",")
                );
                let _ = writeln!(out, "payout.split = {}", fmt_num(p.split));
                if p.split_tiers.is_empty() {
                    let _ = writeln!(out, "payout.split_tiers = none");
                } else {
                    let ts: Vec<String> = p
                        .split_tiers
                        .iter()
                        .map(|t| {
                            let amt = t.up_to.map_or_else(|| "inf".to_string(), fmt_num);
                            format!("{amt}:{}", fmt_num(t.share))
                        })
                        .collect();
                    let _ = writeln!(out, "payout.split_tiers = {}", ts.join(","));
                }
                let _ = writeln!(
                    out,
                    "payout.split_above_level = {}",
                    fmt_num(p.split_above_level)
                );
                let _ = writeln!(
                    out,
                    "payout.split_above_size = {}",
                    fmt_num(p.split_above_size)
                );
                let _ = writeln!(out, "payout.split_above = {}", fmt_num(p.split_above));
                let _ = writeln!(out, "payout.cycle_days = {}", fmt_num(p.cycle_days));
                let _ = writeln!(out, "payout.max_count = {}", p.max_count);
                let _ = writeln!(out, "payout.floor_after = {}", fmt_opt(p.floor_after));
                let _ = writeln!(out, "payout.fee = {}", fmt_num(p.fee));
                let _ = writeln!(out, "payout.fee_pct = {}", fmt_num(p.fee_pct));
                let _ = writeln!(out, "payout.lifetime_cap = {}", fmt_num(p.lifetime_cap));
                if p.monthly_cap > 0.0 {
                    let _ = writeln!(out, "payout.monthly_cap = {}", fmt_num(p.monthly_cap));
                }
                let _ = writeln!(
                    out,
                    "payout.new_profit_share = {}",
                    fmt_num(p.new_profit_share)
                );
                if p.honor_prob != 1.0 {
                    let _ = writeln!(out, "payout.honor_prob = {}", fmt_num(p.honor_prob));
                }
                if p.denial_bans {
                    let _ = writeln!(out, "payout.denial_bans = 1");
                }
            }
        }
        out
    }
}

/// Shortest decimal text that parses back to exactly the same `f64`.
fn fmt_num(v: f64) -> String {
    format!("{v}")
}

/// The number, or `none` for no limit.
fn fmt_opt(v: Option<f64>) -> String {
    match v {
        None => "none".to_string(),
        Some(n) => fmt_num(n),
    }
}

/// Reads one key of the header. The number of phases is only needed while parsing and goes to
/// `phases_declared`.
fn set_header(plan: &mut Plan, phases_declared: &mut i64, key: &str, val: &str) -> SetStatus {
    match key {
        "id" => {
            if val.len() > MAX_NAME_LEN {
                return SetStatus::Bad;
            }
            plan.id = val.to_string();
            SetStatus::Ok
        }
        "firm" => {
            if val.len() > MAX_NAME_LEN {
                return SetStatus::Bad;
            }
            plan.firm = val.to_string();
            SetStatus::Ok
        }
        "size" => SetStatus::from_bool(kv::parse_num(val).is_some_and(|v| {
            if v >= 0.0 {
                plan.size = v;
                true
            } else {
                false
            }
        })),
        "complete" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
            plan.complete = v;
            true
        })),
        "assumed" => {
            if val.len() > MAX_ASSUMED_LEN {
                return SetStatus::Bad;
            }
            plan.assumed = val.to_string();
            SetStatus::Ok
        }
        "max_accounts" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
            plan.max_accounts = v;
            true
        })),
        "phases" => SetStatus::from_bool(kv::parse_int(val).is_some_and(|v| {
            if (1..=4).contains(&v) {
                *phases_declared = v;
                true
            } else {
                false
            }
        })),
        _ => plan.fees.set(key, val),
    }
}

/// First required header key that was not seen.
fn header_missing<'a>(seen: &HashSet<&str>) -> Option<&'a str> {
    HEADER_KEYS
        .iter()
        .chain(fees::KEYS.iter())
        .copied()
        .find(|&k| !seen.contains(k))
}

/// First required key of the phase that was not seen.
fn phase_missing<'a>(ph: &Phase, seen: &HashSet<&str>) -> Option<&'a str> {
    if !seen.contains("kind") {
        return Some("kind");
    }
    let base = ddfloor::KEYS
        .iter()
        .chain(daily::KEYS.iter())
        .chain(sizing::KEYS.iter())
        .chain(evalgate::KEYS.iter())
        .copied()
        .find(|&k| !seen.contains(k));
    if base.is_some() {
        return base;
    }
    if ph.is_funded() {
        return payout::KEYS.iter().copied().find(|&k| !seen.contains(k));
    }
    None
}
