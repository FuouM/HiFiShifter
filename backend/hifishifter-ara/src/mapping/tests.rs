use super::*;

/// A document shaped like the probe Task 1 capture: one source, one modification, one sequence,
/// two regions. Region 0 stretches (`durationMod=1.0` / `durationPlay=2.0` => rate 0.5);
/// region 1 does not (rate 1.0).
fn probe_shaped_document() -> AraDocument {
    ara_document_from_json(
        r#"{
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/audio/one.wav", "name": "one", "sampleRate": 48000.0,
                      "sampleCount": 144000, "durationSeconds": 3.0, "channelCount": 2,
                      "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Track A", "orderIndex": 0, "playbackRegionCount": 2 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/audio/one.wav" }
                ],
                "playbackRegions": [
                    { "name": "clip a", "audioSourcePersistentID": "C:/audio/one.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.5, "durationInModificationTime": 1.0,
                      "startInPlaybackTime": 4.0, "durationInPlaybackTime": 2.0,
                      "isTimestretchEnabled": false },
                    { "audioSourcePersistentID": "C:/audio/one.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 1.5, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 6.0, "durationInPlaybackTime": 0.5 }
                ]
            }"#,
    )
    .expect("probe-shaped document parses")
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

/// The take's `playback_rate` is **f32** in JSON (the kernel model column type), so compare at
/// f32 precision, not f64's 1e-9.
fn assert_rate(actual: f32, expected: f64) {
    assert!(
        (f64::from(actual) - expected).abs() < 1e-6,
        "expected {expected}, got {}",
        actual
    );
}

/// **Cubase 15 field reading**: a 48 kHz / 1526332 frame source in a 44.1 kHz project.
/// `durationMod = durationPlay = 34.610703` and 34.610703 × 44100 equals the source frame count
/// exactly: the host converts modification duration at the **project** rate. The true playback
/// rate is 44100/48000 = 0.91875.
fn cubase_rate_mismatched_document() -> AraDocument {
    let mut doc = ara_document_from_json(
        r#"{
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/media/Vocal-5-1.wav", "name": "vocal",
                      "sampleRate": 48000.0, "sampleCount": 1526332,
                      "durationSeconds": 31.798583333333334, "channelCount": 2,
                      "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Vocal", "orderIndex": 0, "playbackRegionCount": 1 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav" }
                ],
                "playbackRegions": [
                    { "name": "vocal", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.0, "durationInModificationTime": 34.610703,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 34.610703 }
                ]
            }"#,
    )
    .expect("rate-mismatched document parses");
    doc.project_sample_rate = Some(44100.0);
    doc
}

/// **Cubase 15 successive-split field reading**: one source, seven half-segments whose
/// `startMod` / `durPlay` come straight from the 2026-10-13 device log. See
/// [`tests::a_nonzero_modification_start_is_converted_into_source_seconds`].
fn cubase_split_document() -> AraDocument {
    let mut doc = ara_document_from_json(
        r#"
            {
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/media/Vocal-5-1.wav", "name": "vocal",
                      "sampleRate": 48000.0, "sampleCount": 1526332,
                      "durationSeconds": 31.798583333333334, "channelCount": 2,
                      "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Vocal", "orderIndex": 0, "playbackRegionCount": 8 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav" }
                ],
                "playbackRegions": [
                    { "name": "s10", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 10.0, "durationInModificationTime": 24.610703,
                      "startInPlaybackTime": 10.0, "durationInPlaybackTime": 24.610703 },
                    { "name": "s16", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 16.0, "durationInModificationTime": 18.610703,
                      "startInPlaybackTime": 16.0, "durationInPlaybackTime": 18.610703 },
                    { "name": "s20", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 20.0, "durationInModificationTime": 14.610703,
                      "startInPlaybackTime": 20.0, "durationInPlaybackTime": 14.610703 },
                    { "name": "s22", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 22.0, "durationInModificationTime": 12.610703,
                      "startInPlaybackTime": 22.0, "durationInPlaybackTime": 12.610703 },
                    { "name": "s26", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 26.0, "durationInModificationTime": 8.610703,
                      "startInPlaybackTime": 26.0, "durationInPlaybackTime": 8.610703 },
                    { "name": "s28", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 28.0, "durationInModificationTime": 6.610703,
                      "startInPlaybackTime": 28.0, "durationInPlaybackTime": 6.610703 },
                    { "name": "s30", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 30.0, "durationInModificationTime": 4.610703,
                      "startInPlaybackTime": 30.0, "durationInPlaybackTime": 4.610703 },
                    { "name": "s32", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 32.0, "durationInModificationTime": 2.610703,
                      "startInPlaybackTime": 32.0, "durationInPlaybackTime": 2.610703 }
                ]
            }"#,
    )
    .expect("split document parses");
    doc.project_sample_rate = Some(44100.0);
    doc
}

