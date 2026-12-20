use super::*;

const RATE: f64 = 48_000.0;

fn input(raw: i64, frames: usize, playing: bool, rising: bool) -> ClockInput {
    ClockInput {
        raw_start: raw,
        frames,
        rate: RATE,
        playing,
        playing_rising: rising,
        recording_rising: false,
        cycle_active: false,
        cycle_wrap: false,
        continuity: Continuity::Continuous,
        had_previous: false,
        session_phase: SessionPhase::Starting,
        session_frames: 0,
        session_new_epoch: true,
        capture_origin_raw: None,
        persisted_event_origin: None,
        music: None,
        tempo: None,
        capture_armed: true,
        transport_start: true,
    }
}

fn feed(state: &mut ClockState, mut block: ClockInput) -> ClockDecision {
    block.had_previous = state.last_frames > 0;
    block.session_new_epoch = false;
    block.session_phase = SessionPhase::Starting;
    block.session_frames = state.session_frames;
    state.observe(block)
}

fn event_origin(decision: ClockDecision) -> Option<i64> {
    match decision.domain {
        ClockDomain::Event { origin, .. } => Some(origin),
        _ => None,
    }
}

#[test]
fn event_pre_roll_is_pending_not_project() {
    let mut state = ClockState::default();
    let first = state.observe(input(2_880_000, 848, false, false));
    assert_eq!(first.domain, ClockDomain::PendingAbsolute);
    assert!(!first.position_trusted);
    assert!(first.publish_deferred);
    assert_eq!(first.local_start, 2_880_000);
    assert_eq!(first.rebase_frames, 0);
}

#[test]
fn event_switch_drops_disconnected_pre_roll() {
    let mut state = ClockState::default();
    let mut first = input(2_880_000, 848, false, false);
    first.capture_origin_raw = Some(2_880_000);
    first.music = Some(24_414.0);
    let pending = state.observe(first);
    assert_eq!(pending.domain, ClockDomain::PendingAbsolute);
    // Host pins the pre-roll position: the local position advances by block length.
    let mut pinned = input(2_880_000, 848, false, false);
    pinned.capture_origin_raw = Some(2_880_000);
    pinned.music = Some(24_414.0);
    let second = feed(&mut state, pinned);
    assert!(!second.position_trusted);
    assert_eq!(second.local_start, 2_880_848);
    // First relative-domain block: raw=36,016, kPlaying=1, music fallback.
    let mut switched = input(36_016, 848, true, true);
    switched.capture_origin_raw = Some(2_880_000);
    switched.music = Some(1.5);
    let decision = feed(&mut state, switched);
    assert_eq!(event_origin(decision), Some(2_880_000));
    assert_eq!(decision.local_start, 36_016);
    assert_eq!(decision.rebase_frames, -2_880_000);
    assert_eq!(decision.prune_before, 36_016);
    assert!(decision.position_trusted);
    assert!(!decision.publish_deferred);
    assert!(!decision.seek);
}

#[test]
fn event_switch_keeps_adjacent_pre_roll() {
    let mut state = ClockState::default();
    let mut first = input(2_880_000, 848, false, false);
    first.capture_origin_raw = Some(2_880_000);
    first.music = Some(24_414.0);
    state.observe(first);
    let mut switched = input(848, 848, true, true);
    switched.capture_origin_raw = Some(2_880_000);
    switched.music = Some(1.5);
    let decision = feed(&mut state, switched);
    assert_eq!(event_origin(decision), Some(2_880_000));
    assert_eq!(decision.local_start, 848);
    assert_eq!(decision.prune_before, 848);
}

#[test]
fn event_origin_zero_is_legal() {
    assert!(origin_valid(0, 0, Some(0.0), Some(120.0), RATE));
    assert!(origin_valid(0, 24_000, Some(1.0), Some(120.0), RATE));
    let mut state = ClockState::default();
    state.event_origin = Some(0);
    let decision = state.observe(input(24_000, 1_000, true, false));
    assert_eq!(event_origin(decision), Some(0));
    assert_eq!(decision.local_start, 24_000);
}

#[test]
fn track_pre_roll_resolves_project() {
    let mut state = ClockState::default();
    let first = state.observe(input(2_880_000, 848, false, false));
    assert_eq!(first.domain, ClockDomain::PendingAbsolute);
    let mut second = input(2_916_016, 848, true, true);
    second.music = Some(24_414.0);
    let decision = feed(&mut state, second);
    assert_eq!(decision.domain, ClockDomain::Project);
    assert_eq!(decision.local_start, 2_916_016);
    assert_eq!(decision.rebase_frames, 0);
    assert_eq!(decision.prune_before, 0);
    assert!(decision.position_trusted);
    assert!(!decision.publish_deferred);
}

#[test]
fn track_seek_to_zero_is_not_event() {
    let mut state = ClockState::default();
    state.confirm_project();
    state.observe(input(31 * 48_000, 848, true, true));
    let mut seek = input(5 * 48_000, 848, true, false);
    seek.continuity = Continuity::Discontinuous;
    let decision = feed(&mut state, seek);
    assert!(decision.seek);
    assert!(!decision.switched);
    assert_eq!(decision.rebase_frames, 0);
}

#[test]
fn stale_zero_origin_is_rejected() {
    // Project-level music=28635, raw=3,378,000: origin=0 would pull the whole take to project 0.
    assert!(!origin_valid(
        0,
        3_378_000,
        Some(28_635.0),
        Some(120.0),
        RATE
    ));
    let mut state = ClockState::default();
    state.event_origin = Some(0);
    let mut first = input(3_378_000, 1_200, false, false);
    first.music = Some(28_635.0);
    first.tempo = Some(120.0);
    let decision = state.observe(first);
    assert_eq!(decision.domain, ClockDomain::PendingAbsolute);
    assert!(!decision.position_trusted);
}

