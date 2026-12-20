//! Exports edited pitch curves (and MIDI takes) as MIDI files (SMF).
//!
//! Design notes: docs/backend/hifishifter-kernel/midi_export.md
use crate::state::TimelineState;
use crate::sync::MutexExt;
use crate::{error_code::ErrorCode, pitch_editing::transpose_midi_by_scale_steps};

use midly::{Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};
use serde::Deserialize;
use std::fs;
use std::io::Write;
use std::path::Path;

use crate::midi_take::{MidiExpressionKind, MidiTakeData};

/// Exports a MIDI Take directly (polyphony / channels / velocity / CC / bend / tempo / time
/// signature / key signature) without flattening a pitch curve to a single line. The take's
/// content is written as is (notes from `data.notes`, expression by time; tempo, time and key
/// signatures go to the conductor track), so import → fix → export is a true round trip.
pub fn export_midi_take_to_file(
    data: &MidiTakeData,
    output_path: &Path,
    fallback_bpm: f64,
) -> Result<(), String> {
    let bytes = build_midi_take_bytes(data, fallback_bpm)?;
    fs::write(output_path, bytes).map_err(|e| e.to_string())
}

/// Same source as [export_midi_take_to_file], but keeps the SMF in memory. "Copy MIDI to the
/// clipboard" must be byte-identical to "export MIDI file"; two encoders would eventually
/// diverge. Only the disk write is replaced by a Vec<u8>.
pub fn build_midi_take_bytes(data: &MidiTakeData, fallback_bpm: f64) -> Result<Vec<u8>, String> {
    let bpm = if data.source_bpm.is_finite() && data.source_bpm > 0.0 {
        data.source_bpm
    } else if fallback_bpm.is_finite() && fallback_bpm > 0.0 {
        fallback_bpm
    } else {
        120.0
    };
    // Timebase: keep the original file's PPQ when possible; SMPTE timebases were converted to
    // seconds on import, so only a metrical timebase can be written (no forged SMPTE header).
    let ticks_per_beat = if data.ticks_per_beat > 0 {
        data.ticks_per_beat
    } else {
        480
    };
    let converter = TakeTickConverter::new(data, bpm, ticks_per_beat);

    let mut conductor: Vec<(u64, u8, TrackEventKind<'static>)> = Vec::new();
    let has_conductor = !data.tempo_map.is_empty()
        || !data.time_signatures.is_empty()
        || !data.key_signatures.is_empty();

    if !data.tempo_map.is_empty() {
        for point in &data.tempo_map {
            if !point.bpm.is_finite() || point.bpm <= 0.0 {
                continue;
            }
            conductor.push((
                converter.sec_to_tick(point.time_sec),
                1,
                TrackEventKind::Meta(MetaMessage::Tempo(midly::num::u24::new(tempo_us_per_beat(
                    point.bpm,
                )))),
            ));
        }
    } else {
        conductor.push((
            0,
            1,
            TrackEventKind::Meta(MetaMessage::Tempo(midly::num::u24::new(tempo_us_per_beat(
                bpm,
            )))),
        ));
    }
    for signature in &data.time_signatures {
        let numerator = signature.numerator.clamp(1, 32) as u8;
        let denominator = denominator_to_midi_pow2(signature.denominator);
        conductor.push((
            converter.sec_to_tick(signature.time_sec),
            1,
            TrackEventKind::Meta(MetaMessage::TimeSignature(numerator, denominator, 24, 8)),
        ));
    }
    for signature in &data.key_signatures {
        conductor.push((
            converter.sec_to_tick(signature.time_sec),
            1,
            TrackEventKind::Meta(MetaMessage::KeySignature(
                signature.sharps_flats.clamp(-7, 7),
                signature.minor,
            )),
        ));
    }

    let mut music: Vec<(u64, u8, TrackEventKind<'static>)> = Vec::new();
    for note in &data.notes {
        if note.muted || note.end_sec <= note.start_sec {
            continue;
        }
        let channel = midly::num::u4::new(note.channel.min(15));
        let key = midly::num::u7::new(note.note.round().clamp(0.0, 127.0) as u8);
        let velocity = midly::num::u7::new(note.velocity.min(127));
        music.push((
            converter.sec_to_tick(note.start_sec),
            2,
            TrackEventKind::Midi {
                channel,
                message: MidiMessage::NoteOn { key, vel: velocity },
            },
        ));
        music.push((
            converter.sec_to_tick(note.end_sec),
            0,
            TrackEventKind::Midi {
                channel,
                message: MidiMessage::NoteOff {
                    key,
                    vel: midly::num::u7::new(note.release_velocity.min(127)),
                },
            },
        ));
    }
    for event in &data.expression {
        let tick = converter.sec_to_tick(event.time_sec);
        match &event.kind {
            MidiExpressionKind::ControlChange {
                channel,
                controller,
                value,
            } => music.push((
                tick,
                2,
                TrackEventKind::Midi {
                    channel: midly::num::u4::new((*channel).min(15)),
                    message: MidiMessage::Controller {
                        controller: midly::num::u7::new(*controller & 0x7F),
                        value: midly::num::u7::new(*value & 0x7F),
                    },
                },
            )),
            MidiExpressionKind::PitchBend { channel, value } => music.push((
                tick,
                2,
                TrackEventKind::Midi {
                    channel: midly::num::u4::new((*channel).min(15)),
                    message: MidiMessage::PitchBend {
                        bend: midly::PitchBend(midly::num::u14::new(
                            (*value as i32 + 8192).clamp(0, 16383) as u16,
                        )),
                    },
                },
            )),
            MidiExpressionKind::ProgramChange { channel, program } => music.push((
                tick,
                2,
                TrackEventKind::Midi {
                    channel: midly::num::u4::new((*channel).min(15)),
                    message: MidiMessage::ProgramChange {
                        program: midly::num::u7::new(*program & 0x7F),
                    },
                },
            )),
            MidiExpressionKind::ChannelAftertouch { channel, value } => music.push((
                tick,
                2,
                TrackEventKind::Midi {
                    channel: midly::num::u4::new((*channel).min(15)),
                    message: MidiMessage::ChannelAftertouch {
                        vel: midly::num::u7::new(*value & 0x7F),
                    },
                },
            )),
            MidiExpressionKind::PolyAftertouch {
                channel,
                key,
                value,
            } => music.push((
                tick,
                2,
                TrackEventKind::Midi {
                    channel: midly::num::u4::new((*channel).min(15)),
                    message: MidiMessage::Aftertouch {
                        key: midly::num::u7::new(*key & 0x7F),
                        vel: midly::num::u7::new(*value & 0x7F),
                    },
                },
            )),
            // SysEx / Meta need a static slice; only events within 64 KiB are accepted so a
            // malicious file cannot turn export into an unbounded leak.
            MidiExpressionKind::SysEx { data: bytes } if bytes.len() <= 64 * 1024 => {
                let leaked: &'static [u8] = Box::leak(bytes.clone().into_boxed_slice());
                music.push((tick, 2, TrackEventKind::SysEx(leaked)));
            }
            MidiExpressionKind::Meta { kind, data: bytes } if bytes.len() <= 64 * 1024 => {
                let leaked: &'static [u8] = Box::leak(bytes.clone().into_boxed_slice());
                music.push((
                    tick,
                    2,
                    TrackEventKind::Meta(MetaMessage::Unknown(*kind, leaked)),
                ));
            }
            _ => {}
        }
    }

    if !has_conductor {
        // Without a tempo map there is no separate conductor track: write the default tempo
        // into the only music track, or consumers would read the file as 120 BPM.
        music.push((
            0,
            1,
            TrackEventKind::Meta(MetaMessage::Tempo(midly::num::u24::new(tempo_us_per_beat(
                bpm,
            )))),
        ));
    }

    let conductor_track = if has_conductor {
        Some(build_track("Conductor", conductor)?)
    } else {
        None
    };
    let music_track = build_track(
        if data.name.trim().is_empty() {
            "MIDI"
        } else {
            data.name.as_str()
        },
        music,
    )?;

    let (format, tracks) = match conductor_track {
        Some(conductor) => (Format::Parallel, vec![conductor, music_track]),
        None => (Format::SingleTrack, vec![music_track]),
    };
    let smf = Smf {
        header: Header::new(
            format,
            Timing::Metrical(midly::num::u15::new(ticks_per_beat)),
        ),
        tracks,
    };
    let mut bytes = Vec::new();
    smf.write(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// Take seconds → tick converter (Tempo Map aware). It differs from TempoTickConverter only in
/// data source: an editor-exported MIDI Take carries its own tempo_map and needs no timeline.
/// Both integrate per segment so notes in variable-tempo projects do not drift further later on.
struct TakeTickConverter {
    points: Vec<(f64, f64)>,
    cumulative_ticks: Vec<f64>,
    ticks_per_beat: f64,
}

impl TakeTickConverter {
    fn new(data: &MidiTakeData, fallback_bpm: f64, ticks_per_beat: u16) -> Self {
        let mut points: Vec<(f64, f64)> = data
            .tempo_map
            .iter()
            .filter(|point| point.time_sec.is_finite() && point.bpm.is_finite() && point.bpm > 0.0)
            .map(|point| (point.time_sec.max(0.0), point.bpm.clamp(10.0, 960.0)))
            .collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        if points.is_empty() || points[0].0 > 1e-9 {
            points.insert(0, (0.0, fallback_bpm.clamp(10.0, 960.0)));
        }
        let mut cumulative_ticks = Vec::with_capacity(points.len());
        let mut cumulative = 0.0f64;
        cumulative_ticks.push(cumulative);
        for pair in points.windows(2) {
            cumulative +=
                (pair[1].0 - pair[0].0).max(0.0) * (pair[0].1 / 60.0) * ticks_per_beat as f64;
            cumulative_ticks.push(cumulative);
        }
        Self {
            points,
            cumulative_ticks,
            ticks_per_beat: ticks_per_beat as f64,
        }
    }

    fn sec_to_tick(&self, sec: f64) -> u64 {
        let sec = sec.max(0.0);
        let index = self.points.partition_point(|&(time, _)| time < sec);
        let (base_ticks, last_sec, bpm) = if index == 0 {
            (0.0, 0.0, self.points[0].1)
        } else {
            let (time, bpm) = self.points[index - 1];
            (self.cumulative_ticks[index - 1], time, bpm)
        };
        (base_ticks + (sec - last_sec).max(0.0) * (bpm / 60.0) * self.ticks_per_beat).round() as u64
    }
}

fn build_track(
    name: &str,
    mut events: Vec<(u64, u8, TrackEventKind<'static>)>,
) -> Result<Vec<TrackEvent<'static>>, String> {
    let name: &'static [u8] = Box::leak(name.as_bytes().to_vec().into_boxed_slice());
    events.push((0, 1, TrackEventKind::Meta(MetaMessage::TrackName(name))));
    events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut track = Vec::with_capacity(events.len() + 1);
    let mut previous = 0u64;
    for (tick, _priority, kind) in events {
        let delta = tick.saturating_sub(previous);
        previous = tick;
        track.push(TrackEvent {
            delta: delta_u28(delta),
            kind,
        });
    }
    track.push(TrackEvent {
        delta: delta_u28(0),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });
    Ok(track)
}

#[derive(Debug, Clone, Deserialize)]
pub struct MidiExportTrackEntry {
    #[serde(alias = "trackId")]
    pub track_id: String,
    #[serde(alias = "rootTrackId")]
    pub root_track_id: String,
    pub name: String,
    #[serde(alias = "startSec")]
    pub start_sec: f64,
    #[serde(alias = "endSec")]
    pub end_sec: f64,
    /// Fallback clip ID when track-level pitch data is unavailable (non-Compose track).
    #[serde(alias = "clipId", default)]
    pub clip_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MidiExportRequest {
    #[serde(alias = "outputPath")]
    pub output_path: String,
    pub tracks: Vec<MidiExportTrackEntry>,
    pub bpm: f64,
    #[serde(alias = "beatsPerBar")]
    pub beats_per_bar: u32,
    #[serde(alias = "baseScale")]
    pub base_scale: String,
    #[serde(alias = "projectScaleNotes")]
    pub project_scale_notes: Vec<u8>,
}

const TICKS_PER_BEAT: u16 = 480;
const DEFAULT_VELOCITY: u8 = 100;
const PITCH_BEND_RANGE_CENTS: f32 = 200.0; // ±2 semitones = ±200 cents
const GM_LEAD_1_SQUARE: u8 = 80; // General MIDI Program: Lead 1 (Square)
const CHILD_CENTS_PREFIX: &str = "child_pitch_offset_cents@";
const CHILD_DEGREES_PREFIX: &str = "child_pitch_offset_degrees@";

fn delta_u28(t: u64) -> midly::num::u28 {
    midly::num::u28::new(t.min(0x0FFF_FFFF) as u32)
}

/// BPM → MIDI `us_per_beat` (u24 range). Clamped here for all callers: a huge finite bpm from an
/// imported project would give `60_000_000 / bpm == 0`, an illegal 0 us/beat tempo event (a
/// division by zero in the host). Clamped to the supported 10..960 and at least 1.
fn tempo_us_per_beat(bpm: f64) -> u32 {
    let safe_bpm = if bpm.is_finite() {
        bpm.clamp(10.0, 960.0)
    } else {
        120.0
    };
    let micros = (60_000_000.0 / safe_bpm).round() as u32;
    micros.clamp(1, 16_777_215)
}

fn assign_channels(track_count: usize) -> Vec<u8> {
    const MELODIC: [u8; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15];
    (0..track_count)
        .map(|i| MELODIC[i % MELODIC.len()])
        .collect()
}

fn scale_to_key_signature(base_scale: &str) -> (i8, bool) {
    match base_scale {
        "C" => (0, false),
        "G" => (1, false),
        "D" => (2, false),
        "A" => (3, false),
        "E" => (4, false),
        "B" => (5, false),
        "F#" => (6, false),
        "C#" => (7, false),
        "F" => (-1, false),
        "Bb" => (-2, false),
        "Eb" => (-3, false),
        "Ab" => (-4, false),
        "Db" => (-5, false),
        "Gb" => (-6, false),
        "Cb" => (-7, false),
        "Am" => (0, true),
        "Em" => (1, true),
        "Bm" => (2, true),
        "F#m" => (3, true),
        "C#m" => (4, true),
        "G#m" => (5, true),
        "D#m" => (6, true),
        "A#m" => (7, true),
        "Dm" => (-1, true),
        "Gm" => (-2, true),
        "Cm" => (-3, true),
        "Fm" => (-4, true),
        "Bbm" => (-5, true),
        "Ebm" => (-6, true),
        "Abm" => (-7, true),
        _ => (0, false),
    }
}

fn cents_to_bend_raw(cents_diff: f32) -> u16 {
    let raw = (cents_diff / PITCH_BEND_RANGE_CENTS * 8192.0 + 8192.0).round() as i32;
    raw.clamp(0, 16383) as u16
}

/// Pitch span (semitones) allowed in one candidate note; beyond it the candidate is cut. This
/// is the glide-merge granularity, not the pitch-bend range (`PITCH_BEND_RANGE_CENTS`, ±200
/// cents = ±2 semitones).
const MAX_NOTE_SPAN_SEMITONES: f32 = 1.0;
/// Minimum note duration (ms); shorter notes are dropped.
///
/// WARNING: the frontend `features/vibrato/vibratoPitch.ts::MIN_NOTE_MS` mirrors this threshold
/// (it decides which voiced runs count as one note when adding vibrato). Change both together,
/// or "the export has this note but vibrato treats it as absent" becomes hard to trace.
const MIN_NOTE_DURATION_MS: f64 = 100.0;
/// Smoothing window size (frames), reducing frame-to-frame jitter.
const SMOOTH_WINDOW: usize = 3;
/// Stability check: cents threshold. |pitch - round(pitch)| * 100 below it counts as stable.
const STABLE_CENTS_THRESHOLD: f32 = 10.0;
/// Stability check: consecutive stable frames needed to trigger a split.
const STABILITY_FRAMES: usize = 8;

/// Converts a pitch curve into MIDI track events (pitch-bend glide merging).
///
/// - Smooth the curve with a moving average (positive neighbours only, never across silence).
/// - Scan voiced runs (`finite && > 0`), tracking min/max pitch within the candidate note.
/// - When the span exceeds MAX_NOTE_SPAN_SEMITONES, close the candidate and start a new one.
/// - When pitch is stable near a semitone (|cents| < STABLE_CENTS_THRESHOLD for at least
///   STABILITY_FRAMES frames) and that semitone differs from the candidate's base, close it and
///   start a new one, so stable pitches produce clean notes.
/// - Base semitone of a candidate = round((min+max)/2); the bend follows the real pitch per frame.
/// - Drop notes shorter than MIN_NOTE_DURATION_MS
fn pitch_curve_to_track_events(
    pitch_values: &[f32],
    frame_period_ms: f64,
    start_sec: f64,
    channel: u8,
    tick_converter: &TempoTickConverter,
) -> Vec<TrackEvent<'static>> {
    if pitch_values.is_empty() {
        return Vec::new();
    }

    let fp = frame_period_ms.max(1e-6);
    let n = pitch_values.len();

    let smoothed = smooth_curve(pitch_values, SMOOTH_WINDOW);

    struct NoteCandidate {
        start_idx: usize,
        end_idx: usize, // exclusive
        min_pitch: f32,
        max_pitch: f32,
    }

    let mut candidates: Vec<NoteCandidate> = Vec::new();
    let mut i: usize = 0;

    while i < n {
        let p = smoothed[i];
        if !p.is_finite() || p <= 0.0 {
            i += 1;
            continue;
        }

        let cand_start = i;
        let mut cand_min = p;
        let mut cand_max = p;
        let mut stable_count: usize = 0;
        let mut stable_semi: Option<u8> = None;

        i += 1;
        while i < n {
            let cur = smoothed[i];
            if !cur.is_finite() || cur <= 0.0 {
                break;
            }

            let new_min = cand_min.min(cur);
            let new_max = cand_max.max(cur);
            if new_max - new_min > MAX_NOTE_SPAN_SEMITONES {
                break;
            }

            let cur_semi = cur.round();
            let cur_cents = (cur - cur_semi).abs() * 100.0;
            if cur_cents < STABLE_CENTS_THRESHOLD {
                let cur_semi_u8 = (cur_semi as i32).clamp(0, 127) as u8;
                if stable_semi == Some(cur_semi_u8) {
                    stable_count += 1;
                    if stable_count >= STABILITY_FRAMES {
                        let current_base = ((cand_min + cand_max) / 2.0).round();
                        if (cur_semi - current_base).abs() >= 1.0 {
                            // Stable at a new semitone → back to stable start, end candidate
                            let rollback = stable_count.saturating_sub(1);
                            i = i.saturating_sub(rollback);
                            break;
                        }
                    }
                } else {
                    stable_semi = Some(cur_semi_u8);
                    stable_count = 1;
                }
            } else {
                stable_count = 0;
                stable_semi = None;
            }

            cand_min = new_min;
            cand_max = new_max;
            i += 1;
        }

        let end_idx = i;
        let dur_ms = (end_idx - cand_start) as f64 * fp;
        if dur_ms >= MIN_NOTE_DURATION_MS {
            candidates.push(NoteCandidate {
                start_idx: cand_start,
                end_idx,
                min_pitch: cand_min,
                max_pitch: cand_max,
            });
        }
    }

    let mut events: Vec<(u64, TrackEvent<'static>)> = Vec::new();

    // Program Change: Lead 1 (Square) at tick 0
    events.push((
        0,
        TrackEvent {
            delta: delta_u28(0),
            kind: TrackEventKind::Midi {
                channel: midly::num::u4::new(channel),
                message: MidiMessage::ProgramChange {
                    program: midly::num::u7::new(GM_LEAD_1_SQUARE),
                },
            },
        },
    ));

    let has_pitch_bend = candidates.iter().any(|c| {
        let span = c.max_pitch - c.min_pitch;
        span > 0.01
            || smoothed[c.start_idx..c.end_idx]
                .iter()
                .any(|&p| p > 0.0 && (p - p.round()).abs() * 100.0 > 0.5)
    });

    // RPN: Pitch Bend Sensitivity = ±2 semitones
    if has_pitch_bend {
        let cc = |ctrl: u8, val: u8| TrackEvent {
            delta: delta_u28(0),
            kind: TrackEventKind::Midi {
                channel: midly::num::u4::new(channel),
                message: MidiMessage::Controller {
                    controller: midly::num::u7::new(ctrl),
                    value: midly::num::u7::new(val),
                },
            },
        };
        events.push((0, cc(101, 0)));
        events.push((0, cc(100, 0)));
        events.push((0, cc(6, 2)));
        events.push((0, cc(38, 0)));
    }

    for cand in &candidates {
        let base_semi = ((cand.min_pitch + cand.max_pitch) / 2.0)
            .round()
            .clamp(0.0, 127.0) as u8;

        let note_start_sec = start_sec + cand.start_idx as f64 * fp / 1000.0;
        let note_end_sec = start_sec + cand.end_idx as f64 * fp / 1000.0;
        let start_tick = tick_converter.sec_to_ticks(note_start_sec);
        let end_tick = tick_converter.sec_to_ticks(note_end_sec);

        events.push((
            start_tick,
            TrackEvent {
                delta: delta_u28(0),
                kind: TrackEventKind::Midi {
                    channel: midly::num::u4::new(channel),
                    message: MidiMessage::NoteOn {
                        key: midly::num::u7::new(base_semi),
                        vel: midly::num::u7::new(DEFAULT_VELOCITY),
                    },
                },
            },
        ));

        events.push((
            end_tick,
            TrackEvent {
                delta: delta_u28(0),
                kind: TrackEventKind::Midi {
                    channel: midly::num::u4::new(channel),
                    message: MidiMessage::NoteOff {
                        key: midly::num::u7::new(base_semi),
                        vel: midly::num::u7::new(0),
                    },
                },
            },
        ));

        // Per-frame pitch bend (only when has_pitch_bend)
        if has_pitch_bend {
            let mut last_bend_raw: Option<u16> = None;
            for fi in cand.start_idx..cand.end_idx {
                let p = smoothed[fi];
                if !p.is_finite() || p <= 0.0 {
                    continue;
                }
                let cents_diff = (p - base_semi as f32) * 100.0;
                let cents_clamped =
                    cents_diff.clamp(-PITCH_BEND_RANGE_CENTS, PITCH_BEND_RANGE_CENTS);
                let bend_raw = cents_to_bend_raw(cents_clamped);
                if last_bend_raw != Some(bend_raw) {
                    last_bend_raw = Some(bend_raw);
                    let t = start_sec + fi as f64 * fp / 1000.0;
                    let tick = tick_converter.sec_to_ticks(t);
                    events.push((
                        tick,
                        TrackEvent {
                            delta: delta_u28(0),
                            kind: TrackEventKind::Midi {
                                channel: midly::num::u4::new(channel),
                                message: MidiMessage::PitchBend {
                                    bend: midly::PitchBend(midly::num::u14::new(bend_raw)),
                                },
                            },
                        },
                    ));
                }
            }
        }
    }

    events.sort_by_key(|(tick, _)| *tick);
    let mut result: Vec<TrackEvent<'static>> = Vec::with_capacity(events.len() + 1);
    let mut prev_tick: u64 = 0;
    for (tick, mut ev) in events {
        let delta = tick.saturating_sub(prev_tick);
        prev_tick = tick;
        ev.delta = delta_u28(delta);
        result.push(ev);
    }

    result
}

fn smooth_curve(values: &[f32], window: usize) -> Vec<f32> {
    if values.is_empty() || window <= 1 {
        return values.to_vec();
    }
    let half = window / 2;
    let n = values.len();
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        let start = i.saturating_sub(half);
        let end = (i + half + 1).min(n);
        let slice = &values[start..end];
        let mut sum: f32 = 0.0;
        let mut count: usize = 0;
        for &v in slice {
            if v.is_finite() && v > 0.0 {
                sum += v;
                count += 1;
            }
        }
        // Smooth only frames that were voiced; silent frames stay silent
        out[i] = if values[i] > 0.0 && count > 0 {
            sum / count as f32
        } else {
            values[i]
        };
    }
    out
}

/// Tempo Map aware seconds → tick converter (integrates per-segment BPM).
///
/// Construction integrates the BPM segments once into cumulative ticks per change point (O(n));
/// each query then binary-searches the segment (O(log n)), so hot paths such as per-frame bend
/// export do not degrade to O(points × frames).
///
/// It is `pub` because the REAPER project export (`interchange::reaper::export`)
/// uses the same QN conversion: native REAPER `POSITION` / `LENGTH` / `ENVSEG` integrate the
/// Tempo Map rather than "seconds × constant BPM"; two implementations would misalign envelopes
/// in variable-tempo projects.
pub struct TempoTickConverter {
    /// (sec, bpm), ascending by sec, first point at 0.
    points: Vec<(f64, f64)>,
    /// cumulative_ticks[i] = cumulative ticks from 0 to points[i].sec.
    cumulative_ticks: Vec<f64>,
}

impl TempoTickConverter {
    pub fn new(timeline: &crate::state::TimelineState, fallback_bpm: f64) -> Self {
        let mut points: Vec<(f64, f64)> = Vec::new();
        if let Some(map) = timeline.tempo_map.as_ref() {
            for p in map {
                points.push((p.position_sec.max(0.0), p.bpm.clamp(10.0, 960.0)));
            }
        }
        points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if points.is_empty() || points[0].0 > 1e-9 {
            points.insert(0, (0.0, fallback_bpm.clamp(10.0, 960.0)));
        }

        let mut cumulative_ticks = Vec::with_capacity(points.len());
        let mut cumulative = 0.0f64;
        cumulative_ticks.push(cumulative);
        let mut last_sec = points[0].0;
        let mut last_bpm = points[0].1;
        for &(point_sec, point_bpm) in points.iter().skip(1) {
            cumulative +=
                (point_sec - last_sec).max(0.0) * (last_bpm / 60.0) * TICKS_PER_BEAT as f64;
            cumulative_ticks.push(cumulative);
            last_sec = point_sec;
            last_bpm = point_bpm;
        }

        Self {
            points,
            cumulative_ticks,
        }
    }

    fn sec_to_ticks(&self, sec: f64) -> u64 {
        let sec = sec.max(0.0);
        // The last point with position_sec < sec: its bpm applies over (points[idx-1].sec, sec).
        let idx = self
            .points
            .partition_point(|&(point_sec, _)| point_sec < sec);
        let (base_ticks, last_sec, bpm) = if idx == 0 {
            (0.0, 0.0, self.points[0].1)
        } else {
            let (last_sec, bpm) = self.points[idx - 1];
            (self.cumulative_ticks[idx - 1], last_sec, bpm)
        };
        (base_ticks + (sec - last_sec).max(0.0) * (bpm / 60.0) * TICKS_PER_BEAT as f64).round()
            as u64
    }

    /// Tempo Map aware seconds → quarter-note (QN) conversion (unrounded, same integration as
    /// `sec_to_ticks`). The ENVSEG `SEG_RANGE` QN field of the REAPER clipboard uses it: native
    /// data integrates the Tempo Map, and a linear seconds × constant-BPM conversion would
    /// misalign the beat grid.
    pub fn sec_to_qn(&self, sec: f64) -> f64 {
        let sec = sec.max(0.0);
        let idx = self
            .points
            .partition_point(|&(point_sec, _)| point_sec < sec);
        let (base_qn, last_sec, bpm) = if idx == 0 {
            (0.0, 0.0, self.points[0].1)
        } else {
            let (last_sec, bpm) = self.points[idx - 1];
            (
                self.cumulative_ticks[idx - 1] / TICKS_PER_BEAT as f64,
                last_sec,
                bpm,
            )
        };
        base_qn + (sec - last_sec).max(0.0) * (bpm / 60.0)
    }
}

/// Builds the Conductor track from the Tempo Map (tempo / time / key changes as meta events).
fn make_conductor_track(
    timeline: &crate::state::TimelineState,
    fallback_bpm: f64,
    fallback_beats_per_bar: u32,
    fallback_base_scale: &str,
) -> Vec<TrackEvent<'static>> {
    let converter = TempoTickConverter::new(timeline, fallback_bpm);

    let mut events: Vec<TrackEvent<'static>> = vec![TrackEvent {
        delta: delta_u28(0),
        kind: TrackEventKind::Meta(MetaMessage::TrackName(b"Conductor")),
    }];

    let mut last_tick: u64 = 0;
    let mut push_meta =
        |events: &mut Vec<TrackEvent<'static>>, tick: u64, kind: midly::MetaMessage<'static>| {
            events.push(TrackEvent {
                delta: delta_u28(tick.saturating_sub(last_tick)),
                kind: TrackEventKind::Meta(kind),
            });
            last_tick = tick;
        };

    let Some(map) = timeline.tempo_map.as_ref() else {
        let fallback_bpm = fallback_bpm.clamp(10.0, 960.0);
        let initial_tempo_us = tempo_us_per_beat(fallback_bpm);
        let (sharps_flats, major_minor) = scale_to_key_signature(fallback_base_scale);
        push_meta(
            &mut events,
            0,
            MetaMessage::Tempo(midly::num::u24::new(initial_tempo_us)),
        );
        push_meta(
            &mut events,
            0,
            MetaMessage::TimeSignature(fallback_beats_per_bar.clamp(1, 32) as u8, 2, 24, 8),
        );
        push_meta(
            &mut events,
            0,
            MetaMessage::KeySignature(sharps_flats, major_minor),
        );
        events.push(TrackEvent {
            delta: delta_u28(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        return events;
    };

    // Point at position 0: initial tempo / time signature / key signature.
    let first = &map[0];
    let (first_num, first_den) = crate::state::TimelineState::effective_time_signature_at(map, 0);
    let initial_tempo_us = tempo_us_per_beat(first.bpm);
    push_meta(
        &mut events,
        0,
        MetaMessage::Tempo(midly::num::u24::new(initial_tempo_us)),
    );
    push_meta(
        &mut events,
        0,
        MetaMessage::TimeSignature(
            first_num.clamp(1, 32) as u8,
            denominator_to_midi_pow2(first_den),
            24,
            8,
        ),
    );
    let mut prev_scale: Option<String> = None;
    if let Some(scale) = first.scale.as_ref() {
        if let Some(key) = scale.key.as_deref() {
            let (sf, mi) = scale_to_key_signature(key);
            push_meta(&mut events, 0, MetaMessage::KeySignature(sf, mi));
            prev_scale = Some(key.to_string());
        }
    }
    // When the initial point's scale is "follow the project scale" (null), write the project's
    // key signature, or consumers (DAWs) would read the whole piece as C major.
    if prev_scale.is_none() {
        let (sf, mi) = scale_to_key_signature(fallback_base_scale);
        push_meta(&mut events, 0, MetaMessage::KeySignature(sf, mi));
    }

    let mut prev_bpm = first.bpm;
    let mut prev_num = first_num;
    let mut prev_den = first_den;

    for (index, point) in map.iter().enumerate().skip(1) {
        let tick = converter.sec_to_ticks(point.position_sec);
        if (point.bpm - prev_bpm).abs() > 1e-9 {
            let us = tempo_us_per_beat(point.bpm);
            push_meta(
                &mut events,
                tick,
                MetaMessage::Tempo(midly::num::u24::new(us)),
            );
            prev_bpm = point.bpm;
        }
        // A time signature following the previous one resolves to the effective value; written
        // only when it changes.
        let (eff_num, eff_den) =
            crate::state::TimelineState::effective_time_signature_at(map, index);
        if eff_num != prev_num || eff_den != prev_den {
            push_meta(
                &mut events,
                tick,
                MetaMessage::TimeSignature(
                    eff_num.clamp(1, 32) as u8,
                    denominator_to_midi_pow2(eff_den),
                    24,
                    8,
                ),
            );
            prev_num = eff_num;
            prev_den = eff_den;
        }
        let scale_key = point.scale.as_ref().and_then(|s| s.key.clone());
        if scale_key != prev_scale {
            if let Some(key) = scale_key.as_deref() {
                let (sf, mi) = scale_to_key_signature(key);
                push_meta(&mut events, tick, MetaMessage::KeySignature(sf, mi));
            }
            prev_scale = scale_key;
        }
    }

    events.push(TrackEvent {
        delta: delta_u28(0),
        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
    });
    events
}

fn denominator_to_midi_pow2(denominator: u32) -> u8 {
    match denominator {
        1 => 0,
        2 => 1,
        4 => 2,
        8 => 3,
        16 => 4,
        32 => 5,
        _ => 2,
    }
}

fn read_pitch_for_track(
    timeline: &crate::state::TimelineState,
    entry: &MidiExportTrackEntry,
) -> Result<(Vec<f32>, f64), String> {
    let root_id = &entry.root_track_id;
    let params = timeline
        .params_by_root_track
        .get(root_id)
        .ok_or_else(|| format!("no_params_for_root: {root_id}"))?;

    let fp = params.frame_period_ms.max(1e-6);
    let start_frame = (entry.start_sec * 1000.0 / fp).floor() as usize;
    let end_frame = (entry.end_sec * 1000.0 / fp).ceil() as usize;
    let frame_count = end_frame.saturating_sub(start_frame);

    if frame_count == 0 {
        return Err(ErrorCode::EmptyRange.code().into());
    }

    // Read the main pitch (same as get_param_frames: edit==0 && orig!=0 → orig)
    let mut pitch: Vec<f32> = Vec::with_capacity(frame_count);
    for i in 0..frame_count {
        let idx = start_frame + i;
        let o = params.pitch_orig.get(idx).copied().unwrap_or(0.0);
        let e_raw = params.pitch_edit.get(idx).copied().unwrap_or(0.0);
        let v = if e_raw == 0.0 && o != 0.0 { o } else { e_raw };
        pitch.push(v);
    }

    // For a sub-track apply its pitch offset (Tempo Map aware: effective scale per frame time)
    if entry.track_id != entry.root_track_id {
        let cents_key = format!("{CHILD_CENTS_PREFIX}{}", entry.track_id);
        let degrees_key = format!("{CHILD_DEGREES_PREFIX}{}", entry.track_id);

        let cents_curve = params.extra_curves.get(&cents_key);
        let degrees_curve = params.extra_curves.get(&degrees_key);
        let scale_segments = timeline.scale_segments();
        let mut cursor = crate::pitch_editing::ScaleSegmentsCursor::new(&scale_segments);

        for i in 0..frame_count {
            let frame_idx = start_frame + i;

            let cents_offset = cents_curve
                .and_then(|c| c.get(frame_idx).copied())
                .unwrap_or(0.0) as f64;
            let degree_offset = degrees_curve
                .and_then(|c| c.get(frame_idx).copied())
                .unwrap_or(0.0) as f64;

            if cents_offset.abs() > 1e-9 || degree_offset.abs() > 1e-9 {
                let v = pitch[i] as f64 + cents_offset / 100.0;
                let scale_notes = cursor.notes_at((frame_idx as f64) * fp / 1000.0);
                let v = transpose_midi_by_scale_steps(v, degree_offset, scale_notes);
                pitch[i] = v as f32;
            }
        }
    }

    Ok((pitch, fp))
}

const EXPORT_FRAME_PERIOD_MS: f64 = 5.0;

/// When track-level `TrackParamsState` is unavailable, computes the clip's pitch curve over its
/// timeline range directly from the clip's FCPE cache (or MIDI note data).
fn read_pitch_for_clip(
    timeline: &TimelineState,
    entry: &MidiExportTrackEntry,
) -> Result<(Vec<f32>, f64), String> {
    let clip_id = entry
        .clip_id
        .as_ref()
        .ok_or_else(|| "no_clip_id_for_fallback".to_string())?;
    let clip = timeline
        .clips
        .iter()
        .find(|c| c.id == *clip_id)
        .ok_or_else(|| format!("clip_not_found: {clip_id}"))?;

    let fp = EXPORT_FRAME_PERIOD_MS.max(1e-6);
    let clip_len = clip.length_sec.max(0.0);
    let target_frames = ((clip_len * 1000.0) / fp).round().max(1.0) as usize;

    if let Some(notes) = clip.pitch_source_notes() {
        let mut midi_curve = vec![0.0f32; target_frames];

        let pr = clip.playback_rate as f64;
        let pr_valid = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };
        // Consumption window (non-Loop reverse anchors at se: win=[se−len·r, se]), consistent
        // with the engine emit / assemble window model.
        let src_end = if clip.source_end_sec > 0.0 {
            clip.source_end_sec
        } else {
            notes
                .iter()
                .map(|n| n.end_sec)
                .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap_or(clip_len)
                .max(clip_len)
        };
        let src_start = if !clip.loop_enabled && clip.reversed {
            src_end - clip_len * pr_valid
        } else {
            clip.source_start_sec
        };
        let src_total_len = src_end - src_start;

        for note in &notes {
            // Loop (looping source): wrap-place notes anchored at media duration D (same as the
            // realtime engine / assemble placement). Do not filter visibility by window
            // comparison: the "wrapped window" (start > end) from a split would mark every note
            // out of range.
            if let Some(placement) =
                crate::state::place_note_occurrence_in_loop(clip, note.start_sec, note.end_sec, fp)
            {
                let note_value = note.note;
                for (write_start, write_end) in placement.write_ranges(target_frames) {
                    for frame in write_start..write_end {
                        let current = midi_curve[frame];
                        if note_value > current || current <= 0.0 {
                            midi_curve[frame] = note_value;
                        }
                    }
                }
                continue;
            }

            if note.end_sec <= src_start || note.start_sec >= src_end {
                continue;
            }
            let rel_start = (note.start_sec - src_start).max(0.0);
            let rel_end = (note.end_sec - src_start).min(src_total_len);
            if rel_end <= rel_start {
                continue;
            }
            let (eff_start, eff_end) = if clip.reversed {
                (
                    (src_total_len - rel_end).max(0.0),
                    (src_total_len - rel_start).min(src_total_len),
                )
            } else {
                (rel_start, rel_end)
            };
            if eff_end <= eff_start {
                continue;
            }
            let note_start_frame = ((eff_start / pr_valid * 1000.0) / fp).round() as usize;
            let note_end_frame = ((eff_end / pr_valid * 1000.0) / fp).round() as usize;
            let write_end = note_end_frame.min(target_frames);
            if note_start_frame < write_end {
                let note_value = note.note;
                for frame in note_start_frame..write_end {
                    let current = midi_curve[frame];
                    if note_value > current || current <= 0.0 {
                        midi_curve[frame] = note_value;
                    }
                }
            }
        }

        if clip.midi_fill_gaps && target_frames > 0 {
            let first = midi_curve.iter().position(|&v| v > 0.0);
            let last = midi_curve.iter().rposition(|&v| v > 0.0);
            if let (Some(f), Some(l)) = (first, last) {
                if f < l {
                    let mut last_pitch: f32 = 0.0;
                    for i in f..=l {
                        let current = midi_curve[i];
                        if current > 0.0 {
                            last_pitch = current;
                        } else if last_pitch > 0.0 {
                            midi_curve[i] = last_pitch;
                        }
                    }
                }
            }
        }

        return Ok((midi_curve, fp));
    }

    let full_midi = crate::pitch_analysis::clip_analysis::compute_clip_pitch_midi(clip, fp)
        .ok_or_else(|| format!("fcpe_failed_for_clip: {clip_id}"))?;

    let pr = clip.playback_rate as f64;
    let pr = if pr.is_finite() && pr > 0.0 { pr } else { 1.0 };

    // Non-Loop reverse: pass the real consumption window [se−len·r, se] (reversed below).
    let (trim_src_start, trim_src_end) = crate::state::clip_pitch_trim_window_sec(clip);
    let mut curve = crate::pitch_analysis::curve::trim_and_resample_midi(
        &full_midi,
        fp,
        trim_src_start,
        trim_src_end,
        pr,
        clip_len,
        clip.loop_enabled,
        crate::state::clip_source_media_duration_sec(clip),
        clip.reversed && clip.loop_enabled,
    );

    if clip.reversed && !clip.loop_enabled && !curve.is_empty() {
        // Non-Loop reverse: reverse the curve as a whole (existing convention). Loop-mode reverse
        // is already handled inside trim_and_resample_midi as "wrap down from source_end", so no
        // second reversal.
        curve.reverse();
    }

    Ok((curve, fp))
}

/// Chooses the pitch data source for export.
///
/// - Compose tracks: prefer the track-level curve (including pitch_edit, sub-track offsets).
/// - Non-Compose tracks: the track-level curve is usually an all-zero placeholder, so when the
///   request carries a `clip_id` it falls back to clip-level reading: MIDI clips expand notes
///   directly, audio clips run FCPE on demand. Export works without enabling Compose.
fn read_pitch_for_export(
    timeline: &TimelineState,
    entry: &MidiExportTrackEntry,
) -> Result<(Vec<f32>, f64), String> {
    let compose_enabled = timeline
        .tracks
        .iter()
        .find(|track| track.id == entry.root_track_id)
        .map(|track| track.compose_enabled)
        .unwrap_or(false);

    let track_has_pitch = timeline
        .params_by_root_track
        .get(&entry.root_track_id)
        .map(|params| {
            params.pitch_orig.iter().any(|value| *value > 0.0)
                || params.pitch_edit.iter().any(|value| *value > 0.0)
        })
        .unwrap_or(false);

    if entry.clip_id.is_some() && (!compose_enabled || !track_has_pitch) {
        // If clip-level reading fails, try track-level data so existing pitch edits are not lost
        // (hence only `Ok` is handled here; failures fall through to the track-level path below).
        if let Ok(values) = read_pitch_for_clip(timeline, entry) {
            return Ok(values);
        }
    }

    read_pitch_for_track(timeline, entry)
}

/// Track-name interning: `midly`'s `TrackEvent` needs a `'static` borrow, so a local string
/// cannot be borrowed. Interning by name leaks each distinct name only once per process;
/// otherwise every export would `Box::leak` again and the leak would grow without bound.
fn intern_track_name(name: &str) -> &'static [u8] {
    static INTERNED: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<&'static [u8]>>,
    > = std::sync::OnceLock::new();
    let set = INTERNED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    let mut guard = set.lock_or_recover();
    if let Some(existing) = guard.get(name.as_bytes()) {
        return existing;
    }
    let leaked: &'static [u8] = Box::leak(name.as_bytes().to_vec().into_boxed_slice());
    guard.insert(leaked);
    leaked
}

/// Exports the pitch curves of a timeline snapshot as a MIDI file.
///
/// The caller must clone the timeline first: export may trigger FCPE pitch analysis (minutes on
/// long media), and running it while holding the timeline lock would freeze all commands and
/// UI polling. The `&TimelineState` signature puts that discipline at the call site.
pub fn export_pitch_to_midi(
    timeline: &TimelineState,
    request: MidiExportRequest,
) -> serde_json::Value {
    let timeline = timeline.clone();

    let channels = assign_channels(request.tracks.len());
    let mut midi_tracks: Vec<Vec<TrackEvent<'static>>> =
        Vec::with_capacity(request.tracks.len() + 1);

    // Track 0: Conductor (Tempo Map aware: tempo / time / key changes written as meta events)
    midi_tracks.push(make_conductor_track(
        &timeline,
        request.bpm,
        request.beats_per_bar,
        &request.base_scale,
    ));
    let tick_converter = TempoTickConverter::new(&timeline, request.bpm);

    let mut any_pitch_data = false;

    for (idx, entry) in request.tracks.iter().enumerate() {
        let channel = channels[idx];

        let name_bytes: &'static [u8] = intern_track_name(&entry.name);

        let (pitch_values, fp) = match read_pitch_for_export(&timeline, entry) {
            Ok(v) => v,
            Err(_) => {
                midi_tracks.push(vec![
                    TrackEvent {
                        delta: delta_u28(0),
                        kind: TrackEventKind::Meta(MetaMessage::TrackName(name_bytes)),
                    },
                    TrackEvent {
                        delta: delta_u28(0),
                        kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
                    },
                ]);
                continue;
            }
        };

        let has_pitch = pitch_values.iter().any(|v| *v > 0.0);
        any_pitch_data = any_pitch_data || has_pitch;

        let mut events = vec![TrackEvent {
            delta: delta_u28(0),
            kind: TrackEventKind::Meta(MetaMessage::TrackName(name_bytes)),
        }];

        if has_pitch {
            let track_events = pitch_curve_to_track_events(
                &pitch_values,
                fp,
                entry.start_sec,
                channel,
                &tick_converter,
            );
            events.extend(track_events);
        }

        events.push(TrackEvent {
            delta: delta_u28(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });

        midi_tracks.push(events);
    }

    if !any_pitch_data {
        let all_no_pitch = request.tracks.iter().all(|entry| {
            timeline
                .params_by_root_track
                .get(&entry.root_track_id)
                .map(|p| {
                    !p.pitch_edit.iter().any(|v| *v > 0.0) && !p.pitch_orig.iter().any(|v| *v > 0.0)
                })
                .unwrap_or(true)
        });
        if all_no_pitch {
            return serde_json::json!({"ok": false, "error": ErrorCode::NoPitchData.code()});
        }
    }

    let smf = Smf {
        header: Header::new(
            Format::Parallel,
            Timing::Metrical(midly::num::u15::new(TICKS_PER_BEAT)),
        ),
        tracks: midi_tracks,
    };

    let mut file = match fs::File::create(&request.output_path) {
        Ok(f) => f,
        Err(e) => {
            return serde_json::json!({"ok": false, "error": format!("io_error: {}", e)});
        }
    };

    match smf.write_std(&mut file) {
        Ok(_) => {
            let _ = file.flush();
            serde_json::json!({"ok": true})
        }
        Err(e) => {
            serde_json::json!({"ok": false, "error": format!("midi_write_error: {}", e)})
        }
    }
}

#[cfg(test)]
mod tests;
