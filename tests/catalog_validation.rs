//! Firm catalogs: array shapes, unconfirmed values, unsupported rules, and the real data.
//!
//! The fixtures run everywhere. The last tests need real firm files and check properties that any
//! version of the data must have, because prices and coupons change with every collection.
//! They read the directory in `PROPFIRM_FIRMS_DIR`, and print a notice when it is not set.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use propfirm_simulator::{
    Billing, ConsAction, ConsBase, FirmCatalog, Phase, Plan, ScalingRow, SimOptions,
    StrategyConfig, load_firm_json, load_firms_dir, parse_firm_json, simulate,
};
use serde_json::{Value, json};

/// A two-phase template with one size and only the required rules.
fn template() -> Value {
    json!({
        "firm": "test", "name": "Test", "url": "https://example.org", "captured": "2026-11-01",
        "accounts": { "max_funded": 3 },
        "plans": [{
            "id": "demo", "product": "demo", "sizes": [50000],
            "fees": { "eval": 49, "list": 99, "billing": "once" },
            "phases": [
                { "kind": "eval", "dd": 1000, "dd_ref": "eod", "target": 1500, "contracts": [[0, 5]] },
                { "kind": "funded", "dd": 1000, "dd_ref": "static", "contracts": [[0, 5]],
                  "payout": { "split": 0.9 } }
            ]
        }]
    })
}

fn load(doc: &Value) -> Result<FirmCatalog, String> {
    parse_firm_json(&doc.to_string(), "fixture").map_err(|e| e.to_string())
}

/// Loads the template after setting `path` (dotted, starting at the plan) to `value`.
fn with(path: &str, value: Value) -> Result<Vec<Plan>, String> {
    let mut doc = template();
    set(&mut doc["plans"][0], path, value);
    load(&doc).map(|c| c.plans)
}

fn set(node: &mut Value, path: &str, value: Value) {
    let mut cur = node;
    for key in path.split('.') {
        cur = match key.parse::<usize>() {
            Ok(i) => &mut cur[i],
            Err(_) => &mut cur[key],
        };
    }
    *cur = value;
}

fn one(path: &str, value: Value) -> Plan {
    let shown = value.to_string();
    let mut plans = with(path, value).unwrap_or_else(|e| panic!("{path} = {shown}: {e}"));
    assert_eq!(plans.len(), 1);
    plans.remove(0)
}

fn rejects(path: &str, value: Value) {
    let shown = value.to_string();
    let result = with(path, value);
    assert!(result.is_err(), "{path} = {shown} was accepted");
}

#[test]
fn a_fully_confirmed_template_is_complete() {
    let plan = &load(&template()).unwrap().plans[0];
    assert_eq!(
        (plan.id.as_str(), plan.complete, plan.assumed.as_str()),
        ("demo.50k", 1, "none")
    );
    assert_eq!((plan.max_accounts, plan.fees.eval), (3, 49.0));
    assert_eq!(plan.fees.effective_eval_price(true), 99.0);
    assert_eq!(plan.phases[0].sizing.allowed(0.0), 5.0);
}

/// With one size, `[[0, 5]]` could be read as a per-size list. It is always one ladder.
#[test]
fn ladders_do_not_depend_on_the_number_of_sizes() {
    let shared = json!([[0, 2], [1500, 3]]);
    let plan = one("phases.1.contracts", shared.clone());
    let sizing = &plan.phases[1].sizing;
    assert_eq!((sizing.allowed(0.0), sizing.allowed(1500.0)), (2.0, 3.0));
    // One ladder per size.
    let plan = one("phases.1.contracts", json!([[[0, 2], [1500, 3]]]));
    assert_eq!(plan.phases[1].sizing.allowed(1500.0), 3.0);

    // The same shared ladder with as many rows as sizes.
    let mut doc = template();
    doc["plans"][0]["sizes"] = json!([50000, 100000]);
    doc["plans"][0]["phases"][1]["contracts"] = shared;
    doc["plans"][0]["phases"][0]["contracts"] = json!([[[0, 5]], [[0, 10]]]);
    doc["plans"][0]["phases"][0]["dd"] = json!([1000, 2000]);
    let plans = load(&doc).unwrap().plans;
    for plan in &plans {
        assert_eq!(plan.phases[1].sizing.allowed(1500.0), 3.0);
    }
    assert_eq!(plans[1].phases[0].sizing.allowed(0.0), 10.0);
    assert_eq!(
        (plans[0].phases[0].floor.dd, plans[1].phases[0].floor.dd),
        (1000.0, 2000.0)
    );

    for bad in [
        json!([0, 5]),
        json!([[0]]),
        json!([[0, 1, 2]]),
        json!([]),
        json!([[]]),
        json!(5),
        json!([[1500, 3], [0, 2]]),
        json!([[0, "5"]]),
        Value::Null,
    ] {
        rejects("phases.1.contracts", bad);
    }
}

#[test]
fn split_tiers_are_never_read_as_full_payout() {
    let tiers = |plan: &Plan| {
        plan.phases[1]
            .pay
            .split_tiers
            .iter()
            .map(|t| (t.up_to, t.share))
            .collect::<Vec<_>>()
    };
    let plan = one("phases.1.payout.split", json!([[null, 0.9]]));
    assert_eq!(tiers(&plan), [(None, 0.9)]);
    let plan = one("phases.1.payout.split", json!([[10000, 1.0], [null, 0.9]]));
    assert_eq!(tiers(&plan), [(Some(10000.0), 1.0), (None, 0.9)]);
    let plan = one("phases.1.payout.split", json!([0.8]));
    assert_eq!((plan.phases[1].pay.split, tiers(&plan).len()), (0.8, 0));
    let plan = one("phases.1.payout.split", json!([[[5000, 0.7], [null, 0.8]]]));
    assert_eq!(tiers(&plan), [(Some(5000.0), 0.7), (None, 0.8)]);
    for bad in [
        json!(1.5),
        json!([0.8, 0.9]),
        json!([[10000, 1.0]]),
        json!([[null, 1.4]]),
        json!([[0.9]]),
        json!("90%"),
        Value::Null,
    ] {
        rejects("phases.1.payout.split", bad);
    }
}

