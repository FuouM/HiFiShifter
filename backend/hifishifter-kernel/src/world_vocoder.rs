//! WORLD vocoder pitch shifting (direct FFI bindings to the statically linked WORLD library).
//!
//! Design notes: docs/backend/hifishifter-kernel/world_vocoder.md

use std::sync::OnceLock;

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct DioOption {
    pub f0_floor: f64,
    pub f0_ceil: f64,
    pub channels_in_octave: f64,
    pub frame_period: f64, // msec
    pub speed: i32,
    pub allowed_range: f64,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct HarvestOption {
    pub f0_floor: f64,
    pub f0_ceil: f64,
    pub frame_period: f64, // msec
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct CheapTrickOption {
    pub q1: f64,
    pub f0_floor: f64,
    pub fft_size: i32,
}

#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct D4COption {
    pub threshold: f64,
}

// External C functions from statically-linked WORLD library
extern "C" {
    pub fn Dio(
        x: *const f64,
        x_length: i32,
        fs: i32,
        option: *const DioOption,
        temporal_positions: *mut f64,
        f0: *mut f64,
    );
    pub fn InitializeDioOption(option: *mut DioOption);
    pub fn GetSamplesForDIO(fs: i32, x_length: i32, frame_period: f64) -> i32;
    pub fn StoneMask(
        x: *const f64,
        x_length: i32,
        fs: i32,
        temporal_positions: *const f64,
        f0: *const f64,
        f0_length: i32,
        refined_f0: *mut f64,
    );
    pub fn Harvest(
        x: *const f64,
        x_length: i32,
        fs: i32,
        option: *const HarvestOption,
        temporal_positions: *mut f64,
        f0: *mut f64,
    );
    pub fn InitializeHarvestOption(option: *mut HarvestOption);
    pub fn GetSamplesForHarvest(fs: i32, x_length: i32, frame_period: f64) -> i32;
    pub fn CheapTrick(
        x: *const f64,
        x_length: i32,
        fs: i32,
        temporal_positions: *const f64,
        f0: *const f64,
        f0_length: i32,
        option: *const CheapTrickOption,
        spectrogram: *mut *mut f64,
    );
    pub fn InitializeCheapTrickOption(fs: i32, option: *mut CheapTrickOption);
    pub fn GetFFTSizeForCheapTrick(fs: i32, option: *const CheapTrickOption) -> i32;
    pub fn D4C(
        x: *const f64,
        x_length: i32,
        fs: i32,
        temporal_positions: *const f64,
        f0: *const f64,
        f0_length: i32,
        fft_size: i32,
        option: *const D4COption,
        aperiodicity: *mut *mut f64,
    );
    pub fn InitializeD4COption(option: *mut D4COption);
    pub fn Synthesis(
        f0: *const f64,
        f0_length: i32,
        spectrogram: *const *const f64,
        aperiodicity: *const *const f64,
        fft_size: i32,
        frame_period: f64,
        fs: i32,
        y_length: i32,
        y: *mut f64,
    );

    // The streaming-synthesizer FFI (`InitializeSynthesizer` etc.) was removed in the 2026-10
    // review: structurally flawed, unused, and dependent on guessed struct sizes. Batch
    // `Synthesis` (declared above) is unaffected. See the docs page.
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
enum WorldF0Method {
    Dio,
    Harvest,
}

fn world_f0_method() -> WorldF0Method {
    static METHOD: OnceLock<WorldF0Method> = OnceLock::new();
    *METHOD.get_or_init(|| {
        match std::env::var("HIFISHIFTER_WORLD_F0")
            .ok()
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("dio") => WorldF0Method::Dio,
            Some("harvest") => WorldF0Method::Harvest,
            // Default is DIO: `Harvest` returns all zeros in the statically linked WORLD (see
            // `estimate_f0_hz_finds_a_sine`), which would silently degrade to passthrough.
            _ => WorldF0Method::Dio,
        }
    })
}

pub fn is_available() -> bool {
    // With static linking, WORLD functions are always available
    true
}

fn clamp11(x: f64) -> f64 {
    x.clamp(-1.0, 1.0)
}

fn env_f64(name: &str) -> Option<f64> {
    std::env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
}

/// Upper bound of a "short hole" in milliseconds: `HIFISHIFTER_WORLD_F0_GAP_MS`, default 15;
/// `<= 0` disables. Shared by the pitch line and the estimator so both agree on what a hole is.
fn f0_gap_ms() -> f64 {
    static GAP_MS: OnceLock<f64> = OnceLock::new();
    *GAP_MS.get_or_init(|| env_f64("HIFISHIFTER_WORLD_F0_GAP_MS").unwrap_or(15.0))
}

// -- Pitch-shift instruction: two absolute pitches --

/// Pitch-shift instruction of one frame: source pitch and target pitch (MIDI; `<= 0` or
/// non-finite = no pitch on this frame). Absolute pitches instead of a semitone count, so the
/// excitation frequency equals the target pitch (see the docs page).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PitchFrame {
    /// Source pitch of the frame (MIDI). `<= 0` = the pitch line has no value here (consonant /
    /// breath / silence).
    pub source_midi: f64,
    /// Target pitch of the frame (MIDI); only meaningful when `source_midi > 0`.
    pub target_midi: f64,
}

