//! Tests for `region_geometry_match`.

use super::*;
use crate::host::geometry::HostClipGeometry;
use hifishifter_ara::mapping::AraPlaybackRegion;

fn candidate(
    item: &str,
    start_sec: f64,
    duration_sec: f64,
    source_start_sec: f64,
    playback_rate: f64,
) -> HostClipGeometry {
    HostClipGeometry {
        item_id: item.into(),
        take_id: format!("{item}-take"),
        start_sec,
        source_start_sec,
        duration_sec,
        snap_offset_sec: 0.,
        playback_rate,
        // Fixtures use forward play and no SECTION; sign and magnitude agree.
        play_rate_signed: playback_rate,
        reversed: false,
        section: None,
        preserve_pitch: true,
        channel_mode: 0,
        take_pitch: 0.,
        item_timebase: 0,
        auto_stretch: false,
        muted: false,
        item_gain: 1.,
        group_id: 0,
        take_gain: 1.,
        markers: Vec::new(),
        fade_in_sec: 0.,
        fade_out_sec: 0.,
        fade_in_shape: 0.,
        fade_out_shape: 0.,
        fade_in_dir: 0.,
        fade_out_dir: 0.,
        fade_in_dir_new: 0.,
        fade_out_dir_new: 0.,
        fade_in_dir2_new: 0.,
        fade_out_dir2_new: 0.,
        fade_axes_v2: None,
        auto_fade_in_sec: 0.,
        auto_fade_out_sec: 0.,
        auto_fade_in_sec_host: 0.,
        auto_fade_out_sec_host: 0.,
        loop_source: false,
        source_file_name: None,
        source_length_sec: None,
    }
}

fn region(
    start_in_playback_time: f64,
    duration_in_playback_time: f64,
    start_in_modification_time: f64,
    duration_in_modification_time: f64,
) -> AraPlaybackRegion {
    AraPlaybackRegion {
        start_in_playback_time,
        duration_in_playback_time,
        start_in_modification_time,
        duration_in_modification_time,
        ..Default::default()
    }
}

/// Bind only when all four agree: position, duration, in-source start, rate.
#[test]
fn a_region_binds_to_the_item_matching_all_four_quantities() {
    let regions = [
        candidate("item-a", 0., 2., 0., 1.),
        candidate("item-b", 4., 2., 0., 1.),
    ];
    let bound = unique_geometry_for_region(&region(4., 2., 0., 2.), &regions, None).unwrap();
    assert_eq!(bound.item_id, "item-b");
}

/// Two sub-tracks with one item each at the same position: the time window alone is ambiguous,
/// the in-source start separates them.
#[test]
fn the_source_window_disambiguates_items_at_the_same_playback_position() {
    let regions = [
        candidate("trimmed-head", 0., 2., 1., 1.),
        candidate("full", 0., 2., 0., 1.),
    ];
    let bound = unique_geometry_for_region(&region(0., 2., 1., 2.), &regions, None).unwrap();
    assert_eq!(bound.item_id, "trimmed-head");
}

/// Rate is a criterion too: same position and duration, different stretch ratio.
#[test]
fn the_playback_rate_disambiguates_stretched_items() {
    let regions = [
        candidate("stretched", 0., 2., 0., 2.),
        candidate("unstretched", 0., 2., 0., 1.),
    ];
    let bound = unique_geometry_for_region(&region(0., 2., 0., 4.), &regions, None).unwrap();
    assert_eq!(bound.item_id, "stretched");
}

/// Two items identical in all four => ambiguous => **do not bind** (not "take the first").
#[test]
fn ambiguous_candidates_are_refused_rather_than_guessed() {
    let regions = [
        candidate("take-one", 0., 2., 0., 1.),
        candidate("take-two", 0., 2., 0., 1.),
    ];
    assert!(unique_geometry_for_region(&region(0., 2., 0., 2.), &regions, None).is_none());
}

/// On ambiguity the previously bound candidate breaks the tie (stability, not a guess).
/// Needed because pasted copies and multiple items of one source yield geometrically equal
/// candidates; dropping both made regions vanish. Keeping the old binding cannot redirect
/// writes to a new object, since it came from a unique match.
#[test]
fn a_previous_binding_disambiguates_otherwise_identical_candidates() {
    let regions = [
        candidate("take-one", 0., 2., 0., 1.),
        candidate("take-two", 0., 2., 0., 1.),
    ];
    let bound = unique_geometry_for_region(&region(0., 2., 0., 2.), &regions, Some("take-two"))
        .expect("the previously bound item must win");
    assert_eq!(bound.item_id, "take-two");
    // When the previously bound one is no longer a candidate, still do not guess.
    assert!(unique_geometry_for_region(&region(0., 2., 0., 2.), &regions, Some("gone")).is_none());
}

/// No candidate, or none matching, returns None; never falls back to "the first item".
#[test]
fn a_region_without_a_matching_item_stays_unbound() {
    assert!(unique_geometry_for_region(&region(0., 2., 0., 2.), &[], None).is_none());
    let regions = [candidate("elsewhere", 10., 2., 0., 1.)];
    assert!(unique_geometry_for_region(&region(0., 2., 0., 2.), &regions, None).is_none());
}

/// A non-finite playback duration must not produce a false binding that "matches NaN".
#[test]
fn a_region_with_a_degenerate_duration_never_binds() {
    let regions = [candidate("item", 0., 2., 0., 1.)];
    assert!(unique_geometry_for_region(&region(0., 0., 0., 2.), &regions, None).is_none());
    assert!(unique_geometry_for_region(&region(0., f64::NAN, 0., 2.), &regions, None).is_none());
}
