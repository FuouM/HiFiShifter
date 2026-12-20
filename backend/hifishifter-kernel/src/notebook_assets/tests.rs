use super::*;

fn asset(ext: &str) -> NotebookAsset {
    NotebookAsset {
        kind: NotebookAssetKind::Image,
        ext: ext.to_string(),
        mime: "image/png".to_string(),
        byte_len: 3,
        created_at_ms: 0,
        orphaned: false,
        meta: serde_json::Value::Null,
        data: "AAAA".to_string(),
    }
}

#[test]
fn sanitize_rejects_traversal() {
    assert!(sanitize_asset_id("../etc/passwd").is_err());
    assert!(sanitize_asset_id("a/b").is_err());
    assert!(sanitize_asset_id("").is_err());
    assert_eq!(sanitize_asset_id("abc-123_x").unwrap(), "abc-123_x");
}

/// Invariant: an attachment MIME is only an image type or one of the two payload types. It guards
/// "type decoupled from content": the exported `data:{mime};base64,...` is decided here, and
/// allowing `text/html` would allow an executable document.
#[test]
fn sanitize_asset_mime_refuses_non_image_types() {
    assert_eq!(sanitize_asset_mime("image/png", "png"), "image/png");
    assert_eq!(sanitize_asset_mime("IMAGE/WEBP", "webp"), "image/webp");
    assert_eq!(sanitize_asset_mime("image/svg+xml", "svg"), "image/svg+xml");
    assert_eq!(
        sanitize_asset_mime("application/x-hifishifter-fragment", "hsf"),
        "application/x-hifishifter-fragment"
    );
    // Non-image types always fall back by extension.
    assert_eq!(sanitize_asset_mime("text/html", "png"), "image/png");
    assert_eq!(
        sanitize_asset_mime("application/javascript", "hsf"),
        "application/x-hifishifter-fragment"
    );
    // Parameter injection (a charset after a semicolon) is rejected too.
    assert_eq!(
        sanitize_asset_mime("image/png; charset=utf-8", "png"),
        "image/png"
    );
    // An empty value falls back by extension: mime may simply be empty in old projects.
    assert_eq!(sanitize_asset_mime("", "webp"), "image/webp");
    assert_eq!(sanitize_asset_mime("   ", "hsp"), "application/json");
    assert_eq!(sanitize_asset_mime("", "bin"), "application/octet-stream");
}
#[test]
fn sanitize_ext_strips_dots_and_junk() {
    assert_eq!(sanitize_ext(".PNG"), "png");
    assert_eq!(sanitize_ext("we b.p"), "webp");
    assert_eq!(sanitize_ext(""), "bin");
}

#[test]
fn referenced_ids_cover_images_and_clip_blocks() {
    let md = "正文\n\n![图](hifi-asset://abc123.webp#w=640)\n\n```hifi-clip\nid: 7c1e9a4b2d\nkind: clips\n```\n";
    let ids = referenced_asset_ids(md);
    assert!(ids.contains("abc123"), "image id missing: {ids:?}");
    assert!(ids.contains("7c1e9a4b2d"), "clip id missing: {ids:?}");
    assert_eq!(ids.len(), 2);
}

#[test]
fn referenced_ids_ignore_plain_text() {
    let ids = referenced_asset_ids("hifi-asset 不是引用；id: 也不是\n");
    assert!(ids.is_empty(), "unexpected: {ids:?}");
}

#[test]
fn scan_refs_reads_ext_and_width() {
    let refs = scan_asset_refs("前 ![图](hifi-asset://abc123.webp#w=640) 后");
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].id, "abc123");
    assert_eq!(refs[0].ext.as_deref(), Some("webp"));
    assert_eq!(refs[0].width, Some(640));
    assert_eq!(
        &"前 ![图](hifi-asset://abc123.webp#w=640) 后"[refs[0].start..refs[0].end],
        "hifi-asset://abc123.webp#w=640"
    );
}

