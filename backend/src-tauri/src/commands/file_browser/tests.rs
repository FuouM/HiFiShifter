use super::*;
use hifishifter_kernel::search::{SearchMode, SearchOptions};

/// 建一个带固定文件的临时目录。文件名刻意混合中 / 日 / 韩 / 拉丁，
/// 因为本模块的职责正是「遍历 + 匹配」，只测纯拉丁会漏掉整条转写路径。
fn fixture() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_search_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(dir.join("子目录")).expect("temp dir");
    // 两个名字含 "vocal" 的子目录：用来验证"目录结果不挤占文件结果名额"。
    std::fs::create_dir_all(dir.join("vocal_takes")).expect("temp dir");
    std::fs::create_dir_all(dir.join("vocal_alt")).expect("temp dir");
    for name in [
        "主歌_vocal01.wav",
        "主歌_vocal02.wav",
        "副歌.wav",
        "ボーカル.wav",
        "한국어.wav",
        "vocal_take.wav",
        "readme.txt",
    ] {
        std::fs::write(dir.join(name), b"x").expect("write file");
    }
    // 隐藏文件必须被跳过（与改动前一致）。
    std::fs::write(dir.join(".hidden.wav"), b"x").expect("write hidden");
    std::fs::write(dir.join("子目录").join("深处的主歌.wav"), b"x").expect("write nested");
    dir
}

fn names(entries: &[FileEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.name.as_str()).collect()
}

fn search(dir: &std::path::Path, query: &str, options: Option<SearchOptions>) -> Vec<FileEntry> {
    search_files_recursive(
        dir.to_string_lossy().into_owned(),
        query.to_string(),
        options,
    )
    .expect("search")
}

#[test]
fn default_options_match_pinyin() {
    let dir = fixture();
    let hits = search(&dir, "zhuge", None);
    // 主形态命中优先：两条「主歌」都在，嵌套的那条也算。
    assert!(
        names(&hits).contains(&"主歌_vocal01.wav"),
        "命中: {:?}",
        names(&hits)
    );
    assert!(
        names(&hits).contains(&"深处的主歌.wav"),
        "命中: {:?}",
        names(&hits)
    );
    // 不含「主歌」读音的文件不得混进来。
    assert!(!names(&hits).contains(&"readme.txt"));
}

#[test]
fn initials_and_romaji_and_choseong() {
    let dir = fixture();
    assert!(names(&search(&dir, "zg", None)).contains(&"主歌_vocal01.wav"));
    assert!(names(&search(&dir, "bokaru", None)).contains(&"ボーカル.wav"));
    assert!(names(&search(&dir, "hg", None)).contains(&"한국어.wav"));
}

#[test]
fn literal_still_wins_and_hidden_files_are_skipped() {
    let dir = fixture();
    let hits = search(&dir, "vocal", None);
    assert!(names(&hits).contains(&"vocal_take.wav"));
    assert!(names(&hits).contains(&"主歌_vocal01.wav"));
    assert!(!names(&hits).contains(&".hidden.wav"));
    // 匹配的是 stem：扩展名不参与。
    assert!(!names(&search(&dir, "txt", None)).contains(&"readme.txt"));
}

#[test]
fn match_info_is_reported_for_explainability() {
    let dir = fixture();
    let hits = search(&dir, "zhuge", None);
    let entry = hits
        .iter()
        .find(|entry| entry.name == "主歌_vocal01.wav")
        .expect("命中");
    let info = entry.match_info.as_ref().expect("转写命中应带说明");
    assert_eq!(
        info.kind,
        hifishifter_kernel::search::matcher::MatchKind::Pinyin
    );
    assert_eq!(info.form, "zhuge");
}

#[test]
fn off_mode_is_literal_only() {
    let dir = fixture();
    let options = Some(SearchOptions {
        mode: Some(SearchMode::Off),
        ..SearchOptions::default()
    });
    assert!(search(&dir, "zhuge", options.clone()).is_empty());
    assert!(!search(&dir, "vocal", options).is_empty());
}

