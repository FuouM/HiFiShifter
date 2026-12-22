//! Takes from media, dropped bytes and source files, replayed by the TypeScript port (stage
//! D2c-4): `add_clip_take_from_media`, `import_media_files_as_takes`, `import_audio_bytes`,
//! `replace_clip_source`, `check_source_files_changed` and `search_source_file_replacements`.
//!
//! Each op runs what the app command does (`src-tauri/src/commands/timeline.rs`) with the kernel
//! calls it makes; the parts that live only in the app (the take and clip construction of the
//! two take commands, `import_file_extension`, the candidate walk of the source search) are
//! copied here. The TS test (`frontend/src/tsBackend/session/mediaTakeCommands.parity.test.ts`)
//! replays the script through the session commands. The media are WAVs of
//! `fixtures/ts-port/channel/` plus small non-audio files, copied into
//! `fixtures/ts-port/media/files/` (ignored by git) with a fixed modification time.
//!
//! A dropped file lands under a random `import_<uuid>` name with a fresh modification time, so
//! the `bytes` op reports what it made and then takes the clip and the file away again.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_media_takes` from `backend/hifishifter-kernel`.

mod ts_port_support;

use base64::Engine;
use hifishifter_kernel::audio_utils::{compute_file_fingerprint, try_read_audio_header_only};
use hifishifter_kernel::channel_policy::{
    apply_resolution, precompute_decision, precompute_decisions_grouped, ScanRequest,
};
use hifishifter_kernel::config::ChannelImportPolicy;
use hifishifter_kernel::models::{
    PitchRange, SearchSourceFileMatchesPayload, SearchSourceFileMode,
    SourceFileMatchCandidatePayload,
};
use hifishifter_kernel::state::{new_id, Clip, ClipPolicy, ClipTake, TimelineState};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use ts_port_support::{check_trace, fixtures_dir, seed, Names};

/// The modification time every media file gets.
const MTIME_SEC: u64 = 1_700_000_000;
/// The import session id (the app's is a timestamp plus random hex).
const SESSION: &str = "session";

fn files_dir() -> PathBuf {
    fixtures_dir().join("ts-port/media/files")
}

/// `<media>` in the script is the files folder (padding around it kept).
fn path(v: &Value) -> Option<String> {
    let dir = files_dir().to_string_lossy().into_owned();
    Some(v.as_str()?.replace("<media>", &dir))
}

/// Paths of the files folder written back as `<media>/…` in a result.
fn unmedia(v: Value) -> Value {
    let dir = files_dir().to_string_lossy().into_owned();
    let text = serde_json::to_string(&v).unwrap().replace(&dir, "<media>");
    serde_json::from_str(&text).unwrap()
}

fn write_file(target: &Path, bytes: &[u8], mtime: u64) {
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, bytes).unwrap();
    let f = std::fs::File::options().write(true).open(target).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
        .unwrap();
}

fn channel_wav(name: &str) -> Vec<u8> {
    std::fs::read(fixtures_dir().join("ts-port/channel").join(name)).unwrap()
}

struct Env {
    channel: ChannelImportPolicy,
    clip: ClipPolicy,
    project_path: Option<String>,
    local_root: Option<String>,
}

/// The take of `add_clip_take_from_media` / `import_media_files_as_takes`.
fn media_take(path: &str, name: String, loop_enabled: bool, with_preview: bool) -> ClipTake {
    let info = try_read_audio_header_only(Path::new(path)).unwrap();
    ClipTake {
        content_id: None,
        content_identity: None,
        id: new_id("take"),
        name,
        gain: 1.0,
        source_path: Some(path.to_string()),
        source_path_relative: None,
        duration_sec: Some(info.duration_sec),
        duration_frames: Some(info.total_frames),
        source_sample_rate: Some(info.sample_rate),
        source_file_fingerprint: None,
        source_file_mtime: None,
        source_file_size: None,
        waveform_preview: with_preview.then(|| info.waveform_preview.clone()),
        pitch_range: Some(PitchRange {
            min: -24.0,
            max: 24.0,
        }),
        source_start_sec: 0.0,
        source_end_sec: info.duration_sec,
        playback_rate: 1.0,
        reversed: false,
        loop_enabled,
        channel_mode: 0,
        source_channels: (info.channels > 0).then_some(info.channels),
        channel_decision: None,
        midi_note_data: None,
        midi_fill_gaps: false,
        syllable_analysis: None,
        game_block_baseline: None,
        stretch_markers: Vec::new(),
        envelopes: None,
        midi_take: None,
    }
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Take".to_string())
}

