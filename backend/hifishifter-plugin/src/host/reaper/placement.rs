//! Where this instance is attached in the host: a track FX chain, a take FX chain, or nowhere.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/placement.md

use super::{checked, fx_state, HostVtbl, NativeHost};
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::{c_void, CStr};

/// Where this instance is attached in the host.
///
/// Pointers are stored as `usize` (as `HostClipTarget`) because they are read across threads;
/// callers re-check ownership with the host's `ValidatePtr2` before each use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HostPlacement {
    /// FX on a track's FX chain; ARA content covers this track's items (and folder descendants).
    TrackFx { track: usize },
    TakeFx {
        track: usize,
        item: usize,
        take: usize,
    },
    /// No native host (ARA-only / Capture) or not yet evaluated. A first-class value, not
    /// `Option::None`: it restores all pre-change behavior (no gating, no rewriting).
    #[default]
    Unbound,
}

impl HostPlacement {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::TrackFx { .. } => "track-fx",
            Self::TakeFx { .. } => "take-fx",
            Self::Unbound => "unbound",
        }
    }

    pub(crate) fn is_take_fx(self) -> bool {
        matches!(self, Self::TakeFx { .. })
    }

    pub(crate) fn track(self) -> Option<usize> {
        match self {
            Self::TrackFx { track } | Self::TakeFx { track, .. } => Some(track),
            Self::Unbound => None,
        }
    }

    pub(crate) fn item(self) -> Option<usize> {
        match self {
            Self::TakeFx { item, .. } => Some(item),
            _ => None,
        }
    }

    pub(crate) fn take(self) -> Option<usize> {
        match self {
            Self::TakeFx { take, .. } => Some(take),
            _ => None,
        }
    }
}

/// Placement cache: the verdict plus whether it was evaluated. `resolved` tells "never asked"
/// from "asked, truly unbound" (the latter must not re-probe on every bypass sample).
#[derive(Default)]
pub(super) struct PlacementCache {
    pub value: HostPlacement,
    pub resolved: bool,
}

pub(super) struct TakeProbe {
    pub track: usize,
    pub item: usize,
    pub take: usize,
    /// Item playback span in the project (start, end); `None` if unreadable. It is the only
    /// evidence telling a take instance on an item from a track instance on the same track.
    pub span: Option<(f64, f64)>,
    pub facts: fx_state::ChainFacts,
}

pub(super) struct TrackProbe {
    pub track: usize,
    pub facts: fx_state::ChainFacts,
}

/// Probe result of both chains. Non-matches are kept too, so the diagnostic line can state
/// which chains were seen, their FX counts and how many are this plugin.
#[derive(Default)]
pub(super) struct PlacementProbe {
    pub take: Option<TakeProbe>,
    pub track: Option<TrackProbe>,
}

impl PlacementProbe {
    /// Readout summary of both chains (diagnostics): `track=0/0 take=2/2` (total/matched).
    pub(super) fn chains_summary(&self) -> String {
        let side = |facts: Option<&fx_state::ChainFacts>| match facts {
            Some(facts) => format!("{}/{}", facts.count, facts.matching),
            None => "n/a".to_string(),
        };
        format!(
            "track={} take={}",
            side(self.track.as_ref().map(|probe| &probe.facts)),
            side(self.take.as_ref().map(|probe| &probe.facts)),
        )
    }

    pub(super) fn ambiguous(&self) -> bool {
        self.take
            .as_ref()
            .is_some_and(|probe| probe.facts.matching > 0)
            && self
                .track
                .as_ref()
                .is_some_and(|probe| probe.facts.matching > 0)
    }
}

/// Decides the placement from the probe and this round's region spans.
///
/// Ambiguity rule: when both chains hold this plugin, it is take FX only if all assigned regions
/// lie inside the item of the `parent(2)` take. The error costs are asymmetric, so with no
/// evidence choose the track.
pub(super) fn resolve(probe: &PlacementProbe, regions: &[(f64, f64)]) -> HostPlacement {
    let take = probe.take.as_ref().filter(|probe| probe.facts.matching > 0);
    let track = probe
        .track
        .as_ref()
        .filter(|probe| probe.facts.matching > 0);
    match (take, track) {
        (Some(take), None) => HostPlacement::TakeFx {
            track: take.track,
            item: take.item,
            take: take.take,
        },
        (Some(take), Some(track)) => {
            if regions_inside(regions, take.span) {
                HostPlacement::TakeFx {
                    track: take.track,
                    item: take.item,
                    take: take.take,
                }
            } else {
                HostPlacement::TrackFx { track: track.track }
            }
        }
        (None, Some(track)) => HostPlacement::TrackFx { track: track.track },
        (None, None) => HostPlacement::Unbound,
    }
}

