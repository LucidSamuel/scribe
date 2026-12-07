//! Bit-exact low-precision floating-point quantization and deterministic PRNG.
//!
//! All quantization functions implement round-to-nearest-even (RNE) directly from
//! IEEE-754 `f64` bit patterns — avoiding double rounding — and preserve signed
//! zero, subnormals, overflow semantics, and NaN/Inf handling per specification:
//!
//! - **BF16**: 1 sign, 8 exponent (bias 127), 7 mantissa; IEEE Inf/NaN.
//! - **FP16**: IEEE-754 binary16 (1 sign, 5 exponent bias 15, 10 mantissa); max finite `±65504.0`.
//! - **FP8 E4M3FN**: OCP FP8 v1.0 (1 sign, 4 exponent bias 7, 3 mantissa); no Inf,
//!   only `0x7f`/`0xff` are NaN, max finite `±448.0`, finite overflow saturates to `±448.0`.
//! - **FP8 E5M2**: OCP FP8 v1.0 (1 sign, 5 exponent bias 15, 2 mantissa); IEEE-like
//!   Inf (`0x7c`/`0xfc`) and NaN, max finite `±57344.0`.

use std::f64::consts::TAU;

use crate::types::DType;

/// Maximum finite representable magnitude in IEEE-754 binary16 (FP16).
pub const FP16_MAX_FINITE: f64 = 65_504.0;

/// Maximum finite representable magnitude in OCP FP8 E4M3FN (`0x7e` / `0xfe`).
pub const FP8_E4M3_MAX_FINITE: f64 = 448.0;

/// Maximum finite representable magnitude in OCP FP8 E5M2 (`0x7b` / `0xfb`).
pub const FP8_E5M2_MAX_FINITE: f64 = 57_344.0;

/// Rounding mode for overflow when encoding target binary floating-point formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverflowPolicy {
    /// IEEE-754 overflow to signed infinity (`exp_code = all_ones, mant = 0`).
    Infinity,
    /// OCP E4M3FN finite saturation (`exp_code = 15, mant = 6` -> `±448.0`).
    /// Note that `±Inf` inputs have no E4M3FN infinity encoding and map to NaN.
    SaturateE4m3Fn,
}