/// With a host-reported project rate, a 48 kHz source in a 44.1 kHz project must get playback
/// rate 0.91875 and the source window must **not** be clamped: all 31.7986 s are consumed.
///
/// Regression: `playback_rate = durationMod / durationPlay` was always 1 (both in the project
/// rate domain), which flattened the true rate.
#[test]
fn a_rate_mismatched_source_is_stretched_not_clamped_when_the_host_reports_the_project_rate() {
    let doc = cubase_rate_mismatched_document();
    assert_eq!(
        resolve_project_rate(&doc).origin,
        ProjectRateOrigin::Host,
        "宿主通报的速率必须优先于推导"
    );
    assert!(
        has_observed_time_stretch(&doc),
        "两个时长相等但速率不是 1：这条 region 确实在拉伸"
    );

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let clip = &outcome.timeline.clips[0];
    let take = &clip.takes[0];
    assert_rate(take.playback_rate, 44100.0 / 48000.0);
    assert_close(take.source_start_sec, 0.0);
    // The source window is the converted span: 34.610703 × 0.91875 ≈ 31.7986 s, the whole
    // source. 1e-5 and not 1e-9: `playback_rate` goes through f32 in JSON.
    assert!(
        (take.source_end_sec - 31.798583333333334).abs() < 1e-5,
        "got {}",
        take.source_end_sec
    );
    assert_close(clip.length_sec, 34.610703);
}

/// **Cubase 15 successive-split field reading**: a 48 kHz / 31.798583 s source in a 44.1 kHz
/// project, one region split at 10 / 16 / 20 / 22 / 26 / 28 / 30 s into seven half-segments.
///
/// Pins the root cause of "clips vanish after a split": `source_span_start` took the
/// project-seconds `startInModificationTime` as source seconds, overshooting by
/// `startMod × (1 − 44100/48000)` (0.8125 ... 2.4375 s). Starts at or after 31.1 s were judged
/// outside the source and skipped. Every earlier fixture had `startInModificationTime = 0`, so
/// the defect was invisible; this is the first fixture with a nonzero start.
#[test]
fn a_nonzero_modification_start_is_converted_into_source_seconds() {
    let doc = cubase_split_document();
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    assert_eq!(outcome.timeline.clips.len(), 8);

    let ratio = 44100.0 / 48000.0;
    // Every `startMod + durPlay` equals the whole-source project length 34.610703, so after
    // conversion each source window ends exactly at the source end: none is clamped or skipped.
    //
    // The last start is 32.0 s because 32.0 > 31.798583 (source length): without start
    // conversion `source_span_start` clamps to the source end, equals `source_span_end`, and the
    // region is skipped as `SourceWindowOutsideSource`.
    for (clip, (start_mod, dur_play)) in outcome.timeline.clips.iter().zip([
        (10.0, 24.610703),
        (16.0, 18.610703),
        (20.0, 14.610703),
        (22.0, 12.610703),
        (26.0, 8.610703),
        (28.0, 6.610703),
        (30.0, 4.610703),
        (32.0, 2.610703),
    ]) {
        let take = &clip.takes[0];
        // Timeline position and length are project seconds, passed through (only the source
        // window needs conversion).
        assert!((clip.start_sec - start_mod).abs() < 1e-6);
        assert!((clip.length_sec - dur_play).abs() < 1e-6);
        let expected_start = start_mod * ratio;
        assert!(
            (take.source_start_sec - expected_start).abs() < 1e-6,
            "startMod={start_mod}: expected source_start={expected_start}, got {}",
            take.source_start_sec
        );
        // The end is the whole source (34.610703 × 0.91875 = 31.798583); with the start
        // converted too, it no longer overshoots.
        assert!(
            (take.source_end_sec - 31.798583333333334).abs() < 1e-5,
            "startMod={start_mod}: expected source_end≈31.7986, got {}",
            take.source_end_sec
        );
        assert_rate(take.playback_rate, ratio);
        // Position (not duration) decides the window start, so the stretch part of
        // `playback_rate` does not take part.
        assert!(
            take.source_end_sec <= 31.798583333333334 + 1e-6,
            "startMod={start_mod}: window must stay inside the source"
        );
    }
}

/// Without a project rate it does **not guess**: it falls back to window clamping that keeps
/// pitch, and records the field numbers.
#[test]
fn a_rate_mismatched_source_falls_back_to_clamping_when_no_project_rate_is_known() {
    let mut doc = cubase_rate_mismatched_document();
    doc.project_sample_rate = None;
    // This region covers the whole source, so a derivation *would* succeed: to test "unknown"
    // the source frame count must be erased as well.
    doc.audio_sources[0].sample_count = 0;
    assert_eq!(
        resolve_project_rate(&doc).origin,
        ProjectRateOrigin::Unknown
    );

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let take = &outcome.timeline.clips[0].takes[0];
    // Rate falls back to the host ratio (1.0); the source window clamps to the real length.
    assert_rate(take.playback_rate, 1.0);
    assert_close(take.source_end_sec, 31.798583333333334);
}