#[test]
fn scan_refs_tolerates_partial_forms() {
    let refs = scan_asset_refs("a hifi-asset://onlyid b hifi-asset://x.png#w= c");
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0].id, "onlyid");
    assert_eq!(refs[0].ext, None);
    assert_eq!(refs[0].width, None);
    assert_eq!(refs[1].id, "x");
    assert_eq!(refs[1].ext.as_deref(), Some("png"));
    assert_eq!(refs[1].width, None);
}

#[test]
fn scan_refs_ignores_bare_prefix() {
    assert!(scan_asset_refs("hifi-asset:// 后面没有 id").is_empty());
    assert!(scan_asset_refs("hifi-asset://../escape").is_empty());
}

#[test]
fn prune_keeps_referenced_and_drops_the_rest() {
    let mut map = NotebookAssetMap::new();
    map.insert("keep1".into(), asset("png"));
    map.insert("keep2".into(), asset("webp"));
    map.insert("gone".into(), asset("png"));
    let mut orphaned = asset("png");
    orphaned.orphaned = true;
    map.insert("explicit".into(), orphaned);

    let keep: HashSet<String> = ["keep1", "keep2"].into_iter().map(String::from).collect();
    let removed = prune_unreferenced(&mut map, &keep);
    assert_eq!(removed, 2);
    assert_eq!(map.len(), 2);
    assert!(map.contains_key("keep1"));
    assert!(map.contains_key("keep2"));
}

#[test]
fn asset_round_trips_through_msgpack_with_embedded_bytes() {
    let mut map = NotebookAssetMap::new();
    map.insert("abc".into(), asset("png"));
    let bytes = rmp_serde::to_vec_named(&map).expect("serialize");
    let back: NotebookAssetMap = rmp_serde::from_slice(&bytes).expect("deserialize");
    assert_eq!(back["abc"].data, "AAAA");
    assert_eq!(back["abc"].ext, "png");
}

/// Verifies the three closures of the disk read channel one by one (App and plugin share the
/// implementation, so testing it tests both; their wrappers only map error codes to response JSON).
#[test]
fn read_image_file_enforces_whitelist_size_and_file_checks() {
    let dir = std::env::temp_dir().join(format!("hfs-kernel-readimage-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("x.png");
    std::fs::write(&png, b"png-bytes").unwrap();
    let png = png.display().to_string();

    let read = read_image_file(&png, None).expect("png passes the whitelist");
    assert_eq!(read.ext, "png");
    assert_eq!(read.mime, "image/png");
    assert_eq!(read.bytes, b"png-bytes");

    // Anything outside the whitelist is rejected (the closure against arbitrary file read itself).
    let txt = dir.join("x.txt");
    std::fs::write(&txt, b"secret").unwrap();
    match read_image_file(&txt.display().to_string(), None) {
        Err(ReadImageFileError::UnsupportedExt(ext)) => assert_eq!(ext, "txt"),
        other => panic!("expected UnsupportedExt, got {other:?}"),
    }

    // Non-is_file (directories, non-existent paths) is rejected.
    match read_image_file(&dir.display().to_string(), None) {
        Err(ReadImageFileError::NotAFile(_)) => {}
        other => panic!("expected NotAFile, got {other:?}"),
    }

    // The size limit is non-negotiable: the caller's value acts only inside min and cannot raise
    // it.
    match read_image_file(&png, Some(2)) {
        Err(ReadImageFileError::TooLarge { byte_len }) => assert_eq!(byte_len, 9),
        other => panic!("expected TooLarge, got {other:?}"),
    }

    std::fs::remove_dir_all(&dir).ok();
}

/// File-name sanitizing: separators and Windows reserved characters are deleted; empty falls back
/// to the generic name.
#[test]
fn export_file_names_never_escape_the_dialog() {
    assert_eq!(sanitize_export_file_name("../evil", "untitled"), "..evil");
    assert_eq!(sanitize_export_file_name("a:b*c?", "untitled"), "abc");
    assert_eq!(sanitize_export_file_name("   ", "untitled"), "untitled");
    assert_eq!(
        sanitize_export_file_name(
            "line
break",
            "untitled"
        ),
        "linebreak"
    );
}
