//! The command `inspect-rules`, and the notes about prices that `run` prints as well.

use std::fmt::Write;

use propfirm_simulator::{Billing, Coupon, PayoutRule, Plan};

use crate::{NAME, Output, plans, take_json_flag, to_json};

/// `inspect-rules`
pub fn inspect_rules(args: &[String]) -> Result<Output, String> {
    let (args, as_json) = take_json_flag(args);
    let Some((spec, options)) = args.split_first() else {
        return Err("inspect-rules needs a plan, see --help".to_string());
    };
    let mut rules = Vec::new();
    for arg in options {
        let (key, value) = arg.split_once('=').unwrap_or((arg, ""));
        match plans::as_rule(key, value) {
            Some(rule) => rules.push(rule),
            None => return Err(plans::unknown_option(key, value)),
        }
    }
    let plan = plans::load_with_rules(spec, &rules)?;
    warn_about_missing_price(&plan);
    if as_json {
        return Ok(to_json(&plan)?.into());
    }
    Ok(describe(&plan).into())
}

/// What the evaluation costs with the coupon of the plan, bill by bill.
pub fn coupon_line(plan: &Plan) -> Option<String> {
    let fees = &plan.fees;
    fees.coupon.as_ref()?;
    let monthly = fees.billing == Billing::Monthly && plan.has_eval_phase();
    let bill = |n: usize| format!("${:.2}", fees.eval_bill(n));
    let price = if monthly {
        let last = fees.eval_bills_before_last();
        let mut text: String = (0..last).map(|n| format!("{}, ", bill(n))).collect();
        if last > 0 {
            text.push_str("then ");
        }
        format!("{text}{} every month", bill(last))
    } else {
        format!("{} once", bill(0))
    };
    let full = fees.full_price();
    let doubt = if fees.eval_bill(0) > full {
        " (more than the full price)"
    } else if plans::is_assumed(plan, "fee.list") || fees.list.is_some_and(|l| l < fees.eval) {
        " (the full price is not certain: set fee.list)"
    } else {
        ""
    };
    if fees.coupon == Some(Coupon::none()) {
        return Some(format!("without coupon: evaluation {price}{doubt}"));
    }
    Some(format!(
        "with coupon: evaluation {price} instead of ${full:.2}{doubt}"
    ))
}

/// Warns about a price that is left out of the result.
pub fn warn_about_missing_price(plan: &Plan) {
    if plans::price_is_unknown(plan) {
        eprintln!(
            "{NAME}: warning: the price of {} is not known and left out of the result; set it with fee.eval=<price>",
            plan.id
        );
    }
}

/// All rules of a plan as text.
fn describe(plan: &Plan) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "Plan: {} (firm: {}, size: ${:.0})",
        plan.id, plan.firm, plan.size
    );
    let _ = writeln!(
        text,
        "  Complete: {}  Assumed: {}  Max funded accounts: {}",
        plan.complete, plan.assumed, plan.max_accounts
    );
    let _ = writeln!(
        text,
        "  Fees: eval=${:.2} ({})  list={}  reset=${:.2}  activation=${:.2}  funded_monthly=${:.2}",
        plan.fees.eval,
        plan.fees.billing.as_str(),
        plan.fees
            .list
            .map_or_else(|| "same".to_string(), |v| format!("${v:.2}")),
        plan.fees.reset,
        plan.fees.activation,
        plan.fees.funded_monthly
    );
    if let Some(line) = coupon_line(plan) {
        let _ = writeln!(text, "  {line}");
    }
    for (idx, ph) in plan.phases.iter().enumerate() {
        let _ = writeln!(text, "  [phase{}] kind={}", idx + 1, ph.kind.as_str());
        let _ = writeln!(
            text,
            "    floor: dd=${:.2} ref={} gross={} cap={} breach={}",
            ph.floor.dd,
            ph.floor.ref_kind.as_str(),
            ph.floor.gross,
            ph.floor
                .cap
                .map_or_else(|| "none".to_string(), |c| format!("${c:.2}")),
            ph.floor.breach.as_str()
        );
        let _ = writeln!(
            text,
            "    daily: dll=${:.2} ({})  day_profit_cap=${:.2}",
            ph.daily.dll,
            ph.daily.action.as_str(),
            ph.daily.day_profit_cap
        );
        let ladder: Vec<String> = ph
            .sizing
            .rows
            .iter()
            .map(|row| format!("{}:{}", row.profit, row.minis))
            .collect();
        let _ = writeln!(
            text,
            "    size:  contracts={} micro_ratio={}",
            ladder.join(","),
            ph.sizing.micro_ratio
        );
        if ph.is_eval() {
            let _ = writeln!(
                text,
                "    eval:  target=${:.2} min_days={} max_days={} cons={} ({}/{}) win_days={} (>=${:.2})",
                ph.gate.target,
                ph.gate.min_days,
                ph.gate.max_days,
                ph.gate.consistency,
                ph.gate.cons_base.as_str(),
                ph.gate.cons_action.as_str(),
                ph.gate.win_days,
                ph.gate.win_day_min
            );
        } else if ph.is_personal() {
            let _ = writeln!(
                text,
                "    payout: none, the final balance belongs to the trader"
            );
        } else {
            let _ = writeln!(
                text,
                "    payout: min_days={} win_days={} (>={:.0}) cons={:?} ({}) buf=${:.2} (wd={}) frac={} ({}) min=${:.2} max={:?} split={} floor_after={:?} fee=${:.2} max_count={}",
                ph.pay.min_days,
                ph.pay.win_days,
                ph.pay.win_day_min,
                ph.pay.consistency.as_slice(),
                ph.pay.cons_scope.as_str(),
                ph.pay.buffer,
                ph.pay.buffer_withdrawable,
                ph.pay.frac,
                ph.pay.frac_base.as_str(),
                ph.pay.min,
                ph.pay.max.as_slice(),
                ph.pay.split,
                ph.pay.floor_after,
                ph.pay.fee,
                ph.pay.max_count
            );
            describe_optional_payout_rules(&mut text, &ph.pay);
        }
    }
    text
}

/// Payout rules most plans do not use, shown only when they are active.
fn describe_optional_payout_rules(text: &mut String, pay: &PayoutRule) {
    let mut rules = Vec::new();
    if pay.min_profit.as_slice().iter().any(|&v| v > 0.0) {
        rules.push(format!("min_profit={:?}", pay.min_profit.as_slice()));
    }
    for tier in &pay.split_tiers {
        let up_to = tier
            .up_to
            .map_or_else(|| "any".to_string(), |level| format!("${level}"));
        rules.push(format!("split_tier={}(up to {up_to})", tier.share));
    }
    if pay.split_above_level > 0.0 || pay.split_above_size > 0.0 {
        rules.push(format!(
            "split_above={} (level=${} size=${})",
            pay.split_above, pay.split_above_level, pay.split_above_size
        ));
    }
    for (name, value) in [
        ("cycle_days", pay.cycle_days),
        ("fee_pct", pay.fee_pct),
        ("lifetime_cap", pay.lifetime_cap),
        ("monthly_cap", pay.monthly_cap),
        ("new_profit_share", pay.new_profit_share),
    ] {
        if value > 0.0 {
            rules.push(format!("{name}={value}"));
        }
    }
    if pay.honor_prob < 1.0 || pay.denial_bans {
        rules.push(format!(
            "honor_prob={} denial_bans={}",
            pay.honor_prob, pay.denial_bans
        ));
    }
    if !rules.is_empty() {
        let _ = writeln!(text, "            {}", rules.join(" "));
    }
}
