use super::host_value_compatible;
use super::{RenderFacts, RenderItemFacts};

/// **Invariant: two writers must not reset each other's fields to defaults.** `render_facts` has a
/// native writer (direction / loop source / channel mode) and an ARA-only writer (time stretch /
/// head-tail fades); the old whole-table replacement made every round `facts_changed` and fanned
/// out re-renders (4-30 Hz on an idle project). Native fields survive an ARA write, ARA fields
/// really update, and a repeated write converges.
#[test]
fn the_two_fact_writers_cannot_flip_each_others_fields() {
    let mut facts = RenderFacts::default();
    // Native writer: loop source on, channel mode 2.
    assert!(facts.merge_native_fields([("item-A".to_string(), false, true, 2)], None));
    // ARA writer: time stretch on for the same item.
    assert!(facts.merge_ara_fields([("item-A".to_string(), true, false, false)], None));
    let entry = *facts.items.get("item-A").expect("同一个身份只能有一条");
    assert!(
        entry.loop_enabled && entry.channel_mode == 2,
        "ARA 写者不得把原生字段刷成默认值，得到 {entry:?}"
    );
    assert!(entry.timestretch, "ARA 自己的字段必须照实更新");
    assert_eq!(facts.items.len(), 1, "不许出现并行的第二份身份");
    // Convergence: repeating the same two writes must not report "changed" again.
    assert!(!facts.merge_native_fields([("item-A".to_string(), false, true, 2)], None));
    assert!(!facts.merge_ara_fields([("item-A".to_string(), true, false, false)], None));
}

/// **Invariant: an explicit deletion set converges only to the keys this writer owns.**
#[test]
fn an_owned_key_set_removes_only_the_identities_it_covers() {
    let mut facts = RenderFacts::default();
    facts.merge_native_fields(
        [
            ("item-A".to_string(), false, false, 0),
            ("item-B".to_string(), false, false, 0),
        ],
        None,
    );
    let owned: std::collections::BTreeSet<String> = ["item-A".to_string()].into();
    assert!(
        facts.merge_native_fields([("item-A".to_string(), false, false, 0)], Some(&owned)),
        "item-B 消失必须算作变化"
    );
    assert_eq!(facts.items.len(), 1);
    assert!(facts.items.contains_key("item-A"));
}
/// Fields from both sources must take part in equality, or "host changed a content fade / time
/// stretch" would not advance `render_epoch` (the waveform updates but the sound does not).
#[test]
fn both_native_and_ara_facts_participate_in_the_equality() {
    let base = RenderItemFacts {
        reversed: false,
        loop_enabled: false,
        channel_mode: 0,
        timestretch: false,
        content_fade_head: false,
        content_fade_tail: false,
    };
    let with = |f: fn(&mut RenderItemFacts)| {
        let mut v = base;
        f(&mut v);
        RenderFacts::from_items([("item-1".to_string(), v)])
    };
    let reference = RenderFacts::from_items([("item-1".to_string(), base)]);
    for mutate in [
        (|f: &mut RenderItemFacts| f.reversed = true) as fn(&mut RenderItemFacts),
        |f: &mut RenderItemFacts| f.loop_enabled = true,
        |f: &mut RenderItemFacts| f.channel_mode = 4,
        |f: &mut RenderItemFacts| f.timestretch = true,
        |f: &mut RenderItemFacts| f.content_fade_head = true,
        |f: &mut RenderItemFacts| f.content_fade_tail = true,
    ] {
        assert_ne!(
            with(mutate),
            reference,
            "每一项渲染事实变化都必须改变指纹，否则不会触发重渲染"
        );
    }
}

#[test]
fn identical_values_are_compatible() {
    assert!(host_value_compatible(0.0, 0.0));
    assert!(host_value_compatible(4.0, 4.0));
    assert!(host_value_compatible(-1.25, -1.25));
}

#[test]
fn f32_round_trip_of_playback_rate_stays_compatible() {
    // `Clip::playback_rate` is f32 and the write-back precheck compares it with REAPER's f64
    // `D_PLAYRATE`; an f32 round trip has ~1e-7 relative error and must count as compatible, or
    // every rate edit hits "host clip changed before GUI commit".
    for rate in [0.25_f32, 0.5, 1.0, 1.5, 2.0, 4.0] {
        let projected = rate as f64;
        let host = (rate as f64) * (1.0 + 1e-7);
        assert!(
            host_value_compatible(projected, host),
            "f32 round-trip of {rate} must stay compatible"
        );
    }
}

#[test]
fn a_real_geometry_change_is_rejected() {
    // 1e-4 s is about 4 samples at 44.1 kHz: a real move, not rounding.
    assert!(!host_value_compatible(0.0, 1e-4));
    assert!(!host_value_compatible(1.0, 1.001));
    assert!(!host_value_compatible(48000.0, 48000.5));
}

#[test]
fn absolute_floor_covers_values_near_zero() {
    // Quantities near 0 have no relative term; the 1e-6 absolute term covers them.
    assert!(host_value_compatible(0.0, 5e-7));
    assert!(!host_value_compatible(0.0, 2e-6));
}

#[test]
fn non_finite_values_are_never_compatible() {
    assert!(!host_value_compatible(f64::NAN, f64::NAN));
    assert!(!host_value_compatible(f64::INFINITY, f64::INFINITY));
    assert!(!host_value_compatible(0.0, f64::NAN));
    assert!(!host_value_compatible(f64::INFINITY, 1.0));
}