/// `add_clip_take_from_media`.
fn take_media(tl: &mut TimelineState, env: &Env, clip_id: &str, op: &Value) -> Value {
    let source = path(&op["sourcePath"]).unwrap();
    let trimmed = source.trim().to_string();
    let info = if trimmed.is_empty() {
        None
    } else {
        try_read_audio_header_only(Path::new(&trimmed))
    };
    let decision = precompute_decision(
        Some(Path::new(&trimmed)),
        info.as_ref().map(|i| i.channels),
        None,
        &env.channel,
    );
    if !tl.clips.iter().any(|c| c.id == clip_id) {
        return json!({ "error": format!("clip not found: {clip_id}") });
    }
    if info.is_none() {
        return json!({ "error": format!("unreadable or unsupported media: {trimmed}") });
    }
    let name = op["name"]
        .as_str()
        .map(str::to_string)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| file_name(&trimmed));
    let mut take = media_take(&trimmed, name, env.clip.loop_new_clips, true);
    apply_resolution(&mut take, decision);
    let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
    clip.add_take(take);
    json!({ "takes": clip.takes.len() })
}

/// `import_media_files_as_takes`.
fn import_takes(tl: &mut TimelineState, env: &Env, names: &Names, op: &Value) -> Value {
    let mut takes = Vec::<ClipTake>::new();
    let mut missing: Vec<String> = Vec::new();
    for p in op["paths"].as_array().unwrap() {
        let trimmed = path(p).unwrap().trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let file_path = Path::new(&trimmed);
        if !file_path.exists() || try_read_audio_header_only(file_path).is_none() {
            missing.push(trimmed.clone());
            continue;
        }
        let take = media_take(
            &trimmed,
            file_name(&trimmed),
            env.clip.loop_new_clips,
            false,
        );
        takes.push(take);
    }
    if !takes.is_empty() {
        let requests: Vec<ScanRequest<'_>> = takes
            .iter()
            .map(|take| ScanRequest {
                source_path: take.source_path.as_deref().map(Path::new),
                source_channels: take.source_channels,
                region: None,
            })
            .collect();
        let decisions = precompute_decisions_grouped(&requests, &env.channel);
        for (take, decision) in takes.iter_mut().zip(decisions) {
            apply_resolution(take, decision);
        }
    }
    if takes.is_empty() {
        return unmedia(json!({ "error": "no readable media file for takes", "missing": missing }));
    }

    let track_id = op["trackId"].as_str().map(|n| names.id(n));
    let target_track_id = track_id
        .filter(|id| tl.tracks.iter().any(|t| t.id == *id))
        .or_else(|| tl.selected_track_id.clone())
        .or_else(|| tl.tracks.first().map(|t| t.id.clone()))
        .unwrap_or_else(|| tl.add_track(Some("Track".to_string()), None, None));
    let root = tl.resolve_root_track_id(&target_track_id);
    let start = op["startSec"].as_f64().unwrap_or(tl.playhead_sec).max(0.0);

    let length = takes
        .iter()
        .filter_map(|t| t.duration_sec)
        .fold(0.0f64, f64::max)
        .max(0.01);
    let active_take_id = Some(takes[0].id.clone());
    let clip_name = takes[0].name.clone();
    let clip_id = new_id("clip");
    let mut clip = {
        let mut clip = Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.id = clip_id.clone();
        clip.takes = takes;
        clip.active_take_id = active_take_id;
        clip.group_id = None;
        clip.track_id = target_track_id;
        clip.name = clip_name;
        clip.start_sec = start;
        clip.length_sec = length;
        clip.color = "#4fc3f7".to_string();
        clip.set_source_path(None);
        clip.set_source_path_relative(None);
        clip.set_duration_sec(None);
        clip.set_duration_frames(None);
        clip.set_source_sample_rate(None);
        clip.set_source_file_mtime(None);
        clip.set_source_file_size(None);
        clip.set_source_file_fingerprint(None);
        clip.set_waveform_preview(None);
        clip.set_pitch_range(None);
        clip.set_gain(1.0);
        clip.clip_gain = 1.0;
        clip.muted = false;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(length);
        clip.set_playback_rate(1.0);
        clip.clip_playback_rate = 1.0;
        clip.set_reversed(false);
        clip.set_channel_mode(0);
        clip.set_source_channels(None);
        clip.set_loop_enabled(env.clip.loop_new_clips);
        clip.snap_offset_sec = 0.0;
        clip.fade_in_sec = 0.0;
        clip.fade_out_sec = 0.0;
        clip.fade_in_shape = 1.0;
        clip.fade_out_shape = 1.0;
        clip.fade_in_dir = 0.0;
        clip.fade_out_dir = 0.0;
        clip.fade_in_s = 0.0;
        clip.fade_out_s = 0.0;
        clip.fade_in_curve = String::new();
        clip.fade_out_curve = String::new();
        clip.auto_fade_in_sec = 0.0;
        clip.auto_fade_out_sec = 0.0;
        clip.extra_curves = None;
        clip.extra_params = None;
        clip.formant_morph = None;
        clip.set_midi_note_data(None);
        clip.set_midi_fill_gaps(false);
        clip
    };
    clip.normalize_takes();
    TimelineState::populate_clip_file_metadata(&mut clip);
    tl.clips.push(clip);
    tl.ensure_project_end_sec(start + length);
    tl.selected_clip_id = Some(clip_id.clone());
    tl.playhead_sec = start;
    unmedia(json!({
        "clip": clip_id,
        "missing": if missing.is_empty() { Value::Null } else { json!(missing) },
        "pitch_root": root,
    }))
}

