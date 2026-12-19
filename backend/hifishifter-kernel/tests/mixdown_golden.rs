//! Characterization of the mixdown output: a bit-exact hash of the rendered PCM.
//!
//! The timelines cover fades, clip gain, a looped mono source, a reversed clip, a muted
//! clip, a muted track, solo and a time-stretched clip; pitch edit is off, so the render
//! cache is never consulted. Each scenario renders through the file entry (real WAVs)
//! and the host-PCM entry, which must agree bit for bit. `golden.json` pins the hash
//! with frames, peak and RMS so a mismatch is easy to read. Regenerate after an
//! intended change with
//! `HFS_UPDATE_MIXDOWN_GOLDENS=1 cargo test -p hifishifter-kernel --test mixdown_golden`.

use hifishifter_kernel::encode::OutputSpec;
use hifishifter_kernel::gain::GainScope;
use hifishifter_kernel::mixdown::{
    render_mixdown_interleaved, render_mixdown_with_pcm, MixdownOptions, MixdownPcm, QualityPreset,
    SourceIdentity,
};
use hifishifter_kernel::state::TimelineState;
use hifishifter_kernel::time_stretch::StretchAlgorithm;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const RATE: u32 = 44_100;

/// One synthetic source: a harmonic tone, written to a WAV for the file entry.
struct Source {
    name: &'static str,
    channels: u16,
    seconds: f64,
    hz: f64,
    stamp: u64,
}

const SOURCES: [Source; 2] = [
    Source {
        name: "tone_a",
        channels: 2,
        seconds: 1.5,
        hz: 220.0,
        stamp: 1,
    },
    Source {
        name: "tone_b",
        channels: 1,
        seconds: 0.4,
        hz: 330.0,
        stamp: 2,
    },
];

fn samples(source: &Source) -> Vec<f32> {
    let frames = (source.seconds * f64::from(RATE)) as usize;
    (0..frames)
        .flat_map(|i| {
            let phase = 2.0 * std::f64::consts::PI * source.hz * i as f64 / f64::from(RATE);
            let value = (1..=6)
                .map(|harmonic| (phase * f64::from(harmonic)).sin() * 0.3 / f64::from(harmonic))
                .sum::<f64>() as f32;
            // Stereo sources get a quieter right channel so a channel swap would show.
            (0..source.channels).map(move |channel| value * (1.0 - 0.4 * f32::from(channel)))
        })
        .collect()
}

/// Temporary media directory owned by one test; removed when dropped.
struct Media(PathBuf);

