use super::*;

fn base() -> TakeGeometry {
    TakeGeometry {
        start_offset_sec: 0.0,
        item_length_sec: 1.0,
        play_rate_signed: 1.0,
        media_duration_sec: Some(2.0),
        section: None,
        reversed: Some(false),
        loop_enabled: false,
    }
}

fn win(start: f64, end: f64) -> ForwardWindow {
    ForwardWindow::new(start, end).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// Probe-measured fixture: media 2.0 s, forward window [0.25, 1.25], reversed take
/// D_STARTOFFS = 0.75. An off-by-one un-mirror shows as "direction opposite to REAPER".
#[test]
fn reversed_take_un_mirrors_to_the_forward_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        reversed: Some(true),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// Same fixture, but the SECTION covers the whole media (the shape REAPER reports): the section
/// end equals the media end, so the result must match the previous test.
#[test]
fn a_full_media_reverse_section_matches_the_sectionless_case() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        section: Some(SourceSection {
            start_sec: 0.0,
            length_sec: Some(2.0),
        }),
        reversed: Some(true),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// For a reversed take whose forward window is in the first half, SOFFS is still a mirrored
/// quantity. Regression for "right segment offset wrong after split": media 2.0, forward window
/// [0.1, 0.9) => D_STARTOFFS = 1.1 > D/2; the old "absolute coordinate" second interpretation
/// won there and shifted the window by 0.2 s. A reversed take has one interpretation: max - soffs.
#[test]
fn a_reversed_take_in_the_first_half_keeps_its_mirrored_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 1.1,
        item_length_sec: 0.8,
        section: Some(SourceSection {
            start_sec: 0.0,
            length_sec: Some(2.0),
        }),
        reversed: Some(true),
        ..base()
    };
    let window = geometry.forward_source_window().expect("window known");
    assert!(close(window.start(), 0.1), "got {window:?}");
    assert!(close(window.end(), 0.9), "got {window:?}");
}

/// Sweeps soffs across the midpoint: the reversed window must be continuous (no interpretation
/// change at the midpoint).
#[test]
fn a_reversed_window_never_switches_interpretation_at_the_midpoint() {
    for soffs in [0.1, 0.4, 0.9, 1.1, 1.6] {
        let geometry = TakeGeometry {
            start_offset_sec: soffs,
            item_length_sec: 0.5,
            section: Some(SourceSection {
                start_sec: 0.0,
                length_sec: Some(2.0),
            }),
            reversed: Some(true),
            ..base()
        };
        let window = geometry.forward_source_window().expect("window known");
        assert!(close(window.end(), 2.0 - soffs), "soffs={soffs}");
        assert!(
            close(window.start(), (2.0 - soffs - 0.5).max(0.0)),
            "soffs={soffs}"
        );
    }
}

/// Forward + SECTION behavior is bit-for-bit unchanged: a SECTION start > 0 is still read as
/// absolute.
#[test]
fn a_forward_take_with_a_section_still_reads_the_absolute_offset() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.5,
        item_length_sec: 0.5,
        section: Some(SourceSection {
            start_sec: 0.25,
            length_sec: Some(1.0),
        }),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.5, 1.0)));
}

/// A forward window is "anchor -> anchor + consumed", not clamped by media duration (the excess
/// is a silent tail; REAPER's Slip/edge-drag semantics rely on it).
#[test]
fn forward_window_is_derived_and_not_clamped_to_the_media() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.25,
        item_length_sec: 3.0,
        media_duration_sec: Some(2.0),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 3.25)));
}

/// Negative SOFFS (REAPER left-extended item, leading silence) keeps its sign only for
/// "forward + no SECTION"; clamping everything to [0, D] would misplace the leading silence.
#[test]
fn negative_soffs_survives_for_a_forward_take_without_a_section() {
    let geometry = TakeGeometry {
        start_offset_sec: -0.5,
        item_length_sec: 1.0,
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(-0.5, 0.5)));
}

