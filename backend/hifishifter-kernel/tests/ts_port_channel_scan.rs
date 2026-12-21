//! The fake-stereo scan, replayed by the TypeScript port (stage D2c-4c):
//! `scan_and_convert_fake_stereo` (explicit scan: detection forced on, user seals overridden,
//! true-stereo evidence, dry runs) and one background pass of `request_channel_scan`
//! (undecided takes only, user seals respected, batches of 64).
//!
//! `collect_targets`, `plan` and `apply_planned` live in the app crate
//! (`src-tauri/src/commands/channel_scan.rs`) and are copied here without their engine and
//! cache side effects; the TS test (`frontend/src/tsBackend/session/
//! channelScanCommands.parity.test.ts`) replays the script through the session. The media
//! are WAVs of `fixtures/ts-port/channel/` copied into `fixtures/ts-port/scan/files/`
//! (ignored by git) with a fixed modification time.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_channel_scan` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::channel_decision::{needs_auto_scan, ChannelDecisionRecord};
use hifishifter_kernel::channel_policy::{
    apply_resolution, resolution_changes_mode, scan_sources_grouped, take_consumption_region,
    ChannelResolution, ChannelScanOutcome, DecisionContext, ScanRequest,
};
use hifishifter_kernel::config::ChannelImportPolicy;
use hifishifter_kernel::models::{
    FakeStereoScanEligibility, FakeStereoScanEntry, FakeStereoScanPayload,
};
use hifishifter_kernel::state::{Clip, ClipPolicy, ClipTake, TimelineState};
use hifishifter_kernel::stereo_detect::{
    quantize_region, verdict_for_file_detailed, ChannelVerdict, VerdictDetail,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use ts_port_support::{check_trace, fixtures_dir, seed, Names};

/// The modification time every media file gets.
const MTIME_SEC: u64 = 1_700_000_000;

fn files_dir() -> PathBuf {
    fixtures_dir().join("ts-port/scan/files")
}

/// `<media>` in the script is the files folder.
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

// ── Copied from src-tauri `commands/channel_scan.rs` ─────────────────────────────────────

struct ScanTarget {
    clip_id: String,
    take_id: String,
    name: String,
    source_path: Option<String>,
    source_channels: Option<u16>,
    region: Option<(f64, f64)>,
    fingerprint: Option<u64>,
    policy_sig: u64,
}

fn take_audio_source(clip: &Clip, take: &ClipTake) -> Option<String> {
    let own = take
        .source_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty());
    if let Some(path) = own {
        return Some(path.to_string());
    }
    if clip.active_take_id.as_deref() != Some(take.id.as_str()) {
        return None;
    }
    clip.source_path()
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
}

fn collect_targets(
    timeline: &TimelineState,
    only_clip_ids: Option<&HashSet<String>>,
    policy: &ChannelImportPolicy,
    include_settled: bool,
    respect_user_seal: bool,
) -> (Vec<ScanTarget>, FakeStereoScanEligibility) {
    let policy_sig = policy.detect_options().signature();
    let mut targets = Vec::new();
    let mut e = FakeStereoScanEligibility {
        project_clips: timeline.clips.len(),
        matched_clips: 0,
        takes_seen: 0,
        skipped_no_source: 0,
        skipped_user_seal: 0,
        overrode_user_seal: 0,
    };
    for clip in &timeline.clips {
        if let Some(filter) = only_clip_ids {
            if !filter.contains(&clip.id) {
                continue;
            }
        }
        e.matched_clips += 1;
        let synthesized;
        let takes: &[ClipTake] = if clip.takes.is_empty() {
            synthesized = [ClipTake::from_clip(clip)];
            &synthesized
        } else {
            &clip.takes
        };
        for take in takes {
            e.takes_seen += 1;
            let Some(source_path) = take_audio_source(clip, take) else {
                e.skipped_no_source += 1;
                continue;
            };
            let user_sealed = take
                .channel_decision
                .is_some_and(ChannelDecisionRecord::is_trusted_user_seal);
            if user_sealed {
                if respect_user_seal {
                    e.skipped_user_seal += 1;
                    continue;
                }
                e.overrode_user_seal += 1;
            }
            let region = take_consumption_region(take);
            let region_q = quantize_region(region);
            if !include_settled
                && !needs_auto_scan(
                    take.channel_decision,
                    take.source_file_fingerprint,
                    policy_sig,
                    region_q,
                )
            {
                continue;
            }
            targets.push(ScanTarget {
                clip_id: clip.id.clone(),
                take_id: take.id.clone(),
                name: take.name.clone(),
                source_path: Some(source_path),
                source_channels: take.source_channels,
                region,
                fingerprint: take.source_file_fingerprint,
                policy_sig,
            });
        }
    }
    (targets, e)
}

