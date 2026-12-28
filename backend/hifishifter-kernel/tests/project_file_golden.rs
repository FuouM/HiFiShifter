//! Characterization of the project-file contract: what each on-disk version opens to.
//!
//! Every fixture under `tests/fixtures/projects/*.json` is opened the way
//! `open_project` does it (`load_project_file`, then `finalize_timeline_for_session`
//! with the file's version), in both wire formats. The result is pinned in
//! `<fixture>.opened.json`: the persisted fields plus the clip projection fields that
//! serde skips. `<fixture>.resaved.json` pins the session after one save and reopen;
//! its diff against `.opened.json` is what saving changes. Regenerate after an
//! intended change with
//! `HFS_UPDATE_PROJECT_GOLDENS=1 cargo test -p hifishifter-kernel --test project_file_golden`
//! and review the diff: it is the user-visible effect on old projects.

use hifishifter_kernel::project::{
    finalize_timeline_for_session, load_project_file, prepare_timeline_for_project_save,
    serialize_project_file_for_path, ProjectFile, CURRENT_PROJECT_FILE_VERSION,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const FIXTURES: [&str; 5] = [
    "v3-flat",
    "v4-midi-legacy",
    "v5-takes",
    "v7-takes",
    "v8-current",
];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/projects")
}

fn fixture_value(name: &str) -> Value {
    let path = fixtures_dir().join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap())
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The project path a fixture is opened from. Media paths resolve relative to it;
/// no fixture media exists, so every source is reported missing.
fn project_path(name: &str, extension: &str) -> PathBuf {
    fixtures_dir().join(format!("{name}.{extension}"))
}

/// Pre-v4 clips take the "loop new clips" setting at open time. Pin it so the
/// snapshot does not depend on whichever test ran first.
fn pin_process_settings() {
    hifishifter_kernel::config::set_loop_new_clips_default(true);
}

