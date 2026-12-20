use super::*;
use crate::take_geometry::SourceSection;

fn geometry(
    soffs: f64,
    item_length: f64,
    media: Option<f64>,
    section: Option<SourceSection>,
    reversed: bool,
    looped: bool,
) -> TakeGeometry {
    TakeGeometry {
        start_offset_sec: soffs,
        item_length_sec: item_length,
        play_rate_signed: 1.0,
        media_duration_sec: media,
        section,
        reversed: Some(reversed),
        loop_enabled: looped,
    }
}

fn take(id: &str, geometry: TakeGeometry) -> TakeRow {
    TakeRow {
        id: id.to_string(),
        name: id.to_string(),
        active: true,
        geometry,
        channel_mode: 0,
        midi_take: None,
    }
}

fn item(guid: &str, start: f64, length: f64, takes: Vec<TakeRow>) -> ItemRow {
    ItemRow {
        guid: guid.to_string(),
        track_id: format!("host-track-{guid}"),
        name: guid.to_string(),
        start_sec: start,
        length_sec: length,
        takes,
        active_take: 0,
        loop_source: false,
        muted: false,
        gain: 1.0,
    }
}

fn row(key: u64, start: f64, duration: f64) -> RegionRow {
    RegionRow {
        key,
        clip_id: format!("ara-region-{key}"),
        track_id: "track-a".to_string(),
        start_sec: start,
        duration_sec: duration,
        source_start_sec: 0.0,
        source_end_sec: 3.0,
        playback_rate: 1.0,
        name: format!("r{key}"),
        source_id: format!("source-{key}"),
        modification_id: format!("modification-{key}"),
        source_sample_rate: 44_100.0,
        source_duration_sec: 3.0,
        source_channels: 2,
        degenerate: false,
    }
}

fn track(id: &str) -> TrackRow {
    TrackRow {
        id: id.to_string(),
        name: id.to_string(),
        order: 0,
        color: String::new(),
    }
}

/// Invariant: every clip has a track to land on (a MIDI item has no ARA region, so its track
/// must be added as a placeholder or `workspace_timeline_locked` fails the whole timeline).
#[test]
fn every_clip_lands_on_an_existing_track() {
    let mut item = item(
        "midi-guid",
        0.0,
        2.0,
        vec![take(
            "t1",
            geometry(0.0, 2.0, Some(2.0), None, false, false),
        )],
    );
    item.track_id = "host-track-{midi-guid}".into();
    let assembly = assemble(&[item], &[]);
    assert_eq!(assembly.clips.len(), 1);
    let timeline = assembly.timeline(&[], 120.0);
    assert_eq!(timeline.clips.len(), 1);
    let clip = &timeline.clips[0];
    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track.id == clip.track_id),
        "clip 的轨道必须真实存在：clip.track_id={}",
        clip.track_id
    );
}

/// K1: without a host inventory (ARA-only backend) each region is one clip, with ids identical
/// to the old mapping. Cubase / Studio One take this fallback path; if it changes, all
/// existing mapping tests lose their meaning.
#[test]
fn k1_no_items_yields_one_clip_per_region_with_the_legacy_ids() {
    let rows = vec![row(11, 0.0, 1.0), row(22, 1.0, 2.0), row(33, 3.0, 0.5)];
    let assembly = assemble(&[], &rows);
    assert_eq!(assembly.clips.len(), 3);
    assert_eq!(
        assembly
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ara-region-11", "ara-region-22", "ara-region-33"]
    );
    // The fallback path records `spans` too (1 region -> 1 clip): `clip_ids` is derived from
    // it, without it an ARA-only host publishes no clip.
    assert_eq!(assembly.spans.len(), 3);
    assert_eq!(assembly.spans["ara-region-22"], vec![1]);
    assert!(assembly.unbound.is_empty());
    assert_eq!(assembly.clips[1].start_sec, 1.0);
    assert_eq!(assembly.clips[1].length_sec, 2.0);
    assert_eq!(assembly.clips[1].source_path.as_deref(), Some("source-22"));
    assert_eq!(assembly.clips[1].source_start_sec, 0.0);
    assert_eq!(assembly.clips[1].source_end_sec, 3.0);
}