#[test]
fn caps_can_vary_by_payout_number() {
    let caps = |v: Value| {
        one("phases.1.payout.max", v).phases[1]
            .pay
            .max
            .as_slice()
            .to_vec()
    };
    assert_eq!(caps(json!(1500)), [Some(1500.0)]);
    assert_eq!(caps(Value::Null), [None]);
    assert_eq!(caps(json!([1500])), [Some(1500.0)]);
    assert_eq!(
        caps(json!([[1500, 2000, null]])),
        [Some(1500.0), Some(2000.0), None]
    );
    rejects("phases.1.payout.max", json!([1500, 2000]));
    rejects("phases.1.payout.max", json!([[]]));
    rejects("phases.1.payout.max", json!([["a lot"]]));
}

/// Values and keys that could be mistaken for a different rule.
#[test]
fn unsupported_and_misspelled_rules_are_errors() {
    rejects("phases.0.cons_action", json!("cap"));
    rejects("phases.0.cons_base", json!("top3_vs_best"));
    rejects("phases.0.cons_ratio", json!(0.4));
    rejects("phases.0.dd_ref", json!("trailing"));
    rejects("phases.0.breach", json!("never"));
    rejects("phases.0.dll_action", json!(1));
    rejects("phases.0.dll", json!("1000"));
    rejects("phases.0.min_days", json!(2.5));
    rejects("phases.0.min_days", json!(-1));
    rejects("phases.0.consistency", json!(50));
    rejects("phases.0.dd", json!(-1000));
    rejects("phases.0.dd", Value::Null);
    rejects("phases.0.target", Value::Null);
    rejects("phases.0.payout", json!({ "split": 0.9 }));
    rejects("phases.0.max_dayz", json!(30));
    rejects("phases.1.payout.min_day", json!(5));
    rejects("phases.1.payout.cons_scope", json!("monthly"));
    rejects("phases.1.payout.frac", json!(2));
    rejects("phases.1.payout", Value::Null);
    rejects("fees.evaluation", json!(49));
    rejects("fees.billing", json!("weekly"));
    rejects("fees.eval", Value::Null);
    rejects("option", json!([]));
    rejects(
        "options",
        json!([{ "id": "a", "label": "a", "only_size": [50000], "set": {} }]),
    );
    rejects(
        "options",
        json!([{ "id": "a", "label": "a", "only_sizes": [1], "set": {} }]),
    );
    rejects(
        "options",
        json!([{ "id": "a", "label": "a", "set": { "phases.7.dd": 1 } }]),
    );
    rejects(
        "options",
        json!([{ "id": "a", "label": "a", "set": { "phases.0.ddd": 1 } }]),
    );
    for key in ["firm", "accounts", "plans", "captured"] {
        let mut doc = template();
        doc.as_object_mut().unwrap().remove(key);
        assert!(load(&doc).is_err(), "missing '{key}' was accepted");
    }
    let mut doc = template();
    let twin = doc["plans"][0].clone();
    doc["plans"].as_array_mut().unwrap().push(twin);
    assert!(load(&doc).is_err(), "duplicate plan ids were accepted");
}