struct PlannedTarget {
    target: ScanTarget,
    outcome: ChannelScanOutcome,
    resolution: ChannelResolution,
    detail: Option<VerdictDetail>,
}

fn plan(
    targets: Vec<ScanTarget>,
    policy: &ChannelImportPolicy,
    want_details: bool,
) -> Vec<PlannedTarget> {
    let opts = policy.detect_options();
    let requests: Vec<ScanRequest<'_>> = targets
        .iter()
        .map(|t| ScanRequest {
            source_path: t.source_path.as_deref().map(Path::new),
            source_channels: t.source_channels,
            region: t.region,
        })
        .collect();
    let outcomes = scan_sources_grouped(&requests, policy);
    targets
        .into_iter()
        .enumerate()
        .map(|(index, target)| {
            let outcome = outcomes
                .get(index)
                .copied()
                .unwrap_or(ChannelScanOutcome::Pending);
            let ctx = DecisionContext {
                fingerprint: target.fingerprint,
                policy_sig: target.policy_sig,
                region_q: quantize_region(target.region),
            };
            let detail = if want_details && outcome == ChannelScanOutcome::TrueStereo {
                target
                    .source_path
                    .as_deref()
                    .map(|p| verdict_for_file_detailed(Path::new(p), target.region, &opts))
            } else {
                None
            };
            PlannedTarget {
                resolution: outcome.resolution(policy, ctx),
                target,
                outcome,
                detail,
            }
        })
        .collect()
}

#[derive(Default)]
struct ApplyStats {
    folded: usize,
    pending: usize,
    applied: Vec<(String, String, i32)>,
    checkpointed: bool,
}

fn apply_planned(
    timeline: &mut TimelineState,
    planned: &[PlannedTarget],
    with_undo: bool,
) -> ApplyStats {
    let mut stats = ApplyStats::default();
    if with_undo {
        stats.checkpointed = planned.iter().any(|item| {
            let Some(clip) = timeline.clips.iter().find(|c| c.id == item.target.clip_id) else {
                return false;
            };
            let synthesized;
            let take = match clip.takes.iter().find(|t| t.id == item.target.take_id) {
                Some(take) => Some(take),
                None if clip.takes.is_empty() => {
                    synthesized = ClipTake::from_clip(clip);
                    Some(&synthesized)
                }
                None => None,
            };
            take.map(|take| resolution_changes_mode(take, item.resolution))
                .unwrap_or(false)
        });
    }
    for item in planned {
        if item.outcome.is_pending() {
            stats.pending += 1;
        }
        let Some(clip) = timeline
            .clips
            .iter_mut()
            .find(|c| c.id == item.target.clip_id)
        else {
            continue;
        };
        if clip.takes.is_empty() {
            clip.sync_take_from_flat();
        }
        let is_active = clip.active_take_id.as_deref() == Some(item.target.take_id.as_str());
        let Some(take) = clip.takes.iter_mut().find(|t| t.id == item.target.take_id) else {
            continue;
        };
        let applied = apply_resolution(take, item.resolution);
        if !applied.any() {
            continue;
        }
        if applied.mode_changed {
            stats.folded += 1;
            if let Some(mode) = item.resolution.mode {
                stats
                    .applied
                    .push((clip.id.clone(), item.target.take_id.clone(), mode));
            }
        }
        if is_active {
            let take = clip
                .takes
                .iter()
                .find(|t| t.id == item.target.take_id)
                .cloned();
            if let Some(take) = take {
                take.apply_to_clip(clip);
            }
        }
    }
    stats
}