/// I9: an out-of-range region only degrades one piece of audio; the item keeps its media
/// identity (empty source window = silence, `spans` still gets its entry).
#[test]
fn a_degenerate_region_keeps_the_item_and_plays_silence() {
    let item = item(
        "degenerate-guid",
        0.0,
        1.0,
        vec![take(
            "t1",
            geometry(0.0, 1.0, Some(1.0), None, false, false),
        )],
    );
    let mut degenerate = row(9, 0.0, 1.0);
    degenerate.degenerate = true;
    degenerate.source_start_sec = 3.0;
    degenerate.source_end_sec = 3.0;
    let assembly = assemble(&[item], &[degenerate]);
    assert_eq!(assembly.clips.len(), 1, "item 必须仍然产出一条 clip");
    let clip = &assembly.clips[0];
    assert_eq!(
        clip.source_path.as_deref(),
        Some("source-9"),
        "媒体身份必须保留（否则界面是一条永远等待的占位）"
    );
    assert_eq!(clip.source_start_sec, 3.0);
    assert_eq!(clip.source_end_sec, 3.0, "空源窗口 ⇒ 渲染输出静音");
    assert_eq!(clip.length_sec, 1.0, "几何仍然是宿主的事实");
    assert_eq!(assembly.spans.get(&clip.id).map(Vec::len), Some(1));
}

/// Without a host inventory a degenerate region still yields a (silent) clip.
#[test]
fn an_unmappable_region_no_longer_hides_the_item() {
    let mut degenerate = row(4, 0.0, 0.5);
    degenerate.degenerate = true;
    degenerate.source_start_sec = 0.0;
    degenerate.source_end_sec = 0.0;
    let assembly = assemble(&[], &[degenerate]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.clips[0].source_start_sec, 0.0);
    assert_eq!(assembly.clips[0].source_end_sec, 0.0);
    assert_eq!(assembly.spans.len(), 1, "clip_ids 必须仍然能反算出它");
}

/// K2: **clip count == item count**.
#[test]
fn k2_clip_count_equals_item_count() {
    let items: Vec<ItemRow> = (0..12)
        .map(|index| {
            item(
                &format!("guid-{index}"),
                index as f64,
                1.0,
                vec![take("t", geometry(0.0, 1.0, Some(3.0), None, false, false))],
            )
        })
        .collect();
    let rows: Vec<RegionRow> = (0..12)
        .map(|index| row(index as u64 + 1, index as f64, 1.0))
        .collect();
    let assembly = assemble(&items, &rows);
    assert_eq!(assembly.clips.len(), 12);
    assert!(assembly.unbound.is_empty());
    for (index, clip) in assembly.clips.iter().enumerate() {
        assert_eq!(clip.id, format!("ara-item-guid-{index}"));
    }
}

/// K3: user report 1. A 3 s source loop-extended to 12 s, the host gives 4 regions (one per
/// section); the result must be **one** 12 s clip, not 1 + 4.
#[test]
fn k3_a_loop_extended_item_presents_exactly_one_clip() {
    let mut host = item(
        "loop",
        0.0,
        12.0,
        vec![take("t", geometry(0.0, 12.0, Some(3.0), None, false, true))],
    );
    host.loop_source = true;
    let rows: Vec<RegionRow> = (0..4)
        .map(|index| row(index + 1, index as f64 * 3.0, 3.0))
        .collect();
    let assembly = assemble(&[host], &rows);
    assert_eq!(assembly.clips.len(), 1, "一个 item 只允许一条 clip");
    let clip = &assembly.clips[0];
    assert_eq!(clip.id, "ara-item-loop");
    assert_eq!(clip.length_sec, 12.0, "长度必须是整段，不是一节");
    assert!(clip.loop_enabled);
    assert_eq!(clip.loop_period_sec, Some(3.0), "周期是媒体总长");
    assert_eq!(assembly.spans["ara-item-loop"], vec![0, 1, 2, 3]);
    assert!(assembly.unbound.is_empty(), "4 条 region 全部有归属");
}