/// Without a host-reported project rate there is no rate guess; this contract was once
/// violated. `sampleCount / durationMod` is unidentifiable (see [`resolve_project_rate`]); the
/// REAPER fixture (44100 Hz / 88200 frames, 0.5 s region) would derive 176400 Hz and enlarge the
/// source window 4x. The mapping falls back to window clamping that keeps pitch.
#[test]
fn no_project_rate_means_no_correction_rather_than_a_guess() {
    let mut doc = cubase_rate_mismatched_document();
    doc.project_sample_rate = None;
    let resolved = resolve_project_rate(&doc);
    assert_eq!(resolved.origin, ProjectRateOrigin::Unknown);
    assert_eq!(resolved.rate, 0.0);

    let take = &ara_document_to_timeline_reporting(&doc)
        .expect("document maps")
        .timeline
        .clips[0]
        .takes[0];
    // Rate falls back to the host ratio, the window clamps to the real length: pitch kept, tail
    // left empty.
    assert_rate(take.playback_rate, 1.0);
    assert_close(take.source_end_sec, 31.798583333333334);
}

/// A stretch the host declared itself must be **kept**, not erased by the rate correction.
#[test]
fn a_host_declared_stretch_survives_the_rate_correction() {
    let doc = probe_shaped_document();
    let clip = &ara_document_to_timeline(&doc).unwrap().clips[0];
    // Source rate 48000, project rate unknown => no correction factor, ratio 0.5 kept.
    assert_rate(clip.takes[0].playback_rate, 0.5);
}

/// With known source and project rates, the host stretch ratio and the rate correction
/// **multiply**.
#[test]
fn the_rate_correction_multiplies_the_host_ratio() {
    let mut doc = probe_shaped_document();
    doc.project_sample_rate = Some(44100.0);
    // 48 kHz source, 44.1 kHz project, host declares 0.5 => 0.5 × 44100/48000.
    let clip = &ara_document_to_timeline(&doc).unwrap().clips[0];
    assert_rate(clip.takes[0].playback_rate, 0.5 * 44100.0 / 48000.0);
}

/// An absurd project rate must be rejected and never used for any conversion.
#[test]
fn an_implausible_reported_project_rate_is_ignored() {
    let mut doc = cubase_rate_mismatched_document();
    doc.project_sample_rate = Some(1.0);
    doc.audio_sources[0].sample_count = 0;
    assert_eq!(
        resolve_project_rate(&doc).origin,
        ProjectRateOrigin::Unknown,
        "1 Hz 不是可信的工程速率"
    );
}

/// **REAPER field reading (2026-12-12)**: a 44.1 kHz / 332.397279 s source in a 48 kHz project;
/// two items have `SOFFS` 315.3503275 and 307.4496206.
///
/// The project-domain hypothesis requires the source window inside
/// `[0, 332.397279 ÷ (48000/44100)] = [0, 305.39]`; both items exceed it, so the hypothesis is
/// falsified and the domain is the source domain. The old code multiplied unconditionally,
/// computed 343.24 s / 334.6 s and dropped them (field log `#16` / `#46`).
fn reaper_late_region_document() -> AraDocument {
    let mut doc = ara_document_from_json(
        r#"{
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/media/take.wav", "name": "take", "sampleRate": 44100.0,
                      "sampleCount": 14658720, "durationSeconds": 332.39727891156463,
                      "channelCount": 1, "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Track", "orderIndex": 0, "playbackRegionCount": 2 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/media/take.wav" }
                ],
                "playbackRegions": [
                    { "name": "late", "audioSourcePersistentID": "C:/media/take.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 315.350327, "durationInModificationTime": 0.475302,
                      "startInPlaybackTime": 200.0, "durationInPlaybackTime": 0.475302 },
                    { "name": "later", "audioSourcePersistentID": "C:/media/take.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 307.449621, "durationInModificationTime": 0.335675,
                      "startInPlaybackTime": 201.0, "durationInPlaybackTime": 0.335675 }
                ]
            }"#,
    )
    .expect("reaper-shaped document parses");
    doc.project_sample_rate = Some(48000.0);
    doc
}

/// **With the source domain, later regions must land inside the source unchanged.**
///
/// The key regression of "clips not shown, waiting for host audio forever": the only cause of
/// the overshoot was the start being multiplied unconditionally by 48000/44100 = 1.088435.
#[test]
fn reaper_source_domain_keeps_late_regions_inside_the_source() {
    let doc = reaper_late_region_document();
    assert_eq!(
        resolve_modification_domain(&doc),
        ModificationTimeDomain::Source,
        "两条越界的 startMod 证伪了工程域假设"
    );
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    assert_eq!(outcome.timeline.clips.len(), 2, "两条都必须映射出来");

    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 315.350327);
    assert!(
        (take.source_end_sec - (315.350327 + 0.475302)).abs() < 1e-5,
        "got {}",
        take.source_end_sec
    );
    // In the source domain one second is one second: a PLAYRATE 1.0 item gets no rate correction.
    assert_rate(take.playback_rate, 1.0);
}

