use super::*;
use crate::state::TimelineState;

/// 最小合法 SMF：格式 0、单轨、480 ticks/四分音符，C4 从 0 弹到半秒。
///
/// 【为什么手写字节而不是带 fixture 文件】这条链路的测试要跑在 App 与插件两侧，
/// 而两侧的工作目录不同；把二十个字节写在测试里，比让两侧各猜一次相对路径稳。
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
    // 测试并行运行；固定文件名会让一个测试读到自己/别的测试尚未写完的
    // 字节时偶发 "not a midi file"。文件名只需在本进程内唯一。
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

/// 共享编排必须真的写进曲线、记一次撤销步、并发布给宿主。
#[test]
fn imports_notes_into_the_pitch_curve() {
    let host = host(true, "nsf_hifigan_onnx");
    let path = write_midi("note.mid");

    let result = import_midi_to_pitch(&host, request(path));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["notes_imported"], 1);

    let timeline = host.timeline.lock().unwrap();
    let curve = &timeline.params_by_root_track["track"];
    // 480 ticks/四分音符 + 回退 120 BPM → 音符持续 0.5 s；5 ms/帧 → 前 100 帧。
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

/// 目标根轨不能接收曲线时，必须给出**可据以行动**的错误码，而不是静默成功。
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
    // 被拒绝时不得留下撤销步或发布。
    assert!(host.checkpoints.lock().unwrap().is_empty());
    assert_eq!(*host.published.lock().unwrap(), 0);
}

/// 剪贴板来源按 GUID 取字节；GUID 失效必须是独立错误码，不能退化成"文件不存在"。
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
    // 导入成功后载荷被消费，同一条 GUID 不再可用（避免过期字节被反复导入）。
    assert!(peek_clipboard_midi(&host, &guid).is_none());
}

/// 剪贴板读失败只对外报"剪贴板里没有 MIDI"，真实原因留在日志里。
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

/// 多选区导入不得把两段之间的缺口填上（与前端"不合并断层"同一语义）。
#[test]
fn selection_window_keeps_the_gap_untouched() {
    let host = host(true, "nsf_hifigan_onnx");
    let path = write_midi("note.mid");

    // 只允许 [0,10) 与 [100,110) 两段：音符覆盖 0..100 帧，缺口 10..100 必须保持 0。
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

/// 剪贴板 LRU 只保留最近 16 条，且按**插入顺序**淘汰（不是任意顺序）。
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