/// Core bit-exact IEEE-754 `f64` -> `(sign, biased_exp, mantissa)` RNE encoder.
///
/// Rounds directly from the 53-bit `f64` significand to `mant_bits` without
/// intermediate `f32` conversion, eliminating double rounding.
fn encode_binary_float(
    x: f64,
    exp_bits: u32,
    mant_bits: u32,
    bias: i32,
    overflow: OverflowPolicy,
) -> (u32, u32, u32) {
    let exp_mask = (1u32 << exp_bits) - 1;
    let mant_mask = (1u32 << mant_bits) - 1;

    let bits = x.to_bits();
    let sign = ((bits >> 63) & 1) as u32;
    let f64_exp = ((bits >> 52) & 0x7ff) as i32;
    let f64_frac = bits & 0x000f_ffff_ffff_ffff;

    // NaN / Inf handling.
    if f64_exp == 0x7ff {
        if f64_frac != 0 {
            // Canonical quiet NaN encoding.
            let nan_mant = match overflow {
                OverflowPolicy::Infinity => 1u32 << (mant_bits - 1),
                OverflowPolicy::SaturateE4m3Fn => mant_mask,
            };
            return (sign, exp_mask, nan_mant);
        }
        // Signed infinity.
        return match overflow {
            OverflowPolicy::Infinity => (sign, exp_mask, 0),
            OverflowPolicy::SaturateE4m3Fn => (sign, exp_mask, mant_mask),
        };
    }

    // Zero or f64 subnormal (|x| < 2^-1022, far below half of smallest subnormal
    // for bf16, fp16, fp8_e4m3, and fp8_e5m2).
    if f64_exp == 0 {
        return (sign, 0, 0);
    }

    let mut e = f64_exp - 1023;
    let sig = (1u64 << 52) | f64_frac; // Exact 53-bit significand: value = sig * 2^(e - 52).
    let e_min = 1 - bias;

    if e >= e_min {
        // Normal range.
        let shift = 52 - mant_bits;
        let q = sig >> shift;
        let rem = sig & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        let round_up = rem > half || (rem == half && (q & 1) != 0);
        let mut q_rounded = q + u64::from(round_up);

        if q_rounded == (1u64 << (mant_bits + 1)) {
            q_rounded >>= 1;
            e += 1;
        }

        let biased_e = e + bias;
        let mant = (q_rounded as u32) & mant_mask;

        match overflow {
            OverflowPolicy::Infinity => {
                if biased_e >= exp_mask as i32 {
                    (sign, exp_mask, 0)
                } else {
                    (sign, biased_e as u32, mant)
                }
            }
            OverflowPolicy::SaturateE4m3Fn => {
                // E4M3FN allows biased_e == 15 with mant in 0..=6; 15 with mant == 7 is NaN.
                if biased_e > exp_mask as i32 || (biased_e == exp_mask as i32 && mant >= mant_mask)
                {
                    (sign, exp_mask, mant_mask - 1)
                } else {
                    (sign, biased_e as u32, mant)
                }
            }
        }
    } else {
        // Subnormal or underflow-to-zero range.
        // Subnormal ULP is 2^(e_min - mant_bits).
        let shift = (52 - mant_bits) as i32 + (e_min - e);
        if shift > 53 {
            // Strictly less than half of minimum subnormal.
            return (sign, 0, 0);
        }
        let shift = shift as u32;
        let q = sig >> shift;
        let rem = sig & ((1u64 << shift) - 1);
        let half = 1u64 << (shift - 1);
        let round_up = rem > half || (rem == half && (q & 1) != 0);
        let q_rounded = q + u64::from(round_up);

        if q_rounded == (1u64 << mant_bits) {
            // Carried up from max subnormal into minimum normal.
            (sign, 1, 0)
        } else {
            (sign, 0, q_rounded as u32)
        }
    }
}

/// Core exact decoder from `(sign, biased_exp, mantissa)` back to `f64`.
fn decode_binary_float(
    sign: u32,
    biased_exp: u32,
    mant: u32,
    exp_bits: u32,
    mant_bits: u32,
    bias: i32,
    overflow: OverflowPolicy,
) -> f64 {
    let exp_mask = (1u32 << exp_bits) - 1;
    let mant_mask = (1u32 << mant_bits) - 1;
    let neg = sign != 0;

    let is_nan = match overflow {
        OverflowPolicy::Infinity => biased_exp == exp_mask && mant != 0,
        OverflowPolicy::SaturateE4m3Fn => biased_exp == exp_mask && mant == mant_mask,
    };
    if is_nan {
        return f64::NAN;
    }

    if overflow == OverflowPolicy::Infinity && biased_exp == exp_mask && mant == 0 {
        return if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }

    if biased_exp == 0 {
        if mant == 0 {
            return if neg { -0.0 } else { 0.0 };
        }
        // Subnormal: (-1)^s * mant * 2^((1 - bias) - mant_bits).
        let val = (mant as f64) * 2.0f64.powi((1 - bias) - mant_bits as i32);
        return if neg { -val } else { val };
    }

    // Normal: (-1)^s * (1 + mant / 2^mant_bits) * 2^(biased_exp - bias).
    let sig = ((1u32 << mant_bits) | mant) as f64;
    let val = sig * 2.0f64.powi((biased_exp as i32 - bias) - mant_bits as i32);
    if neg {
        -val
    } else {
        val
    }
}

