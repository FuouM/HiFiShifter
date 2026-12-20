use super::*;

#[test]
fn decodes_tempo_env_time_signature() {
    // 4/4 → 262 * 1000 + (145 + 4 - 1) = 262148
    assert_eq!(parse_tempo_env_time_signature(262148.0), Some((4, 4)));
    // 3/4 → 262 * 1000 + (145 + 3 - 1) = 262147
    assert_eq!(parse_tempo_env_time_signature(262147.0), Some((3, 4)));
    // 6/8 → 524 * 1000 + (289 + 6 - 1) = 524294
    assert_eq!(parse_tempo_env_time_signature(524294.0), Some((6, 8)));
    // Invalid values
    assert_eq!(parse_tempo_env_time_signature(1.0), None);
}

#[test]
fn parses_tempo_envelope_block_with_time_signatures() {
    // TEMPOENVEX PT line: `PT position BPM shape [slowcurv (packed time signature) ...]`; packed
    // values 262148 = 4/4, 262147 = 3/4; the other lines only confirm they are ignored.
    let block_text = "<TEMPOENVEX\n\
EGUID {2A001931-7D16-4259-A7F4-7ED6A60C53C6}\n\
ACT 1 -1\n\
VIS 1 0 1\n\
LANEHEIGHT 0 0\n\
ARM 1\n\
DEFSHAPE 1 -1 -1\n\
PT 0 120 1 262148 0 1 0 \"\" 0 169 0 ABBB\n\
PT 0.5 140 1\n\
PT 1 160 1\n\
PT 4 100 1 262147 0 1 0 \"\" 0 41 0 ABB\n\
>";
    let lines: Vec<String> = block_text.lines().map(|s| s.to_string()).collect();
    let root = parse_blocks(&lines);
    // parse_blocks returns the root block; TEMPOENVEX is its child.
    let tempo_block = root
        .children
        .first()
        .expect("TEMPOENVEX should parse as a child block");
    assert_eq!(tempo_block.block_type().as_deref(), Some("TEMPOENVEX"));
    let envelope = parse_tempo_envelope_block(tempo_block);

    assert_eq!(envelope.points.len(), 4);
    // First point: 120 BPM, 4/4.
    let first = &envelope.points[0];
    assert_eq!(first.position_sec, 0.0);
    assert_eq!(first.bpm, 120.0);
    assert_eq!(first.shape, 1);
    assert_eq!(first.numerator, Some(4));
    assert_eq!(first.denominator, Some(4));
    // Ordinary point: no time signature info (inherits the previous point).
    let second = &envelope.points[1];
    assert_eq!(second.bpm, 140.0);
    assert_eq!(second.numerator, None);
    // Last point: 100 BPM, 3/4 (ABB beat pattern).
    let last = &envelope.points[3];
    assert_eq!(last.position_sec, 4.0);
    assert_eq!(last.bpm, 100.0);
    assert_eq!(last.numerator, Some(3));
    assert_eq!(last.denominator, Some(4));
}

