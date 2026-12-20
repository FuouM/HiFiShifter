//! Anti-aliasing decimator for formant analysis.
//!
//! Design notes: docs/backend/hifishifter-kernel/formant_morph/decimator.md

/// FIR order (taps - 1). 129 taps give a transition band of about +-2 kHz at 48k.
const FIR_TAPS: usize = 129;

pub struct Decimator {
    /// Normalized FIR low-pass taps (DC gain = 1).
    taps: Vec<f32>,
    /// Input history (ring delay line), as long as the taps.
    delay: Vec<f32>,
    /// Delay-line write pointer (points at the oldest sample's position).
    write_pos: usize,
    decim: usize,
    phase: usize,
    /// Actual analysis sample rate (= in_rate / decim).
    analysis_rate: f32,
}

impl Decimator {
    /// Creates a decimator. `decim = round(in_rate / target_rate)` (at least 1); `decim == 1` is an
    /// identity pass-through (no filter built); otherwise a Blackman-window sinc low-pass with
    /// cutoff 0.45 x in_rate / decim and taps normalized to DC gain 1. `target_rate` is
    /// approximate (the real rate is in_rate/decim). Returns `None` for invalid parameters
    /// (rate 0).
    pub fn new(in_rate: u32, target_rate: u32) -> Option<Decimator> {
        if in_rate == 0 || target_rate == 0 {
            return None;
        }
        let decim = ((in_rate as f32 / target_rate as f32).round() as usize).max(1);
        let analysis_rate = in_rate as f32 / decim as f32;
        if decim == 1 {
            return Some(Decimator {
                taps: Vec::new(),
                delay: Vec::new(),
                write_pos: 0,
                decim: 1,
                phase: 0,
                analysis_rate,
            });
        }

        let taps = design_lowpass(in_rate as f32, decim as f32, FIR_TAPS);
        Some(Decimator {
            delay: vec![0.0; taps.len()],
            write_pos: 0,
            decim,
            phase: 0,
            analysis_rate,
            taps,
        })
    }

    /// Actual analysis sample rate (in_rate / decim).
    pub fn analysis_rate(&self) -> f32 {
        self.analysis_rate
    }

    /// Processes a chunk of mono input and returns the decimated samples. `decim == 1` copies
    /// as is (strictly identity); otherwise FIR convolution and one output per `decim` input
    /// samples. Streaming-safe: the delay line is kept internally, so chunked calls are fine.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.decim == 1 {
            return input.to_vec();
        }
        let mut out = Vec::with_capacity(input.len() / self.decim + 1);
        for &sample in input {
            self.delay[self.write_pos] = sample;
            self.write_pos = (self.write_pos + 1) % self.delay.len();
            self.phase += 1;
            if self.phase >= self.decim {
                self.phase = 0;
                out.push(self.convolve());
            }
        }
        out
    }

    /// Computes one filtered output sample from the current delay line.
    fn convolve(&self) -> f32 {
        // delay is a ring buffer: write_pos points at the oldest sample's write slot (overwritten
        // by the next frame), so the newest sample is at (write_pos - 1 + len) % len; taps are
        // accumulated newest to oldest.
        let n = self.delay.len();
        let mut acc = 0.0_f32;
        for (k, &tap) in self.taps.iter().enumerate() {
            let idx = (self.write_pos + n - 1 - k) % n;
            acc += tap * self.delay[idx];
        }
        acc
    }
}

