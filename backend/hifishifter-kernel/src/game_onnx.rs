//! ONNX inference for GAME auto note chunking (OpenVPI Generative Adaptive MIDI Extractor).
//!
//! Design notes: docs/backend/hifishifter-kernel/game_onnx.md

use crate::sync::MutexExt;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// GAME model sample rate.
pub const GAME_SAMPLE_RATE: u32 = 44_100;
/// Time per GAME model frame, seconds.
pub const GAME_TIMESTEP_SEC: f64 = 0.01;
/// Samples per frame (44_100 × 0.01).
pub const GAME_HOP_SAMPLES: usize = 441;
/// Longest audio slice (samples) per model run, so long media does not exhaust memory.
pub const GAME_MAX_CHUNK_SAMPLES: usize = 50 * GAME_SAMPLE_RATE as usize;
/// Model algorithm identifier; bump it when the tensor flow or post-processing changes.
pub const GAME_ALGORITHM: &str = "game_d3pm_v1";
pub const GAME_ALGORITHM_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize)]
pub struct GameConfig {
    pub samplerate: u32,
    pub timestep: f64,
    #[serde(default)]
    pub languages: Option<serde_json::Value>,
    #[serde(default = "default_loop")]
    pub r#loop: bool,
    #[serde(default = "default_embedding_dim")]
    pub embedding_dim: usize,
}

fn default_loop() -> bool {
    true
}

fn default_embedding_dim() -> usize {
    128
}

impl Default for GameConfig {
    fn default() -> Self {
        Self {
            samplerate: GAME_SAMPLE_RATE,
            timestep: GAME_TIMESTEP_SEC,
            languages: None,
            r#loop: true,
            embedding_dim: default_embedding_dim(),
        }
    }
}

/// One note/rest event from GAME (source-domain seconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameNoteEvent {
    pub start_sec: f64,
    pub end_sec: f64,
    /// MIDI pitch; rests keep the model estimate, but the UI must not use it when `voiced=false`.
    pub midi_note: f32,
    pub voiced: bool,
}

/// One GAME inference result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameAnalysis {
    pub algorithm: String,
    pub algorithm_version: u32,
    pub events: Vec<GameNoteEvent>,
}

impl GameAnalysis {
    pub fn new(events: Vec<GameNoteEvent>) -> Self {
        Self {
            algorithm: GAME_ALGORITHM.to_string(),
            algorithm_version: GAME_ALGORITHM_VERSION,
            events,
        }
    }
}

/// Parses `config.json` in the model directory.
pub fn read_config(model_dir: &Path) -> Result<GameConfig, String> {
    let path = model_dir.join("config.json");
    let raw = std::fs::read_to_string(&path)
        .map_err(|error| format!("failed to read GAME config {}: {error}", path.display()))?;
    let config: GameConfig = serde_json::from_str(&raw)
        .map_err(|error| format!("invalid GAME config {}: {error}", path.display()))?;
    if config.samplerate != GAME_SAMPLE_RATE {
        return Err(format!(
            "unsupported GAME sample rate {} (expected {})",
            config.samplerate, GAME_SAMPLE_RATE
        ));
    }
    if !(config.timestep.is_finite() && (config.timestep - GAME_TIMESTEP_SEC).abs() < 1e-9) {
        return Err(format!(
            "unsupported GAME timestep {} (expected {})",
            config.timestep, GAME_TIMESTEP_SEC
        ));
    }
    Ok(config)
}

