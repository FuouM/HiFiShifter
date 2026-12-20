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
    // 普通保存 / 另存为不预设格式：对话框必须列出全部可保存类型。
    // macOS 的 NSSavePanel 没有"文件类型"下拉框，但 rfd 会把所有过滤器的扩展名
    // 合并进 allowedFileTypes，因此三项都可达。
    let filters = project_save_filters(None);
    assert_eq!(filters.len(), 3);
    assert_eq!(filters[0], ("HiFiShifter Project", &["hshp", "hsp"][..]));
    assert_eq!(filters[1], ("JSON Project", &["json"][..]));
    assert_eq!(filters[2], ("Archive Zip", &["zip"][..]));

    // 缺省 = 不锁定格式，最终由所选路径的扩展名决定。
    assert_eq!(resolve_save_dialog_format(None), Ok(None));
    assert_eq!(
        resolve_save_dialog_format(Some("json")),
        Ok(Some(ProjectSaveFormat::Json))
    );
    assert_eq!(
        resolve_save_dialog_format(Some(" ZIP ")),
        Ok(Some(ProjectSaveFormat::Zip))
    );
    // 未知格式仍是硬错误，不能悄悄退化成 `.hshp`。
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
    // 另存为 zip 时，操作记录必须打进压缩包内、与内嵌工程文件同级
    // （`<工程名>.hshp-UNDO`），而不是留在压缩包外面。
    let state = AppState::default();
    // 工程级开关（默认开启；显式置位以锁定语义）决定是否写出 UNDO 数据。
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
        // zip 9 起 `ZipFile::name()` 返回 `Result<Cow<str>, ZipError>`
        // （文件名解码可能失败），不再是无条件 `&str`。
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
