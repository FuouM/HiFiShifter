//! f32 to integer quantization shared by WAV (i16/i24) and FLAC, with optional TPDF dither.
//!
//! Design notes: docs/backend/hifishifter-kernel/encode/quantize.md

use super::DitherMode;

/// xorshift64* PRNG. Dither needs deterministic output (two renders of one project are identical
/// sample by sample), so a local PRNG with a fixed seed is used instead of a global entropy source.
pub struct DitherState {
    state: u64,
}

impl DitherState {
    pub fn new(seed: u64) -> Self {
        // All-zero is the fixed point of xorshift64*; force non-zero.
        DitherState { state: seed | 1 }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform on `[0, 1)` (24-bit mantissa, far finer than 1 LSB dither needs).
    fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Quantizes one sample: f32 `[-1, 1]` to a `bits`-wide signed integer. TPDF dither is injected
/// before quantization: the difference of two uniform variables is a triangular distribution on
/// `[-1, 1)`, 2 LSB peak-to-peak, which decorrelates quantization noise into white noise.
pub fn quantize_sample(value: f32, bits: u32, dither: DitherMode, rng: &mut DitherState) -> i32 {
    let half = (1i64 << (bits - 1)) as f32;
    let min = -(1i64 << (bits - 1));
    let max = (1i64 << (bits - 1)) - 1;

    let mut scaled = value.clamp(-1.0, 1.0) * half;
    if matches!(dither, DitherMode::Tpdf) {
        scaled += rng.next_f32() - rng.next_f32();
    }

    (scaled.round() as i64).clamp(min, max) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_DITHER: DitherMode = DitherMode::None;
    const TPDF: DitherMode = DitherMode::Tpdf;

    #[test]
    fn quantize_without_dither_is_deterministic_and_clamped() {
        let mut rng = DitherState::new(1);
        let mut rng2 = DitherState::new(1);
        for bits in [16u32, 24] {
            let a = quantize_sample(0.25, bits, NO_DITHER, &mut rng);
            let b = quantize_sample(0.25, bits, NO_DITHER, &mut rng2);
            assert_eq!(a, b, "无抖动必须逐样本确定");

            let max = quantize_sample(2.0, bits, NO_DITHER, &mut rng);
            let min = quantize_sample(-2.0, bits, NO_DITHER, &mut rng);
            assert_eq!(max, (1i64 << (bits - 1)) as i32 - 1);
            assert_eq!(min, -(1i64 << (bits - 1)) as i32);
        }
    }

    #[test]
    fn quantize_rounds_half_away_from_zero() {
        let mut rng = DitherState::new(7);
        // 0.5 LSB rounds away from zero (0.25 x 32768 = 8192 is an exact integer, no rounding;
        // the equivalent 0.25000763... of 8192.5 verifies rounding up).
        let v = (8192.5f64 / 32768.0) as f32;
        assert_eq!(quantize_sample(v, 16, NO_DITHER, &mut rng), 8193);
        let v_neg = (-8192.5f64 / 32768.0) as f32;
        assert_eq!(quantize_sample(v_neg, 16, NO_DITHER, &mut rng), -8193);
    }

    #[test]
    fn tpdf_dither_stays_within_one_lsb_and_is_seeded() {
        let mut rng = DitherState::new(42);
        let mut rng2 = DitherState::new(42);
        let v = 0.1234f32;
        let expected: Vec<i32> = (0..4096)
            .map(|_| quantize_sample(v, 16, TPDF, &mut rng))
            .collect();
        let replay: Vec<i32> = (0..4096)
            .map(|_| quantize_sample(v, 16, TPDF, &mut rng2))
            .collect();
        assert_eq!(expected, replay, "同种子抖动序列必须可复现");

        // Baseline quantized value without dither.
        let mut quiet = DitherState::new(1);
        let base = quantize_sample(v, 16, NO_DITHER, &mut quiet);
        for q in &expected {
            let diff = (*q as i64) - (base as i64);
            assert!(
                (-1..=1).contains(&diff),
                "TPDF 抖动偏移必须落在 ±1 LSB 内（得到 {diff}）"
            );
        }
        // With constant input, dither must produce more than one quantization level
        // (decorrelation works).
        let unique: std::collections::HashSet<i32> = expected.into_iter().collect();
        assert!(unique.len() >= 2, "抖动应在量化台阶间产生变化");
    }

    #[test]
    fn dither_state_seed_zero_is_valid() {
        let mut rng = DitherState::new(0);
        // Seed 0 is forced to 1; the output must not be constantly 0.
        assert_ne!(rng.next_u64(), 0);
    }
}