#[test]
fn empty_query_returns_files_only() {
    let dir = fixture();
    let hits = search(&dir, "", None);
    assert!(names(&hits).contains(&"readme.txt"));
    // 递归搜索只返回**文件**：目录只被用来深入遍历，不进结果集
    // （与改动前一致，也是「搜到的东西都能拖进时间轴」的前提）。
    assert!(!names(&hits).contains(&"子目录"));
    assert!(names(&hits).contains(&"深处的主歌.wav"));
}

#[test]
fn relevance_order_puts_the_prefix_match_first() {
    let dir = fixture();
    let hits = search(&dir, "zhuge", None);
    // 「主歌…」开头的两条走全拼前缀档；嵌套的「深处的主歌」只走子串档，
    // 因此必须排在其后。
    let first_nested = hits.iter().position(|entry| entry.name == "深处的主歌.wav");
    let last_prefix = hits
        .iter()
        .rposition(|entry| entry.name.starts_with("主歌"));
    assert!(last_prefix < first_nested, "命中顺序: {:?}", names(&hits));
}

#[test]
fn max_results_is_respected() {
    let dir = fixture();
    let options = Some(SearchOptions {
        max_results: Some(2),
        ..SearchOptions::default()
    });
    assert_eq!(search(&dir, "zhuge", options).len(), 2);
}

