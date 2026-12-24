use super::*;

fn allow_dir(control: &McpControl, dir: &Path) {
    let canonical = fs::canonicalize(dir).unwrap();
    control.set_permissions(crate::mcp::McpPermissions {
        file_roots: vec![canonical],
        ..Default::default()
    });
}

#[test]
fn expected_revision_guard_reports_conflict() {
    assert!(check_expected_revision(None, "rev-1").is_ok());
    assert!(check_expected_revision(Some("rev-1"), "rev-1").is_ok());
    let failure = check_expected_revision(Some("rev-0"), "rev-1").unwrap_err();
    assert_eq!(failure.code, "REVISION_CONFLICT");
    let details = failure.details.unwrap();
    assert_eq!(details["expected_revision"], "rev-0");
    assert_eq!(details["current_revision"], "rev-1");
}

#[test]
fn wav_writer_records_bytes_digest_frames_and_never_clobbers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preview.wav");
    let samples = [0.0f32, 0.25, -0.5, 0.75];
    let first = write_wav_atomic(&path, &samples, 48_000, 2, false).unwrap();
    assert_eq!(first.path, path);
    assert_eq!(first.frames, 2);
    assert_eq!(first.bytes, fs::metadata(&path).unwrap().len());
    assert_eq!(first.sha256.len(), 64);
    assert_eq!(
        first.sha256,
        hifishifter_mcp::voicebank::sha256_file(&path).unwrap()
    );
    let original = fs::read(&path).unwrap();
    let refused = match write_wav_atomic(&path, &[1.0, 1.0], 48_000, 2, false) {
        Ok(_) => panic!("must refuse an existing file without overwrite"),
        Err(error) => error,
    };
    assert_eq!(refused.code, "SAVE_FAILED");
    assert_eq!(fs::read(&path).unwrap(), original);
    let replaced = write_wav_atomic(&path, &[0.5, 0.5], 44_100, 2, true).unwrap();
    assert_eq!(replaced.frames, 1);
    assert!(replaced.bytes > 0);
}

#[test]
fn reel_concatenates_in_order_with_250ms_silence_and_offsets() {
    let group_a = [0.1f32; 8]; // 4 stereo frames
    let group_b = [0.2f32; 6]; // 3 stereo frames
    let reel = assemble_reel(&[&group_a[..], &group_b[..]], 1_000, 2);
    assert_eq!(reel.gap_frames, 250);
    assert_eq!(reel.start_frames, vec![0, 254]);
    assert_eq!(reel.total_frames, 257);
    assert_eq!(reel.samples.len(), 257 * 2);
    assert_eq!(&reel.samples[..8], &group_a[..]);
    assert!(reel.samples[8..8 + 250 * 2]
        .iter()
        .all(|sample| *sample == 0.0));
    let b_start = (4 + 250) * 2;
    assert_eq!(&reel.samples[b_start..b_start + 6], &group_b[..]);
    assert_eq!(reel.samples.len(), b_start + 6);

    let single = assemble_reel(&[&group_a[..]], 1_000, 2);
    assert_eq!(single.start_frames, vec![0]);
    assert_eq!(single.total_frames, 4);
    assert_eq!(single.samples.len(), 8);
}