// ── The command and the background pass ──────────────────────────────────────────────────

/// The payload as the IPC writes it (f32 as f32 text; `json!` would widen it to f64).
fn ipc(payload: &FakeStereoScanPayload) -> Value {
    serde_json::from_str(&serde_json::to_string(payload).unwrap()).unwrap()
}

/// `scan_and_convert_fake_stereo`; `checkpointed` and the pitch roots are reported too.
fn scan(tl: &mut TimelineState, names: &Names, policy: &ChannelImportPolicy, op: &Value) -> Value {
    let dry_run = op["dryRun"].as_bool().unwrap_or(false);
    let policy = policy.for_explicit_scan();
    let filter: Option<HashSet<String>> = op["clipIds"]
        .as_array()
        .map(|ids| ids.iter().map(|c| names.id(c.as_str().unwrap())).collect());
    let (targets, eligibility) = collect_targets(tl, filter.as_ref(), &policy, true, false);
    let planned = plan(targets, &policy, true);
    let scanned = planned.len();
    let mut pending_files: Vec<String> = Vec::new();
    let mut entries: Vec<FakeStereoScanEntry> = Vec::new();
    for item in &planned {
        if item.outcome.is_pending() {
            if let Some(path) = item.target.source_path.as_ref() {
                if !pending_files.contains(path) {
                    pending_files.push(path.clone());
                }
            }
        }
        let detail = item
            .detail
            .filter(|d| d.verdict == ChannelVerdict::TrueStereo);
        entries.push(FakeStereoScanEntry {
            clip_id: item.target.clip_id.clone(),
            take_id: item.target.take_id.clone(),
            name: item.target.name.clone(),
            verdict: item.outcome.as_str().to_string(),
            applied_mode: None,
            violating_ratio: detail.map(|d| d.violating_ratio()),
            max_abs_diff: detail.map(|d| d.max_abs_diff),
        });
    }
    let pending = planned.iter().filter(|i| i.outcome.is_pending()).count();
    let payload = |entries: Vec<FakeStereoScanEntry>, converted: usize| FakeStereoScanPayload {
        ok: true,
        scanned,
        converted,
        pending,
        entries,
        pending_files: (!pending_files.is_empty()).then(|| pending_files.clone()),
        eligibility,
    };
    if dry_run {
        let will = planned
            .iter()
            .filter(|i| i.resolution.changes_mode())
            .count();
        let p = ipc(&payload(entries, will));
        return unmedia(json!({ "payload": p, "checkpointed": false, "roots": [] }));
    }
    let stats = apply_planned(tl, &planned, true);
    for (clip_id, take_id, mode) in &stats.applied {
        if let Some(entry) = entries
            .iter_mut()
            .find(|e| e.clip_id == *clip_id && e.take_id == *take_id)
        {
            entry.applied_mode = Some(*mode);
        }
    }
    let mut roots: Vec<String> = stats
        .applied
        .iter()
        .filter_map(|(clip_id, take_id, _)| {
            let clip = tl.clips.iter().find(|c| c.id == *clip_id)?;
            if clip.active_take_id.as_deref() != Some(take_id.as_str()) {
                return None;
            }
            tl.resolve_root_track_id(&clip.track_id)
        })
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    roots.sort();
    let p = ipc(&payload(entries, stats.folded));
    unmedia(json!({ "payload": p, "checkpointed": stats.checkpointed, "roots": roots }))
}