/// Each `"?"` must be reported, whatever its type, and must make the plan incomplete.
#[test]
fn every_unconfirmed_value_is_recorded() {
    let unknown = [
        ("fees.eval", "fee.eval"),
        ("fees.list", "fee.list"),
        ("fees.coupon", "fee.coupon"),
        ("fees.billing", "fee.billing"),
        ("fees.reset", "fee.reset"),
        ("fees.activation", "fee.activation"),
        ("fees.funded_monthly", "fee.funded_monthly"),
        ("phases.0.dd_ref", "phase1.dd_ref"),
        ("phases.0.dd_gross", "phase1.dd_gross"),
        ("phases.0.floor_cap", "phase1.floor_cap"),
        ("phases.0.breach", "phase1.breach"),
        ("phases.0.dll", "phase1.dll"),
        ("phases.0.dll_action", "phase1.dll_action"),
        ("phases.0.target", "phase1.target"),
        ("phases.0.min_days", "phase1.min_days"),
        ("phases.0.max_days", "phase1.max_days"),
        ("phases.0.consistency", "phase1.consistency"),
        ("phases.0.cons_base", "phase1.cons_base"),
        ("phases.0.cons_action", "phase1.cons_action"),
        ("phases.0.win_days", "phase1.win_days"),
        ("phases.0.win_day_min", "phase1.win_day_min"),
        ("phases.0.day_profit_cap", "phase1.day_profit_cap"),
        ("phases.0.contracts", "phase1.contracts"),
        ("phases.0.micro_ratio", "phase1.micro_ratio"),
        ("phases.1.dd", "phase2.dd"),
        ("phases.1.payout.min_days", "phase2.payout.min_days"),
        ("phases.1.payout.win_days", "phase2.payout.win_days"),
        ("phases.1.payout.win_day_min", "phase2.payout.win_day_min"),
        ("phases.1.payout.consistency", "phase2.payout.consistency"),
        ("phases.1.payout.cons_scope", "phase2.payout.cons_scope"),
        ("phases.1.payout.buffer", "phase2.payout.buffer"),
        (
            "phases.1.payout.buffer_withdrawable",
            "phase2.payout.buffer_withdrawable",
        ),
        ("phases.1.payout.min_profit", "phase2.payout.min_profit"),
        ("phases.1.payout.frac", "phase2.payout.frac"),
        ("phases.1.payout.frac_base", "phase2.payout.frac_base"),
        ("phases.1.payout.min", "phase2.payout.min"),
        ("phases.1.payout.max", "phase2.payout.max"),
        ("phases.1.payout.split", "phase2.payout.split"),
        ("phases.1.payout.split_above", "phase2.payout.split_above"),
        ("phases.1.payout.cycle_days", "phase2.payout.cycle_days"),
        ("phases.1.payout.max_count", "phase2.payout.max_count"),
        ("phases.1.payout.floor_after", "phase2.payout.floor_after"),
        ("phases.1.payout.fee", "phase2.payout.fee"),
        ("phases.1.payout.fee_pct", "phase2.payout.fee_pct"),
        ("phases.1.payout.lifetime_cap", "phase2.payout.lifetime_cap"),
        ("phases.1.payout.monthly_cap", "phase2.payout.monthly_cap"),
        (
            "phases.1.payout.new_profit_share",
            "phase2.payout.new_profit_share",
        ),
        ("phases.1.payout.honor_prob", "phase2.payout.honor_prob"),
        ("phases.1.payout.denial_bans", "phase2.payout.denial_bans"),
    ];
    for (path, tag) in unknown {
        let plan = one(path, json!("?"));
        assert_eq!((plan.assumed.as_str(), plan.complete), (tag, 0), "{path}");
    }
    // An unknown target must not become a free pass: 6% of the $50,000 account is assumed.
    assert_eq!(
        one("phases.0.target", json!("?")).phases[0].gate.target,
        3_000.0
    );
    let schema = std::fs::read_to_string("schemas/firm.schema.json").unwrap();
    assert!(schema.contains("replaced by 6% of the account size"));
    // Funded accounts usually stop trailing at start + $100. Nothing is assumed for evaluations.
    assert!(schema.contains("replaced by 100 in a funded phase and by null in an evaluation"));
    let funded = one("phases.1.floor_cap", json!("?"));
    assert_eq!(funded.phases[1].floor.cap, Some(100.0));
    assert_eq!(funded.assumed, "phase2.floor_cap");
    let eval = one("phases.0.floor_cap", json!("?"));
    assert_eq!(eval.phases[0].floor.cap, None);
    assert_eq!(
        one("phases.1.floor_cap", Value::Null).phases[1].floor.cap,
        None
    );
    // Nor may an unknown price become a free account: the list price is $99. Without one the plan
    // says that its price is missing.
    assert_eq!(one("fees.eval", json!("?")).fees.eval, 99.0);
    let unpriced = one("fees", json!({ "eval": "?" }));
    assert_eq!(
        (unpriced.fees.eval, unpriced.assumed.as_str()),
        (0.0, "fee.eval")
    );
    // The first phase has no earlier drawdown to fall back on.
    rejects("phases.0.dd", json!("?"));
    let mut doc = template();
    doc["accounts"]["max_funded"] = json!("?");
    assert_eq!(load(&doc).unwrap().plans[0].assumed, "max_accounts");
}

/// A guess for a limit the firm does not state must not switch off terms that it does state.
#[test]
fn assumed_payout_limits_leave_the_known_terms_usable() {
    let pay = |min: Value, max: Value, above: Value| {
        let mut doc = template();
        let payout = &mut doc["plans"][0]["phases"][1]["payout"];
        payout["min"] = min;
        payout["max"] = max;
        payout["split_above"] = above;
        let pay = load(&doc).unwrap().plans[0].phases[1].pay.clone();
        (pay.min, pay.max.as_slice().to_vec())
    };
    let q = || json!("?");
    let above = |size: f64| json!({ "payout_size": size, "split": 0.95 });
    // Drawdown $1,000. The usual guesses are $500 and the size of the drawdown.
    assert_eq!(
        pay(q(), json!(1500), Value::Null),
        (500.0, vec![Some(1500.0)])
    );
    assert_eq!(
        pay(json!(250), q(), Value::Null),
        (250.0, vec![Some(1000.0)])
    );
    assert_eq!(pay(q(), q(), Value::Null), (500.0, vec![Some(1000.0)]));
    // A $300 cap and an unknown minimum. A $500 minimum would forbid every payout.
    assert_eq!(
        pay(q(), json!(300), Value::Null),
        (300.0, vec![Some(300.0)])
    );
    assert_eq!(
        pay(q(), json!([[300, 400, null]]), Value::Null),
        (300.0, vec![Some(300.0), Some(400.0), None])
    );
    // Payouts from $2,250 on earn a higher share, so the cap cannot be lower.
    assert_eq!(
        pay(json!(100), q(), above(2250.0)),
        (100.0, vec![Some(2250.0)])
    );
    assert_eq!(
        pay(json!(1200), q(), Value::Null),
        (1200.0, vec![Some(1200.0)])
    );
    // Stated values are never adjusted, even when they contradict each other.
    assert_eq!(
        pay(json!(500), json!(300), above(2250.0)),
        (500.0, vec![Some(300.0)])
    );
}