impl Media {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "hifishifter-mixdown-golden-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for source in &SOURCES {
            let mut writer = hound::WavWriter::create(
                dir.join(format!("{}.wav", source.name)),
                hound::WavSpec {
                    channels: source.channels,
                    sample_rate: RATE,
                    bits_per_sample: 32,
                    sample_format: hound::SampleFormat::Float,
                },
            )
            .unwrap();
            for sample in samples(source) {
                writer.write_sample(sample).unwrap();
            }
            writer.finalize().unwrap();
        }
        Self(dir)
    }

    fn path(&self, name: &str) -> String {
        self.0
            .join(format!("{name}.wav"))
            .to_string_lossy()
            .into_owned()
    }

    /// The same PCM keyed by source path, for the host entry.
    fn host_sources(&self) -> HashMap<String, MixdownPcm> {
        SOURCES
            .iter()
            .map(|source| {
                let pcm = MixdownPcm::whole(
                    RATE,
                    source.channels,
                    samples(source),
                    SourceIdentity {
                        version: 0,
                        stamp: source.stamp,
                    },
                );
                (self.path(source.name), pcm)
            })
            .collect()
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn track(id: &str, volume: f32, muted: bool, solo: bool) -> Value {
    json!({
        "id": id, "name": id, "parent_id": null, "order": 0,
        "muted": muted, "solo": solo, "volume": volume,
        "compose_enabled": false, "pitch_analysis_algo": "nsf_hifigan_onnx", "color": "#74787e"
    })
}

#[allow(clippy::too_many_arguments)]
fn clip(
    media: &Media,
    id: &str,
    track: &str,
    source: &Source,
    start_sec: f64,
    length_sec: f64,
    window: (f64, f64),
    extra: Value,
) -> Value {
    let mut take = json!({
        "id": format!("{id}_take"), "name": source.name,
        "source_path": media.path(source.name),
        "duration_sec": source.seconds,
        "duration_frames": (source.seconds * f64::from(RATE)) as u64,
        "source_sample_rate": RATE,
        "source_channels": source.channels,
        "source_start_sec": window.0, "source_end_sec": window.1,
        "playback_rate": 1.0, "reversed": false, "loop_enabled": false, "channel_mode": 0
    });
    let mut clip = json!({
        "id": id, "track_id": track, "name": id,
        "start_sec": start_sec, "length_sec": length_sec,
        "active_take_id": format!("{id}_take"),
        "clip_playback_rate": 1.0, "clip_gain": 1.0, "muted": false,
        "fade_in_sec": 0.0, "fade_out_sec": 0.0
    });
    for (key, value) in extra.as_object().unwrap() {
        match key.strip_prefix("take.") {
            Some(take_key) => take[take_key] = value.clone(),
            None => clip[key] = value.clone(),
        }
    }
    clip["takes"] = json!([take]);
    clip
}

fn timeline(media: &Media, solo_b: bool, stretched: bool) -> TimelineState {
    let [a, b] = &SOURCES;
    let mut clips = vec![
        clip(
            media,
            "fade",
            "t_a",
            a,
            0.0,
            1.0,
            (0.25, 1.25),
            json!({"clip_gain": 0.7, "fade_in_sec": 0.1, "fade_out_sec": 0.2}),
        ),
        clip(
            media,
            "loop",
            "t_b",
            b,
            0.5,
            1.5,
            (0.0, 0.4),
            json!({"take.loop_enabled": true, "loop_period_sec": 0.4}),
        ),
        clip(
            media,
            "reversed",
            "t_a",
            a,
            1.2,
            0.6,
            (0.0, 0.6),
            json!({"take.reversed": true}),
        ),
        clip(
            media,
            "muted_clip",
            "t_b",
            a,
            0.0,
            0.5,
            (0.0, 0.5),
            json!({"muted": true}),
        ),
        clip(
            media,
            "muted_track",
            "t_c",
            a,
            0.0,
            1.5,
            (0.0, 1.5),
            json!({}),
        ),
    ];
    if stretched {
        clips.push(clip(
            media,
            "stretched",
            "t_a",
            a,
            1.9,
            0.8,
            (0.0, 1.0),
            json!({"clip_playback_rate": 1.25}),
        ));
    }
    let mut timeline: TimelineState = serde_json::from_value(json!({
        "tracks": [
            track("t_a", 0.8, false, false),
            track("t_b", 1.0, false, solo_b),
            track("t_c", 1.0, true, false),
        ],
        "clips": clips,
        "bpm": 120.0,
        "project_sec": if stretched { 2.8 } else { 2.0 }
    }))
    .unwrap();
    timeline.normalize_clip_takes();
    timeline
}

fn options(stretch: StretchAlgorithm) -> MixdownOptions {
    MixdownOptions {
        sample_rate: RATE,
        start_sec: 0.0,
        end_sec: None,
        stretch,
        apply_pitch_edit: false,
        output: OutputSpec::default(),
        quality_preset: QualityPreset::Export,
        cancel_flag: None,
        progress: None,
        cache_stats: None,
        gain_scope: GainScope::AppOwned,
    }
}

/// FNV-1a over the little-endian bits of every sample: exact, dependency-free.
fn fnv1a64(samples: &[f32]) -> u64 {
    samples
        .iter()
        .flat_map(|s| s.to_bits().to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

fn summary(rendered: &(u32, u16, f64, Vec<f32>)) -> Value {
    let (rate, channels, duration, pcm) = rendered;
    let peak = pcm.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let rms =
        (pcm.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / pcm.len().max(1) as f64).sqrt();
    json!({
        "sample_rate": rate,
        "channels": channels,
        "duration_sec": duration,
        "frames": pcm.len() / usize::from((*channels).max(1)),
        "fnv1a64": format!("{:016x}", fnv1a64(pcm)),
        "peak": peak,
        "rms": rms,
    })
}

/// Renders through both entries; they must agree bit for bit.
fn render(media: &Media, timeline: &TimelineState, stretch: StretchAlgorithm) -> Value {
    let from_file = render_mixdown_interleaved(timeline, options(stretch)).unwrap();
    let from_host =
        render_mixdown_with_pcm(timeline, options(stretch), &media.host_sources()).unwrap();
    assert_eq!(from_file.0, from_host.0);
    assert_eq!(from_file.1, from_host.1);
    assert!(
        from_file.3 == from_host.3,
        "the file and host entries must mix the same PCM to the same output"
    );
    summary(&from_file)
}

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mixdown/golden.json")
}

#[test]
fn mixdowns_match_their_pinned_hashes() {
    let media = Media::new("pinned");
    let mut actual = Map::new();
    actual.insert(
        "mix".into(),
        render(
            &media,
            &timeline(&media, false, false),
            StretchAlgorithm::LinearResample,
        ),
    );
    actual.insert(
        "solo".into(),
        render(
            &media,
            &timeline(&media, true, false),
            StretchAlgorithm::LinearResample,
        ),
    );
    let stretched = timeline(&media, false, true);
    let first = render(&media, &stretched, StretchAlgorithm::SignalsmithStretch);
    let second = render(&media, &stretched, StretchAlgorithm::SignalsmithStretch);
    assert_eq!(first, second, "a stretched mixdown must be deterministic");
    actual.insert("stretch".into(), first);
    let actual = Value::Object(actual);

    let path = golden_path();
    let rendered = format!("{}\n", serde_json::to_string_pretty(&actual).unwrap());
    if std::env::var("HFS_UPDATE_MIXDOWN_GOLDENS").as_deref() == Ok("1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "missing golden {}: {e}. Regenerate with HFS_UPDATE_MIXDOWN_GOLDENS=1 \
             cargo test -p hifishifter-kernel --test mixdown_golden",
            path.display()
        )
    });
    assert_eq!(
        on_disk.replace("\r\n", "\n"),
        rendered,
        "mixdown output changed. If intended, regenerate with HFS_UPDATE_MIXDOWN_GOLDENS=1"
    );
}