#[test]
fn event_mid_playback_keeps_offset() {
    // Known event origin 31 s; host reports absolute 41 s first, then relative 10 s.
    let mut state = ClockState::default();
    state.event_origin = Some(31 * 48_000);
    let first = state.observe(input(41 * 48_000, 1_000, true, false));
    assert_eq!(
        first.domain,
        ClockDomain::Event {
            origin: 31 * 48_000,
            raw_domain: RawDomain::Absolute
        }
    );
    assert_eq!(first.local_start, 10 * 48_000);
    let second = feed(&mut state, input(10 * 48_000, 1_000, true, false));
    assert_eq!(
        second.domain,
        ClockDomain::Event {
            origin: 31 * 48_000,
            raw_domain: RawDomain::Relative
        }
    );
    assert_eq!(second.local_start, 10 * 48_000);
    assert_eq!(second.rebase_frames, 0);
}

#[test]
fn event_origin_persists_across_epochs() {
    let mut state = ClockState::default();
    state.event_origin = Some(31 * 48_000);
    state.domain = ClockDomain::Event {
        origin: 31 * 48_000,
        raw_domain: RawDomain::Relative,
    };
    let decision = state.observe(input(10 * 48_000, 1_000, true, true));
    assert_eq!(decision.local_start, 10 * 48_000);
    assert_eq!(decision.rebase_frames, 0);
}

#[test]
fn event_sidecar_origin_is_not_end_minus_raw() {
    let mut state = ClockState::default();
    let mut first = input(906_000, 32_768, false, false);
    first.capture_origin_raw = Some(906_000);
    first.music = Some(24_414.0);
    state.observe(first);
    // The first relative reading is held back by the lookbehind; the next block is 38064.
    let mut second = input(38_064, 5_296, true, true);
    second.capture_origin_raw = Some(906_000);
    second.music = Some(1.5);
    let decision = feed(&mut state, second);
    assert_eq!(decision.rebase_frames, -906_000);
    // end - raw would give 900704 and leave a 5296-frame false hole.
    assert_ne!(decision.rebase_frames, -(938_768 - 38_064));
}

#[test]
fn event_start_at_half_second() {
    let mut state = ClockState::default();
    // Event origin 0.5 s; first block 0.5..1.1 s, next block's relative reading 0.6 s.
    let mut first = input(24_000, 28_800, false, false);
    first.capture_origin_raw = Some(24_000);
    first.music = Some(24_414.0);
    state.observe(first);
    let mut second = input(28_800, 24_000, true, true);
    second.capture_origin_raw = Some(24_000);
    second.music = Some(1.2);
    let decision = feed(&mut state, second);
    assert_eq!(decision.rebase_frames, -24_000);
    assert_eq!(decision.local_start, 28_800);
}

#[test]
fn event_reverse_switch_keeps_audio_continuity() {
    let mut state = ClockState::default();
    state.domain = ClockDomain::Event {
        origin: 31 * 48_000,
        raw_domain: RawDomain::Relative,
    };
    state.event_origin = Some(31 * 48_000);
    state.last_raw = 24_000;
    state.last_local_end = 24_000;
    state.last_frames = 1;
    let decision = feed(&mut state, input(31 * 48_000 + 24_000, 1_000, true, false));
    assert_eq!(
        decision.domain,
        ClockDomain::Event {
            origin: 31 * 48_000,
            raw_domain: RawDomain::Absolute
        }
    );
    assert_eq!(decision.local_start, 24_000);
    assert_eq!(decision.rebase_frames, 0);
}

#[test]
fn a_playing_edge_from_paused_is_not_a_domain_switch() {
    let mut state = ClockState::default();
    state.confirm_project();
    state.observe(input(31 * 48_000, 1_000, true, true));
    let mut edge = input(0, 1_000, true, true);
    edge.session_new_epoch = true;
    edge.session_phase = SessionPhase::Paused;
    edge.capture_origin_raw = Some(31 * 48_000);
    let decision = state.observe(edge);
    // With a known Event origin the first block resolves absolute/relative; without one it
    // must be Project.
    assert!(!decision.switched || decision.rebase_frames == 0);
}

#[test]
fn pending_expires_to_project() {
    let mut state = ClockState::default();
    state.observe(input(2_880_000, 848, false, false));
    let mut block = input(2_880_000, 848, false, false);
    block.had_previous = true;
    block.session_new_epoch = false;
    block.session_frames = 48_000 * 3;
    let decision = state.observe(block);
    assert_eq!(decision.domain, ClockDomain::Project);
    assert!(decision.position_trusted);
}

#[test]
fn origin_valid_accepts_relative_reading() {
    // Event origin 2,880,000; relative reading 36,016 (music 1.5 beats).
    assert!(origin_valid(
        2_880_000,
        36_016,
        Some(1.5),
        Some(120.0),
        RATE
    ));
}

#[test]
fn reset_session_drops_pending_and_keeps_event_origin() {
    let mut state = ClockState::default();
    state.observe(input(2_880_000, 848, false, false));
    state.reset_session();
    assert_eq!(state.domain, ClockDomain::Unknown);
    state.event_origin = Some(2_880_000);
    state.domain = ClockDomain::Event {
        origin: 2_880_000,
        raw_domain: RawDomain::Relative,
    };
    state.reset_session();
    assert_eq!(
        state.domain,
        ClockDomain::Event {
            origin: 2_880_000,
            raw_domain: RawDomain::Relative
        }
    );
}
