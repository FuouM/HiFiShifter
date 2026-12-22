use super::*;
use crate::state::TimelineState;

/// Minimal valid SMF: format 0, one track, 480 ticks/quarter note, C4 from 0 to half a second.
/// Hand-written bytes instead of a fixture file: the tests run on both app and plugin sides with
/// different working directories.
fn minimal_midi() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MThd");
    bytes.extend_from_slice(&6u32.to_be_bytes());
    bytes.extend_from_slice(&0u16.to_be_bytes()); // format 0
    bytes.extend_from_slice(&1u16.to_be_bytes()); // one track
    bytes.extend_from_slice(&480u16.to_be_bytes()); // ticks per quarter note
    let mut track = Vec::new();
    track.extend_from_slice(&[0x00, 0x90, 0x3C, 0x64]); // note on C4
    track.extend_from_slice(&[0x83, 0x60, 0x80, 0x3C, 0x40]); // +480 ticks, note off
    track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]); // end of track
    bytes.extend_from_slice(b"MTrk");
    bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&track);
    bytes
}

fn midi_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("hfs-midi-import-kernel");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_midi(name: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Tests run in parallel; a fixed name can make one test read half-written bytes ("not a
    // midi file"). The name only needs to be unique within this process.
    let counter = NEXT.fetch_add(1, Ordering::Relaxed);
    let stem = name.strip_suffix(".mid").unwrap_or(name);
    let path = midi_dir().join(format!("{stem}-{}-{counter}.mid", std::process::id()));
    std::fs::write(&path, minimal_midi()).unwrap();
    path.to_string_lossy().into_owned()
}

struct Host {
    timeline: Mutex<TimelineState>,
    clipboard: Mutex<VecDeque<(String, Vec<u8>)>>,
    checkpoints: Mutex<Vec<HistoryOp>>,
    published: Mutex<usize>,
}

impl ParamHost for Host {
    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, _timeline: &TimelineState, operation: HistoryOp) {
        self.checkpoints.lock().unwrap().push(operation);
    }
    fn mark_dirty(&self) {}
    fn publish_timeline(&self, _timeline: TimelineState) {
        *self.published.lock().unwrap() += 1;
    }
}

impl MidiImportHost for Host {
    fn clipboard_midi(&self) -> &Mutex<VecDeque<(String, Vec<u8>)>> {
        &self.clipboard
    }
}

fn host(compose: bool, algo: &str) -> Host {
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"shared midi","order":0,
                   "compose_enabled":compose,"pitch_analysis_algo":algo}],
        "clips":[],"bpm":120.0,"project_sec":1.0,
        "selected_track_id":"track","playhead_sec":0.0
    }))
    .unwrap();
    Host {
        timeline: Mutex::new(timeline),
        clipboard: Mutex::new(VecDeque::new()),
        checkpoints: Mutex::new(Vec::new()),
        published: Mutex::new(0),
    }
}

fn request(midi_path: String) -> ImportMidiToPitchRequest {
    ImportMidiToPitchRequest {
        midi_path,
        ..Default::default()
    }
}

/// The shared orchestration must write the curve, record one undo step, and publish to the host.
#[test]
fn imports_notes_into_the_pitch_curve() {
    let host = host(true, "nsf_hifigan_onnx");
    let path = write_midi("note.mid");

    let result = import_midi_to_pitch(&host, request(path));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["notes_imported"], 1);

    let timeline = host.timeline.lock().unwrap();
    let curve = &timeline.params_by_root_track["track"];
    // 480 ticks/quarter + fallback 120 BPM -> note lasts 0.5 s; 5 ms/frame -> first 100 frames.
    assert_eq!(curve.pitch_edit[0], 60.0);
    assert_eq!(curve.pitch_edit[99], 60.0);
    assert_eq!(curve.pitch_edit[100], 0.0);
    assert!(curve.pitch_edit_user_modified);
    drop(timeline);

    assert_eq!(
        host.checkpoints.lock().unwrap().as_slice(),
        &[HistoryOp::ImportMidi]
    );
    assert_eq!(*host.published.lock().unwrap(), 1);
}

