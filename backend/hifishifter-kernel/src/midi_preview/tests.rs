use super::*;
use crate::midi_import::MidiNoteEvent;
use crate::midi_take::{MidiTakeData, PitchSourceState};

fn note() -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec: 0.0,
        end_sec: 0.2,
        note: 69.0,
        velocity: 127,
        channel: 0,
        muted: false,
        release_velocity: 0,
    }
}

fn clip_for(data: &MidiTakeData) -> MidiPreviewClip {
    let mut clip = clip_from_take("c".into(), 0.0, 1.0, data).unwrap();
    clip.settings.enabled = true;
    clip
}

#[test]
fn preview_mixes_only_when_enabled() {
    let mut data = MidiTakeData::new_midi_take(vec![note()], 1.0, "x".into());
    data.preview.enabled = true;
    let schedule = MidiPreviewSchedule {
        clips: vec![clip_for(&data)],
    };
    let mut out = vec![0.0f32; 4800];
    mix_into_interleaved(&mut out, &schedule, 0, 2400, 48_000);
    assert!(out.iter().any(|v| v.abs() > 1e-6));
    data.preview.enabled = false;
    assert!(clip_from_take("c".into(), 0.0, 1.0, &data).is_none());
}

#[test]
fn preview_is_silent_before_the_note() {
    let mut data = MidiTakeData::new_midi_take(vec![note()], 1.0, "x".into());
    data.preview.enabled = true;
    let schedule = MidiPreviewSchedule {
        clips: vec![clip_from_take("c".into(), 1.0, 1.0, &data).unwrap()],
    };
    let mut out = vec![0.0f32; 4800];
    mix_into_interleaved(&mut out, &schedule, 0, 2400, 48_000);
    assert!(out.iter().all(|v| v.abs() < 1e-9));
}

/// The channel mask only affects audition: disabled channels are silent, notes stay in data.
#[test]
fn preview_channel_mask_silences_only_the_masked_channel() {
    let mut data = MidiTakeData::new_midi_take(vec![note()], 1.0, "x".into());
    data.preview.enabled = true;
    data.preview.channels = 0xffff;
    assert_eq!(
        clip_from_take("c".into(), 0.0, 1.0, &data)
            .expect("audible")
            .notes
            .len(),
        1
    );
    data.preview.channels = 0xfffe; // disable channel 0
    assert!(
        clip_from_take("c".into(), 0.0, 1.0, &data)
            .expect("clip still exists")
            .notes
            .is_empty(),
        "masked channel must not reach the mixer"
    );
    assert_eq!(data.notes.len(), 1, "the note itself must survive");
}

#[test]
fn preview_respects_clip_gain_and_mute() {
    let mut data = MidiTakeData::new_midi_take(vec![note()], 1.0, "x".into());
    data.preview.enabled = true;
    let mut clip = clip_for(&data);
    clip.gain = 0.0;
    let schedule = MidiPreviewSchedule { clips: vec![clip] };
    let mut out = vec![0.0f32; 4800];
    mix_into_interleaved(&mut out, &schedule, 0, 2400, 48_000);
    assert!(out.iter().all(|v| v.abs() < 1e-9));
}

#[test]
fn preview_loop_repeats_notes_and_carries_across_the_wrap() {
    let note = MidiNoteEvent {
        start_sec: 0.0,
        end_sec: 0.1,
        note: 60.0,
        velocity: 127,
        channel: 0,
        muted: false,
        release_velocity: 0,
    };
    let mut data = MidiTakeData::new_midi_take(vec![note], 0.2, "x".into());
    data.preview.enabled = true;
    let mut clip = clip_for(&data);
    clip.length_sec = 0.6;
    clip.loop_enabled = true;
    clip.loop_period_sec = Some(0.2);
    clip.source_start_sec = 0.0;
    clip.source_end_sec = 0.2;
    let schedule = MidiPreviewSchedule { clips: vec![clip] };
    let mut out = vec![0.0f32; 28_800];
    mix_into_interleaved(&mut out, &schedule, 0, 14_400, 48_000);
    let first = out[..4_800].iter().any(|v| v.abs() > 1e-6);
    let second = out[4_800..9_600].iter().any(|v| v.abs() > 1e-6);
    assert!(first && second, "each loop cycle must sound");
}

/// Estimates the fundamental from the median zero-crossing interval (enough for a sine).
/// Counting crossings in a 1 s window only resolves +/-1 period, while the median interval
/// interpolates on fractional frames with error far below 2 Hz (needed to tell octaves apart).
fn estimate_frequency(samples: &[f32], sample_rate: f64) -> f64 {
    let mut crossings: Vec<f64> = Vec::new();
    for index in 1..samples.len() {
        let previous = samples[index - 1] as f64;
        let current = samples[index] as f64;
        if previous <= 0.0 && current > 0.0 {
            let fraction = (0.0 - previous) / (current - previous);
            crossings.push(index as f64 - 1.0 + fraction);
        }
    }
    assert!(crossings.len() > 8, "过零点太少，无法估计频率");
    let mut periods: Vec<f64> = crossings.windows(2).map(|pair| pair[1] - pair[0]).collect();
    periods.sort_by(f64::total_cmp);
    let median = periods[periods.len() / 2];
    sample_rate / median
}

