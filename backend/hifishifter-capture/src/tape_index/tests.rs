use super::*;

struct TestTape {
    origin: i64,
    left: Vec<f32>,
    covered: Vec<Range<i64>>,
}

impl TapeSamples for TestTape {
    fn origin(&self) -> i64 {
        self.origin
    }
    fn left(&self) -> &[f32] {
        &self.left
    }
    fn right(&self) -> &[f32] {
        &[]
    }
    fn covered(&self) -> &[Range<i64>] {
        &self.covered
    }
}

fn noise(frames: usize, seed: u64) -> Vec<f32> {
    let mut state = seed | 1;
    (0..frames)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 40) as f32 / (1_u64 << 24) as f32) - 0.5
        })
        .collect()
}

fn tape(frames: usize) -> TestTape {
    TestTape {
        origin: 768_000,
        left: noise(frames, 17),
        covered: Vec::new(),
    }
}

fn segment(tape_start: i64, tape_end: i64, project_start: i64, take: u64) -> ProjectMapSegment {
    ProjectMapSegment {
        tape_start,
        tape_end,
        project_start,
        take,
    }
}

fn block<'a>(left: &'a [f32], frames_before: i64) -> ProbeBlock<'a> {
    ProbeBlock {
        left,
        right: &[],
        frames_before,
    }
}

#[test]
fn a_unique_window_yields_one_zero_at_a_non_hop_offset() {
    let tape = tape(8_192);
    let index = TapeIndex::build(&tape).unwrap();
    let start = 2_983;
    let samples = tape.left[start..start + 960].to_vec();
    let set = index.match_block(&block(&samples, 0), &[segment(0, 8_192, tape.origin, 1)]);
    assert_eq!(set.candidate_count(), 1);
    assert_eq!(set.candidates()[0].zero, tape.origin + start as i64);
    assert_eq!(set.candidates()[0].take, 1);
}

#[test]
fn a_repeated_window_yields_every_occurrence_not_a_best_one() {
    let mut left = noise(8_192, 19);
    let window = left[100..100 + TAPE_WINDOW].to_vec();
    left[4_000..4_000 + TAPE_WINDOW].copy_from_slice(&window);
    let tape = TestTape {
        origin: 0,
        left,
        covered: Vec::new(),
    };
    let index = TapeIndex::build(&tape).unwrap();
    let occurrences = index.occurrences(&tape.left[100..100 + TAPE_WINDOW]);
    assert!(occurrences.contains(&100));
    assert!(occurrences.contains(&4_000));
    assert_eq!(occurrences.len(), 2);
}

#[test]
fn a_silent_window_is_never_a_candidate() {
    let tape = TestTape {
        origin: 0,
        left: vec![0.0; 4_096],
        covered: Vec::new(),
    };
    let index = TapeIndex::build(&tape).unwrap();
    let silent = vec![0.0_f32; 960];
    let set = index.match_block(&block(&silent, 0), &[segment(0, 4_096, 0, 1)]);
    assert!(set.is_empty());
}

#[test]
fn a_block_that_straddles_a_segment_start_still_locates_itself() {
    let tape = tape(5_000);
    let index = TapeIndex::build(&tape).unwrap();
    let prefix = 300usize;
    let mut samples = noise(prefix, 5);
    samples.extend_from_slice(&tape.left[..960 - prefix]);
    let frames_before = tape.origin - prefix as i64;
    let set = index.match_block(
        &block(&samples, frames_before),
        &[segment(0, 5_000, tape.origin, 1)],
    );
    assert_eq!(set.candidate_count(), 1);
    assert_eq!(set.candidates()[0].zero, 0);
}

#[test]
fn a_block_with_no_tape_content_yields_no_candidate() {
    let tape = tape(5_000);
    let index = TapeIndex::build(&tape).unwrap();
    let samples = noise(960, 99);
    let set = index.match_block(&block(&samples, 0), &[segment(0, 5_000, tape.origin, 1)]);
    assert!(set.is_empty());
}

#[test]
fn a_window_crossing_a_coverage_hole_is_not_used() {
    let tape = TestTape {
        origin: 0,
        left: noise(4_096, 23),
        covered: vec![0..1_000, 1_500..3_000],
    };
    let index = TapeIndex::build(&tape).unwrap();
    let window = &tape.left[800..800 + TAPE_WINDOW];
    assert!(index.occurrences(window).is_empty());
}

#[test]
fn a_candidate_names_its_take() {
    let tape = tape(5_000);
    let index = TapeIndex::build(&tape).unwrap();
    let samples = tape.left[2_600..2_600 + 960].to_vec();
    let segments = [
        segment(0, 2_500, tape.origin, 1),
        segment(2_500, 5_000, tape.origin + 2_500, 2),
    ];
    let set = index.match_block(&block(&samples, 0), &segments);
    assert_eq!(set.candidate_count(), 1);
    assert_eq!(set.candidates()[0].take, 2);
}

#[test]
fn a_window_that_occurs_more_than_the_cap_is_ambiguous_not_truncated() {
    let mut left = noise(12_000, 29);
    let pattern = noise(TAPE_WINDOW, 31);
    for index in 0..10 {
        let at = index * 1_000;
        left[at..at + TAPE_WINDOW].copy_from_slice(&pattern);
    }
    let tape = TestTape {
        origin: 0,
        left,
        covered: Vec::new(),
    };
    let index = TapeIndex::build(&tape).unwrap();
    let mut samples = noise(960, 37);
    samples[..TAPE_WINDOW].copy_from_slice(&pattern);
    let set = index.match_block(&block(&samples, 0), &[segment(0, 12_000, 0, 1)]);
    assert!(set.overflowed());
    assert_eq!(set.candidate_count(), 0);
}

#[test]
fn an_empty_or_tiny_tape_builds_no_index() {
    let empty = TestTape {
        origin: 0,
        left: Vec::new(),
        covered: Vec::new(),
    };
    assert!(TapeIndex::build(&empty).is_none());
    let tiny = TestTape {
        origin: 0,
        left: vec![0.25; 100],
        covered: Vec::new(),
    };
    assert!(TapeIndex::build(&tiny).is_none());
}

#[test]
fn the_suffix_array_lookup_agrees_with_bruteforce_on_random_tapes() {
    let left = noise(3_000, 41);
    let tape = TestTape {
        origin: 0,
        left,
        covered: Vec::new(),
    };
    let index = TapeIndex::build(&tape).unwrap();
    for start in [0usize, 17, 511, 1_003, 2_000] {
        let window = &tape.left[start..start + TAPE_WINDOW];
        let mut expected = Vec::new();
        for candidate in 0..=tape.left.len() - TAPE_WINDOW {
            let same = (0..TAPE_WINDOW).all(|offset| {
                f32_order_key(tape.left[candidate + offset])
                    == f32_order_key(tape.left[start + offset])
            });
            if same {
                expected.push(candidate as u32);
            }
        }
        assert_eq!(index.occurrences(window), expected.as_slice());
    }
}