/// **The Cubase 15 project domain must still apply the rate correction** (fixing REAPER must
/// not delete this path).
#[test]
fn cubase_project_domain_still_scales_the_start() {
    let doc = cubase_split_document();
    assert_eq!(
        resolve_modification_domain(&doc),
        ModificationTimeDomain::Project
    );
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let take = &outcome.timeline.clips[0].takes[0];
    // s10: startMod = 10 => source window start 10 × 44100/48000 = 9.1875.
    assert!(
        (take.source_start_sec - 9.1875).abs() < 1e-6,
        "{}",
        take.source_start_sec
    );
    assert_rate(take.playback_rate, 44100.0 / 48000.0);
}

/// **With project rate == source rate both domains are bit-identical**: the multiplication is the
/// identity and the verdict affects no reading.
#[test]
fn equal_rates_make_the_domain_irrelevant() {
    let mut doc = reaper_late_region_document();
    doc.project_sample_rate = Some(44100.0);
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 315.350327);
    assert_rate(take.playback_rate, 1.0);
}

/// **Undecidable keeps the historic behaviour** (project-domain conversion) and logs one
/// rate-limited line. With neither fingerprint holding (short regions), guessing a domain would
/// be off by 8.8% on another host.
#[test]
fn unknown_domain_keeps_the_legacy_scale_and_reports_once() {
    let mut doc = probe_shaped_document();
    doc.project_sample_rate = Some(44100.0);
    // Region 0: startMod 0.5 / durMod 1.0, source 3.0 s => both hypotheses fit => no evidence.
    assert_eq!(
        resolve_modification_domain(&doc),
        ModificationTimeDomain::Unknown
    );
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 0.5 * 44100.0 / 48000.0);
}

/// **The domain verdict and the rate formula must share one source**: source domain => rate is
/// exactly the host ratio; otherwise ratio × correction. They used to decide separately, and
/// the criteria diverged in the field.
#[test]
fn domain_resolution_agrees_with_region_playback_rate() {
    for doc in [
        reaper_late_region_document(),
        cubase_rate_mismatched_document(),
        cubase_split_document(),
    ] {
        let domain = resolve_modification_domain(&doc);
        let project_rate = resolve_project_rate(&doc).rate;
        for region in &doc.playback_regions {
            let source = doc
                .audio_sources
                .iter()
                .find(|source| source.persistent_id == region.audio_source_persistent_id)
                .expect("fixture region points at a known source");
            let host_ratio =
                region.duration_in_modification_time / region.duration_in_playback_time;
            let rate = region_playback_rate(region, source.sample_rate, project_rate, domain);
            let expected = if domain.scales_positions() {
                host_ratio * (project_rate / source.sample_rate)
            } else {
                host_ratio
            };
            assert!(
                (rate - expected).abs() < 1e-9,
                "domain={} rate={rate} expected={expected}",
                domain.as_str()
            );
        }
    }
}

#[test]
fn json_round_trip_reads_the_probe_shape() {
    let doc = probe_shaped_document();
    assert_eq!(doc.document_name, "session");
    assert_eq!(doc.audio_sources.len(), 1);
    assert_eq!(doc.audio_sources[0].persistent_id, "C:/audio/one.wav");
    assert_eq!(doc.audio_sources[0].name.as_deref(), Some("one"));
    assert!(doc.audio_sources[0].sample_access_enabled);
    assert_eq!(doc.audio_modifications[0].persistent_id, "mod-1");
    assert_eq!(doc.playback_regions[0].region_sequence_index, Some(0));
    assert_eq!(doc.playback_regions[1].name, None);
}

#[test]
fn source_rates_and_stretch_are_read_from_the_document() {
    let doc = probe_shaped_document();
    assert_eq!(source_sample_rates(&doc), vec![48000]);
    // Region 0 has unequal mod/play durations => a stretch is observed.
    assert!(has_observed_time_stretch(&doc));

    let untimed = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInModificationTime": 1.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("untimed document parses");
    assert_eq!(source_sample_rates(&untimed), vec![44100]);
    assert!(!has_observed_time_stretch(&untimed));
}

