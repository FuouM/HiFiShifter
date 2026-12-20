// Standard MIDI file parsing (midly) into track info and note events for pitch_edit import.
//
// Design notes: docs/backend/hifishifter-kernel/midi_import.md

use crate::{error_code::ErrorCode, sync::MutexExt};
use std::fs;
use std::path::Path;

use midly::{MetaMessage, MidiMessage, Smf, TrackEventKind};
use serde::{Deserialize, Serialize};

/// Summary of one MIDI track.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MidiTrackInfo {
    /// Track index (0-based).
    pub index: usize,
    /// Track name from Meta events; may be empty.
    pub name: String,
    /// Number of notes in the track.
    pub note_count: usize,
    /// Lowest pitch (MIDI note number).
    pub min_note: u8,
    /// Highest pitch (MIDI note number).
    pub max_note: u8,
    pub channel_mask: u16,
    pub has_pitch_bend: bool,
    pub has_cc: bool,
    pub has_sysex: bool,
    pub program: Option<u8>,
    pub length_sec: f64,
    pub tempo_event_count: usize,
    pub time_signature_count: usize,
    pub key_signature_count: usize,
}

/// One note event.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MidiNoteEvent {
    /// Start time (seconds).
    #[serde(alias = "startSec")]
    pub start_sec: f64,
    /// End time (seconds).
    #[serde(alias = "endSec")]
    pub end_sec: f64,
    /// MIDI note number (0.0-127.0), pitch-bend offset included.
    pub note: f32,
    /// Velocity (0-127).
    #[serde(alias = "velocity")]
    pub velocity: u8,
    /// MIDI channel (0-15).
    #[serde(alias = "channel")]
    pub channel: u8,
    /// Whether the note is muted (host/file mute flag).
    #[serde(default)]
    pub muted: bool,
    /// Note Off velocity; 0 when the file has none.
    #[serde(default)]
    pub release_velocity: u8,
}

/// Result of parsing a MIDI file.
pub struct MidiParseResult {
    pub tracks: Vec<MidiTrackInfo>,
    /// Per-track note events (legacy pitch path: bend baked in, polyphony split).
    pub track_notes: Vec<Vec<MidiNoteEvent>>,
    /// Per-track full MIDI Take data (new path: nominal pitch + expression/control events).
    pub track_data: Vec<crate::midi_take::MidiTakeData>,
    /// Initial BPM (first Tempo event, or the fallback).
    pub initial_bpm: f64,
    /// Whether the file contains real Tempo events (not the fallback).
    pub has_tempo: bool,
    /// Global Tempo events: (abs_tick, microseconds per beat).
    pub tempo_events: Vec<(u64, f64)>,
    /// Global time-signature events: (abs_tick, numerator, denominator).
    pub time_signature_events: Vec<(u64, u32, u32)>,
    /// Global key-signature events: (abs_tick, sharps/flats -7..=7).
    pub key_signature_events: Vec<(u64, i8, bool)>,
    /// Ticks per quarter note (ticks per second for SMPTE).
    pub ticks_per_beat: f64,
    pub is_smpte: bool,
}

/// Converts a raw pitch-bend value and bend range to a semitone offset.
#[inline]
fn raw_pb_to_semitones(raw: i16, range_semitones: f32) -> f32 {
    (raw as f32 - 8192.0) / 8192.0 * range_semitones
}

/// On a pitch-bend event, splits every sounding note on the channel: closes the current
/// segment with the old bend offset and opens a new one at the current time.
fn split_active_notes_on_channel(
    active_notes: &mut [Option<(f64, u8, u8)>; 128],
    notes: &mut Vec<MidiNoteEvent>,
    channel: u8,
    split_time_sec: f64,
    channel_pb: &[i16; 16],
    channel_bend_range: &[f32; 16],
) {
    for note_idx in 0..128u8 {
        if let Some((start_sec, velocity, note_ch)) = active_notes[note_idx as usize] {
            if note_ch == channel && start_sec < split_time_sec {
                let pb_semitones = raw_pb_to_semitones(
                    channel_pb[channel as usize],
                    channel_bend_range[channel as usize],
                );
                let adjusted_note = (note_idx as f32 + pb_semitones).clamp(0.0, 127.0);
                notes.push(MidiNoteEvent {
                    start_sec,
                    end_sec: split_time_sec,
                    note: adjusted_note,
                    velocity,
                    channel: note_ch,
                    muted: false,
                    release_velocity: 0,
                });
                // Open a new segment from the current time.
                active_notes[note_idx as usize] = Some((split_time_sec, velocity, note_ch));
            }
        }
    }
}

/// Parses a MIDI file into track info and note events.
///
/// `fallback_bpm` is used when the file has no Tempo event; `None` means 120 BPM.
pub fn parse_midi_file(path: &Path, fallback_bpm: Option<f64>) -> Result<MidiParseResult, String> {
    let data = fs::read(path).map_err(|e| format!("io_error: {}", e))?;
    parse_midi_data(&data, fallback_bpm)
}

/// Parses MIDI bytes into track info and note events.
///
/// `fallback_bpm` is used when the data has no Tempo event; `None` means 120 BPM.
pub fn parse_midi_bytes(data: &[u8], fallback_bpm: Option<f64>) -> Result<MidiParseResult, String> {
    parse_midi_data(data, fallback_bpm)
}