/// Designs a Blackman-window sinc low-pass (linear phase, DC gain 1). Parameters: `in_rate` input
/// rate, `decim` decimation factor, `taps` tap count. The cutoff is 0.45 x in_rate / decim (90% of
/// the new Nyquist).
fn design_lowpass(in_rate: f32, decim: f32, taps: usize) -> Vec<f32> {
    let cutoff = 0.45 * in_rate / decim;
    let omega = 2.0 * std::f32::consts::PI * cutoff / in_rate;
    let center = (taps - 1) as f32 / 2.0;
    let mut out = vec![0.0_f32; taps];
    for (i, tap) in out.iter_mut().enumerate() {
        let m = i as f32 - center;
        // Blackman window
        let w = 0.42 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (taps - 1) as f32).cos()
            + 0.08 * (4.0 * std::f32::consts::PI * i as f32 / (taps - 1) as f32).cos();
        let sinc = if m.abs() < 1.0e-9 {
            omega / std::f32::consts::PI
        } else {
            (omega * m).sin() / (std::f32::consts::PI * m)
        };
        *tap = sinc * w;
    }
    let sum: f32 = out.iter().sum();
    if sum.abs() > 1.0e-12 {
        for tap in out.iter_mut() {
            *tap /= sum;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const IN_RATE: u32 = 48_000;

    /// Generates a sine test signal.
    fn sine(freq_hz: f32, sr: u32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(sr as f32 * secs) as usize)
            .map(|i| amp * (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sr as f32).sin())
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        if x.is_empty() {
            return 0.0;
        }
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn identity_when_no_decimation_needed() {
        // 16k / 11.025k -> decim = round(1.45) = 1 -> identity pass-through
        let mut d = Decimator::new(16_000, 11_025).unwrap();
        assert_eq!(d.decim, 1);
        let input = sine(440.0, 16_000, 0.05, 0.5);
        let out = d.process(&input);
        assert_eq!(out, input, "decim=1 must be byte-identical passthrough");
    }

    #[test]
    fn rejects_zero_rates() {
        assert!(Decimator::new(0, 11_025).is_none());
        assert!(Decimator::new(48_000, 0).is_none());
    }

    #[test]
    fn decimation_factor_and_rate() {
        let d = Decimator::new(48_000, 11_025).unwrap();
        assert_eq!(d.decim, 4);
        assert!((d.analysis_rate() - 12_000.0).abs() < 1.0);
        let d = Decimator::new(44_100, 11_025).unwrap();
        assert_eq!(d.decim, 4);
        assert!((d.analysis_rate() - 11_025.0).abs() < 0.5);
    }

    #[test]
    fn passband_content_is_preserved() {
        // 220 Hz is in the passband: RMS changes < 0.2 dB after downsampling
        let mut d = Decimator::new(IN_RATE, 11_025).unwrap();
        let input = sine(220.0, IN_RATE, 0.25, 0.5);
        let out = d.process(&input);
        let ratio = rms(&out) / rms(&input);
        let db = 20.0 * ratio.log10();
        assert!(
            db.abs() < 0.2,
            "passband gain must stay within 0.2 dB, got {db:.3} dB"
        );
    }

    #[test]
    fn out_of_band_content_is_suppressed() {
        // 13 kHz is beyond the Nyquist (6 kHz) of the 12k output: without filtering it would
        // alias to 1 kHz. Require >= 40 dB suppression (output RMS < 1% of input).
        let mut d = Decimator::new(IN_RATE, 11_025).unwrap();
        let input = sine(13_000.0, IN_RATE, 0.25, 0.5);
        let out = d.process(&input);
        let ratio = rms(&out) / rms(&input);
        assert!(
            ratio < 0.01,
            "out-of-band suppression must be >= 40 dB, got ratio={ratio:.5}"
        );
    }

    #[test]
    fn streaming_equals_bulk() {
        // Chunked calls match a one-shot call (delay-line state is correct).
        let input = sine(220.0, IN_RATE, 0.2, 0.5);
        let mut bulk = Decimator::new(IN_RATE, 11_025).unwrap();
        let whole = bulk.process(&input);

        let mut streamed = Decimator::new(IN_RATE, 11_025).unwrap();
        let mut pieces = Vec::new();
        for chunk in input.chunks(997) {
            pieces.extend(streamed.process(chunk));
        }
        assert_eq!(pieces.len(), whole.len());
        for (a, b) in pieces.iter().zip(whole.iter()) {
            assert!((a - b).abs() < 1.0e-6, "streamed output must match bulk");
        }
    }
}