#[test]
fn mapping_projects_track_and_clip_geometry_and_take_media() {
    let doc = probe_shaped_document();
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");

    assert!(outcome.skipped.is_empty());
    assert_eq!(outcome.clip_regions, vec![0, 1]);

    assert_eq!(outcome.timeline.tracks.len(), 1);
    let track = &outcome.timeline.tracks[0];
    assert_eq!(track.id, "ara-track-0");
    assert_eq!(track.name, "Track A");
    assert_eq!(track.order, 0);

    assert_eq!(outcome.timeline.clips.len(), 2);
    let clip = &outcome.timeline.clips[0];
    assert_eq!(clip.id, "ara-clip-1");
    assert_eq!(clip.track_id, "ara-track-0");
    assert_eq!(clip.name, "clip a");
    assert_close(clip.start_sec, 4.0);
    assert_close(clip.length_sec, 2.0);

    // The take materialises into the flat projection: the source window is forward
    // (startMod .. startMod+durMod).
    assert_eq!(clip.source_path().as_deref(), Some("C:/audio/one.wav"));
    assert_close(clip.source_start_sec(), 0.5);
    assert_close(clip.source_end_sec(), 1.5);
    assert_eq!(clip.source_sample_rate(), Some(48000));
    assert_eq!(clip.source_channels(), Some(2));
    assert_eq!(clip.duration_sec(), Some(3.0));
    // The stretch is expressed by the duration ratio, not by the isTimestretchEnabled flag.
    assert!((clip.playback_rate() - 0.5).abs() < 1e-6);

    // With no name the second region falls back to the source name and does not stretch.
    let second = &outcome.timeline.clips[1];
    assert_eq!(second.id, "ara-clip-2");
    assert_eq!(second.name, "one");
    assert_close(second.start_sec, 6.0);
    assert!((second.playback_rate() - 1.0).abs() < 1e-6);
}

#[test]
fn playback_rate_comes_from_the_duration_ratio_not_the_stretch_flag() {
    // The flag is false but the durations differ: the mapping must still derive the rate.
    let doc = probe_shaped_document();
    assert!(!doc.playback_regions[0].is_timestretch_enabled);
    let clip = &ara_document_to_timeline(&doc).unwrap().clips[0];
    assert!((clip.playback_rate() - 0.5).abs() < 1e-6);
}

/// A host modification duration may exceed the source itself: when source and project sample
/// rates differ the host converts it at the **project** rate (Cubase 15: 48 kHz / 1526332 frames
/// in a 44.1 kHz project gives 34.610703 s, and 34.610703 × 44100 = 1526332).
///
/// The old behaviour carried the overshoot into render validation, where
/// `SnapshotError::InvalidGeometry` rejected it fatally and no clip published. Pinned here: an
/// overshoot never costs the whole timeline.
///
/// This fixture has no host-reported rate, so it falls back to window clamping (rate stays the
/// host ratio 1.0, window clamps to the source length): a known tail-losing but pitch-keeping
/// degradation. The path with a rate is covered by
/// `a_rate_mismatched_source_is_stretched_not_clamped_…`.
#[test]
fn a_modification_window_beyond_the_source_is_not_fatal() {
    // Source: 48000 Hz / 144000 frames = 3.0 s. The declared modification window 3.2635 s =
    // 144000/44100 is the "host converts at the project rate" shape.
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 48000.0, "sampleCount": 144000,
                      "durationSeconds": 3.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInModificationTime": 0.0, "durationInModificationTime": 3.2635,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 3.2635 }
                ]
            }"#,
    )
    .expect("document parses");

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    // Key assertion: no skip and no failure; the clip must publish.
    assert!(
        outcome.skipped.is_empty(),
        "a window past the source must not drop the clip: {:?}",
        outcome.skipped.iter().map(|s| s.reason).collect::<Vec<_>>()
    );
    assert_eq!(outcome.timeline.clips.len(), 1);

    let clip = &outcome.timeline.clips[0];
    // Playback geometry keeps the host value: the clip is still 3.2635 s.
    assert_close(clip.length_sec, 3.2635);
    // No project rate => no guess, the rate stays the host ratio.
    assert_rate(clip.takes[0].playback_rate, 1.0);
    assert_close(clip.source_start_sec(), 0.0);
    // The source window clamps to the real length: the overshoot renders as silence instead of
    // reading nonexistent samples.
    assert_close(clip.source_end_sec(), 3.0);
}

/// **Identity must come from the region key, not from the region's position in the document.**
///
/// `ara-clip-{index+1}` is position-derived, so when the host deletes an earlier region every
/// later id shifts while the parameter tables stay indexed by id: edits attach to the wrong clip
/// ("edits do not update ARA" on Cubase). Builds the documents before and after deleting the first
/// region and asserts the surviving clips keep their identity.
#[test]
fn clip_identity_comes_from_the_region_key_not_the_position() {
    // Three regions with keys 11 / 22 / 33 (same source, same modification).
    let mut doc = ara_document_from_json(
            r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0, "sampleCount": 88200,
                      "durationSeconds": 2.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "name": "T", "orderIndex": 0, "playbackRegionCount": 3 }] }
                ],
                "playbackRegions": [
                    { "name": "a", "audioSourcePersistentID": "s",
                      "audioModificationPersistentID": "m", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.0, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 0.5 },
                    { "name": "b", "audioSourcePersistentID": "s",
                      "audioModificationPersistentID": "m", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.5, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.5, "durationInPlaybackTime": 0.5 },
                    { "name": "c", "audioSourcePersistentID": "s",
                      "audioModificationPersistentID": "m", "regionSequenceIndex": 0,
                      "startInModificationTime": 1.0, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 1.0, "durationInPlaybackTime": 0.5 }
                ]
            }"#,
        )
        .expect("document parses");
    let identities = MappingIdentities {
        region_keys: vec![11, 22, 33],
        sequence_ids: vec![String::new()],
        live_sequences: vec![true],
    };
    let before =
        ara_document_to_timeline_with_identities(&doc, &identities).expect("document maps");
    assert_eq!(
        before
            .timeline
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ara-region-11", "ara-region-22", "ara-region-33"]
    );

    // The host destroyed the first region: only b and c remain, and **their keys are unchanged**.
    doc.playback_regions.remove(0);
    let after = ara_document_to_timeline_with_identities(
        &doc,
        &MappingIdentities {
            region_keys: vec![22, 33],
            sequence_ids: vec![String::new()],
            live_sequences: vec![true],
        },
    )
    .expect("document maps");
    assert_eq!(
        after
            .timeline
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ara-region-22", "ara-region-33"],
        "删除靠前的 region 不能改变其余 clip 的身份"
    );
    // Geometry follows: b still starts at 0.5 s.
    assert_close(after.timeline.clips[0].start_sec, 0.5);
}

