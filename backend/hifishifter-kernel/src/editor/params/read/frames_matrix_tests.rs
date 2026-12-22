//! Characterization: `get_param_frames` answers the same data for every `stride`,
//! `with_sentinel` and `binary` combination (binary only changes the transport).
use super::*;
use crate::state::{HistoryOp, TimelineState};
use base64::Engine as _;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

struct Host {
    timeline: Mutex<TimelineState>,
    dirty: AtomicBool,
}

impl ParamHost for Host {
    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, _timeline: &TimelineState, _operation: HistoryOp) {}
    fn mark_dirty(&self) {
        self.dirty.store(true, std::sync::atomic::Ordering::Release);
    }
    fn publish_timeline(&self, _timeline: TimelineState) {}
}

const LEN: usize = 40;

fn host() -> Host {
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [{
            "id": "track",
            "name": "matrix",
            "order": 0,
            "pitch_analysis_algo": "none",
            "compose_enabled": true
        }],
        "clips": [],
        "bpm": 120,
        "project_sec": 8
    }))
    .unwrap();
    let host = Host {
        timeline: Mutex::new(timeline),
        dirty: AtomicBool::new(false),
    };
    {
        let mut tl = host.timeline.lock().unwrap();
        tl.ensure_params_for_root("track");
        let entry = tl.params_by_root_track.get_mut("track").unwrap();
        entry.pitch_orig = (0..LEN).map(|i| 1.0 + i as f32).collect();
        // Zero frames are "unset" and fall back to orig.
        entry.pitch_edit = (0..LEN)
            .map(|i| if i % 3 == 0 { 0.0 } else { 100.0 + i as f32 })
            .collect();
        entry.tension_edit = (0..LEN).map(|i| (i % 4) as f32 * 0.25).collect();
        // dyn: -1 is the "follow original" sentinel.
        entry.extra_curves.insert(
            "dyn".to_owned(),
            (0..LEN)
                .map(|i| {
                    if i % 2 == 0 {
                        -1.0
                    } else {
                        0.5 + (i % 5) as f32 * 0.1
                    }
                })
                .collect(),
        );
        entry.extra_curves.insert(
            "volume".to_owned(),
            (0..LEN).map(|i| 0.1 * (i % 7) as f32).collect(),
        );
    }
    host
}

struct Frames {
    orig: Vec<f32>,
    edit: Vec<f32>,
    edited: Vec<bool>,
}

/// Decodes the PFB2 blob: `"PFB2" count flags reserved [orig][edit][edited u8]`.
fn decode_pfb2(blob: &str) -> Frames {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(blob)
        .unwrap();
    assert_eq!(&bytes[..4], b"PFB2");
    let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert_eq!(bytes.len(), 16 + count * 9);
    let floats = |from: usize| -> Vec<f32> {
        (0..count)
            .map(|i| {
                let at = from + i * 4;
                f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
            })
            .collect()
    };
    Frames {
        orig: floats(16),
        edit: floats(16 + count * 4),
        edited: bytes[16 + count * 8..].iter().map(|b| *b != 0).collect(),
    }
}

fn read(
    host: &Host,
    param: &str,
    start: u32,
    count: u32,
    stride: Option<u32>,
    binary: bool,
    sentinel: bool,
) -> (Frames, Option<Vec<bool>>, serde_json::Value) {
    let payload = get_param_frames(
        host,
        "track".to_string(),
        param.to_string(),
        start,
        count,
        stride,
        Some(binary),
        Some(sentinel),
    );
    assert!(payload.ok);
    let sentinel_bits = payload.edit_sentinel.clone();
    let mut meta = serde_json::to_value(&payload).unwrap();
    let object = meta.as_object_mut().unwrap();
    for key in ["orig", "edit", "edited", "binary", "edit_sentinel"] {
        object.remove(key);
    }
    let frames = if binary {
        assert!(payload.orig.is_empty() && payload.edit.is_empty() && payload.edited.is_empty());
        decode_pfb2(payload.binary.as_deref().expect("binary blob"))
    } else {
        assert!(payload.binary.is_none());
        Frames {
            orig: payload.orig,
            edit: payload.edit,
            edited: payload.edited,
        }
    };
    (frames, sentinel_bits, meta)
}

#[test]
fn pitch_values_match_the_fixture_exactly() {
    let host = host();
    let (frames, sentinel, _) = read(&host, "pitch", 0, 6, None, false, false);
    assert_eq!(frames.orig, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    // Frames 0 and 3 are unset (0) and fall back to orig.
    assert_eq!(frames.edit, vec![1.0, 101.0, 102.0, 4.0, 104.0, 105.0]);
    assert_eq!(
        frames.edited,
        vec![false, true, true, false, true, true],
        "edited judges the raw 0 sentinel"
    );
    assert_eq!(sentinel, None);
}

#[test]
fn every_stride_sentinel_and_binary_combination_answers_the_same_frames() {
    let host = host();
    for param in ["pitch", "tension", "dyn", "volume"] {
        // Warm-up: the first pitch/dyn read may schedule analysis and update ledger state.
        read(&host, param, 0, LEN as u32, None, false, false);
        let (base, _, base_meta) = read(&host, param, 0, LEN as u32, None, false, false);
        assert_eq!(base.orig.len(), LEN, "{param}");
        for stride in [None, Some(0), Some(1), Some(2), Some(3), Some(7)] {
            let step = stride.unwrap_or(1).max(1) as usize;
            let count = LEN.div_ceil(step) as u32;
            let mut reference: Option<(Frames, Option<Vec<bool>>)> = None;
            for binary in [false, true] {
                for sentinel in [false, true] {
                    let (frames, bits, meta) =
                        read(&host, param, 0, count, stride, binary, sentinel);
                    let ctx =
                        format!("{param} stride={stride:?} binary={binary} sentinel={sentinel}");
                    assert_eq!(meta, base_meta, "metadata drifted: {ctx}");
                    // Stride k is every k-th frame of stride 1.
                    let pick = |v: &[f32]| v.iter().step_by(step).copied().collect::<Vec<_>>();
                    assert_eq!(frames.orig, pick(&base.orig), "orig {ctx}");
                    assert_eq!(frames.edit, pick(&base.edit), "edit {ctx}");
                    assert_eq!(
                        frames.edited,
                        base.edited
                            .iter()
                            .step_by(step)
                            .copied()
                            .collect::<Vec<_>>(),
                        "edited {ctx}"
                    );
                    // The sentinel bitmap exists only for dyn with `with_sentinel`.
                    match (param, sentinel) {
                        ("dyn", true) => {
                            let bits = bits.clone().expect("dyn sentinel bitmap");
                            assert_eq!(bits.len(), frames.edit.len(), "{ctx}");
                            // Fixture: even frames are -1 (unset).
                            let expect: Vec<bool> = (0..bits.len())
                                .map(|i| (i * step).is_multiple_of(2))
                                .collect();
                            assert_eq!(bits, expect, "{ctx}");
                        }
                        _ => assert_eq!(bits, None, "{ctx}"),
                    }
                    // Within one stride the transport and flag must not change the data.
                    match &reference {
                        None => reference = Some((frames, bits)),
                        Some((first, _)) => {
                            assert_eq!(frames.orig, first.orig, "{ctx}");
                            assert_eq!(frames.edit, first.edit, "{ctx}");
                            assert_eq!(frames.edited, first.edited, "{ctx}");
                        }
                    }
                }
            }
        }
    }
}
