//! Helpers shared by all rule modules: the comparison tolerance, range checks, lists that change
//! with the payout number, and the reader for `key = value` files.
//!
//! Dollar amounts are sums of many `f64` values. A balance that should equal a limit can miss it by
//! a rounding error, so every `<=` and `>=` between dollar amounts goes through [`le`] and [`ge`].

use serde::{Deserialize, Serialize};

use crate::error::ParseError;

/// Tolerance of every comparison of dollar amounts.
pub const TOL: f64 = 1.0e-9;

/// Dollar comparison `a >= b` with [`TOL`]: `a >= b - 1e-9`.
#[inline]
pub fn ge(a: f64, b: f64) -> bool {
    a >= b - TOL
}

/// Dollar comparison `a <= b` with [`TOL`]: `a <= b + 1e-9`.
#[inline]
pub fn le(a: f64, b: f64) -> bool {
    a <= b + TOL
}

/// Most entries accepted in a list by payout number or by bill.
pub const MAX_LIST_LEN: usize = 64;

/// Largest number of days or payouts accepted. It keeps the arithmetic with `i64` safe.
pub const MAX_COUNT: i64 = 1_000_000_000_000;

/// Checks that `v` is finite and `v > 0`.
pub fn check_positive(key: &str, v: f64) -> Result<(), String> {
    if v.is_finite() && v > 0.0 {
        Ok(())
    } else {
        Err(format!("{key} must be a finite number > 0, got {v}"))
    }
}

/// Checks that `v` is finite and `v >= 0`.
pub fn check_non_negative(key: &str, v: f64) -> Result<(), String> {
    if v.is_finite() && v >= 0.0 {
        Ok(())
    } else {
        Err(format!("{key} must be a finite number >= 0, got {v}"))
    }
}

/// Checks that `v` is a share, a number from 0 to 1.
pub fn check_share(key: &str, v: f64) -> Result<(), String> {
    if (0.0..=1.0).contains(&v) {
        Ok(())
    } else {
        Err(format!("{key} must be a share between 0 and 1, got {v}"))
    }
}

/// Checks that a count is between 0 and [`MAX_COUNT`].
pub fn check_count(key: &str, v: i64) -> Result<(), String> {
    if (0..=MAX_COUNT).contains(&v) {
        Ok(())
    } else {
        Err(format!("{key} must be between 0 and {MAX_COUNT}, got {v}"))
    }
}

/// Checks that a list has between 1 and [`MAX_LIST_LEN`] entries.
pub fn check_list_len(key: &str, len: usize) -> Result<(), String> {
    if (1..=MAX_LIST_LEN).contains(&len) {
        Ok(())
    } else {
        Err(format!(
            "{key} must have between 1 and {MAX_LIST_LEN} entries, got {len}"
        ))
    }
}

/// What a rule group did with a `key = value` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetStatus {
    /// The key belongs to another group.
    Unknown,
    /// The value was stored.
    Ok,
    /// The key belongs to this group, but the value is not valid.
    Bad,
}

impl SetStatus {
    /// `Ok` for `true`, `Bad` for `false`.
    #[inline]
    pub fn from_bool(ok: bool) -> Self {
        if ok { Self::Ok } else { Self::Bad }
    }
}

/// Numbers for payout 1, 2, and so on. The last entry repeats for all later payouts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumList(pub Vec<f64>);

impl Default for NumList {
    fn default() -> Self {
        Self(vec![0.0])
    }
}

impl NumList {
    /// The same value for every payout.
    pub fn one(v: f64) -> Self {
        Self(vec![v])
    }

    /// Value for the payout with the 0-based number `k`.
    #[inline]
    pub fn at(&self, k: usize) -> f64 {
        if self.0.is_empty() {
            return 0.0;
        }
        let idx = k.min(self.0.len() - 1);
        self.0[idx]
    }

    /// All entries.
    #[inline]
    pub fn as_slice(&self) -> &[f64] {
        &self.0
    }
}

