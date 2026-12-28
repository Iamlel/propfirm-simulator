//! Many trading days in one draw, while the balance moves between two fixed levels.
//!
//! A corridor has the states `0..=width`, one trade apart. State 0 is the drawdown floor, and `width`
//! is the level where something else happens, such as the profit target. Every trade moves the
//! balance one state up or down.
//!
//! [`CorridorTable`] computes the probability of every way to leave the corridor: at which end, on
//! which day, and how far beyond the upper end. What is still inside after the last day is an
//! outcome too, so nothing is lost. The outcomes go into an alias table (Walker and Vose), from
//! which one is drawn with two random numbers. The tables are built once per simulation.
//!
//! Neither end of the corridor may move while the balance is inside. A floor that trails intraday
//! moves within the day, so it needs a single trade of a single step per day.
//!
//! Proof: Theorem 2 in `docs/rule_math.tex`. The remark after it lists all conditions.

use crate::rng::Rng;

/// Largest width of a corridor, in trades.
pub const MAX_CORRIDOR_WIDTH: usize = 64;
/// Most trades per day.
pub const MAX_CORRIDOR_TPD: usize = 8;

/// 2^64.
const TWO_POW_64: f64 = 18_446_744_073_709_551_616.0;

/// How the balance left the corridor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorridorOutcome {
    /// It reached the lower end.
    Breach {
        /// Trading days used, the last one included.
        days: u16,
    },
    /// It was at or above the upper end.
    Upper {
        /// Trading days used, the last one included.
        days: u16,
        /// States beyond the upper end.
        overshoot: u8,
    },
    /// It is still inside.
    Survive {
        /// Trading days used, always all days of the table.
        days: u16,
        /// Where it is.
        state: u8,
    },
}

/// One slot of the alias table: `primary` with probability `prob_u64 / 2^64`, else `alias`.
#[derive(Debug, Clone, Copy)]
struct AliasSlot {
    prob_u64: u64,
    primary: CorridorOutcome,
    alias: CorridorOutcome,
}

/// What one day does to the balance, for each state inside the corridor.
struct DayKernel {
    width: usize,
    tpd: usize,
    /// Probability of reaching the lower end during the day.
    breach_p: Vec<f64>,
    /// Probability of leaving at the upper end, by overshoot.
    upper_p: Vec<[f64; MAX_CORRIDOR_TPD]>,
    /// Probability of ending the day in each state.
    trans: Vec<Vec<f64>>,
}

impl DayKernel {
    /// With `stop_upper_intraday` the day ends when the upper end is reached. Otherwise only the
    /// balance at the end of the day counts there.
    fn build(width: usize, tpd: usize, p_up: f64, stop_upper_intraday: bool) -> Self {
        let q_dn = 1.0 - p_up;
        let arr_len = width + tpd + 1;
        let mut breach_p = vec![0.0f64; width];
        let mut upper_p = vec![[0.0f64; MAX_CORRIDOR_TPD]; width];
        let mut trans = vec![vec![0.0f64; width]; width];
        let mut dist = [0.0f64; MAX_CORRIDOR_WIDTH + MAX_CORRIDOR_TPD + 2];
        let mut next = [0.0f64; MAX_CORRIDOR_WIDTH + MAX_CORRIDOR_TPD + 2];

        for i in 1..width {
            dist[..arr_len].fill(0.0);
            dist[i] = 1.0;
            let mut day_breach = 0.0;
            let mut day_upper_stop = 0.0;
            let mut lo = i;
            let mut hi = i;

            for _ in 0..tpd {
                let nlo = lo.saturating_sub(1);
                let nhi = (hi + 1).min(arr_len - 1);
                next[nlo..=nhi].fill(0.0);

                for j in lo..=hi {
                    let w = dist[j];
                    if w == 0.0 {
                        continue;
                    }
                    if j <= 1 {
                        day_breach += w * q_dn;
                    } else {
                        next[j - 1] += w * q_dn;
                    }
                    if stop_upper_intraday && j + 1 == width {
                        day_upper_stop += w * p_up;
                    } else {
                        next[j + 1] += w * p_up;
                    }
                }
                dist[nlo..=nhi].copy_from_slice(&next[nlo..=nhi]);
                lo = nlo.max(1);
                hi = if stop_upper_intraday {
                    nhi.min(width - 1)
                } else {
                    nhi
                };
                if lo > hi {
                    break;
                }
            }

            breach_p[i] = day_breach + dist[0];
            upper_p[i][0] = day_upper_stop + dist[width];
            upper_p[i][1..tpd].copy_from_slice(&dist[(width + 1)..(width + tpd)]);
            trans[i][1..width].copy_from_slice(&dist[1..width]);
        }

        Self {
            width,
            tpd,
            breach_p,
            upper_p,
            trans,
        }
    }

