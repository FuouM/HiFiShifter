//! Shared zip-writing helpers that preserve source file metadata.
//!
//! Entry options carry the source modification time (DOS local time, 2 s resolution; out of
//! the 1980-2107 range falls back to 1980-01-01) and, on unix, the permission bits.
//! In-memory entries use the current local time. The `zip` crate has default features off and
//! `chrono` enabled (zip 9 converts `DateTime` via chrono).

use std::path::Path;

use chrono::{DateTime as ChronoDateTime, Local};

/// Entry options for an on-disk source file (keeps mtime and unix permission bits).
/// Falls back to the current time when metadata is unreadable.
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

/// Entry options for in-memory content (e.g. serialized json); mtime is the current local time.
pub(crate) fn options_now() -> zip::write::SimpleFileOptions {
    base_options().last_modified_time(datetime_now())
}

/// Like [`options_for_source`] but allows ZIP64 (recordings over 4 GiB fail to write without it).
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

/// chrono local time to zip DOS time (via `TryFrom<NaiveDateTime>`); out of the DOS range
/// (1980-2107) falls back to `DateTime::default()` (1980-01-01).
fn datetime_from_chrono(dt: ChronoDateTime<Local>) -> zip::DateTime {
    zip::DateTime::try_from(dt.naive_local()).unwrap_or_default()
}

#[cfg(test)]
mod tests;