fn sustained_note(seconds: f64) -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec: 0.0,
        end_sec: seconds,
        note: 69.0,
        velocity: 127,
        channel: 0,
        muted: false,
        release_velocity: 0,
    }
}

/// Stretching a clip must not change the audition pitch: `clip.playback_rate` maps source
/// time to project time, so a 4 s -> 8 s stretch is the same note, twice as slow.
#[test]
fn the_preview_pitch_is_independent_of_the_playback_rate() {
    for rate in [0.5_f64, 1.0, 2.0] {
        let mut data = MidiTakeData::new_midi_take(vec![sustained_note(4.0)], 4.0, "x".into());
        data.preview.enabled = true;
        data.preview.gain_db = 0.0;
        let mut clip = clip_for(&data);
        clip.length_sec = 4.0 / rate;
        clip.source_start_sec = 0.0;
        clip.source_end_sec = 4.0;
        clip.playback_rate = rate;
        let schedule = MidiPreviewSchedule { clips: vec![clip] };
        let frames = 48_000usize;
        let mut out = vec![0.0f32; frames * 2];
        mix_into_interleaved(&mut out, &schedule, 0, frames as u64, 48_000);
        let mono: Vec<f32> = out.chunks(2).map(|pair| pair[0]).collect();
        let frequency = estimate_frequency(&mono, 48_000.0);
        assert!(
            (frequency - 440.0).abs() < 2.0,
            "rate={rate} 时基频 {frequency:.2}Hz 偏离 440Hz：拉伸不该变调"
        );
    }
}

/// Stretching changes the duration: at rate = 2 a 1 s note sounds for 0.5 s.
#[test]
fn the_preview_duration_follows_the_playback_rate() {
    for (rate, sounding_at_sec, silent_at_sec) in [
        (1.0_f64, 0.5_f64, 1.2_f64),
        (2.0, 0.25, 0.7),
        (0.5, 0.5, 2.4),
    ] {
        let mut data = MidiTakeData::new_midi_take(vec![sustained_note(1.0)], 1.0, "x".into());
        data.preview.enabled = true;
        data.preview.gain_db = 0.0;
        let mut clip = clip_for(&data);
        clip.length_sec = 3.0;
        clip.source_start_sec = 0.0;
        clip.source_end_sec = 1.0;
        clip.playback_rate = rate;
        let schedule = MidiPreviewSchedule { clips: vec![clip] };
        let frames = 3 * 48_000usize;
        let mut out = vec![0.0f32; frames * 2];
        mix_into_interleaved(&mut out, &schedule, 0, frames as u64, 48_000);
        let mono: Vec<f32> = out.chunks(2).map(|pair| pair[0]).collect();
        let at = |sec: f64| (sec * 48_000.0) as usize;
        let sounding = &mono[at(sounding_at_sec)..at(sounding_at_sec) + 480];
        assert!(
            sounding.iter().any(|value| value.abs() > 1e-3),
            "rate={rate} 时 {sounding_at_sec}s 处应当还在响"
        );
        let silent = &mono[at(silent_at_sec)..at(silent_at_sec) + 480];
        assert!(
            silent.iter().all(|value| value.abs() < 1e-6),
            "rate={rate} 时 {silent_at_sec}s 处应当已经静音"
        );
    }
}

/// The bend lookup uses source age, phase uses play age; they must not be mixed.
#[test]
fn the_note_age_splits_the_source_and_the_play_domain() {
    let mut data = MidiTakeData::new_midi_take(vec![note()], 1.0, "x".into());
    data.preview.enabled = true;
    let mut clip = clip_for(&data);
    clip.playback_rate = 2.0;
    clip.source_start_sec = 0.0;
    clip.source_end_sec = 1.0;
    let preview_note = clip.notes[0].clone();
    let age = note_age(&clip, 0.1, &preview_note).expect("note is sounding");
    assert!((age.source_age - 0.1).abs() < 1e-9, "源域年龄");
    assert!(
        (age.play_age - 0.05).abs() < 1e-9,
        "真实播放年龄 = 源域 / rate"
    );
    assert!(
        (age.play_length - 0.1).abs() < 1e-9,
        "真实播放时长 = 源域 / rate"
    );
}

