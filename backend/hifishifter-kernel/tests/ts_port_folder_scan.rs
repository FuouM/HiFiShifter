//! "Import folder" scans replayed by the TypeScript port (stage G4a): `collect_folder_media`
//! (`folder_scan.rs`) on a tree written into `fixtures/ts-port/folder-scan/files/` (ignored by
//! git): flat and recursive scans, hidden entries, the file cap and its clamp, the rejected
//! top-level paths, and one directory dragged twice.
//!
//! `read_dir` order belongs to the file system, so each group's paths are recorded sorted, and
//! scans that stop at the file cap record only how many paths each group kept. The absolute
//! fixture folder is written `<fixtures>`. The TS test is
//! `frontend/src/tsBackend/kernel/folderScan.parity.test.ts`; regenerate with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test ts_port_folder_scan`
//! from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::folder_scan::{collect_folder_media, CollectFolderMediaOptions};
use serde_json::{json, Value};
use ts_port_support::{check_fixture, fixtures_dir};

/// Entries of the tree: a trailing `/` is an (empty) directory, anything else a file.
const TREE: &[&str] = &[
    "Root/a.wav",
    "Root/b.MP3",
    "Root/notes.txt",
    "Root/.hidden.wav",
    "Root/noext",
    "Root/Sub/c.flac",
    "Root/Sub/Deep/d.wav",
    "Root/Sub/.secret/e.wav",
    "Root/Empty/",
    "Root/zeta/z.mkv",
    "Root/Alpha/x.ogg",
    "Root/Alpha/y.txt",
    "Root/beta/b.wav",
    "Root/.dotdir/f.wav",
    "Many/1.wav",
    "Many/2.wav",
    "Many/3.wav",
    "Many/In/4.wav",
];

fn root() -> String {
    fixtures_dir()
        .join("ts-port/folder-scan/files")
        .to_string_lossy()
        .into_owned()
}

fn write_tree() {
    let base = fixtures_dir().join("ts-port/folder-scan/files");
    let _ = std::fs::remove_dir_all(&base);
    for entry in TREE {
        let path = base.join(entry.trim_end_matches('/'));
        if entry.ends_with('/') {
            std::fs::create_dir_all(&path).unwrap();
        } else {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
        }
    }
}

fn scrub(s: &str) -> String {
    s.replace(&fixtures_dir().to_string_lossy().into_owned(), "<fixtures>")
}

fn cases() -> Vec<Value> {
    let dir = |rel: &str| format!("<files>/{rel}");
    let case = |dirs: Vec<String>, options: Value, counts: bool| json!({ "dirs": dirs, "options": options, "counts": counts });
    vec![
        case(vec![dir("Root")], Value::Null, false),
        case(vec![dir("Root")], json!({ "recursive": true }), false),
        case(
            vec![dir("Root")],
            json!({ "recursive": true, "includeHidden": true }),
            false,
        ),
        case(
            vec![dir("Many")],
            json!({ "recursive": true, "maxFiles": 2 }),
            true,
        ),
        case(
            vec![dir("Many")],
            json!({ "recursive": true, "maxFiles": 0 }),
            true,
        ),
        case(
            vec![dir("Many")],
            json!({ "recursive": true, "maxFiles": 4 }),
            false,
        ),
        case(
            vec![
                String::new(),
                "  ".into(),
                "computer://".into(),
                dir("missing"),
                dir("Root/a.wav"),
                "/".into(),
                format!(" {} ", dir("Root/Sub")),
            ],
            Value::Null,
            false,
        ),
        case(
            vec![dir("Root/Sub"), dir("Root/Sub")],
            json!({ "recursive": true }),
            false,
        ),
    ]
}

fn run(case: &Value) -> Value {
    let dirs: Vec<String> = case["dirs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap().replace("<files>", &root()))
        .collect();
    let options: Option<CollectFolderMediaOptions> = if case["options"].is_null() {
        None
    } else {
        Some(serde_json::from_value(case["options"].clone()).unwrap())
    };
    let counts = case["counts"].as_bool().unwrap();
    let scan = collect_folder_media(dirs, options);
    let groups: Vec<Value> = scan
        .groups
        .iter()
        .map(|g| {
            let mut paths: Vec<String> = g.paths.iter().map(|p| scrub(p)).collect();
            paths.sort();
            json!({
                "dir": scrub(&g.dir),
                "label": g.label,
                "paths": if counts { json!(paths.len()) } else { json!(paths) },
                "hasSubdirs": g.has_subdirs,
            })
        })
        .collect();
    json!({
        "groups": groups,
        "totalFiles": scan.total_files,
        "truncated": scan.truncated,
        "rejected": scan.rejected.iter().map(|r| json!({ "path": scrub(&r.path), "reason": r.reason })).collect::<Vec<_>>(),
    })
}

#[test]
fn folder_scan_matches_fixture() {
    write_tree();
    let cases = cases();
    let results: Vec<Value> = cases.iter().map(run).collect();
    check_fixture(
        "folder-scan.json",
        &json!({ "tree": TREE, "cases": cases, "results": results }),
    );
}