fn required_models(dir: &Path) -> [(&'static str, PathBuf); 5] {
    [
        ("encoder.onnx", dir.join("encoder.onnx")),
        ("segmenter.onnx", dir.join("segmenter.onnx")),
        ("estimator.onnx", dir.join("estimator.onnx")),
        ("bd2dur.onnx", dir.join("bd2dur.onnx")),
        ("dur2bd.onnx", dir.join("dur2bd.onnx")),
    ]
}

/// Whether the model directory is complete (loads no ONNX session; startup diagnostics only).
pub fn models_present(dir: &Path) -> bool {
    dir.join("config.json").is_file() && required_models(dir).iter().all(|(_, path)| path.is_file())
}

/// Resamples PCM to mono 44.1 kHz and returns the samples.
///
/// GAME's mel front end runs inside the model; callers only supply a mono waveform. It
/// reuses the kernel's existing linear resampler instead of a second DSP copy.
pub fn prepare_mono_44k(
    interleaved: &[f32],
    channels: usize,
    sample_rate: u32,
) -> Result<Vec<f32>, String> {
    if channels == 0 || interleaved.len() < channels {
        return Err("empty or invalid PCM".into());
    }
    let frames = interleaved.len() / channels;
    let mut mono = Vec::with_capacity(frames);
    for frame in 0..frames {
        let base = frame * channels;
        let mut sum = 0.0f32;
        for channel in 0..channels {
            sum += interleaved[base + channel];
        }
        mono.push(sum / channels as f32);
    }
    if sample_rate == GAME_SAMPLE_RATE {
        return Ok(mono);
    }
    // `linear_resample_interleaved` takes interleaved multichannel; `channels=1` works for mono.
    let resampled =
        crate::mixdown::linear_resample_interleaved(&mono, 1, sample_rate, GAME_SAMPLE_RATE);
    Ok(resampled)
}

/// Splits long audio at silences into chunks within the model limit.
///
/// This is a compute boundary, not a note boundary: chunks run independently and are stitched
/// back by source-domain seconds. With no silence found it hard-cuts at the chunk limit.
pub fn split_waveform(waveform: &[f32]) -> Vec<(usize, usize)> {
    if waveform.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < waveform.len() {
        let end = (start + GAME_MAX_CHUNK_SAMPLES).min(waveform.len());
        if end == waveform.len() {
            out.push((start, end));
            break;
        }
        // Find the lowest-energy 10 ms window in the last 10% to avoid cutting mid-sound.
        let search_start = start + (end - start) * 9 / 10;
        let mut best = end;
        let mut best_energy = f64::INFINITY;
        let mut cursor = search_start;
        while cursor + GAME_HOP_SAMPLES <= end {
            let energy = waveform[cursor..cursor + GAME_HOP_SAMPLES]
                .iter()
                .map(|sample| (*sample as f64) * (*sample as f64))
                .sum::<f64>();
            if energy < best_energy {
                best_energy = energy;
                best = cursor + GAME_HOP_SAMPLES / 2;
            }
            cursor += GAME_HOP_SAMPLES;
        }
        if best <= start {
            best = end;
        }
        out.push((start, best));
        start = best;
    }
    out
}

/// GAME inference parameters. Defaults match OpenVPI `GameInfer`: D3PM 8 steps, boundary
/// threshold 0.2, boundary local-maximum radius 2 frames, voiced threshold 0.2.
#[derive(Debug, Clone, Copy)]
pub struct GameInferenceConfig {
    pub d3pm_steps: usize,
    pub seg_threshold: f32,
    pub seg_radius: i64,
    pub est_threshold: f32,
}

impl Default for GameInferenceConfig {
    fn default() -> Self {
        Self {
            d3pm_steps: 8,
            seg_threshold: 0.2,
            seg_radius: 2,
            est_threshold: 0.2,
        }
    }
}

/// Builds the D3PM sampling time sequence: from 0 (pure noise) to 1 (clean data).
pub fn d3pm_timesteps(steps: usize) -> Vec<f32> {
    let steps = steps.max(1);
    (0..steps).map(|step| step as f32 / steps as f32).collect()
}

#[cfg(feature = "onnx")]
mod ort_impl {
    use super::*;
    use ort::session::Session;
    use ort::value::Tensor;
    use std::sync::{Mutex, OnceLock};

    struct GameSessions {
        encoder: Session,
        segmenter: Session,
        estimator: Session,
        bd2dur: Session,
    }

    impl GameSessions {
        fn load(dir: &Path) -> Result<Self, String> {
            let load = |name: &str| -> Result<Session, String> {
                let path = dir.join(name);
                let (session, _ep) = crate::vocoder_ort_session::build_ort_session(
                    &path,
                    crate::vocoder_ort_session::OrtSessionRole::Game,
                )?;
                Ok(session)
            };
            Ok(Self {
                encoder: load("encoder.onnx")?,
                segmenter: load("segmenter.onnx")?,
                estimator: load("estimator.onnx")?,
                bd2dur: load("bd2dur.onnx")?,
            })
        }
    }

    static SESSIONS: OnceLock<Mutex<Option<(PathBuf, GameSessions)>>> = OnceLock::new();

    fn sessions_for(dir: &Path) -> Result<(), String> {
        let slot = SESSIONS.get_or_init(|| Mutex::new(None));
        let mut guard = slot.lock_or_recover();
        if guard
            .as_ref()
            .is_some_and(|(cached_dir, _)| cached_dir == dir)
        {
            return Ok(());
        }
        let sessions = GameSessions::load(dir)?;
        *guard = Some((dir.to_path_buf(), sessions));
        Ok(())
    }

    fn with_sessions<T>(
        dir: &Path,
        f: impl FnOnce(&mut GameSessions) -> Result<T, String>,
    ) -> Result<T, String> {
        sessions_for(dir)?;
        let slot = SESSIONS
            .get()
            .ok_or("GAME model sessions are not initialized")?;
        let mut guard = slot.lock_or_recover();
        let (_, sessions) = guard.as_mut().ok_or("GAME model sessions are not loaded")?;
        f(sessions)
    }

    fn extract_bool(value: &ort::value::DynValue) -> Result<Vec<bool>, String> {
        let (_, data) = value
            .try_extract_tensor::<bool>()
            .map_err(|error| format!("extract GAME bool tensor: {error}"))?;
        Ok(data.to_vec())
    }

    fn extract_f32(value: &ort::value::DynValue) -> Result<Vec<f32>, String> {
        let (_, data) = value
            .try_extract_tensor::<f32>()
            .map_err(|error| format!("extract GAME f32 tensor: {error}"))?;
        Ok(data.to_vec())
    }

    /// Runs one full GAME inference. `waveform` must be 44.1 kHz mono.
    pub fn infer_waveform(
        dir: &Path,
        waveform: &[f32],
        inference: GameInferenceConfig,
    ) -> Result<Vec<GameNoteEvent>, String> {
        if waveform.is_empty() {
            return Ok(Vec::new());
        }
        with_sessions(dir, |sessions| {
            let mut all = Vec::new();
            for (start, end) in split_waveform(waveform) {
                let chunk = &waveform[start..end];
                let chunk_events = infer_chunk(
                    &mut sessions.encoder,
                    &mut sessions.segmenter,
                    &mut sessions.bd2dur,
                    &mut sessions.estimator,
                    chunk,
                    start as f64 / GAME_SAMPLE_RATE as f64,
                    inference,
                )?;
                all.extend(chunk_events);
            }
            Ok(normalize_events(all))
        })
    }

    fn infer_chunk(
        encoder: &mut Session,
        segmenter: &mut Session,
        bd2dur: &mut Session,
        estimator: &mut Session,
        waveform: &[f32],
        chunk_start_sec: f64,
        inference: GameInferenceConfig,
    ) -> Result<Vec<GameNoteEvent>, String> {
        let duration = waveform.len() as f32 / GAME_SAMPLE_RATE as f32;
        let duration_tensor = Tensor::from_array(([1usize], vec![duration]))
            .map_err(|error| format!("build GAME duration tensor: {error}"))?;
        let waveform_tensor = Tensor::from_array((
            [1usize, waveform.len()],
            waveform.to_vec().into_boxed_slice(),
        ))
        .map_err(|error| format!("build GAME waveform tensor: {error}"))?;

        let input_names: Vec<String> = encoder
            .inputs()
            .iter()
            .map(|input| input.name().to_string())
            .collect();
        let mut encoder_inputs = Vec::with_capacity(input_names.len());
        for name in &input_names {
            match name.as_str() {
                "waveform" => encoder_inputs.push((
                    name.clone(),
                    Tensor::from_array((
                        [1usize, waveform.len()],
                        waveform.to_vec().into_boxed_slice(),
                    ))
                    .map_err(|error| format!("build GAME waveform input: {error}"))?,
                )),
                "duration" => encoder_inputs.push((name.clone(), duration_tensor.clone())),
                other => {
                    return Err(format!(
                        "unsupported GAME encoder input '{other}' (expected waveform/duration)"
                    ))
                }
            }
        }
        let encoder_outputs = encoder
            .run(vec![
                ("waveform".to_string(), waveform_tensor.upcast()),
                ("duration".to_string(), duration_tensor.upcast()),
            ])
            .map_err(|error| format!("GAME encoder failed: {error}"))?;
        let x_seg = extract_f32(
            encoder_outputs
                .get("x_seg")
                .ok_or("GAME encoder did not produce x_seg")?,
        )?;
        let x_est = extract_f32(
            encoder_outputs
                .get("x_est")
                .ok_or("GAME encoder did not produce x_est")?,
        )?;
        let mask_t = extract_bool(
            encoder_outputs
                .get("maskT")
                .ok_or("GAME encoder did not produce maskT")?,
        )?;
        let t = mask_t.len();
        if t == 0 || x_seg.len() % t != 0 || x_est.len() % t != 0 {
            return Err(format!(
                "GAME encoder shape mismatch: maskT={t}, x_seg={}, x_est={}",
                x_seg.len(),
                x_est.len()
            ));
        }
        let channels = x_seg.len() / t;

        let mut previous_boundaries = vec![false; t];
        let mut boundaries = previous_boundaries.clone();
        let segmenter_input_names: Vec<String> = segmenter
            .inputs()
            .iter()
            .map(|input| input.name().to_string())
            .collect();
        for step in d3pm_timesteps(inference.d3pm_steps) {
            let x_seg_tensor =
                Tensor::from_array(([1usize, t, channels], x_seg.clone().into_boxed_slice()))
                    .map_err(|error| format!("build GAME x_seg tensor: {error}"))?;
            let mask_tensor = Tensor::from_array(([1usize, t], mask_t.clone().into_boxed_slice()))
                .map_err(|error| format!("build GAME maskT tensor: {error}"))?;
            let known_tensor = Tensor::from_array(([1usize, t], vec![false; t].into_boxed_slice()))
                .map_err(|error| format!("build GAME known_boundaries tensor: {error}"))?;
            let previous_tensor =
                Tensor::from_array(([1usize, t], previous_boundaries.clone().into_boxed_slice()))
                    .map_err(|error| format!("build GAME prev_boundaries tensor: {error}"))?;
            let threshold_tensor = Tensor::from_array(((), vec![inference.seg_threshold]))
                .map_err(|error| format!("build GAME segmenter threshold: {error}"))?;
            let radius_tensor = Tensor::from_array(((), vec![inference.seg_radius]))
                .map_err(|error| format!("build GAME segmenter radius: {error}"))?;
            let t_tensor = Tensor::from_array(([1usize], vec![step]))
                .map_err(|error| format!("build GAME segmenter timestep: {error}"))?;
            let language_tensor = Tensor::from_array(([1usize], vec![0i64]))
                .map_err(|error| format!("build GAME segmenter language: {error}"))?;

            let mut inputs = Vec::with_capacity(segmenter_input_names.len());
            for name in &segmenter_input_names {
                let tensor = match name.as_str() {
                    "x_seg" => x_seg_tensor.clone().upcast(),
                    "maskT" => mask_tensor.clone().upcast(),
                    "known_boundaries" => known_tensor.clone().upcast(),
                    "prev_boundaries" => previous_tensor.clone().upcast(),
                    "threshold" => threshold_tensor.clone().upcast(),
                    "radius" => radius_tensor.clone().upcast(),
                    "t" => t_tensor.clone().upcast(),
                    "language" => language_tensor.clone().upcast(),
                    other => return Err(format!("unsupported GAME segmenter input '{other}'")),
                };
                inputs.push((name.clone(), tensor));
            }
            let outputs = segmenter
                .run(inputs)
                .map_err(|error| format!("GAME segmenter failed at t={step}: {error}"))?;
            let raw = extract_bool(
                outputs
                    .get("boundaries")
                    .ok_or("GAME segmenter did not produce boundaries")?,
            )?;
            if raw.len() != t {
                return Err(format!(
                    "GAME segmenter returned {} boundaries for {t} frames",
                    raw.len()
                ));
            }
            previous_boundaries = raw;
            boundaries = previous_boundaries.clone();
        }

        let boundary_tensor =
            Tensor::from_array(([1usize, t], boundaries.clone().into_boxed_slice()))
                .map_err(|error| format!("build GAME boundaries tensor: {error}"))?;
        let mask_tensor = Tensor::from_array(([1usize, t], mask_t.clone().into_boxed_slice()))
            .map_err(|error| format!("build GAME maskT tensor: {error}"))?;
        let bd_outputs = bd2dur
            .run(vec![
                ("boundaries".to_string(), boundary_tensor.upcast()),
                ("maskT".to_string(), mask_tensor.upcast()),
            ])
            .map_err(|error| format!("GAME bd2dur failed: {error}"))?;
        let durations = extract_f32(
            bd_outputs
                .get("durations")
                .ok_or("GAME bd2dur did not produce durations")?,
        )?;
        let mask_n = extract_bool(
            bd_outputs
                .get("maskN")
                .ok_or("GAME bd2dur did not produce maskN")?,
        )?;
        let n = durations.len().min(mask_n.len());
        if n == 0 {
            return Ok(Vec::new());
        }
        let mask_n_tensor =
            Tensor::from_array(([1usize, n], mask_n[..n].to_vec().into_boxed_slice()))
                .map_err(|error| format!("build GAME maskN tensor: {error}"))?;
        let x_est_tensor = Tensor::from_array(([1usize, t, channels], x_est.into_boxed_slice()))
            .map_err(|error| format!("build GAME x_est tensor: {error}"))?;
        let boundaries_tensor = Tensor::from_array(([1usize, t], boundaries.into_boxed_slice()))
            .map_err(|error| format!("build GAME estimator boundaries: {error}"))?;
        let mask_tensor = Tensor::from_array(([1usize, t], mask_t.into_boxed_slice()))
            .map_err(|error| format!("build GAME estimator maskT: {error}"))?;
        let est_threshold = Tensor::from_array(((), vec![inference.est_threshold]))
            .map_err(|error| format!("build GAME estimator threshold: {error}"))?;
        let est_outputs = estimator
            .run(vec![
                ("x_est".to_string(), x_est_tensor.upcast()),
                ("boundaries".to_string(), boundaries_tensor.upcast()),
                ("maskT".to_string(), mask_tensor.upcast()),
                ("maskN".to_string(), mask_n_tensor.upcast()),
                ("threshold".to_string(), est_threshold.upcast()),
            ])
            .map_err(|error| format!("GAME estimator failed: {error}"))?;
        let presence = extract_bool(
            est_outputs
                .get("presence")
                .ok_or("GAME estimator did not produce presence")?,
        )?;
        let scores = extract_f32(
            est_outputs
                .get("scores")
                .ok_or("GAME estimator did not produce scores")?,
        )?;
        Ok(notes_from_outputs(
            &durations,
            &presence,
            &scores,
            chunk_start_sec,
        ))
    }
}

#[cfg(feature = "onnx")]
pub use ort_impl::infer_waveform;

/// Converts the model's frame-level boundaries / notes to source-domain second events.
///
/// `durations` are per-note durations (seconds); `presence` marks voiced; `scores` are MIDI
/// pitches. `chunk_start_sec` is the slice's start in the source domain.
pub fn notes_from_outputs(
    durations: &[f32],
    presence: &[bool],
    scores: &[f32],
    chunk_start_sec: f64,
) -> Vec<GameNoteEvent> {
    let mut out = Vec::new();
    let count = durations.len().min(scores.len());
    let mut cursor = chunk_start_sec.max(0.0);
    for index in 0..count {
        let duration = durations[index] as f64;
        if !(duration.is_finite() && duration > 0.0) {
            continue;
        }
        let start = cursor;
        let end = start + duration;
        cursor = end;
        out.push(GameNoteEvent {
            start_sec: start,
            end_sec: end,
            midi_note: scores[index],
            voiced: presence.get(index).copied().unwrap_or(false),
        });
    }
    out
}

/// Drops zero-width and overlapping events; `voiced=false` rest events are kept.
///
/// Input order: callers (`infer_waveform`) concatenate chunks in order, so events are already
/// ascending by `start_sec`; only the last event of `out` is compared, and unordered input is
/// outside the contract. Overlap: an event overlapping the previous one is dropped whole (the
/// previous is kept); nothing is truncated.
pub fn normalize_events(events: Vec<GameNoteEvent>) -> Vec<GameNoteEvent> {
    // Explicit annotation: `previous.end_sec` below is accessed before any push, so the element
    // type must be annotated to be inferred.
    let mut out: Vec<GameNoteEvent> = Vec::new();
    for event in events {
        if !(event.end_sec > event.start_sec + 1e-9) {
            continue;
        }
        if let Some(previous) = out.last_mut() {
            if event.start_sec < previous.end_sec - 1e-9 {
                // Overlaps the previous event: keep the previous, drop this one.
                continue;
            }
        }
        out.push(event);
    }
    out
}

/// Converts note events to the contiguous ranges the frontend chunks need.
///
/// Keeps voiced events only. Rests are not filled in here (silence is not a syllable); the
/// caller decides whether to add them for continuous display coverage.
pub fn voiced_spans(events: &[GameNoteEvent]) -> Vec<(f64, f64, f32)> {
    let mut spans: Vec<(f64, f64, f32)> = events
        .iter()
        .filter(|event| event.voiced && event.end_sec.is_finite() && event.start_sec.is_finite())
        .map(|event| (event.start_sec, event.end_sec, event.midi_note))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    spans
}

/// Full-source voiced note intervals. Persisted analysis and GAME baselines
/// must consume this; a Clip's audible window is only a projection filter.
pub fn full_source_voiced_spans(events: &[GameNoteEvent]) -> Vec<(f64, f64, f32)> {
    voiced_spans(events)
}

/// Display-only projection of full-source GAME events into an audible window.
///
/// This helper must never be used to persist analysis spans or GAME baselines:
/// clipping a note's source boundary destroys the identity that user edits,
/// reanalysis merges and truncated blocks rely on.
pub fn syllable_spans_for_window(
    events: &[GameNoteEvent],
    window_start_sec: f64,
    window_end_sec: f64,
) -> Vec<(f64, f64, f32)> {
    if !(window_start_sec.is_finite()
        && window_end_sec.is_finite()
        && window_end_sec > window_start_sec + 1e-12)
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (source_start, source_end, note) in full_source_voiced_spans(events) {
        let start = source_start.max(window_start_sec).min(window_end_sec);
        let end = source_end.max(window_start_sec).min(window_end_sec);
        if end > start + 1e-12 {
            out.push((start, end, note));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

#[derive(Clone, PartialEq, Eq)]
struct GameFileStamp {
    path: PathBuf,
    bytes: u64,
    modified: Option<std::time::SystemTime>,
}

impl GameFileStamp {
    fn read(path: &Path) -> Result<Self, String> {
        let metadata = std::fs::metadata(path)
            .map_err(|error| format!("GAME source/model metadata {}: {error}", path.display()))?;
        Ok(Self {
            path: path.canonicalize().unwrap_or_else(|_| path.to_path_buf()),
            bytes: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct GameSourceKey {
    source: GameFileStamp,
    models: Vec<GameFileStamp>,
    inference: (usize, u32, i64, u32),
}

impl GameSourceKey {
    fn read(source: &Path, models: &Path, inference: GameInferenceConfig) -> Result<Self, String> {
        let models = [
            "config.json",
            "encoder.onnx",
            "segmenter.onnx",
            "estimator.onnx",
            "bd2dur.onnx",
            "dur2bd.onnx",
        ]
        .iter()
        .map(|file| GameFileStamp::read(&models.join(file)))
        .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            source: GameFileStamp::read(source)?,
            models,
            inference: (
                inference.d3pm_steps,
                inference.seg_threshold.to_bits(),
                inference.seg_radius,
                inference.est_threshold.to_bits(),
            ),
        })
    }
}

const GAME_CACHE_SOURCES: usize = 128;
const GAME_CACHE_EVENTS: usize = 100_000;

#[derive(Default)]
struct GameSourceCache {
    entries: std::collections::VecDeque<(GameSourceKey, Vec<GameNoteEvent>)>,
    event_count: usize,
}

impl GameSourceCache {
    fn get_or_compute(
        &mut self,
        key: GameSourceKey,
        compute: impl FnOnce() -> Result<Vec<GameNoteEvent>, String>,
    ) -> Result<Vec<GameNoteEvent>, String> {
        if let Some(index) = self.entries.iter().position(|(stored, _)| stored == &key) {
            let entry = self.entries.remove(index).unwrap();
            let result = entry.1.clone();
            self.entries.push_back(entry);
            return Ok(result);
        }
        let result = compute()?;
        if result.len() > GAME_CACHE_EVENTS {
            return Ok(result);
        }
        while self.entries.len() >= GAME_CACHE_SOURCES
            || self.event_count + result.len() > GAME_CACHE_EVENTS
        {
            let Some((_, evicted)) = self.entries.pop_front() else {
                break;
            };
            self.event_count -= evicted.len();
        }
        self.event_count += result.len();
        self.entries.push_back((key, result.clone()));
        Ok(result)
    }
}

/// Analyze a source once and reuse its events for all Clip windows/takes that
/// reference it. Cache only note events, with bounded memory and file/model stamps.
pub fn analyze_source_file(
    source_path: &Path,
    model_dir: &Path,
    inference: GameInferenceConfig,
) -> Result<Vec<GameNoteEvent>, String> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<GameSourceCache>> =
        std::sync::OnceLock::new();
    let key = GameSourceKey::read(source_path, model_dir, inference)?;
    CACHE
        .get_or_init(|| std::sync::Mutex::new(GameSourceCache::default()))
        .lock_or_recover()
        .get_or_compute(key, || {
            analyze_source_file_uncached(source_path, model_dir, inference)
        })
}

/// Audio length limit per inference (seconds). GAME cost is ~O(T²) at 100 fps, and 50 s blocks
/// hung the GPU driver on a 4 GB card (see the docs page).
pub const GAME_MAX_WINDOW_SEC: f64 = 30.0;

/// Seconds of context added on each side of a window, since D3PM boundaries depend on context.
/// Only events that intersect the original window are kept, with their full bounds.
pub const GAME_WINDOW_PAD_SEC: f64 = 1.0;

/// Window cache keyed by content + range + model + inference parameters. It does not reuse
/// the `analyze_source_file` cache because that one is keyed by the whole source.
const GAME_CACHE_WINDOWS: usize = 256;
const GAME_CACHE_WINDOW_EVENTS: usize = 200_000;

#[derive(Default)]
struct GameWindowCache {
    entries: std::collections::VecDeque<(GameWindowKey, Vec<GameNoteEvent>)>,
    event_count: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct GameWindowKey {
    source: GameFileStamp,
    models: Vec<GameFileStamp>,
    inference: (usize, u32, i64, u32),
    /// Range quantized to milliseconds: two float readings of the same span must hit one key.
    start_ms: u64,
    end_ms: u64,
}

impl GameWindowCache {
    fn get(&mut self, key: &GameWindowKey) -> Option<Vec<GameNoteEvent>> {
        let index = self.entries.iter().position(|(stored, _)| stored == key)?;
        let entry = self.entries.remove(index)?;
        let events = entry.1.clone();
        self.entries.push_back(entry);
        Some(events)
    }

    fn insert(&mut self, key: GameWindowKey, events: Vec<GameNoteEvent>) {
        if events.len() > GAME_CACHE_WINDOW_EVENTS {
            return;
        }
        while self.entries.len() >= GAME_CACHE_WINDOWS
            || self.event_count + events.len() > GAME_CACHE_WINDOW_EVENTS
        {
            let Some((_, evicted)) = self.entries.pop_front() else {
                break;
            };
            self.event_count -= evicted.len();
        }
        self.event_count += events.len();
        self.entries.push_back((key, events));
    }
}

/// Content + range that failed twice in a row: no more retries, callers fall back to VAD.
/// Negative memory is needed because such failures are stable (see the docs page).
static GAME_UNPRODUCIBLE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();
static GAME_FAILURES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, u32>>,
> = std::sync::OnceLock::new();

fn game_unproducible() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    GAME_UNPRODUCIBLE.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn game_failures() -> &'static std::sync::Mutex<std::collections::HashMap<String, u32>> {
    GAME_FAILURES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Merges requested windows into the list of inference ranges.
///
/// Each item is `(inference start, inference end, covered original-window index range)`.
/// Windows are sorted by start and merged one by one; overlapping or adjacent ones (gap
/// < 2×pad) become one inference.
fn merge_windows(
    windows: &[(f64, f64)],
    pad_sec: f64,
    media_sec: f64,
) -> Vec<(f64, f64, Vec<usize>)> {
    let mut indexed: Vec<(f64, f64, usize)> = windows
        .iter()
        .enumerate()
        .filter(|(_, (start, end))| start.is_finite() && end.is_finite() && *end > *start + 1e-9)
        .map(|(index, (start, end))| (*start, *end, index))
        .collect();
    indexed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f64, f64, Vec<usize>)> = Vec::new();
    for (start, end, index) in indexed {
        let lo = (start - pad_sec).max(0.0).min(media_sec);
        let hi = (end + pad_sec).min(media_sec);
        if hi <= lo {
            continue;
        }
        match merged.last_mut() {
            Some((last_lo, last_hi, members)) if lo <= *last_hi + 1e-9 => {
                *last_hi = last_hi.max(hi);
                members.push(index);
                let _ = last_lo;
            }
            _ => merged.push((lo, hi, vec![index])),
        }
    }
    // A range over the limit is cut again; each piece keeps its own pad context.
    let mut out = Vec::new();
    for (lo, hi, members) in merged {
        if hi - lo <= GAME_MAX_WINDOW_SEC {
            out.push((lo, hi, members));
            continue;
        }
        let mut cursor = lo;
        while cursor < hi - 1e-9 {
            let end = (cursor + GAME_MAX_WINDOW_SEC).min(hi);
            out.push((cursor, end, members.clone()));
            cursor = end;
        }
    }
    out
}

/// Dry run: how many inferences `analyze_source_windows` will perform.
///
/// Must share the exact merge implementation (`merge_windows`) with the real analysis, or the
/// progress bar would go backwards or exceed 100%. `media_sec` is infinite: only ranges are
/// counted here, no audio is read.
pub fn merged_window_count(windows: &[(f64, f64)], pad_sec: f64) -> usize {
    merge_windows(windows, pad_sec.max(0.0), f64::INFINITY).len()
}

/// Analyzes several windows of a source file; cost is proportional to the requested windows
/// (see the docs page for why).
///
/// Windows are padded by `pad_sec`, overlapping / adjacent ones are merged, and each merged
/// range runs one inference. Each original window gets the events that intersect it, with
/// their full source bounds.
///
/// `cancelled` is checked at each range boundary; on cancel it returns
/// `Err("analysis cancelled")` and writes no cache (a half result is worse than none).
pub fn analyze_source_windows(
    source_path: &Path,
    model_dir: &Path,
    windows: &[(f64, f64)],
    pad_sec: f64,
    inference: GameInferenceConfig,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(usize, usize),
) -> Result<Vec<Vec<GameNoteEvent>>, String> {
    let mut out: Vec<Vec<GameNoteEvent>> = vec![Vec::new(); windows.len()];
    if windows.is_empty() {
        return Ok(out);
    }
    let config = read_config(model_dir)?;
    if !models_present(model_dir) || !model_dir.is_dir() {
        return Err(format!(
            "GAME model directory is incomplete: {}",
            model_dir.display()
        ));
    }
    if config.samplerate != GAME_SAMPLE_RATE {
        return Err(format!(
            "GAME model sample rate {} is not supported",
            config.samplerate
        ));
    }
    let (sample_rate, channels, interleaved) =
        crate::audio_utils::decode_audio_f32_interleaved(source_path)?;
    let mono = prepare_mono_44k(&interleaved, channels as usize, sample_rate)?;
    drop(interleaved);
    if mono.len() < GAME_HOP_SAMPLES {
        return Ok(out);
    }
    let media_sec = mono.len() as f64 / GAME_SAMPLE_RATE as f64;
    let ranges = merge_windows(windows, pad_sec.max(0.0), media_sec);
    let total = ranges.len();
    progress(0, total);
    let source_stamp = GameFileStamp::read(source_path)?;
    let model_stamps = game_model_stamps(model_dir)?;
    let mut cache = GAME_WINDOW_CACHE
        .get_or_init(|| std::sync::Mutex::new(GameWindowCache::default()))
        .lock_or_recover();
    let mut collected: Vec<GameNoteEvent> = Vec::new();
    for (index, (lo, hi, _members)) in ranges.iter().enumerate() {
        if cancelled() {
            return Err("analysis cancelled".into());
        }
        let start_sample = ((lo * GAME_SAMPLE_RATE as f64).round() as usize).min(mono.len());
        let end_sample = ((hi * GAME_SAMPLE_RATE as f64).round() as usize).min(mono.len());
        if end_sample <= start_sample {
            progress(index + 1, total);
            continue;
        }
        let key = GameWindowKey {
            source: source_stamp.clone(),
            models: model_stamps.clone(),
            inference: (
                inference.d3pm_steps,
                inference.seg_threshold.to_bits(),
                inference.seg_radius,
                inference.est_threshold.to_bits(),
            ),
            start_ms: (lo * 1000.0).round().max(0.0) as u64,
            end_ms: (hi * 1000.0).round().max(0.0) as u64,
        };
        if let Some(events) = cache.get(&key) {
            log::debug!(
                "GAME window {}/{total}: {lo:.2}s..{hi:.2}s cache hit ({} events)",
                index + 1,
                events.len()
            );
            collected.extend(events);
            progress(index + 1, total);
            continue;
        }
        let failure_key = format!(
            "{}:{}:{}",
            source_stamp.path.display(),
            key.start_ms,
            key.end_ms
        );
        if game_unproducible().lock_or_recover().contains(&failure_key) {
            return Err(format!(
                "GAME analysis is known to be impossible for this content ({failure_key})"
            ));
        }
        // Logged before and after: if a window hangs the GPU, the log names it.
        let infer_started = std::time::Instant::now();
        log::info!(
            "GAME window {}/{total}: {lo:.2}s..{hi:.2}s ({} samples) inference start",
            index + 1,
            end_sample - start_sample
        );
        let events = match infer_range(model_dir, &mono[start_sample..end_sample], *lo, inference) {
            Ok(events) => events,
            Err(error) => {
                let failures = {
                    let mut table = game_failures().lock_or_recover();
                    let entry = table.entry(failure_key.clone()).or_insert(0);
                    *entry += 1;
                    *entry
                };
                if failures >= 2 {
                    game_unproducible().lock_or_recover().insert(failure_key);
                }
                return Err(error);
            }
        };
        log::info!(
            "GAME window {}/{total}: inference done in {} ms ({} events)",
            index + 1,
            infer_started.elapsed().as_millis(),
            events.len()
        );
        {
            let mut table = game_failures().lock_or_recover();
            table.remove(&failure_key);
        }
        cache.insert(key, events.clone());
        collected.extend(events);
        progress(index + 1, total);
    }
    drop(cache);
    collected.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    for (index, (start, end)) in windows.iter().enumerate() {
        if !(start.is_finite() && end.is_finite() && *end > *start + 1e-9) {
            continue;
        }
        out[index] = events_intersecting_window(&collected, (*start, *end));
    }
    Ok(out)
}

/// The events that intersect `window`, with their full bounds. Requiring them to lie inside it
/// left short clips empty, so the frontend analysed them again forever. The 1e-6 matches the
/// frontend's `applyClipSyllableAnalysis`, which rejects anything narrower as stale.
fn events_intersecting_window(events: &[GameNoteEvent], window: (f64, f64)) -> Vec<GameNoteEvent> {
    let (start, end) = window;
    if !(start.is_finite() && end.is_finite() && end > start + 1e-9) {
        return Vec::new();
    }
    events
        .iter()
        .filter(|event| event.end_sec > start + 1e-6 && event.start_sec < end - 1e-6)
        .cloned()
        .collect()
}

static GAME_WINDOW_CACHE: std::sync::OnceLock<std::sync::Mutex<GameWindowCache>> =
    std::sync::OnceLock::new();

fn game_model_stamps(model_dir: &Path) -> Result<Vec<GameFileStamp>, String> {
    [
        "config.json",
        "encoder.onnx",
        "segmenter.onnx",
        "estimator.onnx",
        "bd2dur.onnx",
        "dur2bd.onnx",
    ]
    .iter()
    .map(|file| GameFileStamp::read(&model_dir.join(file)))
    .collect()
}

#[cfg(feature = "onnx")]
fn infer_range(
    model_dir: &Path,
    waveform: &[f32],
    start_sec: f64,
    inference: GameInferenceConfig,
) -> Result<Vec<GameNoteEvent>, String> {
    let events = infer_waveform(model_dir, waveform, inference)?;
    // `infer_waveform` seconds are relative to the passed waveform; add the range start for
    // source-domain time.
    Ok(events
        .into_iter()
        .map(|mut event| {
            event.start_sec += start_sec;
            event.end_sec += start_sec;
            event
        })
        .collect())
}

#[cfg(not(feature = "onnx"))]
fn infer_range(
    _model_dir: &Path,
    _waveform: &[f32],
    _start_sec: f64,
    _inference: GameInferenceConfig,
) -> Result<Vec<GameNoteEvent>, String> {
    Err("GAME inference is unavailable: the onnx feature is disabled".into())
}

/// Reads source audio and runs GAME analysis, returning source-domain note events.
///
/// Decoding and resampling happen inside the kernel, so the app and plugin share one path.
/// Call it from a slow-lane thread; it writes no project state.
fn analyze_source_file_uncached(
    source_path: &Path,
    model_dir: &Path,
    inference: GameInferenceConfig,
) -> Result<Vec<GameNoteEvent>, String> {
    let config = read_config(model_dir)?;
    if !models_present(model_dir) {
        return Err(format!(
            "GAME model directory is incomplete: {}",
            model_dir.display()
        ));
    }
    if !model_dir.is_dir() {
        return Err(format!(
            "GAME model directory not found: {}",
            model_dir.display()
        ));
    }
    let (sample_rate, channels, interleaved) =
        crate::audio_utils::decode_audio_f32_interleaved(source_path)?;
    let mono = prepare_mono_44k(&interleaved, channels as usize, sample_rate)?;
    if mono.len() < GAME_HOP_SAMPLES {
        return Ok(Vec::new());
    }
    if config.samplerate != GAME_SAMPLE_RATE {
        return Err(format!(
            "GAME model sample rate {} is not supported",
            config.samplerate
        ));
    }
    #[cfg(feature = "onnx")]
    {
        infer_waveform(model_dir, &mono, inference)
    }
    #[cfg(not(feature = "onnx"))]
    {
        let _ = inference;
        Err("GAME inference is unavailable: the onnx feature is disabled".into())
    }
}

/// Candidate model directories. As for FCPE / vocoder: registered paths first, then the dev
/// tree and the executable's sibling directory.
pub fn guess_model_dir() -> Option<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        manifest.join("resources/models/GAME"),
        manifest.join("../src-tauri/resources/models/GAME"),
        manifest.join("../../backend/src-tauri/resources/models/GAME"),
    ];
    for candidate in candidates {
        if models_present(&candidate) {
            return Some(candidate);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("models/GAME");
            if models_present(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Explicit model directory (environment variable) for local verification and custom installs.
pub fn model_dir_from_env() -> Option<PathBuf> {
    let dir = crate::env_config::game_model_dir()?;
    models_present(&dir).then_some(dir)
}

/// Resolves the GAME model directory at runtime: environment variable first, then registered
/// paths / the dev tree.
pub fn resolve_model_dir() -> Option<PathBuf> {
    model_dir_from_env()
        .or_else(|| crate::game_model_dir().map(PathBuf::from))
        .or_else(guess_model_dir)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod window_tests {
    use super::{events_intersecting_window, merge_windows, GameNoteEvent, GAME_MAX_WINDOW_SEC};

    /// Adjacent / overlapping windows merge into one inference: 52 adjacent clips must not run 52.
    #[test]
    fn neighbouring_windows_share_one_inference() {
        let ranges = merge_windows(&[(0.0, 1.0), (1.0, 2.0), (5.0, 6.0)], 0.5, 100.0);
        // The first two (adjacent after pad) merge; the third is 3 s away and stays separate.
        assert_eq!(ranges.len(), 2, "{ranges:?}");
        assert_eq!(ranges[0].2, vec![0, 1]);
        assert_eq!(ranges[1].2, vec![2]);
    }

    /// The pad must really extend, clamped by the media bounds.
    #[test]
    fn padding_is_clamped_to_the_media() {
        let ranges = merge_windows(&[(0.0, 1.0)], 1.0, 100.0);
        assert_eq!(ranges.len(), 1);
        assert!((ranges[0].0 - 0.0).abs() < 1e-9, "起点不得为负");
        assert!((ranges[0].1 - 2.0).abs() < 1e-9);
        let at_tail = merge_windows(&[(99.0, 100.0)], 1.0, 100.0);
        assert!((at_tail[0].1 - 100.0).abs() < 1e-9, "终点不得超过媒体末尾");
    }

    /// A range over the per-run limit must be cut again: GAME cost is O(T²), so `GAME_MAX_WINDOW_SEC` is a hard limit.
    #[test]
    fn an_oversized_range_is_chunked() {
        let ranges = merge_windows(&[(0.0, 150.0)], 0.0, 200.0);
        assert_eq!(ranges.len(), 5, "{ranges:?}");
        for (lo, hi, _) in &ranges {
            assert!(hi - lo <= GAME_MAX_WINDOW_SEC + 1e-9);
        }
    }

    /// 60 s used to pass and was then cut into 50 s blocks without padding.
    #[test]
    fn a_sixty_second_request_is_split_into_padded_windows() {
        let ranges = merge_windows(&[(0.0, 60.0)], 0.0, 100.0);
        assert!(ranges.len() >= 2, "{ranges:?}");
        for (lo, hi, _) in &ranges {
            assert!(hi - lo <= GAME_MAX_WINDOW_SEC + 1e-9);
        }
    }

    #[test]
    fn window_slicing_keeps_intersecting_events_without_clipping_their_bounds() {
        let event = |start_sec, end_sec, midi_note, voiced| GameNoteEvent {
            start_sec,
            end_sec,
            midi_note,
            voiced,
        };
        let events = [
            event(21.9472, 22.1472, 72.0, false),
            event(22.1472, 22.8972, 68.0, true),
            event(22.8972, 24.1672, 69.0, true),
        ];
        let out = events_intersecting_window(&events, (22.9472287, 23.1763678));
        assert_eq!(out, [events[2].clone()]);
    }

    /// Invalid windows (zero-width / non-finite) produce no inference and take no index.
    #[test]
    fn degenerate_windows_are_ignored() {
        let ranges = merge_windows(&[(1.0, 1.0), (f64::NAN, 2.0), (2.0, 1.0)], 0.5, 10.0);
        assert!(ranges.is_empty(), "{ranges:?}");
    }
}
