use super::{file_url, summarize, write_waveform_artifact};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "hfs-waveform-test-{label}-{}-{stamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test temp directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn writes_svg_and_json_with_expected_data() {
    let dir = TestDir::new("basic");
    let clip_id = "clip \"<one>&'";
    let preview = [0.0_f32, 0.25, 1.0, 0.5, f32::NAN, f32::INFINITY];
    let artifact =
        write_waveform_artifact(dir.path(), clip_id, &preview).expect("write waveform artifact");

    assert_eq!(artifact["format"], "svg");
    assert_eq!(artifact["points"].as_u64(), Some(preview.len() as u64));
    assert_eq!(artifact["svg_points"].as_u64(), Some(preview.len() as u64));
    assert_eq!(
        artifact["summary"]["points"].as_u64(),
        Some(preview.len() as u64)
    );
    assert_eq!(artifact["summary"]["max_abs"].as_f64(), Some(1.0));
    // Non-finite samples contribute zero but stay in the point count.
    let mean_abs = artifact["summary"]["mean_abs"].as_f64().expect("mean_abs");
    assert!((mean_abs - 1.75 / 6.0).abs() < 1e-9);
    let rms = artifact["summary"]["rms"].as_f64().expect("rms");
    let expected_rms = ((0.25_f64.powi(2) + 1.0 + 0.5_f64.powi(2)) / 6.0).sqrt();
    assert!((rms - expected_rms).abs() < 1e-9);

    let svg_path = PathBuf::from(artifact["path"].as_str().expect("svg path"));
    let json_path = PathBuf::from(artifact["json_path"].as_str().expect("json path"));
    assert!(svg_path.is_file());
    assert!(json_path.is_file());
    assert_eq!(svg_path.parent(), Some(dir.path()));
    assert_eq!(json_path.parent(), Some(dir.path()));
    assert!(artifact["url"]
        .as_str()
        .expect("svg url")
        .starts_with("file:///"));
    assert!(artifact["json_url"]
        .as_str()
        .expect("json url")
        .starts_with("file:///"));

    let svg = fs::read_to_string(&svg_path).expect("read svg");
    assert!(svg.starts_with("<svg"));
    assert!(svg.ends_with("</svg>"));
    assert!(svg.contains("xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(svg.contains("<title>clip &quot;&lt;one&gt;&amp;&apos;</title>"));
    assert!(svg.contains("aria-label=\"Waveform for clip &quot;&lt;one&gt;&amp;&apos;\""));
    assert!(svg.contains("<rect width=\"640\" height=\"96\" fill=\"#0b1020\"/>"));
    assert!(svg.contains("fill=\"none\" stroke=\"#7dd3fc\" stroke-width=\"1\""));
    assert!(svg.len() < 20_000);

    let json_text = fs::read_to_string(&json_path).expect("read json");
    let parsed: Value = serde_json::from_str(&json_text).expect("parse waveform json");
    assert_eq!(parsed["schema"], "hfs-waveform-v1");
    assert_eq!(parsed["clip_id"], clip_id);
    assert_eq!(parsed["points"].as_u64(), Some(preview.len() as u64));
    assert_eq!(parsed["summary"], artifact["summary"]);
    let values = parsed["values"].as_array().expect("values array");
    assert_eq!(values.len(), preview.len());
    assert_eq!(values[0].as_f64(), Some(0.0));
    assert_eq!(values[1].as_f64(), Some(0.25));
    assert_eq!(values[2].as_f64(), Some(1.0));
    assert_eq!(values[3].as_f64(), Some(0.5));
    assert_eq!(values[4].as_f64(), Some(0.0));
    assert_eq!(values[5].as_f64(), Some(0.0));
    for value in values {
        assert!(value.as_f64().is_some_and(f64::is_finite));
    }
}

#[test]
fn sanitizes_clip_ids_and_changes_paths_with_content() {
    let dir = TestDir::new("names");
    let first = write_waveform_artifact(dir.path(), "../../evil clip", &[0.25, 0.5])
        .expect("write first artifact");
    let second = write_waveform_artifact(dir.path(), "../../evil clip", &[0.25, 0.75])
        .expect("write second artifact");

    let first_svg = PathBuf::from(first["path"].as_str().expect("first path"));
    let second_svg = PathBuf::from(second["path"].as_str().expect("second path"));
    let first_json = PathBuf::from(first["json_path"].as_str().expect("first json"));
    let second_json = PathBuf::from(second["json_path"].as_str().expect("second json"));
    for path in [&first_svg, &second_svg, &first_json, &second_json] {
        assert!(path.is_file());
        assert_eq!(path.parent(), Some(dir.path()));
    }

    let file_name = first_svg
        .file_name()
        .and_then(|name| name.to_str())
        .expect("svg file name");
    assert!(!file_name.contains(".."));
    assert!(!file_name.contains('/'));
    assert!(!file_name.contains('\\'));
    assert!(file_name.ends_with(".svg"));
    assert_ne!(first_svg, second_svg);
    assert_ne!(first_json, second_json);
    let first_url = file_url(&first_svg);
    assert_eq!(first["url"].as_str(), Some(first_url.as_str()));

    // Empty clip IDs fall back to "clip"; empty previews still make valid files.
    let empty = write_waveform_artifact(dir.path(), "", &[]).expect("write empty preview artifact");
    assert_eq!(empty["points"].as_u64(), Some(0));
    assert_eq!(empty["svg_points"].as_u64(), Some(0));
    let empty_svg = PathBuf::from(empty["path"].as_str().expect("empty svg path"));
    let empty_name = empty_svg
        .file_name()
        .and_then(|name| name.to_str())
        .expect("empty svg name");
    assert!(empty_name.starts_with("clip_"));
    let empty_markup = fs::read_to_string(&empty_svg).expect("read empty svg");
    assert!(empty_markup.starts_with("<svg"));
    assert!(empty_markup.contains("<path d=\"\" fill=\"none\""));
}

#[test]
fn caps_svg_points_and_keeps_large_preview_small() {
    let dir = TestDir::new("large");
    let preview: Vec<f32> = (0..4096)
        .map(|index| {
            if index == 2048 {
                1.0
            } else {
                (index % 64) as f32 / 128.0
            }
        })
        .collect();
    let artifact = write_waveform_artifact(dir.path(), "large clip", &preview)
        .expect("write large preview artifact");
    assert_eq!(artifact["points"].as_u64(), Some(4096));
    assert_eq!(artifact["svg_points"].as_u64(), Some(512));
    assert_eq!(artifact["summary"]["points"].as_u64(), Some(4096));
    assert_eq!(artifact["summary"]["max_abs"].as_f64(), Some(1.0));

    let svg_path = PathBuf::from(artifact["path"].as_str().expect("svg path"));
    let svg = fs::read_to_string(&svg_path).expect("read large svg");
    assert!(svg.starts_with("<svg"));
    assert!(svg.len() < 20_000);

    let json_path = PathBuf::from(artifact["json_path"].as_str().expect("json path"));
    let json_text = fs::read_to_string(&json_path).expect("read large json");
    let parsed: Value = serde_json::from_str(&json_text).expect("parse large json");
    assert_eq!(parsed["points"].as_u64(), Some(4096));
    assert_eq!(parsed["values"].as_array().map(Vec::len), Some(4096));

    let empty = summarize(&[]);
    assert_eq!(empty["points"].as_u64(), Some(0));
    for field in ["max_abs", "mean_abs", "rms"] {
        assert_eq!(empty[field].as_f64(), Some(0.0));
    }
    let non_finite = summarize(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5]);
    assert_eq!(non_finite["points"].as_u64(), Some(4));
    assert_eq!(non_finite["max_abs"].as_f64(), Some(0.5));
    assert_eq!(non_finite["mean_abs"].as_f64(), Some(0.125));
    let rms = non_finite["rms"].as_f64().expect("rms");
    assert!(rms.is_finite());
    assert!((rms - 0.25).abs() < 1e-12);
}

#[test]
fn file_url_encodes_windows_paths_and_spaces() {
    assert_eq!(
        file_url(Path::new(r"C:\Users\Test User\波形 clip.svg")),
        "file:///C:/Users/Test%20User/%E6%B3%A2%E5%BD%A2%20clip.svg"
    );
    assert_eq!(
        file_url(Path::new(r"\\?\C:\wave form.svg")),
        "file:///C:/wave%20form.svg"
    );
    assert_eq!(
        file_url(Path::new(r"\\server\share\wave form.svg")),
        "file://server/share/wave%20form.svg"
    );
    assert_eq!(
        file_url(Path::new("/tmp/wave form.svg")),
        "file:///tmp/wave%20form.svg"
    );
}