/// K4: containment criterion. Inside the item => attached; crossing its boundary => not.
#[test]
fn k4_containment_decides_and_crossing_the_boundary_does_not_attach() {
    let host = item(
        "a",
        2.0,
        4.0,
        vec![take(
            "t",
            geometry(0.0, 4.0, Some(10.0), None, false, false),
        )],
    );
    let inside = row(1, 3.0, 2.0);
    let outside = row(2, 5.0, 4.0);
    assert!(region_belongs_to(&inside, &host));
    assert!(!region_belongs_to(&outside, &host));
    let assembly = assemble(&[host], &[inside, outside]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.unbound, vec![1]);
}

/// K5: two items contain the same region => the one with the **smallest span** wins.
#[test]
fn k5_the_tightest_containing_item_wins() {
    let wide = item(
        "wide",
        0.0,
        10.0,
        vec![take(
            "t",
            geometry(0.0, 10.0, Some(20.0), None, false, false),
        )],
    );
    let tight = item(
        "tight",
        2.0,
        3.0,
        vec![take(
            "t",
            geometry(0.0, 3.0, Some(20.0), None, false, false),
        )],
    );
    let assembly = assemble(&[wide, tight], &[row(7, 2.5, 2.0)]);
    assert_eq!(assembly.clips.len(), 2);
    assert_eq!(assembly.spans["ara-item-tight"], vec![0]);
    assert!(!assembly.spans.contains_key("ara-item-wide"));
}