/// The coupon is part of the data: whatever the firm offers at the moment is what is simulated.
#[test]
fn coupons_come_with_the_firm_data() {
    // Elite Trader Funding, 1 Step: three sizes, billed monthly.
    let bills = |coupon: Value| -> Result<Vec<[f64; 3]>, String> {
        let mut doc = template();
        let plan = &mut doc["plans"][0];
        plan["sizes"] = json!([50000, 100000, 150000]);
        plan["fees"] = json!({ "eval": [207, 257, 347], "billing": "monthly", "coupon": coupon });
        let plans = load(&doc)?.plans;
        assert!(plans.iter().all(|p| p.complete == 1));
        Ok(plans
            .iter()
            .map(|p| [0, 1, 9].map(|bill| p.fees.eval_bill(bill)))
            .collect())
    };
    let flat = |a, b, c| vec![[a; 3], [b; 3], [c; 3]];
    let full = flat(207.0, 257.0, 347.0);
    assert_eq!(bills(Value::Null).unwrap(), full);
    assert_eq!(bills(json!("none")).unwrap(), full);
    // The template records a sale price of $49 and a full price of $99.
    assert_eq!(one("fees.coupon", Value::Null).fees.eval_bill(0), 49.0);
    assert_eq!(one("fees.coupon", json!("none")).fees.eval_bill(0), 99.0);
    // The same offer as a percentage for all sizes, or as the price of each size.
    let sale = flat(20.7, 25.7, 34.7);
    assert_eq!(bills(json!("90%")).unwrap(), sale);
    assert_eq!(bills(json!([20.7, 25.7, 34.7])).unwrap(), sale);
    assert_eq!(bills(json!(["90%", 25.7, "34.70"])).unwrap(), sale);
    // Another offer next month changes the data and nothing else.
    assert_eq!(bills(json!("75%")).unwrap(), flat(51.75, 64.25, 86.75));
    // Renewals: the first month only, a shrinking discount, and one size without a coupon.
    assert_eq!(
        bills(json!("90%,0%")).unwrap(),
        [
            [20.7, 207.0, 207.0],
            [25.7, 257.0, 257.0],
            [34.7, 347.0, 347.0]
        ]
    );
    assert_eq!(
        bills(json!(["90%,80%,70%", null, "34.70,69.40,104.10"])).unwrap(),
        [[20.7, 41.4, 62.1], [257.0; 3], [34.7, 69.4, 104.1]]
    );
    for bad in [
        json!(0.9),
        json!(-5),
        json!("90 percent"),
        json!("101%"),
        json!(""),
        json!(true),
        json!([["90%", "80%"], "90%", "90%"]),
        json!(["90%", "80%"]),
    ] {
        assert!(bills(bad.clone()).is_err(), "{bad} was accepted");
    }
}

/// A plan without a separate list price has one price. Replacing it must also replace the price
/// that a coupon starts from.
#[test]
fn a_replaced_price_is_the_price_that_counts() {
    let mut doc = template();
    doc["plans"][0]["fees"] = json!({ "eval": 99, "coupon": "50%" });
    let plan = load(&doc).unwrap().plans[0].clone();
    assert_eq!((plan.fees.list, plan.fees.eval_bill(0)), (None, 49.5));
    let text = Plan::parse(&plan.to_plan_text(), "text").unwrap();
    assert_eq!(text, plan);
    for mut plan in [plan, text] {
        for (price, half) in [("49", 24.5), ("149", 74.5)] {
            plan.set_rule("fee.eval", price).unwrap();
            plan.set_rule("fee.coupon", "50%").unwrap();
            assert_eq!(plan.fees.eval_bill(0), half);
            plan.set_rule("fee.coupon", "none").unwrap();
            assert_eq!(plan.fees.eval_bill(0), 2.0 * half);
        }
    }
    // An unconfirmed list price is reported and leaves the recorded price.
    let plan = one("fees", json!({ "eval": 49, "list": "?" }));
    assert_eq!((plan.fees.list, plan.assumed.as_str()), (None, "fee.list"));
}

/// An add-on that changes the price must not be sold at the coupon price of the plain account.
#[test]
fn options_do_not_inherit_a_fixed_coupon_price() {
    let price = |coupon: Value, set: Value| -> Result<f64, String> {
        let mut doc = template();
        let plan = &mut doc["plans"][0];
        plan["fees"] = json!({ "eval": 100, "coupon": coupon });
        plan["options"] = json!([{ "id": "addon", "label": "add-on", "set": set }]);
        Ok(load(&doc)?.plans[1].fees.eval_bill(0))
    };
    let dearer = json!({ "fees.eval": 150 });
    assert_eq!(price(json!("40%"), dearer.clone()).unwrap(), 90.0);
    let err = price(json!(60), dearer).unwrap_err();
    assert!(err.contains("needs its own fees.coupon"), "{err}");
    let both = json!({ "fees.eval": 150, "fees.coupon": 95 });
    assert_eq!(price(json!(60), both).unwrap(), 95.0);
    // The same for one size of a price list.
    let sized = |set: Value| -> Result<f64, String> {
        let mut doc = template();
        let plan = &mut doc["plans"][0];
        plan["sizes"] = json!([50000, 100000]);
        plan["fees"] = json!({ "eval": [100, 200], "coupon": [34.70, 69.40] });
        plan["options"] =
            json!([{ "id": "addon", "label": "add-on", "only_sizes": [50000], "set": set }]);
        Ok(load(&doc)?.plans[2].fees.eval_bill(0))
    };
    let err = sized(json!({ "fees.eval.0": 150 })).unwrap_err();
    assert!(err.contains("needs its own fees.coupon"), "{err}");
    let own = json!({ "fees.eval": [150, 250], "fees.coupon.0": 50 });
    assert_eq!(sized(own).unwrap(), 50.0);
    let own = json!({ "fees.eval.0": 150, "fees.coupon.0": 50 });
    assert_eq!(sized(own).unwrap(), 50.0);
    // A change to another size does not concern this one.
    assert_eq!(sized(json!({ "fees.eval.1": 250 })).unwrap(), 34.7);
    // An option about something else keeps the coupon, and an option can bring its own.
    assert_eq!(
        price(json!(60), json!({ "phases.0.dll": 500 })).unwrap(),
        60.0
    );
    assert_eq!(
        price(Value::Null, json!({ "fees.coupon": "50%" })).unwrap(),
        50.0
    );
}