/// Extensions a dropped file may not keep (the app's `FORBIDDEN_IMPORT_EXTS`).
const FORBIDDEN_IMPORT_EXTS: &[&str] = &[
    "exe", "com", "scr", "pif", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf",
    "wsh", "msi", "msp", "lnk", "url", "reg", "hta", "cpl", "dll", "ocx", "sys", "jar", "sh",
    "command", "desktop", "app",
];

/// The app's `import_file_extension`.
fn import_file_extension(file_name: &str) -> String {
    let raw = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let cleaned: String = raw
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    if cleaned.is_empty() || FORBIDDEN_IMPORT_EXTS.contains(&cleaned.as_str()) {
        return "bin".to_string();
    }
    cleaned
}

const MAX_IMPORT_AUDIO_BASE64_LEN: usize = 1024 * 1024 * 1024 / 3 * 4 + 4;

/// `import_audio_bytes`; the made clip and its file are taken away again (random names).
fn import_bytes(tl: &mut TimelineState, env: &Env, names: &Names, op: &Value) -> Value {
    let error = |m: String| json!({ "error": m });
    let file_name = op["fileName"].as_str().unwrap();
    let data = match op["wav"].as_str() {
        Some(wav) => base64::engine::general_purpose::STANDARD.encode(channel_wav(wav)),
        None => op["data"].as_str().unwrap().to_string(),
    };
    if data.len() > MAX_IMPORT_AUDIO_BASE64_LEN {
        return error("import_audio_too_large".to_string());
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(data.as_bytes()) {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => return error("decoded audio payload is empty".to_string()),
        Err(e) => return error(format!("base64 decode failed: {e}")),
    };
    let ext = import_file_extension(file_name);
    let dir = hifishifter_kernel::media_paths::import_target_dir(
        env.project_path.as_deref().map(Path::new),
        env.local_root.as_deref().map(Path::new),
        SESSION,
    )
    .unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("import_{}.{}", uuid::Uuid::new_v4().simple(), ext));
    std::fs::write(&path, &bytes).unwrap();
    let Some(header) = try_read_audio_header_only(&path) else {
        let _ = std::fs::remove_file(&path);
        let message = format!(
            "media_has_no_audio_or_unsupported_codec: {}",
            path.display()
        );
        return strip_import_name(unmedia(error(message)), &path);
    };
    let decision = precompute_decision(Some(&path), Some(header.channels), None, &env.channel);
    let track_id = match op.get("trackId") {
        None => None,
        Some(Value::Null) => Some(tl.add_track(Some("Track".to_string()), None, None)),
        Some(v) => Some(names.id(v.as_str().unwrap())),
    };
    let clip_id = tl.import_audio_item(
        &path.display().to_string(),
        track_id,
        op["startSec"].as_f64(),
        decision,
        Some(file_name),
        env.clip,
    );
    let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
    let result = json!({
        "name": clip.name,
        "track": names.name(&clip.track_id),
        "start": clip.start_sec,
        "length": clip.length_sec,
        "duration": clip.duration_sec(),
        "channels": clip.source_channels(),
        "mode": clip.channel_mode(),
        "file": path.display().to_string(),
    });
    tl.clips.retain(|c| c.id != clip_id);
    if tl.selected_clip_id.as_deref() == Some(clip_id.as_str()) {
        tl.selected_clip_id = None;
    }
    std::fs::remove_file(&path).unwrap();
    strip_import_name(unmedia(result), &path)
}