/// Caps for payout 1, 2, and so on (`None` = no cap). The last entry repeats for all later payouts.
///
/// "No cap" is `None` and not infinity, because JSON has no infinity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapList(pub Vec<Option<f64>>);

impl Default for CapList {
    fn default() -> Self {
        Self(vec![None])
    }
}

impl CapList {
    /// The same cap for every payout.
    pub fn one(v: Option<f64>) -> Self {
        Self(vec![v])
    }

    /// Cap for the payout with the 0-based number `k`.
    #[inline]
    pub fn at(&self, k: usize) -> Option<f64> {
        if self.0.is_empty() {
            return None;
        }
        let idx = k.min(self.0.len() - 1);
        self.0[idx]
    }

    /// All entries.
    #[inline]
    pub fn as_slice(&self) -> &[Option<f64>] {
        &self.0
    }
}

/// Parses a finite decimal number.
pub fn parse_num(val: &str) -> Option<f64> {
    let v: f64 = val.trim().parse().ok()?;
    v.is_finite().then_some(v)
}

/// Parses a number, or `none` / `inf` for "no limit" (`Some(None)`). `None` means invalid text.
pub fn parse_num_or_none(val: &str) -> Option<Option<f64>> {
    let t = val.trim();
    if t == "none" || t == "inf" {
        return Some(None);
    }
    parse_num(t).map(Some)
}

/// Parses a whole number from 0 to [`MAX_COUNT`]. `5.0` is accepted, `5.5` is not.
pub fn parse_int(val: &str) -> Option<i64> {
    let v = parse_num(val)?;
    if v != v.floor() || !(0.0..=MAX_COUNT as f64).contains(&v) {
        return None;
    }
    Some(v as i64)
}

/// Parses `0` or `1`.
pub fn parse_flag(val: &str) -> Option<bool> {
    match val.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

/// Parses numbers separated by commas, at most [`MAX_LIST_LEN`].
pub fn parse_num_list(val: &str) -> Option<NumList> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for item in trimmed.split(',') {
        if out.len() >= MAX_LIST_LEN {
            return None;
        }
        out.push(parse_num(item)?);
    }
    if out.is_empty() {
        None
    } else {
        Some(NumList(out))
    }
}

/// Parses caps separated by commas, at most [`MAX_LIST_LEN`]. `none` and `inf` mean no cap.
pub fn parse_cap_list(val: &str) -> Option<CapList> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for item in trimmed.split(',') {
        if out.len() >= MAX_LIST_LEN {
            return None;
        }
        out.push(parse_num_or_none(item)?);
    }
    if out.is_empty() {
        None
    } else {
        Some(CapList(out))
    }
}

/// One line of a `key = value` file: a pair or a `[section]` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    /// 1-based line number.
    pub line: usize,
    /// `true` for a `[section]` header.
    pub header: bool,
    /// Key, or the name of the section.
    pub key: &'a str,
    /// Value, empty for a header.
    pub val: &'a str,
}

/// Splits a `key = value` file into its lines. `#` starts a comment, and blank lines are skipped.
pub fn read_entries<'a>(text: &'a str, source: &str) -> Result<Vec<Entry<'a>>, ParseError> {
    let mut out = Vec::new();
    for (idx, raw) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        let line = match raw.find('#') {
            Some(pos) => &raw[..pos],
            None => raw,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(inner) = rest.strip_suffix(']') else {
                return Err(ParseError::new(source, line_no, "malformed section header"));
            };
            out.push(Entry {
                line: line_no,
                header: true,
                key: inner.trim(),
                val: "",
            });
        } else {
            let Some((k, v)) = line.split_once('=') else {
                return Err(ParseError::new(source, line_no, "expected `key = value`"));
            };
            let key = k.trim();
            if key.is_empty() {
                return Err(ParseError::new(source, line_no, "expected `key = value`"));
            }
            out.push(Entry {
                line: line_no,
                header: false,
                key,
                val: v.trim(),
            });
        }
    }
    Ok(out)
}