/// Encode `f64` into raw 16-bit BF16 bits using round-to-nearest-even.
pub fn encode_bf16(x: f64) -> u16 {
    let (s, e, m) = encode_binary_float(x, 8, 7, 127, OverflowPolicy::Infinity);
    ((s << 15) | (e << 7) | m) as u16
}

/// Decode raw 16-bit BF16 bits to `f64`.
pub fn decode_bf16(bits: u16) -> f64 {
    let s = u32::from((bits >> 15) & 1);
    let e = u32::from((bits >> 7) & 0xff);
    let m = u32::from(bits & 0x7f);
    decode_binary_float(s, e, m, 8, 7, 127, OverflowPolicy::Infinity)
}

/// Quantize `x` to BF16 (round-to-nearest-even) and dequantize back to `f64`.
pub fn quantize_bf16(x: f64) -> f64 {
    decode_bf16(encode_bf16(x))
}

/// Encode `f64` into raw IEEE-754 binary16 (FP16) bits using round-to-nearest-even.
pub fn encode_fp16(x: f64) -> u16 {
    let (s, e, m) = encode_binary_float(x, 5, 10, 15, OverflowPolicy::Infinity);
    ((s << 15) | (e << 10) | m) as u16
}

/// Decode raw IEEE-754 binary16 (FP16) bits to `f64`.
pub fn decode_fp16(bits: u16) -> f64 {
    let s = u32::from((bits >> 15) & 1);
    let e = u32::from((bits >> 10) & 0x1f);
    let m = u32::from(bits & 0x03ff);
    decode_binary_float(s, e, m, 5, 10, 15, OverflowPolicy::Infinity)
}

/// Quantize `x` to IEEE-754 binary16 (FP16) and dequantize back to `f64`.
pub fn quantize_fp16(x: f64) -> f64 {
    decode_fp16(encode_fp16(x))
}

/// Encode `f64` into raw OCP FP8 E4M3FN bits using round-to-nearest-even
/// with finite saturation at `±448.0` (`0x7e`/`0xfe`) and NaN at `0x7f`/`0xff`.
pub fn encode_fp8_e4m3(x: f64) -> u8 {
    let (s, e, m) = encode_binary_float(x, 4, 3, 7, OverflowPolicy::SaturateE4m3Fn);
    ((s << 7) | (e << 3) | m) as u8
}

/// Decode raw OCP FP8 E4M3FN bits to `f64`.
pub fn decode_fp8_e4m3(bits: u8) -> f64 {
    let s = u32::from((bits >> 7) & 1);
    let e = u32::from((bits >> 3) & 0x0f);
    let m = u32::from(bits & 0x07);
    decode_binary_float(s, e, m, 4, 3, 7, OverflowPolicy::SaturateE4m3Fn)
}

/// Quantize `x` to OCP FP8 E4M3FN and dequantize back to `f64`.
pub fn quantize_fp8_e4m3(x: f64) -> f64 {
    decode_fp8_e4m3(encode_fp8_e4m3(x))
}

/// Encode `f64` into raw OCP FP8 E5M2 bits using round-to-nearest-even.
pub fn encode_fp8_e5m2(x: f64) -> u8 {
    let (s, e, m) = encode_binary_float(x, 5, 2, 15, OverflowPolicy::Infinity);
    ((s << 7) | (e << 2) | m) as u8
}

/// Decode raw OCP FP8 E5M2 bits to `f64`.
pub fn decode_fp8_e5m2(bits: u8) -> f64 {
    let s = u32::from((bits >> 7) & 1);
    let e = u32::from((bits >> 2) & 0x1f);
    let m = u32::from(bits & 0x03);
    decode_binary_float(s, e, m, 5, 2, 15, OverflowPolicy::Infinity)
}

/// Quantize `x` to OCP FP8 E5M2 and dequantize back to `f64`.
pub fn quantize_fp8_e5m2(x: f64) -> f64 {
    decode_fp8_e5m2(encode_fp8_e5m2(x))
}