#[test]
fn special_consistency_is_an_assumption() {
    let mut doc = template();
    let ev = &mut doc["plans"][0]["phases"][0];
    ev["consistency"] = json!("special");
    ev["cons_base"] = json!("top3_vs_best");
    ev["cons_ratio"] = json!(0.4);
    let plan = &load(&doc).unwrap().plans[0];
    assert_eq!(plan.complete, 0);
    assert!(
        plan.assumed.starts_with("phase1.consistency(special"),
        "{}",
        plan.assumed
    );
    let gate = &plan.phases[0].gate;
    assert_eq!((gate.consistency, gate.cons_base), (0.5, ConsBase::Total));
}

#[test]
fn known_rules_arrive_unchanged() {
    let mut doc = template();
    let ev = &mut doc["plans"][0]["phases"][0];
    ev["consistency"] = json!(0.4);
    ev["cons_base"] = json!("target");
    ev["cons_action"] = json!("fail");
    ev["max_days"] = json!(30);
    ev["floor_cap"] = json!(100);
    doc["plans"][0]["fees"]["reset"] = json!("eval");
    doc["plans"][0]["fees"]["billing"] = json!("monthly");
    doc["plans"][0]["phases"][1]["payout"]["split_above"] =
        json!({ "profit_level": 4000, "payout_size": null, "split": 0.8 });
    let plan = &load(&doc).unwrap().plans[0];
    let gate = &plan.phases[0].gate;
    assert_eq!(
        (gate.consistency, gate.cons_base, gate.cons_action),
        (0.4, ConsBase::Target, ConsAction::Fail)
    );
    assert_eq!((gate.max_days, plan.phases[0].floor.cap), (30, Some(100.0)));
    assert_eq!(
        (plan.fees.reset, plan.fees.billing),
        (49.0, Billing::Monthly)
    );
    let pay = &plan.phases[1].pay;
    assert_eq!(
        (pay.split_above_level, pay.split_above_size, pay.split_above),
        (4000.0, 0.0, 0.8)
    );
    assert_eq!(plan.complete, 1);
    for bad in [
        json!({ "split": 0.8 }),
        json!({ "profit_level": 1, "payout_size": 1, "split": 0.8 }),
        json!({ "profit_level": 1 }),
        json!(0.8),
        // Zero means "no such rule" in a plan file, so it would switch the split off.
        json!({ "profit_level": 0, "split": 0.8 }),
        json!({ "payout_size": 0, "split": 0.8 }),
        json!({ "payout_size": -1, "split": 0.8 }),
    ] {
        rejects("phases.1.payout.split_above", bad);
    }
    // Only one of two schedules could be used.
    let mut doc = template();
    let payout = &mut doc["plans"][0]["phases"][1]["payout"];
    payout["split"] = json!([[1000, 1.0], [null, 0.9]]);
    payout["split_above"] = json!({ "payout_size": 500, "split": 0.8 });
    let err = load(&doc).unwrap_err();
    assert!(err.contains("exclude each other"), "{err}");
}

/// Whether a firm pays is a property of the firm, so it is written once at the top of the file. A
/// plan, a size or an option can still differ.
#[test]
fn honor_probabilities_come_from_the_firm_or_the_plan() {
    let load_with = |firm: Value, plan: Value| {
        let mut doc = template();
        doc["payout"] = firm;
        doc["plans"][0]["sizes"] = json!([25000, 50000]);
        for (key, value) in plan.as_object().unwrap() {
            doc["plans"][0]["phases"][1]["payout"][key] = value.clone();
        }
        load(&doc).map(|firm| {
            let pay = |p: &Plan| {
                let pay = &p.phases[1].pay;
                (pay.honor_prob, pay.denial_bans, p.assumed.clone())
            };
            [pay(&firm.plans[0]), pay(&firm.plans[1])]
        })
    };
    let same = |h: f64, bans: bool, assumed: &str| [(); 2].map(|()| (h, bans, assumed.to_string()));
    let of = |firm: Value, plan: Value| load_with(firm, plan).unwrap();
    let firm = json!({ "honor_prob": 0.9, "denial_bans": true });
    assert_eq!(of(Value::Null, json!({})), same(1.0, false, "none"));
    assert_eq!(of(firm.clone(), json!({})), same(0.9, true, "none"));
    assert_eq!(
        of(firm.clone(), json!({ "denial_bans": false })),
        same(0.9, false, "none")
    );
    assert_eq!(
        of(firm, json!({ "honor_prob": [0.5, null] })),
        [(0.5, true, "none".into()), (0.9, true, "none".into())]
    );
    assert_eq!(
        of(json!({ "honor_prob": "?" }), json!({})),
        same(1.0, false, "phase2.payout.honor_prob")
    );
    assert_eq!(
        of(json!({ "honor_prob": "?" }), json!({ "honor_prob": 0.7 })),
        same(0.7, false, "none")
    );
    let schema = include_str!("../schemas/firm.schema.json");
    let schema: Value = serde_json::from_str(schema).unwrap();
    for (bad, reason) in [
        (json!({ "honor_prob": 1.5 }), "between 0 and 1"),
        (json!({ "honor_prob": "90%" }), "between 0 and 1"),
        (json!({ "denial_bans": 1 }), "true or false"),
        (json!({ "honour_prob": 0.9 }), "unknown key 'honour_prob'"),
        (json!(0.9), "must be an object"),
    ] {
        let err = load_with(bad.clone(), json!({})).unwrap_err();
        assert!(err.contains(reason), "{bad}: {err}");
        let mut doc = template();
        doc["payout"] = bad;
        assert!(!schema_allows(&schema, &schema, &doc), "{doc}");
    }
    let mut doc = template();
    doc["payout"] = json!({ "honor_prob": 0.9, "denial_bans": true });
    assert!(schema_allows(&schema, &schema, &doc));
}

