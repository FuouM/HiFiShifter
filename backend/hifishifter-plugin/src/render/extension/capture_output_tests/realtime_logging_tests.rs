//! Pass boundaries driven through `ExtensionOwner::process_audio`: the audio thread must not
//! allocate, lock or log; the heartbeat drains and logs the queued lines (`rt_events`).

use super::*;
use crate::audio_block::{AudioBlock, InputBus, OutputBus};
use crate::block_context::BlockContext;

const FRAMES: usize = 4_800;

/// Distinct, non-silent content per `seed` (a repeated buffer would read as a stopped repeat).
fn samples(seed: u32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|index| {
            let mixed = (index as u32).wrapping_mul(7).wrapping_add(seed * 131);
            0.05 + (mixed % 97) as f32 / 200.0
        })
        .collect()
}

/// Runs one block through `process_audio` on the calling thread and returns the number of heap
/// calls made by that call alone (buffers are built outside the guard).
fn process_counted(owner: &ExtensionOwner, mode: i32, context: BlockContext, seed: u32) -> usize {
    let mut input_left = samples(seed, FRAMES);
    let mut input_right = samples(seed + 1, FRAMES);
    let input_planes = [input_left.as_mut_ptr(), input_right.as_mut_ptr()];
    let mut output_left = vec![0.0_f32; FRAMES];
    let mut output_right = vec![0.0_f32; FRAMES];
    let mut output_planes = [output_left.as_mut_ptr(), output_right.as_mut_ptr()];
    let mut silence = 0_u64;
    // SAFETY: both plane arrays hold two pointers to `FRAMES` live samples for this call.
    let mut block = AudioBlock {
        frames: FRAMES,
        mode,
        input: unsafe { InputBus::new(input_planes.as_ptr(), 2) },
        output: OutputBus::new(&mut output_planes, &mut silence),
        in_place: false,
    };
    crate::test_allocator::begin();
    // SAFETY: same buffers as above, used only within this call.
    let outcome = unsafe { owner.process_audio(&mut block, Some(context), 0) };
    let allocations = crate::test_allocator::end();
    assert_ne!(outcome, RenderOutcome::Invalid);
    allocations
}

fn drained(owner: &ExtensionOwner) -> Vec<RtLogLine> {
    let mut lines = Vec::new();
    owner.drain_realtime_logs(|line| lines.push(line));
    lines
}

/// A host that pins the position and feeds changing audio (the VEGAS start-window shape).
fn pinned_context() -> BlockContext {
    BlockContext {
        sample_rate: 48_000.0,
        project_time_samples: 1_000,
        playing: false,
        ..Default::default()
    }
}

/// An owner ready for the block path, plus one throwaway block so process-wide lazy state that
/// is not under test is initialised before any guarded call.
fn warm_owner() -> Arc<ExtensionOwner> {
    let throwaway = insert_owner();
    throwaway.warm_audio_caches();
    process_counted(&throwaway, 0, pinned_context(), 900);
    let owner = insert_owner();
    owner.warm_audio_caches();
    owner
}

/// Feeds pinned blocks until the feed stream begins; returns the drained `feed begin` line.
fn feed_until_pinned_begin(owner: &ExtensionOwner) -> RtLogLine {
    for seed in 0..40 {
        let allocations = process_counted(owner, 0, pinned_context(), seed);
        assert_eq!(allocations, 0, "block {seed} allocated on the audio thread");
        let found = drained(owner)
            .into_iter()
            .find(|line| line.text.starts_with("[capture] feed begin"));
        if let Some(line) = found {
            return line;
        }
    }
    panic!("a pinned feed never began");
}