#[test]
fn dirs_are_returned_only_when_asked() {
    let dir = fixture();
    // 缺省（含所有既有调用方）：结果里没有目录 —— 既有行为不得回退。
    assert!(!names(&search(&dir, "vocal", None)).contains(&"vocal_takes"));

    let with_dirs = search(
        &dir,
        "vocal",
        Some(SearchOptions {
            include_dirs: Some(true),
            ..SearchOptions::default()
        }),
    );
    assert!(
        names(&with_dirs).contains(&"vocal_takes"),
        "开启后应出现目录: {:?}",
        names(&with_dirs)
    );
    assert!(names(&with_dirs).contains(&"vocal_alt"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dir_results_carry_dir_shaped_metadata() {
    let dir = fixture();
    let hits = search(
        &dir,
        "vocal",
        Some(SearchOptions {
            include_dirs: Some(true),
            ..SearchOptions::default()
        }),
    );
    let folder = hits
        .iter()
        .find(|entry| entry.name == "vocal_takes")
        .expect("目录命中");
    assert!(folder.is_dir);
    // 与 list_directory 对目录的产出逐字段一致：没有大小、没有扩展名。
    assert!(folder.size.is_none());
    assert!(folder.extension.is_none());
    assert!(Path::new(&folder.path).is_dir());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dir_results_do_not_consume_the_file_budget() {
    let dir = fixture();
    let hits = search(
        &dir,
        "vocal",
        Some(SearchOptions {
            max_results: Some(2),
            include_dirs: Some(true),
            ..SearchOptions::default()
        }),
    );
    // 文件仍拿满 2 个名额；目录另占一条通道（上限 MAX_DIR_RESULTS）。
    assert_eq!(hits.iter().filter(|entry| !entry.is_dir).count(), 2);
    assert_eq!(hits.iter().filter(|entry| entry.is_dir).count(), 2);
    // 目录排在文件之前（与 foldersFirst 的默认一致）。
    assert!(hits[0].is_dir, "目录应排在结果前面: {:?}", names(&hits));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn include_hidden_aligns_search_with_directory_listing() {
    let dir = fixture();
    // 默认与 list_directory 同口径：点开头的隐藏项不出现在结果里。
    assert!(!names(&search(&dir, "hidden", None)).contains(&".hidden.wav"));
    let all = search(
        &dir,
        "hidden",
        Some(SearchOptions {
            include_hidden: Some(true),
            ..SearchOptions::default()
        }),
    );
    assert!(
        names(&all).contains(&".hidden.wav"),
        "开启后应能搜到隐藏项: {:?}",
        names(&all)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn computer_virtual_path_lists_drives() {
    // 「计算机」哨兵不落在真实文件系统上，list_directory 必须拦截并返回盘符。
    let entries = list_directory(COMPUTER_VIRTUAL_PATH.to_string(), None).expect("computer level");
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    #[cfg(windows)]
    assert!(
        !names.is_empty(),
        "Windows 必须至少列出一个盘符，实际: {names:?}"
    );
    for entry in &entries {
        assert!(entry.is_dir, "盘符应表现为目录: {}", entry.name);
        // path 必须能被再次 list_directory（从「计算机」进入盘符）。
        assert!(
            Path::new(&entry.path).is_dir(),
            "盘符路径应有效: {}",
            entry.path
        );
    }
}

#[test]
fn hidden_files_are_listed_only_when_asked() {
    let dir = fixture();
    let visible = list_directory(dir.to_string_lossy().into_owned(), None).expect("list");
    assert!(
        !names(&visible).contains(&".hidden.wav"),
        "默认不列出隐藏文件"
    );

    let all = list_directory(
        dir.to_string_lossy().into_owned(),
        Some(ListDirectoryOptions {
            include_hidden: true,
        }),
    )
    .expect("list with hidden");
    assert!(names(&all).contains(&".hidden.wav"), "开启后应列出隐藏文件");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn entry_name_validation_rejects_paths_and_reserved_names() {
    assert_eq!(
        validate_entry_name("  take 01.wav  ").unwrap(),
        "take 01.wav"
    );
    // 首尾空格是**修掉**而不是拒绝：用户从别处粘贴过来的名字常带尾随空格，
    // 而 Windows 本来就会把尾随空格吞掉 —— 拒绝它只会让人困惑。
    assert_eq!(validate_entry_name("trailing ").unwrap(), "trailing");
    for bad in [
        "",
        "   ",
        ".",
        "..",
        "a/b.wav",
        "a\\b.wav",
        "a:b.wav",
        "a*b.wav",
        "a?b.wav",
        "a|b.wav",
        "trailing.",
        "CON",
        "con.txt",
        "LPT9",
    ] {
        assert!(validate_entry_name(bad).is_err(), "应拒绝非法名: {bad:?}");
    }
}

#[test]
fn create_and_rename_and_delete_round_trip() {
    let dir = fixture();
    let root = dir.to_string_lossy().into_owned();

    // 新建：成功，且拒绝重名。
    let created = create_directory(root.clone(), "新目录".to_string(), None).expect("create");
    assert!(Path::new(&created).is_dir());
    assert_eq!(
        create_directory(root.clone(), "新目录".to_string(), None),
        Err("name_exists".to_string())
    );

    // 重命名：文件换名后旧路径消失、新路径存在。
    let source = dir.join("readme.txt").to_string_lossy().into_owned();
    let renamed = rename_path(source.clone(), "README.md".to_string(), None).expect("rename");
    assert!(Path::new(&renamed).is_file());
    assert!(!Path::new(&source).exists());

    // 重命名到已存在的名字必须被拒（否则会静默覆盖）。
    let other = dir.join("副歌.wav").to_string_lossy().into_owned();
    assert_eq!(
        rename_path(other, "README.md".to_string(), None),
        Err("name_exists".to_string())
    );

    // 删除（永久，避免测试往用户回收站里塞东西）。
    let result = delete_paths(vec![renamed.clone()], true, None);
    assert_eq!(result["ok"], serde_json::json!(true));
    assert_eq!(result["deleted"], serde_json::json!(1));
    assert!(!Path::new(&renamed).exists());

    // 不存在的路径计入失败，但其余项仍然照常删除。
    let result = delete_paths(
        vec![
            dir.join("副歌.wav").to_string_lossy().into_owned(),
            dir.join("does-not-exist.wav")
                .to_string_lossy()
                .into_owned(),
        ],
        true,
        None,
    );
    assert_eq!(result["ok"], serde_json::json!(false));
    assert_eq!(result["deleted"], serde_json::json!(1));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 删除**目录**：整棵子树都要消失，同级条目不受影响。
///
/// 【为什么要单独测目录】此前只测了文件 —— 而目录走的是另一条分支
/// （`remove_dir_all` / 回收站），且文件浏览器里"删除文件夹"正是用户最常做、
/// 最容易出问题的一步。
#[test]
fn delete_paths_removes_a_directory_tree() {
    let root = std::env::temp_dir().join(format!(
        "hifishifter_delete_dir_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let sub = root.join("Sub");
    std::fs::create_dir_all(sub.join("Deep")).expect("tree");
    std::fs::write(sub.join("Deep").join("a.wav"), b"x").expect("write");
    std::fs::write(root.join("keep.wav"), b"x").expect("write");

    let result = delete_paths(vec![sub.to_string_lossy().into_owned()], true, None);
    assert_eq!(result["ok"], serde_json::json!(true));
    assert_eq!(result["deleted"], serde_json::json!(1));
    assert!(!sub.exists(), "子目录整棵应被删除");
    assert!(root.join("keep.wav").exists(), "同级文件不应受影响");

    // 不存在的路径必须报失败而不是静默成功（否则界面会显示"删除成功"但什么都没发生）。
    let missing = delete_paths(vec![sub.to_string_lossy().into_owned()], true, None);
    assert_eq!(missing["ok"], serde_json::json!(false));
    assert_eq!(missing["deleted"], serde_json::json!(0));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn write_operations_refuse_the_computer_sentinel() {
    assert!(create_directory(COMPUTER_VIRTUAL_PATH.to_string(), "x".to_string(), None).is_err());
    assert!(rename_path(COMPUTER_VIRTUAL_PATH.to_string(), "x".to_string(), None).is_err());
    // 哨兵不是真实路径，删除时直接跳过、不报成功也不报失败。
    let result = delete_paths(vec![COMPUTER_VIRTUAL_PATH.to_string()], true, None);
    assert_eq!(result["ok"], serde_json::json!(true));
    assert_eq!(result["deleted"], serde_json::json!(0));
}

// ── 目录导入：枚举 ──────────────────────────────────────────────────

/// 目录枚举用的临时树：
/// ```text
/// root/
///   a.wav  b.mp3  notes.txt  .hidden.wav
///   Sub/  c.flac  Deep/  d.wav
///   Empty/
/// ```
fn folder_fixture() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_collect_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(dir.join("Sub").join("Deep")).expect("temp dir");
    std::fs::create_dir_all(dir.join("Empty")).expect("temp dir");
    for name in ["a.wav", "b.mp3", "notes.txt", ".hidden.wav"] {
        std::fs::write(dir.join(name), b"x").expect("write");
    }
    std::fs::write(dir.join("Sub").join("c.flac"), b"x").expect("write");
    std::fs::write(dir.join("Sub").join("Deep").join("d.wav"), b"x").expect("write");
    dir
}

fn scan(dirs: Vec<String>, options: CollectFolderMediaOptions) -> FolderMediaScan {
    collect_folder_media(dirs, Some(options))
}

fn labels(scan: &FolderMediaScan) -> Vec<&str> {
    scan.groups
        .iter()
        .map(|group| group.label.as_str())
        .collect()
}

#[test]
fn non_recursive_scan_takes_only_direct_media() {
    let dir = folder_fixture();
    let result = scan(
        vec![dir.to_string_lossy().into_owned()],
        CollectFolderMediaOptions::default(),
    );
    assert_eq!(result.groups.len(), 1, "非递归只产出顶层一组");
    let group = &result.groups[0];
    assert_eq!(group.label, dir.file_name().unwrap().to_string_lossy());
    let mut found: Vec<&str> = group
        .paths
        .iter()
        .map(|p| Path::new(p).file_name().unwrap().to_str().unwrap())
        .collect();
    found.sort();
    // 只收媒体文件：`notes.txt` 与点开头的隐藏项都不在内。
    assert_eq!(found, vec!["a.wav", "b.mp3"]);
    assert_eq!(result.total_files, 2);
    // has_subdirs 在**非递归**时也要给出 —— 前端据此决定要不要展示递归选项。
    assert!(group.has_subdirs);
    assert!(!result.truncated);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recursive_scan_nests_labels_by_relative_path() {
    let dir = folder_fixture();
    let root_name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let result = scan(
        vec![dir.to_string_lossy().into_owned()],
        CollectFolderMediaOptions {
            recursive: true,
            ..Default::default()
        },
    );
    let found = labels(&result);
    // 子目录用相对路径作 label（前端据此建轨道树），并保持 DFS 顺序。
    assert!(found.contains(&root_name.as_str()), "顶层组: {found:?}");
    assert!(
        found.contains(&format!("{root_name}/Sub").as_str()),
        "子目录组: {found:?}"
    );
    assert!(
        found.contains(&format!("{root_name}/Sub/Deep").as_str()),
        "更深一层用完整相对路径: {found:?}"
    );
    // 空目录也成组（它自己有 has_subdirs=false，但仍是"这个文件夹存在"的事实）。
    assert!(found.contains(&format!("{root_name}/Empty").as_str()));
    assert_eq!(result.total_files, 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scan_respects_max_files_and_reports_truncation() {
    let dir = folder_fixture();
    let result = scan(
        vec![dir.to_string_lossy().into_owned()],
        CollectFolderMediaOptions {
            recursive: true,
            max_files: Some(1),
            include_hidden: false,
        },
    );
    assert_eq!(result.total_files, 1);
    // 截断必须显式回传：静默截断在导入场景里等于数据丢失。
    assert!(result.truncated);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scan_includes_hidden_only_when_asked() {
    let dir = folder_fixture();
    let root = dir.to_string_lossy().into_owned();
    let hidden = |recursive: bool| {
        scan(
            vec![root.clone()],
            CollectFolderMediaOptions {
                recursive,
                include_hidden: true,
                max_files: None,
            },
        )
        .total_files
    };
    assert_eq!(hidden(false), 3, "开启后应多出 .hidden.wav");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scan_rejects_drive_roots_and_non_directories() {
    let dir = folder_fixture();
    let file = dir.join("a.wav").to_string_lossy().into_owned();
    let missing = dir.join("nope").to_string_lossy().into_owned();
    #[cfg(windows)]
    let roots = vec!["C:\\".to_string()];
    #[cfg(not(windows))]
    let roots = vec!["/".to_string()];
    let result = scan(
        vec![
            file.clone(),
            missing.clone(),
            COMPUTER_VIRTUAL_PATH.to_string(),
        ]
        .into_iter()
        .chain(roots)
        .collect(),
        CollectFolderMediaOptions::default(),
    );
    assert!(result.groups.is_empty(), "全部应被拒绝");
    let reasons: Vec<(&str, &str)> = result
        .rejected
        .iter()
        .map(|entry| (entry.path.as_str(), entry.reason.as_str()))
        .collect();
    assert!(reasons.contains(&(file.as_str(), "not_a_directory")));
    assert!(reasons.contains(&(missing.as_str(), "not_found")));
    assert!(reasons.contains(&(COMPUTER_VIRTUAL_PATH, "virtual_path")));
    // 盘符根：递归开启时扫整个盘，必须挡在最前面。
    assert!(
        reasons.iter().any(|(_, reason)| *reason == "drive_root"),
        "盘符根应被拒: {reasons:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stat_paths_reports_type_and_existence() {
    let dir = folder_fixture();
    let dir_path = dir.to_string_lossy().into_owned();
    let file_path = dir.join("a.wav").to_string_lossy().into_owned();
    let missing_path = dir.join("nope").to_string_lossy().into_owned();
    let stats = stat_paths(vec![
        dir_path.clone(),
        file_path.clone(),
        missing_path.clone(),
    ]);
    assert_eq!(stats.len(), 3);
    assert!(stats[0].exists && stats[0].is_dir, "目录");
    assert!(stats[1].exists && !stats[1].is_dir, "文件");
    assert!(!stats[2].exists, "不存在的路径");
    let _ = std::fs::remove_dir_all(&dir);
}

// ── 扩展名白名单：三处对齐 ──────────────────────────────────────────

/// 从 `export const NAME = new Set([ ... ]);` 里取出字符串字面量。
fn extract_string_set(source: &str, marker: &str) -> Vec<String> {
    let start = source
        .find(marker)
        .unwrap_or_else(|| panic!("找不到 {marker}"));
    let rest = &source[start..];
    let open = rest.find('[').expect("缺少 [");
    let close = rest[open..].find(']').expect("缺少 ]");
    rest[open + 1..open + close]
        .split(',')
        .filter_map(|piece| {
            let piece = piece.trim().strip_prefix('"')?;
            Some(piece[..piece.find('"')?].to_string())
        })
        .collect()
}

/// 从 `const NAME =\n    /\.(a|b|c)$/i;` 里取出竖线分隔的扩展名。
fn extract_regex_alternation(source: &str, marker: &str) -> Vec<String> {
    let start = source
        .find(marker)
        .unwrap_or_else(|| panic!("找不到 {marker}"));
    let rest = &source[start..];
    let open = rest.find(r"/\.(").expect("缺少正则前缀") + 4;
    let close = rest[open..].find(')').expect("缺少正则后缀");
    rest[open..open + close]
        .split('|')
        .map(|piece| piece.trim().to_string())
        .collect()
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values.dedup();
    values
}

/// Rust 的媒体扩展名表必须与前端**唯一来源**一致。
///
/// 【为什么值得一个跨语言测试】枚举出的路径随后交给前端的导入流程。这份名单比
/// 前端宽，用户就会"导入一个不认识的格式然后失败"；比前端窄，文件浏览器里能拖的
/// 文件、拖文件夹时却被漏掉。直接读 TS 源码比对是唯一能挡住漂移的办法。
///
/// 【为什么查的是内核那份】目录扫描（`folder_scan`）住在内核里，独立 App 与 ARA
/// 插件共用它；内核的 `AUDIO_EXTENSIONS ∪ VIDEO_EXTENSIONS` 就是这条链上唯一的
/// 名单。这条断言因此同时守住两个产品的枚举口径。
#[test]
fn media_extensions_match_frontend() {
    let source = include_str!("../../../../../frontend/src/features/fileBrowser/fileKinds.ts");
    let expected = sorted(
        extract_string_set(source, "export const AUDIO_EXTENSIONS")
            .into_iter()
            .chain(extract_string_set(source, "export const VIDEO_EXTENSIONS"))
            .collect(),
    );
    let actual = sorted(
        hifishifter_kernel::media::AUDIO_EXTENSIONS
            .iter()
            .chain(hifishifter_kernel::media::VIDEO_EXTENSIONS)
            .map(|s| s.to_string())
            .collect(),
    );
    assert_eq!(
        actual, expected,
        "内核 AUDIO_EXTENSIONS ∪ VIDEO_EXTENSIONS 与 fileKinds.ts 漂移了"
    );
}

/// `fileKinds.ts` 是唯一来源，但 `timeline/dnd.ts` 另抄了一份正则。
/// 这条断言挡住那份副本悄悄漂移。
#[test]
fn frontend_kind_lists_agree_with_drop_admission() {
    let kinds = include_str!("../../../../../frontend/src/features/fileBrowser/fileKinds.ts");
    let dnd = include_str!("../../../../../frontend/src/components/layout/timeline/dnd.ts");
    let from_kinds = sorted(
        extract_string_set(kinds, "export const AUDIO_EXTENSIONS")
            .into_iter()
            .chain(extract_string_set(kinds, "export const VIDEO_EXTENSIONS"))
            .collect(),
    );
    let from_dnd = sorted(
        extract_regex_alternation(dnd, "const AUDIO_FILE_RE")
            .into_iter()
            .chain(extract_regex_alternation(dnd, "const VIDEO_FILE_RE"))
            .collect(),
    );
    assert_eq!(
        from_kinds, from_dnd,
        "fileKinds.ts 与 timeline/dnd.ts 的媒体扩展名白名单漂移了"
    );
}
