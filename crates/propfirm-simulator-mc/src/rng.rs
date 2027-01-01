//! Random numbers: the generator xoshiro256++, one seed per path from SplitMix64, and
//! normal variates with the ziggurat method of Marsaglia and Tsang (256 layers).

use crate::fast::zig_table::{ZIG_E512, ZIG_F, ZIG_R, ZigEntry32};

/// Scrambles a 64-bit number (one step of SplitMix64).
#[inline(always)]
pub fn mix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Seed of path `path_idx`. It depends on nothing else, so a path is the same on any thread.
#[inline(always)]
pub fn path_seed(seed: u64, path_idx: usize) -> u64 {
    let idx_mix = (path_idx as u64)
        .wrapping_mul(0xD6E8_FEB8_6659_FD93)
        .wrapping_add(0x2545_F491_4F6C_DD1D);
    mix64(mix64(seed) ^ mix64(idx_mix))
}

/// The random numbers that decide whether the firm pays, one for each requested payout of a path.
///
/// They come from the seed of the path but not from its [`Rng`]. The prices are therefore the same
/// for every `payout.honor_prob`, and request `i` of a path always gets the same number: a payout
/// that is paid at 80% is also paid at 90%.
#[derive(Debug, Clone, Copy, Default)]
pub struct HonorDraws(u64);

impl HonorDraws {
    /// The numbers of the path with the seed `path_seed`.
    #[inline]
    pub fn new(path_seed: u64) -> Self {
        Self(mix64(path_seed ^ 0xA24B_AED4_963E_E407))
    }

    /// The next uniform number in `[0, 1)`.
    #[inline]
    pub fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        (mix64(self.0) >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }
}

/// Random number generator xoshiro256++.
#[derive(Debug, Clone)]
pub struct Rng {
    pub(crate) s: [u64; 4],
}

impl Rng {
    /// Creates a generator. SplitMix64 expands the seed to the 256-bit state.
    #[inline]
    pub fn from_seed(seed: u64) -> Self {
        let mut x = seed;
        let mut next = || {
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let mut s = [next(), next(), next(), next()];
        if s == [0, 0, 0, 0] {
            s[0] = 0x9E37_79B9_7F4A_7C15;
        }
        Self { s }
    }

    /// The next 64 random bits.
    #[inline(always)]
    pub fn next_u64(&mut self) -> u64 {
        let result = self.s[0]
            .wrapping_add(self.s[3])
            .rotate_left(23)
            .wrapping_add(self.s[0]);
        let t = self.s[1] << 17;

        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);

        result
    }

    /// A uniform number in `[0, 1)`. The 52 random bits are the mantissa of a number in `[1, 2)`,
    /// from which 1 is subtracted.
    #[inline(always)]
    pub fn next_f64(&mut self) -> f64 {
        f64::from_bits((self.next_u64() >> 12) | 0x3FF0_0000_0000_0000) - 1.0
    }

    /// Second part of the ziggurat method, needed for about 1.5% of the draws: the edge of layer
    /// `idx`, or the tail beyond `ZIG_R` for layer 0.
    #[cold]
    #[inline(never)]
    pub(crate) fn gaussian_fallback(&mut self, mut idx: usize, mut sign: f64, mut x: f64) -> f64 {
        loop {
            if idx == 0 {
                loop {
                    let a = -(1.0 - self.next_f64()).ln() / ZIG_R;
                    let b = -(1.0 - self.next_f64()).ln();
                    if b + b >= a * a {
                        return sign * (ZIG_R + a);
                    }
                }
            }
            let fy0 = ZIG_F[idx];
            let fy1 = ZIG_F[idx + 1];
            if fy0 + self.next_f64() * (fy1 - fy0) < (-0.5 * x * x).exp() {
                return sign * x;
            }
            let lo = self.next_u64() as u32;
            let i = (lo & 0x1FF) as usize;
            let m = lo >> 9;
            let ent = ZIG_E512[i];
            let v = (((m << 1) | 1) as i32 as f64) * ent.w24;
            if m < ent.k23 {
                return v;
            }
            idx = i & 0xFF;
            sign = if i >= 256 { -1.0 } else { 1.0 };
            x = v.abs();
        }
    }

    /// Finishes those of the two draws that missed the inner part of their layer.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn gaussian_pair_fallback(
        &mut self,
        i0: usize,
        m0: u32,
        e0: ZigEntry32,
        mut x0: f64,
        i1: usize,
        m1: u32,
        e1: ZigEntry32,
        mut x1: f64,
    ) -> (f64, f64) {
        if m0 >= e0.k23 {
            x0 = self.gaussian_fallback(i0 & 0xFF, if i0 >= 256 { -1.0 } else { 1.0 }, x0.abs());
        }
        if m1 >= e1.k23 {
            x1 = self.gaussian_fallback(i1 & 0xFF, if i1 >= 256 { -1.0 } else { 1.0 }, x1.abs());
        }
        (x0, x1)
    }

    /// A standard normal number.
    ///
    /// Bits 0 to 7 of a random `u32` choose the layer, bit 8 the sign and the other 23 the position
    /// inside the layer. The table holds each layer twice, once for each sign.
    #[inline(always)]
    pub fn next_gaussian(&mut self) -> f64 {
        let lo = self.next_u64() as u32;
        let i = (lo & 0x1FF) as usize;
        let m = lo >> 9;
        let ent = ZIG_E512[i];
        let x = (((m << 1) | 1) as i32 as f64) * ent.w24;
        if m < ent.k23 {
            return x;
        }
        self.gaussian_fallback(i & 0xFF, if i >= 256 { -1.0 } else { 1.0 }, x.abs())
    }

    /// Two independent standard normal numbers from one 64-bit draw, one from each half.
    #[inline(always)]
    pub fn next_gaussian_pair(&mut self) -> (f64, f64) {
        let u = self.next_u64();
        let lo = u as u32;
        let hi = (u >> 32) as u32;

        let i0 = (lo & 0x1FF) as usize;
        let m0 = lo >> 9;
        let e0 = ZIG_E512[i0];
        let x0 = (((m0 << 1) | 1) as i32 as f64) * e0.w24;

        let i1 = (hi & 0x1FF) as usize;
        let m1 = hi >> 9;
        let e1 = ZIG_E512[i1];
        let x1 = (((m1 << 1) | 1) as i32 as f64) * e1.w24;

        if m0 < e0.k23 && m1 < e1.k23 {
            return (x0, x1);
        }
        self.gaussian_pair_fallback(i0, m0, e0, x0, i1, m1, e1, x1)
    }
}