/// A target root track that cannot carry a curve must yield an actionable error code, not a
/// silent success.
#[test]
fn rejects_targets_that_cannot_carry_a_curve() {
    let path = write_midi("note.mid");

    let quiet = host(false, "nsf_hifigan_onnx");
    assert_eq!(
        import_midi_to_pitch(&quiet, request(path.clone()))["error"],
        "pitch_requires_compose"
    );

    let algo_none = host(true, "none");
    assert_eq!(
        import_midi_to_pitch(&algo_none, request(path.clone()))["error"],
        "pitch_requires_algo"
    );

    let host = host(true, "nsf_hifigan_onnx");
    host.timeline.lock().unwrap().selected_track_id = None;
    assert_eq!(
        import_midi_to_pitch(&host, request(path))["error"],
        "no_pitch_line_selected"
    );
    // A rejection must leave no undo step and no publish.
    assert!(host.checkpoints.lock().unwrap().is_empty());
    assert_eq!(*host.published.lock().unwrap(), 0);
}

/// Clipboard sources fetch bytes by GUID; a stale GUID needs its own error code, not "file not
/// found".
#[test]
fn resolves_clipboard_payloads_by_guid() {
    let host = host(true, "nsf_hifigan_onnx");
    assert_eq!(
        import_midi_to_pitch(
            &host,
            ImportMidiToPitchRequest {
                clipboard_guid: Some("nope".into()),
                ..request(String::new())
            }
        )["error"],
        "midi_clipboard_guid_not_found"
    );

    let guid = "abc123".to_string();
    put_clipboard_midi(&host, guid.clone(), minimal_midi());
    let tracks = get_midi_tracks(&host, String::new(), Some(guid.clone()));
    assert_eq!(tracks["ok"], true, "{tracks}");
    assert_eq!(tracks["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(tracks["tracks"][0]["note_count"], 1);

    let result = import_midi_to_pitch(
        &host,
        ImportMidiToPitchRequest {
            clipboard_guid: Some(guid.clone()),
            ..request(String::new())
        },
    );
    assert_eq!(result["ok"], true, "{result}");
    // The payload is consumed after a successful import so stale bytes are not re-imported.
    assert!(peek_clipboard_midi(&host, &guid).is_none());
}

/// A clipboard read failure reports only "no MIDI on the clipboard"; the real cause stays in the
/// log.
#[test]
fn clipboard_read_failure_reports_an_empty_clipboard() {
    let host = host(true, "nsf_hifigan_onnx");
    let failed = read_midi_clipboard_to_memory(&host, Err("format not registered".into()));
    assert_eq!(failed["error"], "midi_clipboard_empty");
    let empty = read_midi_clipboard_to_memory(&host, Ok(Vec::new()));
    assert_eq!(empty["error"], "midi_clipboard_empty");

    let parsed = read_midi_clipboard_to_memory(&host, Ok(minimal_midi()));
    assert_eq!(parsed["ok"], true, "{parsed}");
    let guid = parsed["guid"].as_str().unwrap().to_string();
    assert!(peek_clipboard_midi(&host, &guid).is_some());
}

/// A multi-range import must not fill the gap between ranges (same as the frontend's "do not
/// merge gaps").
#[test]
fn selection_window_keeps_the_gap_untouched() {
    let host = host(true, "nsf_hifigan_onnx");
    let path = write_midi("note.mid");

    // Only [0,10) and [100,110) are allowed: the note covers frames 0..100, the gap 10..100
    // must stay 0.
    let result = import_midi_to_pitch(
        &host,
        ImportMidiToPitchRequest {
            selection_ranges: Some(vec![
                SelectionFrameRange {
                    start_frame: 0,
                    frame_count: 10,
                },
                SelectionFrameRange {
                    start_frame: 100,
                    frame_count: 10,
                },
            ]),
            close_leading_gap: Some(true),
            ..request(path)
        },
    );
    assert_eq!(result["ok"], true, "{result}");

    let timeline = host.timeline.lock().unwrap();
    let curve = &timeline.params_by_root_track["track"].pitch_edit;
    assert_eq!(curve[0], 60.0);
    assert_eq!(curve[9], 60.0);
    assert_eq!(curve[10], 0.0);
    assert_eq!(curve[99], 0.0);
}

/// The clipboard LRU keeps the latest 16 entries and evicts in insertion order.
#[test]
fn clipboard_cache_evicts_the_oldest_entry() {
    let host = host(true, "nsf_hifigan_onnx");
    for index in 0..CLIPBOARD_MIDI_CACHE_MAX + 2 {
        put_clipboard_midi(&host, format!("g{index}"), vec![index as u8]);
    }
    assert!(peek_clipboard_midi(&host, "g0").is_none());
    assert!(peek_clipboard_midi(&host, "g1").is_none());
    assert!(peek_clipboard_midi(&host, "g2").is_some());
    assert_eq!(
        host.clipboard.lock().unwrap().len(),
        CLIPBOARD_MIDI_CACHE_MAX
    );
}
