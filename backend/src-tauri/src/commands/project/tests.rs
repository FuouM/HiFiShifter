use super::{
    project_save_filters, resolve_project_save_path, resolve_save_dialog_format,
    save_project_archive_to_zip_inner, ProjectSaveFormat,
};
use crate::state::{AppState, HistoryOp};
use hifishifter_kernel::sync::MutexExt;

#[test]
fn explicit_save_format_validates_and_completes_extensions() {
    let path = resolve_project_save_path(
        std::path::PathBuf::from("example-project"),
        ProjectSaveFormat::Json,
    )
    .expect("extension should be added");
    assert_eq!(
        path.extension().and_then(|value| value.to_str()),
        Some("json")
    );

    assert!(resolve_project_save_path(
        std::path::PathBuf::from("example-project.hsp"),
        ProjectSaveFormat::Hshp,
    )
    .is_ok());
    assert_eq!(
        resolve_project_save_path(
            std::path::PathBuf::from("example-project.zip"),
            ProjectSaveFormat::Json,
        )
        .expect_err("format/extension mismatch"),
        "format_extension_mismatch"
    );
    assert_eq!(
        resolve_project_save_path(
            std::path::PathBuf::from("example-project.txt"),
            ProjectSaveFormat::Hshp,
        )
        .expect_err("unsupported extension"),
        "unsupported_project_extension"
    );
}

#[test]
fn a_missing_save_format_offers_every_project_format() {
    // Plain save / save-as presets no format: the dialog must list every savable type
    // (rfd merges all filter extensions into allowedFileTypes, so all three are reachable).
    let filters = project_save_filters(None);
    assert_eq!(filters.len(), 3);
    assert_eq!(filters[0], ("HiFiShifter Project", &["hshp", "hsp"][..]));
    assert_eq!(filters[1], ("JSON Project", &["json"][..]));
    assert_eq!(filters[2], ("Archive Zip", &["zip"][..]));

    // Default = format not locked; the chosen path's extension decides.
    assert_eq!(resolve_save_dialog_format(None), Ok(None));
    assert_eq!(
        resolve_save_dialog_format(Some("json")),
        Ok(Some(ProjectSaveFormat::Json))
    );
    assert_eq!(
        resolve_save_dialog_format(Some(" ZIP ")),
        Ok(Some(ProjectSaveFormat::Zip))
    );
    // An unknown format stays a hard error; it must not silently fall back to `.hshp`.
    assert_eq!(resolve_save_dialog_format(Some("wav")), Err(()));
}

#[test]
fn an_explicit_save_format_keeps_a_single_filter() {
    assert_eq!(
        project_save_filters(Some(ProjectSaveFormat::Json)),
        vec![("JSON Project", &["json"][..])]
    );
}

#[test]
fn zip_archive_embeds_undo_history_next_to_the_project_file() {
    // Save-as zip: the undo history goes inside the archive next to the embedded project file
    // (`<name>.hshp-UNDO`), not outside it.
    let state = AppState::default();
    // The per-project switch (default on; set explicitly to pin the semantics) decides whether
    // UNDO data is written.
    {
        let mut p = state.project.lock_or_recover();
        p.save_undo_history = true;
    }
    {
        let tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, HistoryOp::AddClip);
    }

    let dir =
        std::env::temp_dir().join(format!("hifishifter_zip_undo_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let zip_path = dir.join("My Song.zip");
    save_project_archive_to_zip_inner(&state, &zip_path).expect("archive save");

    let file = std::fs::File::open(&zip_path).expect("open zip");
    let mut archive = zip::ZipArchive::new(file).expect("zip archive");
    let names: Vec<String> = (0..archive.len())
        // Since zip 9, `ZipFile::name()` returns `Result<Cow<str>, ZipError>` (name decoding
        // can fail), not a plain `&str`.
        .filter_map(|index| {
            archive
                .by_index(index)
                .ok()
                .and_then(|e| e.name().ok().map(|name| name.to_string()))
        })
        .collect();
    assert!(
        names.iter().any(|name| name == "My Song.hshp"),
        "内嵌工程文件应在压缩包根: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "My Song.hshp-UNDO"),
        "操作记录应与内嵌工程文件同级: {names:?}"
    );
    assert!(
        !zip_path.with_file_name("My Song.zip-UNDO").exists(),
        "压缩包外不应再另存一份操作记录"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
