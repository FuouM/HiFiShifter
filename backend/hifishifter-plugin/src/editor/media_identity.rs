//! The single criterion for clip media identity: which sample source to attach to a take this
//! round.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/media_identity.md

/// Which link to attach this round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Authorized,
    Inherited,
    Pcm,
    LastKnown,
    /// Attach nothing: show a source-less placeholder.
    None,
}

/// Decides this round's media identity source. Order: host-switched take (none) >
/// `Authorized` > `Inherited` > `Pcm` > `LastKnown`; rationale in the design notes.
pub(crate) fn choose_link(
    host_switched_take: bool,
    has_authorized: bool,
    has_inherited: bool,
    has_pcm: bool,
    has_last_known: bool,
) -> Link {
    if host_switched_take {
        return Link::None;
    }
    if has_authorized {
        return Link::Authorized;
    }
    if has_inherited {
        return Link::Inherited;
    }
    if has_pcm {
        return Link::Pcm;
    }
    if has_last_known {
        return Link::LastKnown;
    }
    Link::None
}

/// Identity of the PCM this instance holds (input of the `Pcm` link), with its geometry so
/// downstream can draw the waveform and compute the duration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PcmFacts {
    pub source_id: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: usize,
    /// Whether this PCM can really be materialized this round; kept apart from "knowing the
    /// identity" because the host can revoke sample access while the identity stays.
    pub has_pcm: bool,
}

impl PcmFacts {
    /// Writes the media identity of this PCM into a take. Only the file identity family: source
    /// window, rate, name and channel mode are host geometry (same boundary as
    /// `apply_take_media`).
    pub(crate) fn apply(&self, take: &mut hifishifter_kernel::state::ClipTake) {
        take.source_path = Some(self.source_id.clone());
        take.source_path_relative = None;
        take.source_sample_rate = Some(self.sample_rate);
        take.duration_frames = Some(self.frames as u64);
        take.duration_sec = Some(if self.sample_rate == 0 {
            0.0
        } else {
            self.frames as f64 / f64::from(self.sample_rate)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Executable form of I2: with evidence from any link, never return `None`.
    #[test]
    fn a_known_identity_never_regresses_to_unknown() {
        for (authorized, inherited, pcm, last_known) in [
            (false, false, false, true),
            (false, false, true, false),
            (false, true, false, false),
            (true, false, false, false),
        ] {
            assert_ne!(
                choose_link(false, authorized, inherited, pcm, last_known),
                Link::None,
                "有证据却报未知：身份回退"
            );
        }
        assert_eq!(choose_link(false, false, false, false, false), Link::None);
    }

    /// The host switched the take => attach none (a placeholder beats the wrong samples).
    #[test]
    fn a_switched_take_is_never_papered_over() {
        assert_eq!(choose_link(true, true, true, true, true), Link::None);
    }

    /// Priority: host observation > split lineage > PCM in hand > last round's memory.
    #[test]
    fn the_link_order_is_authorized_inherited_pcm_last_known() {
        assert_eq!(choose_link(false, true, true, true, true), Link::Authorized);
        assert_eq!(choose_link(false, false, true, true, true), Link::Inherited);
        assert_eq!(choose_link(false, false, false, true, true), Link::Pcm);
        assert_eq!(
            choose_link(false, false, false, false, true),
            Link::LastKnown
        );
    }

    /// `PcmFacts::apply` writes media identity only and leaves host geometry alone.
    #[test]
    fn pcm_facts_write_media_identity_only() {
        let facts = PcmFacts {
            source_id: "s1".into(),
            sample_rate: 48_000,
            channels: 2,
            frames: 96_000,
            has_pcm: true,
        };
        let mut take: hifishifter_kernel::state::ClipTake = serde_json::from_value(
            serde_json::json!({"id": "t", "source_start_sec": 1.5, "playback_rate": 2.0}),
        )
        .unwrap();
        facts.apply(&mut take);
        assert_eq!(take.source_path.as_deref(), Some("s1"));
        assert_eq!(take.source_sample_rate, Some(48_000));
        assert_eq!(take.duration_frames, Some(96_000_u64));
        assert_eq!(take.duration_sec, Some(2.0));
        assert_eq!(take.source_start_sec, 1.5, "宿主几何不得被覆盖");
        assert_eq!(take.playback_rate, 2.0);
    }
}