/// **The track sort value is the host `orderIndex`, while region-to-track ownership stays by flat
/// position.** The kernel sorts by `order`, but `region_sequence_of` returns flat indices and
/// `track_ids` must follow the same order, so only the sort value changes.
#[test]
fn track_order_follows_the_host_order_index_while_attribution_stays_positional() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0, "sampleCount": 88200,
                      "durationSeconds": 2.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [
                        { "name": "second", "orderIndex": 5, "playbackRegionCount": 1 },
                        { "name": "first", "orderIndex": 1, "playbackRegionCount": 1 }
                    ] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 0, "startInModificationTime": 0.0,
                      "durationInModificationTime": 0.5, "startInPlaybackTime": 0.0,
                      "durationInPlaybackTime": 0.5 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 1, "startInModificationTime": 0.5,
                      "durationInModificationTime": 0.5, "startInPlaybackTime": 0.5,
                      "durationInPlaybackTime": 0.5 }
                ]
            }"#,
    )
    .expect("document parses");
    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    // The sort values come from orderIndex (5 and 1), not the enumeration numbers (0 and 1).
    assert_eq!(timeline.tracks[0].order, 5);
    assert_eq!(timeline.tracks[1].order, 1);
    // Ownership stays positional: region 0 on track 0, region 1 on track 1.
    assert_eq!(timeline.clips[0].track_id, timeline.tracks[0].id);
    assert_eq!(timeline.clips[1].track_id, timeline.tracks[1].id);
}

/// Without identity information it falls back to position derivation, so probe/test fixtures
/// still work.
#[test]
fn identity_falls_back_to_the_position_when_no_key_is_supplied() {
    let doc = probe_shaped_document();
    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    assert_eq!(timeline.clips[0].id, "ara-clip-1");
    assert_eq!(timeline.tracks[0].id, "ara-track-0");
}

/// A region entirely outside the source is skipped, recorded apart from "source missing" and
/// without failing.
#[test]
fn a_region_entirely_outside_the_source_keeps_the_clip_and_plays_silence() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 48000.0, "sampleCount": 144000,
                      "durationSeconds": 3.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInModificationTime": 5.0, "durationInModificationTime": 1.0,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    // I9: a whole out-of-range window degrades one stretch of audio and never makes a clip
    // vanish. The old behaviour produced no row, so the item had no media identity and never
    // entered `clip_ids`, leaving the display and analysis projections permanently different.
    // Now it is a degenerate clip: named, with geometry and media identity, and an empty source
    // window that renders silence.
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(
        outcome.skipped.is_empty(),
        "越界不再计入跳过：{:?}",
        outcome.skipped
    );
    assert_eq!(outcome.timeline.clips.len(), 1, "片段必须仍然存在");
    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 3.0);
    assert_close(take.source_end_sec, 3.0);
    assert_eq!(
        SkipReason::SourceWindowOutsideSource.as_str(),
        "source_window_outside_source"
    );
}

#[test]
fn zero_length_region_is_skipped_without_failing_the_document() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 0.0 }
                ]
            }"#,
    )
    .expect("document parses");

    // The whole mapping does not fail (the fix for "one zero-length item kills the plugin").
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(
        outcome.skipped,
        vec![SkippedRegion {
            index: 0,
            reason: SkipReason::NonPositivePlaybackDuration,
        }]
    );
    assert_eq!(
        SkipReason::NonPositivePlaybackDuration.as_str(),
        "non_positive_duration"
    );
}

#[test]
fn unknown_source_and_modification_are_skipped_locally_with_reasons() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 2 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "missing", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "missing",
                      "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(
        outcome.skipped,
        vec![
            SkippedRegion {
                index: 0,
                reason: SkipReason::UnknownSource,
            },
            SkippedRegion {
                index: 1,
                reason: SkipReason::UnknownModification,
            },
        ]
    );
    assert_eq!(SkipReason::UnknownSource.as_str(), "unknown_source");
    assert_eq!(
        SkipReason::UnknownModification.as_str(),
        "unknown_modification"
    );
}

