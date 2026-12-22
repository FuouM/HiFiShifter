use super::*;
use std::time::{Duration, Instant};

fn version(edit: u64) -> PreparedVersion {
    PreparedVersion {
        model: 1,
        edit,
        epoch: 1,
        assignment: 1,
        keys: vec![7],
    }
}

/// I8: the same version rendered repeatedly within the window must be stopped. The
/// looping inputs really do change, so only the repeating version tuple can detect it.
#[test]
fn the_repeat_gate_stops_a_self_exciting_render_loop() {
    let mut gate = RepeatRenderGate::default();
    let now = Instant::now();
    // The first LIMIT renders pass.
    for step in 0..REPEAT_RENDER_LIMIT {
        assert!(matches!(
            gate.observe(&version(9), now + Duration::from_millis(step as u64 * 10)),
            RepeatVerdict::Proceed
        ));
    }
    // Suppression starts at LIMIT + 1.
    let verdict = gate.observe(
        &version(9),
        now + Duration::from_millis(REPEAT_RENDER_LIMIT as u64 * 10),
    );
    match verdict {
        RepeatVerdict::Suppress { count, .. } => {
            assert_eq!(count, REPEAT_RENDER_LIMIT + 1);
        }
        RepeatVerdict::Proceed => panic!("同一版本第 {} 次必须被压住", REPEAT_RENDER_LIMIT + 1),
    }
}

/// Real edits always pass the gate: every slider-drag frame is a new version.
#[test]
fn a_real_edit_always_gets_through_the_repeat_gate() {
    let mut gate = RepeatRenderGate::default();
    let now = Instant::now();
    for step in 0..500u64 {
        assert!(
            matches!(
                gate.observe(&version(step), now + Duration::from_millis(step)),
                RepeatVerdict::Proceed
            ),
            "版本一直在变 ⇒ 每次都放行（第 {step} 帧）"
        );
    }
}

/// After the window expires the same version is counted afresh: a replay (user replays /
/// host refetches audio), not self-excitation.
#[test]
fn a_replay_after_the_window_is_not_treated_as_self_excitation() {
    let mut gate = RepeatRenderGate::default();
    let now = Instant::now();
    for step in 0..=REPEAT_RENDER_LIMIT {
        gate.observe(&version(3), now + Duration::from_millis(step as u64));
    }
    let later = now + REPEAT_RENDER_WINDOW + Duration::from_millis(1);
    assert!(matches!(
        gate.observe(&version(3), later),
        RepeatVerdict::Proceed
    ));
}

/// Version components: the first one that differs is the answer to "why render again".
/// The order is pinned so the word in the log stays stable (five components, five causes).
#[test]
fn the_deciding_component_names_the_first_difference() {
    let base = version(5);
    assert_eq!(
        PreparedVersion::deciding_component(&base, &base),
        "unchanged"
    );

    let mut edit = version(5);
    edit.edit = 6;
    assert_eq!(PreparedVersion::deciding_component(&base, &edit), "edit");

    let mut model = version(5);
    model.model = 2;
    model.edit = 6;
    assert_eq!(
        PreparedVersion::deciding_component(&base, &model),
        "model",
        "多个分量同时变时，报最先判定的那一个"
    );

    let mut epoch = version(5);
    epoch.epoch = 9;
    assert_eq!(PreparedVersion::deciding_component(&base, &epoch), "epoch");

    let mut assignment = version(5);
    assignment.assignment = 9;
    assert_eq!(
        PreparedVersion::deciding_component(&base, &assignment),
        "assignment"
    );

    let mut keys = version(5);
    keys.keys = vec![8];
    assert_eq!(PreparedVersion::deciding_component(&base, &keys), "keys");
}