#[test]
fn distinguishes_auto_crossfade_fades_from_manual_fades() {
    // REAPER fade array: index 1 = manual length, index 2 = auto crossfade length, third from last
    // = auto selector. Manual fade: selector (index 4) is 0, length at index 1, auto is 0.
    let manual_in = parse_fade_array(&["FADEIN", "1", "0.01", "0", "1", "0", "0", "0"]);
    assert!(!reaper_fade_is_auto(&manual_in));
    assert_eq!(reaper_fade_manual_length_sec(&manual_in), 0.01);
    assert_eq!(reaper_fade_auto_length_sec(&manual_in), 0.0);

    let manual_long = parse_fade_array(&["FADEIN", "1", "0.67", "0", "1", "0", "0", "0"]);
    assert!(!reaper_fade_is_auto(&manual_long));
    assert_eq!(reaper_fade_manual_length_sec(&manual_long), 0.67);
    assert_eq!(
        reaper_fade_effective_length_sec(&manual_long),
        reaper_fade_manual_length_sec(&manual_long),
    );

    // - Auto crossfade: selector (index 4) is 1; index 1 = manual length (kept), index 2 = auto
    //   length (= overlap). The effective length is the auto one.
    let auto_out = parse_fade_array(&["FADEOUT", "1.1", "0.01", "0.02", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&auto_out));
    assert_eq!(auto_out[1], 0.01); // the manual length is not overwritten by the auto value
    assert_eq!(reaper_fade_manual_length_sec(&auto_out), 0.01);
    assert_eq!(reaper_fade_auto_length_sec(&auto_out), 0.02);
    assert_eq!(reaper_fade_effective_length_sec(&auto_out), 0.02);

    let auto_in = parse_fade_array(&["FADEIN", "1.1", "0.01", "0.02", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&auto_in));
    assert_eq!(reaper_fade_manual_length_sec(&auto_in), 0.01);
    assert_eq!(reaper_fade_auto_length_sec(&auto_in), 0.02);

    // Overlap scenario: Item A manual fade out 0.67 s becomes an auto crossfade of 0.18 s after
    // overlap (auto = overlap); the manual fade stays at index 1.
    let a_fadeout = parse_fade_array(&["FADEOUT", "1.1", "0.67", "0.18", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&a_fadeout));
    assert_eq!(reaper_fade_manual_length_sec(&a_fadeout), 0.67);
    assert_eq!(reaper_fade_auto_length_sec(&a_fadeout), 0.18);
    assert_eq!(reaper_fade_effective_length_sec(&a_fadeout), 0.18);

    let b_fadein = parse_fade_array(&["FADEIN", "1.1", "0", "0.18", "1", "1", "0", "0"]);
    assert!(reaper_fade_is_auto(&b_fadein));
    assert_eq!(reaper_fade_manual_length_sec(&b_fadein), 0.0);
    assert_eq!(reaper_fade_auto_length_sec(&b_fadein), 0.18);

    // A too short array (< 4 values) must not take the shape for a selector / auto mark.
    assert!(!reaper_fade_is_auto(&[1.0, 0.1]));
    assert!(!reaper_fade_is_auto(&[1.0, 0.1, 0.0]));
}

#[test]
fn decodes_reaper7_shape_and_curvature_fields() {
    // Fade in curvature 0.25, fade out curvature 0.35, shape slot integer 0.
    let fade_in = parse_fade_array(&["FADEIN", "0", "0.9", "0", "0", "0", "0.25", "0"]);
    let fade_out = parse_fade_array(&["FADEOUT", "0", "0.61", "0", "0", "0", "0.35", "0"]);
    assert_eq!(fade_in.len(), 7);
    assert!(!reaper_fade_is_auto(&fade_in));
    assert_eq!(reaper_fade_manual_length_sec(&fade_in), 0.9);
    let (in_shape, in_dir) = reaper_fade_shape_dir(&fade_in);
    assert_eq!(in_shape, 0.0);
    assert_eq!(in_dir, 0.25);
    let (out_shape, out_dir) = reaper_fade_shape_dir(&fade_out);
    assert_eq!(out_shape, 0.0);
    assert_eq!(out_dir, 0.35);

    // The fractional shape `5.1` appears at index 0 and the mirror slot together; the mirror slot
    // (index 3) holds the rounded base shape (shape 1.1 writes 1 in official samples) and is only
    // a fallback when index 0 is missing.
    let fractional = parse_fade_array(&["FADEIN", "5.1", "0.4", "0", "5.1", "0", "0", "0"]);
    let (shape, dir) = reaper_fade_shape_dir(&fractional);
    assert_eq!(shape, 5.1, "fractional shape passthrough");
    assert_eq!(dir, 0.0);

    let auto = parse_fade_array(&["FADEOUT", "1.1", "0.01", "0.02", "1", "1", "0", "0"]);
    let (auto_shape, auto_dir) = reaper_fade_shape_dir(&auto);
    assert_eq!(auto_shape, 1.1);
    assert_eq!(auto_dir, 0.0);

    // Out-of-range curvature at index 5 is clamped to [-1, 1]; a short array falls back to 0.
    let clamped = reaper_fade_shape_dir(&parse_fade_array(&[
        "FADEIN", "2", "0.01", "0", "2", "0", "3.7", "0",
    ]));
    assert_eq!(clamped.1, 1.0);
    let (short_shape, short_dir) =
        reaper_fade_shape_dir(&parse_fade_array(&["FADEIN", "4", "0.02"]));
    assert_eq!(short_shape, 4.0);
    assert_eq!(short_dir, 0.0);
}