/// K6: two items with identical span and start => **ambiguous**, not attached. A wrong guess
/// would write back to another item (moves, splits, fades, volume overwritten with no error).
#[test]
fn k6_identical_candidates_are_ambiguous_and_stay_unbound() {
    let a = item(
        "a",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    let b = item(
        "b",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    let assembly = assemble(&[a, b], &[row(1, 0.0, 4.0)]);
    assert_eq!(assembly.clips.len(), 2);
    assert_eq!(assembly.unbound, vec![0]);
    assert!(assembly.spans.is_empty());
}

/// K7: a region outside every item goes to `unbound` and **produces no clip**.
#[test]
fn k7_a_region_outside_every_item_produces_no_clip() {
    let host = item(
        "a",
        0.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let assembly = assemble(&[host], &[row(1, 100.0, 1.0)]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.unbound, vec![0]);
    assert!(assembly.spans.is_empty());
}

/// K8: the source window of forward / reversed / looped takes equals [TakeGeometry]'s.
#[test]
fn k8_the_source_window_comes_from_the_shared_geometry_solver() {
    for (reversed, looped, soffs) in [
        (false, false, 0.5),
        (true, false, 0.75),
        (false, true, 0.5),
        (true, true, 0.75),
    ] {
        let host = item(
            "a",
            0.0,
            1.0,
            vec![take(
                "t",
                geometry(soffs, 1.0, Some(2.0), None, reversed, looped),
            )],
        );
        let expected = host.takes[0].geometry.forward_source_window().unwrap();
        let assembly = assemble(&[host], &[]);
        let clip = &assembly.clips[0];
        assert!(
            (clip.source_start_sec - expected.start()).abs() < 1e-9,
            "reversed={reversed} looped={looped}: start {} vs {}",
            clip.source_start_sec,
            expected.start()
        );
        assert!(
            (clip.source_end_sec - expected.end()).abs() < 1e-9,
            "reversed={reversed} looped={looped}: end {} vs {}",
            clip.source_end_sec,
            expected.end()
        );
    }
}

/// K9: with a SECTION the period is the section length; without it, the whole source length.
#[test]
fn k9_the_loop_period_prefers_the_section_length() {
    let section = SourceSection {
        start_sec: 1.0,
        length_sec: Some(2.5),
    };
    let mut with_section = item(
        "s",
        0.0,
        7.0,
        vec![take(
            "t",
            geometry(0.0, 7.0, Some(9.0), Some(section), false, true),
        )],
    );
    with_section.loop_source = true;
    let mut without = item(
        "p",
        0.0,
        7.0,
        vec![take("t", geometry(0.0, 7.0, Some(9.0), None, false, true))],
    );
    without.loop_source = true;
    let assembly = assemble(&[with_section, without], &[]);
    assert_eq!(assembly.clips[0].loop_period_sec, Some(2.5));
    assert_eq!(assembly.clips[1].loop_period_sec, Some(9.0));
}

/// K11: an item without any region still produces one clip (no audio).
#[test]
fn k11_an_item_without_any_region_still_presents_one_clip() {
    let host = item(
        "silent",
        4.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let assembly = assemble(&[host], &[]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.clips[0].start_sec, 4.0);
    assert!(
        assembly.clips[0].source_path.is_none(),
        "没有 region ⇒ 没有 ARA 源身份（音频仍在授权路径之外）"
    );
}

/// K12: project length = max(item.start + item.length), independent of regions.
#[test]
fn k12_project_length_follows_the_items() {
    // Both items share one track (track placeholders are covered by
    // `every_clip_lands_on_an_existing_track`).
    let mut a = item(
        "a",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    a.track_id = "track-a".into();
    let mut b = item(
        "b",
        10.0,
        5.0,
        vec![take("t", geometry(0.0, 5.0, Some(9.0), None, false, false))],
    );
    b.track_id = "track-a".into();
    let assembly = assemble(&[a, b], &[row(1, 0.0, 1.0)]);
    let timeline = assembly.timeline(&[track("track-a")], 120.0);
    assert_eq!(timeline.project_sec, 15.0);
    assert_eq!(timeline.bpm, 120.0);
    assert_eq!(timeline.tracks.len(), 1);
    assert_eq!(timeline.clips.len(), 2);
}

/// K13: spans are ascending by region start and cover every attached row.
#[test]
fn k13_spans_are_sorted_by_region_start() {
    let host = item(
        "a",
        0.0,
        9.0,
        vec![take("t", geometry(0.0, 9.0, Some(3.0), None, false, true))],
    );
    let rows = vec![row(3, 6.0, 3.0), row(1, 0.0, 3.0), row(2, 3.0, 3.0)];
    let assembly = assemble(&[host], &rows);
    assert_eq!(assembly.spans["ara-item-a"], vec![1, 2, 0]);
}

/// K14: assembling the same input twice gives identical clip ids and order.
#[test]
fn k14_assembling_twice_is_bit_identical() {
    let items = vec![
        item(
            "a",
            0.0,
            4.0,
            vec![take(
                "t1",
                geometry(0.0, 4.0, Some(9.0), None, false, false),
            )],
        ),
        item(
            "b",
            4.0,
            4.0,
            vec![take("t2", geometry(1.0, 4.0, Some(9.0), None, false, true))],
        ),
    ];
    let rows = vec![row(1, 0.0, 4.0), row(2, 4.0, 4.0)];
    let first = assemble(&items, &rows);
    let second = assemble(&items, &rows);
    let ids = |a: &Assembly| a.clips.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&first), ids(&second));
    assert_eq!(first.spans, second.spans);
    assert_eq!(first.clips[0].start_sec, second.clips[0].start_sec);
}

/// K17: the result does not depend on input order. K14 pins idempotence; this pins that a
/// reordered input still gives the same result (the host guarantees no delivery order, and
/// assembly has first-come choices that must not treat iteration order as priority).
#[test]
fn k17_the_result_does_not_depend_on_input_order() {
    let items = vec![
        item(
            "a",
            0.0,
            4.0,
            vec![take(
                "t1",
                geometry(0.0, 4.0, Some(9.0), None, false, false),
            )],
        ),
        item(
            "b",
            4.0,
            4.0,
            vec![take("t2", geometry(1.0, 4.0, Some(9.0), None, false, true))],
        ),
        item(
            "c",
            8.0,
            4.0,
            vec![take(
                "t3",
                geometry(0.0, 4.0, Some(9.0), None, false, false),
            )],
        ),
    ];
    let rows = vec![row(1, 0.0, 4.0), row(2, 4.0, 4.0), row(3, 8.0, 4.0)];
    let readout = |assembly: &Assembly| {
        let mut rows = assembly
            .clips
            .iter()
            .map(|clip| {
                format!(
                    "{}|{:.6}|{:.6}|{:.6}|{:?}",
                    clip.id,
                    clip.start_sec,
                    clip.length_sec,
                    clip.source_start_sec,
                    clip.loop_period_sec,
                )
            })
            .collect::<Vec<_>>();
        rows.sort();
        rows
    };
    let expected = readout(&assemble(&items, &rows));
    assert_eq!(expected.len(), 3, "夹具必须先真的装配出三条 clip");

    let reversed_items: Vec<_> = items.iter().rev().cloned().collect();
    let reversed_rows: Vec<_> = rows.iter().rev().cloned().collect();
    assert_eq!(
        readout(&assemble(&reversed_items, &reversed_rows)),
        expected,
        "输入顺序不得改变装配结果"
    );

    let rotated_items = vec![items[1].clone(), items[2].clone(), items[0].clone()];
    let rotated_rows = vec![rows[2].clone(), rows[0].clone(), rows[1].clone()];
    assert_eq!(
        readout(&assemble(&rotated_items, &rotated_rows)),
        expected,
        "items 与 regions 的相对顺序错开时结果也必须相同"
    );
}

/// K15: unknown source length => `loop_period` is None and the assembly **reports** it. With
/// an unknown period the kernel wraps at the clip length (no looping, silent second half),
/// indistinguishable from "host gave no audio", so it must be observable.
#[test]
fn k15_an_unknown_loop_period_is_reported_not_guessed() {
    let mut host = item(
        "a",
        0.0,
        9.0,
        vec![take("t", geometry(0.0, 9.0, None, None, false, true))],
    );
    host.loop_source = true;
    let assembly = assemble(&[host], &[]);
    assert_eq!(assembly.clips[0].loop_period_sec, None);
    assert_eq!(assembly.unknown_loop_period, vec!["ara-item-a".to_string()]);
}

/// K16: `unbound` indices match the rows that matched nothing.
#[test]
fn k16_unbound_indices_point_at_the_rows_that_matched_nothing() {
    let host = item(
        "a",
        0.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let rows = vec![row(1, 0.0, 1.0), row(2, 50.0, 1.0), row(3, 1.0, 1.0)];
    let assembly = assemble(&[host], &rows);
    assert_eq!(assembly.unbound, vec![1]);
    assert_eq!(assembly.spans["ara-item-a"], vec![0, 2]);
}

/// An item reporting no take must still assemble (no index panic when taking the active one).
#[test]
fn an_item_without_takes_still_assembles() {
    let mut host = item("a", 0.0, 1.0, vec![]);
    host.name = String::new();
    let assembly = assemble(&[host], &[]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.clips[0].id, "ara-item-a");
    // `normalize_takes()` adds a take for a flat clip without one, so assert "no host take
    // identity", not "empty take list".
    assert!(assembly.clips[0].source_path.is_none());
    assert_eq!(assembly.clips[0].name, "ara-item-a");
}

/// An item that finds no region this round (inputs from different generations) must **keep**
/// the previous round's source while geometry still comes from the item (regression: "drag an
/// item and the waveform and pitch line vanish").
#[test]
fn a_bound_clip_never_loses_its_source_to_a_race() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    assert_eq!(previous[0].source_path.as_deref(), Some("source-7"));
    // This round: the item moved to 5.0 while the region stayed at 1.0 => no attach => the
    // assembled clip has no source.
    let mut moved = host.clone();
    moved.start_sec = 5.0;
    let mut clips = assemble(std::slice::from_ref(&moved), &[row(7, 1.0, 2.0)]).clips;
    assert!(clips[0].source_path.is_none(), "先确认这一轮真的丢了源");
    let live: BTreeSet<String> = ["source-7".to_string()].into_iter().collect();
    assert_eq!(inherit_media(&mut clips, &previous, &live), 1);
    assert_eq!(clips[0].source_path.as_deref(), Some("source-7"));
    assert_eq!(clips[0].start_sec, 5.0);
    assert_eq!(clips[0].length_sec, 2.0);
    assert_eq!(
        clips[0].active_take().source_path.as_deref(),
        Some("source-7")
    );
}

/// A source that left the document is not lent (it would reattach an invalid sample).
#[test]
fn a_source_that_left_the_document_is_not_inherited() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    let mut moved = host.clone();
    moved.start_sec = 5.0;
    let mut clips = assemble(std::slice::from_ref(&moved), &[]).clips;
    assert_eq!(inherit_media(&mut clips, &previous, &BTreeSet::new()), 0);
    assert!(clips[0].source_path.is_none());
}

/// A switched active take must not inherit (that is `take_switched`, to be reported).
#[test]
fn a_switched_take_never_inherits_the_previous_sampling() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take(
            "t1",
            geometry(0.0, 2.0, Some(9.0), None, false, false),
        )],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    let mut switched = host.clone();
    switched.start_sec = 5.0;
    switched.takes = vec![take(
        "t2",
        geometry(0.0, 2.0, Some(9.0), None, false, false),
    )];
    let mut clips = assemble(std::slice::from_ref(&switched), &[]).clips;
    let live: BTreeSet<String> = ["source-7".to_string()].into_iter().collect();
    assert_eq!(inherit_media(&mut clips, &previous, &live), 0);
    assert!(clips[0].source_path.is_none());
}