/// What `open_project` hands to the session: the loaded file with a finalized timeline.
fn open(bytes: &[u8], path: &Path) -> (ProjectFile, Vec<String>) {
    let mut pf = load_project_file(bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (timeline, missing) = finalize_timeline_for_session(pf.timeline, path, pf.version);
    pf.timeline = timeline;
    (pf, missing)
}

/// Persisted fields, plus the clip fields that serde skips (the active take's projection).
fn snapshot(pf: &ProjectFile, missing: &[String]) -> Value {
    let projections: Vec<Value> = pf
        .timeline
        .clips
        .iter()
        .map(|clip| {
            json!({
                "id": clip.id,
                "source_path": clip.source_path(),
                "source_path_relative": clip.source_path_relative(),
                "duration_sec": clip.duration_sec(),
                "duration_frames": clip.duration_frames(),
                "source_sample_rate": clip.source_sample_rate(),
                "source_file_fingerprint": clip.source_file_fingerprint(),
                "gain": clip.gain(),
                "muted": clip.muted,
                "source_start_sec": clip.source_start_sec(),
                "source_end_sec": clip.source_end_sec(),
                "playback_rate": clip.playback_rate(),
                "reversed": clip.reversed(),
                "channel_mode": clip.channel_mode(),
                "source_channels": clip.source_channels(),
                "loop_enabled": clip.loop_enabled(),
            })
        })
        .collect();
    let mut value = json!({
        "project": serde_json::to_value(pf).unwrap(),
        "clip_projections": projections,
        "missing_files": missing,
    });
    scrub_fixture_dir(&mut value);
    compact_runs(&mut value);
    value
}

/// Resolved media paths embed the checkout location; replace it with a placeholder.
fn scrub_fixture_dir(value: &mut Value) {
    let dir = fixtures_dir().to_string_lossy().replace('\\', "/");
    match value {
        Value::String(text) => {
            let normalized = text.replace('\\', "/");
            if normalized.contains(&dir) {
                *text = normalized.replace(&dir, "<fixtures>");
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_fixture_dir),
        Value::Object(map) => map.values_mut().for_each(scrub_fixture_dir),
        _ => {}
    }
}

/// Parameter curves cover the whole project (thousands of frames): number arrays over 64 long
/// are pinned as `{"runs": [[count, value], ...]}`.
fn compact_runs(value: &mut Value) {
    match value {
        Value::Array(items) if items.len() > 64 && items.iter().all(Value::is_f64) => {
            let mut runs: Vec<(usize, Value)> = Vec::new();
            for item in items.drain(..) {
                match runs.last_mut() {
                    Some((count, last)) if *last == item => *count += 1,
                    _ => runs.push((1, item)),
                }
            }
            *value = json!({ "runs": runs });
        }
        Value::Array(items) => items.iter_mut().for_each(compact_runs),
        Value::Object(map) => map.values_mut().for_each(compact_runs),
        _ => {}
    }
}

/// Saves the way `build_project_file` does (save preparation, current version stamp),
/// then opens the bytes again.
fn save_and_reopen(pf: &ProjectFile, extension: &str) -> (ProjectFile, Vec<String>) {
    let path = project_path(&pf.name, extension);
    let mut saved = pf.clone();
    saved.version = CURRENT_PROJECT_FILE_VERSION;
    saved.timeline = prepare_timeline_for_project_save(pf.timeline.clone(), &path);
    let bytes = serialize_project_file_for_path(&saved, &path).unwrap();
    open(&bytes, &path)
}

fn assert_or_write_golden(file_name: &str, actual: &Value) {
    let path = fixtures_dir().join(file_name);
    let rendered = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    if std::env::var("HFS_UPDATE_PROJECT_GOLDENS").as_deref() == Ok("1") {
        std::fs::write(&path, &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "missing golden {}: {e}. Regenerate with HFS_UPDATE_PROJECT_GOLDENS=1 \
             cargo test -p hifishifter-kernel --test project_file_golden",
            path.display()
        )
    });
    assert_eq!(
        on_disk.replace("\r\n", "\n"),
        rendered,
        "the session no longer matches {}. If intended, regenerate with \
         HFS_UPDATE_PROJECT_GOLDENS=1 and review the diff",
        path.display()
    );
}

/// Every version opens to its pinned session state, identically from JSON and MessagePack.
#[test]
fn every_fixture_opens_to_its_golden() {
    pin_process_settings();
    for name in FIXTURES {
        let value = fixture_value(name);
        let json_bytes = serde_json::to_vec(&value).unwrap();
        let msgpack_bytes = rmp_serde::to_vec_named(&value).unwrap();
        let (json_pf, json_missing) = open(&json_bytes, &project_path(name, "json"));
        let (msgpack_pf, msgpack_missing) = open(&msgpack_bytes, &project_path(name, "hfs"));
        let from_json = snapshot(&json_pf, &json_missing);
        let from_msgpack = snapshot(&msgpack_pf, &msgpack_missing);
        assert_eq!(
            from_json, from_msgpack,
            "{name}: the wire format must not change what a project opens to"
        );
        assert_or_write_golden(&format!("{name}.opened.json"), &from_json);
    }
}

/// One save and reopen of each fixture lands on its pinned session, from either format.
#[test]
fn a_saved_project_reopens_to_its_golden() {
    pin_process_settings();
    for name in FIXTURES {
        let bytes = serde_json::to_vec(&fixture_value(name)).unwrap();
        let (opened, _) = open(&bytes, &project_path(name, "hfs"));
        let (from_hfs, hfs_missing) = save_and_reopen(&opened, "hfs");
        let (from_json, json_missing) = save_and_reopen(&opened, "json");
        let resaved = snapshot(&from_hfs, &hfs_missing);
        assert_eq!(
            snapshot(&from_json, &json_missing),
            resaved,
            "{name}: the save format must not change what the project reopens to"
        );
        assert_or_write_golden(&format!("{name}.resaved.json"), &resaved);
    }
}

/// After the first save, save and reopen is a fixed point: nothing drifts per save.
#[test]
fn saving_a_saved_project_again_changes_nothing() {
    pin_process_settings();
    for name in FIXTURES {
        let bytes = serde_json::to_vec(&fixture_value(name)).unwrap();
        let (opened, _) = open(&bytes, &project_path(name, "hfs"));
        let (once, once_missing) = save_and_reopen(&opened, "hfs");
        let (twice, twice_missing) = save_and_reopen(&once, "hfs");
        assert_eq!(
            snapshot(&twice, &twice_missing),
            snapshot(&once, &once_missing),
            "{name}: a second save and reopen changed the session"
        );
    }
}

/// The -UNDO restore path finalizes timelines that were already finalized, with the
/// project's version. Doing so must be a no-op.
#[test]
fn finalizing_an_opened_timeline_again_changes_nothing() {
    pin_process_settings();
    for name in FIXTURES {
        let path = project_path(name, "hfs");
        let bytes = serde_json::to_vec(&fixture_value(name)).unwrap();
        let (opened, missing) = open(&bytes, &path);
        let (timeline, missing_again) =
            finalize_timeline_for_session(opened.timeline.clone(), &path, opened.version);
        let mut refinalized = opened.clone();
        refinalized.timeline = timeline;
        assert_eq!(
            snapshot(&refinalized, &missing_again),
            snapshot(&opened, &missing),
            "{name}: a second finalize must not migrate again"
        );
    }
}

/// Projects saved by the TypeScript port (`frontend/src/tsBackend`, see
/// docs/plans/2026-12-20-ts-port.md) open in the kernel exactly like the kernel's own saves.
/// `fixtures/ts-port/ts-saved-projects.json` holds the `.hfs` bytes the TS port writes for
/// each fixture after one open (written by `projectFile.golden.test.ts` with
/// `HFS_UPDATE_TS_PORT_FIXTURES=1`); each must reopen to `<fixture>.resaved.json`.
/// The folder the TS test pretends the fixtures live in (`DIR` in projectFile.golden.test.ts).
const TS_PORT_FIXTURE_DIR: &str = "/hfs/fixtures/projects";

#[test]
fn projects_saved_by_the_ts_port_reopen_to_the_resaved_golden() {
    use base64::Engine as _;
    pin_process_settings();
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ts-port/ts-saved-projects.json");
    let saved: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved.len(), FIXTURES.len(), "one TS save per fixture");
    for name in FIXTURES {
        let b64 = saved[name].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let (pf, missing) = open(&bytes, &project_path(name, "hfs"));
        // The TS test saves from a pretend folder; media paths it stored absolute embed it.
        let rendered = format!(
            "{}\n",
            serde_json::to_string_pretty(&snapshot(&pf, &missing)).unwrap()
        )
        .replace(TS_PORT_FIXTURE_DIR, "<fixtures>");
        let golden =
            std::fs::read_to_string(fixtures_dir().join(format!("{name}.resaved.json"))).unwrap();
        assert_eq!(
            golden.replace("\r\n", "\n"),
            rendered,
            "{name}: the kernel reads the TS port's save differently from its own"
        );
    }
}