impl PitchFrame {
    /// No pitch on this frame.
    pub const UNPITCHED: Self = Self {
        source_midi: 0.0,
        target_midi: 0.0,
    };

    /// Pitch-shift limit (semitones), same as `RendererCapabilities::max_pitch_shift_semitones`.
    pub const MAX_SHIFT_SEMITONES: f64 = 24.0;

    /// Built from "source pitch + semitones" (convenience for tests and relative-only callers).
    pub fn shifted(source_midi: f64, semitones: f64) -> Self {
        if !(source_midi.is_finite() && source_midi > 0.0) {
            return Self::UNPITCHED;
        }
        let semitones = if semitones.is_finite() {
            semitones.clamp(-Self::MAX_SHIFT_SEMITONES, Self::MAX_SHIFT_SEMITONES)
        } else {
            0.0
        };
        Self {
            source_midi,
            target_midi: source_midi + semitones,
        }
    }

    /// Whether this frame has a pitch (the pitch line has a value here).
    pub fn is_pitched(&self) -> bool {
        self.source_midi.is_finite()
            && self.source_midi > 0.0
            && self.target_midi.is_finite()
            && self.target_midi > 0.0
    }

    /// Target / source frequency ratio (semitone difference clamped to +-24). Logs and tests
    /// only: synthesis uses the absolute target from `midi_to_hz`.
    pub fn ratio(&self) -> f64 {
        if !self.is_pitched() {
            return 1.0;
        }
        let semitones = (self.target_midi - self.source_midi)
            .clamp(-Self::MAX_SHIFT_SEMITONES, Self::MAX_SHIFT_SEMITONES);
        crate::pitch_editing::semitone_to_ratio(semitones)
    }
}

/// MIDI pitch -> Hz (A4 = MIDI 69 = 440 Hz). Invalid input returns 0 (= no periodic excitation).
fn midi_to_hz(midi: f64) -> f64 {
    if !(midi.is_finite() && midi > 0.0) {
        return 0.0;
    }
    let hz = 440.0 * (2.0f64).powf((midi - 69.0) / 12.0);
    if hz.is_finite() {
        hz
    } else {
        0.0
    }
}

/// Fills short holes in the pitch line (pitch on both ends, hole length <= `f0_gap_ms`). The
/// criteria match `cleanup_f0_inplace`; `clip_midi_at_time`'s single-frame bridge is too short
/// (see the docs page).
fn close_pitch_gaps(frames: &mut [PitchFrame], frame_period_ms: f64) {
    let gap_ms = f0_gap_ms();
    if gap_ms <= 0.0 || frames.is_empty() {
        return;
    }
    let fp = frame_period_ms.max(0.1);
    let max_gap_frames = ((gap_ms / fp).round() as isize).max(1) as usize;

    let mut i = 0usize;
    while i < frames.len() {
        if frames[i].is_pitched() {
            i += 1;
            continue;
        }
        let start = i;
        while i < frames.len() && !frames[i].is_pitched() {
            i += 1;
        }
        let end = i; // [start, end) is the hole
        let gap_len = end - start;
        if gap_len == 0 || gap_len > max_gap_frames || start == 0 || end >= frames.len() {
            continue;
        }
        let (left, right) = (frames[start - 1], frames[end]);
        if !(left.is_pitched() && right.is_pitched()) {
            continue;
        }
        for k in 0..gap_len {
            let t = (k + 1) as f64 / (gap_len + 1) as f64;
            frames[start + k] = PitchFrame {
                source_midi: left.source_midi + (right.source_midi - left.source_midi) * t,
                target_midi: left.target_midi + (right.target_midi - left.target_midi) * t,
            };
        }
    }
}

