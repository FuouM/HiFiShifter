//! Helpers shared by the TS-port trace tests: the `v4-midi-legacy` seed, the id renaming,
//! the hashed state snapshot, the test-only `draw` op and the trace recorder. The TS side
//! mirrors them in `frontend/src/tsBackend/kernel/testing/parityTrace.ts`.
#![allow(dead_code)]

use hifishifter_kernel::project::{finalize_timeline_for_session, load_project_file};
use hifishifter_kernel::state::TimelineState;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;

/// The kernel's `tests/fixtures`, also when this module is included by another crate's tests
/// (the app crate's `project_fragment` trace).
pub fn fixtures_dir() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if manifest.ends_with("hifishifter-kernel") {
        manifest.join("tests/fixtures")
    } else {
        // A sibling crate (the app): no `..` in the path, or the paths the code under test
        // normalizes no longer start with it and escape the `<fixtures>` rename.
        manifest
            .parent()
            .unwrap()
            .join("hifishifter-kernel/tests/fixtures")
    }
}

pub fn seed() -> TimelineState {
    hifishifter_kernel::config::set_loop_new_clips_default(true);
    let path = fixtures_dir().join("projects/v4-midi-legacy.json");
    let bytes = std::fs::read(&path).unwrap();
    let pf = load_project_file(&bytes).unwrap();
    finalize_timeline_for_session(pf.timeline, &path, pf.version).0
}

// ── ids ─────────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct Names {
    to_name: HashMap<String, String>,
    to_id: HashMap<String, String>,
    counts: HashMap<String, usize>,
}

impl Names {
    /// `prefix_<32 hex>` and `prefix_<dashed UUID>` ids (the importers' clips and takes), and
    /// bare dashed UUIDs (clip groups, imported tracks).
    fn is_created(id: &str) -> Option<&str> {
        let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
        if is_dashed_uuid(id) {
            return Some("group");
        }
        let (prefix, rest) = id.split_once('_')?;
        ((rest.len() == 32 && hex(rest)) || is_dashed_uuid(rest)).then_some(prefix)
    }

    pub fn note(&mut self, id: &str) {
        let Some(prefix) = Self::is_created(id) else {
            return;
        };
        if self.to_name.contains_key(id) {
            return;
        }
        let n = self.counts.entry(prefix.to_string()).or_insert(0);
        *n += 1;
        let name = format!("{prefix}#{n}");
        self.to_name.insert(id.to_string(), name.clone());
        self.to_id.insert(name, id.to_string());
    }

    pub fn note_timeline(&mut self, tl: &TimelineState) {
        for track in &tl.tracks {
            self.note(&track.id);
        }
        for clip in &tl.clips {
            self.note(&clip.id);
            for take in &clip.takes {
                self.note(&take.id);
            }
            if let Some(group) = &clip.group_id {
                self.note(group);
            }
        }
        for point in tl.tempo_map.iter().flatten() {
            self.note(&point.id);
        }
    }

    pub fn name(&self, id: &str) -> String {
        if let Some(name) = self.to_name.get(id) {
            return name.clone();
        }
        // Ids derived from a created id, such as `clip_<hex>_take_1`.
        if let Some((prefix, _)) = id.split_once('_') {
            for len in [32, 36] {
                let head = prefix.len() + 1 + len;
                if id.len() > head && id.as_bytes()[head] == b'_' {
                    if let Some(name) = self.to_name.get(&id[..head]) {
                        return format!("{name}{}", &id[head..]);
                    }
                }
            }
        }
        id.to_string()
    }

    pub fn id(&self, name: &str) -> String {
        self.to_id
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }

    pub fn rename(&self, value: Value) -> Value {
        match value {
            Value::String(s) => {
                let dir = fixtures_dir().to_string_lossy().replace('\\', "/");
                let normalized = s.replace('\\', "/");
                if normalized.contains(&dir) {
                    Value::String(normalized.replace(&dir, "<fixtures>"))
                } else {
                    Value::String(self.name(&s))
                }
            }
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|v| self.rename(v)).collect())
            }
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(k, v)| (self.name(&k), self.rename(v)))
                    .collect::<Map<_, _>>(),
            ),
            other => other,
        }
    }
}

/// `8-4-4-4-12` hex digits.
pub fn is_dashed_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12])
        && parts
            .iter()
            .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
}

// ── snapshots ───────────────────────────────────────────────────────────────────────────

