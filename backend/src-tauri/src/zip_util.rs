//! zip 归档写入的共享辅助：保留源文件元数据。
//!
//! 项目的 zip 依赖关闭了 default features；`chrono` feature 已显式启用
//! （zip 9 起 `DateTime` 的转换由 chrono 提供，早先是 `time`），
//! `FileOptions::default()` 的修改时间默认为当前 UTC 时间，但仍不会保留
//! 源文件的时间。本模块按源文件元数据构造条目选项：
//! - 修改时间（zip 使用 DOS 本地时间，精度 2 秒；超出 DOS 表示范围
//!   1980-2107 时回退为 1980-01-01）；
//! - unix 权限位（仅 unix 平台）。
//! 内存内容的条目使用当前本地时间。

use std::path::Path;

use chrono::{DateTime as ChronoDateTime, Local};

/// 为磁盘上的源文件构造条目选项（保留修改时间与 unix 权限位）。
/// 元数据读取失败时回退为当前时间。
pub(crate) fn options_for_source(source: &Path) -> zip::write::SimpleFileOptions {
    let options = base_options().last_modified_time(
        std::fs::metadata(source)
            .and_then(|meta| meta.modified())
            .map(datetime_from_system_time)
            .unwrap_or_else(|_| datetime_now()),
    );
    #[cfg(unix)]
    {
        if let Ok(meta) = std::fs::metadata(source) {
            use std::os::unix::fs::PermissionsExt;
            return options.unix_permissions(meta.permissions().mode());
        }
    }
    options
}

/// 为内存内容（如序列化出的 json）构造条目选项，修改时间取当前本地时间。
pub(crate) fn options_now() -> zip::write::SimpleFileOptions {
    base_options().last_modified_time(datetime_now())
}

/// 可能为超大文件的条目（如音频媒体）：同 [`options_for_source`]，
/// 并允许 ZIP64（>4GiB 的录音文件不开启此标志会在写入时报错）。
pub(crate) fn options_for_large_source(source: &Path) -> zip::write::SimpleFileOptions {
    options_for_source(source).large_file(true)
}

fn base_options() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
}

fn datetime_now() -> zip::DateTime {
    datetime_from_chrono(Local::now())
}

fn datetime_from_system_time(t: std::time::SystemTime) -> zip::DateTime {
    datetime_from_chrono(t.into())
}

/// chrono 本地时间 → zip DOS 时间（zip 9 起经 `TryFrom<NaiveDateTime>`；
/// 早先经 `time::OffsetDateTime`，那条路径在 zip 9 已被移除）。
/// 超出 DOS 表示范围（1980-2107）时回退为 `DateTime::default()`（1980-01-01）。
fn datetime_from_chrono(dt: ChronoDateTime<Local>) -> zip::DateTime {
    zip::DateTime::try_from(dt.naive_local()).unwrap_or_default()
}

#[cfg(test)]
mod tests;
