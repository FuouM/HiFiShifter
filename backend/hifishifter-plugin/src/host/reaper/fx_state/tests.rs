use super::*;

/// An in-memory FX chain that replaces host readings with assertable values, so the shared
/// [`read_chain`] decision (name match, per-FX enabled/offline, chain switch) runs without a host.
struct FakeChain {
    entries: Vec<(&'static str, bool, bool)>,
    gate: ChainGate,
}

impl FakeChain {
    fn new(entries: &[(&'static str, bool, bool)]) -> Self {
        Self {
            entries: entries.to_vec(),
            gate: ChainGate::Open,
        }
    }

    /// A chain without a whole-chain switch (the only shape of take FX).
    fn without_master_switch(entries: &[(&'static str, bool, bool)]) -> Self {
        Self {
            entries: entries.to_vec(),
            gate: ChainGate::Unknown,
        }
    }
}

impl FxChain for FakeChain {
    fn count(&self) -> Result<i32, String> {
        Ok(self.entries.len() as i32)
    }
    fn name(&self, index: i32, buffer: &mut [c_char]) -> Result<bool, String> {
        for (slot, byte) in buffer
            .iter_mut()
            .zip(self.entries[index as usize].0.as_bytes())
        {
            *slot = *byte as c_char;
        }
        Ok(true)
    }
    fn enabled(&self, index: i32) -> Result<bool, String> {
        Ok(self.entries[index as usize].1)
    }
    fn offline(&self, index: i32) -> Result<bool, String> {
        Ok(self.entries[index as usize].2)
    }
    fn chain_enabled(&self) -> Result<ChainGate, String> {
        Ok(self.gate)
    }
}

/// No FX of this plugin on a track => unknown. Never guess "active" (disables the gate below)
/// nor "bypassed" (the user would hear nothing).
#[test]
fn no_matching_fx_is_unknown_not_a_guess() {
    assert_eq!(decide(0, 0, 0, ChainGate::Open), FxBypass::Unknown);
    assert_eq!(decide(0, 1, 0, ChainGate::Closed), FxBypass::Unknown);
    assert_eq!(
        read_chain(&FakeChain::new(&[]), "hifishifter"),
        Ok(ChainReading::unknown(ChainFacts {
            count: 0,
            matching: 0
        }))
    );
}

/// Any enabled same-class instance counts as active: with two instances on a track the host
/// hands the region to only one, so "at least one in use" is the only safe answer.
#[test]
fn one_enabled_instance_keeps_the_renderer_active() {
    assert_eq!(decide(2, 1, 0, ChainGate::Open), FxBypass::Active);
    assert_eq!(decide(1, 1, 0, ChainGate::Open), FxBypass::Active);
}

#[test]
fn every_way_the_host_stops_reading_us_reports_bypass() {
    // A single FX bypassed.
    assert_eq!(decide(1, 0, 0, ChainGate::Open), FxBypass::Bypassed);
    // FX offline (not loaded).
    assert_eq!(decide(1, 1, 1, ChainGate::Open), FxBypass::Bypassed);
    // Whole FX chain turned off.
    assert_eq!(decide(1, 1, 0, ChainGate::Closed), FxBypass::Bypassed);
}

/// "No whole-chain reading" is not "off".
///
/// Regression for the take FX silence: the old code read a nonexistent `B_TAKEFX`, the host
/// returned 0.0, the chain was judged bypassed and `prepare()` returned early (no sound).
#[test]
fn a_chain_without_a_master_switch_never_closes_the_gate() {
    let take = FakeChain::without_master_switch(&[("VST3: HiFiShifter", true, false)]);
    let reading = read_chain(&take, "hifishifter").unwrap();
    assert_eq!(reading.verdict, FxBypass::Active);
    assert_eq!(reading.gate, ChainGate::Unknown);
    // Per-FX readings still count: a really bypassed FX must report bypassed.
    let bypassed = FakeChain::without_master_switch(&[("VST3: HiFiShifter", false, false)]);
    assert_eq!(
        read_chain(&bypassed, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
    // Same for offline.
    let offline = FakeChain::without_master_switch(&[("VST3: HiFiShifter", true, true)]);
    assert_eq!(
        read_chain(&offline, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
}

/// A chain holding only other plugins and a same-name chain that is offline/bypassed must be
/// told apart: "unknown" versus "host will not read me".
///
/// Regression for the take FX fault: reading the track chain, or treating unreadable as active,
/// disables the bypass gate on take FX (bypassed yet still rendering).
#[test]
fn a_chain_without_our_class_name_never_borrows_a_verdict() {
    let other = FakeChain::new(&[("VST3: Someone Else", true, false)]);
    assert_eq!(
        read_chain(&other, "hifishifter").unwrap().verdict,
        FxBypass::Unknown
    );
    let empty = FakeChain::new(&[]);
    assert_eq!(
        read_chain(&empty, "hifishifter").unwrap().verdict,
        FxBypass::Unknown
    );
    let bypassed = FakeChain::new(&[("VST3: HiFiShifter", false, false)]);
    assert_eq!(
        read_chain(&bypassed, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
    let active = FakeChain::new(&[("VST3: HiFiShifter", true, false)]);
    assert_eq!(
        read_chain(&active, "hifishifter").unwrap().verdict,
        FxBypass::Active
    );
}

/// Same decision for both chains: whenever this plugin is on the chain the chain switch counts.
/// `chain_enabled` is the only reading that catches "every FX fine but the chain is off".
#[test]
fn the_chain_toggle_closes_the_gate_even_when_every_fx_is_enabled() {
    let mut chain = FakeChain::new(&[("VST3: HiFiShifter", true, false)]);
    chain.gate = ChainGate::Closed;
    assert_eq!(
        read_chain(&chain, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
}

/// `probe` only answers "am I on the chain"; it does not read enabled/offline.
#[test]
fn the_placement_probe_counts_matches_only() {
    let chain = FakeChain::new(&[
        ("VST3: HiFiShifter", false, true),
        ("VST3: Other", true, false),
        ("VST3: HiFiShifter (mono)", true, false),
    ]);
    assert_eq!(
        probe(&chain, "hifishifter"),
        Ok(ChainFacts {
            count: 3,
            matching: 2
        })
    );
    assert_eq!(
        probe(&FakeChain::new(&[]), "hifishifter"),
        Ok(ChainFacts {
            count: 0,
            matching: 0
        })
    );
}

/// The diagnostic line must carry the evidence: verdict, matched/total, enabled, offline, gate.
/// The string is pinned because it is the first-hand evidence for "no sound" reports;
/// `gate=unknown` must never read as `gate=open`.
#[test]
fn the_reading_names_the_fact_that_decided_it() {
    let take = FakeChain::without_master_switch(&[("VST3: HiFiShifter", true, false)]);
    assert_eq!(
        read_chain(&take, "hifishifter").unwrap().summary(),
        "found=1/1 enabled=1 offline=0 gate=unknown"
    );
    let mixed = FakeChain::new(&[
        ("VST3: HiFiShifter", true, false),
        ("VST3: Other", true, false),
    ]);
    assert_eq!(
        read_chain(&mixed, "hifishifter").unwrap().summary(),
        "found=1/2 enabled=1 offline=0 gate=open"
    );
    assert_eq!(ChainGate::Open.as_str(), "open");
    assert_eq!(ChainGate::Closed.as_str(), "closed");
    assert_eq!(ChainGate::Unknown.as_str(), "unknown");
    assert!(!ChainGate::Unknown.is_closed());
    assert!(ChainGate::Closed.is_closed());
}

/// The `FxBypass` encoding is a cross-thread contract: the writer (`sample_host_bypass`) and
/// readers (`prepare` / background job gate) must agree on each byte. Default 0 must be
/// `Unknown`, the only guarantee of "render as before".
#[test]
fn the_bypass_encoding_never_turns_unknown_into_a_verdict() {
    assert_eq!(FxBypass::decode(0), FxBypass::Unknown);
    assert_eq!(FxBypass::decode(1), FxBypass::Active);
    assert_eq!(FxBypass::decode(2), FxBypass::Bypassed);
    // Any future value must fall back to unknown, never active or bypassed.
    for raw in [3_u8, 7, 200, 255] {
        assert_eq!(FxBypass::decode(raw), FxBypass::Unknown, "raw={raw}");
    }
    // Round trip: each state must decode back to itself.
    for state in [FxBypass::Unknown, FxBypass::Active, FxBypass::Bypassed] {
        assert_eq!(FxBypass::decode(state.encode()), state);
    }
    // Only "definitely bypassed" may block rendering.
    assert!(FxBypass::decode(2).is_bypassed());
    assert!(!FxBypass::decode(0).is_bypassed());
    assert!(!FxBypass::decode(1).is_bypassed());
}

/// Combine rule: the project is silent only when every instance is definitely bypassed.
/// It is the only gate that skips a whole synthesis: too loose (Unknown as bypassed) silences
/// hosts without readings, too strict makes "track 1 bypassed, track 2 fine" never render.
#[test]
fn only_an_unanimous_bypass_skips_the_render() {
    use FxBypass::{Active, Bypassed, Unknown};
    assert_eq!(combine(&[]), Unknown, "没有实例 ⇒ 无从判断");
    assert_eq!(combine(&[Bypassed]), Bypassed);
    assert_eq!(combine(&[Bypassed, Bypassed]), Bypassed);
    // Any instance still in use forces rendering.
    assert_eq!(combine(&[Bypassed, Active]), Active);
    assert_eq!(combine(&[Active]), Active);
    // Unreadable must behave as before: not skipped along with another instance's verdict.
    assert_eq!(combine(&[Bypassed, Unknown]), Unknown);
    assert_eq!(combine(&[Unknown]), Unknown);
    assert_eq!(combine(&[Unknown, Active]), Active);
    // Only `Bypassed` may block rendering.
    assert!(combine(&[Bypassed, Bypassed]).is_bypassed());
    assert!(!combine(&[Bypassed, Unknown]).is_bypassed());
    assert!(!combine(&[Bypassed, Active]).is_bypassed());
}

/// The tri-state codes are part of the diagnostics contract: changing a literal changes how
/// logs and diagnostic bundles read.
#[test]
fn the_state_names_are_stable() {
    assert_eq!(FxBypass::Active.as_str(), "active");
    assert_eq!(FxBypass::Bypassed.as_str(), "bypassed");
    assert_eq!(FxBypass::Unknown.as_str(), "unknown");
    assert!(FxBypass::Bypassed.is_bypassed());
    assert!(!FxBypass::Unknown.is_bypassed());
    assert!(!FxBypass::Active.is_bypassed());
}