/// Whether all region spans of this round lie inside `span`, with 1 ms tolerance (float
/// recomputation differs by about 1e-9; 1 ms is far below any real edit precision).
fn regions_inside(regions: &[(f64, f64)], span: Option<(f64, f64)>) -> bool {
    const TOLERANCE_SEC: f64 = 1e-3;
    let Some((start, end)) = span else {
        // Item span unreadable => no evidence => not the take branch.
        return false;
    };
    if regions.is_empty() {
        return false;
    }
    regions.iter().all(|(region_start, region_end)| {
        region_start.is_finite()
            && region_end.is_finite()
            && *region_start >= start - TOLERANCE_SEC
            && *region_end <= end + TOLERANCE_SEC
    })
}

impl NativeHost {
    /// Cached placement; makes no host call. A stale reading is fine: its readers (capability
    /// bits, manifest scope) are re-evaluated on the same refresh chain right after
    /// [`Self::resolve_placement`].
    pub(crate) fn placement(&self) -> HostPlacement {
        self.placement.lock_or_recover().value
    }

    /// Whether placement was evaluated (diagnostics; `false` = still at the unevaluated default).
    pub(crate) fn placement_resolved(&self) -> bool {
        self.placement.lock_or_recover().resolved
    }

    /// Probes both FX chains to answer "where may I be attached" (read-only, cache untouched).
    pub(super) fn probe_placement(&self, authorized: &impl Fn() -> bool) -> PlacementProbe {
        let mut probe = PlacementProbe::default();
        let Some(api) = self.fx_state.as_ref() else {
            return probe;
        };
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        // Take side: `parent(2)` must be a real take whose FX chain is readable.
        if let Some(take_api) = api.take.as_ref() {
            let take = checked(authorized, || unsafe { (table.parent)(pointer, 2) })
                .unwrap_or(std::ptr::null_mut());
            if !take.is_null() && self.validate_object(take, c"MediaItem_Take*", authorized) {
                if let Some(row) = self.take_chain_owner(take, authorized) {
                    let chain = fx_state::TakeChain::new(take_api, take, authorized);
                    if let Ok(facts) = fx_state::probe(&chain, hifishifter_plugin_core::CLASS_NAME)
                    {
                        probe.take = Some(TakeProbe {
                            track: row.0,
                            item: row.1,
                            take: take as usize,
                            span: self.item_span(row.1, authorized),
                            facts,
                        });
                    }
                }
            }
        }
        // Track side: `parent(1)` must be a real track.
        let track = checked(authorized, || unsafe { (table.parent)(pointer, 1) })
            .unwrap_or(std::ptr::null_mut());
        if !track.is_null() && self.validate_object(track, c"MediaTrack*", authorized) {
            let chain = fx_state::TrackChain::new(&api.track, track, authorized);
            if let Ok(facts) = fx_state::probe(&chain, hifishifter_plugin_core::CLASS_NAME) {
                probe.track = Some(TrackProbe {
                    track: track as usize,
                    facts,
                });
            }
        }
        probe
    }

