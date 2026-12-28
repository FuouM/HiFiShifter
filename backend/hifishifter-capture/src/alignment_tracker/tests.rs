use super::*;
use crate::tape_index::{BlockCandidate, BlockCandidateSet};

fn block(zeros: &[i64]) -> BlockCandidateSet {
    let mut set = BlockCandidateSet::default();
    for &zero in zeros {
        set.push(BlockCandidate {
            zero,
            take: 1,
            support_windows: 1,
        });
    }
    set
}

fn cont(zero: i64, ncc: Option<f32>) -> AlignmentContinuation {
    AlignmentContinuation { zero, ncc }
}

#[test]
fn a_unique_block_locks_the_zero_on_the_first_block() {
    let mut tracker = AlignmentTracker::default();
    let action = tracker.observe(&block(&[100]), &[], 0, 960, 1, 7);
    assert!(matches!(action, AlignmentAction::Locked { candidate, .. } if candidate.zero == 100));
    assert_eq!(tracker.state(), AlignmentState::Locked);
}

#[test]
fn two_identical_zeros_from_one_block_are_tracked_not_locked() {
    let mut tracker = AlignmentTracker::default();
    let action = tracker.observe(&block(&[100, 200]), &[], 0, 960, 1, 7);
    assert_eq!(action, AlignmentAction::None);
    assert_eq!(tracker.candidate_count(), 2);
    assert_eq!(tracker.state(), AlignmentState::Tracking);
}

#[test]
fn a_second_block_eliminates_the_false_candidate() {
    let mut tracker = AlignmentTracker::default();
    tracker.observe(&block(&[100, 200]), &[], 0, 960, 1, 7);
    let action = tracker.observe(
        &block(&[]),
        &[cont(100, Some(1.0)), cont(200, Some(0.5))],
        960,
        960,
        1,
        7,
    );
    assert!(matches!(action, AlignmentAction::Locked { candidate, .. } if candidate.zero == 100));
    assert_eq!(tracker.candidate_count(), 0);
    assert_eq!(tracker.state(), AlignmentState::Locked);
}

#[test]
fn a_contradiction_drops_only_that_candidate() {
    let mut tracker = AlignmentTracker::default();
    tracker.observe(&block(&[100, 200]), &[], 0, 960, 1, 7);
    tracker.observe(
        &block(&[]),
        &[cont(100, Some(1.0)), cont(200, Some(0.1))],
        960,
        960,
        1,
        7,
    );
    assert_eq!(tracker.state(), AlignmentState::Locked);
    assert_eq!(tracker.locked().unwrap().zero, 100);
}

#[test]
fn a_covered_block_that_mismatches_a_locked_zero_clears_the_lock() {
    let mut tracker = AlignmentTracker::default();
    tracker.observe(&block(&[100]), &[], 0, 960, 1, 7);
    assert_eq!(tracker.state(), AlignmentState::Locked);
    let action = tracker.observe(&block(&[]), &[cont(100, Some(0.2))], 960, 960, 1, 7);
    assert!(matches!(action, AlignmentAction::Contradiction { .. }));
    assert_eq!(tracker.state(), AlignmentState::Searching);
}

#[test]
fn a_block_outside_every_segment_is_not_a_contradiction() {
    let mut tracker = AlignmentTracker::default();
    tracker.observe(&block(&[100]), &[], 0, 960, 1, 7);
    let action = tracker.observe(&block(&[]), &[cont(100, None)], 960, 960, 1, 7);
    assert_eq!(action, AlignmentAction::None);
    assert_eq!(tracker.state(), AlignmentState::Locked);
}

#[test]
fn revision_or_first_raw_change_clears_the_candidates() {
    let mut tracker = AlignmentTracker::default();
    tracker.observe(&block(&[100, 200]), &[], 0, 960, 1, 7);
    assert!(matches!(tracker.expire(2, 7), AlignmentAction::Cleared));
    assert_eq!(tracker.candidate_count(), 0);
    tracker.observe(&block(&[100, 200]), &[], 0, 960, 2, 7);
    assert!(matches!(tracker.expire(2, 8), AlignmentAction::Cleared));
    assert_eq!(tracker.candidate_count(), 0);
}

#[test]
fn a_new_candidate_is_never_created_from_the_hint() {
    let mut tracker = AlignmentTracker::default();
    // No block candidate set and no continuation can name a zero.
    let action = tracker.observe(&BlockCandidateSet::default(), &[], 0, 960, 1, 7);
    assert_eq!(action, AlignmentAction::None);
    assert_eq!(tracker.candidate_count(), 0);
}

#[test]
fn an_ambiguous_set_never_locks_even_when_it_scores_better() {
    let mut tracker = AlignmentTracker::default();
    tracker.observe(&block(&[100, 200]), &[], 0, 960, 1, 7);
    let action = tracker.observe(
        &block(&[100, 200]),
        &[cont(100, Some(1.0)), cont(200, Some(0.9995))],
        960,
        960,
        1,
        7,
    );
    assert_eq!(action, AlignmentAction::None);
    assert_eq!(tracker.candidate_count(), 2);
    assert_ne!(tracker.state(), AlignmentState::Locked);
}

#[test]
fn more_than_the_candidate_cap_is_ambiguous_not_truncated() {
    let mut set = BlockCandidateSet::default();
    for zero in 0..=MAX_ALIGNMENT_CANDIDATES as i64 {
        assert!(
            set.push(BlockCandidate {
                zero,
                take: 1,
                support_windows: 1
            }) || set.overflowed()
        );
    }
    let mut tracker = AlignmentTracker::default();
    let action = tracker.observe(&set, &[], 0, 960, 1, 7);
    assert_eq!(action, AlignmentAction::None);
    assert!(tracker.overflowed());
    assert_eq!(tracker.candidate_count(), 0);
}
