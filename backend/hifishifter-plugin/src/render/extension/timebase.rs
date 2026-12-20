//! Diagnostic encoding of the host timebase.
//!
//! Domain detection lives in `host_clock.rs` (HostClock); codes are append-only.
//! Design notes: docs/backend/hifishifter-plugin/render/extension/timebase.md

/// Currently effective host timebase (diagnostic encoding).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum TimebaseKind {
    /// Not enough evidence yet.
    #[default]
    Unknown,
    /// Track FX / normal insert: absolute project position.
    ProjectAbsolute,
    /// Event FX: position relative to the event; offset satisfies local = raw + offset.
    EventRelative,
    /// Event FX: host still reports the absolute project position (event start known).
    EventAbsolute,
    /// The offline pass's own local cursor; the raw host position is ignored.
    OfflineLocal,
    /// Local cursor of the frozen preview pass.
    PreviewLocal,
}

impl TimebaseKind {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::ProjectAbsolute => 1,
            Self::EventRelative => 2,
            Self::OfflineLocal => 3,
            Self::EventAbsolute => 4,
            Self::PreviewLocal => 5,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Unknown),
            1 => Some(Self::ProjectAbsolute),
            2 => Some(Self::EventRelative),
            3 => Some(Self::OfflineLocal),
            4 => Some(Self::EventAbsolute),
            5 => Some(Self::PreviewLocal),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::ProjectAbsolute => "project",
            Self::EventRelative => "event-relative",
            Self::EventAbsolute => "event-absolute",
            Self::OfflineLocal => "offline-local",
            Self::PreviewLocal => "preview-local",
        }
    }
}
