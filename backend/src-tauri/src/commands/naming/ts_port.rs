//! Path-template formatting replayed by the TypeScript port (stage G5b): `apply_time_format`
//! (chrono's strftime plus the invalid-specifier fallback) for many templates at several fixed
//! offsets and dates, and `sanitize_file_name_segment`. A template chrono parses but cannot
//! write (`%#z`) panics in Rust; it is recorded as `null`. The TS test is
//! `frontend/src/tsBackend/kernel/strftime.parity.test.ts`. Regenerate with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --lib naming::ts_port` from
//! `backend/src-tauri`.

use super::{apply_time_format, sanitize_file_name_segment};
use crate::ts_port_support::check_fixture;
use chrono::{FixedOffset, TimeZone, Timelike};
use serde_json::{json, Value};

const TEMPLATES: &[&str] = &[
    "<ProjectFolder>/backup/<ProjectName>_%Y%m%d_%H%M%S",
    "%Y-%m-%d %H:%M:%S",
    "%a %A %b %B %h %c",
    "%C %y %G %g %V %U %W %j %u %w %q",
    "%D %F %R %T %X %x %r %v",
    "%e|%k|%l|%I|%p|%P",
    "%-d %-m %_H %0e %-j %_y %-I",
    "%s",
    "%f|%.f|%.3f|%.6f|%.9f|%3f|%6f|%9f",
    "%z|%:z|%::z|%:::z|%Z|%+",
    "%n%t%%",
    "%Q-%Y",
    "x%",
    "50%-",
    "%-",
    "%#z",
    "%#Y",
    "%-F",
    "%-a",
    "%-%",
    "%.4f",
    "%.",
    "%3x",
    "%:x",
    "100%% done %",
    "%Ee %Y",
    "日本%Y年%m月",
    "",
];

/// (y, m, d, h, min, s, nanos, offset seconds).
const TIMES: &[(i32, u32, u32, u32, u32, u32, u32, i32)] = &[
    (2026, 3, 4, 5, 6, 7, 0, 9 * 3600),
    (2026, 12, 31, 23, 59, 58, 123_000_000, -(3 * 3600 + 30 * 60)),
    (2021, 1, 1, 0, 0, 0, 120_000, 0),
    (2024, 12, 30, 12, 30, 0, 7, 5 * 3600 + 45 * 60 + 30),
    (2027, 1, 3, 13, 1, 1, 999_000_000, -11 * 3600),
    (2020, 2, 29, 11, 59, 59, 500_000_000, 14 * 3600),
    (999, 6, 15, 9, 0, 0, 0, 0),
];

#[test]
fn time_formats_match_fixture() {
    let times: Vec<Value> = TIMES
        .iter()
        .map(|(y, mo, d, h, mi, s, ns, off)| {
            json!({ "year": y, "month": mo, "day": d, "hour": h, "minute": mi, "second": s,
                "nanosecond": ns, "offsetSec": off })
        })
        .collect();
    let mut results = Vec::new();
    for (y, mo, d, h, mi, s, ns, off) in TIMES {
        let tz = FixedOffset::east_opt(*off).unwrap();
        let time = tz
            .with_ymd_and_hms(*y, *mo, *d, *h, *mi, *s)
            .unwrap()
            .with_nanosecond(*ns)
            .unwrap();
        let row: Vec<Value> = TEMPLATES
            .iter()
            .map(|template| {
                let template = template.to_string();
                let outcome = std::panic::catch_unwind(move || apply_time_format(&template, time));
                match outcome {
                    Ok((text, fallback)) => json!([text, fallback]),
                    Err(_) => Value::Null,
                }
            })
            .collect();
        results.push(Value::Array(row));
    }
    let segments: Vec<Value> = [
        "My:Project*?",
        "  a/b\\c  ",
        "<x>|\"y\"",
        "plain",
        "\u{3000}全角\u{3000}",
    ]
    .iter()
    .map(|raw| json!([raw, sanitize_file_name_segment(raw)]))
    .collect();
    check_fixture(
        "strftime.json",
        &json!({ "templates": TEMPLATES, "times": times, "results": results, "segments": segments }),
    );
}
