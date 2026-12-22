//! Whether the host still feeds this instance's audio into the signal chain (FX bypass/offline).
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/fx_state.md

use super::checked;
use std::ffi::{c_char, c_void};

/// `int TrackFX_GetCount(MediaTrack*)` / `int TakeFX_GetCount(MediaItem_Take*)`
pub(super) type FxCount = unsafe extern "C" fn(*mut c_void) -> i32;
/// `bool TrackFX_GetEnabled(MediaTrack*, int)` / `bool TakeFX_GetEnabled(MediaItem_Take*, int)`
pub(super) type FxEnabled = unsafe extern "C" fn(*mut c_void, i32) -> bool;
/// `bool TrackFX_GetOffline(MediaTrack*, int)` / `bool TakeFX_GetOffline(MediaItem_Take*, int)`
pub(super) type FxOffline = unsafe extern "C" fn(*mut c_void, i32) -> bool;
/// `bool TrackFX_GetFXName(MediaTrack*, int, char*, int)` / the same shape for takes
pub(super) type FxName = unsafe extern "C" fn(*mut c_void, i32, *mut c_char, i32) -> bool;
/// `double GetMediaTrackInfo_Value(MediaTrack*, const char*)`
pub(super) type TrackValue = unsafe extern "C" fn(*mut c_void, *const c_char) -> f64;

/// Track FX chain readers (four per-FX readings) plus the whole-chain switch (`I_FXEN`).
pub(super) struct TrackChainApi {
    pub count: FxCount,
    pub enabled: FxEnabled,
    pub offline: FxOffline,
    pub name: FxName,
    pub track_value: TrackValue,
}

/// Take FX chain readers (four per-FX readings). There is deliberately no whole-chain
/// switch: see the docs page.
pub(super) struct TakeChainApi {
    pub count: FxCount,
    pub enabled: FxEnabled,
    pub offline: FxOffline,
    pub name: FxName,
}

/// Entry points needed to read FX bypass. The take side is optional: if any `TakeFX_*`
/// function is missing it degrades to `None` (take instances report `Unknown`).
pub(super) struct FxStateApi {
    pub track: TrackChainApi,
    pub take: Option<TakeChainApi>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FxBypass {
    Active,
    /// Bypassed, offline, or whole chain disabled: the host will not read our output.
    Bypassed,
    /// Cannot be read. Must behave as before this check existed (render); never guess.
    Unknown,
}

impl FxBypass {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Bypassed => "bypassed",
            Self::Unknown => "unknown",
        }
    }

    pub(crate) fn is_bypassed(self) -> bool {
        matches!(self, Self::Bypassed)
    }

    /// Cross-thread encoding (`AtomicU8` payload); the reader may be the audio thread.
    ///
    /// `Unknown` must stay 0: it is the `AtomicU8` default and must equal the pre-change
    /// behavior (render), or every non-REAPER host would go silent.
    pub(crate) fn encode(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Active => 1,
            Self::Bypassed => 2,
        }
    }

    /// Decodes. Any undefined value must fall back to `Unknown`; see [`Self::encode`].
    pub(crate) fn decode(raw: u8) -> Self {
        match raw {
            1 => Self::Active,
            2 => Self::Bypassed,
            _ => Self::Unknown,
        }
    }
}

/// Reading of a chain's whole-chain switch.
///
/// `Unknown` means "no such reading" (always for take chains; for track chains when the API
/// is missing or denied). Never treat it as "off": it casts no vote in [`decide`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChainGate {
    Open,
    Closed,
    Unknown,
}

impl ChainGate {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Unknown => "unknown",
        }
    }

    pub(super) fn is_closed(self) -> bool {
        matches!(self, Self::Closed)
    }
}

/// Read-only view of one FX chain, implemented for track and take. Both chains share one
/// [`decide`] and one error path.
pub(super) trait FxChain {
    fn count(&self) -> Result<i32, String>;
    /// Writes the FX display name at `index` into `buffer`; `false` if the host refuses.
    /// The buffer must be `c_char`, not `i8` (signedness is platform-defined).
    fn name(&self, index: i32, buffer: &mut [c_char]) -> Result<bool, String>;
    fn enabled(&self, index: i32) -> Result<bool, String>;
    fn offline(&self, index: i32) -> Result<bool, String>;
    fn chain_enabled(&self) -> Result<ChainGate, String>;
}

