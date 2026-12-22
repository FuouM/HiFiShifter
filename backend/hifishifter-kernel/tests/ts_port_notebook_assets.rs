//! The notebook attachment rules the TypeScript port shares with the kernel (stage G5a):
//! `notebook_assets.rs` (id / extension / MIME / export-name sanitizers, `hifi-asset://`
//! scanning, referenced ids, pruning, the guarded image read) and the notebook file types of
//! `file_types.rs`. The TS test is `frontend/src/tsBackend/kernel/notebookAssets.parity.test.ts`.
//!
//! The image reads run on files written into `fixtures/ts-port/notebook-assets/files/`
//! (ignored by git), whose absolute path is written `<files>`. Regenerate with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_notebook_assets` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::file_types::{notebook_document, FileType};
use hifishifter_kernel::notebook_assets::{
    prune_unreferenced, read_image_file, referenced_asset_ids, sanitize_asset_id,
    sanitize_asset_mime, sanitize_export_file_name, sanitize_ext, scan_asset_refs, NotebookAsset,
    NotebookAssetMap,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use ts_port_support::{check_fixture, fixtures_dir};

fn files_dir() -> PathBuf {
    fixtures_dir().join("ts-port/notebook-assets/files")
}

const IDS: &[&str] = &[
    "img-1",
    "  spaced_id  ",
    "",
    "   ",
    "has space",
    "dot.id",
    "中文",
    "\u{feff}bom",
    "a\u{85}",
];

const EXTS: &[&str] = &[
    "png",
    ".PNG",
    "..jpg",
    " .Web-P ",
    "",
    "...",
    "ab$cd",
    "verylongextension1234",
    "ｐｎｇ",
    "\u{feff}png",
];

const MIMES: &[(&str, &str)] = &[
    ("image/png", "png"),
    (" IMAGE/JPEG ", "jpg"),
    ("text/html", "png"),
    ("text/html", "hsf"),
    ("text/html", "hsp"),
    ("text/html", "tiff"),
    ("", "gif"),
    ("image/svg+xml", "svg"),
    ("image/png;charset=x", "png"),
    ("application/json", "png"),
    ("application/x-hifishifter-fragment", "bin"),
    (
        "image/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "webp",
    ),
    ("ımage/png", "avif"),
    (
        "image/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "png",
    ),
    (
        "image/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "png",
    ),
];

const NAMES: &[&str] = &[
    "notes",
    "../../etc/passwd",
    "a:b*c?d\"e<f>g|h",
    "  ",
    "tab\there\u{7}",
    "\u{feff}",
    " 名前 ",
    "x\u{85}",
];

const CONTENTS: &[&str] = &[
    "![a](hifi-asset://img-1.png) and ![b](hifi-asset://img_2#w=320)",
    "hifi-asset://a.PNG#w=12 hifi-asset://b.#w= hifi-asset:// hifi-asset://c.jpg#w=99999999999",
    "hifi-asset://中 hifi-asset://x-y_z.webp.png hifi-asset://hifi-asset://k",
    "日本 hifi-asset://pic.gif#w=007 tail",
    "```\nid: clip-7\n  id:  spaced-8 \nid: bad id\nid:\nid: 中\n```\r\nid: crlf-9\r\n",
];

fn file_type_value(t: &FileType) -> Value {
    json!({ "name": t.name(), "extensions": t.extensions() })
}

fn asset(orphaned: bool) -> NotebookAsset {
    NotebookAsset {
        kind: Default::default(),
        ext: "png".into(),
        mime: "image/png".into(),
        byte_len: 1,
        created_at_ms: 0,
        orphaned,
        meta: Value::Null,
        data: "AA==".into(),
    }
}

const READ_TREE: &[(&str, usize)] = &[
    ("a.png", 10),
    ("b.JPG", 20),
    ("c.txt", 5),
    ("noext", 3),
    ("big.webp", 100),
];

fn write_read_tree() {
    let base = files_dir();
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("dir.png")).unwrap();
    for (name, len) in READ_TREE {
        std::fs::write(base.join(name), vec![7u8; *len]).unwrap();
    }
}

#[test]
fn notebook_assets_match_fixture() {
    let ids: Vec<Value> = IDS
        .iter()
        .map(|raw| match sanitize_asset_id(raw) {
            Ok(id) => json!([raw, { "ok": id }]),
            Err(error) => json!([raw, { "error": error }]),
        })
        .collect();
    let exts: Vec<Value> = EXTS
        .iter()
        .map(|raw| json!([raw, sanitize_ext(raw)]))
        .collect();
    let mimes: Vec<Value> = MIMES
        .iter()
        .map(|(raw, ext)| json!([raw, ext, sanitize_asset_mime(raw, ext)]))
        .collect();
    let names: Vec<Value> = NAMES
        .iter()
        .map(|raw| json!([raw, sanitize_export_file_name(raw, "untitled")]))
        .collect();
    let scans: Vec<Value> = CONTENTS
        .iter()
        .map(|content| {
            let refs: Vec<Value> = scan_asset_refs(content)
                .into_iter()
                .map(|r| {
                    json!({
                        "text": &content[r.start..r.end],
                        "id": r.id,
                        "ext": r.ext,
                        "width": r.width,
                    })
                })
                .collect();
            let mut referenced: Vec<String> = referenced_asset_ids(content).into_iter().collect();
            referenced.sort();
            json!({ "content": content, "refs": refs, "referenced": referenced })
        })
        .collect();
    let file_types: Vec<Value> = ["md", ".HTML", "png", "", " Hsf "]
        .iter()
        .map(|ext| {
            json!({
                "ext": ext,
                "document": file_type_value(&notebook_document(ext)),
                "asset": file_type_value(&FileType::asset(ext)),
            })
        })
        .collect();

    let mut map = NotebookAssetMap::new();
    map.insert("keep".into(), asset(false));
    map.insert("orphan".into(), asset(true));
    map.insert("stale".into(), asset(false));
    let keep: HashSet<String> = ["keep", "orphan"].iter().map(|s| s.to_string()).collect();
    let removed = prune_unreferenced(&mut map, &keep);
    let prune = json!({ "removed": removed, "left": map.keys().collect::<Vec<_>>() });

    write_read_tree();
    let base = files_dir();
    let reads: Vec<Value> = [
        ("a.png", None),
        ("b.JPG", Some(20)),
        ("b.JPG", Some(19)),
        ("c.txt", None),
        ("noext", None),
        ("missing.png", None),
        ("dir.png", None),
        ("big.webp", Some(u64::MAX)),
    ]
    .iter()
    .map(|(name, max)| {
        let path = base.join(name).to_string_lossy().into_owned();
        let result = match read_image_file(&path, *max) {
            Ok(read) => {
                json!({ "ok": true, "ext": read.ext, "mime": read.mime, "len": read.bytes.len() })
            }
            Err(error) => json!({
                "ok": false,
                "error": error.to_string().replace(&*base.to_string_lossy(), "<files>"),
            }),
        };
        json!({ "name": name, "maxBytes": max, "result": result })
    })
    .collect();

    check_fixture(
        "notebook-assets.json",
        &json!({
            "ids": ids,
            "exts": exts,
            "mimes": mimes,
            "names": names,
            "scans": scans,
            "fileTypes": file_types,
            "prune": prune,
            "readTree": READ_TREE,
            "reads": reads,
        }),
    );
}