#[test]
fn render_preview_writes_local_wav_and_never_returns_audio_base64() {
    let state = AppState::default();
    let control = McpControl::default();
    let session = control.default_session();
    let dir = tempfile::tempdir().unwrap();
    allow_dir(&control, dir.path());
    let (snapshot, _revision) =
        crate::mcp::editor::snapshot_and_stamp(&state, &control.instance_id);
    let request: RenderPreviewRequest = serde_json::from_value(json!({
        "start_sec": 0.0,
        "end_sec": 0.1,
        "sample_rate": 8000,
        "apply_pitch_edit": false,
        "include_audio": true,
        "workspace": {
            "directory": dir.path().to_string_lossy(),
            "request_id": "render 测试"
        }
    }))
    .unwrap();
    let rendered = execute_render_preview(
        &state,
        &session,
        &control,
        &snapshot,
        "rev-render",
        request,
        None,
    )
    .unwrap();
    assert_eq!(rendered["ok"], true);
    assert!(rendered.get("audio_base64").is_none());
    assert_eq!(rendered["local_file"], true);
    assert_eq!(rendered["sample_format"], "wav_float32");
    assert_eq!(
        rendered["warnings"],
        json!(["include_audio_ignored_local_files_only"])
    );
    let wav_path = rendered["output_wav_path"].as_str().unwrap();
    let bytes = fs::read(wav_path).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(rendered["bytes_written"], json!(bytes.len() as u64));
    assert_eq!(
        rendered["sha256"],
        json!(hifishifter_mcp::voicebank::sha256_bytes(&bytes))
    );
    assert!(rendered["frames"].as_u64().unwrap() > 0);
    assert_eq!(rendered["workspace"]["request_id"], "render 测试");
    let manifest_path = rendered["workspace"]["manifest_path"].as_str().unwrap();
    let manifest: Value = serde_json::from_slice(&fs::read(manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["schema"], "hfs-preview-manifest-v1");
    assert_eq!(manifest["version"], 1);
    assert_eq!(manifest["revision"], "rev-render");
    assert_eq!(manifest["sample_rate"], 8000);
    assert_eq!(manifest["channels"], 2);
    assert_eq!(manifest["files"][0]["path"], wav_path);
    assert_eq!(manifest["files"][0]["bytes"], rendered["bytes_written"]);
    assert_eq!(manifest["files"][0]["sha256"], rendered["sha256"]);
    assert_eq!(manifest["files"][0]["frames"], rendered["frames"]);
    assert_eq!(manifest["files"][0]["group_id"], Value::Null);
    assert!(manifest.get("audio_base64").is_none());

    let conflict: RenderPreviewRequest = serde_json::from_value(json!({
        "start_sec": 0.0,
        "end_sec": 0.1,
        "output_wav_path": dir.path().join("single.wav").to_string_lossy(),
        "workspace": { "directory": dir.path().to_string_lossy() }
    }))
    .unwrap();
    let failure = execute_render_preview(
        &state,
        &session,
        &control,
        &snapshot,
        "rev-render",
        conflict,
        None,
    )
    .unwrap_err();
    assert_eq!(failure.code, "INVALID_ARGUMENT");
}

#[test]
fn compare_preview_writes_ordered_groups_manifest_and_reel() {
    let state = AppState::default();
    let control = McpControl::default();
    let session = control.default_session();
    let dir = tempfile::tempdir().unwrap();
    allow_dir(&control, dir.path());
    let (snapshot, _revision) =
        crate::mcp::editor::snapshot_and_stamp(&state, &control.instance_id);
    let request: ComparePreviewRequest = serde_json::from_value(json!({
        "start_sec": 0.0,
        "end_sec": 0.1,
        "sample_rate": 8000,
        "include_audio": true,
        "loudness_match": false,
        "workspace": {
            "directory": dir.path().to_string_lossy(),
            "request_id": "round 01",
            "reel": true
        },
        "groups": [
            { "group_id": "reference", "label": "原唱" },
            { "group_id": "C1" },
            { "group_id": "C2" }
        ]
    }))
    .unwrap();
    let compared = execute_compare_preview_with_plan(
        &state,
        &session,
        &control,
        &snapshot,
        "rev-compare",
        request,
        None,
        |_plan_id: &str| -> Result<TimelineState, Failure> {
            Err(Failure::new("PLAN_STALE", "no plans in this test"))
        },
    )
    .unwrap();
    assert_eq!(compared["ok"], true);
    assert!(compared.get("audio_base64").is_none());
    assert_eq!(compared["local_file"], true);
    assert_eq!(compared["reel_gap_ms"], 250);
    assert_eq!(
        compared["warnings"],
        json!(["include_audio_ignored_local_files_only"])
    );
    assert_eq!(compared["request_id"], "round 01");
    let groups = compared["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 3);
    let ids: Vec<&str> = groups
        .iter()
        .map(|group| group["group_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["reference", "C1", "C2"]);
    for group in groups {
        assert!(group.get("audio_base64").is_none());
        assert_eq!(group["frames"], 800);
        assert_eq!(group["sample_rate"], 8000);
        assert_eq!(group["channels"], 2);
        assert_eq!(
            group["bytes"],
            json!(fs::read(group["path"].as_str().unwrap()).unwrap().len() as u64)
        );
        assert!(group["sha256"].as_str().unwrap().len() == 64);
    }
    assert_eq!(groups[0]["reel_start_frame"], 0);
    assert_eq!(groups[1]["reel_start_frame"], 2_800);
    assert_eq!(groups[2]["reel_start_frame"], 5_600);
    assert_eq!(compared["reel_frames"], 6_400);
    let job_dir = compared["job_dir"].as_str().unwrap();
    assert_eq!(
        groups[0]["path"],
        json!(workspace::path_string(&Path::new(job_dir).join("01.wav")))
    );
    let reel_path = compared["reel_path"].as_str().unwrap();
    let expected_reel = workspace::path_string(&Path::new(job_dir).join("reel.wav"));
    assert_eq!(reel_path, expected_reel.as_str());
    let reel_reader = hound::WavReader::open(reel_path).unwrap();
    assert_eq!(reel_reader.spec().sample_rate, 8000);
    assert_eq!(reel_reader.spec().channels, 2);
    assert_eq!(reel_reader.spec().sample_format, hound::SampleFormat::Float);
    assert_eq!(reel_reader.into_samples::<f32>().count() as u64, 6_400 * 2);

    let manifest_path = compared["manifest_path"].as_str().unwrap();
    let manifest: Value = serde_json::from_slice(&fs::read(manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["schema"], "hfs-preview-manifest-v1");
    assert_eq!(manifest["kind"], "compare_preview");
    assert_eq!(manifest["revision"], "rev-compare");
    assert_eq!(manifest["request_id"], "round 01");
    assert_eq!(manifest["files"].as_array().unwrap().len(), 3);
    for (index, group) in groups.iter().enumerate() {
        assert_eq!(manifest["files"][index]["group_id"], group["group_id"]);
        assert_eq!(manifest["files"][index]["path"], group["path"]);
        assert_eq!(manifest["files"][index]["sha256"], group["sha256"]);
        assert_eq!(
            manifest["files"][index]["reel_start_frame"],
            group["reel_start_frame"]
        );
    }
    assert_eq!(manifest["reel"]["path"], reel_path);
    assert_eq!(manifest["reel"]["frames"], 6_400);
    assert_eq!(manifest["reel"]["gap_ms"], 250);
    assert_eq!(manifest["reel"]["gap_frames"], 2_000);
    assert!(manifest.get("audio_base64").is_none());
}