pub(super) struct TrackChain<'a> {
    api: &'a TrackChainApi,
    track: *mut c_void,
    authorized: &'a dyn Fn() -> bool,
}

impl<'a> TrackChain<'a> {
    pub(super) fn new(
        api: &'a TrackChainApi,
        track: *mut c_void,
        authorized: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            api,
            track,
            authorized,
        }
    }
}

impl FxChain for TrackChain<'_> {
    fn count(&self) -> Result<i32, String> {
        checked(self.authorized, || unsafe { (self.api.count)(self.track) })
    }
    fn name(&self, index: i32, buffer: &mut [c_char]) -> Result<bool, String> {
        let size = buffer.len() as i32;
        checked(self.authorized, || unsafe {
            (self.api.name)(self.track, index, buffer.as_mut_ptr(), size)
        })
    }
    fn enabled(&self, index: i32) -> Result<bool, String> {
        checked(self.authorized, || unsafe {
            (self.api.enabled)(self.track, index)
        })
    }
    fn offline(&self, index: i32) -> Result<bool, String> {
        checked(self.authorized, || unsafe {
            (self.api.offline)(self.track, index)
        })
    }
    fn chain_enabled(&self) -> Result<ChainGate, String> {
        let value = checked(self.authorized, || unsafe {
            (self.api.track_value)(self.track, c"I_FXEN".as_ptr())
        })?;
        Ok(if value != 0.0 {
            ChainGate::Open
        } else {
            ChainGate::Closed
        })
    }
}

/// Take FX chain (the four `TakeFX_*` readers only; no whole-chain switch).
pub(super) struct TakeChain<'a> {
    api: &'a TakeChainApi,
    take: *mut c_void,
    authorized: &'a dyn Fn() -> bool,
}

impl<'a> TakeChain<'a> {
    pub(super) fn new(
        api: &'a TakeChainApi,
        take: *mut c_void,
        authorized: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            api,
            take,
            authorized,
        }
    }
}

impl FxChain for TakeChain<'_> {
    fn count(&self) -> Result<i32, String> {
        checked(self.authorized, || unsafe { (self.api.count)(self.take) })
    }
    fn name(&self, index: i32, buffer: &mut [c_char]) -> Result<bool, String> {
        let size = buffer.len() as i32;
        checked(self.authorized, || unsafe {
            (self.api.name)(self.take, index, buffer.as_mut_ptr(), size)
        })
    }
    fn enabled(&self, index: i32) -> Result<bool, String> {
        checked(self.authorized, || unsafe {
            (self.api.enabled)(self.take, index)
        })
    }
    fn offline(&self, index: i32) -> Result<bool, String> {
        checked(self.authorized, || unsafe {
            (self.api.offline)(self.take, index)
        })
    }
    /// Take chains have no whole-chain switch (see [`TakeChainApi`]). Report "no reading",
    /// not "enabled", so diagnostics show the vote is absent.
    fn chain_enabled(&self) -> Result<ChainGate, String> {
        Ok(ChainGate::Unknown)
    }
}

/// Counts from one enumeration of a chain (placement probing and diagnostics).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ChainFacts {
    pub count: i32,
    pub matching: usize,
}

/// Counts this plugin's FXs on a chain, without reading enabled/offline. Kept apart from
/// [`read_chain`] to avoid a dozen extra host calls per placement probe.
pub(super) fn probe(chain: &dyn FxChain, class_name: &str) -> Result<ChainFacts, String> {
    let count = chain.count()?;
    if count <= 0 {
        return Ok(ChainFacts {
            count: count.max(0),
            matching: 0,
        });
    }
    let needle = class_name.to_ascii_lowercase();
    let mut buffer = [0 as c_char; 256];
    let mut matching = 0_usize;
    for index in 0..count {
        if !chain.name(index, &mut buffer)? {
            continue;
        }
        // SAFETY: the host writes a NUL-terminated name into our own buffer.
        let name = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .to_ascii_lowercase();
        if name.contains(&needle) {
            matching += 1;
        }
    }
    Ok(ChainFacts { count, matching })
}