#[test]
fn exported_fade_values_are_understood_by_reaper_layout() {
    // Export / parse round trip: shape/dir/manual and auto lengths each land in place.
    let values = super::super::reaper_export::fade_values(3.0, 0.42, 0.1, 0.25);
    assert_eq!(values.len(), 7);
    assert!(reaper_fade_is_auto(&values));
    assert!((reaper_fade_manual_length_sec(&values) - 0.1).abs() < 1e-12);
    assert!((reaper_fade_auto_length_sec(&values) - 0.25).abs() < 1e-12);
    let (shape, dir) = reaper_fade_shape_dir(&values);
    assert_eq!(shape, 3.0);
    assert!((dir - 0.42).abs() < 1e-12);

    // Manual fade selector is 0, the fractional shape is written as is, the mirror slot rounded.
    let manual = super::super::reaper_export::fade_values(5.1, -0.75, 0.33, 0.0);
    assert!(!reaper_fade_is_auto(&manual));
    assert_eq!(manual[3], 5.0, "mirror slot stores truncated base shape");
    let (shape, dir) = reaper_fade_shape_dir(&manual);
    assert!((shape - 5.1).abs() < 1e-12);
    assert!((dir - (-0.75)).abs() < 1e-12);
}

// 5 markers: #0 and #2 carry a rate change coefficient, the rest default (linear inside the
// segment); the first marker is not at the item start (leading segment) and the last is before the
// window end (tail segment). Segment 1 rate 2 x (1 - vc 0.5) = 1 joins the leading base rate.
const SM_TEST_TOKENS: &[&str] = &[
    "SM", "1", "1", "0.5", "+", "2", "3", "+", "4", "5", "0.25", "+", "6", "11", "+", "10", "12",
];

#[test]
fn parses_sm_groups_with_optional_rate_handles() {
    let markers = parse_stretch_markers(SM_TEST_TOKENS);
    assert_eq!(markers.len(), 5);
    assert_eq!(markers[0].offset, 1.0);
    assert_eq!(markers[0].position, 1.0);
    assert_eq!(markers[0].velocity_change, 0.5);
    // A marker without a rate handle defaults to 0 (linear inside the segment).
    assert_eq!(markers[1].velocity_change, 0.0);
    assert_eq!(markers[2].offset, 4.0);
    assert_eq!(markers[2].position, 5.0);
    assert_eq!(markers[2].velocity_change, 0.25);
}

