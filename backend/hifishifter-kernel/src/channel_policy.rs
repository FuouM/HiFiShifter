//! Single entry from the import channel policy to a take's `channel_mode`.
//!
//! Design notes: docs/backend/hifishifter-kernel/channel_policy.md
//!
//! Lock rule: [`precompute_decision`] / [`precompute_take_decision`] decode audio and MUST NOT
//! be called under the global timeline lock; only [`apply_resolution`] is allowed inside it.

use std::path::Path;

use crate::channel_decision::{
    ChannelDecisionRecord, VERDICT_FAKE_STEREO, VERDICT_FORCED_MONO, VERDICT_MONO,
    VERDICT_TRUE_STEREO,
};
use crate::config::ChannelImportPolicy;
use crate::state::ClipTake;
use crate::stereo_detect::{self, ChannelVerdict};

/// Context snapshot of one decision, matching the three invalidating fields of the record:
/// replaced source (fingerprint), changed sampling policy (signature), trimmed region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecisionContext {
    pub fingerprint: Option<u64>,
    pub policy_sig: u64,
    pub region_q: Option<(i64, i64)>,
}

impl DecisionContext {
    /// From the take's persisted fingerprint + consumed region + decision options. The
    /// signature comes from `opts` (the decoding budget is part of it).
    pub fn for_take(take: &ClipTake, opts: &stereo_detect::DetectOptions) -> Self {
        Self {
            fingerprint: take.source_file_fingerprint,
            policy_sig: opts.signature(),
            region_q: stereo_detect::quantize_region(take_consumption_region(take)),
        }
    }

    pub fn for_region(
        fingerprint: Option<u64>,
        region: Option<(f64, f64)>,
        opts: &stereo_detect::DetectOptions,
    ) -> Self {
        Self {
            fingerprint,
            policy_sig: opts.signature(),
            region_q: stereo_detect::quantize_region(region),
        }
    }
}

/// Full outcome of one decision on a take: which mode to write + which record to keep. The
/// record must be persisted with the mode (see the docs page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelResolution {
    pub mode: Option<i32>,
    pub record: Option<ChannelDecisionRecord>,
}

impl ChannelResolution {
    pub fn record_only(record: ChannelDecisionRecord) -> Self {
        Self {
            mode: None,
            record: Some(record),
        }
    }

    pub const NOOP: Self = Self {
        mode: None,
        record: None,
    };

    pub fn changes_mode(self) -> bool {
        self.mode.is_some()
    }
}

/// Decision outcome with a displayable reason ("why", for scan reports and logs; see
/// [`ChannelResolution`] for "what to do").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelScanOutcome {
    PolicyOff,
    NoSource,
    MonoSource,
    ForcedMono,
    FakeStereo,
    TrueStereo,
    /// **Unreadable this time** (source missing / undecodable / channel count unknown /
    /// incomplete coverage): keep and record "retry". Distinct from
    /// [`ChannelScanOutcome::MonoSource`].
    Pending,
}

impl ChannelScanOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelScanOutcome::PolicyOff => "policyOff",
            ChannelScanOutcome::NoSource => "noSource",
            ChannelScanOutcome::MonoSource => "mono",
            ChannelScanOutcome::ForcedMono => "forcedMono",
            ChannelScanOutcome::FakeStereo => "fakeStereo",
            ChannelScanOutcome::TrueStereo => "trueStereo",
            ChannelScanOutcome::Pending => "pending",
        }
    }

    pub fn is_pending(self) -> bool {
        self == ChannelScanOutcome::Pending
    }

    /// Derives the executable outcome. The policy master switch is checked first.
    pub fn resolution(
        self,
        policy: &ChannelImportPolicy,
        ctx: DecisionContext,
    ) -> ChannelResolution {
        let policy = policy.normalized();
        if policy.is_off() {
            // Policy off: no folding and NO record, or these takes would count as "decided"
            // when the feature is turned on again.
            return ChannelResolution::NOOP;
        }
        let target = policy.mono_target_mode;
        match self {
            ChannelScanOutcome::PolicyOff | ChannelScanOutcome::NoSource => ChannelResolution::NOOP,
            ChannelScanOutcome::MonoSource => {
                ChannelResolution::record_only(ChannelDecisionRecord::auto(
                    VERDICT_MONO,
                    ctx.fingerprint,
                    ctx.policy_sig,
                    ctx.region_q,
                ))
            }
            ChannelScanOutcome::ForcedMono => ChannelResolution {
                mode: Some(target),
                record: Some(ChannelDecisionRecord::auto(
                    VERDICT_FORCED_MONO,
                    ctx.fingerprint,
                    ctx.policy_sig,
                    ctx.region_q,
                )),
            },
            ChannelScanOutcome::FakeStereo => ChannelResolution {
                mode: Some(target),
                record: Some(ChannelDecisionRecord::auto(
                    VERDICT_FAKE_STEREO,
                    ctx.fingerprint,
                    ctx.policy_sig,
                    ctx.region_q,
                )),
            },
            ChannelScanOutcome::TrueStereo => {
                ChannelResolution::record_only(ChannelDecisionRecord::auto(
                    VERDICT_TRUE_STEREO,
                    ctx.fingerprint,
                    ctx.policy_sig,
                    ctx.region_q,
                ))
            }
            ChannelScanOutcome::Pending => ChannelResolution::record_only(
                ChannelDecisionRecord::pending(ctx.fingerprint, ctx.policy_sig, ctx.region_q),
            ),
        }
    }
}