/// A negative rate is another source of reverse; `MODE` is judged by bit, not `> 0`.
///
/// `MODE 1` is forward: real-host readings show `reverse=false` (a whole-media forward section);
/// deciding by `> 0` would read every `MODE 1` project as reversed.
#[test]
fn negative_play_rate_is_reversed_like_a_section_mode() {
    assert!(TakeGeometry::reversed_from_host(-1.0, 0));
    assert!(
        TakeGeometry::reversed_from_host(1.0, 3),
        "MODE 3 = 整媒体 + 反向"
    );
    assert!(
        TakeGeometry::reversed_from_host(1.0, 2),
        "MODE 2 = 段 + 反向"
    );
    assert!(
        !TakeGeometry::reversed_from_host(1.0, 1),
        "MODE 1 是正放的整媒体段"
    );
    assert!(!TakeGeometry::reversed_from_host(1.0, 0));
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        play_rate_signed: -1.0,
        reversed: Some(TakeGeometry::reversed_from_host(-1.0, 0)),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// With the whole-media bit in `MODE`, RPP `STARTPOS/LENGTH` are not section bounds.
#[test]
fn a_whole_source_mode_ignores_the_section_bounds() {
    assert_eq!(
        section_from_rpp(3, 0.0, Some(3.0)),
        None,
        "MODE 3 报的是整份媒体，边界无效"
    );
    assert_eq!(
        section_from_rpp(1, 5.0, Some(3.0)),
        None,
        "MODE 1 同样忽略边界（正放）"
    );
    assert_eq!(
        section_from_rpp(0, 5.0, Some(3.0)),
        Some(SourceSection {
            start_sec: 5.0,
            length_sec: Some(3.0)
        }),
        "MODE 0 是真正的段"
    );
    assert_eq!(
        section_from_rpp(2, 5.0, Some(3.0)),
        Some(SourceSection {
            start_sec: 5.0,
            length_sec: Some(3.0)
        }),
        "MODE 2 是反向段，边界照旧有效"
    );
}

/// A reversed loop uses the full "anchor -> range start" range, not clamped by item length.
#[test]
fn reversed_loop_takes_the_whole_interval_from_the_anchor() {
    let geometry = TakeGeometry {
        start_offset_sec: 1.0,
        item_length_sec: 0.5,
        media_duration_sec: Some(4.0),
        reversed: Some(true),
        loop_enabled: true,
        ..base()
    };
    // Anchor = 4.0 - 1.0 = 3.0; wrap range = [0, 3.0].
    assert_eq!(geometry.forward_source_window(), Some(win(0.0, 3.0)));
}

/// Forward loop: the range extends to the media end.
#[test]
fn forward_loop_extends_to_the_media_end() {
    let geometry = TakeGeometry {
        start_offset_sec: 1.0,
        item_length_sec: 0.5,
        media_duration_sec: Some(4.0),
        loop_enabled: true,
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(1.0, 4.0)));
}

/// With an unknown axis, no window is given. The old implementation fell back to the raw reading
/// and used the mirrored value as the forward start (F-4 fixture: D=2, soffs=0.75 gave
/// `[0, 0.75]` instead of `[0.25, 1.25]`); `None` lets callers keep the host mirrored coordinates.
#[test]
fn an_unknown_axis_yields_no_window_instead_of_a_raw_offset() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        media_duration_sec: None,
        reversed: Some(true),
        ..base()
    };
    assert_eq!(
        geometry.forward_source_window(),
        None,
        "轴未知时不得把镜像量当成正向起点"
    );
    // Forward is unaffected: its window needs no axis.
    let forward = TakeGeometry {
        start_offset_sec: 0.75,
        media_duration_sec: None,
        reversed: Some(false),
        ..base()
    };
    assert_eq!(forward.forward_source_window(), Some(win(0.75, 1.75)));
}

/// With an unreadable direction bit, no window is given: "unknown" and "forward" stay distinct.
#[test]
fn an_unknown_direction_yields_no_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        reversed: None,
        ..base()
    };
    assert!(!geometry.direction_known());
    assert_eq!(geometry.forward_source_window(), None);
}

/// Write-back inverts reading: host_start_offset(forward end) must restore the host reading.
#[test]
fn host_start_offset_inverts_the_forward_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        reversed: Some(true),
        ..base()
    };
    let window = geometry.forward_source_window().expect("window known");
    let mirrored = host_start_offset(window, Some(2.0)).expect("axis known");
    assert!(close(mirrored.value(), 0.75), "got {mirrored:?}");
}