#[test]
fn stretch_markers_not_at_item_start_cover_leading_and_trailing() {
    let markers = parse_stretch_markers(SM_TEST_TOKENS);
    // item: POSITION 0 / LENGTH 20 / PLAYRATE 1 / SOFFS 0.
    let segments = stretch_segments_full_cover(&markers, 0.0, 1.0, 20.0, None, false);
    assert_eq!(segments.len(), 6, "前导段 + 4 个标记段 + 尾段");

    // Leading segment: item start to the first marker, base rate 1.
    let lead = &segments[0];
    assert_eq!(lead.offset_start, 0.0);
    assert_eq!(lead.offset_end, 1.0);
    assert_eq!(lead.velocity_average(), 1.0);

    // Marker segment rate = delta source / delta take media; segment 1: [1,3] over [1,2], rate 2.
    let second = &segments[1];
    assert_eq!(second.velocity_average(), 2.0);
    assert_eq!(second.offset_start, 1.0);
    // The rate change coefficient expands into a ramp: 2 x (1 - 0.5) = 1, joining the leading rate.
    assert_eq!(second.velocity_start, 1.0);

    // Tail segment: the last marker's source position extrapolated at the base rate.
    let tail = segments.last().unwrap();
    assert_eq!(tail.offset_start, 10.0);
    assert_eq!(tail.offset_end, 20.0);
    assert_eq!(tail.velocity_average(), 1.0);

    // The segment chain is continuous and covers the whole take media time of the item.
    for pair in segments.windows(2) {
        assert_eq!(pair[1].offset_start, pair[0].offset_end);
    }
    let covered: f64 = segments.iter().map(|s| s.offset_length()).sum();
    assert_eq!(covered, 20.0);
}

#[test]
fn stretch_marker_at_item_start_merges_with_base_anchor() {
    // The first marker is pinned at the item start (source position = SOFFS): no leading segment.
    let markers = vec![
        ReaperStretchMarker {
            offset: 0.0,
            position: 5.0,
            velocity_change: 0.0,
        },
        ReaperStretchMarker {
            offset: 4.0,
            position: 7.0,
            velocity_change: 0.0,
        },
    ];
    let segments = stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, None, false);
    assert_eq!(segments.len(), 2);
    // [0,4] consumes source [5,7]; tail segment [4,10] extrapolates at the base rate to source 12.
    assert!((segments[0].offset_end - 4.0).abs() < 1e-12);
    assert!((segments[0].velocity_average() - 0.5).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);
    assert!((segments[1].offset_end - 10.0).abs() < 1e-12);
}

#[test]
fn single_stretch_marker_still_covers_full_item() {
    // The old code returned an empty table for markers.len() < 2 (single marker ignored).
    let markers = vec![ReaperStretchMarker {
        offset: 3.0,
        position: 1.0,
        velocity_change: 0.0,
    }];
    let segments = stretch_segments_full_cover(&markers, 0.0, 1.0, 10.0, None, false);
    assert_eq!(segments.len(), 2);
    // Leading segment: source [0,1] spread over [0,3], slope 1/3 (first marker dragged).
    assert!((segments[0].velocity_average() - 1.0 / 3.0).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);
    let covered: f64 = segments.iter().map(|s| s.offset_length()).sum();
    assert!((covered - 10.0).abs() < 1e-9);
}

#[test]
fn stretch_full_cover_without_markers_or_length_is_empty() {
    assert!(stretch_segments_full_cover(&[], 0.0, 1.0, 10.0, None, false).is_empty());
    assert!(stretch_segments_full_cover(
        &[ReaperStretchMarker {
            offset: 1.0,
            position: 1.0,
            velocity_change: 0.0
        }],
        0.0,
        1.0,
        0.0,
        None,
        false,
    )
    .is_empty());
}

#[test]
fn stretch_full_cover_offsets_scale_with_play_rate() {
    // take media time = item time x play_rate: item 4 s, rate 2 => u_end = 8. The marker at item
    // 1 s (u=2) pins source 2 s: leading slope 1, tail slope 1.
    let markers = vec![ReaperStretchMarker {
        offset: 2.0,
        position: 2.0,
        velocity_change: 0.0,
    }];
    let segments = stretch_segments_full_cover(&markers, 0.0, 2.0, 4.0, None, false);
    assert_eq!(segments.len(), 2);
    assert!((segments[0].offset_end - 2.0).abs() < 1e-12);
    assert!((segments[0].velocity_average() - 1.0).abs() < 1e-12);
    assert!((segments[1].offset_end - 8.0).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);
}