/// Outside the lock: decides one source file by policy.
///
/// `source_channels` is the probed channel count (`None` / `0`: one O(1) header probe is
/// done here). `region` is a source-domain seconds range; `None` = whole file.
pub fn scan_source(
    source_path: Option<&Path>,
    source_channels: Option<u16>,
    region: Option<(f64, f64)>,
    policy: &ChannelImportPolicy,
) -> ChannelScanOutcome {
    scan_source_with_opts(
        source_path,
        source_channels,
        region,
        policy,
        &policy.detect_options(),
    )
}

pub fn scan_source_with_opts(
    source_path: Option<&Path>,
    source_channels: Option<u16>,
    region: Option<(f64, f64)>,
    policy: &ChannelImportPolicy,
    opts: &stereo_detect::DetectOptions,
) -> ChannelScanOutcome {
    let policy = policy.normalized();
    if policy.is_off() {
        return ChannelScanOutcome::PolicyOff;
    }
    let Some(path) = source_path else {
        return ChannelScanOutcome::NoSource;
    };

    // Probe once when the channel count is unknown (O(1)). A failed probe means Pending, NOT
    // "treat as mono": that would skip fake-stereo material silently and never retry.
    let channels = match source_channels {
        Some(c) if c > 0 => c,
        _ => match crate::audio_utils::try_read_audio_header_only(path) {
            Some(info) if info.channels > 0 => info.channels,
            _ => return ChannelScanOutcome::Pending,
        },
    };
    if channels < 2 {
        return ChannelScanOutcome::MonoSource;
    }

    if !policy.is_smart() {
        // alwaysMono: fold directly, no decoding.
        return ChannelScanOutcome::ForcedMono;
    }

    match stereo_detect::verdict_for_file(path, region, opts) {
        ChannelVerdict::FakeStereo => ChannelScanOutcome::FakeStereo,
        ChannelVerdict::Mono => ChannelScanOutcome::MonoSource,
        ChannelVerdict::TrueStereo => ChannelScanOutcome::TrueStereo,
        // Incomplete coverage / decode failure / file in use: all "unreadable this time".
        ChannelVerdict::Unknown => ChannelScanOutcome::Pending,
    }
}

/// Outside the lock: the outcome for one source file, **interactive** flavour. It defaults to
/// the short [`crate::stereo_detect::IMPORT_CONTAINER_BUDGET_SEC`] because the user is
/// waiting; sources not reached return [`ChannelScanOutcome::Pending`] and the background
/// scan completes them (see the docs page).
pub fn precompute_decision(
    source_path: Option<&Path>,
    source_channels: Option<u16>,
    region: Option<(f64, f64)>,
    policy: &ChannelImportPolicy,
) -> ChannelResolution {
    let opts = policy
        .detect_options()
        .with_container_budget_sec(crate::stereo_detect::IMPORT_CONTAINER_BUDGET_SEC);
    precompute_decision_with_opts(source_path, source_channels, region, policy, &opts)
}

/// [`precompute_decision`] with explicit options: the caller picks the decoding budget
/// ([`crate::stereo_detect::IMPORT_CONTAINER_BUDGET_SEC`] interactive,
/// [`crate::stereo_detect::DEFAULT_CONTAINER_BUDGET_SEC`] background).
pub fn precompute_decision_with_opts(
    source_path: Option<&Path>,
    source_channels: Option<u16>,
    region: Option<(f64, f64)>,
    policy: &ChannelImportPolicy,
    opts: &stereo_detect::DetectOptions,
) -> ChannelResolution {
    let ctx = DecisionContext::for_region(None, region, opts);
    scan_source_with_opts(source_path, source_channels, region, policy, opts)
        .resolution(policy, ctx)
}