/// `import_<32 hex>` in a result written as `import_*`.
fn strip_import_name(v: Value, path: &Path) -> Value {
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    let text = serde_json::to_string(&v)
        .unwrap()
        .replace(&stem, "import_*");
    serde_json::from_str(&text).unwrap()
}

/// The app's `search_source_file_replacements` (walk and sort copied from `commands/timeline.rs`).
fn search(tl: &TimelineState, names: &Names, op: &Value) -> Value {
    type Targets = HashMap<std::ffi::OsString, Vec<(String, Option<u64>)>>;
    let mode: SearchSourceFileMode = serde_json::from_value(op["mode"].clone()).unwrap();
    let ext_key = |p: &Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
    };
    let mut by_name: Targets = HashMap::new();
    let mut by_ext: HashMap<String, Vec<(String, Option<u64>)>> = HashMap::new();
    for clip in op["clips"].as_array().unwrap() {
        let clip_id = names.id(clip.as_str().unwrap());
        let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) else {
            continue;
        };
        let Some(source) = clip
            .source_path()
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        let source = Path::new(&source);
        if let Some(name) = source.file_name() {
            by_name
                .entry(name.to_os_string())
                .or_default()
                .push((clip_id.clone(), clip.source_file_fingerprint()));
        }
        if let Some(ext) = ext_key(source) {
            by_ext
                .entry(ext)
                .or_default()
                .push((clip_id.clone(), clip.source_file_fingerprint()));
        }
    }
    let mut matches: HashMap<String, Vec<SourceFileMatchCandidatePayload>> = by_name
        .values()
        .flatten()
        .chain(by_ext.values().flatten())
        .map(|(id, _)| (id.clone(), Vec::new()))
        .collect();
    fn walk(
        dir: &Path,
        by_name: &Targets,
        by_ext: &HashMap<String, Vec<(String, Option<u64>)>>,
        mode: SearchSourceFileMode,
        out: &mut HashMap<String, Vec<SourceFileMatchCandidatePayload>>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, by_name, by_ext, mode, out);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let targets = match mode {
                SearchSourceFileMode::ByFileName => {
                    match path.file_name().and_then(|n| by_name.get(n)) {
                        Some(t) => t,
                        None => continue,
                    }
                }
                SearchSourceFileMode::ByExtensionHash => {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase());
                    match ext.and_then(|e| by_ext.get(&e)) {
                        Some(t) => t,
                        None => continue,
                    }
                }
            };
            let actual = compute_file_fingerprint(&path);
            let candidate = path.display().to_string();
            for (clip_id, expected) in targets {
                let candidates = out.entry(clip_id.clone()).or_default();
                let exact_hash = matches!((expected, actual), (Some(e), Some(a)) if *e == a);
                if matches!(mode, SearchSourceFileMode::ByExtensionHash) && !exact_hash {
                    continue;
                }
                if candidates.len() >= 200 {
                    continue;
                }
                candidates.push(SourceFileMatchCandidatePayload {
                    path: candidate.clone(),
                    exact_hash,
                });
            }
        }
    }
    let folder = path(&op["folder"]).unwrap().trim().to_string();
    let root = Path::new(&folder);
    if root.is_dir() {
        walk(root, &by_name, &by_ext, mode, &mut matches);
    }
    for candidates in matches.values_mut() {
        candidates.sort_by(|l, r| {
            r.exact_hash
                .cmp(&l.exact_hash)
                .then_with(|| l.path.cmp(&r.path))
        });
    }
    unmedia(serde_json::to_value(SearchSourceFileMatchesPayload { matches }).unwrap())
}

