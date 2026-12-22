//! Time base of a host MIDI take: the single place converting source seconds to project seconds.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/midi_time.md

use crate::host::geometry::HostClipGeometry;

/// Lower-bound criterion for the rate. A `D_PLAYRATE` of 0 or non-finite is treated as 1.0:
/// a safe default, not an error (same as `loop_source` / `reversed` when unreadable).
const MIN_RATE: f64 = 1e-6;

/// The single rate criterion: 0 / non-finite / too small -> 1.0. One function, so "which rate
/// may divide" and "which rate means reverse" cannot drift apart.
fn normalised_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate.abs() > MIN_RATE {
        rate
    } else {
        1.0
    }
}

/// Time base of one host MIDI take: source seconds <-> project seconds.
///
/// The three fields are the whole input: item project position, take source start and play
/// rate. Ticks come from host APIs at the call site; this type is pure arithmetic so it can be
/// unit-tested without a host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HostMidiTimeMap {
    /// Item position in the project domain (seconds).
    start_sec: f64,
    /// Take source start (`D_STARTOFFS`, seconds).
    source_start_sec: f64,
    /// Play rate (`D_PLAYRATE`, signed; negative = reversed).
    rate: f64,
}

impl HostMidiTimeMap {
    /// Time base of a new item: source and project domains share the start, rate 1.
    ///
    /// A new item has no `D_STARTOFFS` / `D_PLAYRATE` yet, so 0 / 1 is the initial condition
    /// of creation (`create_midi_item` writes `D_POSITION` = this `start_sec` afterwards).
    pub(crate) fn for_new_item(start_sec: f64) -> Self {
        Self {
            start_sec,
            source_start_sec: 0.0,
            rate: 1.0,
        }
    }

    /// Time base of an existing take. A 0 / non-finite rate degrades to 1.0 instead of erroring
    /// (geometry classification already rejected `D_PLAYRATE == 0`); a write-back must not drop
    /// a whole edit over one misread rate.
    pub(crate) fn for_take(geometry: &HostClipGeometry) -> Self {
        Self {
            start_sec: geometry.start_sec,
            source_start_sec: geometry.source_start_sec,
            rate: normalised_rate(geometry.play_rate_signed),
        }
    }

    /// Source seconds -> project seconds.
    pub(crate) fn project_sec(&self, source_sec: f64) -> f64 {
        self.start_sec + (source_sec - self.source_start_sec) / self.rate
    }

    /// Project seconds -> source seconds.
    pub(crate) fn source_sec(&self, project_sec: f64) -> f64 {
        self.source_start_sec + (project_sec - self.start_sec) * self.rate
    }
}

#[cfg(test)]
mod tests;