/// Invariant: an assembly publish never zeroes an already published fade ("assembly is not
/// the authority of fades"; see `inherit_presentation` in the docs page).
#[test]
fn an_assembly_publish_never_zeros_a_fade() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let mut previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    previous[0].fade_in_sec = 0.25;
    previous[0].auto_fade_out_sec = 0.5;
    previous[0].fade_in_shape = 3.0;
    previous[0].fade_in_dir = -0.4;
    previous[0].fade_in_s = 0.7;
    previous[0].snap_offset_sec = 0.125;
    let mut moved = host.clone();
    moved.start_sec = 1.5;
    let mut clips = assemble(std::slice::from_ref(&moved), &[row(7, 1.5, 2.0)]).clips;
    assert_eq!(clips[0].fade_in_sec, 0.0, "先确认装配这一轮真的给的是 0");
    assert_eq!(inherit_presentation(&mut clips, &previous), 1);
    assert_eq!(clips[0].fade_in_sec, 0.25);
    assert_eq!(clips[0].auto_fade_out_sec, 0.5);
    assert_eq!(clips[0].fade_in_shape, 3.0);
    assert_eq!(clips[0].fade_in_dir, -0.4);
    assert_eq!(clips[0].fade_in_s, 0.7);
    assert_eq!(clips[0].start_sec, 1.5);
}