/// Quantize `x` to the requested low-precision [`DType`] and return as `f64`.
pub fn quantize(x: f64, dtype: DType) -> f64 {
    match dtype {
        DType::Fp32 => (x as f32) as f64,
        DType::Bf16 => quantize_bf16(x),
        DType::Fp16 => quantize_fp16(x),
        DType::Fp8E4m3 => quantize_fp8_e4m3(x),
        DType::Fp8E5m2 => quantize_fp8_e5m2(x),
    }
}

/// Deterministic, zero-dependency `SplitMix64` PRNG with Box-Muller Gaussian sampling.
#[derive(Debug, Clone)]
pub struct SplitMix64 {
    state: u64,
    spare_normal: Option<f64>,
}

impl SplitMix64 {
    /// Construct a new generator seeded with `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed,
            spare_normal: None,
        }
    }

    /// Generate the next 64-bit pseudorandom unsigned integer.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform `f64` in `[0.0, 1.0)` with 53 bits of resolution.
    pub fn next_f64(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1u64 << 53) as f64);
        ((self.next_u64() >> 11) as f64) * SCALE
    }

    /// Uniform `f64` in `(0.0, 1.0]` (strictly positive, safe for `ln`).
    pub fn next_f64_open(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / ((1u64 << 53) as f64);
        (((self.next_u64() >> 11) + 1) as f64) * SCALE
    }

    /// Uniform `f64` in `[lo, hi)`.
    pub fn next_uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    /// Standard normal sample `N(0, 1)` via Box-Muller transform.
    pub fn next_standard_normal(&mut self) -> f64 {
        if let Some(z) = self.spare_normal.take() {
            return z;
        }
        let u1 = self.next_f64_open();
        let u2 = self.next_f64();
        let r = (-2.0 * u1.ln()).sqrt();
        let theta = TAU * u2;
        self.spare_normal = Some(r * theta.sin());
        r * theta.cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bf16_ties_to_even_and_no_double_rounding() {
        // 1.0 has mantissa 0 (even); exact midpoint 1.0 + 2^-8 rounds to 1.0.
        let mid_even = 1.0 + 2.0f64.powi(-8);
        assert_eq!(quantize_bf16(mid_even), 1.0);

        // Just above midpoint (by 1 f64 ULP) must round UP to 1.0 + 2^-7
        // (proving no intermediate f32 double rounding!).
        let above_mid = f64::from_bits(mid_even.to_bits() + 1);
        assert_eq!(quantize_bf16(above_mid), 1.0 + 2.0f64.powi(-7));

        // 1.0 + 2^-7 has mantissa 1 (odd); midpoint rounds UP to 1.0 + 2^-6.
        let mid_odd = 1.0 + 2.0f64.powi(-7) + 2.0f64.powi(-8);
        assert_eq!(quantize_bf16(mid_odd), 1.0 + 2.0f64.powi(-6));
    }

    #[test]
    fn bf16_special_values_and_subnormals() {
        let neg_zero = quantize_bf16(-0.0);
        assert_eq!(neg_zero, 0.0);
        assert!(neg_zero.is_sign_negative());

        assert!(quantize_bf16(f64::NAN).is_nan());
        assert_eq!(quantize_bf16(f64::INFINITY), f64::INFINITY);
        assert_eq!(quantize_bf16(f64::NEG_INFINITY), f64::NEG_INFINITY);

        // Min positive bf16 subnormal is 2^-133.
        let min_sub = 2.0f64.powi(-133);
        assert_eq!(quantize_bf16(min_sub), min_sub);
        assert_eq!(quantize_bf16(min_sub * 0.5), 0.0);
        assert_eq!(quantize_bf16(min_sub * 0.5001), min_sub);

        // Underflow preserves sign.
        let neg_under = quantize_bf16(-1e-300);
        assert_eq!(neg_under, 0.0);
        assert!(neg_under.is_sign_negative());

        // Overflow to Inf.
        assert_eq!(quantize_bf16(1e40), f64::INFINITY);
        assert_eq!(quantize_bf16(-1e40), f64::NEG_INFINITY);
    }

    #[test]
    fn fp16_exact_ieee754_edges() {
        // Max finite = 65504.0 (0x7bff).
        assert_eq!(encode_fp16(65_504.0), 0x7bff);
        assert_eq!(quantize_fp16(65_504.0), FP16_MAX_FINITE);
        assert_eq!(quantize_fp16(-65_504.0), -FP16_MAX_FINITE);

        // Midpoint between 65504 and 65536 is 65520; mantissa 0x3ff is odd -> rounds to Inf!
        assert_eq!(quantize_fp16(65_519.999), FP16_MAX_FINITE);
        assert_eq!(quantize_fp16(65_520.0), f64::INFINITY);
        assert_eq!(quantize_fp16(-65_520.0), f64::NEG_INFINITY);

        // Subnormals: min subnormal = 2^-24 (0x0001), min normal = 2^-14 (0x0400).
        let min_sub = 2.0f64.powi(-24);
        assert_eq!(encode_fp16(min_sub), 0x0001);
        assert_eq!(quantize_fp16(min_sub), min_sub);
        assert_eq!(quantize_fp16(min_sub * 0.5), 0.0);
        assert_eq!(
            quantize_fp16(f64::from_bits((min_sub * 0.5).to_bits() + 1)),
            min_sub
        );

        // Carry from max subnormal into min normal on tie-to-even.
        let min_norm = 2.0f64.powi(-14);
        let sub_to_norm_tie = min_norm - 0.5 * min_sub;
        assert_eq!(encode_fp16(sub_to_norm_tie), 0x0400);
        assert_eq!(quantize_fp16(sub_to_norm_tie), min_norm);

        // Signed zero & NaN.
        let nz = quantize_fp16(-0.0);
        assert!(nz == 0.0 && nz.is_sign_negative());
        assert!(quantize_fp16(f64::NAN).is_nan());
    }

    #[test]
    fn fp8_e4m3_ocp_spec_edges() {
        // Max finite = 448.0 (0x7e), -448.0 (0xfe).
        assert_eq!(encode_fp8_e4m3(448.0), 0x7e);
        assert_eq!(encode_fp8_e4m3(-448.0), 0xfe);
        assert_eq!(decode_fp8_e4m3(0x7e), FP8_E4M3_MAX_FINITE);
        assert_eq!(decode_fp8_e4m3(0xfe), -FP8_E4M3_MAX_FINITE);

        // Finite overflow saturates to ±448.0.
        assert_eq!(quantize_fp8_e4m3(449.0), 448.0);
        assert_eq!(quantize_fp8_e4m3(512.0), 448.0);
        assert_eq!(quantize_fp8_e4m3(1e10), 448.0);
        assert_eq!(quantize_fp8_e4m3(-1e10), -448.0);

        // 0x7f and 0xff are the ONLY NaN encodings.
        assert!(decode_fp8_e4m3(0x7f).is_nan());
        assert!(decode_fp8_e4m3(0xff).is_nan());
        assert!(quantize_fp8_e4m3(f64::NAN).is_nan());
        assert!(quantize_fp8_e4m3(f64::INFINITY).is_nan());
        assert!(quantize_fp8_e4m3(f64::NEG_INFINITY).is_nan());

        // Min subnormal = 2^-9 (0x01), min normal = 2^-6 (0x08).
        let min_sub = 2.0f64.powi(-9);
        assert_eq!(encode_fp8_e4m3(min_sub), 0x01);
        assert_eq!(decode_fp8_e4m3(0x01), min_sub);
        assert_eq!(decode_fp8_e4m3(0x08), 2.0f64.powi(-6));
        assert_eq!(quantize_fp8_e4m3(min_sub * 0.5), 0.0);

        // Ties-to-even at 1.0 (mantissa 0, step = 0.125, half = 0.0625).
        assert_eq!(quantize_fp8_e4m3(1.0625), 1.0);
        assert_eq!(quantize_fp8_e4m3(1.1875), 1.25);

        // Signed zero.
        assert_eq!(encode_fp8_e4m3(-0.0), 0x80);
        assert!(decode_fp8_e4m3(0x80).is_sign_negative());
    }

    #[test]
    fn fp8_e5m2_ocp_spec_edges() {
        // Max finite = 57344.0 (0x7b).
        assert_eq!(encode_fp8_e5m2(57_344.0), 0x7b);
        assert_eq!(quantize_fp8_e5m2(57_344.0), FP8_E5M2_MAX_FINITE);
        assert_eq!(quantize_fp8_e5m2(-57_344.0), -FP8_E5M2_MAX_FINITE);

        // Midpoint between 57344 and 65536 is 61440; mantissa 3 is odd -> rounds to Inf (0x7c).
        assert_eq!(quantize_fp8_e5m2(61_439.0), 57_344.0);
        assert_eq!(encode_fp8_e5m2(61_440.0), 0x7c);
        assert_eq!(quantize_fp8_e5m2(61_440.0), f64::INFINITY);
        assert_eq!(encode_fp8_e5m2(-61_440.0), 0xfc);
        assert_eq!(quantize_fp8_e5m2(-61_440.0), f64::NEG_INFINITY);

        // Min subnormal = 2^-16 (0x01), min normal = 2^-14 (0x04).
        let min_sub = 2.0f64.powi(-16);
        assert_eq!(encode_fp8_e5m2(min_sub), 0x01);
        assert_eq!(quantize_fp8_e5m2(min_sub), min_sub);
        assert_eq!(decode_fp8_e5m2(0x04), 2.0f64.powi(-14));

        // NaN and signed zero.
        assert!(quantize_fp8_e5m2(f64::NAN).is_nan());
        assert!(decode_fp8_e5m2(0x7d).is_nan());
        assert!(quantize_fp8_e5m2(-0.0).is_sign_negative());
    }

    #[test]
    fn quantize_dispatch_matches_helpers() {
        for x in [
            -1000.0,
            -std::f64::consts::PI,
            -0.0,
            0.0,
            1.0625,
            448.0,
            65_504.0,
        ] {
            assert_eq!(
                quantize(x, DType::Fp32).to_bits(),
                ((x as f32) as f64).to_bits()
            );
            assert_eq!(
                quantize(x, DType::Bf16).to_bits(),
                quantize_bf16(x).to_bits()
            );
            assert_eq!(
                quantize(x, DType::Fp16).to_bits(),
                quantize_fp16(x).to_bits()
            );
            assert_eq!(
                quantize(x, DType::Fp8E4m3).to_bits(),
                quantize_fp8_e4m3(x).to_bits()
            );
            assert_eq!(
                quantize(x, DType::Fp8E5m2).to_bits(),
                quantize_fp8_e5m2(x).to_bits()
            );
        }
    }

    #[test]
    fn splitmix64_deterministic_and_gaussian_moments() {
        let mut rng_a = SplitMix64::new(42);
        let mut rng_b = SplitMix64::new(42);
        let n = 4096;
        let mut sum = 0.0;
        let mut sum_sq = 0.0;
        for _ in 0..n {
            let za = rng_a.next_standard_normal();
            let zb = rng_b.next_standard_normal();
            assert_eq!(za.to_bits(), zb.to_bits());
            assert!(za.is_finite());
            sum += za;
            sum_sq += za * za;
        }
        let mean = sum / n as f64;
        let var = sum_sq / n as f64 - mean * mean;
        assert!(mean.abs() < 0.1, "mean={mean}");
        assert!((var - 1.0).abs() < 0.1, "var={var}");
    }
}