/// Interactive: outcomes for a batch of sources, **grouped by path**: same semantics as
/// calling [`precompute_decision`] one by one, but each file is decoded once.
pub fn precompute_decisions_grouped(
    requests: &[ScanRequest<'_>],
    policy: &ChannelImportPolicy,
) -> Vec<ChannelResolution> {
    let opts = policy
        .detect_options()
        .with_container_budget_sec(crate::stereo_detect::IMPORT_CONTAINER_BUDGET_SEC);
    precompute_decisions_grouped_with_opts(requests, policy, &opts)
}

pub fn precompute_decisions_grouped_with_opts(
    requests: &[ScanRequest<'_>],
    policy: &ChannelImportPolicy,
    opts: &stereo_detect::DetectOptions,
) -> Vec<ChannelResolution> {
    let outcomes = scan_sources_grouped_with_opts(requests, policy, opts);
    outcomes
        .into_iter()
        .zip(requests.iter())
        .map(|(outcome, request)| {
            let ctx = DecisionContext::for_region(None, request.region, opts);
            outcome.resolution(policy, ctx)
        })
        .collect()
}

/// Outside the lock: the outcome for one take (region from its consumed window, context from
/// its persisted fingerprint, which is what the record compares against).
pub fn precompute_take_decision(
    take: &ClipTake,
    policy: &ChannelImportPolicy,
) -> ChannelResolution {
    let opts = policy.detect_options();
    let ctx = DecisionContext::for_take(take, &opts);
    scan_take(take, policy).resolution(policy, ctx)
}

pub fn scan_take(take: &ClipTake, policy: &ChannelImportPolicy) -> ChannelScanOutcome {
    scan_source(
        take.source_path.as_deref().map(Path::new),
        take.source_channels,
        take_consumption_region(take),
        policy,
    )
}

pub struct ScanRequest<'a> {
    pub source_path: Option<&'a Path>,
    pub source_channels: Option<u16>,
    pub region: Option<(f64, f64)>,
}

/// Outside the lock: batch decision grouped by source file (long-budget flavour, for
/// background scans and project migration). Same semantics as per-item [`scan_source`]; the
/// result matches `requests` one to one; decodes audio, so never call under the timeline
/// lock. Interactive paths use the short-budget variants.
pub fn scan_sources_grouped(
    requests: &[ScanRequest<'_>],
    policy: &ChannelImportPolicy,
) -> Vec<ChannelScanOutcome> {
    let opts = policy.detect_options();
    scan_sources_grouped_with_opts(requests, policy, &opts)
}

pub fn scan_sources_grouped_with_opts(
    requests: &[ScanRequest<'_>],
    policy: &ChannelImportPolicy,
    opts: &stereo_detect::DetectOptions,
) -> Vec<ChannelScanOutcome> {
    let policy = policy.normalized();
    let mut outcomes = vec![ChannelScanOutcome::PolicyOff; requests.len()];
    if policy.is_off() {
        return outcomes;
    }
    if requests.is_empty() {
        return outcomes;
    }

    // Classify each request on the I/O-free fast path; the rest are grouped by path. The
    // channel count is fixed by one O(1) header probe (as in scan_source: a failed probe is
    // Pending). `None` = left to the file group; `Some` = decided in place.
    let mut resolved: Vec<Option<ChannelScanOutcome>> = Vec::with_capacity(requests.len());
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();

    for (index, request) in requests.iter().enumerate() {
        if !policy.is_smart() {
            // alwaysMono: no channel count or decoding needed; sourceless takes are excluded.
            resolved.push(Some(if request.source_path.is_some() {
                ChannelScanOutcome::ForcedMono
            } else {
                ChannelScanOutcome::NoSource
            }));
            continue;
        }
        let Some(path) = request.source_path else {
            resolved.push(Some(ChannelScanOutcome::NoSource));
            continue;
        };
        let channels = match request.source_channels {
            Some(c) if c > 0 => Some(c),
            _ => crate::audio_utils::try_read_audio_header_only(path)
                .map(|info| info.channels)
                .filter(|channels| *channels > 0),
        };
        match channels {
            Some(channels) if channels >= 2 => {}
            // A real mono source: decided, no decoding.
            Some(_) => {
                resolved.push(Some(ChannelScanOutcome::MonoSource));
                continue;
            }
            // Channel count unknown => Pending (not "mono"): retried later.
            None => {
                resolved.push(Some(ChannelScanOutcome::Pending));
                continue;
            }
        }
        let key = path.to_string_lossy().to_string();
        let group_index = match groups.iter().position(|(existing, _)| *existing == key) {
            Some(existing) => existing,
            None => {
                groups.push((key, Vec::new()));
                groups.len() - 1
            }
        };
        groups[group_index].1.push(index);
        resolved.push(None);
    }

    // Decide per file group; identical regions inside a group are decided once (pure dedup).
    for (_, member_indices) in groups.into_iter() {
        // All members share the path (the group key is the path).
        let path = requests[member_indices[0]]
            .source_path
            .unwrap_or_else(|| Path::new(""));
        // Unique regions of the group (bit patterns as keys, avoiding f64 hash ambiguity).
        let mut unique_regions: Vec<Option<(f64, f64)>> = Vec::new();
        let mut region_slots: std::collections::HashMap<(u64, u64), usize> =
            std::collections::HashMap::new();
        let mut member_slot: Vec<usize> = Vec::with_capacity(member_indices.len());
        for &member in &member_indices {
            let region = requests[member].region;
            let key = (
                region.map(|(s, _)| s.to_bits()).unwrap_or(0),
                region.map(|(_, e)| e.to_bits()).unwrap_or(0),
            );
            let slot = *region_slots.entry(key).or_insert_with(|| {
                unique_regions.push(region);
                unique_regions.len() - 1
            });
            member_slot.push(slot);
        }

        let verdicts = stereo_detect::verdict_for_regions(path, &unique_regions, opts);

        for (position, &member) in member_indices.iter().enumerate() {
            outcomes[member] = match verdicts[member_slot[position]] {
                ChannelVerdict::FakeStereo => ChannelScanOutcome::FakeStereo,
                ChannelVerdict::Mono => ChannelScanOutcome::MonoSource,
                ChannelVerdict::TrueStereo => ChannelScanOutcome::TrueStereo,
                ChannelVerdict::Unknown => ChannelScanOutcome::Pending,
            };
        }
    }

    // Entries decided in place land last (the groups do not cover them).
    for (index, slot) in resolved.into_iter().enumerate() {
        if let Some(outcome) = slot {
            outcomes[index] = outcome;
        }
    }
    outcomes
}

/// Inside the lock: applies a computed outcome to a take. Zero decoding, zero IO. Reports
/// "mode changed" and "record changed" separately: only the former invalidates render/formant
/// caches.
pub fn apply_resolution(take: &mut ClipTake, resolution: ChannelResolution) -> AppliedResolution {
    let mut applied = AppliedResolution::default();
    if let Some(mode) = resolution.mode {
        let mode = crate::channel_mode::TakeChannelMode::from_raw(mode).raw();
        if take.channel_mode != mode {
            take.channel_mode = mode;
            applied.mode_changed = true;
        }
    }
    if let Some(record) = resolution.record {
        if take.channel_decision != Some(record) {
            take.channel_decision = Some(record);
            applied.record_changed = true;
        }
    }
    applied
}

/// Whether applying the outcome to `take` would change its **channel mode** (the record alone
/// is bookkeeping and must not make an undo step). Same criterion as [`apply_resolution`],
/// but does not modify the take.
pub fn resolution_changes_mode(take: &ClipTake, resolution: ChannelResolution) -> bool {
    resolution
        .mode
        .map(|mode| crate::channel_mode::TakeChannelMode::from_raw(mode).raw() != take.channel_mode)
        .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AppliedResolution {
    pub mode_changed: bool,
    pub record_changed: bool,
}

impl AppliedResolution {
    pub fn any(self) -> bool {
        self.mode_changed || self.record_changed
    }
}

/// The take's source-domain consumed region; `None` when invalid (= whole file). The decision
/// covers only the segment that is actually heard.
pub fn take_consumption_region(take: &ClipTake) -> Option<(f64, f64)> {
    let start = take.source_start_sec;
    let end = take.source_end_sec;
    if start.is_finite() && end.is_finite() && end > start {
        Some((start, end))
    } else {
        None
    }
}

/// Applies to all takes of a clip (**decodes**, call outside the lock); returns how many
/// takes changed channel mode. For batches without authoritative channel info (VocalShifter
/// import).
pub fn resolve_clip_takes_channel_mode(
    clip: &mut crate::state::Clip,
    policy: &ChannelImportPolicy,
) -> usize {
    let resolutions: Vec<ChannelResolution> = clip
        .takes
        .iter()
        .map(|take| precompute_take_decision(take, policy))
        .collect();
    let mut changed = 0usize;
    for (take, resolution) in clip.takes.iter_mut().zip(resolutions) {
        if apply_resolution(take, resolution).mode_changed {
            changed += 1;
        }
    }
    changed
}

/// Applies the current import policy to freshly imported clips without channel authority.
/// **Decodes audio**, call outside the lock; returns the number of rewritten takes. Never
/// for REAPER import (it carries `CHANMODE`).
pub fn apply_policy_to_clips(clips: &mut [crate::state::Clip]) -> usize {
    let policy = crate::config::channel_import_policy();
    if policy.is_off() {
        return 0;
    }
    let mut changed = 0usize;
    for clip in clips.iter_mut() {
        changed += resolve_clip_takes_channel_mode(clip, &policy);
    }
    changed
}

#[cfg(test)]
mod tests;