    /// Repeats the day up to `max_days` times from the state `start`.
    fn compile_from(&self, start: usize, max_days: usize) -> Option<CorridorTable> {
        let width = self.width;
        let tpd = self.tpd;
        let mut cur = [0.0f64; MAX_CORRIDOR_WIDTH + 1];
        let mut nxt = [0.0f64; MAX_CORRIDOR_WIDTH + 1];
        cur[start] = 1.0;

        let mut probs: Vec<f64> = Vec::with_capacity(max_days * 2 + width);
        let mut events: Vec<CorridorOutcome> = Vec::with_capacity(max_days * 2 + width);
        let mut actual_max_days = max_days;

        for day in 1..=max_days {
            let mut p_br = 0.0;
            let mut p_up_day = [0.0f64; MAX_CORRIDOR_TPD];
            nxt[1..width].fill(0.0);

            for i in 1..width {
                let ci = cur[i];
                if ci <= 0.0 {
                    continue;
                }
                p_br += ci * self.breach_p[i];
                for r in 0..tpd {
                    p_up_day[r] += ci * self.upper_p[i][r];
                }
                let j_lo = i.saturating_sub(tpd).max(1);
                let j_hi = (i + tpd).min(width - 1);
                let row = &self.trans[i];
                for j in j_lo..=j_hi {
                    nxt[j] += ci * row[j];
                }
            }

            let d16 = day as u16;
            if p_br > 0.0 {
                probs.push(p_br);
                events.push(CorridorOutcome::Breach { days: d16 });
            }
            for (r, &pr) in p_up_day.iter().enumerate().take(tpd) {
                if pr > 0.0 {
                    probs.push(pr);
                    events.push(CorridorOutcome::Upper {
                        days: d16,
                        overshoot: r as u8,
                    });
                }
            }

            cur[1..width].copy_from_slice(&nxt[1..width]);
            let surv_mass: f64 = cur[1..width].iter().sum();
            if surv_mass < 1.0e-14 {
                actual_max_days = day;
                break;
            }
        }

        let d_end = actual_max_days as u16;
        for (state, &ps) in cur.iter().enumerate().take(width).skip(1) {
            if ps > 0.0 {
                probs.push(ps);
                events.push(CorridorOutcome::Survive {
                    days: d_end,
                    state: state as u8,
                });
            }
        }

        let slots = build_alias_table(&probs, &events)?;
        Some(CorridorTable {
            width,
            max_days: actual_max_days as i64,
            slots,
        })
    }
}

/// All outcomes from one starting state, ready to draw from.
#[derive(Debug, Clone)]
pub struct CorridorTable {
    /// Upper end of the corridor. The lower end is 0.
    pub width: usize,
    /// Most days that one draw can use. More days than that have to be left.
    pub max_days: i64,
    slots: Vec<AliasSlot>,
}

impl CorridorTable {
    /// Builds the table for the state `start`, or `None` if the corridor is not supported.
    ///
    /// `tpd` is the number of trades per day and `p_up` the probability of a win. With
    /// `stop_upper_intraday` the trader stops as soon as the upper end is reached.
    pub fn build(
        width: usize,
        start: usize,
        tpd: usize,
        p_up: f64,
        stop_upper_intraday: bool,
        max_days: usize,
    ) -> Option<Self> {
        if !(2..=MAX_CORRIDOR_WIDTH).contains(&width)
            || start == 0
            || start >= width
            || !(1..=MAX_CORRIDOR_TPD).contains(&tpd)
            || !(0.0..1.0).contains(&p_up)
            || max_days == 0
            || max_days > (u16::MAX as usize)
        {
            return None;
        }
        let kernel = DayKernel::build(width, tpd, p_up, stop_upper_intraday);
        kernel.compile_from(start, max_days)
    }

