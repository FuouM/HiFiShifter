//! **Reference producer**: a fake host that needs no DAW, used to run the whole handoff end to end.
//! It writes a workspace (two clips, embedded sine PCM) and answers edits through `status.hfslink`.
//!
//! Design notes: docs/backend/hifishifter-host-link/examples/bridge_mock.md

use hifishifter_host_link::{
    link_id, now_ms, AudioState, Capability, EditManifest, LinkManifest, LinkStatus, Producer,
    Revisions, SourceEntry, SourceKind, Workspace, FORMAT, FORMAT_VERSION,
};
use std::path::PathBuf;
use std::time::Duration;

fn main() -> Result<(), String> {
    let root: PathBuf = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            hifishifter_host_link::workspace::default_root()
                .unwrap_or_else(std::env::temp_dir)
                .join("Mock Vegas Bridge")
        });
    let workspace = Workspace::at(root);
    let source_kind = SourceKind::Bridge;
    let identity = link_id(source_kind, "Mock Vegas Bridge", "demo-project");

    let (sources, clips) = build_content(&workspace)?;
    let manifest = LinkManifest {
        format: FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: identity.clone(),
        source_kind,
        host_label: "Mock Vegas Bridge".into(),
        created_unix_ms: now_ms(),
        producer: Producer {
            implementation: format!("bridge_mock {}", env!("CARGO_PKG_VERSION")),
            pid: Some(std::process::id()),
        },
        timeline: serde_json::json!({
            "bpm": 120.0,
            "project_sec": 4.0,
            "tracks": [{"id": "mock-track-1", "name": "Mock Track", "order": 0, "volume": 1.0}],
            "clips": clips,
        }),
        // The baseline is computed by the producer ("what I will compare with"). The bridge has no
        // kernel projection function, so it sends a projection of the same structure.
        host_geometry: serde_json::json!({
            "clips": clips.iter().map(|clip| serde_json::json!({
                "id": clip["id"],
                "track_id": clip["track_id"],
                "start_sec": clip["start_sec"],
                "length_sec": clip["length_sec"],
                "source_start_sec": clip["source_start_sec"],
                "source_end_sec": clip["source_end_sec"],
                "playback_rate": clip["playback_rate"],
            })).collect::<Vec<_>>(),
            "tracks": [{"id": "mock-track-1", "name": "Mock Track", "order": 0}],
        }),
        sources,
        // The bridge declares it accepts commits and geometry write-back, which is what separates
        // it from ARA (see SourceKind::admission).
        granted: vec![
            Capability::Commit,
            Capability::GeometryWrite,
            Capability::Audio,
        ],
        revisions: Revisions { edits: 0, model: 1 },
        admission: source_kind.admission(),
        losses: Vec::new(),
        diagnostics: None,
    };
    workspace.write_manifest(&manifest)?;
    workspace.write_status(&LinkStatus::initial(&identity, manifest.revisions))?;
    println!("workspace ready: {}", workspace.root().display());

    let mut seen = workspace.edit_stamp_ms();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let stamp = workspace.edit_stamp_ms();
        if stamp == seen {
            continue;
        }
        seen = stamp;
        // Half a file (caught mid-write) is not an error: the next round reads the complete one.
        let Ok(edit) = workspace.read_edit() else {
            continue;
        };
        match respond(&workspace, &identity, &edit) {
            Ok(()) => println!(
                "accepted an edit: {} tracks, base revisions {:?}",
                edit.tracks.as_array().map_or(0, Vec::len),
                edit.base_revisions
            ),
            Err(error) => println!("rejected an edit: {error}"),
        }
    }
}

/// Answers one edit and writes the answer into `status.hfslink`. An identity mismatch is an
/// explicit refusal, and success is written too so it can be checked later.
fn respond(workspace: &Workspace, identity: &str, edit: &EditManifest) -> Result<(), String> {
    let mismatch = edit.link_id != identity;
    let message = mismatch.then(|| format!("edit belongs to {}, not {identity}", edit.link_id));
    workspace.write_status(&LinkStatus {
        format: hifishifter_host_link::STATUS_FORMAT.into(),
        format_version: FORMAT_VERSION,
        link_id: identity.to_string(),
        ok: !mismatch,
        code: mismatch.then_some(hifishifter_host_link::error_code::LINK_MISMATCH),
        error: message.clone(),
        revisions: Revisions {
            edits: if mismatch {
                edit.base_revisions.edits
            } else {
                edit.base_revisions.edits + 1
            },
            model: edit.base_revisions.model,
        },
        updated_unix_ms: now_ms(),
    })?;
    match message {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

/// Two clips and two sources; the PCM is two sines of different frequencies.
fn build_content(
    workspace: &Workspace,
) -> Result<(Vec<SourceEntry>, Vec<serde_json::Value>), String> {
    let rate = 48_000;
    let mut sources = Vec::new();
    let mut clips = Vec::new();
    for (index, (key, hz, start)) in [
        ("mock://tone-a", 220.0_f32, 0.0_f64),
        ("mock://tone-b", 330.0_f32, 2.0),
    ]
    .into_iter()
    .enumerate()
    {
        let frames = rate as usize * 2;
        let left: Vec<f32> = (0..frames)
            .map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin() * 0.25)
            .collect();
        let right = left.clone();
        let audio = workspace.write_audio(key, rate, &[left, right])?;
        sources.push(SourceEntry {
            key: key.into(),
            sample_rate: rate,
            channels: 2,
            frames: frames as u64,
            state: AudioState::Complete,
            file: Some(audio.file.clone()),
            blake3: Some(audio.blake3),
            bytes: Some(audio.bytes),
            note: None,
        });
        let id = format!("mock-clip-{}", index + 1);
        clips.push(serde_json::json!({
            "id": id,
            "track_id": "mock-track-1",
            "name": format!("Tone {hz} Hz"),
            "start_sec": start,
            "length_sec": 2.0,
            "source_path": key,
            "source_start_sec": 0.0,
            "source_end_sec": 2.0,
            "playback_rate": 1.0,
        }));
    }
    Ok((sources, clips))
}