#[test]
fn options_override_only_their_sizes() {
    let mut doc = template();
    let plan = &mut doc["plans"][0];
    plan["sizes"] = json!([25000, 50000]);
    plan["options"] = json!([
        { "id": "dll", "label": "limit", "only_sizes": [50000], "set": { "phases.0.dll": 750 } }
    ]);
    let plans = load(&doc).unwrap().plans;
    let dll: Vec<_> = plans
        .iter()
        .map(|p| (p.id.as_str(), p.phases[0].daily.dll))
        .collect();
    assert_eq!(
        dll,
        [
            ("demo.25k", 0.0),
            ("demo.50k", 0.0),
            ("demo.50k.dll", 750.0)
        ]
    );
}

/// The JSON schema and the loader must know the same keys.
#[test]
fn schema_and_loader_agree_on_keys() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/schemas/firm.schema.json");
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let keys = |def: &str| -> HashSet<String> {
        schema["$defs"][def]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    for (def, prefix) in [
        ("fees", "fees"),
        ("phase", "phases.0"),
        ("payout", "phases.1.payout"),
    ] {
        for key in keys(def) {
            // The value may be unsuitable, but the key itself must be known.
            let err = with(&format!("{prefix}.{key}"), json!({ "x": 1 })).unwrap_err();
            assert!(
                !err.contains(&format!("{key} is not a known rule")),
                "{prefix}: {err}"
            );
        }
        let err = with(&format!("{prefix}.bogus"), json!(1)).unwrap_err();
        assert!(err.contains("is not a known rule"), "{err}");
    }
    let known: HashSet<String> = keys("payout");
    for key in [
        "split",
        "monthly_cap",
        "new_profit_share",
        "cons_scope",
        "honor_prob",
        "denial_bans",
    ] {
        assert!(known.contains(key), "schema lacks payout.{key}");
    }
}

#[test]
fn bundled_example_catalog_loads() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/data/example_firm.json"
    );
    let catalog = load_firm_json(path).unwrap();
    let ids: Vec<_> = catalog.plans.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "example.combine.50k",
            "example.combine.100k",
            "example.combine.50k.dll",
            "example.combine.100k.dll"
        ]
    );
    assert!(catalog.plans.iter().all(|p| p.complete == 1));
}

// ---------------------------------------------------------------------------------------
// Real data
// ---------------------------------------------------------------------------------------

/// The directory in the environment variable `name`. A wrong path fails later, when it is read.
fn data_dir(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os(name).map(PathBuf::from);
    if dir.is_none() {
        eprintln!("SKIPPED: {name} is not set, the real plans were not checked");
    }
    dir
}

fn real_plans() -> Option<HashMap<String, Plan>> {
    let dir = data_dir("PROPFIRM_FIRMS_DIR")?;
    let catalogs = load_firms_dir(dir).expect("every firm file loads");
    assert!(
        !catalogs.is_empty(),
        "the catalog directory has no firm files"
    );
    for catalog in &catalogs {
        assert!(!catalog.plans.is_empty(), "{} has no plans", catalog.firm);
    }
    let mut plans = HashMap::new();
    for plan in catalogs.into_iter().flat_map(|c| c.plans) {
        let previous = plans.insert(plan.id.clone(), plan);
        assert!(previous.is_none(), "duplicate plan id");
    }
    Some(plans)
}

#[test]
fn real_catalogs_expand_and_round_trip() {
    let Some(plans) = real_plans() else { return };
    for (id, plan) in &plans {
        let json = serde_json::to_string(plan).unwrap();
        assert_eq!(
            &serde_json::from_str::<Plan>(&json).unwrap(),
            plan,
            "JSON {id}"
        );
        let text = plan.to_plan_text();
        assert_eq!(&Plan::parse(&text, id).unwrap(), plan, ".plan text {id}");
        assert_eq!(
            plan.complete == 1,
            plan.assumed == "none",
            "{id}: {}",
            plan.assumed
        );
        for phase in plan.phases.iter().filter(|p| p.is_eval()) {
            assert!(
                phase.gate.target > 0.0,
                "{id} would pass without any profit"
            );
        }
    }
}

/// Compares with `.plan` files that another program made from the same firm files. They are in the
/// directory `PROPFIRM_PLANS_DIR`.
#[test]
fn real_catalogs_match_exported_plan_files() {
    let Some(exported) = data_dir("PROPFIRM_PLANS_DIR") else {
        return;
    };
    let plans = real_plans().expect("PROPFIRM_PLANS_DIR needs PROPFIRM_FIRMS_DIR as well");
    let mut checked = 0;
    for entry in std::fs::read_dir(exported).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("plan") {
            continue;
        }
        let mut reference = Plan::load(&path).unwrap();
        let ours = &plans[&reference.id];
        // The other program may fill in unconfirmed values differently: `buffer_withdrawable` as
        // true, a target or price as 0, and a floor stop as "never". It may also record fewer
        // assumptions. Nothing else may differ.
        for (a, b) in ours.phases.iter().zip(&mut reference.phases) {
            if !a.pay.buffer_withdrawable && ours.assumed.contains("buffer_withdrawable") {
                b.pay.buffer_withdrawable = false;
            }
            if b.is_funded() && b.floor.cap.is_none() && ours.assumed.contains("floor_cap") {
                b.floor.cap = a.floor.cap;
            }
            if b.is_eval() && b.gate.target == 0.0 && ours.assumed.contains("target") {
                b.gate.target = a.gate.target;
            }
        }
        if reference.fees.eval == 0.0 && ours.assumed.contains("fee.eval") {
            reference.fees.eval = ours.fees.eval;
        }
        let listed = |p: &Plan| -> HashSet<String> {
            p.assumed
                .split(';')
                .filter(|s| *s != "none" && !s.starts_with("(+"))
                .map(str::to_string)
                .collect()
        };
        if !ours.assumed.contains("(+") {
            let missing: Vec<_> = listed(&reference)
                .difference(&listed(ours))
                .cloned()
                .collect();
            assert!(
                missing.is_empty(),
                "{}: lost assumptions {missing:?}",
                ours.id
            );
        }
        reference.assumed.clone_from(&ours.assumed);
        reference.complete = ours.complete;
        assert_eq!(ours, &reference, "{}", ours.id);
        checked += 1;
    }
    assert_eq!(checked, plans.len(), "every exported plan is compared");
}