fn parse_midi_data(data: &[u8], fallback_bpm: Option<f64>) -> Result<MidiParseResult, String> {
    const MAX_MIDI_BYTES: usize = 64 * 1024 * 1024;
    const MAX_TRACKS: usize = 256;
    const MAX_EVENTS: usize = 1_000_000;
    const MAX_NOTES_PER_TRACK: usize = 200_000;
    if data.len() > MAX_MIDI_BYTES {
        return Err(ErrorCode::MidiTooLarge.code().to_string());
    }
    let smf = Smf::parse(data).map_err(|e| format!("midi_parse_error: {}", e))?;
    if smf.tracks.len() > MAX_TRACKS {
        return Err(ErrorCode::MidiTrackBudgetExceeded.code().to_string());
    }
    let event_count: usize = smf.tracks.iter().map(|track| track.len()).sum();
    if event_count > MAX_EVENTS {
        return Err(ErrorCode::MidiEventBudgetExceeded.code().to_string());
    }

    // Parse the tempo map (used to convert ticks to seconds).
    let ticks_per_beat = match smf.header.timing {
        midly::Timing::Metrical(tpb) => tpb.as_int() as f64,
        midly::Timing::Timecode(fps, sub) => {
            let fps_val = match fps.as_int() {
                24 => 24.0,
                25 => 25.0,
                29 => 29.97,
                30 => 30.0,
                other => other as f64,
            };
            fps_val * sub as f64
        }
    };

    // Collect global tempo events.
    let mut tempo_events: Vec<(u64, f64)> = Vec::new(); // (abs_tick, microseconds_per_beat)
    for track in &smf.tracks {
        let mut abs_tick: u64 = 0;
        for event in track {
            abs_tick += event.delta.as_int() as u64;
            if let TrackEventKind::Meta(MetaMessage::Tempo(tempo)) = event.kind {
                tempo_events.push((abs_tick, tempo.as_int() as f64));
            }
        }
    }

    // Collect global time-signature events (FF 58 04 nn dd cc bb).
    // `dd` is a power of two (dd=2 -> quarter note, denominator 4); midly's second
    // TimeSignature field is that raw exponent and must be converted to the denominator.
    let mut time_signature_events: Vec<(u64, u32, u32)> = Vec::new();
    // Collect global key-signature events (FF 59 02 sf mi).
    let mut key_signature_events: Vec<(u64, i8, bool)> = Vec::new();
    for track in &smf.tracks {
        let mut abs_tick: u64 = 0;
        for event in track {
            abs_tick += event.delta.as_int() as u64;
            match event.kind {
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, den_pow2, _cc, _bb)) => {
                    let denominator = (2u32)
                        .checked_pow(den_pow2 as u32)
                        .filter(|d| matches!(d, 1 | 2 | 4 | 8 | 16 | 32))
                        .unwrap_or(4);
                    time_signature_events.push((abs_tick, num as u32, denominator));
                }
                TrackEventKind::Meta(MetaMessage::KeySignature(sf, mi)) => {
                    key_signature_events.push((abs_tick, sf, mi));
                }
                _ => {}
            }
        }
    }
    time_signature_events.sort_by_key(|&(tick, _, _)| tick);
    key_signature_events.sort_by_key(|&(tick, _, _)| tick);

    let has_tempo = !tempo_events.is_empty();

    // No tempo event: use fallback_bpm or the default 120 BPM.
    if !has_tempo {
        let us_per_beat = match fallback_bpm {
            Some(bpm) if bpm > 0.0 && bpm.is_finite() => 60_000_000.0 / bpm,
            _ => 500_000.0, // 120 BPM
        };
        tempo_events.push((0, us_per_beat));
    }
    tempo_events.sort_by_key(|&(tick, _)| tick);

    // Extract the initial BPM.
    let initial_bpm = {
        let first_us = tempo_events.first().map(|&(_, us)| us).unwrap_or(500_000.0);
        if first_us > 0.0 && first_us.is_finite() {
            60_000_000.0 / first_us
        } else {
            120.0
        }
    };

    let is_smpte = matches!(smf.header.timing, midly::Timing::Timecode(_, _));

    let track_count = smf.tracks.len();
    let mut all_tracks = Vec::with_capacity(track_count);
    let mut all_track_notes = Vec::with_capacity(track_count);

    for (track_idx, track) in smf.tracks.iter().enumerate() {
        let mut track_name = String::new();
        let mut notes: Vec<MidiNoteEvent> = Vec::new();

        // Sounding notes: index is the key -> (start_sec, velocity, channel).
        let mut active_notes: [Option<(f64, u8, u8)>; 128] = [None; 128];
        let mut abs_tick: u64 = 0;

        // -- per-channel pitch-bend state --
        // Current raw bend value (0-16383, 8192 = center).
        let mut channel_pb: [i16; 16] = [8192; 16];
        // Per-channel bend range in semitones; default +/-2, changed via RPN 00 00.
        let mut channel_bend_range: [f32; 16] = [2.0; 16];
        // RPN parameter selection state.
        let mut rpn_msb: [u8; 16] = [0x7F; 16];
        let mut rpn_lsb: [u8; 16] = [0x7F; 16];
        // Pending Data Entry LSB (cents part).
        let mut pending_bend_range_cents: [Option<f32>; 16] = [None; 16];

        for event in track {
            abs_tick += event.delta.as_int() as u64;

            match event.kind {
                TrackEventKind::Meta(MetaMessage::TrackName(name_bytes)) => {
                    if track_name.is_empty() {
                        track_name = String::from_utf8_lossy(name_bytes).into_owned();
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } => {
                            let raw_note = key.as_int() as f32;
                            let velocity = vel.as_int();
                            let current_sec =
                                tick_to_sec(abs_tick, ticks_per_beat, &tempo_events, is_smpte);

                            if velocity == 0 {
                                // NoteOn with velocity 0 is a NoteOff.
                                if let Some((start_sec, start_vel, note_ch)) =
                                    active_notes[raw_note as usize].take()
                                {
                                    let pb_semitones = raw_pb_to_semitones(
                                        channel_pb[note_ch as usize],
                                        channel_bend_range[note_ch as usize],
                                    );
                                    let adjusted_note = (raw_note + pb_semitones).clamp(0.0, 127.0);
                                    notes.push(MidiNoteEvent {
                                        start_sec,
                                        end_sec: current_sec,
                                        note: adjusted_note,
                                        velocity: start_vel,
                                        channel: note_ch,
                                        muted: false,
                                        release_velocity: 0,
                                    });
                                }
                            } else {
                                // Close an already sounding note of the same key first.
                                if let Some((start_sec, start_vel, prev_ch)) =
                                    active_notes[raw_note as usize].take()
                                {
                                    let pb_semitones = raw_pb_to_semitones(
                                        channel_pb[prev_ch as usize],
                                        channel_bend_range[prev_ch as usize],
                                    );
                                    let adjusted_note = (raw_note + pb_semitones).clamp(0.0, 127.0);
                                    notes.push(MidiNoteEvent {
                                        start_sec,
                                        end_sec: current_sec,
                                        note: adjusted_note,
                                        velocity: start_vel,
                                        channel: prev_ch,
                                        muted: false,
                                        release_velocity: 0,
                                    });
                                }
                                active_notes[raw_note as usize] = Some((current_sec, velocity, ch));
                            }
                        }
                        MidiMessage::NoteOff { key, .. } => {
                            let note = key.as_int();
                            if let Some((start_sec, start_vel, note_ch)) =
                                active_notes[note as usize].take()
                            {
                                let end_sec =
                                    tick_to_sec(abs_tick, ticks_per_beat, &tempo_events, is_smpte);
                                let pb_semitones = raw_pb_to_semitones(
                                    channel_pb[note_ch as usize],
                                    channel_bend_range[note_ch as usize],
                                );
                                let adjusted_note = (note as f32 + pb_semitones).clamp(0.0, 127.0);
                                notes.push(MidiNoteEvent {
                                    start_sec,
                                    end_sec,
                                    note: adjusted_note,
                                    velocity: start_vel,
                                    channel: note_ch,
                                    muted: false,
                                    release_velocity: 0,
                                });
                            }
                        }
                        MidiMessage::PitchBend { bend } => {
                            let current_sec =
                                tick_to_sec(abs_tick, ticks_per_beat, &tempo_events, is_smpte);
                            // Split all sounding notes on this channel (old bend closes the
                            // played part, a new segment opens now).
                            split_active_notes_on_channel(
                                &mut active_notes,
                                &mut notes,
                                ch,
                                current_sec,
                                &channel_pb,
                                &channel_bend_range,
                            );
                            // Update the bend value.
                            let raw = bend.0.as_int() as i16;
                            channel_pb[ch as usize] = raw;
                        }
                        MidiMessage::Controller { controller, value } => {
                            let ctrl = controller.as_int();
                            let val = value.as_int();
                            match ctrl {
                                // RPN MSB (CC 101)
                                101 => {
                                    rpn_msb[ch as usize] = val;
                                }
                                // RPN LSB (CC 100)
                                100 => {
                                    rpn_lsb[ch as usize] = val;
                                }
                                // Data Entry MSB (CC 6)
                                6 => {
                                    if rpn_msb[ch as usize] == 0 && rpn_lsb[ch as usize] == 0 {
                                        let semitones = val as f32;
                                        let cents =
                                            pending_bend_range_cents[ch as usize].unwrap_or(0.0);
                                        channel_bend_range[ch as usize] =
                                            (semitones + cents / 100.0).max(0.0);
                                        pending_bend_range_cents[ch as usize] = None;
                                    }
                                }
                                // Data Entry LSB (CC 38)
                                38 if rpn_msb[ch as usize] == 0 && rpn_lsb[ch as usize] == 0 => {
                                    pending_bend_range_cents[ch as usize] = Some(val as f32);
                                    let current_msb = channel_bend_range[ch as usize].trunc();
                                    channel_bend_range[ch as usize] =
                                        (current_msb + val as f32 / 100.0).max(0.0);
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        // Close all unterminated notes at the end of the track.
        let end_sec = tick_to_sec(abs_tick, ticks_per_beat, &tempo_events, is_smpte);
        for (note_idx, note_data) in active_notes.iter().enumerate() {
            if let Some((start_sec, velocity, ch)) = *note_data {
                let pb_semitones =
                    raw_pb_to_semitones(channel_pb[ch as usize], channel_bend_range[ch as usize]);
                let adjusted_note = (note_idx as f32 + pb_semitones).clamp(0.0, 127.0);
                notes.push(MidiNoteEvent {
                    start_sec,
                    end_sec,
                    note: adjusted_note,
                    velocity,
                    channel: ch,
                    muted: false,
                    release_velocity: 0,
                });
            }
        }

        // Sort by start time.
        notes.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let note_count = notes.len();
        if note_count > MAX_NOTES_PER_TRACK {
            return Err(ErrorCode::MidiNoteBudgetExceeded.code().to_string());
        }
        let (min_note, max_note) = if notes.is_empty() {
            (0.0f32, 0.0f32)
        } else {
            notes
                .iter()
                .fold((127.0f32, 0.0f32), |(curr_min, curr_max), n| {
                    (curr_min.min(n.note), curr_max.max(n.note))
                })
        };

        all_tracks.push(MidiTrackInfo {
            index: track_idx,
            name: track_name,
            note_count,
            min_note: min_note as u8,
            max_note: max_note as u8,
            channel_mask: 0,
            has_pitch_bend: false,
            has_cc: false,
            has_sysex: false,
            program: None,
            length_sec: end_sec.max(0.0),
            tempo_event_count: 0,
            time_signature_count: 0,
            key_signature_count: 0,
        });
        all_track_notes.push(notes);
    }

    let track_data = build_track_data(
        &smf,
        ticks_per_beat,
        is_smpte,
        &tempo_events,
        initial_bpm,
        &time_signature_events,
        &key_signature_events,
    );
    for (info, data) in all_tracks.iter_mut().zip(&track_data) {
        let mut channel_mask = 0u16;
        for note in &data.notes {
            channel_mask |= 1u16 << note.channel.min(15);
        }
        info.channel_mask = channel_mask;
        info.has_pitch_bend = data.expression.iter().any(|event| {
            matches!(
                event.kind,
                crate::midi_take::MidiExpressionKind::PitchBend { .. }
            )
        });
        info.has_cc = data.expression.iter().any(|event| {
            matches!(
                event.kind,
                crate::midi_take::MidiExpressionKind::ControlChange { .. }
            )
        });
        info.has_sysex = data.expression.iter().any(|event| {
            matches!(
                event.kind,
                crate::midi_take::MidiExpressionKind::SysEx { .. }
            )
        });
        info.program = data.expression.iter().find_map(|event| match event.kind {
            crate::midi_take::MidiExpressionKind::ProgramChange { program, .. } => Some(program),
            _ => None,
        });
        info.length_sec = data.effective_length_sec();
        info.tempo_event_count = data.tempo_map.len();
        info.time_signature_count = data.time_signatures.len();
        info.key_signature_count = data.key_signatures.len();
    }
    Ok(MidiParseResult {
        tracks: all_tracks,
        track_notes: all_track_notes,
        track_data,
        initial_bpm,
        has_tempo,
        tempo_events,
        time_signature_events,
        key_signature_events,
        ticks_per_beat,
        is_smpte,
    })
}

/// Parses one track into full MIDI Take data (nominal pitch + expression/control events).
///
/// Lives alongside the legacy parser; both share the same tick-to-seconds conversion.
fn build_track_data(
    smf: &Smf,
    ticks_per_beat: f64,
    is_smpte: bool,
    tempo_events: &[(u64, f64)],
    initial_bpm: f64,
    time_signature_events: &[(u64, u32, u32)],
    key_signature_events: &[(u64, i8, bool)],
) -> Vec<crate::midi_take::MidiTakeData> {
    use crate::midi_take::{
        MidiExpressionEvent, MidiExpressionKind, MidiKeySignatureEvent, MidiTakeData,
        MidiTempoEvent, MidiTimeSignatureEvent, PitchSourceState, PitchSourceTarget,
    };

    let to_sec = |tick: u64| tick_to_sec(tick, ticks_per_beat, tempo_events, is_smpte);
    let tempo_map: Vec<MidiTempoEvent> = tempo_events
        .iter()
        .filter_map(|&(tick, us)| {
            if us > 0.0 && us.is_finite() {
                Some(MidiTempoEvent {
                    time_sec: to_sec(tick),
                    bpm: (60_000_000.0 / us).clamp(10.0, 960.0),
                })
            } else {
                None
            }
        })
        .collect();
    let time_signatures: Vec<MidiTimeSignatureEvent> = time_signature_events
        .iter()
        .map(|&(tick, numerator, denominator)| MidiTimeSignatureEvent {
            time_sec: to_sec(tick),
            numerator,
            denominator,
        })
        .collect();
    let key_signatures: Vec<MidiKeySignatureEvent> = key_signature_events
        .iter()
        .map(|&(tick, sharps_flats, minor)| MidiKeySignatureEvent {
            time_sec: to_sec(tick),
            sharps_flats,
            minor,
        })
        .collect();

    smf.tracks
        .iter()
        .enumerate()
        .map(|(track_index, track)| {
            let mut name = format!("MIDI {}", track_index + 1);
            let mut notes: Vec<MidiNoteEvent> = Vec::new();
            // One stack per (channel, key): on overlap, NoteOff closes the earliest note.
            let mut active: Vec<Vec<(f64, u8)>> = vec![Vec::new(); 16 * 128];
            let mut expression: Vec<MidiExpressionEvent> = Vec::new();
            let mut bend_ranges = [2.0f32; 16];
            let mut rpn_msb = [0x7Fu8; 16];
            let mut rpn_lsb = [0x7Fu8; 16];
            let mut pending_cents = [0.0f32; 16];
            let mut abs_tick = 0u64;
            let mut last_event_tick = 0u64;

            for event in track {
                abs_tick += event.delta.as_int() as u64;
                last_event_tick = last_event_tick.max(abs_tick);
                let now = to_sec(abs_tick);
                match event.kind {
                    TrackEventKind::Meta(meta) => match meta {
                        MetaMessage::TrackName(bytes) => {
                            let decoded = String::from_utf8_lossy(bytes).trim().to_string();
                            if !decoded.is_empty() {
                                name = decoded;
                            }
                        }
                        MetaMessage::Tempo(_)
                        | MetaMessage::TimeSignature(..)
                        | MetaMessage::KeySignature(..)
                        | MetaMessage::EndOfTrack => {}
                        other => {
                            if let Some((kind, data)) = meta_to_expression(other) {
                                expression.push(MidiExpressionEvent {
                                    time_sec: now,
                                    kind: MidiExpressionKind::Meta { kind, data },
                                });
                            }
                        }
                    },
                    TrackEventKind::SysEx(data) => {
                        expression.push(MidiExpressionEvent {
                            time_sec: now,
                            kind: MidiExpressionKind::SysEx {
                                data: data.to_vec(),
                            },
                        });
                    }
                    TrackEventKind::Escape(data) => {
                        expression.push(MidiExpressionEvent {
                            time_sec: now,
                            kind: MidiExpressionKind::SysEx {
                                data: [vec![0xF7], data.to_vec()].concat(),
                            },
                        });
                    }
                    TrackEventKind::Midi { channel, message } => {
                        let ch = channel.as_int();
                        match message {
                            MidiMessage::NoteOn { key, vel } => {
                                let key = key.as_int();
                                if vel.as_int() == 0 {
                                    if let Some((start, velocity)) =
                                        close_note(&mut active, ch, key)
                                    {
                                        notes.push(MidiNoteEvent {
                                            start_sec: start,
                                            end_sec: now,
                                            note: key as f32,
                                            velocity,
                                            channel: ch,
                                            muted: false,
                                            release_velocity: 0,
                                        });
                                    }
                                } else {
                                    active[(ch as usize) * 128 + key as usize]
                                        .push((now, vel.as_int()));
                                }
                            }
                            MidiMessage::NoteOff { key, vel } => {
                                let key = key.as_int();
                                if let Some((start, velocity)) = close_note(&mut active, ch, key) {
                                    notes.push(MidiNoteEvent {
                                        start_sec: start,
                                        end_sec: now,
                                        note: key as f32,
                                        velocity,
                                        channel: ch,
                                        muted: false,
                                        release_velocity: vel.as_int(),
                                    });
                                }
                            }
                            MidiMessage::PitchBend { bend } => {
                                expression.push(MidiExpressionEvent {
                                    time_sec: now,
                                    kind: MidiExpressionKind::PitchBend {
                                        channel: ch,
                                        value: (bend.0.as_int() as i32 - 8192).clamp(-8192, 8191)
                                            as i16,
                                    },
                                });
                            }
                            MidiMessage::Controller { controller, value } => {
                                let cc = controller.as_int();
                                let val = value.as_int();
                                expression.push(MidiExpressionEvent {
                                    time_sec: now,
                                    kind: MidiExpressionKind::ControlChange {
                                        channel: ch,
                                        controller: cc,
                                        value: val,
                                    },
                                });
                                match cc {
                                    101 => rpn_msb[ch as usize] = val,
                                    100 => rpn_lsb[ch as usize] = val,
                                    6 if rpn_msb[ch as usize] == 0 && rpn_lsb[ch as usize] == 0 => {
                                        bend_ranges[ch as usize] = (val as f32
                                            + pending_cents[ch as usize])
                                            .clamp(0.0, 96.0);
                                        pending_cents[ch as usize] = 0.0;
                                    }
                                    38 if rpn_msb[ch as usize] == 0
                                        && rpn_lsb[ch as usize] == 0 =>
                                    {
                                        pending_cents[ch as usize] = val as f32 / 100.0;
                                    }
                                    _ => {}
                                }
                            }
                            MidiMessage::ProgramChange { program } => {
                                expression.push(MidiExpressionEvent {
                                    time_sec: now,
                                    kind: MidiExpressionKind::ProgramChange {
                                        channel: ch,
                                        program: program.as_int(),
                                    },
                                });
                            }
                            MidiMessage::ChannelAftertouch { vel } => {
                                expression.push(MidiExpressionEvent {
                                    time_sec: now,
                                    kind: MidiExpressionKind::ChannelAftertouch {
                                        channel: ch,
                                        value: vel.as_int(),
                                    },
                                });
                            }
                            MidiMessage::Aftertouch { key, vel } => {
                                expression.push(MidiExpressionEvent {
                                    time_sec: now,
                                    kind: MidiExpressionKind::PolyAftertouch {
                                        channel: ch,
                                        key: key.as_int(),
                                        value: vel.as_int(),
                                    },
                                });
                            }
                        }
                    }
                }
            }

            let end_sec = to_sec(last_event_tick);
            for (slot, stack) in active.iter_mut().enumerate() {
                for (start, velocity) in stack.drain(..) {
                    notes.push(MidiNoteEvent {
                        start_sec: start,
                        end_sec: end_sec.max(start),
                        note: (slot % 128) as f32,
                        velocity,
                        channel: (slot / 128) as u8,
                        muted: false,
                        release_velocity: 0,
                    });
                }
            }
            notes.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
            let mut data = MidiTakeData {
                pitch_source: PitchSourceState::default(),
                pitch_target: PitchSourceTarget::default(),
                legacy_role: None,
                legacy_pitch_reference: None,
                notes,
                expression,
                length_sec: end_sec.max(0.0),
                source_bpm: initial_bpm,
                ticks_per_beat: if is_smpte {
                    0
                } else {
                    ticks_per_beat.round() as u16
                },
                pitch_bend_ranges: bend_ranges,
                tempo_map: tempo_map.clone(),
                time_signatures: time_signatures.clone(),
                key_signatures: key_signatures.clone(),
                name,
                source_path: String::new(),
                content_hash: String::new(),
                preview: crate::midi_take::MidiPreviewSettings::default(),
            };
            data.normalize();
            data.refresh_hash();
            data
        })
        .collect()
}

fn close_note(active: &mut [Vec<(f64, u8)>], channel: u8, key: u8) -> Option<(f64, u8)> {
    let slot = (channel as usize) * 128 + key as usize;
    let stack = active.get_mut(slot)?;
    if stack.is_empty() {
        None
    } else {
        Some(stack.remove(0))
    }
}

fn meta_to_expression(meta: MetaMessage<'_>) -> Option<(u8, Vec<u8>)> {
    match meta {
        MetaMessage::Text(bytes) => Some((0x01, bytes.to_vec())),
        MetaMessage::Copyright(bytes) => Some((0x02, bytes.to_vec())),
        MetaMessage::TrackName(_) => None,
        MetaMessage::InstrumentName(bytes) => Some((0x04, bytes.to_vec())),
        MetaMessage::Lyric(bytes) => Some((0x05, bytes.to_vec())),
        MetaMessage::Marker(bytes) => Some((0x06, bytes.to_vec())),
        MetaMessage::CuePoint(bytes) => Some((0x07, bytes.to_vec())),
        MetaMessage::ProgramName(bytes) => Some((0x08, bytes.to_vec())),
        MetaMessage::DeviceName(bytes) => Some((0x09, bytes.to_vec())),
        MetaMessage::MidiChannel(ch) => Some((0x20, vec![ch.as_int()])),
        MetaMessage::MidiPort(port) => Some((0x21, vec![port.as_int()])),
        MetaMessage::SequencerSpecific(bytes) => Some((0x7F, bytes.to_vec())),
        MetaMessage::Unknown(kind, bytes) => Some((kind, bytes.to_vec())),
        _ => None,
    }
}

/// Maps a MIDI key signature (sharps/flats -7..=7) to a built-in HiFiShifter scale key.
fn key_signature_to_scale_key(sf: i8) -> Option<String> {
    let key = match sf {
        0 => "C",
        1 => "G",
        2 => "D",
        3 => "A",
        4 => "E",
        5 => "B",
        6 => "Gb", // F# → Gb
        7 => "Db", // C# → Db
        -1 => "F",
        -2 => "Bb",
        -3 => "Eb",
        -4 => "Ab",
        -5 => "Db",
        -6 => "Gb",
        -7 => "B", // Cb → B
        _ => return None,
    };
    Some(key.to_string())
}

/// Builds the Tempo Map change points (time-anchored, seconds) from MIDI events.
///
/// - `import_tempo` / `import_time_signature` / `import_key_signature` select what to import;
/// - event times come from integrating the MIDI Tempo events;
/// - the list is sorted by position and always starts with a point at 0;
/// - returns `Some` only if there is a real change after 0 (otherwise `None`).
pub fn build_tempo_map_points_from_midi(
    result: &MidiParseResult,
    import_tempo: bool,
    import_time_signature: bool,
    import_key_signature: bool,
    fallback_bpm: f64,
    fallback_beats_per_bar: u32,
    fallback_denominator: u32,
) -> Option<Vec<crate::state::TempoPointData>> {
    // Collect events (position in seconds; skip disabled import types).
    struct Event {
        sec: f64,
        bpm: Option<f64>,
        numerator: Option<u32>,
        denominator: Option<u32>,
        scale_key: Option<String>,
    }
    let to_sec = |tick: u64| -> f64 {
        tick_to_sec(
            tick,
            result.ticks_per_beat,
            &result.tempo_events,
            result.is_smpte,
        )
    };

    let mut events: Vec<Event> = Vec::new();
    if import_tempo {
        for &(tick, us_per_beat) in &result.tempo_events {
            // Clamp BPM to 10..960 (see docs page): `is_finite` alone lets malformed values
            // through.
            if us_per_beat > 0.0 && us_per_beat.is_finite() {
                let bpm = (60_000_000.0 / us_per_beat).clamp(10.0, 960.0);
                events.push(Event {
                    sec: to_sec(tick),
                    bpm: Some(bpm),
                    numerator: None,
                    denominator: None,
                    scale_key: None,
                });
            }
        }
    }
    if import_time_signature {
        for &(tick, num, den) in &result.time_signature_events {
            events.push(Event {
                sec: to_sec(tick),
                bpm: None,
                numerator: Some(num.clamp(1, 32)),
                denominator: Some(if matches!(den, 1 | 2 | 4 | 8 | 16 | 32) {
                    den
                } else {
                    4
                }),
                scale_key: None,
            });
        }
    }
    if import_key_signature {
        for &(tick, sf, _minor) in &result.key_signature_events {
            if let Some(key) = key_signature_to_scale_key(sf) {
                events.push(Event {
                    sec: to_sec(tick),
                    bpm: None,
                    numerator: None,
                    denominator: None,
                    scale_key: Some(key),
                });
            }
        }
    }
    events.sort_by(|a, b| {
        a.sec
            .partial_cmp(&b.sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // Merge events into change points (several parameters may share a position).
    let mut merged: Vec<Event> = Vec::new();
    for event in events {
        let sec = event.sec.max(0.0);
        if let Some(last) = merged.last_mut() {
            if (last.sec - sec).abs() < 1e-6 {
                last.bpm = event.bpm.or(last.bpm);
                last.numerator = event.numerator.or(last.numerator);
                last.denominator = event.denominator.or(last.denominator);
                last.scale_key = event.scale_key.or_else(|| last.scale_key.clone());
                continue;
            }
        }
        merged.push(event);
    }

    if merged.is_empty() {
        return None;
    }

    // Compute the effective parameters per position (inherit forward; fallback if none).
    let mut current_bpm = fallback_bpm.clamp(10.0, 960.0);
    let mut current_num = fallback_beats_per_bar.clamp(1, 32);
    let mut current_den: u32 = if matches!(fallback_denominator, 1 | 2 | 4 | 8 | 16 | 32) {
        fallback_denominator
    } else {
        4
    };

    let mut points: Vec<crate::state::TempoPointData> = Vec::new();
    for (index, event) in merged.iter().enumerate() {
        if let Some(bpm) = event.bpm {
            current_bpm = bpm.clamp(10.0, 960.0);
        }
        if let Some(num) = event.numerator {
            current_num = num;
        }
        if let Some(den) = event.denominator {
            current_den = den;
        }
        points.push(crate::state::TempoPointData {
            id: format!("midi_tp_{index}"),
            position_sec: event.sec,
            bpm: current_bpm,
            numerator: Some(current_num),
            denominator: Some(current_den),
            scale: event
                .scale_key
                .as_ref()
                .map(|key| crate::state::TempoScaleData {
                    key: Some(key.clone()),
                    name: None,
                    notes: None,
                }),
        });
    }

    // Ensure a point at position 0 exists.
    if points
        .first()
        .map(|p| p.position_sec > 1e-9)
        .unwrap_or(false)
    {
        points.insert(
            0,
            crate::state::TempoPointData {
                id: "midi_tp_0".to_string(),
                position_sec: 0.0,
                bpm: fallback_bpm.clamp(10.0, 960.0),
                numerator: Some(fallback_beats_per_bar.clamp(1, 32)),
                denominator: Some(if matches!(fallback_denominator, 1 | 2 | 4 | 8 | 16 | 32) {
                    fallback_denominator
                } else {
                    4
                }),
                scale: None,
            },
        );
    }

    // Always return the list (at least the 0 point); the caller checks for real changes after 0.
    Some(points)
}

/// Clears the pitch_edit frame ranges the notes will cover, so existing edits cannot block
/// newly imported notes. "Highest note wins" still applies within one batch.
pub fn clear_pitch_edit_range_for_notes(
    notes: &[MidiNoteEvent],
    frame_period_ms: f64,
    pitch_edit: &mut [f32],
    offset_sec: f64,
) {
    if frame_period_ms <= 0.0 || !frame_period_ms.is_finite() || notes.is_empty() {
        return;
    }
    let total_frames = pitch_edit.len();
    let mut min_frame = usize::MAX;
    let mut max_frame = 0usize;

    for note in notes {
        let start_sec = note.start_sec + offset_sec;
        let end_sec = note.end_sec + offset_sec;
        if start_sec < 0.0 || !start_sec.is_finite() || !end_sec.is_finite() {
            continue;
        }
        let sf = ((start_sec * 1000.0) / frame_period_ms).round() as usize;
        let ef = (((end_sec * 1000.0) / frame_period_ms).round() as usize).min(total_frames);
        if sf < total_frames {
            min_frame = min_frame.min(sf);
            max_frame = max_frame.max(ef);
        }
    }

    if min_frame < max_frame && max_frame <= total_frames {
        for frame in min_frame..max_frame {
            pitch_edit[frame] = 0.0;
        }
    }
}

/// Writes MIDI note events into the pitch_edit frame array.
///
/// - `notes`: note events, sorted by time
/// - `frame_period_ms`: frame interval (ms)
/// - `pitch_edit`: target frame array (modified in place)
/// - `offset_sec`: time offset (seconds)
///
/// Step-wise: every frame within a note is set to its note number; gaps keep their values;
/// overlapping notes take the highest pitch. Bend offsets are already in the note values.
///
/// Returns the number of frames written.
pub fn write_notes_to_pitch_edit(
    notes: &[MidiNoteEvent],
    frame_period_ms: f64,
    pitch_edit: &mut [f32],
    offset_sec: f64,
) -> usize {
    if frame_period_ms <= 0.0 || !frame_period_ms.is_finite() {
        return 0;
    }

    let mut touched = 0usize;
    let total_frames = pitch_edit.len();

    for note in notes {
        let start_sec = note.start_sec + offset_sec;
        let end_sec = note.end_sec + offset_sec;

        if start_sec < 0.0 || !start_sec.is_finite() || !end_sec.is_finite() {
            continue;
        }

        let start_frame = ((start_sec * 1000.0) / frame_period_ms).round() as usize;
        let end_frame = ((end_sec * 1000.0) / frame_period_ms).round() as usize;

        if start_frame >= total_frames {
            continue;
        }

        let end_frame = end_frame.min(total_frames);
        let note_value = note.note;

        for frame in start_frame..end_frame {
            let current = pitch_edit[frame];
            if note_value > current || current <= 0.0 {
                pitch_edit[frame] = note_value;
                touched += 1;
            }
        }
    }

    touched
}

/// Fills gaps between notes in pitch_edit: zero frames between the first and last non-zero
/// frame take the previous non-zero value. Returns the number of frames filled.
pub fn fill_gaps_in_pitch_edit(pitch_edit: &mut [f32]) -> usize {
    let total_frames = pitch_edit.len();
    if total_frames == 0 {
        return 0;
    }

    // Find the first non-zero frame.
    let first_nonzero = match pitch_edit.iter().position(|&v| v > 0.0) {
        Some(pos) => pos,
        None => return 0,
    };

    // Find the last non-zero frame.
    let last_nonzero = match pitch_edit.iter().rposition(|&v| v > 0.0) {
        Some(pos) => pos,
        None => return 0,
    };

    if first_nonzero >= last_nonzero {
        return 0;
    }

    let mut filled = 0usize;
    let mut last_pitch: f32 = 0.0;

    for frame in first_nonzero..=last_nonzero {
        let current = pitch_edit[frame];
        if current > 0.0 {
            last_pitch = current;
        } else if last_pitch > 0.0 {
            pitch_edit[frame] = last_pitch;
            filled += 1;
        }
    }

    filled
}

/// Converts MIDI ticks to seconds.
fn tick_to_sec(tick: u64, ticks_per_beat: f64, tempo_events: &[(u64, f64)], is_smpte: bool) -> f64 {
    if is_smpte {
        return tick as f64 / ticks_per_beat;
    }

    let mut sec = 0.0;
    let mut last_tick: u64 = 0;
    let mut current_tempo: f64 = 500_000.0; // default 120 BPM

    for &(tempo_tick, tempo_us) in tempo_events {
        if tempo_tick >= tick {
            break;
        }
        let delta_ticks = tempo_tick.saturating_sub(last_tick) as f64;
        sec += (delta_ticks / ticks_per_beat) * (current_tempo / 1_000_000.0);
        last_tick = tempo_tick;
        current_tempo = tempo_us;
    }

    let delta_ticks = tick.saturating_sub(last_tick) as f64;
    sec += (delta_ticks / ticks_per_beat) * (current_tempo / 1_000_000.0);

    sec
}

/// Splits a track's notes into non-overlapping groups; higher notes go to lower-numbered
/// groups. Each element of the result is one group.
pub fn split_notes_into_non_overlapping_groups(notes: &[MidiNoteEvent]) -> Vec<Vec<MidiNoteEvent>> {
    if notes.is_empty() {
        return vec![];
    }

    // Sort by start time; ties by pitch descending (high first).
    let mut sorted: Vec<&MidiNoteEvent> = notes.iter().collect();
    sorted.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.note
                    .partial_cmp(&a.note)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let mut groups: Vec<Vec<MidiNoteEvent>> = vec![];
    let mut group_end_times: Vec<f64> = vec![];

    for note in sorted {
        let mut placed = false;
        // Try existing groups (fits if it does not overlap).
        for (gi, &end_time) in group_end_times.iter().enumerate() {
            if note.start_sec >= end_time - 1e-9 {
                groups[gi].push(*note);
                group_end_times[gi] = group_end_times[gi].max(note.end_sec);
                placed = true;
                break;
            }
        }
        if !placed {
            // Create a new group.
            groups.push(vec![*note]);
            group_end_times.push(note.end_sec);
        }
    }

    groups
}

// -- file summary (for the drag-and-drop ghost) --

/// Summary of a MIDI file: how long and how big it becomes once placed as a clip.
/// `duration_sec` is `end - start` (see docs page).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiFileSummary {
    /// Start of the first note (seconds).
    pub content_start_sec: f64,
    /// End of the last note (seconds).
    pub content_end_sec: f64,
    /// Clip length after import.
    pub duration_sec: f64,
    /// Tracks with notes (= importable tracks).
    pub track_count: usize,
    pub note_count: usize,
    /// Initial BPM in the file (the fallback when there is no Tempo event).
    pub initial_bpm: f64,
}

impl MidiParseResult {
    /// Span and size when this parse result becomes a single clip.
    pub fn summary(&self) -> MidiFileSummary {
        let mut start = f64::INFINITY;
        let mut end = f64::NEG_INFINITY;
        let mut note_count = 0usize;
        let mut track_count = 0usize;
        for track in &self.track_notes {
            if track.is_empty() {
                continue;
            }
            track_count += 1;
            for note in track {
                note_count += 1;
                start = start.min(note.start_sec);
                end = end.max(note.end_sec);
            }
        }
        if note_count == 0 {
            return MidiFileSummary {
                content_start_sec: 0.0,
                content_end_sec: 0.0,
                duration_sec: 0.0,
                track_count: 0,
                note_count: 0,
                initial_bpm: self.initial_bpm,
            };
        }
        // At least 0.1 s, matching `import_midi_as_clip`'s `length_sec`: zero-length clips
        // are invisible and cannot be grabbed.
        MidiFileSummary {
            content_start_sec: start,
            content_end_sec: end,
            duration_sec: (end - start).max(0.1),
            track_count,
            note_count,
            initial_bpm: self.initial_bpm,
        }
    }
}

/// Capacity of the summary cache.
const MIDI_SUMMARY_CACHE_MAX: usize = 8;

/// Cache key: `(path, mtime ms, byte size)`.
type MidiSummaryCacheKey = (String, u64, u64);

fn midi_summary_cache(
) -> &'static std::sync::Mutex<std::collections::VecDeque<(MidiSummaryCacheKey, MidiFileSummary)>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::VecDeque<(MidiSummaryCacheKey, MidiFileSummary)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::new()))
}

/// Reads a MIDI file's summary, with an 8-entry LRU cache keyed by `(path, mtime, size)`.
pub fn midi_file_summary(
    path: &Path,
    fallback_bpm: Option<f64>,
) -> Result<MidiFileSummary, String> {
    let metadata = fs::metadata(path).map_err(|error| format!("io_error: {}", error))?;
    let mtime_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let key: MidiSummaryCacheKey = (path.to_string_lossy().to_string(), mtime_ms, metadata.len());
    {
        let mut cache = midi_summary_cache().lock_or_recover();
        if let Some(index) = cache.iter().position(|(cached, _)| *cached == key) {
            // A hit moves to the back: order is "recently used", not "recently written".
            let (cached_key, cached) = cache.remove(index).expect("index from position");
            let summary = cached.clone();
            cache.push_back((cached_key, cached));
            return Ok(summary);
        }
    }
    let summary = parse_midi_file(path, fallback_bpm)?.summary();
    {
        let mut cache = midi_summary_cache().lock_or_recover();
        cache.push_back((key, summary.clone()));
        while cache.len() > MIDI_SUMMARY_CACHE_MAX {
            cache.pop_front();
        }
    }
    Ok(summary)
}

/// IPC payload of the summary: `{ ok: true, ...summary }`. The shape lives in the core
/// (see docs page).
pub fn midi_file_summary_payload(summary: MidiFileSummary) -> serde_json::Value {
    match serde_json::to_value(summary) {
        Ok(serde_json::Value::Object(mut fields)) => {
            fields.insert("ok".to_string(), serde_json::Value::Bool(true));
            serde_json::Value::Object(fields)
        }
        _ => serde_json::json!({"ok": false, "error": ErrorCode::SummarySerializeFailed.code()}),
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    fn note(start_sec: f64, end_sec: f64) -> MidiNoteEvent {
        MidiNoteEvent {
            start_sec,
            end_sec,
            note: 60.0,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        }
    }

    /// Fills only the fields the summary uses; the rest are unused by these assertions.
    fn parsed(tracks: Vec<Vec<MidiNoteEvent>>) -> MidiParseResult {
        MidiParseResult {
            tracks: vec![],
            track_notes: tracks,
            track_data: vec![],
            initial_bpm: 120.0,
            has_tempo: false,
            tempo_events: vec![],
            time_signature_events: vec![],
            key_signature_events: vec![],
            ticks_per_beat: 480.0,
            is_smpte: false,
        }
    }

    #[test]
    fn summary_of_an_empty_file_is_zero() {
        let summary = parsed(vec![vec![], vec![]]).summary();
        assert_eq!(summary.note_count, 0);
        assert_eq!(summary.track_count, 0);
        assert_eq!(summary.duration_sec, 0.0);
    }

    /// Leading gap: the span is `last note end - first note start`, not the time of the last
    /// file event. Import defaults to `close_leading_gap`, so the clip is 6 s and the ghost
    /// must draw 6 s.
    #[test]
    fn summary_measures_the_content_span_not_the_file_end() {
        let summary = parsed(vec![vec![note(2.0, 5.0), note(6.0, 8.0)]]).summary();
        assert_eq!(summary.content_start_sec, 2.0);
        assert_eq!(summary.content_end_sec, 8.0);
        assert_eq!(summary.duration_sec, 6.0);
    }

    /// Multi-track: the merged span covers all tracks' notes; only tracks with notes count
    /// as importable.
    #[test]
    fn summary_spans_every_track_with_notes() {
        let summary = parsed(vec![vec![note(1.0, 2.0)], vec![], vec![note(3.0, 9.0)]]).summary();
        assert_eq!(summary.track_count, 2);
        assert_eq!(summary.note_count, 2);
        assert_eq!(summary.duration_sec, 8.0);
    }

    /// A zero-length file yields 0.1 s, identical to `import_midi_as_clip`'s `length_sec`.
    #[test]
    fn summary_never_returns_a_zero_length_clip() {
        let summary = parsed(vec![vec![note(4.0, 4.0)]]).summary();
        assert_eq!(summary.duration_sec, 0.1);
    }
}
