//! The logging rules the TypeScript port shares with the kernel (stage G2): the
//! `LogVerbosity` parse and level -> policy matrix (`log_policy.rs`) and the frontend line
//! helpers `log_field` / `strip_prefix` (`logfile.rs`). The TS test is
//! `frontend/src/tsBackend/kernel/logPolicy.parity.test.ts`.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_log_policy` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::log_policy::LogVerbosity;
use hifishifter_kernel::logfile::{log_field, strip_prefix};
use serde_json::{json, Value};
use ts_port_support::check_fixture;

#[test]
fn log_policy_matches_fixture() {
    let parse: Vec<Value> = [
        "off", "LOW", " Medium ", "high\n", "loud", "", "hígh", "Off ",
    ]
    .iter()
    .map(|input| json!([input, LogVerbosity::parse(input).map(LogVerbosity::as_str)]))
    .collect();
    let policies: Vec<Value> = LogVerbosity::ALL
        .iter()
        .map(|level| {
            let p = level.policy();
            json!({
                "verbosity": level.as_str(),
                "fileEnabled": p.file_enabled,
                "frontendAccept": {"error": p.frontend_accept.error, "warn": p.frontend_accept.warn,
                    "info": p.frontend_accept.info, "debug": p.frontend_accept.debug},
                "detailCapChars": p.detail_cap_chars,
                "maxSingleLineChars": p.max_single_line_chars,
                "maxFileBytes": p.max_file_bytes,
                "maxFiles": p.max_files,
            })
        })
        .collect();
    let long_cjk = "安".repeat(520);
    let fields: Vec<Value> = [
        ("boom\n[frontend] forged entry\r\nnext\u{7}", 512),
        ("tab\there\u{1b}[31m red \u{85} nel", 512),
        (long_cjk.as_str(), 512),
        ("exactly", 7),
        ("exactly!", 7),
        ("emoji 🎵🎵🎵", 8),
        ("", 0),
        ("x", 0),
    ]
    .iter()
    .map(|(text, max)| json!([text, max, log_field(text, *max)]))
    .collect();
    let strips: Vec<Value> = [
        "[2026-12-21 10:11:12.345] [ERROR] hifishifter::ui: boom",
        "  [2026-12-21 10:11:12.345] [WARN ] app: text: with colon",
        "[2026-12-21 10:11:12] [INFO] target with space: kept",
        "[2026-12-21 10:11:12.3] [NOTE] app: kept level",
        "[not a stamp] [ERROR] app: kept",
        "[2026-12-21 10:11:12.345] plain message",
        "[2026-12-21 10:11:12.345] [DEBUG] a::b-c.d: ok",
        "no prefix at all",
        "[unterminated",
        "[2026-12-21 10:11:12.345] [ERROR]",
    ]
    .iter()
    .map(|line| json!([line, strip_prefix(line)]))
    .collect();
    check_fixture(
        "log-policy.json",
        &json!({"parse": parse, "policies": policies, "fields": fields, "strip": strips}),
    );
}