/// With an unavailable axis, refuse to write back rather than write a wrong start.
#[test]
fn host_start_offset_refuses_without_an_axis() {
    let window = win(0.25, 1.25);
    assert_eq!(host_start_offset(window, None), None);
    assert_eq!(host_start_offset(window, Some(0.0)), None);
    // The window cannot be non-finite ([ForwardWindow::new] rejects it); only the axis is pinned.
}

/// No SECTION, known media duration: SOFFS is the anchor and the window is derived.
#[test]
fn a_plain_trim_maps_directly() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.25,
        item_length_sec: 1.0,
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// Pins the degenerate case rather than "fixing" it: some inputs yield a zero-length window
/// (mirrored anchor clamped to the lower bound; forward loop anchor clamped to the section end).
#[test]
fn degenerate_windows_are_pinned_as_known_boundaries() {
    let beyond_media = TakeGeometry {
        start_offset_sec: 2.0,
        media_duration_sec: Some(2.0),
        reversed: Some(true),
        ..base()
    };
    assert_eq!(beyond_media.forward_source_window(), Some(win(0.0, 0.0)));

    let clamped_loop = TakeGeometry {
        start_offset_sec: 1.5,
        item_length_sec: 1.0,
        media_duration_sec: Some(2.0),
        section: Some(SourceSection {
            start_sec: 0.25,
            length_sec: Some(1.0),
        }),
        loop_enabled: true,
        ..base()
    };
    assert_eq!(clamped_loop.forward_source_window(), Some(win(1.25, 1.25)));
}

/// Where content exists (SOFFS inside the section and the window fits the consumed amount) the
/// window is strictly non-zero: the range that fallback was meant to protect.
#[test]
fn a_content_bearing_window_is_never_degenerate() {
    for start_offset in [0.0, 0.25, 0.5, 0.75, 1.0] {
        for reversed in [false, true] {
            let geometry = TakeGeometry {
                start_offset_sec: start_offset,
                item_length_sec: 1.0,
                media_duration_sec: Some(2.0),
                reversed: Some(reversed),
                ..base()
            };
            let window = geometry.forward_source_window().expect("window known");
            assert!(
                window.end() > window.start(),
                "degenerate window for offset={start_offset} reversed={reversed}: {window:?}"
            );
        }
    }
}

/// Split: forward cuts rightwards from the start, reversed leftwards from the end; the two
/// halves must partition the parent.
#[test]
fn a_split_child_partitions_the_parent_window_from_both_sides() {
    let parent = win(0.25, 1.25);
    // Forward: left [0.25, 0.75), right [0.75, 1.25).
    assert_eq!(
        split_child_window(parent, 1.0, 0.0, 0.5, false),
        Some(win(0.25, 0.75))
    );
    assert_eq!(
        split_child_window(parent, 1.0, 0.5, 0.5, false),
        Some(win(0.75, 1.25))
    );
    // Reversed: left [0.75, 1.25), right [0.25, 0.75), cut leftwards from the end.
    assert_eq!(
        split_child_window(parent, 1.0, 0.0, 0.5, true),
        Some(win(0.75, 1.25))
    );
    assert_eq!(
        split_child_window(parent, 1.0, 0.5, 0.5, true),
        Some(win(0.25, 0.75))
    );
}

/// A stretched parent: the split is scaled by |rate|, both position and width.
#[test]
fn a_split_child_scales_with_the_play_rate() {
    let parent = win(0.0, 2.0);
    assert_eq!(
        split_child_window(parent, 2.0, 0.25, 0.25, false),
        Some(win(0.5, 1.0))
    );
    assert_eq!(
        split_child_window(parent, 2.0, 0.25, 0.25, true),
        Some(win(1.0, 1.5))
    );
}

/// Rejected at the type level: start after end, or a non-finite end, is not a window.
#[test]
fn a_forward_window_rejects_inverted_or_nonfinite_input() {
    assert!(ForwardWindow::new(1.0, 0.0).is_none());
    assert!(ForwardWindow::new(f64::NAN, 1.0).is_none());
    assert!(ForwardWindow::new(0.0, f64::INFINITY).is_none());
    assert!(ForwardWindow::new(0.5, 0.5).is_some());
}