pub fn state_value(tl: &TimelineState) -> Value {
    let projections: Vec<Value> = tl
        .clips
        .iter()
        .map(|clip| {
            json!({
                "id": clip.id,
                "source_path": clip.source_path(),
                "duration_sec": clip.duration_sec(),
                "gain": clip.gain(),
                "muted": clip.muted,
                "source_start_sec": clip.source_start_sec(),
                "source_end_sec": clip.source_end_sec(),
                "playback_rate": clip.playback_rate(),
                "reversed": clip.reversed(),
                "channel_mode": clip.channel_mode(),
                "loop_enabled": clip.loop_enabled(),
                "midi_take": clip.midi_take(),
            })
        })
        .collect();
    json!({
        "timeline": serde_json::to_value(tl).unwrap(),
        "clip_projections": projections,
    })
}

/// Frames whose value differs from `pad`, as `first..last` runs.
pub fn runs(values: &[f32], pad: f32) -> String {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, v) in values.iter().enumerate() {
        let hit = *v != pad;
        match (start, hit) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                out.push(format!("{s}..{}", i - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push(format!("{s}..{}", values.len() - 1));
    }
    out.join(",")
}

/// Test-only: writes values into a root's curve (growing it with the curve's pad), as a
/// drawing stroke would leave them. `pitch_edit` marks the curve user-modified.
pub fn draw(tl: &mut TimelineState, root: &str, key: &str, first: usize, values: &[f32]) {
    let entry = tl.params_by_root_track.entry(root.to_string()).or_default();
    let (curve, pad) = match key {
        "pitch_edit" => {
            entry.pitch_edit_user_modified = true;
            (&mut entry.pitch_edit, 0.0)
        }
        "tension_edit" => (&mut entry.tension_edit, 0.0),
        other => {
            let param = other.strip_prefix("extra:").unwrap();
            let pad = match param {
                "volume" | "breath_gain" => 1.0,
                "dyn" => -1.0,
                _ => 0.0,
            };
            (
                entry.extra_curves.entry(param.to_string()).or_default(),
                pad,
            )
        }
    };
    if curve.len() < first + values.len() {
        curve.resize(first + values.len(), pad);
    }
    curve[first..first + values.len()].copy_from_slice(values);
}

/// Runs the script, records `{result, summary, state_blake3}` per step and compares the trace
/// with the fixture (or rewrites it when `HFS_UPDATE_TS_PORT_FIXTURES=1`).
pub fn check_trace(
    fixture: &str,
    script: Vec<Value>,
    mut tl: TimelineState,
    mut run: impl FnMut(&mut TimelineState, &Names, &Value) -> Value,
    summary: impl Fn(&TimelineState, &Names) -> Value,
) {
    let mut names = Names::default();
    names.note_timeline(&tl);
    let mut trace = Vec::new();
    let mut last_summary = Value::Null;
    for op in &script {
        let result = run(&mut tl, &names, op);
        names.note_timeline(&tl);
        let mut state = names.rename(state_value(&tl));
        // `disabled_group_ids` is a `HashSet`: hash it in name order, not iteration order.
        if let Some(Value::Array(ids)) = state.pointer_mut("/timeline/disabled_group_ids") {
            ids.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
        let text = serde_json::to_string(&state).unwrap();
        // Debug aid: `HFS_TS_PORT_DUMP=<dir>` writes every step's hashed state text.
        if let Ok(dir) = std::env::var("HFS_TS_PORT_DUMP") {
            let step = trace.len();
            std::fs::write(format!("{dir}/{fixture}.{step}.json"), &text).unwrap();
        }
        let summary = summary(&tl, &names);
        let shown = if summary == last_summary {
            Value::Null
        } else {
            summary.clone()
        };
        last_summary = summary;
        trace.push(json!({
            "result": names.rename(result),
            "summary": shown,
            "state_blake3": blake3::hash(text.as_bytes()).to_hex().to_string(),
        }));
    }
    check_fixture(fixture, &json!({ "script": script, "trace": trace }));
}

/// Compares `actual` with `tests/fixtures/ts-port/<fixture>`, or rewrites the file when
/// `HFS_UPDATE_TS_PORT_FIXTURES=1`.
pub fn check_fixture(fixture: &str, actual: &Value) {
    let rendered = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    let path = fixtures_dir().join("ts-port").join(fixture);
    if std::env::var("HFS_UPDATE_TS_PORT_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(&path, &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        on_disk.replace("\r\n", "\n"),
        rendered,
        "the {fixture} fixture changed; if intended, regenerate with HFS_UPDATE_TS_PORT_FIXTURES=1 \
         and run the TS parity test"
    );
}
