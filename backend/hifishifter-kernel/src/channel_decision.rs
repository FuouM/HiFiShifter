//! Take-level channel decision record: origin, verdict and validity of a folding decision.
//!
//! Design notes: docs/backend/hifishifter-kernel/channel_decision.md

use serde::{Deserialize, Serialize};

// ─── Origin ──────────────────────────────────────────────────────────────────

pub const ORIGIN_AUTO: u8 = 0;
/// Channel mode set explicitly by the user; automatic scans **never overwrite** it.
/// The `CHANMODE` imported from REAPER counts here too: it is an authoritative host field.
pub const ORIGIN_USER: u8 = 1;

// ─── Automatic verdicts ──────────────────────────────────────────────────────

pub const VERDICT_MONO: u8 = 0;
pub const VERDICT_TRUE_STEREO: u8 = 1;
pub const VERDICT_FAKE_STEREO: u8 = 2;
/// Unreadable this time (source missing / undecodable / channel count unknown): **retry on
/// the next open**. Kept distinct from "mono": recording "unreadable" as "mono" would make a
/// missed detection permanently silent.
pub const VERDICT_PENDING: u8 = 3;
/// Decided by the user, no automatic verdict (`origin` must be [`ORIGIN_USER`]).
pub const VERDICT_USER: u8 = 4;
/// Policy "convert everything to mono": no content check, fold directly. Recorded apart from
/// [`VERDICT_FAKE_STEREO`] ("we looked, L/R equal") so scan reports do not misstate detection.
pub const VERDICT_FORCED_MONO: u8 = 5;

/// Full context of one channel decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelDecisionRecord {
    #[serde(default)]
    pub origin: u8,
    #[serde(default)]
    pub verdict: u8,
    /// Channel mode written when the user chose explicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_mode: Option<i32>,
    /// Content fingerprint of the source at decision time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<u64>,
    #[serde(default)]
    pub policy_sig: u64,
    /// Decided source-domain region (millisecond-quantized, like the decision cache); `None` =
    /// whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_q: Option<(i64, i64)>,
}

impl ChannelDecisionRecord {
    pub fn auto(
        verdict: u8,
        fingerprint: Option<u64>,
        policy_sig: u64,
        region_q: Option<(i64, i64)>,
    ) -> Self {
        Self {
            origin: ORIGIN_AUTO,
            verdict,
            chosen_mode: None,
            fingerprint,
            policy_sig,
            region_q,
        }
    }

    pub fn pending(
        fingerprint: Option<u64>,
        policy_sig: u64,
        region_q: Option<(i64, i64)>,
    ) -> Self {
        Self::auto(VERDICT_PENDING, fingerprint, policy_sig, region_q)
    }

    /// Seal record for an explicit user decision. `chosen_mode` is **required**: the point of
    /// a seal is remembering what the user chose; a bare marker is unverifiable and was once
    /// fabricated in bulk at the load boundary.
    pub fn user(chosen_mode: i32) -> Self {
        Self {
            origin: ORIGIN_USER,
            verdict: VERDICT_USER,
            chosen_mode: Some(crate::channel_mode::TakeChannelMode::from_raw(chosen_mode).raw()),
            fingerprint: None,
            policy_sig: 0,
            region_q: None,
        }
    }

    pub fn is_user(self) -> bool {
        self.origin == ORIGIN_USER
    }

    /// Whether this is a **trusted** user seal: only records with `chosen_mode` count
    /// (see [`Self::is_user`] and the docs page).
    pub fn is_trusted_user_seal(self) -> bool {
        self.is_user() && self.chosen_mode.is_some()
    }

    pub fn is_pending(self) -> bool {
        self.origin == ORIGIN_AUTO && self.verdict == VERDICT_PENDING
    }

    /// Whether this is an **untrusted** user seal: marked "user decided" without a recorded
    /// choice. Such records only come from the old bulk fabrication at the load boundary
    /// (see [`Self::is_trusted_user_seal`]) and must be cleared as "undecided".
    pub fn is_untrusted_user_seal(self) -> bool {
        self.is_user() && self.chosen_mode.is_none()
    }

    /// Whether the verdict is **still valid** for the given context (usable directly, zero
    /// decoding). User records are never "authoritative": they are respected, not consumed
    /// by automatic flows.
    pub fn is_authoritative_for(
        self,
        fingerprint: Option<u64>,
        policy_sig: u64,
        region_q: Option<(i64, i64)>,
    ) -> bool {
        if self.is_user() || self.is_pending() {
            return false;
        }
        // No fingerprint => cannot prove the source is unchanged => the verdict is not reusable.
        if self.fingerprint.is_none() {
            return false;
        }
        self.fingerprint == fingerprint
            && self.policy_sig == policy_sig
            && self.region_q == region_q
    }
}

/// Whether the take is a candidate for the **automatic scan**: never decided, decided but the
/// context changed (fingerprint/policy/region), or unreadable last time. Only a trusted user
/// seal excludes it.
pub fn needs_auto_scan(
    record: Option<ChannelDecisionRecord>,
    fingerprint: Option<u64>,
    policy_sig: u64,
    region_q: Option<(i64, i64)>,
) -> bool {
    match record {
        None => true,
        Some(record) => {
            !record.is_trusted_user_seal()
                && !record.is_authoritative_for(fingerprint, policy_sig, region_q)
        }
    }
}

#[cfg(test)]
mod tests;
