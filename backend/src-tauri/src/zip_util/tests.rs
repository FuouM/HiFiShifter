use super::*;
use chrono::{Datelike, TimeZone, Timelike};
use std::time::{Duration, SystemTime};

/// DOS bit fields of 1980-01-01 00:00:00: datepart = 1 | (1<<5) | (0<<9) = 33, timepart = 0.
/// Also the fallback for times outside the DOS range.
const DOS_EPOCH_DATEPART: u16 = 33;
const DOS_EPOCH_TIMEPART: u16 = 0;

fn system_time_from_utc_seconds(secs: i64) -> SystemTime {
    chrono::Utc
        .timestamp_opt(secs, 0)
        .single()
        .expect("valid timestamp")
        .into()
}

#[test]
fn out_of_range_time_falls_back_to_dos_epoch() {
    // A modification time before the DOS lower bound (1980) falls back to 1980-01-01.
    // The fallback is independent of the input's timezone component, as is the assertion.
    let t: SystemTime = chrono::Utc
        .with_ymd_and_hms(1970, 1, 2, 0, 0, 0)
        .single()
        .expect("valid timestamp")
        .into();
    let dt = datetime_from_system_time(t);
    assert_eq!(dt.datepart(), DOS_EPOCH_DATEPART);
    assert_eq!(dt.timepart(), DOS_EPOCH_TIMEPART);
}

#[test]
fn far_future_time_falls_back_to_dos_epoch() {
    // A modification time after the DOS upper bound (2107) falls back to 1980-01-01.
    let t: SystemTime = chrono::Utc
        .with_ymd_and_hms(2108, 6, 15, 12, 0, 0)
        .single()
        .expect("valid timestamp")
        .into();
    let dt = datetime_from_system_time(t);
    assert_eq!(dt.datepart(), DOS_EPOCH_DATEPART);
    assert_eq!(dt.timepart(), DOS_EPOCH_TIMEPART);
}

#[test]
fn datetime_roundtrips_recent_time_within_two_seconds() {
    // Ordinary recent time: DOS has 2 s precision; the read-back bit fields match local components.
    let mtime = system_time_from_utc_seconds(1_756_600_000);
    let dt = datetime_from_system_time(mtime);
    let local: ChronoDateTime<Local> = mtime.into();
    let expected_datepart = (local.day() as u16)
        | ((local.month() as u16) << 5)
        | (((local.year() - 1980) as u16) << 9);
    assert_eq!(dt.datepart(), expected_datepart);
    // Seconds are quantized to 2 s.
    let quantized_second = (local.second() as u16 / 2) * 2;
    let expected_timepart =
        (quantized_second / 2) | ((local.minute() as u16) << 5) | ((local.hour() as u16) << 11);
    assert_eq!(dt.timepart(), expected_timepart);
}

#[test]
fn options_preserve_source_mtime_end_to_end() {
    // End to end: set the source mtime 26 hours back, pack, read the ZipArchive back; the
    // entry's DOS time fields must match the source mtime (was always 1980-01-01 before the fix).
    let dir =
        std::env::temp_dir().join(format!("hifishifter_zip_util_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let source = dir.join("source.bin");
    std::fs::write(&source, b"payload").expect("write source");

    let mtime = SystemTime::now() - Duration::from_secs(26 * 3600);
    {
        let f = std::fs::File::options()
            .write(true)
            .open(&source)
            .expect("open for set_modified");
        f.set_modified(mtime).expect("set_modified");
    }

    let zip_path = dir.join("out.zip");
    {
        let f = std::fs::File::create(&zip_path).expect("create zip");
        let mut zip = zip::ZipWriter::new(f);
        zip.start_file("source.bin", options_for_source(&source))
            .expect("start_file");
        std::io::copy(&mut std::fs::File::open(&source).unwrap(), &mut zip).expect("copy");
        zip.finish().expect("finish");
    }

    let f = std::fs::File::open(&zip_path).expect("open zip");
    let mut archive = zip::ZipArchive::new(f).expect("archive");
    let entry = archive.by_index(0).expect("entry");
    let expected = datetime_from_system_time(mtime);
    // Since zip 9 `last_modified()` returns `Option<DateTime>`.
    let actual = entry
        .last_modified()
        .expect("entry has a modification time");
    assert_eq!(actual.datepart(), expected.datepart());
    assert_eq!(actual.timepart(), expected.timepart());
    // The pre-fix default was 1980-01-01 (33, 0); it must not reappear.
    assert_ne!(
        (actual.datepart(), actual.timepart()),
        (DOS_EPOCH_DATEPART, DOS_EPOCH_TIMEPART)
    );

    drop(entry);
    let _ = std::fs::remove_dir_all(&dir);
}
