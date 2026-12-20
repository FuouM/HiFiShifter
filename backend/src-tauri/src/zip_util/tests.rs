use super::*;
use chrono::{Datelike, TimeZone, Timelike};
use std::time::{Duration, SystemTime};

/// 1980-01-01 00:00:00 的 DOS 位域：datepart = 1 | (1<<5) | (0<<9) = 33，
/// timepart = 0。这也是 DOS 范围外时间的回退值。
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
    // 早于 DOS 下限（1980）的修改时间 → 回退为 1980-01-01。
    // 回退值与输入的时区分量无关，断言与时区无关。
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
    // 晚于 DOS 上限（2107）的修改时间 → 回退为 1980-01-01。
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
    // 普通近期时间：DOS 精度 2 秒，回读位域与本地分量一致。
    let mtime = system_time_from_utc_seconds(1_756_600_000);
    let dt = datetime_from_system_time(mtime);
    let local: ChronoDateTime<Local> = mtime.into();
    let expected_datepart = (local.day() as u16)
        | ((local.month() as u16) << 5)
        | (((local.year() - 1980) as u16) << 9);
    assert_eq!(dt.datepart(), expected_datepart);
    // 秒按 2 秒量化。
    let quantized_second = (local.second() as u16 / 2) * 2;
    let expected_timepart =
        (quantized_second / 2) | ((local.minute() as u16) << 5) | ((local.hour() as u16) << 11);
    assert_eq!(dt.timepart(), expected_timepart);
}

#[test]
fn options_preserve_source_mtime_end_to_end() {
    // 端到端：源文件设置 26 小时前的修改时间 → 打包 → 回读 ZipArchive，
    // 条目的 DOS 时间位域应与源文件 mtime 一致（修复前恒为 1980-01-01）。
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
    // zip 9 起 `last_modified()` 返回 `Option<DateTime>`。
    let actual = entry
        .last_modified()
        .expect("entry has a modification time");
    assert_eq!(actual.datepart(), expected.datepart());
    assert_eq!(actual.timepart(), expected.timepart());
    // 修复前的默认值是 1980-01-01（33, 0），不允许再出现。
    assert_ne!(
        (actual.datepart(), actual.timepart()),
        (DOS_EPOCH_DATEPART, DOS_EPOCH_TIMEPART)
    );

    drop(entry);
    let _ = std::fs::remove_dir_all(&dir);
}