fn run(tl: &mut TimelineState, names: &Names, env: &mut Env, op: &Value) -> Value {
    let id = |v: &Value| v.as_str().map(|s| names.id(s));
    match op["op"].as_str().unwrap() {
        "files" => {
            for (name, file) in op["files"].as_object().unwrap() {
                let bytes = match file["wav"].as_str() {
                    Some(wav) => channel_wav(wav),
                    None => file["text"].as_str().unwrap().as_bytes().to_vec(),
                };
                let mtime = file["mtime"].as_u64().unwrap_or(MTIME_SEC);
                write_file(&files_dir().join(name), &bytes, mtime);
            }
            Value::Null
        }
        "rm" => {
            std::fs::remove_file(path(&op["file"]).unwrap()).unwrap();
            Value::Null
        }
        "env" => {
            if let Some(mode) = op["channelMode"].as_str() {
                env.channel.mode = mode.to_string();
            }
            if let Some(v) = op["loopNewClips"].as_bool() {
                env.clip.loop_new_clips = v;
            }
            if op.get("projectPath").is_some() {
                env.project_path = path(&op["projectPath"]);
            }
            if op.get("localRoot").is_some() {
                env.local_root = path(&op["localRoot"]);
            }
            Value::Null
        }
        "ext" => json!(op["names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| import_file_extension(n.as_str().unwrap()))
            .collect::<Vec<_>>()),
        "take_media" => {
            let clip_id = id(&op["clip"]).unwrap();
            unmedia(take_media(tl, env, &clip_id, op))
        }
        "import_takes" => import_takes(tl, env, names, op),
        "bytes" => import_bytes(tl, env, names, op),
        "replace" => {
            let ids: Vec<String> = op["clips"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| names.id(c.as_str().unwrap()))
                .collect();
            let changed = tl.replace_clip_sources(
                &ids,
                &path(&op["path"]).unwrap(),
                op["same"].as_bool().unwrap_or(false),
            );
            json!({ "changed": changed })
        }
        "check" => {
            let payload = tl.check_source_files_changed();
            unmedia(serde_json::to_value(payload).unwrap())
        }
        "search" => search(tl, names, op),
        other => panic!("unknown op {other}"),
    }
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    let base = |p: &Option<String>| p.as_deref().map(file_name).unwrap_or_default();
    json!({
        "clips": tl.clips.iter().map(|c| format!(
            "{} on {} '{}' at {} len {} src={} dur={:?} ch={:?} mode={} loop={} takes=[{}]",
            n(&c.id), n(&c.track_id), c.name, c.start_sec, c.length_sec,
            base(c.source_path()), c.duration_sec(), c.source_channels(), c.channel_mode(),
            c.loop_enabled(),
            c.takes.iter().map(|t| format!("{}:{}:{:?}:{:?}:{:?}", t.name, base(&t.source_path),
                t.source_file_size, t.source_file_mtime, t.channel_mode))
                .collect::<Vec<_>>().join(", "),
        )).collect::<Vec<_>>(),
        "tracks": tl.tracks.len(),
        "selected": tl.selected_clip_id.as_deref().map(n),
        "playhead": tl.playhead_sec,
        "project_sec": tl.project_sec,
    })
}

fn script() -> Vec<Value> {
    vec![
        json!({"op": "files", "files": {
            "mono.wav": {"wav": "mono16.wav"}, "fake.wav": {"wav": "fake16.wav"},
            "true.wav": {"wav": "true16.wav"}, "ext.wav": {"wav": "ext24.wav"},
            "float.wav": {"wav": "truef32.wav"}, "junk.wav": {"text": "not a wave file"},
            "sub/fake.wav": {"wav": "fake16.wav"}, "sub/deep/fake.wav": {"text": "other"},
            "sub/renamed.WAV": {"wav": "true16.wav"}, "sub/notes.txt": {"text": "notes"},
        }}),
        json!({"op": "ext", "names": ["a.wav", "b.MP3", "noext", "c.exe", "d.Sh", "e.tar.gz",
            "f.w-a_v", "g.verylongextension", "h.", ".hidden", "i.ps1", "j.m4a"]}),
        // ── add_clip_take_from_media ──
        json!({"op": "take_media", "clip": "clip_ref", "sourcePath": "<media>/mono.wav"}),
        json!({"op": "take_media", "clip": "clip_ref", "sourcePath": " <media>/fake.wav ",
               "name": "Named"}),
        json!({"op": "take_media", "clip": "clip_bend", "sourcePath": "<media>/true.wav",
               "name": "  "}),
        json!({"op": "take_media", "clip": "no_such_clip", "sourcePath": "<media>/mono.wav"}),
        json!({"op": "take_media", "clip": "clip_ref", "sourcePath": "<media>/junk.wav"}),
        json!({"op": "take_media", "clip": "clip_ref", "sourcePath": "<media>/nope.wav"}),
        json!({"op": "take_media", "clip": "clip_ref", "sourcePath": "   "}),
        json!({"op": "env", "channelMode": "off", "loopNewClips": true}),
        json!({"op": "take_media", "clip": "clip_audio", "sourcePath": "<media>/fake.wav"}),
        json!({"op": "env", "channelMode": "smart", "loopNewClips": false}),
        // ── import_media_files_as_takes ──
        json!({"op": "import_takes", "paths": ["<media>/fake.wav", "<media>/ext.wav",
               "<media>/gone.wav", " ", "<media>/junk.wav"], "trackId": "track_vox",
               "startSec": 20.0}),
        json!({"op": "import_takes", "paths": ["<media>/float.wav"], "trackId": "no_track",
               "startSec": -2.0}),
        json!({"op": "import_takes", "paths": ["<media>/mono.wav", "<media>/mono.wav"]}),
        json!({"op": "import_takes", "paths": ["<media>/gone.wav", "<media>/junk.wav"]}),
        json!({"op": "import_takes", "paths": []}),
        json!({"op": "env", "loopNewClips": true}),
        json!({"op": "import_takes", "paths": ["<media>/true.wav"], "trackId": "track_orphan",
               "startSec": 500.0}),
        json!({"op": "env", "loopNewClips": false}),
        // ── import_audio_bytes ──
        json!({"op": "env", "localRoot": "<media>/local"}),
        json!({"op": "bytes", "fileName": "voice.wav", "wav": "fake16.wav"}),
        json!({"op": "bytes", "fileName": "take.exe", "wav": "mono16.wav", "trackId": null,
               "startSec": 2.0}),
        json!({"op": "bytes", "fileName": "a.wav", "wav": "true16.wav", "trackId": "track_vox",
               "startSec": -1.0}),
        json!({"op": "env", "projectPath": "<media>/proj/song.hfs"}),
        json!({"op": "bytes", "fileName": "drop.WAV", "wav": "ext24.wav", "trackId": "track_ref"}),
        json!({"op": "bytes", "fileName": "junk.wav", "data": "bm90IGF1ZGlv"}),
        json!({"op": "bytes", "fileName": "e.wav", "data": ""}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QQ"}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QQ=="}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QUJD!"}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QUJDRA="}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QR=="}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QUI="}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QUJ="}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "Q"}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QUJD\nRA=="}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "=QUJ"}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QU=J"}),
        json!({"op": "bytes", "fileName": "e.wav", "data": "QUJDRA==QUJD"}),
        json!({"op": "env", "projectPath": null, "localRoot": null}),
        // ── check_source_files_changed ──
        json!({"op": "check"}),
        json!({"op": "files", "files": {"ext.wav": {"wav": "ext24.wav", "mtime": 1_700_000_100}}}),
        json!({"op": "check"}),
        json!({"op": "files", "files": {"ext.wav": {"wav": "mono16.wav", "mtime": 1_700_000_200}}}),
        json!({"op": "rm", "file": "<media>/float.wav"}),
        json!({"op": "check"}),
        // ── search_source_file_replacements ──
        json!({"op": "search", "folder": "<media>/sub", "mode": "file_name",
               "clips": ["clip#1", "clip#2", "clip_ref", "no_such_clip"]}),
        json!({"op": "search", "folder": " <media> ", "mode": "extension_hash",
               "clips": ["clip#1", "clip#2", "clip#4"]}),
        json!({"op": "search", "folder": "<media>/missing", "mode": "file_name",
               "clips": ["clip#1"]}),
        // ── replace_clip_source ──
        json!({"op": "replace", "clips": ["clip#1"], "path": "<media>/true.wav"}),
        json!({"op": "replace", "clips": ["clip#2"], "path": "<media>/mono.wav", "same": true}),
        json!({"op": "replace", "clips": ["clip_audio"], "path": "<media>/junk.wav"}),
        json!({"op": "replace", "clips": ["clip#3"], "path": "  "}),
        json!({"op": "replace", "clips": [], "path": "<media>/true.wav"}),
        json!({"op": "check"}),
    ]
}

#[test]
fn media_takes_trace_matches_fixture() {
    let _ = std::fs::remove_dir_all(files_dir());
    let mut env = Env {
        channel: ChannelImportPolicy {
            mode: "smart".to_string(),
            ..ChannelImportPolicy::default()
        },
        clip: ClipPolicy::default(),
        project_path: None,
        local_root: None,
    };
    check_trace(
        "media-takes-trace.json",
        script(),
        seed(),
        |tl, names, op| run(tl, names, &mut env, op),
        summary,
    );
}