/// One background pass: the progress events it would emit.
fn background(tl: &mut TimelineState, policy: &ChannelImportPolicy) -> Value {
    let (targets, _) = collect_targets(tl, None, policy, false, true);
    let total = targets.len();
    if total == 0 {
        return json!([]);
    }
    let mut events = vec![json!({"done": 0, "total": total, "folded": 0, "pending": 0,
                                 "finished": false})];
    let (mut done, mut folded, mut pending) = (0usize, 0usize, 0usize);
    let mut rest = targets;
    while !rest.is_empty() {
        let tail = rest.split_off(rest.len().min(64));
        let chunk = std::mem::replace(&mut rest, tail);
        let n = chunk.len();
        let planned = plan(chunk, policy, false);
        let stats = apply_planned(tl, &planned, false);
        folded += stats.folded;
        pending += stats.pending;
        done += n;
        events.push(json!({"done": done, "total": total, "folded": folded,
                           "pending": pending, "finished": done >= total}));
    }
    json!(events)
}

fn run(
    tl: &mut TimelineState,
    names: &Names,
    policy: &mut ChannelImportPolicy,
    op: &Value,
) -> Value {
    let id = |v: &Value| v.as_str().map(|s| names.id(s));
    match op["op"].as_str().unwrap() {
        "files" => {
            std::fs::create_dir_all(files_dir()).unwrap();
            let channel = fixtures_dir().join("ts-port/channel");
            for (name, wav) in op["files"].as_object().unwrap() {
                let target = files_dir().join(name);
                std::fs::copy(channel.join(wav.as_str().unwrap()), &target).unwrap();
                let f = std::fs::File::options().write(true).open(&target).unwrap();
                f.set_modified(UNIX_EPOCH + Duration::from_secs(MTIME_SEC))
                    .unwrap();
            }
            Value::Null
        }
        "policy" => {
            if let Some(mode) = op["mode"].as_str() {
                policy.mode = mode.to_string();
            }
            if let Some(m) = op["monoTargetMode"].as_i64() {
                policy.mono_target_mode = m as i32;
            }
            Value::Null
        }
        "add" => {
            let clip_id = tl.add_clip(
                id(&op["trackId"]),
                op["name"].as_str().map(str::to_string),
                op["startSec"].as_f64(),
                op["lengthSec"].as_f64(),
                path(&op["sourcePath"]),
                ClipPolicy::default(),
            );
            json!({ "clip": clip_id })
        }
        "take" => {
            // A second take: a copy of the active one on another source.
            let clip_id = id(&op["clip"]).unwrap();
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            let mut take = clip.takes[0].clone();
            take.id = format!("{clip_id}_take_{}", clip.takes.len() + 1);
            take.name = op["name"].as_str().unwrap().to_string();
            take.source_path = path(&op["sourcePath"]);
            take.source_channels = op["channels"].as_u64().map(|c| c as u16);
            take.channel_decision = None;
            clip.takes.push(take);
            Value::Null
        }
        "seal" => {
            let clip_id = id(&op["clip"]).unwrap();
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            let index = op["take"].as_u64().unwrap() as usize;
            let record: ChannelDecisionRecord =
                serde_json::from_value(op["record"].clone()).unwrap();
            clip.takes[index].channel_decision = Some(record);
            if clip.active_take_id.as_deref() == Some(clip.takes[index].id.as_str()) {
                let take = clip.takes[index].clone();
                take.apply_to_clip(clip);
            }
            Value::Null
        }
        "flatten" => {
            // A legacy clip: no takes, the projection is the only take.
            let clip_id = id(&op["clip"]).unwrap();
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            clip.takes.clear();
            clip.active_take_id = None;
            Value::Null
        }
        "scan" => scan(tl, names, policy, op),
        "background" => background(tl, policy),
        other => panic!("unknown op {other}"),
    }
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    json!({
        "clips": tl.clips.iter().map(|c| format!(
            "{} mode={} takes=[{}]",
            n(&c.id), c.channel_mode(),
            c.takes.iter().map(|t| format!("{}:{}:{}", n(&t.id), t.channel_mode,
                t.channel_decision.map(|d| format!("{}/{}/{:?}", d.origin, d.verdict,
                    d.chosen_mode)).unwrap_or_default()))
                .collect::<Vec<_>>().join(", "),
        )).collect::<Vec<_>>(),
    })
}