/// Full readings of one chain pass: the verdict and the evidence behind it, so a wrong
/// verdict can be traced to the offending reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ChainReading {
    pub verdict: FxBypass,
    pub facts: ChainFacts,
    pub enabled: usize,
    pub offline: usize,
    /// Whole-chain switch reading (always [`ChainGate::Unknown`] for take chains).
    pub gate: ChainGate,
}

impl ChainReading {
    fn unknown(facts: ChainFacts) -> Self {
        Self {
            verdict: FxBypass::Unknown,
            facts,
            enabled: 0,
            offline: 0,
            gate: ChainGate::Unknown,
        }
    }

    /// One-line diagnostic: `found=1/1 enabled=1 offline=0 gate=unknown`. The denominator
    /// shows other FXs on the chain, which matters when debugging "read the wrong chain".
    pub(super) fn summary(self) -> String {
        format!(
            "found={}/{} enabled={} offline={} gate={}",
            self.facts.matching,
            self.facts.count,
            self.enabled,
            self.offline,
            self.gate.as_str()
        )
    }
}

/// Reads one bypass verdict on a single chain.
///
/// Caller guarantees `authorized` can be re-evaluated throughout and `chain` is the chain this
/// instance is really attached to ([`super::placement::HostPlacement`]). Never retry on another
/// chain when not found.
pub(super) fn read_chain(chain: &dyn FxChain, class_name: &str) -> Result<ChainReading, String> {
    let count = chain.count()?;
    if count <= 0 {
        return Ok(ChainReading::unknown(ChainFacts {
            count: count.max(0),
            matching: 0,
        }));
    }
    let needle = class_name.to_ascii_lowercase();
    let mut found = 0_usize;
    let mut enabled = 0_usize;
    let mut offline = 0_usize;
    let mut buffer = [0 as c_char; 256];
    for index in 0..count {
        if !chain.name(index, &mut buffer)? {
            continue;
        }
        // SAFETY: the host writes a NUL-terminated name into our own buffer.
        let name = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .to_ascii_lowercase();
        if !name.contains(&needle) {
            continue;
        }
        found += 1;
        if chain.enabled(index)? {
            enabled += 1;
        }
        if chain.offline(index)? {
            offline += 1;
        }
    }
    if found == 0 {
        return Ok(ChainReading::unknown(ChainFacts { count, matching: 0 }));
    }
    // Read the whole-chain switch after the per-FX readings: ask the host only when this
    // plugin actually matched.
    let gate = chain.chain_enabled()?;
    Ok(ChainReading {
        verdict: decide(found, enabled, offline, gate),
        facts: ChainFacts {
            count,
            matching: found,
        },
        enabled,
        offline,
        gate,
    })
}

/// Derives the verdict from verified readings; bypassed only when all evidence says so:
/// none matched => `Unknown`; any matched FX enabled => `Active`; all offline or the chain
/// explicitly off => `Bypassed`; [`ChainGate::Unknown`] casts no vote. See docs page.
pub(crate) fn decide(found: usize, enabled: usize, offline: usize, gate: ChainGate) -> FxBypass {
    if found == 0 {
        return FxBypass::Unknown;
    }
    if gate.is_closed() || offline >= found || enabled == 0 {
        return FxBypass::Bypassed;
    }
    FxBypass::Active
}

/// Combines the bypass readings of multiple instances into "will this project still sound".
///
/// Bypassed only when every instance is definitely bypassed: any `Active` means someone
/// fetches audio; any `Unknown` must render as before; no instance means unknown.
pub(crate) fn combine(verdicts: &[FxBypass]) -> FxBypass {
    if verdicts.is_empty() {
        return FxBypass::Unknown;
    }
    if verdicts.iter().all(|verdict| verdict.is_bypassed()) {
        return FxBypass::Bypassed;
    }
    if verdicts.contains(&FxBypass::Active) {
        return FxBypass::Active;
    }
    // Mix of `Bypassed` and `Unknown` remains: an unreadable instance forbids skipping.
    FxBypass::Unknown
}

#[cfg(test)]
mod tests;