thread_local! {
    /// Reusable dry/wet gate buffers: `target` is the per-sample weight, `prefix` the prefix sums
    /// of the centered smoothing. thread_local avoids megabyte-sized alloc/free per chunk (called
    /// per chunk of up to 6 s; see the docs page).
    static GATE_SCRATCH: std::cell::RefCell<(Vec<f32>, Vec<f32>)> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// Dry/wet gate: frames with a value on the pitch line use synthesis (wet), the rest are mixed
/// back unchanged (dry). The pitch line is the single criterion for both the gate and the shift
/// (see the docs page for why no energy gate is needed).
fn hand_back_unpitched_frames(out: &mut [f64], dry: &[f64], pitched: &[bool], fp: f64, fs: i32) {
    if out.is_empty() || dry.is_empty() || pitched.is_empty() {
        return;
    }

    let fade_ms = 10.0f64;
    let fade_samples = ((fade_ms / 1000.0) * (fs.max(1) as f64)).round().max(0.0) as usize;
    let n = out.len().min(dry.len());

    GATE_SCRATCH.with(|scratch| {
        let (target, prefix) = &mut *scratch.borrow_mut();

        // 1) Per-sample target weight: 1 = synthesis (wet), 0 = original (dry).
        target.clear();
        target.resize(n, 0.0f32);
        for (si, t) in target.iter_mut().enumerate() {
            let t_ms = (si as f64) * 1000.0 / (fs.max(1) as f64);
            let fi = (t_ms / fp.max(0.1)).floor().max(0.0) as usize;
            *t = if pitched.get(fi).copied().unwrap_or(false) {
                1.0
            } else {
                0.0
            };
        }

        // 2) Centered moving average of the target weight: a 10 ms smooth transition. Centered
        //    smoothing is a function of position only (independent of chunking); a cross-sample
        //    state machine would restart at 0 in every chunk and fade in every 6 s.
        crate::seam::smooth_binary_gate_with_prefix(target, fade_samples, prefix);

        for si in 0..n {
            let w = target[si] as f64;
            out[si] = out[si] * w + dry[si] * (1.0 - w);
        }
    });
}

fn cleanup_f0_inplace(f0: &mut [f64], frame_period_ms: f64, f0_floor: f64, f0_ceil: f64) {
    if f0.is_empty() {
        return;
    }

    // 1) Clamp to a reasonable range and sanitize NaN/inf.
    for hz in f0.iter_mut() {
        if !hz.is_finite() || *hz < 0.0 {
            *hz = 0.0;
            continue;
        }
        if *hz > 0.0 {
            *hz = hz.clamp(f0_floor.max(1.0), f0_ceil.max(f0_floor.max(1.0)));
        }
    }

    // 2) Fill short holes in voiced regions (analysis/synthesis gurgles on frames where f0
    //    jitters to 0). The threshold is shared with the pitch line via `f0_gap_ms()`.
    let gap_ms = f0_gap_ms();
    if gap_ms <= 0.0 {
        return;
    }
    let fp = frame_period_ms.max(0.1);
    let max_gap_frames = ((gap_ms / fp).round() as isize).max(1) as usize;

    let mut i = 0usize;
    while i < f0.len() {
        if f0[i] > 0.0 {
            i += 1;
            continue;
        }

        let start = i;
        while i < f0.len() && f0[i] <= 0.0 {
            i += 1;
        }
        let end = i; // [start, end) is unvoiced
        let gap_len = end - start;
        if gap_len == 0 || gap_len > max_gap_frames {
            continue;
        }
        if start == 0 || end >= f0.len() {
            continue;
        }

        let left = f0[start - 1];
        let right = f0[end];
        if !(left > 0.0 && right > 0.0) {
            continue;
        }

        // Linear interpolate across the gap.
        for k in 0..gap_len {
            let t = (k + 1) as f64 / (gap_len + 1) as f64;
            f0[start + k] = left + (right - left) * t;
        }
    }
}

/// Estimates F0 (Hz; `0.0` = no reliable pitch on the frame) from a mono PCM segment. A
/// detector-independent entry for hosts without the ONNX runtime (the CLAP shell, see
/// `docs/host-extension-boundary.md`). `frame_period_ms` matches the parameter editor (default
/// 5 ms); the returned length is decided by WORLD (`GetSamplesForHarvest`), so callers crop or
/// resample to the timeline.
pub fn estimate_f0_hz(samples: &[f32], sample_rate: u32, frame_period_ms: f64) -> Vec<f32> {
    if samples.is_empty() || sample_rate == 0 || !frame_period_ms.is_finite() {
        return Vec::new();
    }
    // The WORLD C interface takes mono f64 only.
    let mono: Vec<f64> = samples.iter().map(|sample| f64::from(*sample)).collect();
    let fs = i32::try_from(sample_rate).unwrap_or(0);
    if fs <= 0 {
        return Vec::new();
    }
    // Vocal range; pitches outside it are noise for this product.
    let floor = 65.0;
    let ceil = 1200.0;
    // Always DIO + StoneMask, not `HIFISHIFTER_WORLD_F0`: `Harvest` returns all zeros in the
    // statically linked WORLD (an all-zero line means "no original line" in the UI).
    let Ok((_positions, mut f0)) =
        compute_f0_with_positions_dio_stonemask(&mono, fs, frame_period_ms, floor, ceil)
    else {
        return Vec::new();
    };
    // Same cleanup as the vocoder: fill short holes, zero out-of-range values.
    cleanup_f0_inplace(&mut f0, frame_period_ms, floor, ceil);
    f0.into_iter().map(|hz| hz as f32).collect()
}

fn compute_f0_with_positions_dio_stonemask(
    x: &[f64],
    fs: i32,
    frame_period_ms: f64,
    f0_floor: f64,
    f0_ceil: f64,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    if x.is_empty() {
        return Ok((vec![], vec![]));
    }

    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.1 {
        frame_period_ms
    } else {
        5.0
    };

    let x_len: i32 = x
        .len()
        .try_into()
        .map_err(|_| "WORLD: input too long".to_string())?;

    let samples = unsafe { GetSamplesForDIO(fs, x_len, fp) };
    if samples <= 0 {
        return Ok((vec![], vec![]));
    }

    let mut option = DioOption {
        f0_floor: 71.0,
        f0_ceil: 800.0,
        channels_in_octave: 2.0,
        frame_period: fp,
        speed: 1,
        allowed_range: 0.1,
    };
    unsafe { InitializeDioOption(&mut option as *mut DioOption) };
    option.frame_period = fp;
    if f0_floor.is_finite() && f0_floor > 0.0 {
        option.f0_floor = f0_floor;
    }
    if f0_ceil.is_finite() && f0_ceil > 0.0 {
        option.f0_ceil = f0_ceil;
    }

    let mut temporal_positions = vec![0.0f64; samples as usize];
    let mut f0 = vec![0.0f64; samples as usize];

    unsafe {
        Dio(
            x.as_ptr(),
            x_len,
            fs,
            &option as *const DioOption,
            temporal_positions.as_mut_ptr(),
            f0.as_mut_ptr(),
        );
    }

    let mut refined = vec![0.0f64; samples as usize];
    unsafe {
        StoneMask(
            x.as_ptr(),
            x_len,
            fs,
            temporal_positions.as_ptr(),
            f0.as_ptr(),
            samples,
            refined.as_mut_ptr(),
        );
    }

    Ok((temporal_positions, refined))
}

fn compute_f0_with_positions_harvest(
    x: &[f64],
    fs: i32,
    frame_period_ms: f64,
    f0_floor: f64,
    f0_ceil: f64,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    if x.is_empty() {
        return Ok((vec![], vec![]));
    }

    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.1 {
        frame_period_ms
    } else {
        5.0
    };

    let x_len: i32 = x
        .len()
        .try_into()
        .map_err(|_| "WORLD: input too long".to_string())?;

    let samples = unsafe { GetSamplesForHarvest(fs, x_len, fp) };
    if samples <= 0 {
        return Ok((vec![], vec![]));
    }

    let mut option = HarvestOption {
        f0_floor: 71.0,
        f0_ceil: 800.0,
        frame_period: fp,
    };
    unsafe { InitializeHarvestOption(&mut option as *mut HarvestOption) };
    option.frame_period = fp;
    if f0_floor.is_finite() && f0_floor > 0.0 {
        option.f0_floor = f0_floor;
    }
    if f0_ceil.is_finite() && f0_ceil > 0.0 {
        option.f0_ceil = f0_ceil;
    }

    let mut temporal_positions = vec![0.0f64; samples as usize];
    let mut f0 = vec![0.0f64; samples as usize];

    unsafe {
        Harvest(
            x.as_ptr(),
            x_len,
            fs,
            &option as *const HarvestOption,
            temporal_positions.as_mut_ptr(),
            f0.as_mut_ptr(),
        );
    }

    // Note: StoneMask is primarily recommended for DIO. Keep Harvest output as-is.
    Ok((temporal_positions, f0))
}

fn vocode_one(
    x_f64: &[f64],
    fs: i32,
    frame_period_ms: f64,
    f0_floor: f64,
    f0_ceil: f64,
    abs_time_start_sec: f64,
    frame_at_time: &impl Fn(f64) -> PitchFrame,
) -> Result<Vec<f64>, String> {
    if x_f64.is_empty() {
        return Ok(vec![]);
    }

    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.1 {
        frame_period_ms
    } else {
        5.0
    };

    let (temporal_positions, mut f0) = match world_f0_method() {
        WorldF0Method::Harvest => {
            compute_f0_with_positions_harvest(x_f64, fs, fp, f0_floor, f0_ceil).or_else(|_e| {
                // Fallback to DIO if Harvest symbols or runtime fail.
                compute_f0_with_positions_dio_stonemask(x_f64, fs, fp, f0_floor, f0_ceil)
            })?
        }
        WorldF0Method::Dio => compute_f0_with_positions_dio_stonemask(
            x_f64, fs, fp, f0_floor, f0_ceil,
        )
        .or_else(|_e| {
            // Fallback to Harvest if DIO fails.
            compute_f0_with_positions_harvest(x_f64, fs, fp, f0_floor, f0_ceil)
        })?,
    };

    cleanup_f0_inplace(&mut f0, fp, f0_floor, f0_ceil);

    // If there is no voiced pitch, retry with the other estimator: an all-zero estimator would
    // hit the passthrough branch below with no error (see `world_f0_method`).
    if f0.iter().all(|hz| *hz <= 0.0) {
        let alternative = match world_f0_method() {
            WorldF0Method::Harvest => WorldF0Method::Dio,
            WorldF0Method::Dio => WorldF0Method::Harvest,
        };
        let retried = match alternative {
            WorldF0Method::Dio => {
                compute_f0_with_positions_dio_stonemask(x_f64, fs, fp, f0_floor, f0_ceil)
            }
            WorldF0Method::Harvest => {
                compute_f0_with_positions_harvest(x_f64, fs, fp, f0_floor, f0_ceil)
            }
        };
        if let Ok((positions, mut retry_f0)) = retried {
            cleanup_f0_inplace(&mut retry_f0, fp, f0_floor, f0_ceil);
            if retry_f0.iter().any(|hz| *hz > 0.0) {
                return vocode_with_f0(
                    x_f64,
                    fs,
                    fp,
                    f0_floor,
                    f0_ceil,
                    abs_time_start_sec,
                    frame_at_time,
                    positions,
                    retry_f0,
                );
            }
        }
    }

    vocode_with_f0(
        x_f64,
        fs,
        fp,
        f0_floor,
        f0_ceil,
        abs_time_start_sec,
        frame_at_time,
        temporal_positions,
        f0,
    )
}

/// Completes CHEAPTRICK / D4C / Synthesis with the given (timestamps, estimator f0) pair. Three
/// things, three sources: envelope/aperiodicity use the estimator f0 (gaps filled from the pitch
/// line), the excitation uses the pitch line's target, dry/wet uses whether the pitch line has a
/// value (see `hand_back_unpitched_frames` and the docs page).
fn vocode_with_f0(
    x_f64: &[f64],
    fs: i32,
    fp: f64,
    f0_floor: f64,
    f0_ceil: f64,
    abs_time_start_sec: f64,
    frame_at_time: &impl Fn(f64) -> PitchFrame,
    temporal_positions: Vec<f64>,
    mut f0: Vec<f64>,
) -> Result<Vec<f64>, String> {
    cleanup_f0_inplace(&mut f0, fp, f0_floor, f0_ceil);
    if f0.is_empty() {
        // No frame grid at all; passthrough.
        return Ok(x_f64.to_vec());
    }
    let f0_len_i32: i32 = f0
        .len()
        .try_into()
        .map_err(|_| "WORLD: f0 too long".to_string())?;

    // 1) Collect per-frame shift instructions (single source: the project pitch line) and fill
    //    short holes.
    let mut frames: Vec<PitchFrame> = temporal_positions
        .iter()
        .map(|t| frame_at_time(abs_time_start_sec + t))
        .collect();
    close_pitch_gaps(&mut frames, fp);
    let pitched: Vec<bool> = frames.iter().map(PitchFrame::is_pitched).collect();
    if !pitched.iter().any(|&p| p) {
        // No pitch in the whole segment => nothing to shift. Return as is (no CheapTrick/D4C/
        // Synthesis, and sibilants are not resynthesized by WORLD).
        return Ok(x_f64.to_vec());
    }

    // 2) f0 for envelope analysis: estimator first, missed frames filled from the pitch line.
    let analysis_f0: Vec<f64> = f0
        .iter()
        .zip(&frames)
        .map(|(&estimated, frame)| {
            if estimated > 0.0 {
                estimated
            } else {
                midi_to_hz(frame.source_midi)
                    .clamp(f0_floor.max(1.0), f0_ceil.max(f0_floor.max(1.0)))
            }
        })
        .collect();

    // 3) Synthesis excitation: the absolute target pitch. Values above Nyquist would create
    //    nonexistent harmonics, so clamp by sample rate (lower bound only guards 0, 10% headroom).
    let nyquist = 0.45 * f64::from(fs.max(1));
    let synthesis_f0: Vec<f64> = frames
        .iter()
        .map(|frame| {
            if frame.is_pitched() {
                midi_to_hz(frame.target_midi).clamp(1.0, nyquist)
            } else {
                0.0
            }
        })
        .collect();

    // CheapTrick options.
    let mut ct_opt = CheapTrickOption {
        q1: -0.15,
        f0_floor: f0_floor.max(20.0),
        fft_size: 0,
    };
    unsafe { InitializeCheapTrickOption(fs, &mut ct_opt as *mut CheapTrickOption) };
    ct_opt.f0_floor = f0_floor.max(20.0);

    let fft_size = unsafe { GetFFTSizeForCheapTrick(fs, &ct_opt as *const CheapTrickOption) };
    if fft_size <= 0 {
        return Err("WORLD: invalid fft_size".to_string());
    }
    ct_opt.fft_size = fft_size;

    let spec_bins = (fft_size as usize / 2) + 1;

    // Allocate spectrogram and aperiodicity as 2D arrays.
    let mut spectrogram = vec![0.0f64; f0.len() * spec_bins];
    let mut sp_ptrs: Vec<*mut f64> = spectrogram
        .chunks_exact_mut(spec_bins)
        .map(|row| row.as_mut_ptr())
        .collect();

    unsafe {
        CheapTrick(
            x_f64.as_ptr(),
            x_f64
                .len()
                .try_into()
                .map_err(|_| "WORLD: input too long".to_string())?,
            fs,
            temporal_positions.as_ptr(),
            analysis_f0.as_ptr(),
            f0_len_i32,
            &ct_opt as *const CheapTrickOption,
            sp_ptrs.as_mut_ptr(),
        );
    }

    let mut d4c_opt = D4COption { threshold: 0.85 };
    unsafe { InitializeD4COption(&mut d4c_opt as *mut D4COption) };

    let mut aperiodicity = vec![0.0f64; f0.len() * spec_bins];
    let mut ap_ptrs: Vec<*mut f64> = aperiodicity
        .chunks_exact_mut(spec_bins)
        .map(|row| row.as_mut_ptr())
        .collect();

    unsafe {
        D4C(
            x_f64.as_ptr(),
            x_f64
                .len()
                .try_into()
                .map_err(|_| "WORLD: input too long".to_string())?,
            fs,
            temporal_positions.as_ptr(),
            analysis_f0.as_ptr(),
            f0_len_i32,
            fft_size,
            &d4c_opt as *const D4COption,
            ap_ptrs.as_mut_ptr(),
        );
    }

    // Synthesis.
    let y_length: i32 = x_f64
        .len()
        .try_into()
        .map_err(|_| "WORLD: output too long".to_string())?;
    let mut y = vec![0.0f64; x_f64.len()];

    unsafe {
        Synthesis(
            synthesis_f0.as_ptr(),
            f0_len_i32,
            sp_ptrs.as_ptr() as *const *const f64,
            ap_ptrs.as_ptr() as *const *const f64,
            fft_size,
            fp,
            fs,
            y_length,
            y.as_mut_ptr(),
        );
    }

    // 4) Dry/wet: frames without a pitch-line value are mixed back unchanged.
    let mut out = y;
    if crate::log_policy::probes_enabled() {
        let pitched_n = pitched.iter().filter(|&&b| b).count();
        log::warn!(
            "WORLD vocoder: pitched_ratio={:.3} f0_len={} fp_ms={:.3}",
            (pitched_n as f64) / (pitched.len().max(1) as f64),
            pitched.len(),
            fp
        );
    }
    hand_back_unpitched_frames(&mut out, x_f64, &pitched, fp, fs);

    Ok(out)
}

/// Default maximum chunk duration (seconds); override with `HIFISHIFTER_WORLD_CHUNK_SEC`.
const WORLD_CHUNK_SEC_DEFAULT: f64 = 6.0;

/// Default overlap (seconds) of adjacent chunks, i.e. the crossfade length; override with
/// `HIFISHIFTER_WORLD_OVERLAP_SEC`.
const WORLD_OVERLAP_SEC_DEFAULT: f64 = 0.10;

/// Input normalization coefficients `(mean, scale)` computed once for the whole segment. Global
/// (not per chunk) so chunk boundaries have no DC / gain step (see the docs page).
fn world_input_normalization(mono_pcm: &[f32]) -> (f64, f64) {
    if mono_pcm.is_empty() {
        return (0.0, 1.0);
    }
    let mut mean = 0.0f64;
    for &v in mono_pcm {
        mean += v as f64;
    }
    mean /= mono_pcm.len() as f64;
    if !mean.is_finite() {
        mean = 0.0;
    }

    let mut max_abs = 0.0f64;
    for &v in mono_pcm {
        let a = ((v as f64) - mean).abs();
        if a.is_finite() && a > max_abs {
            max_abs = a;
        }
    }
    let scale = if max_abs.is_finite() && max_abs > 1.0 {
        (1.0 / max_abs).clamp(0.0, 1.0)
    } else {
        1.0
    };
    (mean, scale)
}

/// WORLD vocoder pitch shift, chunked to bound peak memory. `start_sec` is the absolute
/// timeline time of `mono_pcm[0]`.
///
/// `frame_at_time` is the only entry of shift instructions: given an absolute time it returns
/// the frame's source and target pitch (see [`PitchFrame`]); do not pass a semitone count.
///
/// Seams: each chunk's analysis window extends by `overlap_len` (analysis needs context), but
/// only the core region is overlap-added into the output with the equal-power windows of
/// [`crate::seam`] and normalized by the weight sum. Each chunk calls batch `Synthesis`
/// independently (deterministic, cacheable); see the docs page for why not a streaming synth.
pub fn vocode_pitch_shift_chunked<F>(
    mono_pcm: &[f32],
    sample_rate: u32,
    start_sec: f64,
    frame_period_ms: f64,
    f0_floor: f64,
    f0_ceil: f64,
    frame_at_time: F,
) -> Result<Vec<f32>, String>
where
    F: Fn(f64) -> PitchFrame,
{
    if mono_pcm.is_empty() {
        return Ok(vec![]);
    }

    let sr = sample_rate.max(1) as i32;
    let total_frames = mono_pcm.len();

    let chunk_sec = env_f64("HIFISHIFTER_WORLD_CHUNK_SEC")
        .unwrap_or(WORLD_CHUNK_SEC_DEFAULT)
        .max(0.1);
    let overlap_sec = env_f64("HIFISHIFTER_WORLD_OVERLAP_SEC")
        .unwrap_or(WORLD_OVERLAP_SEC_DEFAULT)
        .max(0.0);

    let chunk_len = (chunk_sec * (sample_rate as f64)).round().max(1.0) as usize;
    // Overlap must be strictly smaller than the chunk length (else `step` is 0 -> infinite loop).
    let overlap_len =
        ((overlap_sec * (sample_rate as f64)).round().max(0.0) as usize).min(chunk_len - 1);
    let step = (chunk_len - overlap_len).max(1);

    // Global normalization: computed once for the whole segment (see `world_input_normalization`).
    let (mean, scale) = world_input_normalization(mono_pcm);

    let mut out = vec![0.0f32; total_frames];
    let mut wsum = vec![0.0f32; total_frames];

    // Reuse buffers outside the loop: long material has many chunks.
    let mut win: Vec<f32> = Vec::with_capacity(chunk_len);
    let mut x_f64: Vec<f64> = Vec::with_capacity(chunk_len + overlap_len * 2);
    let mut seg_f32: Vec<f32> = Vec::with_capacity(chunk_len);

    let mut chunk_start = 0usize;
    while chunk_start < total_frames {
        let chunk_end = (chunk_start + chunk_len).min(total_frames);
        let pad_start = chunk_start.saturating_sub(overlap_len);
        let pad_end = (chunk_end + overlap_len).min(total_frames);

        x_f64.clear();
        x_f64.extend(
            mono_pcm[pad_start..pad_end]
                .iter()
                .map(|&v| clamp11(((v as f64) - mean) * scale)),
        );

        let abs_time_start_sec = start_sec + (pad_start as f64) / (sample_rate as f64);
        let y = vocode_one(
            &x_f64,
            sr,
            frame_period_ms,
            f0_floor,
            f0_ceil,
            abs_time_start_sec,
            &frame_at_time,
        )?;
        if y.len() != x_f64.len() {
            return Err("WORLD: chunk output length mismatch".to_string());
        }

        // Core region only: analysis used the pad, but the output takes [chunk_start, chunk_end).
        let central_start = chunk_start - pad_start;
        let core_len = chunk_end - chunk_start;

        let fade_in = if chunk_start == 0 { 0 } else { overlap_len };
        let fade_out = if chunk_end >= total_frames {
            0
        } else {
            overlap_len
        };
        crate::seam::chunk_window(
            core_len,
            fade_in,
            fade_out,
            crate::seam::FadeShape::EqualPower,
            &mut win,
        );

        seg_f32.clear();
        seg_f32.extend(
            y[central_start..central_start + core_len]
                .iter()
                .map(|&v| clamp11(v) as f32),
        );
        crate::seam::overlap_add(&mut out, &mut wsum, chunk_start, &seg_f32, &win);

        // Report in-clip render progress (per chunk), only when this pass registered a progress
        // callback (the export path has none; cost is one existence check).
        crate::renderer::progress::report_unit_progress_current(
            chunk_end as f64 / total_frames.max(1) as f64,
        );

        if chunk_end >= total_frames {
            break;
        }
        chunk_start += step;
    }

    // Normalize by the weight sum. The core regions cover the whole segment without gaps
    // (`step < chunk_len`), so `wsum ~ 1` except at the ends; this also absorbs float error.
    crate::seam::normalize_by_wsum(&mut out, &wsum);
    Ok(out)
}

#[cfg(test)]
mod tests;
