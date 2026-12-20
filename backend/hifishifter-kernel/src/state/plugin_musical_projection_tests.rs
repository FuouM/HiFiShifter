//! Contract tests for `plugin_musical_projection` (the ARA musical-context projection).

use super::*;
use crate::config::{PluginMusicalContext, PluginScalePoint};

fn point(position_sec: f64, key: &str) -> PluginScalePoint {
    PluginScalePoint {
        position_sec,
        key: Some(key.to_string()),
        name: None,
        notes: None,
    }
}

/// The baseline scale must really reach the render anchors.
#[test]
fn base_scale_reaches_project_scale_notes() {
    let mut musical = PluginMusicalContext::default();
    musical.base_scale = "Gb".to_string();
    let (notes, map) = plugin_musical_projection(&musical, 120.0, 4, 4);
    assert_eq!(notes, scale_notes_for_key("Gb").unwrap());
    assert!(
        map.is_none(),
        "no scale points means no tempo map (keep the plugin's default state)"
    );
}

/// A custom scale overrides the baseline key name.
#[test]
fn custom_scale_wins_when_enabled() {
    let mut musical = PluginMusicalContext::default();
    musical.base_scale = "C".to_string();
    musical.use_custom_scale = true;
    musical.custom_scale = Some(crate::project::CustomScale {
        id: "cs".to_string(),
        name: "Whole tone".to_string(),
        notes: vec![0, 2, 4, 6, 8, 10],
    });
    let (notes, _) = plugin_musical_projection(&musical, 120.0, 4, 4);
    assert_eq!(notes, vec![0, 2, 4, 6, 8, 10]);
}

/// Change points must yield a tempo map starting with an initial point at 0, with the host BPM /
/// time signature filled on every point.
#[test]
fn scale_points_build_a_tempo_map_with_an_explicit_initial_point() {
    let mut musical = PluginMusicalContext::default();
    musical.scale_points = vec![point(4.0, "Gb")];
    let (notes, map) = plugin_musical_projection(&musical, 96.0, 3, 4);
    assert_eq!(notes, scale_notes_for_key("C").unwrap());
    let map = map.expect("scale points must produce a tempo map");
    assert_eq!(map.len(), 2);
    // The initial point must carry an explicit time signature.
    assert_eq!(map[0].position_sec, 0.0);
    assert_eq!(map[0].numerator, Some(3));
    assert_eq!(map[0].denominator, Some(4));
    assert_eq!(map[0].bpm, 96.0);
    assert_eq!(
        map[0].scale.as_ref().and_then(|scale| scale.key.as_deref()),
        Some("C"),
        "the initial point carries the project base scale"
    );
    assert_eq!(map[1].position_sec, 4.0);
    assert_eq!(
        map[1].scale.as_ref().and_then(|scale| scale.key.as_deref()),
        Some("Gb")
    );
}

/// With a change point already at 0 no initial point is added (two points at one position would
/// break strict increase).
#[test]
fn a_point_at_zero_is_not_duplicated() {
    let mut musical = PluginMusicalContext::default();
    musical.scale_points = vec![point(0.0, "D"), point(8.0, "A")];
    let (_, map) = plugin_musical_projection(&musical, 120.0, 4, 4);
    let map = map.unwrap();
    assert_eq!(map.len(), 2);
    assert_eq!(map[0].position_sec, 0.0);
    assert_eq!(map[1].position_sec, 8.0);
}

/// Invalid points are dropped and unknown keys rejected; all invalid => no tempo map.
#[test]
fn invalid_points_are_dropped() {
    let mut musical = PluginMusicalContext::default();
    musical.scale_points = vec![
        PluginScalePoint {
            position_sec: f64::NAN,
            key: Some("C".to_string()),
            name: None,
            notes: None,
        },
        PluginScalePoint {
            position_sec: 2.0,
            key: Some("H".to_string()),
            name: None,
            notes: None,
        },
        PluginScalePoint {
            position_sec: 3.0,
            key: None,
            name: None,
            notes: Some(vec![]),
        },
    ];
    let (_, map) = plugin_musical_projection(&musical, 120.0, 4, 4);
    assert!(map.is_none(), "no usable point means no tempo map");
}

/// **End to end**: the projected tempo map must really give `scale_segments()` two segments, i.e.
/// the time-varying scale takes effect, not just exists as data.
#[test]
fn the_projection_actually_drives_scale_segments() {
    let mut musical = PluginMusicalContext::default();
    musical.base_scale = "C".to_string();
    musical.scale_points = vec![point(4.0, "Gb")];
    let (notes, map) = plugin_musical_projection(&musical, 120.0, 4, 4);
    let mut timeline = TimelineState::default();
    timeline.project_scale_notes = notes;
    timeline.tempo_map = map;
    let segments = timeline.scale_segments();
    assert_eq!(segments.len(), 2, "one segment per effective scale");
    assert_eq!(segments[0].0, 0.0);
    assert_eq!(segments[0].1, scale_notes_for_key("C").unwrap());
    assert_eq!(segments[1].0, 4.0);
    assert_eq!(segments[1].1, scale_notes_for_key("Gb").unwrap());
    // A scale change must change the render cache key too.
    let mut other = timeline.clone();
    other.tempo_map = None;
    assert_ne!(
        timeline.render_scale_signature(),
        other.render_scale_signature()
    );
}

/// Ids must be deterministic: random ids would change `workspace_projection` every round and the
/// `ensure_loaded` early exit would never hold (a full reload on every callback).
#[test]
fn ids_are_deterministic() {
    let mut musical = PluginMusicalContext::default();
    musical.scale_points = vec![point(4.0, "Gb"), point(9.0, "A")];
    let (_, first) = plugin_musical_projection(&musical, 120.0, 4, 4);
    let (_, second) = plugin_musical_projection(&musical, 120.0, 4, 4);
    assert_eq!(first, second);
}