#[test]
fn clip_regions_keeps_original_indices_when_a_middle_region_is_skipped() {
    // Callers attach identity through `clip_regions`; zipping in order would misalign once any
    // region is skipped.
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 3 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 1.0, "durationInPlaybackTime": 0.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 2.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert_eq!(outcome.clip_regions, vec![0, 2]);
    assert_eq!(
        outcome.skipped,
        vec![SkippedRegion {
            index: 1,
            reason: SkipReason::NonPositivePlaybackDuration,
        }]
    );
    // Clip ids use the original document index too, so they do not shift after a skip.
    let ids = outcome
        .timeline
        .clips
        .iter()
        .map(|clip| clip.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["ara-clip-1", "ara-clip-3"]);
}

#[test]
fn fallback_ownership_splits_by_declared_region_counts() {
    // A probe dump without regionSequenceIndex: split by the declared count of each sequence.
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [
                        { "name": "A", "playbackRegionCount": 1 },
                        { "name": "B", "playbackRegionCount": 1 }
                    ] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 1.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    assert_eq!(timeline.tracks.len(), 2);
    assert_eq!(timeline.tracks[0].id, "ara-track-0");
    assert_eq!(timeline.tracks[1].id, "ara-track-1");
    assert_eq!(timeline.clips[0].track_id, "ara-track-0");
    assert_eq!(timeline.clips[1].track_id, "ara-track-1");
}

/// A declared-count mismatch **no longer fails the whole document**: split by declared count
/// and put surplus regions on the first sequence, so clips still show when the host leaves
/// `playbackRegionCount` empty.
#[test]
fn declared_count_mismatch_falls_back_to_the_first_sequence() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    // Declared 1, actual 2 => both land on the first sequence; the mapping succeeds.
    let timeline = ara_document_to_timeline(&doc).expect("mismatch must not be fatal");
    assert_eq!(timeline.clips.len(), 2);
    assert!(timeline
        .clips
        .iter()
        .all(|clip| clip.track_id == "ara-track-0"));
}

/// With no region sequence at all, regions have no track: skip them one by one instead of
/// failing the whole document.
#[test]
fn regions_without_any_sequence_are_skipped_individually() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");
    let outcome = ara_document_to_timeline_reporting(&doc).expect("must not be fatal");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].reason, SkipReason::UnknownRegionSequence);
}

#[test]
fn explicit_region_sequence_index_wins_and_out_of_range_is_skipped() {
    // With an explicit edge the declared-count consistency check is not made.
    let explicit = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [
                        { "playbackRegionCount": 0 },
                        { "playbackRegionCount": 0 }
                    ] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 1, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");
    let outcome = ara_document_to_timeline_reporting(&explicit).expect("explicit ownership maps");
    assert!(outcome.skipped.is_empty());
    assert_eq!(outcome.timeline.clips[0].track_id, "ara-track-1");

    // An out-of-range explicit index => that region is skipped, the rest proceed.
    let out_of_range = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 0 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 5, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");
    let outcome = ara_document_to_timeline_reporting(&out_of_range).expect("document maps");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(
        outcome.skipped,
        vec![SkippedRegion {
            index: 0,
            reason: SkipReason::UnknownRegionSequence,
        }]
    );
    assert_eq!(
        SkipReason::UnknownRegionSequence.as_str(),
        "unknown_region_sequence"
    );
}

#[test]
fn summary_and_clip_start_lines_are_stable() {
    let doc = probe_shaped_document();
    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    assert_eq!(
        summary_line(&doc, &timeline),
        "ara: sources=1 modifications=1 regionSequences=1 playbackRegions=2 clips=2"
    );
    assert_eq!(
        clip_starts_line(&timeline),
        "ara: clipStartsSec=[4.000000,6.000000] n=2"
    );
}

#[test]
fn default_bpm_is_pinned() {
    assert_eq!(default_bpm(), 120.0);
}

