//! `search_files_recursive` replayed by the TypeScript port (stage G4b) on a tree written into
//! `fixtures/ts-port/file-search/files/` (ignored by git): the empty query, legacy (`off`)
//! matching, pinyin / romaji / choseong / fuzzy matches, directories by full name, hidden
//! entries, the result cap and the not-a-directory error. Cap clamping (0 -> 1) is order-dependent on
//! a real tree, so the TS unit test covers it.
//!
//! The tree stays under every walk budget (the smallest cap, 4, stops at 16 files and 64
//! visited entries), so the results do not depend on `read_dir` order. Modification times are
//! left out (the file system's); the absolute folder is written `<files>`. The TS test is
//! `frontend/src/tsBackend/session/searchCommands.parity.test.ts`. Regenerate with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --lib file_browser::ts_port`
//! from `backend/src-tauri`.

use super::search_files_recursive;
use crate::ts_port_support::{check_fixture, fixtures_dir};
use serde_json::{json, Value};
use std::path::PathBuf;

/// A trailing `/` is an (empty) directory; files hold their own name's length in bytes.
const TREE: &[&str] = &[
    "Root/vocal01.wav",
    "Root/Vocal_Lead.flac",
    "Root/撤销.wav",
    "Root/重庆火锅.mp3",
    "Root/绿色.wav",
    "Root/ボーカル.wav",
    "Root/한글.wav",
    "Root/noext",
    "Root/.hidden vocal.wav",
    "Root/a.b/inner.wav",
    "Root/声音/分割音频块.wav",
    "Root/声音/zz.wav",
    "Root/.dot/vocal.wav",
    "Root/Empty/",
    "Root/Σ final ΣΣ.txt",
];

fn files_dir() -> PathBuf {
    fixtures_dir().join("ts-port/file-search/files")
}

fn write_tree() {
    let base = files_dir();
    let _ = std::fs::remove_dir_all(&base);
    for entry in TREE {
        let path = base.join(entry.trim_end_matches('/'));
        if entry.ends_with('/') {
            std::fs::create_dir_all(&path).unwrap();
        } else {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, entry.as_bytes()).unwrap();
        }
    }
}

fn cases() -> Vec<Value> {
    let case = |dir: &str, query: &str, options: Value| json!({ "dir": format!("<files>/{dir}"), "query": query, "options": options });
    vec![
        case("Root", "", Value::Null),
        case(
            "Root",
            "   ",
            json!({ "includeDirs": true, "includeHidden": true }),
        ),
        case("Root", "VOCAL", json!({ "mode": "off" })),
        case("Root", " vocal", json!({ "mode": "off" })),
        case("Root", "vocal", Value::Null),
        case("Root", "vocal", json!({ "includeHidden": true })),
        case("Root", "cx", Value::Null),
        case("Root", "zhong", Value::Null),
        case("Root", "zhong", json!({ "heteronym": false })),
        case("Root", "luse", Value::Null),
        case("Root", "bokaru", Value::Null),
        case("Root", "bokaru", json!({ "japaneseLongVowel": false })),
        case("Root", "hg", Value::Null),
        case("Root", "hg", json!({ "koreanChoseong": false })),
        case("Root", "vcl", json!({ "mode": "fuzzy" })),
        case("Root", "fgypk", Value::Null),
        case("Root", "a.b", json!({ "includeDirs": true })),
        case("Root", "shengyin", json!({ "includeDirs": true })),
        case("Root", "wav", Value::Null),
        case("Root", "", json!({ "maxResults": 4 })),
        case("Root", "", json!({ "maxResults": 4, "includeDirs": true })),
        case("Root", "σ", Value::Null),
        case("Root/声音", "zz", Value::Null),
        case("Root/noext", "x", Value::Null),
        case("Missing", "x", Value::Null),
    ]
}

fn scrub(s: &str) -> String {
    s.replace(&files_dir().to_string_lossy().into_owned(), "<files>")
}

#[test]
fn file_search_matches_fixture() {
    write_tree();
    let cases = cases();
    let mut results = Vec::new();
    for c in &cases {
        let dir = c["dir"]
            .as_str()
            .unwrap()
            .replace("<files>", &files_dir().to_string_lossy());
        let options = serde_json::from_value(c["options"].clone()).unwrap();
        let query = c["query"].as_str().unwrap().to_string();
        let result = match search_files_recursive(dir, query, options) {
            Ok(entries) => {
                let mut list = Vec::new();
                for entry in entries {
                    let mut v = serde_json::to_value(entry).unwrap();
                    let obj = v.as_object_mut().unwrap();
                    obj.remove("modifiedTime");
                    obj.insert("path".into(), json!(scrub(obj["path"].as_str().unwrap())));
                    list.push(v);
                }
                json!({ "entries": list })
            }
            Err(error) => json!({ "error": scrub(&error) }),
        };
        results.push(result);
    }
    check_fixture(
        "file-search.json",
        &json!({ "tree": TREE, "cases": cases, "results": results }),
    );
}