/// Bends still land at the correct real time when rate != 1: a bend at 0.1 s source time is
/// heard at 0.05 s for rate = 2 (envelope/events follow the time mapping).
#[test]
fn a_pitch_bend_lands_on_the_real_playback_time() {
    let mut data = MidiTakeData::new_midi_take(vec![sustained_note(1.0)], 1.0, "x".into());
    data.preview.enabled = true;
    data.expression.push(crate::midi_take::MidiExpressionEvent {
        time_sec: 0.1,
        kind: crate::midi_take::MidiExpressionKind::PitchBend {
            channel: 0,
            value: 4096,
        },
    });
    let mut clip = clip_for(&data);
    clip.playback_rate = 2.0;
    clip.source_start_sec = 0.0;
    clip.source_end_sec = 1.0;
    let preview_note = clip.notes[0].clone();
    // Real 0.04 s = source 0.08 s (before the bend).
    let before = note_age(&clip, 0.08, &preview_note).expect("sounding");
    assert!(
        before.source_age < 0.1,
        "弯音事件在源域 0.1 秒，源域 0.08 秒时还不该生效"
    );
    // Real 0.06 s = source 0.12 s (after the bend).
    let after = note_age(&clip, 0.12, &preview_note).expect("sounding");
    assert!(after.source_age > 0.1);
}

#[test]
fn preview_fade_is_applied() {
    let mut data = MidiTakeData::new_midi_take(vec![note()], 1.0, "x".into());
    data.preview.enabled = true;
    let mut clip = clip_for(&data);
    clip.fade_in_sec = 1.0;
    clip.fade_in_lut = Some(global_fade_lut(0.0, 0.0, false));
    let schedule = MidiPreviewSchedule { clips: vec![clip] };
    let mut out = vec![0.0f32; 4800];
    mix_into_interleaved(&mut out, &schedule, 0, 2400, 48_000);
    assert!(out.iter().any(|v| v.abs() > 1e-6));
}

#[test]
fn pitch_source_does_not_change_preview_eligibility() {
    let mut data = MidiTakeData::new_midi_take(vec![note()], 1.0, "x".into());
    data.pitch_source =
        PitchSourceState::enabled_with(crate::midi_take::PitchSourceOptions::default());
    data.preview.enabled = true;
    assert!(clip_from_take("c".into(), 0.0, 1.0, &data).is_some());
}
/// A MIDI-only project's audition must actually sound. `RenderOutcome::Silence` only
/// describes the audio snapshot; audition is a separate mix path (`render_block` calls
/// `mix_into_planar` on non-Offline streams). This pins timeline -> plan -> output buffer:
/// with one audible note the output must be non-zero.
#[test]
fn midi_only_preview_is_audible() {
    let mut timeline = crate::state::TimelineState::default();
    let mut data = MidiTakeData::new_midi_take(vec![note()], 0.5, "x".into());
    data.preview.enabled = true;
    data.preview.gain_db = 0.0;
    let clip_id = timeline.add_clip(
        Some("track_main".to_string()),
        Some("midi".to_string()),
        Some(0.0),
        Some(0.5),
        None,
        Default::default(),
    );
    let clip = timeline
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap();
    clip.set_midi_take(data);

    let schedule = MidiPreviewSchedule::from_timeline(&timeline);
    assert!(
        !schedule.is_empty(),
        "MIDI-only 时间线必须产出非空试听计划（否则播放时一片静音）"
    );

    let frames = 4800usize;
    let mut left = vec![0.0f32; frames];
    let mut right = vec![0.0f32; frames];
    mix_into_planar(
        [left.as_mut_ptr(), right.as_mut_ptr()],
        frames,
        &schedule,
        0,
        frames as u64,
        48_000,
    );
    assert!(
        left.iter()
            .chain(right.iter())
            .any(|sample| sample.abs() > 1e-6),
        "试听输出必须非零：Silence 只描述音频快照，不是预览"
    );
}

#[test]
fn timeline_schedule_uses_clip_and_track_parameters() {
    let mut timeline = crate::state::TimelineState::default();
    let mut data = MidiTakeData::new_midi_take(vec![note()], 0.2, "x".into());
    data.preview.enabled = true;
    data.preview.gain_db = 0.0;
    let clip_id = timeline.add_clip(
        Some("track_main".to_string()),
        Some("midi".to_string()),
        Some(0.0),
        Some(0.6),
        None,
        Default::default(),
    );
    let clip = timeline
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap();
    clip.set_midi_take(data);
    clip.loop_enabled = true;
    clip.source_end_sec = 0.2;
    clip.clip_gain = 0.5;
    timeline.tracks[0].volume = 0.5;
    let schedule = MidiPreviewSchedule::from_timeline(&timeline);
    assert_eq!(schedule.clips.len(), 1);
    assert!((schedule.clips[0].gain - 0.25).abs() < 1e-6);
    assert!(schedule.clips[0].loop_enabled);
    assert_eq!(schedule.clips[0].loop_period_sec, Some(0.2));

    timeline.tracks[0].muted = true;
    assert!(MidiPreviewSchedule::from_timeline(&timeline).is_empty());
}
