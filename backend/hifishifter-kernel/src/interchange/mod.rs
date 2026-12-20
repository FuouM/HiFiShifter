//! Project and clipboard interchange formats: REAPER (`.rpp`, REAPERMedia clipboard) and
//! VocalShifter (`.vshp` / `.vsp`, clipboard).
//!
//! Pure format code: bytes in, `TimelineState` out (and back for the REAPER export). Nothing
//! here touches app state, locks or the audio engine; callers merge the result.
//!
//! Design notes: docs/backend/hifishifter-kernel/interchange/mod.md

pub mod common;
pub mod merge;
pub mod paths;
pub mod reaper;
pub mod vocalshifter;
