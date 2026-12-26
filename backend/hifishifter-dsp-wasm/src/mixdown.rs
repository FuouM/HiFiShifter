//! The kernel's offline mix over sources the host decoded ([`render_mixdown_with_pcm`]): the
//! entry the plugin uses, so no media file is opened and a missing source is an error. An export
//! writes the mix in its output format with the kernel's encoders.

use hifishifter_kernel::encode::OutputSpec;
use hifishifter_kernel::gain::GainScope;
use hifishifter_kernel::midi_preview::{mix_into_interleaved, MidiPreviewSchedule};
use hifishifter_kernel::mixdown::{
    render_mixdown_to_file_with_pcm, render_mixdown_with_pcm, MixdownOptions, MixdownPcm,
    MixdownResult, ProgressCallback, SourceIdentity,
};
use hifishifter_kernel::pitch_editing::does_clip_need_processor_render;
use hifishifter_kernel::renderer::pitch_curve_is_renderable;
use hifishifter_kernel::state::TimelineState;
use hifishifter_kernel::time_stretch::{update_project_stretch_overrides, UserStretchAlgorithm};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

/// What to mix. The timeline is the kernel's serde form, as in a project file.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MixdownRequest {
    pub timeline: TimelineState,
    pub sample_rate: u32,
    #[serde(default)]
    pub start_sec: f64,
    /// `None`: the end of the project.
    #[serde(default)]
    pub end_sec: Option<f64>,
    #[serde(default = "enabled")]
    pub apply_pitch_edit: bool,
    #[serde(default)]
    pub stretch: UserStretchAlgorithm,
    /// NSF-HiFiGAN stretches the clips it sings itself, instead of `stretch`.
    #[serde(default = "enabled")]
    pub hifigan_mel_stretch: bool,
    /// Root tracks with `has_pitch_adjustment_active`: runtime state that serde skips.
    #[serde(default)]
    pub pitch_adjusted_roots: Vec<String>,
    /// Adds the audition of MIDI takes, as playback does. An export never has it.
    #[serde(default)]
    pub midi_preview: bool,
}

fn enabled() -> bool {
    true
}

impl MixdownRequest {
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("invalid mixdown request: {e}"))
    }
}

/// Decoded audio by source id.
#[derive(Default)]
pub struct SourceStore {
    sources: HashMap<String, MixdownPcm>,
    /// Raised on every store: new audio under a known id must not hit a processor cache.
    version: u64,
}

impl SourceStore {
    pub fn set(
        &mut self,
        id: &str,
        sample_rate: u32,
        channels: u32,
        samples: Vec<f32>,
    ) -> Result<(), String> {
        let channels = u16::try_from(channels)
            .ok()
            .filter(|c| (1..=2).contains(c))
            .ok_or_else(|| format!("a source has 1 or 2 channels, not {channels}"))?;
        if !samples.len().is_multiple_of(usize::from(channels)) {
            return Err("the source ends inside a frame".to_string());
        }
        self.version += 1;
        let identity = SourceIdentity {
            version: self.version,
            stamp: 0,
        };
        self.sources.insert(
            id.to_string(),
            MixdownPcm::whole(sample_rate, channels, samples, identity),
        );
        Ok(())
    }

    pub(crate) fn get(&self, id: &str) -> Option<&MixdownPcm> {
        self.sources.get(id)
    }

    pub fn remove(&mut self, id: &str) -> bool {
        self.sources.remove(id).is_some()
    }
}

/// A finished mix.
#[derive(Debug)]
pub struct Mixed {
    /// Interleaved stereo at the requested rate.
    pub samples: Vec<f32>,
    pub unpitched_clips: u32,
}

/// Safe core of `hfs_mixdown`.
pub fn mixdown(request: MixdownRequest, store: &SourceStore) -> Result<Mixed, String> {
    let midi_preview = request.midi_preview;
    let (timeline, options, unpitched_clips) = prepare(request, OutputSpec::wav_32f())?;
    let start_sec = options.start_sec.max(0.0);
    let (rate, _, _, mut samples) = render_mixdown_with_pcm(&timeline, options, &store.sources)?;
    if midi_preview {
        let from = (start_sec * f64::from(rate)).round() as u64;
        let to = from + samples.len() as u64 / 2;
        let schedule = MidiPreviewSchedule::from_timeline(&timeline);
        mix_into_interleaved(&mut samples, &schedule, from, to, rate);
    }
    Ok(Mixed {
        samples,
        unpitched_clips,
    })
}

/// Safe core of `hfs_export`: the mix written to `path` as `output` says. `progress` gets the
/// done fraction, throttled by the kernel. A pitch edit without an analysed source is an error:
/// the file would silently lack it.
pub fn export(
    request: MixdownRequest,
    output: OutputSpec,
    path: &Path,
    store: &SourceStore,
    progress: ProgressCallback,
) -> Result<MixdownResult, String> {
    let (timeline, mut options, unpitched_clips) = prepare(request, output)?;
    if unpitched_clips > 0 {
        return Err("clips have a pitch edit, but their pitch is not analysed yet".to_string());
    }
    options.progress = Some(progress);
    render_mixdown_to_file_with_pcm(&timeline, path, options, &store.sources)
}

/// The timeline to render, the kernel's options and the number of unpitched clips.
fn prepare(
    request: MixdownRequest,
    output: OutputSpec,
) -> Result<(TimelineState, MixdownOptions, u32), String> {
    if request.stretch == UserStretchAlgorithm::Soundtouch {
        // The kernel loads SoundTouch from a DLL, which wasm can't. Failing is better than a
        // mix with another stretch than the project asks for.
        return Err("SoundTouch is not in the wasm module".to_string());
    }
    update_project_stretch_overrides(Some(request.stretch), Some(request.hifigan_mel_stretch));
    let mut timeline = request.timeline;
    // The active take's fields live in the take; loading projects them onto the clip.
    timeline.normalize_clip_takes();
    for root in &request.pitch_adjusted_roots {
        if let Some(params) = timeline.params_by_root_track.get_mut(root) {
            params.has_pitch_adjustment_active = true;
        }
    }
    let unpitched_clips = if request.apply_pitch_edit {
        count_unpitched(&timeline)
    } else {
        0
    };
    let options = MixdownOptions {
        sample_rate: request.sample_rate,
        start_sec: request.start_sec,
        end_sec: request.end_sec,
        stretch: request.stretch.to_runtime(),
        apply_pitch_edit: request.apply_pitch_edit,
        output,
        cancel_flag: None,
        progress: None,
        gain_scope: GainScope::AppOwned,
        cache_stats: None,
    };
    Ok((timeline, options, unpitched_clips))
}

/// Unmuted clips whose pitch edit has no source pitch to work from. The kernel passes their
/// audio through, so the caller has to know. The module runs no pitch analysis: the root's
/// `pitch_orig` is the only source pitch here.
fn count_unpitched(timeline: &TimelineState) -> u32 {
    let unpitched = timeline.clips.iter().filter(|clip| {
        if clip.muted || clip.source_path().is_none() {
            return false;
        }
        let params = timeline
            .resolve_root_track_id(&clip.track_id)
            .and_then(|root| timeline.params_by_root_track.get(&root));
        params.is_some_and(|p| {
            (p.pitch_edit_user_modified || p.has_pitch_adjustment_active)
                && !pitch_curve_is_renderable(&p.pitch_orig)
        }) && does_clip_need_processor_render(timeline, clip, clip.start_sec)
    });
    u32::try_from(unpitched.count()).unwrap_or(u32::MAX)
}