/// Play start, jump and stop through `process_audio`: zero allocations, and the pass-boundary
/// lines come out of the drain with their former text.
#[test]
fn a_transport_jump_after_a_pinned_feed_logs_only_through_the_drain() {
    let owner = warm_owner();
    let begin = feed_until_pinned_begin(&owner);
    assert_eq!(begin.level, log::Level::Info);
    assert!(
        begin
            .text
            .starts_with("[capture] feed begin kind=pinned raw=1000 tape="),
        "{}",
        begin.text
    );
    assert!(
        begin.text.contains(" frames=4800 project="),
        "{}",
        begin.text
    );
    assert!(
        begin.text.contains(" first_raw=1000 alignment_ready="),
        "{}",
        begin.text
    );

    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    let blocks = geometry.feed_blocks.load(Ordering::Acquire);
    let fed = geometry.feed_frames.load(Ordering::Acquire);
    // Play start at a far position: the host jumped, the pinned stream ends.
    let jump = BlockContext {
        project_time_samples: 96_000,
        playing: true,
        ..pinned_context()
    };
    assert_eq!(process_counted(&owner, 0, jump, 100), 0);
    let passes = geometry.pass.load(Ordering::Acquire);
    let lines = drained(&owner);
    let end = lines
        .iter()
        .find(|line| line.text.starts_with("[capture] feed end"))
        .expect("the jump ends the pinned feed stream");
    assert_eq!(end.level, log::Level::Info);
    assert!(
        end.text.starts_with(&format!(
            "[capture] feed end blocks={blocks} frames={fed} reason=transport first_raw="
        )),
        "{}",
        end.text
    );
    assert!(
        end.text
            .ends_with(&format!(" last_raw=96000 passes={passes}")),
        "{}",
        end.text
    );

    // Rolling, then stop: no further audio-thread output, still no allocation.
    let rolling = BlockContext {
        project_time_samples: 96_000 + FRAMES as i64,
        ..jump
    };
    assert_eq!(process_counted(&owner, 0, rolling, 101), 0);
    let stopped = BlockContext {
        project_time_samples: 96_000 + 2 * FRAMES as i64,
        playing: false,
        ..jump
    };
    assert_eq!(process_counted(&owner, 0, stopped, 102), 0);
    assert!(drained(&owner).is_empty());
}

/// Stop/reset of a pinned feed stream queues `feed end ... reason=reset` without allocating.
#[test]
fn resetting_a_pinned_feed_logs_only_through_the_drain() {
    let owner = warm_owner();
    feed_until_pinned_begin(&owner);
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    let expected = format!(
        "[capture] feed end blocks={} frames={} reason=reset first_raw={} last_raw={} passes={}",
        geometry.feed_blocks.load(Ordering::Acquire),
        geometry.feed_frames.load(Ordering::Acquire),
        geometry.feed_first_raw.load(Ordering::Acquire),
        geometry.last_raw_start.load(Ordering::Acquire),
        geometry.pass.load(Ordering::Acquire),
    );
    crate::test_allocator::begin();
    owner.reset_transport_session("test");
    assert_eq!(crate::test_allocator::end(), 0);
    let lines = drained(&owner);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].level, log::Level::Info);
    assert_eq!(lines[0].text, expected);
}

/// An explicit offline pass begin goes through the drain too (debug level, former text).
#[test]
fn an_offline_pass_begin_logs_only_through_the_drain() {
    let owner = warm_owner();
    crate::test_allocator::begin();
    let local = owner.note_offline_block(500, 48_000.0, 2, 480);
    assert_eq!(crate::test_allocator::end(), 0);
    assert_eq!(local, Some(0));
    let lines = drained(&owner);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].level, log::Level::Debug);
    assert_eq!(
        lines[0].text,
        "[capture] pass begin run=1 kind=offline raw=500 local=0 frames=480 same_run=false"
    );
}

/// The first `process()` on a host audio thread this plug-in has never run on must not
/// allocate (the MIDI preview read used to create a per-thread debt node).
#[test]
fn the_first_block_on_a_fresh_audio_thread_does_not_allocate() {
    let owner = warm_owner();
    // Material + raw tape: the block reaches the snapshot copy and the MIDI preview read.
    record(&owner, 256);
    owner.sync_raw_tape();
    let playing = BlockContext {
        sample_rate: 48_000.0,
        project_time_samples: 0,
        playing: true,
        ..Default::default()
    };
    for seed in 0..3 {
        process_counted(&owner, 0, playing, seed);
    }
    let cold = Arc::clone(&owner);
    let allocations = std::thread::spawn(move || {
        let context = BlockContext {
            project_time_samples: 3 * FRAMES as i64,
            ..playing
        };
        process_counted(&cold, 0, context, 10)
    })
    .join()
    .unwrap();
    assert_eq!(allocations, 0);
}
