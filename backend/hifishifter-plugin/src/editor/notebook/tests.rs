use super::*;

fn scratch(tag: &str) -> NotebookStore {
    let dir = std::env::temp_dir().join(format!("hfs-notebook-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    NotebookStore::new(dir)
}

/// Attachment write, list, read back, delete, all through disk (the layer exists so content
/// survives a window close; an in-memory test would miss persistence).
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

    // Really persisted: another instance on the same directory still sees the content.
    let reopened = NotebookStore::new(store.dir.clone());
    assert_eq!(reopened.read_asset("asset-1")["base64"], payload);

    assert_eq!(store.remove_asset("asset-1")["removed"], true);
    assert_eq!(store.read_asset("asset-1")["missing"], true);
}

/// Invariant: a stored MIME is only an image type or one of two payload types. Export splices it
/// into `data:{mime};base64,...`, so allowing `text/html` would turn an image reference into an
/// executable document. The sanitizing is in the kernel; this pins that the plugin uses it.
#[test]
fn a_foreign_mime_is_replaced_by_the_extension_fallback() {
    let store = scratch("mime");
    let payload = B64.encode(b"<html><script>alert(1)</script></html>");
    store
        .put_asset("asset-1", "image", "png", Some("text/html"), &payload, None)
        .unwrap();
    assert_eq!(store.read_asset("asset-1")["mime"], "image/png");

    // Parameter injection (`; charset=...`) also falls back to the extension.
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

    // Payload types are kept as is (export tells hsf from hsp by it).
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
/// Invariant: an oversized payload is refused before decoding (decoding allocates 3/4 of the
/// input length at once).
#[test]
fn an_oversized_payload_is_refused_before_it_is_decoded() {
    let store = scratch("oversize");
    let payload = "A".repeat(MAX_ASSET_BASE64_LEN + 4);
    let error = store
        .put_asset("big", "image", "png", None, &payload, None)
        .unwrap_err();
    assert_eq!(error, "notebook_asset_too_large");
}
/// Invalid ids never reach the store (a `../` in the text must not become a path).
#[test]
fn invalid_asset_ids_never_reach_the_store() {
    let store = scratch("badid");
    assert!(store
        .put_asset("../escape", "image", "png", None, "AA==", None)
        .is_err());
    assert_eq!(store.read_asset("../escape")["ok"], false);
    assert_eq!(store.remove_asset("../escape")["removed"], false);
}

/// The disk-read guard is in the kernel (`notebook_assets::read_image_file`); this pins the
/// mapping: whitelist rejections and the `notebook_file_too_large` code pass through unchanged.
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

/// Attachments no longer referenced in the text are pruned; referenced ones stay.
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

/// Note text persists across instances.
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

/// Export name sanitizing: path separators and reserved characters are removed, an empty name
/// falls back to a generic one.
#[test]
fn export_names_cannot_navigate_the_save_dialog() {
    assert_eq!(sanitize_export_file_name("../evil", "untitled"), "..evil");
    assert_eq!(sanitize_export_file_name("a:b*c?", "untitled"), "abc");
    assert_eq!(sanitize_export_file_name("   ", "untitled"), "untitled");
}