/// **The host sequence colour must reach the track.** `ARARegionSequenceProperties::color` was
/// parsed and then dropped, so every plugin track had the default colour.
#[test]
fn a_host_sequence_color_becomes_the_track_color() {
    // `r##"` is needed: the payload has `"#3366cc"`, and `"#` would end an `r#"` raw string.
    let doc = ara_document_from_json(
            r##"{
                "documentName": "session",
                "audioSources": [{ "persistentID": "C:/a.wav", "name": "a", "sampleRate": 48000.0,
                    "sampleCount": 48000, "durationSeconds": 1.0, "channelCount": 1,
                    "sampleAccessEnabled": true }],
                "musicalContexts": [{ "name": "ctx", "regionSequences": [
                    { "name": "Vocal", "orderIndex": 0, "color": "#3366cc",
                      "playbackRegionCount": 1 }] }],
                "audioModifications": [{ "persistentID": "m1", "audioSourcePersistentID": "C:/a.wav" }],
                "playbackRegions": [{ "name": "r", "audioSourcePersistentID": "C:/a.wav",
                    "audioModificationPersistentID": "m1", "regionSequenceIndex": 0,
                    "startInModificationTime": 0.0, "durationInModificationTime": 1.0,
                    "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 }]
            }"##,
        )
        .expect("document with a colored sequence parses");
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert_eq!(outcome.timeline.tracks.len(), 1);
    assert_eq!(
        outcome.timeline.tracks[0].color, "#3366cc",
        "宿主的序列颜色必须成为轨道颜色"
    );
}

/// **Regression: a region sequence without any playback region must not become a track row.**
///
/// Field case: "File > Import audio" in ARA made the host create a track the instance did not
/// adopt (not in `ui_scope`), while the **empty** sequence was mapped to a row, so an extra
/// track appeared out of nowhere. Contract: the mapping builds tracks only from regions that
/// really exist in the host document. Empty tracks the user created in the host are unaffected;
/// their authority is the host inventory (`present_host_inventory`).
#[test]
fn a_region_sequence_with_no_playback_region_is_not_a_track() {
    let mut doc: AraDocument = serde_json::from_str(
            r#"{
                "audioSources": [{ "persistentID": "src", "sampleRate": 48000, "sampleCount": 480000 }],
                "audioModifications": [{ "persistentID": "mod", "audioSourcePersistentID": "src" }],
                "musicalContexts": [{ "regionSequences": [
                    { "name": "with regions", "orderIndex": 0 },
                    { "name": "host made it and never used it", "orderIndex": 1 }] }],
                "playbackRegions": [
                    { "audioSourcePersistentID": "src", "audioModificationPersistentID": "mod",
                      "regionSequenceRef": 11,
                      "startInModificationTime": 0.0, "durationInModificationTime": 1.0,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 }]
            }"#,
        )
        .expect("document parses");
    doc.sequence_refs = vec![11, 22];
    let identities = MappingIdentities {
        region_keys: vec![7],
        sequence_ids: vec!["a".into(), "b".into()],
        live_sequences: vec![true, true],
    };
    let outcome =
        ara_document_to_timeline_with_identities(&doc, &identities).expect("document maps");
    let ids: Vec<&str> = outcome
        .timeline
        .tracks
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["ara-sequence-a"],
        "零 region 的序列不得产出一行空轨：{ids:?}"
    );
    assert_eq!(
        outcome.timeline.clips.len(),
        1,
        "有 region 的那条必须照常出现"
    );
    assert_eq!(outcome.timeline.clips[0].track_id, "ara-sequence-a");
}

/// **A host rebuilding a region sequence must not split one batch of clips over two tracks.**
/// On split the host often does `destroyRegionSequence(old)` + `createRegionSequence(new)`; the
/// old flat-position ownership left surviving regions on the old slot, producing an empty track
/// plus a track with clips.
#[test]
fn a_rebuilt_region_sequence_does_not_split_one_take_across_two_tracks() {
    let mut doc: AraDocument = serde_json::from_str(
            r#"{
                "audioSources": [{ "persistentID": "src", "sampleRate": 48000, "sampleCount": 480000 }],
                "audioModifications": [{ "persistentID": "mod", "audioSourcePersistentID": "src" }],
                "musicalContexts": [{ "regionSequences": [
                    { "name": "old", "orderIndex": 0 },
                    { "name": "new", "orderIndex": 0 }] }],
                "playbackRegions": [
                    { "audioSourcePersistentID": "src", "audioModificationPersistentID": "mod",
                      "regionSequenceIndex": 1, "regionSequenceRef": 42,
                      "startInModificationTime": 0.0, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 0.5 },
                    { "audioSourcePersistentID": "src", "audioModificationPersistentID": "mod",
                      "regionSequenceIndex": 1, "regionSequenceRef": 42,
                      "startInModificationTime": 0.5, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.5, "durationInPlaybackTime": 0.5 }]
            }"#,
        )
        .expect("document parses");
    // Old sequence 7 was destroyed by the host; new sequence 42 is alive.
    doc.sequence_refs = vec![7, 42];
    let identities = MappingIdentities {
        region_keys: vec![11, 22],
        sequence_ids: vec!["old".into(), "new".into()],
        live_sequences: vec![false, true],
    };
    let outcome =
        ara_document_to_timeline_with_identities(&doc, &identities).expect("document maps");
    assert_eq!(
        outcome.timeline.tracks.len(),
        1,
        "已销毁的序列不得留下一条空轨"
    );
    assert_eq!(outcome.timeline.clips.len(), 2, "两个半段都必须保留");
    assert!(
        outcome
            .timeline
            .clips
            .iter()
            .all(|clip| clip.track_id == "ara-sequence-new"),
        "两个半段必须落在同一条存活轨道上：{:?}",
        outcome
            .timeline
            .clips
            .iter()
            .map(|clip| clip.track_id.as_str())
            .collect::<Vec<_>>()
    );
}
