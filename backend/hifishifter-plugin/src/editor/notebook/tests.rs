use super::*;

fn scratch(tag: &str) -> NotebookStore {
    let dir = std::env::temp_dir().join(format!("hfs-notebook-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    NotebookStore::new(dir)
}

/// 附件写入 → 列出 → 读回 → 删除，全程经过磁盘。
///
/// 【为什么要走真文件】这一层的全部价值就是"关窗后还在"。只测内存映射等于
/// 没测到持久化，而症状恰恰是"面板看起来能用、重开是空的"。
#[test]
fn assets_survive_a_round_trip_through_disk() {
    let store = scratch("roundtrip");
    let payload = B64.encode(b"hello notebook");
    store
        .put_asset("asset-1", "image", "png", Some("image/png"), &payload, None)
        .unwrap();

    let listed = store.list_assets();
    assert_eq!(listed["assets"].as_array().unwrap().len(), 1);
    assert_eq!(listed["assets"][0]["id"], "asset-1");
    assert_eq!(listed["assets"][0]["hasData"], true);
    assert_eq!(listed["assets"][0]["byteLen"], 14);

    let read = store.read_asset("asset-1");
    assert_eq!(read["ok"], true);
    assert_eq!(read["base64"], payload);

    // 真的落盘了：换一个实例读同一个目录，内容还在。
    let reopened = NotebookStore::new(store.dir.clone());
    assert_eq!(reopened.read_asset("asset-1")["base64"], payload);

    assert_eq!(store.remove_asset("asset-1")["removed"], true);
    assert_eq!(store.read_asset("asset-1")["missing"], true);
}

/// **不变量：写进来的 MIME 只能是图片类型或两种载荷类型。**
///
/// 导出时它会被拼进 `data:{mime};base64,…`：放行 `text/html` 等于让一条
/// 图片引用在导出物里变成一段可执行文档。收口在内核，这条测试钉住"插件确实
/// 走了那道收口"。
#[test]
fn a_foreign_mime_is_replaced_by_the_extension_fallback() {
    let store = scratch("mime");
    let payload = B64.encode(b"<html><script>alert(1)</script></html>");
    store
        .put_asset("asset-1", "image", "png", Some("text/html"), &payload, None)
        .unwrap();
    assert_eq!(store.read_asset("asset-1")["mime"], "image/png");

    // 参数注入（`; charset=…`）同样按扩展名兜底。
    store
        .put_asset(
            "asset-2",
            "image",
            "webp",
            Some("image/png; charset=utf-8"),
            &payload,
            None,
        )
        .unwrap();
    assert_eq!(store.read_asset("asset-2")["mime"], "image/webp");

    // 载荷类型原样保留（导出要靠它区分 hsf / hsp）。
    store
        .put_asset(
            "asset-3",
            "clip_payload",
            "hsf",
            Some("application/x-hifishifter-fragment"),
            &payload,
            None,
        )
        .unwrap();
    assert_eq!(
        store.read_asset("asset-3")["mime"],
        "application/x-hifishifter-fragment"
    );
}
/// **不变量：超限的载荷在解码之前就被拒。**
///
/// 解码会立刻分配 3/4 的输入长度：先解码再判上限，等于让一段畸形载荷先把
/// 内存吃掉再被拒。
#[test]
fn an_oversized_payload_is_refused_before_it_is_decoded() {
    let store = scratch("oversize");
    let payload = "A".repeat(MAX_ASSET_BASE64_LEN + 4);
    let error = store
        .put_asset("big", "image", "png", None, &payload, None)
        .unwrap_err();
    assert_eq!(error, "notebook_asset_too_large");
}
/// 非法 id 必须被挡在存储之外（正文里的 `../` 不能变成路径）。
#[test]
fn invalid_asset_ids_never_reach_the_store() {
    let store = scratch("badid");
    assert!(store
        .put_asset("../escape", "image", "png", None, "AA==", None)
        .is_err());
    assert_eq!(store.read_asset("../escape")["ok"], false);
    assert_eq!(store.remove_asset("../escape")["removed"], false);
}

/// 读盘通道的收口在内核（`notebook_assets::read_image_file`），本包装只做
/// 错误码 → 响应 JSON 的映射。这条测试钉住映射本身：白名单拒绝与
/// `notebook_file_too_large` 码必须原样透传给前端。
#[test]
fn read_file_base64_wraps_the_kernel_guard_with_stable_codes() {
    let dir = std::env::temp_dir().join(format!("hfs-plugin-readimage-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("x.png");
    std::fs::write(&png, b"png-bytes").unwrap();
    let png = png.to_str().unwrap();
    let txt = dir.join("x.txt");
    std::fs::write(&txt, b"secret").unwrap();

    let ok = read_file_base64(png, None);
    assert_eq!(ok["ok"], true);
    assert_eq!(ok["mime"], "image/png");
    assert_eq!(ok["byteLen"], 9);

    let rejected = read_file_base64(dir.join("x.txt").to_str().unwrap(), None);
    assert_eq!(rejected["ok"], false);
    assert!(rejected["error"]
        .as_str()
        .unwrap()
        .starts_with("notebook_unsupported_image_ext"));

    let large = read_file_base64(png, Some(2));
    assert_eq!(large["ok"], false);
    assert_eq!(large["error"], "notebook_file_too_large");
    assert_eq!(large["byteLen"], 9);

    std::fs::remove_dir_all(&dir).ok();
}

/// 正文里不再引用的附件在 prune 时被清掉，仍被引用的保留。
#[test]
fn pruning_follows_the_persisted_markdown() {
    let store = scratch("prune");
    store
        .put_asset("kept", "image", "png", None, "AA==", None)
        .unwrap();
    store
        .put_asset("dropped", "image", "png", None, "AA==", None)
        .unwrap();
    store.set_notes("![x](hifi-asset://kept.png)").unwrap();

    assert_eq!(store.prune_assets()["removed"], 1);
    assert!(store.asset_data_map().contains_key("kept"));
    assert!(!store.asset_data_map().contains_key("dropped"));
    assert_eq!(store.notes(), "![x](hifi-asset://kept.png)");
}

/// 笔记正文跨实例持久化。
#[test]
fn notes_survive_a_reopen() {
    let store = scratch("notes");
    assert_eq!(store.notes(), "");
    store.set_notes("# 标题\n正文").unwrap();
    assert_eq!(
        NotebookStore::new(store.dir.clone()).notes(),
        "# 标题\n正文"
    );
}

/// 导出文件名清洗：路径分隔符与保留字符被删掉，空名回落到通用名。
#[test]
fn export_names_cannot_navigate_the_save_dialog() {
    assert_eq!(sanitize_export_file_name("../evil", "untitled"), "..evil");
    assert_eq!(sanitize_export_file_name("a:b*c?", "untitled"), "abc");
    assert_eq!(sanitize_export_file_name("   ", "untitled"), "untitled");
}
