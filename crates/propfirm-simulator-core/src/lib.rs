//! # `propfirm-simulator-core`
//!
//! The rules of prop-firm contracts as a deterministic state machine. This crate draws no random
//! numbers and knows no price model: it decides what a sequence of price moves does to an
//! account.
//!
//! ## Modules
//! One module per rule group. Each has a rule struct, the `KEYS` it owns in a `.plan` file, `set`
//! (reads one key), `validate` (checks the values) and the functions that apply the rule.
//!
//! - [`ddfloor`]: the drawdown floor (static, trailing at the close, trailing on open profit)
//! - [`daily`]: daily loss limit and daily profit cap
//! - [`sizing`]: contract limits by profit, micro contracts, product limits
//! - [`evalgate`]: when an evaluation is passed, failed or out of time
//! - [`payout`]: when a payout is possible, how large it is, and what the trader gets
//! - [`fees`]: evaluation bills with their coupon, activation, monthly fees
//!
//! These put the rules together:
//!
//! - [`plan`]: one contract, a sequence of phases plus fees; reads and writes `.plan` files
//! - [`catalog`]: turns the JSON file of a firm into plans
//! - [`state`]: the numbers that describe an account at one moment
//! - [`account`]: runs trades, days and whole paths, and applies the rules in a fixed order
//! - [`trace`]: one printable row per day
//! - [`kv`]: comparison tolerance, range checks and the `key = value` reader
//!
//! ## References
//! `docs/rule_math.tex` in the repository defines every rule as a formula.
//!
//! ## Units
//! Money is profit and loss in USD relative to the starting balance of the phase. Sizes are in
//! mini contracts, so with `micro_ratio = 10` one micro is `0.1`. Days are trading days unless a
//! comment says calendar days.

pub mod account;
pub mod catalog;
pub mod daily;
pub mod ddfloor;
pub mod error;
pub mod evalgate;
pub mod fees;
pub mod kv;
pub mod payout;
pub mod plan;
pub mod sizing;
pub mod state;
pub mod trace;

pub use account::{EndReason, EntryDecision, ExecutionConfig, PathHooks, PathRecord, TradeContext};
pub use catalog::{FirmCatalog, load_firm_json, load_firms_dir, parse_firm_json};
pub use daily::{DailyRule, DllAction};
pub use ddfloor::{BreachTiming, DdFloorRule, DdRef};
pub use error::{CoreError, ParseError};
pub use evalgate::{ConsAction, ConsBase, EvalGateRule, ProjectedEval};
pub use fees::{Billing, Coupon, CouponBill, FeeSchedule};
pub use kv::{CapList, NumList, SetStatus, TOL};
pub use payout::{ConsScope, FracBase, PayoutQuote, PayoutRule, SplitTier};
pub use plan::{Phase, PhaseKind, Plan};
pub use sizing::{ScalingOverride, ScalingRow, SizingRule};
pub use state::{Account, TradeRt};
pub use trace::TraceRow;