#[test]
fn stretch_full_cover_reversed_mirrors_source_windows() {
    // Marker positions of a reversed take are in REAPER's pre-flipped source coordinate system
    // (s = media length - original position); output mirrors each segment's source window back to
    // original coordinates (start <= end), the rate ramp unchanged.
    let markers = vec![
        ReaperStretchMarker {
            offset: 0.0,
            position: 5.0,
            velocity_change: 0.5,
        },
        ReaperStretchMarker {
            offset: 4.0,
            position: 9.0,
            velocity_change: 0.0,
        },
    ];
    let segments = stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, Some(20.0), true);
    assert_eq!(segments.len(), 2);
    // Segment 1: take source coordinates [5,9] to original [11,15] (20-9=11, 20-5=15).
    assert!((segments[0].offset_start - 0.0).abs() < 1e-12);
    assert!((segments[0].offset_end - 4.0).abs() < 1e-12);
    assert!((segments[0].src_start - 11.0).abs() < 1e-12);
    assert!((segments[0].src_end - 15.0).abs() < 1e-12);
    // The rate ramp is coordinate independent: vc=0.5 expands to [0.5, 1.5].
    assert!((segments[0].velocity_start - 0.5).abs() < 1e-12);
    assert!((segments[0].velocity_end - 1.5).abs() < 1e-12);
    // Tail segment: base rate extrapolated, mirrored src [5,11], joining segment 1 (the source
    // position decreases from end to start during reverse playback).
    assert!((segments[1].offset_start - 4.0).abs() < 1e-12);
    assert!((segments[1].offset_end - 10.0).abs() < 1e-12);
    assert!((segments[1].src_start - 5.0).abs() < 1e-12);
    assert!((segments[1].src_end - 11.0).abs() < 1e-12);
    assert!((segments[1].velocity_average() - 1.0).abs() < 1e-12);

    // Reverse without a valid media length cannot mirror: empty table (single clip path instead).
    assert!(stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, None, true).is_empty());
    assert!(stretch_segments_full_cover(&markers, 5.0, 1.0, 10.0, Some(0.0), true).is_empty());
}

#[test]
fn take_envelopes_belong_to_their_takes() {
    // Two takes with a PITCHENV each (default +1 / Alt +5): ITEM-level envelope to default take,
    // envelope inside TAKE to that take.
    let text = "<REAPER_PROJECT 0.1 \"7.0\" 0\n\
  <TRACK\n\
    NAME T\n\
    <ITEM\n\
      POSITION 0\n\
      LENGTH 10\n\
      LOOP 1\n\
      <SOURCE WAVE\n\
        FILE \"C:/a.wav\"\n\
      >\n\
      <PITCHENV\n\
        ACT 1 -1\n\
        PT 0 1 0\n\
        PT 5 -1 0\n\
      >\n\
      TAKE\n\
      NAME Alt\n\
      <SOURCE WAVE\n\
        FILE \"C:/b.wav\"\n\
      >\n\
      <PITCHENV\n\
        ACT 1 -1\n\
        PT 0 5 0\n\
      >\n\
    >\n\
  >\n\
>";
    let data = parse_clipboard_bytes(text.as_bytes()).expect("parse");
    let item = &data.tracks[0].items[0];
    // Envelopes are stored on the take they belong to (no item-level mixing any more).
    assert_eq!(item.default_take.envelopes.len(), 1);
    assert_eq!(item.default_take.envelopes[0].env_type, "PITCHENV");
    assert_eq!(item.default_take.envelopes[0].points[0][1], 1.0);
    assert_eq!(item.takes.len(), 1);
    assert_eq!(item.takes[0].envelopes.len(), 1);
    assert_eq!(item.takes[0].envelopes[0].points[0][1], 5.0);

    // No TAKE SEL: active take = default take (source exists).
    assert_eq!(item.active_take().name, "");
    assert_eq!(item.active_take_envelopes()[0].points[0][1], 1.0);

    // TAKE SEL: the active take switches and the envelopes follow (note: Rust string continuation
    // strips source indentation, so lines start without spaces).
    let sel_text = text.replace("\nTAKE\n", "\nTAKE SEL\n");
    let data = parse_clipboard_bytes(sel_text.as_bytes()).expect("parse");
    let item = &data.tracks[0].items[0];
    assert!(item.takes[0].selected);
    assert_eq!(item.active_take().name, "Alt");
    assert_eq!(item.active_take_envelopes()[0].points[0][1], 5.0);
}