/// No contract is impossible: with a suitable steady daily profit every evaluation is passed and
/// every funded account is paid, and one very large day does not end the hopes of a trader whose
/// firm says "keep trading".
///
/// Engines that misread a rule in the same way agree with each other. This test only looks at the
/// outcome, so it can notice that.
#[test]
fn every_real_plan_can_be_passed_and_paid() {
    let Some(plans) = real_plans() else { return };
    let run = |phases: &[&Phase], days: Vec<f64>| {
        let mut phases: Vec<Phase> = phases.iter().map(|&p| p.clone()).collect();
        for phase in &mut phases {
            phase.sizing.rows = vec![ScalingRow {
                profit: 0.0,
                minis: 1.0,
            }];
        }
        let plan = Plan {
            phases,
            ..Default::default()
        };
        let days: Vec<_> = days.iter().map(f64::to_string).collect();
        let s = StrategyConfig::parse(
            &format!(
                "model = script\ntick_value = 1\nscript = {}",
                days.join(",")
            ),
            "steady",
        )
        .unwrap();
        let o = SimOptions {
            paths: 1,
            seed: 1,
            max_days: 500,
            threads: 1,
            ..Default::default()
        };
        simulate(&plan, &s, o).results
    };
    let amounts = [
        25.0, 60.0, 100.0, 150.0, 201.0, 251.0, 301.0, 401.0, 501.0, 700.0, 1_000.0, 1_500.0,
        2_500.0,
    ];
    let mut problems = Vec::new();
    for (id, plan) in &plans {
        let funded = plan.phases.last().unwrap();
        if !amounts
            .iter()
            .any(|&g| run(&[funded], vec![g; 500]).mean_payouts > 0.0)
        {
            problems.push(format!("{id}: no steady profit is ever paid"));
        }
        for (i, ev) in plan.phases.iter().enumerate().filter(|(_, p)| p.is_eval()) {
            let gate = &ev.gate;
            if !amounts
                .iter()
                .any(|&g| run(&[ev, funded], vec![g; 500]).pass_rate == 1.0)
            {
                problems.push(format!("{id} phase {}: no steady profit passes", i + 1));
            }
            if gate.consistency > 0.0 && gate.cons_action == ConsAction::Extend {
                let mut open_ended = ev.clone();
                open_ended.gate.max_days = 0;
                let mut days = vec![(0.5 * gate.consistency * gate.target).max(250.0); 500];
                days[0] = 0.5 * (gate.consistency * gate.target + gate.target);
                if run(&[&open_ended, funded], days).pass_rate == 0.0 {
                    problems.push(format!("{id} phase {}: one large day is fatal", i + 1));
                }
            }
        }
    }
    problems.sort();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The fast and the generic engine must agree on every real contract.
#[test]
fn engines_agree_on_every_real_plan() {
    let Some(plans) = real_plans() else { return };
    let paths = if cfg!(debug_assertions) { 500 } else { 4_000 };
    let strategies = [
        "tick_value = 5\nstop_ticks = 100\ntarget_ticks = 100\nstep_ticks = 50\ntrades_per_day = 3",
        "tick_value = 5\nstop_ticks = 160\ntarget_ticks = 80\nstep_ticks = 16\nedge_ticks = 4\n\
         cost_rt = 3\nslip_ticks = 1\ntrades_per_day = 2\ncontracts = 1.5\ndaily_profit_stop = 750",
        "model = session\ntick_value = 5\nsteps = 6\nhours = 2\nvol_ticks_per_sqrt_hour = 150\n\
         stop_ticks = 160\ncost_rt = 4",
    ]
    .map(|text| StrategyConfig::parse(text, "test").unwrap());
    let mut ids: Vec<_> = plans.keys().collect();
    ids.sort();
    let (mut sum, mut count) = (0.0, 0.0);
    for (i, id) in ids.into_iter().enumerate() {
        let s = &strategies[i % strategies.len()];
        let o = SimOptions {
            paths,
            seed: i as i64,
            max_days: 120,
            threads: 0,
            ..Default::default()
        };
        let a = simulate(&plans[id], s, o).results;
        let b = propfirm_simulator::simulate_generic(
            &plans[id],
            s,
            SimOptions {
                seed: o.seed + 1_000,
                ..o
            },
        )
        .results;
        for (what, x, y, se) in [
            ("pass", a.pass_rate, b.pass_rate, a.pass_se.hypot(b.pass_se)),
            ("ev", a.ev, b.ev, a.ev_se.hypot(b.ev_se)),
        ] {
            let z = if se > 0.0 { (x - y) / se } else { x - y };
            assert!(z.abs() < 5.5, "{id} {what}: {x} vs {y} (z {z:.1})");
            if what == "pass" && a.pass_rate.min(b.pass_rate) * paths as f64 > 20.0 {
                sum += z * z;
                count += 1.0;
            }
        }
    }
    // Small deviations everywhere would add up here.
    let joint = (sum - count) / (2.0f64 * count).sqrt();
    assert!(
        count > 100.0 && joint < 5.0,
        "mean z^2 {:.2} over {count} plans",
        sum / count
    );
}

/// Checks a value against the parts of JSON Schema that `firm.schema.json` uses. The test below
/// only varies numbers, so rules about the text of a string count as satisfied.
fn schema_allows(root: &Value, schema: &Value, value: &Value) -> bool {
    let allows = |schema: &Value, value: &Value| schema_allows(root, schema, value);
    let any = |list: &Value| {
        let list = list.as_array().unwrap();
        list.iter().filter(|s| allows(s, value)).count()
    };
    let has_type = |name: &str| match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|v| v.fract() == 0.0),
        "array" => value.is_array(),
        "object" => value.is_object(),
        other => panic!("unknown type {other}"),
    };
    let number = |test: &dyn Fn(f64) -> bool| value.as_f64().is_none_or(test);
    let (items, fields) = (value.as_array(), value.as_object());
    let Some(rules) = schema.as_object() else {
        return schema.as_bool().unwrap();
    };
    rules.iter().all(|(key, rule)| match key.as_str() {
        "$ref" => {
            let path = rule.as_str().unwrap().trim_start_matches('#');
            allows(root.pointer(path).unwrap(), value)
        }
        "type" => match rule.as_str() {
            Some(name) => has_type(name),
            None => (rule.as_array().unwrap().iter()).any(|n| has_type(n.as_str().unwrap())),
        },
        "enum" => rule.as_array().unwrap().contains(value),
        "const" => rule == value,
        "minimum" => number(&|v| v >= rule.as_f64().unwrap()),
        "maximum" => number(&|v| v <= rule.as_f64().unwrap()),
        "exclusiveMinimum" => number(&|v| v > rule.as_f64().unwrap()),
        "minItems" => items.is_none_or(|i| i.len() as u64 >= rule.as_u64().unwrap()),
        "maxItems" => items.is_none_or(|i| i.len() as u64 <= rule.as_u64().unwrap()),
        "items" => items.is_none_or(|i| i.iter().all(|v| allows(rule, v))),
        "prefixItems" => items.is_none_or(|i| {
            (i.iter().zip(rule.as_array().unwrap())).all(|(v, schema)| allows(schema, v))
        }),
        "anyOf" => any(rule) > 0,
        "oneOf" => any(rule) == 1,
        "if" => {
            let branch = if allows(rule, value) { "then" } else { "else" };
            rules.get(branch).is_none_or(|s| allows(s, value))
        }
        "required" => fields.is_none_or(|f| {
            (rule.as_array().unwrap().iter()).all(|k| f.contains_key(k.as_str().unwrap()))
        }),
        "properties" => fields.is_none_or(|f| {
            (rule.as_object().unwrap().iter()).all(|(k, s)| f.get(k).is_none_or(|v| allows(s, v)))
        }),
        "additionalProperties" => fields.is_none_or(|f| {
            let known = schema["properties"].as_object();
            (f.iter()).all(|(k, v)| known.is_some_and(|p| p.contains_key(k)) || allows(rule, v))
        }),
        "then" | "else" | "description" | "title" | "$schema" | "$id" | "$defs" | "pattern"
        | "format" | "minLength" | "uniqueItems" => true,
        other => panic!("the test does not know the schema keyword {other}"),
    })
}