    /// [`Self::build`] for every starting state. The entry at index 0 is `None`.
    pub fn build_all_starts(
        width: usize,
        tpd: usize,
        p_up: f64,
        stop_upper_intraday: bool,
        max_days: usize,
    ) -> Option<Vec<Option<Self>>> {
        if !(2..=MAX_CORRIDOR_WIDTH).contains(&width)
            || !(1..=MAX_CORRIDOR_TPD).contains(&tpd)
            || !(0.0..1.0).contains(&p_up)
            || max_days == 0
            || max_days > (u16::MAX as usize)
        {
            return None;
        }
        let kernel = DayKernel::build(width, tpd, p_up, stop_upper_intraday);
        let mut tables = vec![None; width];
        for (start, slot_out) in tables.iter_mut().enumerate().take(width).skip(1) {
            *slot_out = Some(kernel.compile_from(start, max_days)?);
        }
        Some(tables)
    }

    /// The probability of every outcome in the finished table. Tests compare it with an independent
    /// calculation.
    pub fn outcome_probabilities(&self) -> Vec<(CorridorOutcome, f64)> {
        let weight = 1.0 / (self.slots.len() as f64);
        let mut out: Vec<(CorridorOutcome, f64)> = Vec::new();
        let mut add = |event: CorridorOutcome, p: f64| match out.iter_mut().find(|e| e.0 == event) {
            Some(entry) => entry.1 += p,
            None => out.push((event, p)),
        };
        for slot in &self.slots {
            let own = (slot.prob_u64 as f64) / TWO_POW_64;
            add(slot.primary, own * weight);
            add(slot.alias, (1.0 - own) * weight);
        }
        out
    }

    /// Draws an outcome.
    #[inline(always)]
    pub fn sample(&self, rng: &mut Rng) -> CorridorOutcome {
        let n = self.slots.len() as u128;
        let u = rng.next_u64() as u128;
        let idx = ((u * n) >> 64) as usize;
        let v = rng.next_u64();
        let slot = self.slots[idx];
        if v < slot.prob_u64 {
            slot.primary
        } else {
            slot.alias
        }
    }
}

/// Builds the alias table of Walker and Vose. `probs` do not have to add up to 1.
fn build_alias_table(probs: &[f64], events: &[CorridorOutcome]) -> Option<Vec<AliasSlot>> {
    let n = probs.len();
    if n == 0 || n != events.len() {
        return None;
    }
    let total: f64 = probs.iter().sum();
    if !(total > 0.0 && total.is_finite()) {
        return None;
    }

    let scale = (n as f64) / total;
    let mut scaled: Vec<f64> = probs.iter().map(|&p| p * scale).collect();
    let mut small: Vec<usize> = Vec::with_capacity(n);
    let mut large: Vec<usize> = Vec::with_capacity(n);
    for (i, &sp) in scaled.iter().enumerate() {
        if sp < 1.0 {
            small.push(i);
        } else {
            large.push(i);
        }
    }

    let mut slots = vec![
        AliasSlot {
            prob_u64: u64::MAX,
            primary: events[0],
            alias: events[0],
        };
        n
    ];

    // The largest number below 1 becomes 2^64 - 2048, so the product always fits.
    let to_u64 = |p: f64| -> u64 {
        if p >= 1.0 {
            u64::MAX
        } else if p <= 0.0 {
            0
        } else {
            (p * TWO_POW_64) as u64
        }
    };

    // Only take from the lists while both have an entry. An entry that is taken without a partner
    // would be lost, and its probability would go to the first outcome.
    while !small.is_empty() && !large.is_empty() {
        let (Some(s), Some(l)) = (small.pop(), large.pop()) else {
            break;
        };
        slots[s] = AliasSlot {
            prob_u64: to_u64(scaled[s]),
            primary: events[s],
            alias: events[l],
        };
        scaled[l] = (scaled[l] + scaled[s]) - 1.0;
        if scaled[l] < 1.0 {
            small.push(l);
        } else {
            large.push(l);
        }
    }
    // What is left has a weight of 1, up to rounding, and gets a slot of its own.
    for i in large.into_iter().chain(small) {
        slots[i] = AliasSlot {
            prob_u64: u64::MAX,
            primary: events[i],
            alias: events[i],
        };
    }
    Some(slots)
}
