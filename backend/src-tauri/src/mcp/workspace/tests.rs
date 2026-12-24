use super::*;
use serde_json::json;

fn set_request(path: &Path) -> WorkspaceRequest {
    WorkspaceRequest {
        path: Some(path.to_string_lossy().into_owned()),
        clear: None,
    }
}

fn allow_dir(control: &McpControl, dir: &Path) {
    let canonical = fs::canonicalize(dir).unwrap();
    control.set_permissions(crate::mcp::McpPermissions {
        file_roots: vec![canonical],
        ..Default::default()
    });
}

#[test]
fn workspace_defaults_to_private_root_and_reports_local_only() {
    let control = McpControl::default();
    let session = control.default_session();
    let value = status(&control, &session);
    assert_eq!(value["ok"], true);
    assert_eq!(value["configured"], false);
    assert_eq!(value["path"], Value::Null);
    assert_eq!(value["undoable"], false);
    assert_eq!(value["local_file_only"], true);
    let expected = path_safety::private_root();
    assert_eq!(value["effective_root"], json!(path_string(&expected)));
    assert_eq!(
        value["preview_dir"],
        json!(path_string(&expected.join("previews")))
    );
    assert_eq!(
        value["waveform_dir"],
        json!(path_string(&expected.join("waveforms")))
    );
}

#[test]
fn workspace_set_and_clear_validate_paths_and_keep_files() {
    let control = McpControl::default();
    let session = control.default_session();
    let dir = tempfile::tempdir().unwrap();
    allow_dir(&control, dir.path());
    let target = dir.path().join("工作 区");

    let result = execute(&control, &session, &set_request(&target)).unwrap();
    let canonical = fs::canonicalize(&target).unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(result["configured"], true);
    assert_eq!(result["path"], json!(path_string(&canonical)));
    assert_eq!(result["effective_root"], json!(path_string(&canonical)));
    assert_eq!(result["undoable"], false);
    assert_eq!(result["local_file_only"], true);
    assert!(target.is_dir());

    let preview = preview_dir(&control, &session).unwrap();
    assert!(preview.is_dir());
    assert_eq!(preview, canonical.join("previews"));
    let waveform = waveform_dir(&control, &session).unwrap();
    assert!(waveform.is_dir());
    assert_eq!(waveform, canonical.join("waveforms"));

    let marker = target.join("keep.txt");
    fs::write(&marker, b"keep").unwrap();
    let cleared = execute(
        &control,
        &session,
        &WorkspaceRequest {
            path: None,
            clear: Some(true),
        },
    )
    .unwrap();
    assert_eq!(cleared["configured"], false);
    assert_eq!(cleared["path"], Value::Null);
    assert!(
        marker.is_file(),
        "clearing the workspace must not delete files"
    );

    let relative = execute(
        &control,
        &session,
        &WorkspaceRequest {
            path: Some("relative/dir".into()),
            clear: None,
        },
    )
    .unwrap_err();
    assert_eq!(relative.code, "MCP_PATH_NOT_ALLOWED");
    assert_eq!(relative.details.unwrap()["reason"], "relative_path");

    let conflict = execute(
        &control,
        &session,
        &WorkspaceRequest {
            path: Some(target.to_string_lossy().into_owned()),
            clear: Some(true),
        },
    )
    .unwrap_err();
    assert_eq!(conflict.code, "INVALID_ARGUMENT");
}

#[test]
fn workspace_sanitization_and_job_directories_stay_contained() {
    let control = McpControl::default();
    let session = control.default_session();
    let dir = tempfile::tempdir().unwrap();
    allow_dir(&control, dir.path());
    execute(&control, &session, &set_request(dir.path())).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();

    let evil = sanitize_component("..\\..\\逃逸/组 1", "fallback", MAX_COMPONENT_CHARS);
    assert!(!evil.contains('/'));
    assert!(!evil.contains('\\'));
    assert_eq!(Path::new(&evil).components().count(), 1);
    assert!(evil.contains("组 1"));
    assert_eq!(
        sanitize_component("..", "fallback", MAX_COMPONENT_CHARS),
        "fallback"
    );
    assert_eq!(
        sanitize_component("CON", "fallback", MAX_COMPONENT_CHARS),
        "_CON"
    );
    assert_eq!(
        sanitize_component(&"a".repeat(120), "fallback", MAX_COMPONENT_CHARS)
            .chars()
            .count(),
        MAX_COMPONENT_CHARS
    );

    let workspace = PreviewWorkspace {
        directory: dir.path().to_string_lossy().into_owned(),
        request_id: Some("../line 07".into()),
        reel: Some(true),
    };
    let first = prepare_job(&control, &session, Some(&workspace)).unwrap();
    let second = prepare_job(&control, &session, Some(&workspace)).unwrap();
    assert!(first.job_dir.is_dir());
    assert_eq!(first.job_dir.parent(), Some(root.as_path()));
    assert_ne!(first.job_dir, second.job_dir);
    let first_name = first
        .job_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(first_name.starts_with("job-"));
    assert!(!first_name.contains('/') && !first_name.contains('\\'));
    assert_eq!(first.manifest_path, first.job_dir.join("manifest.json"));
    assert_eq!(first.directory, path_string(&root));
    assert_eq!(first.request_id.as_deref(), Some("../line 07"));
    assert!(first.reel);

    // Dropping an uncommitted job removes only the fresh job folder.
    let first_path = first.job_dir.clone();
    let second_path = second.job_dir.clone();
    drop(first);
    assert!(!first_path.exists());
    assert!(second_path.is_dir());
    drop(second);
    assert!(!second_path.exists());
    assert!(root.is_dir());

    let default_job = prepare_job(&control, &session, None).unwrap();
    let previews = root.join("previews");
    assert_eq!(default_job.directory, path_string(&previews));
    assert_eq!(default_job.job_dir.parent(), Some(previews.as_path()));
    assert!(!default_job.reel);
    assert_eq!(default_job.request_id, None);
    let manifest = json!({ "schema": "hfs-preview-manifest-v1", "files": [] });
    write_json_atomic(&default_job.job_dir, &default_job.manifest_path, &manifest).unwrap();
    let stored: Value =
        serde_json::from_slice(&fs::read(&default_job.manifest_path).unwrap()).unwrap();
    assert_eq!(stored["schema"], "hfs-preview-manifest-v1");

    let relative = PreviewWorkspace {
        directory: "relative/path".into(),
        request_id: None,
        reel: None,
    };
    let error = prepare_job(&control, &session, Some(&relative)).unwrap_err();
    assert_eq!(error.code, "MCP_PATH_NOT_ALLOWED");
    assert_eq!(error.details.unwrap()["reason"], "relative_path");
}