/// Whoever collects firm data checks it against the schema. A value that the schema allows must
/// load, and one that it forbids must not turn into a contract without a word.
#[test]
fn the_schema_and_the_program_accept_the_same_numbers() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/schemas/firm.schema.json");
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let base = template();
    assert!(schema_allows(&schema, &schema, &base) && load(&base).is_ok());
    let mut values: Vec<Value> = [-1.0, 0.0, 0.5, 1.0, 1.5, 50.0]
        .iter()
        .flat_map(|v| [json!(v), json!([v])])
        .collect();
    values.extend([
        json!([[0, -1]]),
        json!([[0, 0]]),
        json!([[0, 5], [1000, 10]]),
        json!([[0, 1.0], [null, 0.9]]),
        json!([[-5, 1.0], [null, 0.9]]),
        json!([[100, 1.0], [null, 1.9]]),
        json!([[100, 1.0], [null, 0.9]]),
    ]);
    // These describe ladders and tiers. For another rule each row would be one more size.
    let rows = |value: &Value| value.pointer("/0/1").is_some();
    for key in ["profit_level", "payout_size"] {
        for (at, split) in [
            (-1.0, 0.9),
            (0.0, 0.9),
            (0.5, 0.9),
            (50.0, 1.9),
            (50.0, 1.0),
        ] {
            values.push(json!({ key: at, "split": split }));
        }
    }
    let (mut wrong, mut seen) = (Vec::new(), [0usize; 2]);
    for (section, at) in [
        ("fees", "/plans/0/fees"),
        ("phase", "/plans/0/phases/0"),
        ("phase", "/plans/0/phases/1"),
        ("payout", "/plans/0/phases/1/payout"),
    ] {
        for rule in schema["$defs"][section]["properties"]
            .as_object()
            .unwrap()
            .keys()
        {
            // Only recorded, and only next to a "special" consistency rule.
            if rule == "cons_ratio" {
                continue;
            }
            for value in &values {
                if rows(value) && !matches!(rule.as_str(), "split" | "contracts") {
                    continue;
                }
                let mut doc = base.clone();
                doc.pointer_mut(at).unwrap()[rule] = value.clone();
                let allowed = schema_allows(&schema, &schema, &doc);
                // An open last tier is needed as well, which a schema cannot say.
                let open_end = rule != "split"
                    || (value.as_array().and_then(|t| t.last()))
                        .is_none_or(|tier| tier.get(0).is_none_or(Value::is_null));
                let loads = load(&doc);
                seen[usize::from(allowed)] += 1;
                if loads.is_ok() != (allowed && open_end) {
                    let err = loads.err().unwrap_or_default();
                    wrong.push(format!("{at}/{rule} = {value}: schema {allowed}, {err}"));
                }
            }
        }
    }
    assert!(seen[0] > 100 && seen[1] > 100, "{seen:?}");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