#[test]
fn serialize_take_envelopes_and_envseg_round_trips() {
    // The default take has a PITCHENV (with DEFSHAPE range), an explicit take a VOLENV;
    // track.envelopes has one VOLENV2 segment (SEG_RANGE + 8-value dual time base PT). Entry mode
    // writes the track envelope as an <ENVSEG VOLENV2> segment; re-parse to verify ownership.
    let mut env = ReaperEnvelope {
        env_type: "PITCHENV".to_string(),
        act: vec![1, -1],
        points: vec![vec![0.0, 1.0, 0.0], vec![5.0, -1.0, 0.0]],
        ..ReaperEnvelope::default()
    };
    env.def_shape = Some(vec![0.0, 3.0, -1.0]);
    let mut item = ReaperItem::default();
    item.position = 0.0;
    item.length = 10.0;
    // The take envelope context is located by the SOURCE block (document order); data needs SOURCE.
    item.default_take.source = Some({
        let mut src = ReaperSource::new();
        src.source_type = "WAVE".to_string();
        src.file_path = "C:/a.wav".to_string();
        src
    });
    item.default_take.envelopes.push(env);
    let mut take = ReaperTake::default();
    take.name = "Alt".to_string();
    take.source = Some({
        let mut src = ReaperSource::new();
        src.source_type = "WAVE".to_string();
        src.file_path = "C:/b.wav".to_string();
        src
    });
    take.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV".to_string(),
        act: vec![1, -1],
        points: vec![vec![0.0, 0.5, 0.0]],
        ..ReaperEnvelope::default()
    });
    item.takes.push(take);

    let mut track = ReaperTrack::default();
    track.items.push(item);
    track.envelopes.push(ReaperEnvelope {
        env_type: "VOLENV2".to_string(),
        act: vec![1, -1],
        seg_range: Some(vec![0.0, 10.0, 0.0, 20.0]),
        points: vec![
            vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            vec![10.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 20.0],
        ],
        ..ReaperEnvelope::default()
    });
    let mut data = ReaperData::default();
    data.is_track_data = false;
    data.tracks.push(track);

    let bytes = serialize_reaper_clipboard(&data, false);
    let parsed = parse_clipboard_bytes(&bytes).expect("round-trip parse");
    let item = &parsed.tracks[0].items[0];
    assert_eq!(item.default_take.envelopes.len(), 1);
    assert_eq!(item.default_take.envelopes[0].env_type, "PITCHENV");
    assert_eq!(
        item.default_take.envelopes[0]
            .def_shape
            .as_ref()
            .map(|s| s[1]),
        Some(3.0)
    );
    assert_eq!(item.takes[0].envelopes.len(), 1);
    assert_eq!(item.takes[0].envelopes[0].env_type, "VOLENV");
    // Track envelope segment read back: header <ENVSEG VOLENV2> gives env_type=VOLENV2 + seg_range.
    let seg = &parsed.tracks[0].envelopes[0];
    assert_eq!(seg.env_type, "VOLENV2");
    assert_eq!(seg.seg_range.as_ref().map(|r| r[1]), Some(10.0));
    assert_eq!(seg.points.len(), 2);
    assert_eq!(seg.points[1].len(), 8);
    assert!((seg.points[1][7] - 20.0).abs() < 1e-9, "末位 QN 值");
}