    /// The (host track, item) pointers of a take. Take FX `parent(1)` may not be the item's host
    /// track (or may be null), so go through `GetMediaItemTake_Item` -> `GetMediaItem_Track`,
    /// never the selected track.
    fn take_chain_owner(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Option<(usize, usize)> {
        let geometry = self.geometry.as_ref()?;
        let item = checked(authorized, || unsafe { (geometry.item)(take) }).ok()?;
        if item.is_null() {
            return None;
        }
        let getter = self.item_track?;
        let track = checked(authorized, || unsafe { (getter)(item) }).ok()?;
        if track.is_null() {
            return None;
        }
        Some((track as usize, item as usize))
    }

    /// Re-evaluates and caches the placement, returning the verdict. `regions` are the playback
    /// spans of this round's ARA regions, used only to disambiguate when both chains hold this
    /// plugin (see [`resolve`]); the caller is the bind/manifest refresh path.
    pub(crate) fn resolve_placement(
        &self,
        regions: &[(f64, f64)],
        authorized: &impl Fn() -> bool,
    ) -> HostPlacement {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if !self.on_host_thread() {
            return self
                .on_host(|| self.resolve_placement(regions, authorized))
                .unwrap_or(HostPlacement::Unbound);
        }
        let probe = self.probe_placement(authorized);
        let placement = resolve(&probe, regions);
        let previous = {
            let mut cache = self.placement.lock_or_recover();
            let previous = cache.value;
            cache.value = placement;
            cache.resolved = true;
            previous
        };
        if previous != placement {
            self.report_placement(placement, &probe, regions);
        }
        placement
    }

    /// Drops the cache so the next round re-evaluates (rebind, or host moved the instance).
    pub(crate) fn forget_placement(&self) {
        let mut cache = self.placement.lock_or_recover();
        cache.value = HostPlacement::Unbound;
        cache.resolved = false;
        *self.placement_reported.lock_or_recover() = None;
    }

    /// Logs only when the reading changes, deduplicated by fingerprint: `resolve_placement` runs
    /// with manifest refresh (about 10 Hz) and unconditional output would bury real changes.
    fn report_placement(
        &self,
        placement: HostPlacement,
        probe: &PlacementProbe,
        regions: &[(f64, f64)],
    ) {
        let bound = probe
            .take
            .as_ref()
            .filter(|probe| probe.facts.matching > 0 && regions_inside(regions, probe.span));
        let verdict = match (placement.is_take_fx(), probe.ambiguous(), bound.is_some()) {
            (true, true, true) => {
                "take-fx, both chains matched, every region is inside the bound take"
            }
            (false, true, false) => {
                "track-fx, both chains matched, regions are not all inside the take"
            }
            _ => placement.as_str(),
        };
        let detail = format!(
            "{verdict}; chains: {}; regions={}",
            probe.chains_summary(),
            regions.len(),
        );
        {
            let mut reported = self.placement_reported.lock_or_recover();
            if reported.as_deref() == Some(detail.as_str()) {
                return;
            }
            *reported = Some(detail.clone());
        }
        // Unbound is DEBUG: no track / item / take target is the normal shape for editor/view
        // instances; the command layer reports separately when a write-back truly lacks a target.
        let level = if matches!(placement, HostPlacement::Unbound) {
            log::Level::Debug
        } else {
            log::Level::Warn
        };
        let editor_only = if matches!(placement, HostPlacement::Unbound)
            && !regions.is_empty()
            && placement.track().is_none()
        {
            "; this instance serves the editor only (no host track/item/take target)"
        } else {
            ""
        };
        hifishifter_kernel::log_limiter::emit_limited_key(
            level,
            &format!("ara.placement:{detail}"),
            format_args!(
                "[ara] placement: {detail} (track={}, item={}, take={}){editor_only}",
                placement.track().unwrap_or(0),
                placement.item().unwrap_or(0),
                placement.take().unwrap_or(0),
            ),
        );
        // Log capability bits together with the freshly evaluated placement: take FX cannot
        // create tracks / import / create MIDI items, and the cached `placement()` would still be
        // `unbound` before evaluation, writing "unknown" as "can do everything".
        let caps = self.capabilities_for(placement);
        log::info!(
            "[hfs] host capabilities: placement={} midi_read={} midi_create={} midi_write={} clip_write={} clip_geometry={} undo_stack={} media_import={} track_create={} capture={}",
            placement.as_str(),
            caps.midi_read,
            caps.midi_create,
            caps.midi_write,
            caps.clip_write,
            caps.clip_geometry,
            caps.undo_stack,
            caps.media_import,
            caps.track_create,
            caps.capture
        );
    }

    /// Returns a chain pointer if it is still alive, else `None`. Same criterion as
    /// [`Self::validate_object`], for the bypass read path (see `fx_bypass_state`).
    pub(super) fn live_chain_owner(
        &self,
        pointer: *mut c_void,
        kind: &CStr,
        authorized: &impl Fn() -> bool,
    ) -> Option<*mut c_void> {
        if pointer.is_null() || !self.validate_object(pointer, kind, authorized) {
            return None;
        }
        Some(pointer)
    }

    /// Re-checks via `ValidatePtr2`; without a validation entry the pointer is treated as
    /// unverified but usable (optional enhancement, as `GeometryApi`; old hosts may lack it).
    fn validate_object(
        &self,
        object: *mut c_void,
        kind: &CStr,
        authorized: &impl Fn() -> bool,
    ) -> bool {
        let Some(validate) = self.validate else {
            return true;
        };
        let Ok(project) = self.project(authorized) else {
            return false;
        };
        checked(authorized, || unsafe {
            (validate)(project, object, kind.as_ptr())
        })
        .unwrap_or(false)
    }

    /// Item playback span in the project (`D_POSITION` + `D_LENGTH`); `None` if unreadable.
    fn item_span(&self, item: usize, authorized: &impl Fn() -> bool) -> Option<(f64, f64)> {
        let api = self.geometry.as_ref()?;
        let item = item as *mut c_void;
        let read = |field: &CStr| -> Option<f64> {
            checked(authorized, || unsafe {
                (api.item_value)(item, field.as_ptr())
            })
            .ok()
            .filter(|value| value.is_finite())
        };
        let start = read(c"D_POSITION")?;
        let length = read(c"D_LENGTH")?;
        (length > 0.0).then_some((start, start + length))
    }
}

#[cfg(test)]
mod tests;