/// Invariant: the snap offset follows the same discipline as fades (same loss mechanism, but
/// a different symptom: the snap point jumps back to the clip start).
#[test]
fn the_snap_offset_survives_the_same_rebuild() {
    let host = item(
        "a",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    let mut previous = assemble(std::slice::from_ref(&host), &[row(1, 0.0, 4.0)]).clips;
    previous[0].snap_offset_sec = 0.75;
    let mut clips = assemble(std::slice::from_ref(&host), &[row(1, 0.0, 4.0)]).clips;
    assert_eq!(clips[0].snap_offset_sec, 0.0);
    assert_eq!(inherit_presentation(&mut clips, &previous), 1);
    assert_eq!(clips[0].snap_offset_sec, 0.75);
}

/// No clip in the previous round (new paste / split) => nothing is lent, and no panic.
#[test]
fn a_clip_with_no_published_history_inherits_nothing() {
    let host = item(
        "a",
        0.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let mut clips = assemble(std::slice::from_ref(&host), &[row(1, 0.0, 2.0)]).clips;
    clips[0].fade_in_sec = 0.3;
    assert_eq!(inherit_presentation(&mut clips, &[]), 0);
    assert_eq!(clips[0].fade_in_sec, 0.3, "没有上一轮就原样保留装配产物");
}
/// A source already assembled this round is never overwritten (the assembled source wins).
#[test]
fn an_assembled_source_is_never_overwritten() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    let mut clips = assemble(std::slice::from_ref(&host), &[row(9, 1.0, 2.0)]).clips;
    assert_eq!(clips[0].source_path.as_deref(), Some("source-9"));
    let live: BTreeSet<String> = ["source-7".to_string()].into_iter().collect();
    assert_eq!(inherit_media(&mut clips, &previous, &live), 0);
    assert_eq!(clips[0].source_path.as_deref(), Some("source-9"));
}