fn script() -> Vec<Value> {
    let seal = |clip: &str, take: u64, mode: i32| {
        json!({"op": "seal", "clip": clip, "take": take,
               "record": {"origin": 1, "verdict": 4, "chosenMode": mode, "policySig": 0}})
    };
    vec![
        json!({"op": "files", "files": {"mono.wav": "mono16.wav", "fake.wav": "fake16.wav",
            "true.wav": "true16.wav", "ext.wav": "ext24.wav", "three.wav": "three16.wav",
            "float.wav": "truef32.wav"}}),
        json!({"op": "add", "trackId": "track_ref", "name": "Fake", "startSec": 10.0,
               "lengthSec": 1.0, "sourcePath": "<media>/fake.wav"}),
        json!({"op": "add", "trackId": "track_vox", "name": "True", "startSec": 12.0,
               "lengthSec": 1.0, "sourcePath": "<media>/true.wav"}),
        json!({"op": "add", "trackId": "track_vox", "name": "Mono", "startSec": 14.0,
               "lengthSec": 0.5, "sourcePath": "<media>/mono.wav"}),
        json!({"op": "add", "trackId": "track_orphan", "name": "Ext", "startSec": 16.0,
               "lengthSec": 1.0, "sourcePath": "<media>/ext.wav"}),
        json!({"op": "add", "trackId": "track_ref", "name": "Three", "startSec": 18.0,
               "lengthSec": 1.0, "sourcePath": "<media>/three.wav"}),
        json!({"op": "take", "clip": "clip#1", "name": "true take",
               "sourcePath": "<media>/true.wav", "channels": 2}),
        json!({"op": "take", "clip": "clip#2", "name": "fake take",
               "sourcePath": "<media>/fake.wav"}),
        json!({"op": "take", "clip": "clip#3", "name": "missing take",
               "sourcePath": "<media>/gone.wav", "channels": 2}),
        // ── explicit scans ──
        json!({"op": "scan", "dryRun": true}),
        json!({"op": "scan", "clipIds": ["clip#1", "clip_audio", "no_such"]}),
        // Detection is forced on even with the policy off; the mono target mode is kept.
        json!({"op": "policy", "mode": "off", "monoTargetMode": 3}),
        seal("clip#4", 0, 0),
        json!({"op": "scan", "clipIds": ["clip#4", "clip#2", "clip#5"]}),
        json!({"op": "scan", "clipIds": []}),
        json!({"op": "policy", "mode": "smart", "monoTargetMode": 2}),
        json!({"op": "flatten", "clip": "clip#1"}),
        json!({"op": "scan", "clipIds": ["clip#1"]}),
        json!({"op": "scan"}),
        // ── background pass ──
        json!({"op": "add", "trackId": "track_vox", "name": "Float", "startSec": 20.0,
               "lengthSec": 1.0, "sourcePath": "<media>/float.wav"}),
        json!({"op": "add", "trackId": "track_vox2", "name": "Fake 2", "startSec": 22.0,
               "lengthSec": 1.0, "sourcePath": "<media>/fake.wav"}),
        seal("clip#7", 0, 1),
        json!({"op": "background"}),
        json!({"op": "background"}),
        json!({"op": "policy", "mode": "off"}),
        json!({"op": "add", "trackId": "track_vox", "name": "Late", "startSec": 24.0,
               "lengthSec": 1.0, "sourcePath": "<media>/ext.wav"}),
        json!({"op": "background"}),
    ]
}

#[test]
fn channel_scan_trace_matches_fixture() {
    let mut policy = ChannelImportPolicy {
        mode: "smart".to_string(),
        ..ChannelImportPolicy::default()
    };
    check_trace(
        "channel-scan-trace.json",
        script(),
        seed(),
        |tl, names, op| run(tl, names, &mut policy, op),
        summary,
    );
}
