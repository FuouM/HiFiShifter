//! Playback bookkeeping: stream position, gating, block splitting and output release, plus two
//! slice helpers.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/playback.md
use super::host_clock::{ClockDomain, ClockInput};
use super::timebase::TimebaseKind;
use super::*;
use hifishifter_capture::alignment_tracker::AlignmentTracker;
use hifishifter_capture::recorder::InputBlock;
use hifishifter_capture::store::CaptureBlockOutcome;
use hifishifter_capture::transport::{FeedKind, SessionInput, SessionPhase, TransportSession};

/// What a feed stream's position comes from.
#[derive(Clone, Copy, Debug)]
enum ResolvedAnchor {
    /// The content index: valid for as long as the segment table covers the frame.
    Origin(hifishifter_capture::project_map::AnchorOrigin),
    /// A forced position rule: one segment, up to its end.
    Positional(hifishifter_capture::project_map::FeedAnchor),
}
impl ExtensionOwner {
    /// Takes the "re-synthesize once" intent (non-audio thread; see [`Self::render_wanted`]).
    pub(crate) fn take_render_wanted(&self) -> bool {
        self.render_wanted.swap(false, Ordering::AcqRel)
    }

    /// One-shot diagnostic: material exists but the processed result is not the current
    /// generation (non-audio thread). Separates "synthesis never scheduled" from "no material",
    /// which shared one `passthrough` readout.
    pub(crate) fn report_pending_synthesis_once(&self) {
        if !self.capture.has_material() {
            return;
        }
        let revision = self.capture.revision();
        let ready = self.capture_ready_revision.load(Ordering::Acquire);
        if ready == revision {
            return;
        }
        // Dedup by generation: report each material once.
        if self
            .pending_reported_revision
            .swap(revision, Ordering::AcqRel)
            == revision
        {
            return;
        }
        log::warn!(
            "[capture] material revision {revision} has no processed result yet \
             (last published revision {ready}); the render scheduler has not caught up"
        );
    }

    /// Records this block's geometry and answers "is the position stream advancing" (audio
    /// thread, no locks, no allocation). Criterion: block start moved => advancing (seek / loop
    /// wrap included); same start but a longer block => advancing; same start and not longer =>
    /// pinned/repeated. The block tail / history high-water mark is deliberately not compared (a
    /// stale position left by stop/pre-render would suppress every start block, "about 0.7 s of
    /// silence at the start"). First block: `flow == true`; the gate lets it sound once and
    /// repeat suppression is handled by [`Self::rt_last_emitted`].
    #[cfg(test)]
    pub(crate) fn note_block_position(&self, start: i64, frames: usize) -> bool {
        self.note_stream_position(ProcessStream::Realtime, start, frames)
            .0
    }

    /// Updates only this stream's geometry and answers `(flow, had_previous)`. Needs the stream:
    /// `kPrefetch` and `kRealtime` move at different paces, and a cross-stream comparison would
    /// let prefetch movement vouch falsely for a repeated realtime block.
    #[cfg(test)]
    pub(crate) fn note_stream_position(
        &self,
        stream: ProcessStream,
        start: i64,
        frames: usize,
    ) -> (bool, bool) {
        let block = self.note_stream_geometry(
            stream,
            start,
            frames,
            48_000.0,
            StreamTime::default(),
            false,
            false,
            // This entry has no transport state (callers are tests): without a `ProcessContext`
            // there is no `kPlaying`, so "transport running" is assumed. Production uses
            // `note_stream_block`, where `playing` comes from the real context.
            true,
        );
        (block.phase != TransportPhase::Resting, block.had_previous)
    }

    /// Production entry: computes the effective position and phase from a full `ProcessContext`.
    #[cfg(test)]
    pub(super) fn note_stream_block(
        &self,
        stream: ProcessStream,
        context: impl Into<crate::block_context::BlockContext>,
        frames: usize,
        playing_rising: bool,
        recording_rising: bool,
    ) -> StreamBlock {
        // The old test entry simulates "host running" without a playing bit; production uses `_at`.
        // Add the playing bit to the test context to keep the 3 s counter semantics.
        let mut forced: crate::block_context::BlockContext = context.into();
        forced.playing = true;
        self.note_stream_block_at(
            stream,
            forced,
            frames,
            playing_rising,
            recording_rising,
            None,
        )
    }

    /// Same as note_stream_block, but the caller may supply the local effective position (offline cursor).
    #[cfg(test)]
    pub(super) fn note_stream_block_at(
        &self,
        stream: ProcessStream,
        context: impl Into<crate::block_context::BlockContext>,
        frames: usize,
        playing_rising: bool,
        recording_rising: bool,
        effective_position: Option<i64>,
    ) -> StreamBlock {
        self.note_stream_block_at_probed(
            stream,
            context,
            frames,
            playing_rising,
            recording_rising,
            effective_position,
            None,
        )
    }

    /// Same as [`Self::note_stream_block_at`], but also hands over this block's samples. A separate
    /// entry because `probe` (content index input) has only one production path
    /// (`capture_observe_block`); a required parameter would force `None` at five test call sites.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn note_stream_block_at_probed(
        &self,
        stream: ProcessStream,
        context: impl Into<crate::block_context::BlockContext>,
        frames: usize,
        playing_rising: bool,
        recording_rising: bool,
        effective_position: Option<i64>,
        probe: Option<hifishifter_capture::tape_index::ProbeBlock<'_>>,
    ) -> StreamBlock {
        let context = context.into();
        let rate = if context.sample_rate.is_finite() && context.sample_rate > 0.0 {
            context.sample_rate
        } else {
            self.setup_sample_rate()
        };
        self.note_stream_geometry_probed(
            stream,
            effective_position.unwrap_or(context.project_time_samples),
            frames,
            rate,
            StreamTime::from_context(&context),
            playing_rising,
            recording_rising,
            // kPlaying is the SDK's authoritative answer on whether transport runs, and belongs to
            // the same block as position, rate and samples; the counter's right to advance follows it
            // (see may_advance).
            context.playing,
            probe,
        )
    }

    /// Stream block of a processing pass (offline / frozen preview): position comes entirely
    /// from the pass's local cursor. HostClock is bypassed because pass "time" is not host
    /// transport time (a mode=0 preview has a pinned project cursor, mode=2 is render progress).
    pub(super) fn note_processing_block(
        &self,
        stream: ProcessStream,
        context: impl Into<crate::block_context::BlockContext>,
        frames: usize,
        processing: ProcessingBlock,
    ) -> StreamBlock {
        let context = context.into();
        let offline = processing.kind == ProcessingKind::Offline;
        let timebase = if offline {
            TimebaseKind::OfflineLocal
        } else {
            TimebaseKind::PreviewLocal
        };
        // A processing pass must also advance this stream's geometry (pass / session_phase /
        // last_position); building a StreamBlock directly left the read-jump test comparing against
        // the realtime stream's pass and `latch_rung` not advancing across preview passes.
        let geometry = &self.streams[stream.index()];
        if processing.new_pass {
            geometry.pass.fetch_add(1, Ordering::AcqRel);
        }
        let end = processing.local_start.saturating_add(frames as i64);
        let frames32 = u32::try_from(frames).unwrap_or(u32::MAX);
        geometry.seen.store(true, Ordering::Release);
        geometry
            .last_start
            .store(processing.local_start, Ordering::Release);
        geometry.last_frames.store(frames32, Ordering::Release);
        geometry.last_end.store(end, Ordering::Release);
        geometry
            .last_position
            .store(processing.local_start, Ordering::Release);
        geometry
            .last_raw_start
            .store(context.project_time_samples, Ordering::Release);
        geometry
            .timebase_kind
            .store(timebase.code(), Ordering::Release);
        geometry.timebase_offset.store(0, Ordering::Release);
        geometry
            .session_epoch
            .store(processing.pass_id, Ordering::Release);
        geometry.session_phase.store(
            if offline {
                SessionPhase::OfflineRolling.code()
            } else {
                SessionPhase::Rolling.code()
            },
            Ordering::Release,
        );
        geometry.session_frames.store(
            geometry
                .session_frames
                .load(Ordering::Acquire)
                .saturating_add(frames as u64),
            Ordering::Release,
        );
        StreamBlock {
            position: processing.local_start,
            // A processing pass has one position domain: its cursor is the pass's own local
            // timeline and is what the snapshot read uses ("tape vs project" does not apply).
            project_position: processing.local_start,
            project_position_valid: true,
            anchor_absence: AnchorAbsence::None,
            raw_start: context.project_time_samples,
            phase: if processing.new_pass {
                TransportPhase::Start
            } else {
                TransportPhase::Rolling
            },
            had_previous: !processing.new_pass,
            cycle_wrap: false,
            new_pass: processing.new_pass,
            activity_moving: true,
            resync: false,
            resync_limit_frames: 0,
            preceding_silent_frames: 0,
            counted: true,
            discard_pre_roll: false,
            start_window: false,
            repeated_nonzero: false,
            position_source: if offline {
                PositionSource::Offline
            } else {
                PositionSource::Preview
            },
            epoch: processing.pass_id,
            transport_active: true,
            new_epoch: processing.new_pass,
            rebase_frames: processing.rebase_frames,
            prune_before: 0,
            // The preview cursor is the pass's local timeline, trustworthy from the first block.
            position_trusted: true,
            // Preview/offline passes have no "feed leads playhead" shape: position is the publish position.
            playhead_offset: 0,
            publish_deferred: false,
            transport_generation: self.transport_generation.load(Ordering::Acquire),
            preview: !offline,
            timebase,
        }
    }

    /// Same as [`Self::note_stream_geometry_probed`] without samples. Test builds only: a non-test
    /// `None` variant would let callers forget the samples, and the content index would silently
    /// never run (looks like "ran but found nothing").
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn note_stream_geometry(
        &self,
        stream: ProcessStream,
        raw_start: i64,
        frames: usize,
        rate: f64,
        time: StreamTime,
        playing_rising: bool,
        recording_rising: bool,
        playing: bool,
    ) -> StreamBlock {
        self.note_stream_geometry_probed(
            stream,
            raw_start,
            frames,
            rate,
            time,
            playing_rising,
            recording_rising,
            playing,
            None,
        )
    }
    /// Per-stream geometry + effective position + phase. Audio thread: atomics only, no allocation.
    ///
    /// Three rules (no fourth, no budget):
    /// * A anchor: `!had` / `playing_rising` / `recording_rising` / `cycle_wrap` => `domain_offset`
    ///   = 0, anchor = `raw_start`, `counted_run` = 0.
    /// * B continue counting: the host reported no new position (`raw_start == last_raw`) =>
    ///   position = anchor + frames delivered (no cap); prefer `continuousTimeSamples` /
    ///   `projectTimeMusic` when they advance.
    /// * C reconcile: the host reported a new position => position = `raw_start + domain_offset`
    ///   (the host always wins, never "corrected"); the difference goes to the capture side
    ///   (within `counted_run` => bookkeeping fix, beyond => time-base switch or a real seek).
    ///
    /// Rationale (rewinds are not always a new pass, why the 1.5 s tolerance and latched offset
    /// were removed, why R2 must stay) is in the design notes. `probe` is supplied only by
    /// `capture_observe_block`; other entries (offline pass, tests) pass `None`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn note_stream_geometry_probed(
        &self,
        stream: ProcessStream,
        raw_start: i64,
        frames: usize,
        rate: f64,
        time: StreamTime,
        playing_rising: bool,
        recording_rising: bool,
        playing: bool,
        probe: Option<hifishifter_capture::tape_index::ProbeBlock<'_>>,
    ) -> StreamBlock {
        let geometry = &self.streams[stream.index()];
        geometry.blocks.fetch_add(1, Ordering::Relaxed);
        let had = geometry.seen.load(Ordering::Acquire);
        let rate = if rate.is_finite() && rate > 0.0 {
            rate
        } else {
            48_000.0
        };
        let pre_roll_cap = (rate * PRE_ROLL_CAP_SEC).round().max(1.0) as u64;
        if frames == 0 {
            // A zero-frame block is a parameter flush, not evidence that the timeline runs.
            return StreamBlock {
                position: raw_start,
                // A zero-frame block reads no snapshot and publishes no playhead: the project position is as reported.
                project_position: raw_start,
                project_position_valid: true,
                anchor_absence: AnchorAbsence::None,
                raw_start,
                phase: if had {
                    TransportPhase::Resting
                } else {
                    TransportPhase::Start
                },
                had_previous: had,
                cycle_wrap: false,
                new_pass: false,
                activity_moving: false,
                resync: false,
                resync_limit_frames: 0,
                preceding_silent_frames: geometry.trailing_silent_frames.load(Ordering::Acquire),
                counted: false,
                discard_pre_roll: false,
                start_window: false,
                repeated_nonzero: false,
                // A zero-frame block writes no samples, so position source is moot; keep the previous verdict.
                position_source: PositionSource::from_code(
                    geometry.last_source.load(Ordering::Acquire),
                )
                .unwrap_or(PositionSource::Project),
                epoch: geometry.session_epoch.load(Ordering::Acquire),
                transport_active: false,
                new_epoch: false,
                rebase_frames: 0,
                prune_before: 0,
                // A zero-frame block writes no samples: do not publish the position (a flush would push the cursor to raw).
                position_trusted: false,
                playhead_offset: geometry.playhead_offset.load(Ordering::Acquire),
                publish_deferred: true,
                transport_generation: self.transport_generation.load(Ordering::Acquire),
                preview: false,
                timebase: TimebaseKind::from_code(geometry.timebase_kind.load(Ordering::Acquire))
                    .unwrap_or(TimebaseKind::Unknown),
            };
        }
        let frames32 = u32::try_from(frames).unwrap_or(u32::MAX);

        let last_position = geometry.last_position.load(Ordering::Acquire);
        let last_raw = geometry.last_raw_start.load(Ordering::Acquire);
        let last_continuous = geometry.last_continuous.load(Ordering::Acquire);
        let last_music = f64::from_bits(geometry.last_music_bits.load(Ordering::Acquire));
        // Read but unused: once part of the resync corroboration, now diagnostics only (the
        // trace/ring still reads it); underscore prefix avoids the unused warning.
        let _last_source = PositionSource::from_code(geometry.last_source.load(Ordering::Acquire))
            .unwrap_or(PositionSource::Project);
        let anchor_before = geometry.anchor.load(Ordering::Acquire);
        let advance_before = geometry.frames_since_anchor.load(Ordering::Acquire);
        // Read before judging: `resync_limit_frames` is the range the counter may have missed and
        // needs the accumulated value from before this block (this block clears it on write). It
        // uses `counted_run`, which counts only frames whose position really came from the counter
        // (a frames-since-anchor count would equal one block in any continuous playback).
        let counted_before = geometry.counted_run.load(Ordering::Acquire);

        // Loop wrap: only loop playback has this shape: block start retreats, or stays while time advances.
        let cycle_wrap = if time.cycle_active {
            let continuous_advanced = time
                .continuous
                .is_some_and(|continuous| continuous > last_continuous);
            let music_wrapped = time.music.is_some_and(|music| music + 1e-9 < last_music);
            let music_boundary = time.cycle_valid
                && time.continuous.is_none()
                && time.music.is_some_and(|music| {
                    music <= time.cycle_start_music + 1e-6
                        && last_music >= time.cycle_end_music - 1e-6
                });
            had && (raw_start < last_raw
                || (raw_start == last_raw
                    && (continuous_advanced || music_wrapped || music_boundary)))
        } else {
            false
        };

        let host_rewound = had && raw_start < last_raw;
        let host_moved = had && raw_start != last_raw;
        let session_frames_before = geometry.session_frames.load(Ordering::Acquire);
        let is_offline = stream == ProcessStream::Offline;
        let phase_before = SessionPhase::from_code(geometry.session_phase.load(Ordering::Acquire))
            .unwrap_or_default();
        // HostClock runs before TransportSession: a domain switch must precede the "new session"
        // verdict, else the VEGAS Event FX switch at the kPlaying rising edge is taken as a new
        // session. `new_epoch` is predicted with the same criterion TransportSession will use, only
        // to let HostClock tell "rising edge in the same Starting session" from "start from
        // Paused/Stopped".
        let expected_new_epoch = (playing
            && matches!(
                phase_before,
                SessionPhase::Idle | SessionPhase::Paused | SessionPhase::Stopped
            ))
            || (!playing
                && (playing_rising || recording_rising)
                && phase_before != SessionPhase::Starting);
        // The take's first authoritative block must be recorded by raw BEFORE HostClock: it is the
        // only reliable absolute start for an Event domain switch (choose_origin); recording later
        // hides it from HostClock, and block.start (effective position) gives a wrong origin after
        // R2 bookkeeping.
        let transport_start = playing || playing_rising || recording_rising || !had;
        // Write only if not recorded yet: a preview pass updates geometry first (had=true) but the
        // capture side still needs the first authoritative raw as the Event origin; judged by the
        // capture store's own "unknown" state.
        if self.capture().is_armed()
            && transport_start
            && self.capture().capture_origin_raw().is_none()
        {
            self.capture().note_capture_origin(raw_start);
        }
        let mut clock_state = geometry.load_clock_state();
        let clock = clock_state.observe(ClockInput {
            raw_start,
            frames,
            rate,
            playing,
            playing_rising,
            recording_rising,
            cycle_active: time.cycle_active,
            cycle_wrap,
            continuity: geometry.boundary_continuity(),
            had_previous: had,
            session_phase: phase_before,
            session_frames: clock_state.session_frames,
            session_new_epoch: expected_new_epoch,
            capture_origin_raw: self.capture().capture_origin_raw(),
            persisted_event_origin: self.event_origin_samples(),
            music: time.music,
            tempo: time.tempo,
            capture_armed: self.capture().is_armed(),
            transport_start,
        });
        if let Some(origin) = clock.event_origin {
            // A confirmed domain switch (switched + Event) is more credible than a restore from persisted state.
            let confidence = if clock.switched && clock.domain.is_event() {
                2
            } else {
                1
            };
            self.note_event_origin(origin, confidence);
        }
        let mut session = TransportSession {
            epoch: geometry.session_epoch.load(Ordering::Acquire),
            phase: phase_before,
            session_frames: session_frames_before,
            last_playing: geometry.last_playing.load(Ordering::Acquire),
            max_start_window_frames: pre_roll_cap,
            // These three cells must survive across blocks ("where this feed stream began and has
            // reached"): a `TransportSession` is rebuilt per call, and they are per-stream properties,
            // so they live in the geometry.
            feed: FeedKind::from_code(geometry.feed.load(Ordering::Acquire)),
            window_spent: geometry.window_spent.load(Ordering::Acquire),
            pinned_signal_frames: geometry.pinned_signal_frames.load(Ordering::Acquire),
            // The feed stream's own tape position also survives blocks (see `TapeCursor`), for the same reason.
            tape: hifishifter_capture::transport::TapeCursor {
                frames: geometry.feed_frames_total.load(Ordering::Acquire),
                first_raw: geometry.feed_first_raw.load(Ordering::Acquire),
            },
        };
        // The only positive evidence for the first-block start tolerance (see `playing_rising`
        // below): a hosts whose kPlaying lags may open the bounded start window only if this block
        // really has signal.
        let audio_evidence = !geometry.last_block_silent.load(Ordering::Acquire);
        // The stopped-repeat criterion comes before window synthesis (also read below by block
        // diagnostics); otherwise FL Studio's "repeat the same non-zero content while stopped"
        // would reopen the start window every block.
        let silent = geometry.last_block_silent.load(Ordering::Acquire);
        let repeated_nonzero = geometry.unchanged_run.load(Ordering::Acquire) > 0 && !silent;
        // kPlaying can lag beyond the first block: the VEGAS Capture start window lasts ~0.66 s
        // (audio flows by block length, raw pinned at the playhead, kPlaying late). `!had` covers only
        // the first block after a geometry reset (field 2026-11-22 take 3: an armed block arrived first,
        // so the window never opened and 32768 frames of real content were gated away). So besides the
        // first block, an armed block with content may reopen the window: non-silent + not a repeat
        // delivery (excludes the FL Studio shape) + the session already settled (Idle/Paused/Stopped).
        // The window has a 1 s cap, so a false opening is bounded. Armed or material is required because
        // with the host stopped "a block with content" can also be input monitoring, where the position
        // must stay frozen. ARA instances do not take part (their output semantics come from the ARA
        // path; `log_capture_report` skips them with the same guard). Read the pinned-stream identity
        // before this decision: `host_reset` is an input of `observe` and must be suppressed by pinned
        // streams (see the `host_reset:` argument below).
        let pinned_before =
            FeedKind::from_code(geometry.feed.load(Ordering::Acquire)) == FeedKind::Pinned;
        let stream_window_eligible = !playing
            && !is_offline
            && !self.is_bound()
            && audio_evidence
            && !repeated_nonzero
            && (self.capture().is_armed() || self.capture().has_material());
        let decision = session.observe(SessionInput {
            // An offline pass has its own cursor; it must advance without kPlaying.
            playing: playing || is_offline,
            // The first block no longer fakes a start unconditionally: `!had && !playing` used to
            // synthesize a rising edge on any host's first block and open a 1 s start window; REAPER
            // keeps processing silent blocks at a fixed stopped cursor and `capture_start` resets stream
            // geometry (`had` to 0), so pressing record with the host stopped logged 1 s of silence as a
            // take (`first_signal_at=none` / `pre_roll_frames~48000`). The only positive evidence is that
            // this block really has signal (VEGAS Event FX pre-roll, VST3 start window and prefetch all
            // have that shape); a silent block cannot be told from "host stopped". A real start raises
            // kPlaying and `transport_active` opens as usual, so no real audio frame is swallowed.
            playing_rising: playing_rising
                || recording_rising
                || (!had && !playing && !is_offline && audio_evidence)
                || (stream_window_eligible
                    && matches!(
                        phase_before,
                        SessionPhase::Idle | SessionPhase::Paused | SessionPhase::Stopped
                    )),
            recording_rising,
            // A domain switch is not a seek: it must not trigger a new epoch via host_reset. A
            // pinned stream has no seek either (no host position; raw jitter is the host's bookkeeping).
            host_reset: host_rewound && !clock.switched && !pinned_before,
            offline: is_offline,
            frames: frames32,
            // Pinned = the host reports the same position as the previous block: positive evidence of
            // "the host is not reporting", promoted to a feed-stream criterion. Switch:
            // `hifishifter_capture::transport::pinned_feed_enabled` (`HFS_PINNED_FEED=0` reverts).
            pinned: had
                && raw_start == last_raw
                && hifishifter_capture::transport::pinned_feed_enabled(),
            // Signal = content differs between blocks and is non-silent; a stopped host repeating one
            // buffer (FL Studio shape) is always false here, so it is never mistaken for a timeline.
            signal: !silent && !repeated_nonzero,
            // Never invent time while recording: recording time comes only from the host.
            armed: self.capture().is_armed(),
            // The feed-domain start is recorded once for diagnostics (see `FeedTimeline::first_raw`).
            raw_start,
            had_previous: had,
        });
        // These three cells must be written back: they survive blocks (see the `TransportSession` construction above).
        geometry
            .window_spent
            .store(session.window_spent, Ordering::Release);
        geometry
            .pinned_signal_frames
            .store(session.pinned_signal_frames, Ordering::Release);
        geometry
            .feed_frames_total
            .store(session.tape.frames, Ordering::Release);
        geometry
            .feed_first_raw
            .store(session.tape.first_raw, Ordering::Release);
        geometry
            .feed_promoted
            .store(session.feed == FeedKind::Pinned, Ordering::Release);
        // A preview candidate may also advance: the host has kPlaying=0 but sends the audio the
        // preview records; without it the position freezes after the start window ("preview only 1 s").
        let preview_candidate = self.processing_pass.phase() == PreviewPhase::Candidate;
        let transport_active =
            decision.transport_active || playing || is_offline || preview_candidate;
        let new_epoch = decision.new_epoch;
        let start_window_open = decision.start_window_open;
        // A: a new playback. A domain switch is not a new pass; a real seek / new epoch / loop wrap
        // is. A rising edge inside Starting is pre-roll -> body; one from Rolling is a new start. The
        // VEGAS Event FX kPlaying rising edge is also the domain switch; treating it as a new pass
        // would split one continuous performance into two (the first left in the absolute domain).
        let playing_edge_new_pass = playing_rising
            && phase_before != SessionPhase::Starting
            && !clock.switched
            // A pinned feed stream has no "start": the bit may come from the host or from our own
            // synthesized tolerance edge, and it must not cut continuous audio into two passes (field:
            // every 1.024 s). A real kPlaying rise sets `playing=true`, and feed was already reset to
            // Transport by rule 1, so it is not blocked here.
            && decision.feed == FeedKind::Transport;
        // A pinned feed stream has its own timeline: position comes from frames already fed, not
        // from host readings. Candidate blocks count too, else the first 0.5 s stays in the raw domain
        // and leaves a hole at the seam.
        let feed_local = decision.feed == FeedKind::Pinned || decision.candidate;
        // One feed stream has one pass: "a new pass" does not exist on a pinned stream (the host
        // just delivers continuous content by blocks); letting seek / loop / rising edge declare one
        // would cut the timeline into pieces (field: 31 "restart every 1.024 s").
        let new_pass = if feed_local {
            !had
        } else {
            new_epoch || clock.seek || cycle_wrap || playing_edge_new_pass
        };
        // Which gate declared this pass: one bit per candidate gate, so the field need not guess via
        // cross-correlation of the product.
        let pass_reason = if new_epoch {
            Some(PassReason::Epoch)
        } else if clock.seek {
            Some(PassReason::Seek)
        } else if cycle_wrap {
            Some(PassReason::Cycle)
        } else if playing_edge_new_pass {
            Some(PassReason::Edge)
        } else {
            None
        };

        let time_base_switch = clock.switched;
        let rebase_frames = clock.rebase_frames;
        let timebase_after = timebase_of(clock.domain);

        // This block's "anchor + offset": R1/R3 anchor on the host's value with offset 0; R2 keeps the
        // anchor and uses frames delivered as the offset, so both share one `anchor + advance`.
        let (anchor, advance) = if new_pass || host_moved || time_base_switch {
            (clock.local_start, 0_u64)
        } else {
            (anchor_before, advance_before)
        };

        // Stopped-repeat criterion: the same non-zero content repeated block after block means the
        // host keeps sending one buffer while stopped, which is not playback time. It differs from the
        // VEGAS start window by content (the window sends silence, FL Studio's stop sends the same
        // non-zero content). `silent` / `repeated_nonzero` were read before the session decision
        // (see `stream_window_eligible`) and are reused here.

        let mut position = clock.local_start;
        let mut source = if time.cycle_active {
            PositionSource::Cycle
        } else {
            PositionSource::Project
        };
        let mut counted = false;

        if !transport_active {
            // Frozen: kPlaying=0 outside the bounded start window, the position must not advance (a
            // stopped host still sends blocks, even changing content or silence). Use the last real
            // position, not the host's current reading (VEGAS reports a far, false position when stopped).
            if had {
                position = last_position;
            }
            geometry.counted_run.store(0, Ordering::Release);
            geometry.frames_since_anchor.store(0, Ordering::Release);
        } else if new_pass || host_moved || time_base_switch {
            // A / C: when the host gives a position, it is the authority.
            if host_moved && !new_pass && !time_base_switch {
                let expected = anchor_before.saturating_add(advance_before as i64);
                let jump = raw_start.saturating_sub(expected);
                if jump != 0 {
                    geometry.jumps.fetch_add(1, Ordering::Relaxed);
                    geometry.last_jump.store(jump, Ordering::Release);
                }
            }
            if new_pass {
                // A: new playback / real seek. The host's domain is authoritative again; if HostClock
                // already resolved an Event domain (e.g. origin restored from component state), use its mapping.
                geometry.domain_offset.store(0, Ordering::Release);
                geometry.counted_run.store(0, Ordering::Release);
                geometry
                    .timebase_kind
                    .store(timebase_after.code(), Ordering::Release);
                geometry
                    .timebase_offset
                    .store(clock.timebase_offset, Ordering::Release);
                position = if new_epoch || playing_edge_new_pass || cycle_wrap {
                    // New performance / loop wrap: the host's raw reading is authoritative again (R2's
                    // "previous block end" belongs to the previous pass and cannot be the start).
                    raw_start.saturating_add(clock.timebase_offset)
                } else {
                    clock.local_start
                };
                geometry.pass.fetch_add(1, Ordering::Relaxed);
                // Two readouts: `pass_reason` answers why, `pass_rewinds` answers whether the position
                // was pulled back (fills a hole in `clock_rewinds`, whose bit carries `&& !new_pass`).
                let reason = pass_reason.unwrap_or(PassReason::Reset);
                geometry.pass_reason.store(reason.code(), Ordering::Release);
                if had && position < last_position {
                    geometry.pass_rewinds.fetch_add(1, Ordering::Relaxed);
                }
                // No logging on the audio thread: this line was a realtime-thread `log::debug!` (global
                // log mutex, `format!` allocation), while the VST3 boundary tests pin "no allocation
                // during process". The audio thread only does a few stores and the host tick assembles
                // the same line (see `ExtensionOwner::report_capture_passes`).
                geometry.pass_raw.store(raw_start, Ordering::Release);
                geometry.pass_local.store(position, Ordering::Release);
                geometry.pass_frames.store(frames as u32, Ordering::Release);
                geometry
                    .pass_kind
                    .store(self.processing_pass.pass_kind().code(), Ordering::Release);
            } else if time_base_switch {
                // Time-base switch: move the whole stream into the new domain (not a seek, no new segment).
                geometry
                    .timebase_kind
                    .store(timebase_after.code(), Ordering::Release);
                geometry
                    .timebase_offset
                    .store(clock.timebase_offset, Ordering::Release);
                position = clock.local_start;
                geometry.last_rebase.store(rebase_frames, Ordering::Release);
                geometry.rebase_count.fetch_add(1, Ordering::Relaxed);
                geometry.counted_run.store(0, Ordering::Release);
                geometry.position_resyncs.fetch_add(1, Ordering::Relaxed);
                self.position_resyncs.fetch_add(1, Ordering::Relaxed);
            } else {
                // C: the host reported a new position (same domain).
                position = clock.local_start;
                geometry.counted_run.store(0, Ordering::Release);
            }
            geometry.anchor.store(position, Ordering::Release);
            geometry.continuous_anchor.store(
                time.continuous.unwrap_or(last_continuous),
                Ordering::Release,
            );
            geometry.music_anchor.store(
                time.music.unwrap_or(last_music).to_bits(),
                Ordering::Release,
            );
            geometry
                .frames_since_anchor
                .store(frames as u64, Ordering::Release);
        } else {
            // B: no new host position. Use the best host clock, the counter last (no upper bound).
            let sane = (frames as i64).saturating_mul(4).max(64);
            let mut offset = advance as i64;
            let mut advanced = false;
            if !time.cycle_active {
                if let Some(continuous) = time.continuous {
                    let from_anchor = continuous
                        .saturating_sub(geometry.continuous_anchor.load(Ordering::Acquire));
                    let step = from_anchor.saturating_sub(offset);
                    if from_anchor >= 0 && step >= 0 && step <= sane {
                        offset = from_anchor;
                        position = anchor.saturating_add(from_anchor);
                        source = PositionSource::Continuous;
                        advanced = true;
                        self.continuous_used.fetch_add(1, Ordering::Relaxed);
                        geometry.continuous_used.fetch_add(1, Ordering::Relaxed);
                    }
                }
                if !advanced {
                    if let (Some(music), Some(tempo)) = (time.music, time.tempo) {
                        let anchor_music =
                            f64::from_bits(geometry.music_anchor.load(Ordering::Acquire));
                        let beats = music - anchor_music;
                        if beats > 0.0 {
                            let from_anchor = (beats * 60.0 / tempo * rate).round() as i64;
                            let step = from_anchor.saturating_sub(offset);
                            if step >= 0 && step <= sane {
                                offset = from_anchor;
                                position = anchor.saturating_add(from_anchor);
                                source = PositionSource::Music;
                                advanced = true;
                                self.music_used.fetch_add(1, Ordering::Relaxed);
                                geometry.music_used.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
            }
            if advanced {
                geometry.counted_run.store(0, Ordering::Release);
            } else if transport_active && geometry.flowing() {
                // Counter: may advance only when transport_active; stopped blocks never get here.
                position = anchor.saturating_add(offset);
                counted = true;
                advanced = true;
                geometry.counted_blocks.fetch_add(1, Ordering::Relaxed);
                geometry
                    .counted_frames
                    .fetch_add(frames as u64, Ordering::Relaxed);
                geometry
                    .counted_run
                    .fetch_add(frames as u64, Ordering::Relaxed);
            }
            if !advanced {
                position = anchor;
                offset = 0;
                // Frames delivered while stopped are not playback time; restart from the current
                // anchor on the next real flow instead of adding the stopped duration at once.
                geometry.frames_since_anchor.store(0, Ordering::Release);
                geometry.counted_run.store(0, Ordering::Release);
            }
            geometry.frames_since_anchor.store(
                offset.saturating_add(frames as i64).max(0) as u64,
                Ordering::Release,
            );
        }

        // -- Pinned feed stream: two domains, two variables, never assigned to each other --
        // Overrides the bookkeeping above because a pinned stream's host gives no position (raw stays
        // pinned or stops at the last playhead, VEGAS Render As measured r3 = 893720 = 18.62 s), only
        // content order. `position` (tape domain) = frames fed before this block, always from 0;
        // `project_position` (project domain) = mapped from the segment position by `project_map`,
        // `NO_POSITION` when unmapped (output falls back to passthrough, the UI keeps its last beat).
        // The anchor is written too: `last_position` decides "continue / rewind" next block and
        // leaving raw would record every block as a jump (`clock_rewinds` inflated).
        let mut project_position = position;
        // The reason for absence travels with the position (see [`AnchorAbsence`]): output
        // arbitration needs "why not" to pick the log level.
        let mut anchor_absence = AnchorAbsence::None;
        if feed_local {
            let tape_position = i64::try_from(decision.tape_frames_before).unwrap_or(i64::MAX);
            // The caller's `ProbeBlock` has only the samples; this block's start in the feed domain
            // is known here (the `TapeCursor` count before the block).
            let probe = probe.map(|probe| hifishifter_capture::tape_index::ProbeBlock {
                frames_before: tape_position,
                ..probe
            });
            project_position = self.project_position_for_stream_probed(
                stream,
                tape_position,
                session.tape.first_raw,
                raw_start,
                probe,
            );
            anchor_absence = AnchorAbsence::from_code(
                self.streams[stream.index()]
                    .anchor_absent
                    .load(Ordering::Acquire),
            );
            position = tape_position;
            geometry.anchor.store(position, Ordering::Release);
            geometry
                .frames_since_anchor
                .store(frames as u64, Ordering::Release);
        }

        // -- Lead silence (diagnostics + gate) --
        let mut preceding_silent_frames = geometry.trailing_silent_frames.load(Ordering::Acquire);
        let mut discard_pre_roll = false;
        // Stopped silence vs start-window silence: both are all-zero blocks but only the latter is
        // playback time. What tells them apart is what the block before the rising edge was doing: the
        // start window sends silence first and sets the playing position when content appears; a stopped
        // repeat re-sends one content buffer. The old test ("counter accumulated beyond a window") was a
        // quota, not a fact (always true in non-realtime preview / offline), so the previous block's
        // kPlaying is asked directly.
        if (playing_rising || recording_rising)
            && !geometry.last_playing.load(Ordering::Acquire)
            && !silent
            && preceding_silent_frames > 0
        {
            preceding_silent_frames = 0;
            discard_pre_roll = true;
        }
        // Without a new host position, a silent block is "silence during playback"; stopped repeats do not accumulate.
        let pinned_since_last = !had || raw_start == last_raw;
        if silent && pinned_since_last {
            geometry.trailing_silent_frames.store(
                preceding_silent_frames
                    .saturating_add(frames as u64)
                    .min(pre_roll_cap),
                Ordering::Release,
            );
        } else if !silent {
            geometry.trailing_silent_frames.store(0, Ordering::Release);
        }

        // -- Phase --
        let activity_moving = geometry.activity_moving();
        let phase = if !transport_active {
            geometry.same_start.fetch_add(1, Ordering::AcqRel);
            TransportPhase::Resting
        } else if !had {
            geometry.same_start.store(0, Ordering::Release);
            geometry.extension_used.store(false, Ordering::Release);
            TransportPhase::Start
        } else if cycle_wrap || position != last_position || activity_moving {
            // Flowing audio also counts as Rolling: in the start window the host may pin the position
            // while audio flows by block length, so "position unchanged" does not hold (we just advanced it).
            geometry.same_start.store(0, Ordering::Release);
            geometry.extension_used.store(false, Ordering::Release);
            TransportPhase::Rolling
        } else if playing_rising || recording_rising {
            geometry.same_start.store(0, Ordering::Release);
            geometry.extension_used.store(false, Ordering::Release);
            TransportPhase::Start
        } else {
            geometry.same_start.fetch_add(1, Ordering::AcqRel);
            let extension_min = (rate / 20.0).round().max(1.0) as u32;
            let last_frames = geometry.last_frames.load(Ordering::Acquire);
            if frames32 > last_frames.saturating_add(extension_min)
                && !geometry.extension_used.swap(true, Ordering::AcqRel)
            {
                TransportPhase::Rolling
            } else {
                TransportPhase::Resting
            }
        };

        if playing_rising || recording_rising {
            geometry.rising_edges.fetch_add(1, Ordering::Relaxed);
        }
        match phase {
            TransportPhase::Resting => {
                geometry.resting_blocks.fetch_add(1, Ordering::Relaxed);
                self.stream_resting_blocks[stream.index()].fetch_add(1, Ordering::Relaxed);
            }
            TransportPhase::Start | TransportPhase::Rolling => {
                geometry.rolling_blocks.fetch_add(1, Ordering::Relaxed);
                self.stream_rolling_blocks[stream.index()].fetch_add(1, Ordering::Relaxed);
            }
        }
        if cycle_wrap {
            self.cycle_wraps.fetch_add(1, Ordering::Relaxed);
            geometry.cycle_wraps.fetch_add(1, Ordering::Relaxed);
        } else if time.cycle_active && had && raw_start == last_raw && !playing_rising {
            // Same block start, cycle valid but no usable wrap evidence: a short loop or a stop. Do not
            // write on it; only record a readout for the capture side's criterion.
            geometry.cycle_wrap_unknown.fetch_add(1, Ordering::Relaxed);
        }

        // -- I-3 readout: is the position continuous block to block --
        // In steady state `position - last_position` equals the block length; otherwise it is a real
        // seek (acceptable), a pass boundary (acceptable), or a missing term in our bookkeeping
        // (unacceptable, and it is the click).
        if had && !new_pass && !cycle_wrap {
            let step = position.saturating_sub(last_position);
            if step < 0 {
                geometry.clock_rewinds.fetch_add(1, Ordering::Relaxed);
            }
            let magnitude = step.unsigned_abs();
            if geometry.clock_deltas.load(Ordering::Acquire) == 0 {
                geometry.clock_delta_min.store(magnitude, Ordering::Release);
            } else {
                geometry
                    .clock_delta_min
                    .fetch_min(magnitude, Ordering::Relaxed);
            }
            geometry
                .clock_delta_max
                .fetch_max(magnitude, Ordering::Relaxed);
            geometry.clock_deltas.fetch_add(1, Ordering::Relaxed);
        }

        // -- Feed stream begin/end (one render should have exactly one begin + one end) --
        // Recorded separately because `[capture] clock` (every 20 ms, deduped by content) hides when
        // this timeline began to count; more than one begin means the position was re-anchored.
        {
            let before = geometry.feed.load(Ordering::Acquire);
            let now = decision.feed.code();
            if before != now {
                let blocks = geometry.feed_blocks.load(Ordering::Acquire);
                let fed = geometry.feed_frames.load(Ordering::Acquire);
                geometry.feed.store(now, Ordering::Release);
                geometry.feed_blocks.store(0, Ordering::Release);
                geometry.feed_frames.store(0, Ordering::Release);
                if decision.feed == FeedKind::Pinned {
                    geometry.feed_blocks.store(1, Ordering::Release);
                    geometry.feed_frames.store(frames as u64, Ordering::Release);
                    // A pinned stream's UI correction must be zeroed (see `playhead_offset` below).
                    geometry.render_lead_valid.store(false, Ordering::Release);
                    // origin / first_raw answer "where this timeline starts counting": origin is always 0;
                    // first_raw is diagnostics only (may be any value, VEGAS leaves it at the last playhead)
                    // and does not take part in read positions. Both domains are reported: `tape=` is the feed
                    // domain (from 0), `project=` the project domain (from the segment position; `n/a` = map
                    // not published). A single `local` was once read as two different things.
                    // Queued, not logged: formatting happens on the heartbeat (`rt_events`).
                    self.note_rt_event(RtLogEvent::FeedBegin {
                        raw: raw_start,
                        tape_frames: decision.tape_frames_before,
                        frames: frames as u64,
                        project_position,
                        anchor_source: geometry.anchor_source.load(Ordering::Acquire),
                        index_ready: geometry.alignment_index_ready.load(Ordering::Acquire),
                        first_raw: session.tape.first_raw,
                    });
                } else {
                    self.note_rt_event(RtLogEvent::FeedEnd {
                        reason: FeedEndReason::Transport,
                        blocks,
                        frames: fed,
                        first_raw: session.tape.first_raw,
                        last_raw: raw_start,
                        passes: geometry.pass.load(Ordering::Acquire),
                    });
                    // Feed stream ended: its anchor and alignment readings are voided with it, else the
                    // next stream would start from the previous stream's zero point.
                    clear_alignment_feed_state(geometry);
                }
            } else if decision.feed == FeedKind::Pinned {
                geometry.feed_blocks.fetch_add(1, Ordering::Relaxed);
                geometry
                    .feed_frames
                    .fetch_add(frames as u64, Ordering::Relaxed);
            }
        }

        // Candidates belong to the feed stream that made them. A candidate phase can end without a
        // `feed end`, which would keep them until the next playback start.
        if !feed_local && geometry.alignment_candidate_count.load(Ordering::Acquire) > 0 {
            clear_alignment_tracker(geometry);
        }

        // -- UI playhead correction (`playhead_offset`) --
        // The feed position is not the host UI playhead: VEGAS render caching makes the FX feed lead
        // the host cursor by about one warm-up window (~0.66 s of audio flows with kPlaying=0 and raw
        // pinned at the press point, then kPlaying arrives with a transport position advanced by delta,
        // 36016-38084 frames in the field); how far the host cursor moved meanwhile only the host knows,
        // so the correction is neither delta nor delta - W:
        //   * inside the warm-up window (kPlaying=0, raw pinned, position advancing): offset =
        //     position - raw, publish = raw (cursor pinned at the press point);
        //   * the stop block: the host leaves its cursor at raw_start while the feed is at
        //     last_position; the difference is the measured `render_lead` (trustworthy only on a
        //     stop transition from "was playing"; a seek landing does not count), used by the next rise;
        //   * the kPlaying rise: use the measured lead if any, else publish the window midpoint (an
        //     unbiased estimate; subtracting the whole delta biases left -0.6 s, the window end biases
        //     right +0.3 s);
        //   * new pass / new stream / stopped false position: zero it. Constant during playback.
        // It applies to the UI publish only: tape bookkeeping stays in the feed domain, since capture
        // placement correctness rests on "position = the project position of the host feeding this
        // content". The correction follows only `publish_capture_block` and the realtime UI readout.
        let was_playing = geometry.last_playing.load(Ordering::Acquire);
        // Measure the lead first, then handle "zero on stop": the stop block has
        // `transport_active=false` and never reaches the `!playing` branch below, yet it is the only
        // moment the host render lead can be measured (cursor at raw_start, feed at last_position).
        // Measure only on a stop transition from "still playing" and within the last warm-up window.
        // new_pass is allowed: the position retreat of a stop may be judged a seek, but
        // `was_playing && !playing` is the criterion.
        if had && !playing && was_playing && raw_start != last_raw {
            let lead = last_position.saturating_sub(raw_start);
            let window = geometry.pre_roll_window.load(Ordering::Acquire);
            if lead >= 0 && lead <= window {
                geometry.render_lead.store(lead, Ordering::Release);
                geometry.render_lead_valid.store(true, Ordering::Release);
            }
        }
        let mut playhead_offset = geometry.playhead_offset.load(Ordering::Acquire);
        // A pinned stream has no UI playhead: the correction is "how far the feed leads the host
        // cursor", and a pinned stream has no host cursor moving; a non-zero value would skew the UI.
        if !had || new_pass || !transport_active || feed_local {
            // New stream / new pass / stop: feed domain aligns with the host reading, correction void.
            playhead_offset = 0;
        } else if !playing {
            if raw_start == last_raw && position != last_position {
                // Warm-up window: raw pinned while position advances by block (counter or
                // continuous/music fallback); the host cursor sits at raw, so the correction is how far
                // the position leads it. The window width is stored as the plausible upper bound for the
                // lead measured at stop.
                let window = position.saturating_sub(raw_start).max(0);
                if window > 0 {
                    geometry.pre_roll_window.store(window, Ordering::Release);
                }
                playhead_offset = window;
            } else if raw_start != last_raw {
                // Stopped false position (VEGAS reports a far position when stopped, already rejected by the freeze): not window evidence.
                playhead_offset = 0;
            }
        } else if playing_rising && playhead_offset != 0 {
            // Rise: the feed jumps to press point + delta at once; only the host knows how far its
            // cursor moved. Use the measured lead, else the window midpoint. publish = raw_start - offset,
            // so offset = delta - distance travelled by the cursor.
            let delta = raw_start.saturating_sub(last_raw).max(0);
            let window = last_position.saturating_sub(last_raw).max(0);
            let lead = if geometry.render_lead_valid.load(Ordering::Acquire) {
                geometry.render_lead.load(Ordering::Acquire)
            } else {
                // Midpoint: publish = press point + W/2.
                delta.saturating_sub(window / 2)
            };
            // A cache setting change can put the old lead outside this window; clamp to [delta - W,
            // delta] so publish stays within [press point, press point + W] (W=0 degrades to no correction).
            playhead_offset = lead.clamp(delta.saturating_sub(window), delta);
        }

        geometry.seen.store(true, Ordering::Release);
        geometry.last_start.store(position, Ordering::Release);
        geometry.last_frames.store(frames32, Ordering::Release);
        geometry
            .last_end
            .store(position.saturating_add(frames as i64), Ordering::Release);
        geometry.last_position.store(position, Ordering::Release);
        geometry.last_raw_start.store(raw_start, Ordering::Release);
        geometry
            .playhead_offset
            .store(playhead_offset, Ordering::Release);
        geometry.last_continuous.store(
            time.continuous.unwrap_or(last_continuous),
            Ordering::Release,
        );
        geometry.last_music_bits.store(
            time.music.unwrap_or(last_music).to_bits(),
            Ordering::Release,
        );
        geometry.last_source.store(source.code(), Ordering::Release);
        geometry.last_playing.store(playing, Ordering::Release);
        geometry
            .session_phase
            .store(decision.phase.code(), Ordering::Release);
        geometry
            .session_epoch
            .store(session.epoch, Ordering::Release);
        geometry
            .session_frames
            .store(session.session_frames, Ordering::Release);
        if stream == ProcessStream::Realtime {
            self.realtime_flow
                .store(phase != TransportPhase::Resting, Ordering::Release);
        }
        // The first authoritative block settles Unknown into ProjectAbsolute (an Event FX head
        // reports absolute positions anyway, so the mapping is unchanged and diagnostics stay
        // readable). HostClock decides: without event evidence it can only stay in the project
        // absolute domain, never fake an event origin by guessing a 0..5 s candidate.
        if transport_active && is_offline {
            geometry
                .timebase_kind
                .store(TimebaseKind::OfflineLocal.code(), Ordering::Release);
        } else if transport_active && clock_state.domain == ClockDomain::Unknown {
            clock_state.confirm_project();
            geometry
                .timebase_kind
                .store(timebase_of(clock_state.domain).code(), Ordering::Release);
        }
        // Write the final position back to HostClock: the R2 continuous/music correction may differ
        // from its own last_local_end, and the next block must continue from the real end.
        clock_state.note_final_local(position, frames as i64);
        geometry.store_clock_state(&clock_state);

        // resync: the host corrected the position we counted. This is bookkeeping correction, not a
        // seek; the real difference test is on the capture side (it holds `expected_next`), and only
        // the limit and intent are given here. The limit is `counted_before` or `advance_before`
        // (whichever is larger): the capture side asks "how many frames could our clock have missed",
        // which covers everything we advanced ourselves, not only the counter; counting only the
        // counter reads 0 in the VEGAS start window (position retreat taken over by the music table,
        // `counted_run` cleared) and a ~5.3k-frame bookkeeping gap would be judged a Gap and break
        // the take at the seam.
        let resync = had
            && !time.cycle_active
            && !new_pass
            && !time_base_switch
            && host_moved
            && (counted_before > 0 || advance_before > 0);
        StreamBlock {
            position,
            project_position,
            project_position_valid: project_position != NO_POSITION,
            anchor_absence,
            raw_start,
            phase,
            had_previous: had,
            cycle_wrap,
            new_pass,
            activity_moving,
            resync,
            resync_limit_frames: counted_before.max(advance_before),
            preceding_silent_frames,
            counted,
            discard_pre_roll,
            // Start window = the counter is authoritative now and has not counted a full lead window;
            // it only serves the gate's "pass silence inside the window" and does not constrain position
            // advance (see PRE_ROLL_CAP_SEC).
            start_window: start_window_open,
            repeated_nonzero,
            position_source: source,
            epoch: session.epoch,
            transport_active,
            new_epoch,
            rebase_frames,
            prune_before: clock.prune_before,
            position_trusted: clock.position_trusted,
            playhead_offset,
            publish_deferred: clock.publish_deferred,
            transport_generation: self.transport_generation.load(Ordering::Acquire),
            preview: false,
            timebase: TimebaseKind::from_code(geometry.timebase_kind.load(Ordering::Acquire))
                .unwrap_or(TimebaseKind::Unknown),
        }
    }

    /// Session boundary: clears the previous pass's stream geometry and output latch. All four
    /// are required (stream geometry, per-stream playing/recording bits, rung latch, capture
    /// clock), else the first block after a stop (same raw, no kPlaying rising edge => Resting) falls
    /// back to the old take's processed snapshot and the unchanged pass number keeps the old tier
    /// latched. Atomics only, callable from the audio thread (setProcessing(false) is one).
    pub(crate) fn reset_transport_session(&self, reason: &str) {
        let _ = reason;
        // Output authority: the capture epoch is unchanged on stop-then-replay in one capture
        // session; only this generation tells output arbitration "this block belongs to the previous pass".
        self.transport_generation.fetch_add(1, Ordering::AcqRel);
        for stream in [
            ProcessStream::Realtime,
            ProcessStream::Prefetch,
            ProcessStream::Offline,
        ] {
            let geometry = &self.streams[stream.index()];
            // A pinned feed must end here or the next start continues it; read before clearing.
            if geometry.feed.load(Ordering::Acquire) == FeedKind::Pinned.code() {
                self.note_rt_event(RtLogEvent::FeedEnd {
                    reason: FeedEndReason::Reset,
                    blocks: geometry.feed_blocks.load(Ordering::Acquire),
                    frames: geometry.feed_frames.load(Ordering::Acquire),
                    first_raw: geometry.feed_first_raw.load(Ordering::Acquire),
                    last_raw: geometry.last_raw_start.load(Ordering::Acquire),
                    passes: geometry.pass.load(Ordering::Acquire),
                });
            }
            geometry.seen.store(false, Ordering::Release);
            geometry.last_start.store(0, Ordering::Release);
            geometry.last_end.store(0, Ordering::Release);
            geometry.last_frames.store(0, Ordering::Release);
            geometry.last_position.store(0, Ordering::Release);
            geometry.last_raw_start.store(0, Ordering::Release);
            geometry.last_playing.store(false, Ordering::Release);
            geometry.anchor.store(0, Ordering::Release);
            geometry.frames_since_anchor.store(0, Ordering::Release);
            geometry.counted_run.store(0, Ordering::Release);
            geometry.same_start.store(0, Ordering::Release);
            geometry.extension_used.store(false, Ordering::Release);
            geometry.session_frames.store(0, Ordering::Release);
            geometry
                .session_phase
                .store(SessionPhase::Idle.code(), Ordering::Release);
            geometry
                .feed
                .store(FeedKind::Transport.code(), Ordering::Release);
            geometry.feed_blocks.store(0, Ordering::Release);
            geometry.feed_frames.store(0, Ordering::Release);
            geometry.window_spent.store(false, Ordering::Release);
            geometry.pinned_signal_frames.store(0, Ordering::Release);
            // The timeline must be cleared too: leftover frames would continue counting from the end of the previous feed stream.
            geometry.feed_frames_total.store(0, Ordering::Release);
            geometry
                .feed_first_raw
                .store(NO_POSITION, Ordering::Release);
            geometry.feed_promoted.store(false, Ordering::Release);
            // Anchor and alignment state belong to this feed stream: void beyond the session
            // boundary.
            clear_alignment_feed_state(geometry);
            geometry
                .timebase_kind
                .store(TimebaseKind::Unknown.code(), Ordering::Release);
            geometry.timebase_offset.store(0, Ordering::Release);
            geometry.reset_clock_session();
        }
        // The pass number must advance: all pass-latched state (rung / read_position_jump) uses it as "same playback or not".
        let realtime = &self.streams[ProcessStream::Realtime.index()];
        realtime.pass.fetch_add(1, Ordering::AcqRel);
        // This pass was declared by "reset" (see `PassReason`), so `[capture] clock` can say why a pass restarted.
        realtime
            .pass_reason
            .store(PassReason::Reset.code(), Ordering::Release);
        for flag in &self.stream_recording {
            flag.store(false, Ordering::Release);
        }
        self.capture().clear_stream_flags();
        self.clear_rung_latch();
        self.rt_last_emitted_valid.store(false, Ordering::Release);
        self.rt_last_emitted_frames.store(0, Ordering::Release);
        self.rt_last_read_position.store(0, Ordering::Release);
        if let Some(clock) = self.clock.get() {
            clock.clear_capture();
        }
    }

    /// Tape frame -> project frame: the single conversion entry (parameter curves, processed
    /// snapshot and UI playhead all need the project position, and "which tape frame" has one
    /// source; two paths once each invented a start). `first_raw` is the host reading of the feed
    /// stream's first block (fallback start of `HFS_CAPTURE_MAP=raw`) and `hint` this block's host
    /// reading (picks which segment is fed with several takes); neither is trusted and neither takes
    /// part in the default conversion. Tests only: production uses an explicit stream (see
    /// [`Self::project_position_for_stream`]).
    #[cfg(test)]
    pub(super) fn project_position_for_tape(
        &self,
        tape_frame: i64,
        first_raw: i64,
        hint: i64,
    ) -> i64 {
        self.project_position_for_stream(ProcessStream::Realtime, tape_frame, first_raw, hint)
    }

    /// Same as [`Self::project_position_for_tape`], but names the feed stream explicitly. The
    /// anchor is stored per stream; with one anchor, prefetch / offline feeds would reuse the
    /// realtime stream's zero point.
    #[cfg(test)]
    pub(super) fn project_position_for_stream(
        &self,
        stream: ProcessStream,
        tape_frame: i64,
        first_raw: i64,
        hint: i64,
    ) -> i64 {
        self.project_position_for_stream_probed(stream, tape_frame, first_raw, hint, None)
    }

    /// Same as [`Self::project_position_for_stream`], but hands this block's samples to the content
    /// index.
    pub(super) fn project_position_for_stream_probed(
        &self,
        stream: ProcessStream,
        tape_frame: i64,
        first_raw: i64,
        hint: i64,
        probe: Option<hifishifter_capture::tape_index::ProbeBlock<'_>>,
    ) -> i64 {
        use hifishifter_capture::transport::{capture_map_mode, CaptureMapMode};
        let geometry = &self.streams[stream.index()];
        // A number plus the reason it is absent: both must be written by the same solve, else a
        // return path could miss one half and output arbitration would explain this block with the last one.
        let (position, absence) = match capture_map_mode() {
            CaptureMapMode::Clip => {
                let (anchor, absence) = self.feed_anchor(stream, first_raw, hint, probe);
                let position = anchor.and_then(|anchor| match anchor {
                    ResolvedAnchor::Origin(origin) => {
                        self.capture().project_frame_for_origin(&origin, tape_frame)
                    }
                    ResolvedAnchor::Positional(anchor) => anchor.project(tape_frame),
                });
                match position {
                    Some(position) => (position, AnchorAbsence::None),
                    // Anchor present but the fed frames passed this segment's end: a prefetch block after the tail.
                    None if absence == AnchorAbsence::None => (NO_POSITION, AnchorAbsence::PastEnd),
                    None => (NO_POSITION, absence),
                }
            }
            CaptureMapMode::Origin => (tape_frame, AnchorAbsence::None),
            CaptureMapMode::Raw => {
                if first_raw == hifishifter_capture::transport::NO_RAW {
                    (NO_POSITION, AnchorAbsence::NoRaw)
                } else {
                    (first_raw.saturating_add(tape_frame), AnchorAbsence::None)
                }
            }
        };
        geometry
            .anchor_absent
            .store(absence.code(), Ordering::Release);
        position
    }

    /// Anchor of this feed stream: it locks when the tape index leaves exactly one candidate and is
    /// constant for the whole stream (recomputing would make the position jitter with host
    /// readings). After locking, every block is still checked against the tape; a contradiction
    /// voids the anchor and the search starts again. Also chosen again when the feed stream
    /// (`first_raw`) or the published map changes.
    fn feed_anchor(
        &self,
        stream: ProcessStream,
        first_raw: i64,
        hint: i64,
        probe: Option<hifishifter_capture::tape_index::ProbeBlock<'_>>,
    ) -> (Option<ResolvedAnchor>, AnchorAbsence) {
        use hifishifter_capture::alignment_tracker::{
            AlignmentAction, AlignmentContinuation, ALIGNMENT_MIN_NCC, MAX_ALIGNMENT_CANDIDATES,
        };
        use hifishifter_capture::project_map::{AnchorOrigin, AnchorSource, FeedAnchor};
        let capture = self.capture();
        let revision = capture.project_map_revision();
        let geometry = &self.streams[stream.index()];
        let cached_source = AnchorSource::from_code(geometry.anchor_source.load(Ordering::Acquire));
        if let Some(source) = cached_source {
            if geometry.anchor_revision.load(Ordering::Acquire) == revision
                && geometry.anchor_first_raw.load(Ordering::Acquire) == first_raw
            {
                if source == AnchorSource::Content {
                    let zero = geometry.anchor_project_zero.load(Ordering::Acquire);
                    if let Some(block) = probe {
                        if let Some(ncc) = capture.alignment_continuation(&block, zero) {
                            if ncc < ALIGNMENT_MIN_NCC {
                                geometry
                                    .alignment_contradictions
                                    .fetch_add(1, Ordering::Relaxed);
                                self.note_rt_event(RtLogEvent::AlignmentContradiction {
                                    stream: stream.index() as i32,
                                    zero,
                                    frames_before: block.frames_before,
                                    ncc_bits: ncc.to_bits(),
                                });
                                geometry.anchor_source.store(0, Ordering::Release);
                                geometry.anchor_feed_end.store(0, Ordering::Release);
                                geometry.anchor_revision.store(0, Ordering::Release);
                                geometry
                                    .anchor_first_raw
                                    .store(NO_POSITION, Ordering::Release);
                                geometry
                                    .alignment_locked_zero
                                    .store(NO_POSITION, Ordering::Release);
                            } else {
                                let origin = AnchorOrigin {
                                    project_zero: zero,
                                    take: geometry.anchor_take.load(Ordering::Acquire),
                                    source,
                                };
                                return (Some(ResolvedAnchor::Origin(origin)), AnchorAbsence::None);
                            }
                        } else {
                            let origin = AnchorOrigin {
                                project_zero: zero,
                                take: geometry.anchor_take.load(Ordering::Acquire),
                                source,
                            };
                            return (Some(ResolvedAnchor::Origin(origin)), AnchorAbsence::None);
                        }
                    } else {
                        let origin = AnchorOrigin {
                            project_zero: zero,
                            take: geometry.anchor_take.load(Ordering::Acquire),
                            source,
                        };
                        return (Some(ResolvedAnchor::Origin(origin)), AnchorAbsence::None);
                    }
                } else {
                    let positional = FeedAnchor {
                        project_zero: geometry.anchor_project_zero.load(Ordering::Acquire),
                        feed_end: geometry.anchor_feed_end.load(Ordering::Acquire),
                        take: geometry.anchor_take.load(Ordering::Acquire),
                        source,
                    };
                    return (
                        Some(ResolvedAnchor::Positional(positional)),
                        AnchorAbsence::None,
                    );
                }
            }
        }

        let mut tracker = load_alignment_tracker(geometry);
        let _ = tracker.expire(revision, first_raw);
        let mut zeros = [0i64; MAX_ALIGNMENT_CANDIDATES];
        let mut zero_count = 0usize;
        for candidate in tracker.candidates().iter().flatten() {
            zeros[zero_count] = candidate.zero;
            zero_count += 1;
        }
        let outcome = capture.feed_anchor_alignment_probe(
            hint,
            hifishifter_capture::transport::capture_anchor_mode(),
            probe,
            hifishifter_capture::project_map::AnchorPositionDomain::Pinned,
            &zeros[..zero_count],
        );
        if outcome.position_anchor_suppressed {
            geometry
                .anchor_position_suppressed
                .fetch_add(1, Ordering::Relaxed);
        }
        geometry
            .alignment_index_ready
            .store(outcome.index_ready, Ordering::Release);
        if let Some(block) = probe {
            geometry
                .alignment_lookup_blocks
                .fetch_add(1, Ordering::Relaxed);
            let set = outcome.block_candidates;
            geometry
                .alignment_window_hits
                .fetch_add(set.window_hits(), Ordering::Relaxed);
            let observed = if set.overflowed() {
                MAX_ALIGNMENT_CANDIDATES as u64 + 1
            } else {
                set.candidate_count() as u64
            };
            geometry
                .alignment_max_candidates
                .fetch_max(observed, Ordering::Relaxed);
            if !set.is_empty() || set.overflowed() {
                geometry
                    .alignment_candidate_blocks
                    .fetch_add(1, Ordering::Relaxed);
                geometry
                    .alignment_evidence_frames
                    .fetch_add(block.frames() as u64, Ordering::Relaxed);
            }
            if set.is_ambiguous() {
                let before = geometry
                    .alignment_ambiguous_blocks
                    .fetch_add(1, Ordering::Relaxed);
                if before == 0 {
                    self.note_rt_event(RtLogEvent::TapeAlignment {
                        stream: stream.index() as i32,
                        state: AlignmentLogState::Ambiguous,
                        candidates: set.candidate_count() as u32,
                        zeros: AlignmentZeros::default(),
                        support_frames: 0,
                        frames_before: block.frames_before,
                    });
                }
            }
        }
        let mut continuations =
            [AlignmentContinuation { zero: 0, ncc: None }; MAX_ALIGNMENT_CANDIDATES];
        for index in 0..zero_count {
            continuations[index] = AlignmentContinuation {
                zero: zeros[index],
                ncc: outcome.continuations[index],
            };
        }
        let previous_state = tracker.state();
        let action = match probe {
            Some(block) => tracker.observe(
                &outcome.block_candidates,
                &continuations[..zero_count],
                block.frames_before,
                block.frames() as u32,
                revision,
                first_raw,
            ),
            None => AlignmentAction::None,
        };
        match action {
            AlignmentAction::CandidateDropped { candidate, ncc } => {
                geometry
                    .alignment_contradictions
                    .fetch_add(1, Ordering::Relaxed);
                self.note_rt_event(RtLogEvent::AlignmentContradiction {
                    stream: stream.index() as i32,
                    zero: candidate.zero,
                    frames_before: probe.map_or(0, |block| block.frames_before),
                    ncc_bits: ncc.to_bits(),
                });
            }
            AlignmentAction::Contradiction { candidate, ncc } => {
                geometry
                    .alignment_contradictions
                    .fetch_add(1, Ordering::Relaxed);
                self.note_rt_event(RtLogEvent::AlignmentContradiction {
                    stream: stream.index() as i32,
                    zero: candidate.zero,
                    frames_before: probe.map_or(0, |block| block.frames_before),
                    ncc_bits: ncc.to_bits(),
                });
            }
            _ => {}
        }
        store_alignment_tracker(geometry, &tracker);
        if let AlignmentAction::Locked {
            candidate,
            latency_frames,
        } = action
        {
            geometry
                .alignment_locked_zero
                .store(candidate.zero, Ordering::Release);
            geometry
                .alignment_lock_latency_frames
                .store(latency_frames, Ordering::Release);
            self.log_alignment_state(
                stream,
                &tracker,
                AlignmentLogState::Locked,
                probe.map_or(0, |block| block.frames_before),
                candidate.support_frames,
            );
            let ncc = probe
                .and_then(|block| capture.alignment_continuation(&block, candidate.zero))
                .unwrap_or(1.0);
            self.note_rt_event(RtLogEvent::AnchorConfirm {
                stream: stream.index() as i32,
                zero: candidate.zero,
                support_blocks: candidate.support_blocks,
                support_frames: candidate.support_frames,
                frames_before: probe.map_or(0, |block| block.frames_before),
                frames: probe.map_or(0, |block| block.frames()) as u64,
                ncc_bits: ncc.to_bits(),
                first_before: candidate.first_before,
            });
            let origin = AnchorOrigin {
                project_zero: candidate.zero,
                take: candidate.take,
                source: AnchorSource::Content,
            };
            return self.commit_feed_anchor(
                stream,
                ResolvedAnchor::Origin(origin),
                revision,
                first_raw,
            );
        }
        let state = tracker.state();
        if state != previous_state {
            self.log_alignment_state(
                stream,
                &tracker,
                state.into(),
                probe.map_or(0, |block| block.frames_before),
                tracker
                    .candidates()
                    .iter()
                    .flatten()
                    .map(|candidate| candidate.support_frames)
                    .max()
                    .unwrap_or(0),
            );
        }
        if tracker.candidate_count() > 0 || tracker.overflowed() {
            return (None, AnchorAbsence::Unconfirmed);
        }
        if let Some(anchor) = outcome.anchor {
            return self.commit_feed_anchor(
                stream,
                ResolvedAnchor::Positional(anchor),
                revision,
                first_raw,
            );
        }
        let absence = match probe {
            None => AnchorAbsence::Mapping,
            Some(block) => {
                if block.frames() < hifishifter_capture::tape_index::TAPE_WINDOW {
                    AnchorAbsence::Short
                } else if block.rms() < hifishifter_capture::tape_index::WINDOW_MIN_RMS {
                    AnchorAbsence::Silent
                } else {
                    AnchorAbsence::Unconfirmed
                }
            }
        };
        (None, absence)
    }

    fn log_alignment_state(
        &self,
        stream: ProcessStream,
        tracker: &AlignmentTracker,
        state: AlignmentLogState,
        frames_before: i64,
        support_frames: u32,
    ) {
        self.note_rt_event(RtLogEvent::TapeAlignment {
            stream: stream.index() as i32,
            state,
            candidates: tracker
                .candidate_count()
                .max(usize::from(tracker.locked().is_some())) as u32,
            zeros: AlignmentZeros::of(tracker),
            support_frames,
            frames_before,
        });
    }

    /// Stores a final anchor.
    fn commit_feed_anchor(
        &self,
        stream: ProcessStream,
        anchor: ResolvedAnchor,
        revision: u64,
        first_raw: i64,
    ) -> (Option<ResolvedAnchor>, AnchorAbsence) {
        let geometry = &self.streams[stream.index()];
        match anchor {
            ResolvedAnchor::Origin(origin) => {
                geometry
                    .anchor_project_zero
                    .store(origin.project_zero, Ordering::Release);
                geometry.anchor_feed_end.store(0, Ordering::Release);
                geometry.anchor_take.store(origin.take, Ordering::Release);
                geometry.anchor_revision.store(revision, Ordering::Release);
                geometry
                    .anchor_first_raw
                    .store(first_raw, Ordering::Release);
                geometry
                    .anchor_source
                    .store(origin.source.code(), Ordering::Release);
            }
            ResolvedAnchor::Positional(anchor) => {
                geometry
                    .anchor_project_zero
                    .store(anchor.project_zero, Ordering::Release);
                geometry
                    .anchor_feed_end
                    .store(anchor.feed_end, Ordering::Release);
                geometry.anchor_take.store(anchor.take, Ordering::Release);
                geometry.anchor_revision.store(revision, Ordering::Release);
                geometry
                    .anchor_first_raw
                    .store(first_raw, Ordering::Release);
                geometry
                    .anchor_source
                    .store(anchor.source.code(), Ordering::Release);
            }
        }
        clear_alignment_tracker(geometry);
        (Some(anchor), AnchorAbsence::None)
    }

    /// Whether the host really is advancing the project position (lock-free, no allocation,
    /// audio-thread safe). Used instead of `kPlaying`, which is not updated atomically with
    /// `projectTimeSamples` (position may run before the playing bit); "position advances" is a
    /// host-independent fact. It serves one decision, "clear output on stop": clearing is right
    /// (a fixed cursor would loop one small segment as a hum) but the playing bit alone would
    /// swallow the start of every playback ("no output for about 1 s"). Granularity is the current
    /// vs the previous block (see [`Self::note_block_position`]), so stop/pre-render history cannot
    /// stick the gate. Always false for ARA instances (see `a_bound_instance_keeps_its_output`), which
    /// keeps "silent on stop".
    #[allow(dead_code)]
    pub(crate) fn capture_transport_running(&self) -> bool {
        if self.is_bound() || self.bound_once.load(Ordering::Acquire) {
            return false;
        }
        self.realtime_flow.load(Ordering::Acquire)
    }

    /// Gate question: may this block stay uncleared. Offline / prefetch: always true (their output
    /// is played later, the current transport state must not dig holes). Realtime: sounds if
    /// `kPlaying` OR the position criterion ([`Self::emit_allowed`]) holds, since both are evidence
    /// that "this block will really be played". `kPlaying` alone is not enough: it is not atomic with
    /// `projectTimeSamples` (see [`Self::capture_transport_running`]) and hosts legitimately report
    /// `kPlaying == 0` on prefetch / scrub / loop-wrap blocks whose output is played later; reading
    /// only `kPlaying` made those blocks all zeros through `apply_gate_fade_out` ("a silent break
    /// every little while"). Only "no playing bit and no advancing position" is silenced, which is
    /// the hum shape of a stopped cursor rewriting one small segment.
    pub(crate) fn capture_should_emit(
        &self,
        evidence: Option<BlockEvidence>,
        playing: bool,
    ) -> bool {
        if self.is_bound() || self.bound_once.load(Ordering::Acquire) {
            // ARA instances also distinguish streams: REAPER may legitimately call `process` with
            // `kPlaying == 0` on prefetch / scrub / loop-wrap blocks that it caches and really plays, so
            // clearing by `kPlaying` writes silence into its cache ("sometimes no sound at all").
            // Offline / prefetch use the Capture criterion (output is played later). The realtime stream
            // keeps "silent on stop" but with "`kPlaying` or position advancing" (see the function doc).
            return match evidence {
                Some(evidence) => match evidence.stream {
                    ProcessStream::Offline | ProcessStream::Prefetch => true,
                    ProcessStream::Realtime => playing || Self::emit_allowed(Some(evidence)),
                },
                None => playing,
            };
        }
        match evidence {
            Some(_) => Self::emit_allowed(evidence),
            // Without context evidence fall back to the host playing bit (old tests / degraded path).
            None => playing,
        }
    }

    /// Whether this block may write content; the three gates share this one predicate. Before,
    /// `capture_should_emit` let the start window through (`start_window && !repeated_nonzero`)
    /// while the second gate in `capture_stage` looked only at `allow_output`, so every block the
    /// first let through was faded to zero and "output is continuous inside the window" never held
    /// (still a click at start). Offline / prefetch: always allowed (output is played later; repeats
    /// may be recomputation after a parameter change). Realtime: `allow_output` true, or the pass's
    /// counter window still open and the content is not a "block-identical non-zero repeat".
    pub(super) fn emit_allowed(evidence: Option<BlockEvidence>) -> bool {
        match evidence {
            Some(evidence) => match evidence.stream {
                ProcessStream::Offline | ProcessStream::Prefetch => true,
                ProcessStream::Realtime => {
                    // Why the start window passes: its head may be silent, and clearing it by
                    // `allow_output == false` would make a zero-to-content step (a click) when content
                    // appears; the window is evidence that the host just started playing. `repeated_nonzero`
                    // still stops FL's stopped repeat from sounding.
                    evidence.allow_output || (evidence.start_window && !evidence.repeated_nonzero)
                }
            },
            None => true,
        }
    }

    /// Whether the published processed result matches the active take. Only the take is compared,
    /// not the edit generation (the audio thread cannot reach it): falling back to the raw tape
    /// while synthesis catches up would play the unprocessed voice right after the user edits the
    /// pitch; a curve edit keeps the take and still reads the previous processed result.
    /// Also: whether the audio thread can serve a published snapshot now. "Rendering" used to be tied
    /// to "a render task exists", which is not "what you hear is stale"; a refresh (old snapshot still
    /// servable) is inaudible. Capture: material present and (processed result or raw tape) matches the
    /// current take; ARA: a prepared snapshot was published.
    pub(crate) fn has_serviceable_snapshot(&self) -> bool {
        if self.is_bound() || self.bound_once.load(Ordering::Acquire) {
            return self.prepared.lock_or_recover().is_some();
        }
        self.capture.has_material() && (self.processed_ready() || self.raw_tape_ready())
    }

    pub(super) fn processed_ready(&self) -> bool {
        if !self.capture.has_material() {
            return false;
        }
        let revision = self.capture.revision();
        self.capture_ready_revision.load(Ordering::Acquire) == revision
            // Not `any()`: the read goes to `snapshots[snapshot_index_for_rate(...)]`; with only the
            // other publisher ready `any()` would claim "ready" and then write zeros sample by sample
            // from an empty publisher (a step from sound to zero).
            && self.processed_snapshot_ready()
    }

    /// Whether the published raw tape matches the active take (compare the take number, else
    /// after switching takes the previous recording keeps playing while the UI shows the new take).
    pub(super) fn raw_tape_ready(&self) -> bool {
        if !self.capture.has_material() {
            return false;
        }
        self.raw_tape_revision.load(Ordering::Acquire) == self.capture.revision()
            && self.raw_tape.is_ready()
    }

    /// Per-block observation and capture: depends only on the input bus and project position,
    /// never on the output shape. Kept apart from [`Self::capture_stage`], which `process` calls
    /// only after the `num_samples == 0 || num_outputs == 0` early return: "the host did not
    /// connect our output bus", unrelated to recording, would otherwise capture nothing and never
    /// set `saw_context` (the record button stays grey).
    ///
    /// The single implementation of capture observation: takes a neutral block plus neutral time
    /// facts. Buffers (`InputBlock`: what these samples are) and time facts (`BlockContext`: where
    /// on the host timeline) come from different places (VST3 `ProcessData` / `ProcessContext`,
    /// CLAP `clap_process_t` / `clap_event_transport_t`); one merged struct would force every format
    /// to rebuild it.
    pub(crate) fn capture_observe_block(
        &self,
        block: InputBlock<'_>,
        stream: ProcessStream,
        context: impl Into<crate::block_context::BlockContext>,
        effective_position: Option<i64>,
    ) -> Option<BlockEvidence> {
        let context = context.into();
        let capture = self.capture();
        // Offline is recorded too: it decides which guidance the frontend shows (a host that has
        // bounced can "click Capture once then export", a realtime host must really play it).
        if stream == ProcessStream::Offline {
            capture.note_offline();
        }
        // The sample rate has a fallback: hosts that leave it empty exist, and without a rate frames
        // cannot become seconds so every block is dropped as "no position" ("recorded 0.0 s"); the
        // declared rate is the authoritative source of the same fact.
        let rate = if block.sample_rate.is_finite() && block.sample_rate > 0.0 {
            block.sample_rate
        } else {
            self.setup_sample_rate()
        };
        let playing = context.playing;
        let recording = context.recording;
        let requested_position = effective_position;
        // The block start is the effective position the caller already computed (the adapter builds `InputBlock` with the same value).
        let effective_position = effective_position.unwrap_or(block.start);
        // `mode` in the diagnostic ring equals the host's declared processing mode (the `ProcessStream` index).
        let mode = stream.index() as i32;
        // Observe even when unarmed: the observation bits say what the host actually did, and the
        // record button gate (`canCapture`) reads `saw_context`; observing only after arming made
        // "record once to be able to record" (button always grey). Cost: a few atomic writes and one
        // buffer-shape check (no allocation, no sample reads).
        let playing_rising = capture.observe_with_stream(&block, stream);
        let was_recording = self.stream_recording[stream.index()].swap(recording, Ordering::AcqRel);
        let recording_rising = recording && !was_recording;
        // Record before the phase decision: the "audio is flowing" evidence of
        // `note_stream_geometry` compares this block's fingerprint with the previous one. Zero-frame
        // blocks are not recorded: a parameter flush recorded as "content change" would make the next
        // real block look like new material (an unwanted displacement of one block).
        let mut block_fingerprint_value = 0_u64;
        let mut block_silent = true;
        if block.frames > 0 {
            // One scan gives both verdicts: content fingerprint (repeat delivery) and silence (rest); see `block_fingerprint`.
            let (fingerprint, silent) = block_fingerprint(&block);
            block_fingerprint_value = fingerprint;
            block_silent = silent;
            self.streams[stream.index()].note_activity(fingerprint);
            // Boundary continuity probe: adjacent blocks do not overlap in time so a tail/head dot
            // product is meaningless; this measures the first difference at the boundary (see `note_boundary`).
            self.streams[stream.index()].note_boundary(block.planes[0]);
            // T12: `has_audio()` is no longer required. Hosts legitimately flag `silence_flags` / give
            // empty input planes during pre-roll (`capture.rs` uses the same meaning for
            // `let silent = !block.has_audio();`); treating that as "no evidence" never recorded the start
            // window's silence and `take_pre_roll` stayed 0. An empty plane and an all-zero plane are the
            // same for this criterion. Other `has_audio()` readers ("is this bus connected") are unchanged;
            // only this silence accumulation call site changed.
            self.streams[stream.index()].note_block_silence(silent);
        }
        // Whether the position advances is recorded per stream: it decides "clear output on stop"
        // and the capture lookbehind, and blocks of two streams alternate; a cross-stream comparison
        // would take prefetch movement as evidence the realtime stream advances ("a small loop at the start").
        // The processing pass must come before HostClock: a mode=0 frozen preview has fixed raw and
        // kPlaying=0 and would be judged Paused after the 1 s start window (preview records only 1 s).
        // Render vs realtime monitoring: see `CapturePassKind`. Only the realtime stream is fed in:
        // prefetch and offline are not paced by the host wall clock, so their speed means nothing.
        if stream == ProcessStream::Realtime {
            self.processing_pass.note_feed_progress(
                u32::try_from(block.frames).unwrap_or(u32::MAX),
                rate,
                self.processing_pass.is_offline(),
                playing,
            );
        }
        let stream_time = StreamTime::from_context(&context);
        let phase_before = SessionPhase::from_code(
            self.streams[stream.index()]
                .session_phase
                .load(Ordering::Acquire),
        )
        .unwrap_or_default();
        let processing = if let Some(position) = requested_position {
            Some(ProcessingBlock {
                kind: ProcessingKind::Offline,
                pass_id: self.processing_pass.pass_id(),
                local_start: position,
                rebase_frames: 0,
                new_pass: position == 0,
            })
        } else if stream != ProcessStream::Realtime {
            // prefetch's raw is render progress, not a playhead; entering a preview from it would put the cursor in the wrong place. Preview accepts the realtime stream only.
            None
        } else {
            // Preview confirmation needs HostClock's current domain: in the Event domain candidate
            // blocks were written as local positions (raw - origin) and must not be shifted again.
            let clock_domain = self.streams[stream.index()].clock_domain();
            let clock_is_local = clock_domain.is_event();
            let clock_offset = clock_domain.local_offset();
            let clock_pending = clock_domain == ClockDomain::PendingAbsolute;
            match self.processing_pass.note_preview_block(
                mode,
                context.project_time_samples,
                block.frames,
                rate,
                block_fingerprint_value,
                block_silent,
                playing,
                self.capture_preview_allowed(),
                phase_before,
                capture.capture_started(),
                self.setup_process_mode(),
                self.event_origin_samples(),
                stream_time.music,
                stream_time.tempo,
                clock_is_local,
                clock_offset,
                clock_pending,
                &self.pass_sequence,
            ) {
                PreviewDecision::Block(processing) => Some(processing),
                PreviewDecision::None => None,
            }
        };
        let mut stream_block = if let Some(processing) = processing {
            self.capture()
                .set_preview_active(processing.kind == ProcessingKind::FrozenPreview);
            self.note_processing_block(stream, context, block.frames, processing)
        } else {
            self.capture().set_preview_active(false);
            // Samples for the content index; `playback` decides (`feed_local`) whether they are
            // worth comparing. An empty plane is silence (normal in the pre-roll): the index finds
            // nothing, so nothing is decided on this block.
            let probe = hifishifter_capture::tape_index::ProbeBlock {
                left: block.planes[0].unwrap_or(&[]),
                right: block.planes[1].unwrap_or(&[]),
                frames_before: 0,
            };
            self.note_stream_block_at_probed(
                stream,
                context,
                block.frames,
                playing_rising,
                recording_rising,
                Some(effective_position),
                Some(probe),
            )
        };
        // During the candidate the position is not publishable: HostClock may already have run the
        // PendingAbsolute probe to Project, but drawing the host cursor (70.375 s in the field) before
        // the preview is confirmed is the jump users saw; after confirmation the pass cursor publishes.
        if self.processing_pass.phase() == PreviewPhase::Candidate {
            // Candidate blocks are written by HostClock by raw / R2 bookkeeping (`transport_active` was
            // opened by the "candidate" fact in note_stream_geometry); the position is not publishable before confirmation.
            stream_block.position_trusted = false;
            stream_block.publish_deferred = true;
        }
        if stream_block.new_pass {
            self.clear_rung_latch();
        }
        // New playback session: allow the same range to sound once more.
        if stream == ProcessStream::Realtime && (playing_rising || stream_block.new_epoch) {
            self.rt_last_emitted_valid.store(false, Ordering::Release);
            // Frames are cleared too: the first start block and the last stop block may share start and
            // length; clearing `valid` suffices, zeroing frames keeps the next comparison independent of old values.
            self.rt_last_emitted_frames.store(0, Ordering::Release);
            // T3: a new playback session starts from zero; the read position is cleared too: the last
            // round stopped anywhere, so the new first block differs naturally (a new start, not a read-cursor jump).
            self.rt_last_read_position.store(0, Ordering::Release);
        }
        // Geometry always uses the project position: loop splitting, loop region and gating are
        // defined in project time. On a pinned feed stream `position` is a tape frame (from 0) and
        // would shift splits and regions by the segment start ("the result lands at the wrong time").
        let spatial_position = if stream_block.project_position_valid {
            stream_block.project_position
        } else {
            stream_block.position
        };
        let split = self.block_split(context, block.frames, rate, spatial_position);
        let (cycle_start, cycle_end) = self
            .cycle_region(context, rate, spatial_position)
            .map_or((None, None), |(start, end)| (Some(start), Some(end)));
        let allow_output = self.allow_output_for(
            stream,
            &block,
            spatial_position,
            stream_block.phase,
            playing_rising,
            recording_rising,
        );
        // Capture needs no outer gate: `on_block` reads `is_armed` and returns early at the same
        // cost, and one gate fewer is one fewer place for two criteria to drift.
        let mut outcome = CaptureBlockOutcome::Idle;
        for (index, part) in split.iter().enumerate() {
            let planes = [
                slice_plane(block.planes[0], part),
                slice_plane(block.planes[1], part),
            ];
            let sub = InputBlock {
                start: part.position,
                frames: part.frames,
                sample_rate: block.sample_rate,
                planes,
                playing,
            };
            let part_outcome = capture.on_block_with_context(
                sub,
                BlockContext {
                    stream,
                    capture_epoch: self.capture().capture_epoch(),
                    playing,
                    recording,
                    phase: stream_block.phase,
                    playing_rising,
                    recording_rising,
                    cycle_wrap: stream_block.cycle_wrap,
                    cycle_start,
                    cycle_end,
                    new_pass: stream_block.new_pass,
                    transport_active: stream_block.transport_active,
                    start_window: stream_block.start_window,
                    epoch: stream_block.epoch,
                    new_epoch: index == 0 && stream_block.new_epoch,
                    rebase_frames: if index == 0 {
                        stream_block.rebase_frames
                    } else {
                        0
                    },
                    part: index.min(u8::MAX as usize) as u8,
                    advancing: stream_block.activity_moving,
                    resync: stream_block.resync,
                    resync_limit_frames: stream_block.resync_limit_frames,
                    // The second loop-split part is not the start: lead silence / pinned correction belong to the first part.
                    preceding_silent_frames: if index == 0 {
                        stream_block.preceding_silent_frames
                    } else {
                        0
                    },
                    counted: index == 0 && stream_block.counted,
                    position_source: stream_block.position_source,
                    discard_pre_roll: index == 0 && stream_block.discard_pre_roll,
                    // Bookkeeping-domain position: in the start window the host position is pinned and
                    // `part.position` is already the plug-in's block-advanced value, unlike the host
                    // pipeline domain (see `BlockContext`).
                    raw_start: stream_block.raw_start,
                    position_trusted: stream_block.position_trusted,
                    publish_deferred: stream_block.publish_deferred,
                    prune_before: if index == 0 {
                        stream_block.prune_before
                    } else {
                        0
                    },
                    pass_sequence: self.pass_sequence.load(Ordering::Acquire),
                    transport_generation: stream_block.transport_generation,
                    preview: stream_block.preview,
                },
            );
            outcome = if index == 0 {
                part_outcome
            } else {
                combine_capture_outcomes(outcome, part_outcome)
            };
        }
        let _ = stream_block.timebase;
        // Capture / offline local clock: with Event FX capture kPlaying may stay 0 while capture
        // advances by block; publishing this local position to TransportClock lets the frontend draw
        // the tape with the 60 Hz visual playhead. Stopped / not recording => playing=false, no contribution.
        if let Some(clock) = self.clock.get() {
            let recording = matches!(outcome, CaptureBlockOutcome::Capturing);
            if stream == ProcessStream::Prefetch {
                // prefetch's position is render progress, not a playhead; it must not be published to the UI.
            } else if !self.capture.is_armed() && stream != ProcessStream::Offline {
                // Unarmed realtime blocks contribute no Capture clock, else every host block would
                // advance `sample_seq` and the frontend would take empty samples for new readings.
            } else if !stream_block.position_trusted {
                // Insufficient evidence is not published: during PendingAbsolute the host reports an
                // absolute-domain pre-roll (60.000 s in the field), and drawing it is the "cursor jumps to
                // 60 s and back"; keep the last position until the domain resolves.
                clock.hold_capture();
            } else {
                // Publish the UI playhead, not the feed position: `position` is the project position
                // of the host feeding this content (tape domain); VEGAS render caching makes the feed
                // lead its playhead by a warm-up window (see `playhead_offset`), so subtract it. Hosts
                // without a window (REAPER...) have 0 and are unchanged. The project position is what is
                // published: a pinned stream's `position` is a tape frame from 0, and drawing it would
                // start the UI playhead at 0 while the sound is at project 28 s.
                if !stream_block.project_position_valid {
                    clock.hold_capture();
                } else {
                    clock.publish_capture_block(
                        (stream_block
                            .project_position
                            .saturating_sub(stream_block.playhead_offset))
                            as f64
                            / rate.max(1.0),
                        recording || stream == ProcessStream::Offline || stream_block.preview,
                        stream == ProcessStream::Offline,
                        stream_block.preview,
                        self.capture().capture_epoch(),
                    );
                }
            }
        }
        self.note_block_trace(
            context.state_bits(),
            mode,
            stream,
            stream_block.raw_start,
            stream_block.position,
            block.frames,
            playing,
            stream_block.phase,
            playing_rising,
            stream_block.cycle_wrap,
            split.count,
            stream_block.had_previous,
            allow_output,
            outcome.code(),
            capture.capture_started(),
            stream_time,
            rate,
            stream_block.counted,
        );
        Some(BlockEvidence {
            stream,
            position: stream_block.position,
            project_position: stream_block.project_position,
            project_position_valid: stream_block.project_position_valid,
            anchor_absence: stream_block.anchor_absence,
            frames: block.frames,
            playing,
            recording,
            playing_rising,
            recording_rising,
            phase: stream_block.phase,
            had_previous: stream_block.had_previous,
            allow_output,
            start_window: stream_block.start_window,
            transport_active: stream_block.transport_active,
            transport_paused: SessionPhase::from_code(
                self.streams[stream.index()]
                    .session_phase
                    .load(Ordering::Acquire),
            ) == Some(SessionPhase::Paused),
            repeated_nonzero: stream_block.repeated_nonzero,
            cycle_wrap: stream_block.cycle_wrap,
            rebase_frames: stream_block.rebase_frames,
            split,
            capture_epoch: self.capture().capture_epoch(),
            processing: processing.map_or(0, |block| block.kind.code()),
            position_trusted: stream_block.position_trusted,
            playhead_offset: stream_block.playhead_offset,
            publish_deferred: stream_block.publish_deferred,
            prune_before: stream_block.prune_before,
            pass_sequence: self.pass_sequence.load(Ordering::Acquire),
            transport_generation: stream_block.transport_generation,
            preview: stream_block.preview,
        })
    }

    /// VST3 adapter: turns the host `ProcessData` into a neutral block and runs the same capture
    /// logic (the real observation is in [`Self::capture_observe_block`]; CLAP builds
    /// `InputBlock` directly from `clap_audio_buffer_t`).
    /// # Safety
    /// `data` must point to the `ProcessData` the host passed for this audio callback, readable
    /// during this call (same premise as [`crate::audio_abi::validate`]).
    pub unsafe fn capture_observe(
        &self,
        data: *mut crate::audio_abi::ProcessData,
        context: crate::block_context::BlockContext,
    ) -> Option<BlockEvidence> {
        // SAFETY: the caller guarantees `data` is readable during this callback.
        let mode = unsafe { (*data).process_mode };
        let stream = ProcessStream::from_mode(mode)?;
        let rate = if context.sample_rate.is_finite() && context.sample_rate > 0.0 {
            context.sample_rate
        } else {
            self.setup_sample_rate()
        };
        // The start is first given as the project position: an offline pass's local start is
        // computed by `observe_input_block` and overwrites it (it must account before observing); this
        // only gives non-offline blocks a value consistent with the `capture_view` contract.
        // SAFETY: the same host-provided ProcessData as `audio_process_inner`; slices are valid only
        // within this callback and the consumer reads them synchronously.
        let block = unsafe {
            crate::audio_abi::capture_view(
                data,
                context.project_time_samples,
                rate,
                context.playing,
            )
        };
        self.observe_input_block(block, context, stream)
    }

    /// Feeds host audio into the shared capture path; returns whether this block's position is
    /// trustworthy (a bool, not the evidence struct: phase, splitting and gating are VST3 path inputs).
    pub fn capture_block(
        &self,
        block: InputBlock<'_>,
        stream: ProcessStream,
        context: impl Into<crate::block_context::BlockContext>,
        effective_position: Option<i64>,
    ) -> bool {
        self.capture_observe_block(block, stream, context, effective_position)
            .is_some_and(|evidence| evidence.position_trusted)
    }

    /// Loop region `[start, end)` in project samples (`None` = insufficient metadata). The whole
    /// region is returned because loop identity is `(loop_start, loop_end)`: grouping by start alone
    /// would merge two recordings made after the user changed the loop length, and the end is also
    /// the region-length source for projection. `ProcessContext` has no sample position for the loop
    /// end, so it is computed from music time: `(music - cycleStartMusic) x 60/tempo x rate` is the
    /// frames from block start to loop start, `(cycleEnd - cycleStart) x 60/tempo x rate` the length.
    pub(super) fn cycle_region(
        &self,
        context: impl Into<crate::block_context::BlockContext>,
        rate: f64,
        position: i64,
    ) -> Option<(i64, i64)> {
        let context = context.into();
        let time = StreamTime::from_context(&context);
        if !time.cycle_active || !time.cycle_valid {
            return None;
        }
        let (Some(tempo), Some(music)) = (time.tempo, time.music) else {
            return None;
        };
        // Not `!(tempo > 0.0)`: Clippy's `neg_cmp_op_on_partial_ord` rejects negated comparisons on `f64`; this must reject 0, negatives and NaN.
        if !tempo.is_finite() || tempo <= 0.0 {
            return None;
        }
        let loop_beats = time.cycle_end_music - time.cycle_start_music;
        if !loop_beats.is_finite() || loop_beats <= 0.0 {
            return None;
        }
        let beats = music - time.cycle_start_music;
        let start = position
            .saturating_sub((beats * 60.0 / tempo * rate).round() as i64)
            .max(0);
        let end = start.saturating_add((loop_beats * 60.0 / tempo * rate).round() as i64);
        (end > start).then_some((start, end))
    }

    /// Computes the loop-boundary split: only when cycle metadata is complete and the block really
    /// crosses the loop end. Computed from music time since `ProcessContext` has no sample position
    /// for the loop end: `(cycle_end - project_time_music) x 60/tempo x rate` is the frames to the end.
    pub(super) fn block_split(
        &self,
        context: impl Into<crate::block_context::BlockContext>,
        frames: usize,
        rate: f64,
        position: i64,
    ) -> BlockSplit {
        let context = context.into();
        let time = StreamTime::from_context(&context);
        let (Some(tempo), Some(music)) = (time.tempo, time.music) else {
            return BlockSplit::whole(position, frames);
        };
        if !time.cycle_active || !time.cycle_valid {
            return BlockSplit::whole(position, frames);
        }
        let loop_beats = time.cycle_end_music - time.cycle_start_music;
        // `<= 0.0` instead of `!(x > 0.0)`: the same on finite numbers, but a negated comparison
        // hides whether NaN is wanted; the statement here is "the loop length must be positive".
        if loop_beats <= 0.0 {
            return BlockSplit::whole(position, frames);
        }
        let beats_to_end = time.cycle_end_music - music;
        let to_end = (beats_to_end * 60.0 / tempo * rate).round();
        // Same: the distance to the loop end must be positive and inside this block.
        if to_end <= 0.0 || to_end >= frames as f64 {
            return BlockSplit::whole(position, frames);
        }
        // The length comes from `cycle_region`: start and end are one computation, and multiplying `loop_beats` again would be a second truth that drifts from the capture identity.
        let Some((region_start, region_end)) = self.cycle_region(context, rate, position) else {
            return BlockSplit::whole(position, frames);
        };
        let length = region_end - region_start;
        if length <= 0 {
            return BlockSplit::whole(position, frames);
        }
        let to_end = to_end as usize;
        let wrapped = position
            .saturating_add(to_end as i64)
            .saturating_sub(length)
            .max(0);
        self.cycle_splits.fetch_add(1, Ordering::Relaxed);
        BlockSplit::split(
            SubBlock {
                position,
                input_offset: 0,
                frames: to_end,
            },
            SubBlock {
                position: wrapped,
                input_offset: to_end,
                frames: frames - to_end,
            },
        )
    }

    /// Whether this block may write content. Offline/prefetch: always allowed (output is played
    /// later). Realtime: `kPlaying`, stream advancing, or "this range has not sounded yet" allow
    /// it; the same range repeating at a stopped cursor is suppressed (no small loop / hum).
    pub(super) fn allow_output_for(
        &self,
        stream: ProcessStream,
        block: &InputBlock<'_>,
        position: i64,
        phase: TransportPhase,
        playing_rising: bool,
        recording_rising: bool,
    ) -> bool {
        // Bound instances must take part: this used to return true for ARA instances on the theory
        // that "silent on stop" is decided by `kPlaying` in `capture_should_emit`; but `kPlaying` can be
        // legitimately 0 on prefetch / scrub / loop-wrap, so that path had no position criterion and
        // relied on an unreliable bit, fading every misjudged block to zero. Both paths now share one
        // predicate: position advancing => new content, never drop it for a missing playing bit; position
        // pinned and arriving again at the same place => the hum shape that should fade out. Zero-frame
        // blocks do not take part in gating (a parameter flush; counting them in "consecutive blocks not
        // advancing" would swallow 10-20 ms of the next real block).
        if block.frames == 0 {
            return true;
        }
        match stream {
            ProcessStream::Offline => true,
            // prefetch output is played later; a repeated request may be a recompute after a parameter change, and suppressing it would leave the old result.
            ProcessStream::Prefetch => true,
            ProcessStream::Realtime => {
                if playing_rising || recording_rising {
                    self.gate_resting_run.store(0, Ordering::Release);
                    return true;
                }
                // Repeat criterion is "same start" only; block length does not take part: hosts vary
                // it (VEGAS alternates 1200/848) while repeated delivery keeps the start. Mixing length
                // in disables suppression on alternating hosts and a stopped cursor would loop one small segment.
                let same = self.rt_last_emitted_valid.load(Ordering::Acquire)
                    && self.rt_last_emitted_start.load(Ordering::Acquire) == position;
                let quiet = phase == TransportPhase::Resting || same;
                if !quiet {
                    self.gate_resting_run.store(0, Ordering::Release);
                    return true;
                }
                // T20: a single-block jitter does not silence (see the `gate_resting_run` field). Not
                // `kPlaying` as the boundary: that broke FL Studio, where `kPlaying` is often 1 while stopped
                // and repeated blocks at the same position must fade out, else the fixed cursor rewrites one
                // small segment (hum). The criterion is "consecutive blocks not advancing"; the tests
                // `a_repeated_realtime_block_is_silenced` and `a_pinned_block_with_playing_one_is_silenced` pin
                // both sides: a single jitter sounds, a continuous stall fades.
                let run = self.gate_resting_run.fetch_add(1, Ordering::AcqRel) + 1;
                if run < GATE_SETTLE_BLOCKS {
                    return true;
                }
                self.repeats_suppressed.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Records "this block really wrote content" (called by [`Self::capture_stage`] in the write branch).
    pub(super) fn note_emitted(&self, evidence: Option<BlockEvidence>) {
        let Some(evidence) = evidence else {
            return;
        };
        if evidence.stream != ProcessStream::Realtime
            || self.is_bound()
            || self.bound_once.load(Ordering::Acquire)
        {
            return;
        }
        // T3: the read position is recorded separately (the output reads the snapshot by `position`;
        // a jump is a read-cursor step). Frames are recorded too: the next block's expected
        // continuation is `position + frames`, and position alone would count every normal advance as
        // a jump (see `read_position_jump`).
        self.rt_last_read_position
            .store(evidence.position, Ordering::Release);
        self.rt_last_read_frames.store(
            u32::try_from(evidence.frames).unwrap_or(u32::MAX),
            Ordering::Release,
        );
        self.rt_last_read_pass.store(
            self.streams[ProcessStream::Realtime.index()]
                .pass
                .load(Ordering::Acquire),
            Ordering::Release,
        );
        self.rt_last_emitted_start
            .store(evidence.position, Ordering::Release);
        self.rt_last_emitted_frames.store(
            u32::try_from(evidence.frames).unwrap_or(u32::MAX),
            Ordering::Release,
        );
        self.rt_last_emitted_valid.store(true, Ordering::Release);
    }

    /// Test only: writes "where the previous block read" (the sole input of the T3 criterion).
    #[cfg(test)]
    pub(crate) fn note_read_position_for_test(&self, position: i64) {
        self.rt_last_read_position
            .store(position, Ordering::Release);
    }

    /// Test only: writes "how many frames the previous block read" (second input of the expected continuation).
    #[cfg(test)]
    pub(crate) fn note_read_frames_for_test(&self, frames: u32) {
        self.rt_last_read_frames.store(frames, Ordering::Release);
    }
    /// Test only: marks "the previous block wrote content" (second input of the T3 criterion).
    #[cfg(test)]
    pub(crate) fn mark_emitted_for_test(&self) {
        self.rt_last_emitted_valid.store(true, Ordering::Release);
    }
    /// T3: how many frames this block's read position differs from the previous one (`None` = no
    /// jump). Four rules (pure function, unit-tested): (1) no previous block means no jump
    /// (`rt_last_read_position <= 0` or nothing written), else the first two positions of a session
    /// look like a jump; (2) crossing a pass is not a jump (a restart handled by the start seam); (3)
    /// the same position is not a jump; (4) a difference smaller than a fade band is absorbed by the
    /// fade (a 64-frame crossfade suffices, fading again only adds an energy dip).
    pub(super) fn read_position_jump(&self, evidence: Option<BlockEvidence>) -> Option<u64> {
        let evidence = evidence?;
        // A loop wrap is not a jump: it returns the block start to the loop start while this
        // function compares with the previous block end; without excluding it every lap would arm a seam fade (a click per lap).
        if evidence.cycle_wrap || evidence.rebase_frames != 0 {
            // Loop wrap and time-base switch both change the block start but audio is continuous: not a read-cursor jump.
            return None;
        }
        // An untrusted position does not take part: a PendingAbsolute pre-roll block may still be in
        // the absolute domain and comparing it would fake a jump; the preview cursor is another local
        // timeline, unrelated to the realtime read cursor.
        if !evidence.position_trusted || evidence.preview {
            return None;
        }
        // A position correction inside the start window is not a seek: the host may first report a
        // stale position in pre-roll and then return to the real playhead; that is no read-cursor jump and needs no start fade-in.
        if evidence.start_window {
            return None;
        }
        let previous = self.rt_last_read_position.load(Ordering::Acquire);
        let previous_frames = i64::from(self.rt_last_read_frames.load(Ordering::Acquire));
        if previous <= 0 || !self.rt_last_emitted_valid.load(Ordering::Acquire) {
            return None;
        }
        // Crossing a pass is not a jump: a pass boundary is a restart, and the previous tail belongs
        // to content at another position, so crossfading it overlays two unrelated signals. The start
        // seam is handled by `Seam::FirstBlock` / `Seam::FadeIn` on a kind change.
        let pass = self.streams[ProcessStream::Realtime.index()]
            .pass
            .load(Ordering::Acquire);
        if pass != self.rt_last_read_pass.load(Ordering::Acquire) {
            return None;
        }
        // Core criterion: the expected continuation, not the previous block start. The previous
        // block read `previous_frames`, so this block should start at `previous + previous_frames`. The
        // old code subtracted the previous start, which made any continuous playback (difference = block
        // length > 64) a jump: the whole block passed host audio through and every block hard-joined dry
        // and synthesized signal: the click.
        let expected = previous.saturating_add(previous_frames);
        let jump = evidence.position.saturating_sub(expected).unsigned_abs();
        (jump > u64::try_from(OUTPUT_DECLICK_FRAMES).unwrap_or(u64::MAX)).then_some(jump)
    }
    /// While diagnostics (benchmark / warm-up) run, realtime output must be silent: they compete
    /// with the realtime audio thread for the same cores (ORT's CPU EP spins by default), and a
    /// thread budget only lowers the probability. Same criterion as the stand-alone app's audio
    /// callback (`hifishifter_kernel::diagnostics_busy`, with a matching comment in `src-tauri`
    /// `mix.rs`). Only the realtime stream is muted: export/bounce renders want the product, and a
    /// silent offline product is the hardest error to find. Capture and clock are untouched:
    /// silence means "output is zero for that time", not "the block never happened".
    pub(super) fn diagnostic_silence_applies(evidence: Option<BlockEvidence>) -> bool {
        matches!(evidence, Some(evidence) if evidence.stream == ProcessStream::Realtime)
            && hifishifter_kernel::diagnostics_busy::active()
    }

    /// Capture output stage on the audio thread. When not recording it only reads a few atomics
    /// and returns, so it can sit before all existing logic. While recording, snapshot output is not
    /// used (the snapshot would play old content over the new performance): passthrough by option
    /// (default) or silence. Capture is not here: it must happen before any output-shape decision
    /// (see [`Self::capture_observe`]), else "host did not connect output" breaks recording too.
    ///
    /// # Diagnostic silence
    ///
    /// During benchmark / warm-up the realtime output is pressed to silence by
    /// [`Self::diagnostic_silence_applies`], the plug-in-side landing of the module doc's "audio
    /// path silent during diagnostics", same criterion as the stand-alone app callback.
    ///
    /// # Safety
    /// `block` planes are host-provided; non-empty planes hold at least `frames` frames; they are
    /// used only within this callback and no pointer is kept.
    pub(crate) unsafe fn capture_stage(
        &self,
        block: &mut crate::audio_block::AudioBlock<'_>,
        evidence: Option<BlockEvidence>,
    ) -> CaptureStage {
        let capture = self.capture();
        let offline = block.is_offline() || self.processing_pass.is_offline();
        // Options are a lock-free snapshot (see `CaptureStore::options`).
        let options = capture.options();
        // Declick state is isolated per process stream; block length is the frames the host declared for this callback.
        let stream = evidence.map_or(ProcessStream::Realtime, |evidence| evidence.stream);
        let frames = block.frames;
        // Arbitrate first, defensive clear after: output while recording is the host audio coming in
        // (the user monitoring), and must not be touched by "stopped repeat suppression", which describes
        // "the same content again" while every recorded block is new content; the clear used to run first
        // and a misjudgement could wipe the monitoring.
        let mut output = self.capture_output_with(evidence);
        // No project mapping, no snapshot read: snapshots are published in the project domain
        // (`origin_sample` is the segment's project start), so without a mapping "which part to read"
        // is unknown and the only honest output is passthrough (what the host would play). Reading
        // anyway fell back to host audio through `layered` outside the snapshot window: readout
        // `output=processed` while the first N seconds sounded original.
        if matches!(output, CaptureOutput::Processed | CaptureOutput::Raw)
            && evidence.is_some_and(|evidence| !evidence.project_position_valid)
        {
            // The log level follows the reason, not the fact "no position" (see [`AnchorAbsence`]): the
            // first 1-4 blocks of a render are -102 dBFS digital silence and 128-frame short blocks, which
            // the probe by design does not finalize, and the passthrough outputs the same silence, not a
            // fault and it must not look like one (it has the same shape as an old defect).
            // The level is chosen when the heartbeat logs the note (`render_no_mapping`).
            let absence = evidence.map_or(AnchorAbsence::Mapping, |e| e.anchor_absence);
            self.note_no_project_mapping(absence);
            output = CaptureOutput::PassThrough;
        }
        if output == CaptureOutput::Recording {
            // No latching while recording: the pass after recording must re-arbitrate the content source.
            self.rung_locked.store(0, Ordering::Release);
        }
        // T3: a read-cursor jump => declick this block once. Kind and generation are unchanged but
        // the read position differs from the previous block (pass boundary, host-corrected bookkeeping,
        // stream handoff), so reading the snapshot would write another segment into the bus: a one-sample
        // step. Criterion: `read_position_jump` (pure, unit-tested). Not "whole-block passthrough" any
        // more: passthrough is itself a switch of source (a block up to 6 s, a hard cut each side), and the
        // audible click was that protective action. Position now has one authority (R1-R4 of
        // `note_stream_geometry`) and a jump can only happen at a pass boundary, which restarts anyway, so
        // one crossfade suffices.
        if let Some(jump) = self.read_position_jump(evidence) {
            self.position_corrections.fetch_add(1, Ordering::Relaxed);
            self.max_correction_frames
                .fetch_max(jump, Ordering::Relaxed);
            self.force_declick[stream.index()].store(true, Ordering::Release);
        }
        self.output_token[stream.index()].store(self.output_token_for(output), Ordering::Release);
        self.note_output_rung(output);
        // Defence: the gate was already judged in `vst3.rs`; judge the realtime stream again so a
        // future change bypassing the gate cannot emit stopped repeats. ARA instances keep their semantics.
        if output != CaptureOutput::Recording {
            if let Some(evidence) = evidence {
                if evidence.stream == ProcessStream::Realtime
                    && !Self::emit_allowed(Some(evidence))
                    && !self.is_bound()
                    && !self.bound_once.load(Ordering::Acquire)
                {
                    // Fade from the previous tail to zero. This function fills the whole block and
                    // must NOT be followed by `clear_outputs` (it would erase the fade, see its doc).
                    self.apply_gate_fade_out(stream, &mut block.output, frames);
                    return CaptureStage::Handled;
                }
            }
        }
        // Diagnostics must be silent (see [`Self::diagnostic_silence_applies`]): the same fade-out
        // form, fading to zero and filling the whole block; no clear afterwards (and none allowed).
        if Self::diagnostic_silence_applies(evidence) {
            self.apply_gate_fade_out(stream, &mut block.output, frames);
            return CaptureStage::Handled;
        }
        match output {
            // Not intervening: equivalent to the old `return false`, continue on the existing snapshot
            // path. Layered when the snapshot is not ready: this is the only output branch of ARA
            // instances; after `clear_renderers()` / `stop_editor()` / `document_closed()` the snapshot
            // read closure returns `0.0` per sample and with `layered == false` nothing pre-clears or
            // falls back, so every block is pure zero ("sometimes no sound at all"). Layered makes
            // `copy_block_layered_at` fall back to the host input where the snapshot is missing
            // (`input_at` in `snapshot.rs`), keeping host audio instead of silence.
            CaptureOutput::Untouched => {
                let ready = self.processed_snapshot_ready();
                self.note_bound_snapshot_fallback(!ready);
                // layered is always true: a bound instance must not write silence out of nothing. This
                // is the only output path of ARA instances; the old `layered: !ready` wrote zeros outside
                // the published range once ready (out-of-range prefetch, tail alignment, stale origin while
                // the snapshot rebuilds), the host baked those zeros into its ARA render cache and replayed
                // them until a full re-render. Falling back to the host input is the correct ARA semantics:
                // the playback renderer already receives the item's original audio on the input bus and the
                // plug-in only decides "which part changes" (REAPER 7.85: our output equals the source file
                // block by block where there was no snapshot), so host audio is what the host would play;
                // writing 0 swallows it. If the host gives silence on the input bus (typical of ARA-only
                // hosts) the result is sample-identical to the old behaviour: this can only turn silence
                // into original sound. It also makes the readouts true: `uncovered` / `input_peak` are
                // recorded only by the layered copy, and with `layered == false` they were constant
                // `0` / `n/a`, which is why "intermittent" took three investigations without a readout.
                CaptureStage::Snapshot {
                    source: SnapshotSource::Processed,
                    layered: true,
                }
            }
            CaptureOutput::Recording => {
                // Why the offline pass does not monitor: with a single offline pass, passthrough would
                // write the input audio into the product, which users take for the processed result (the
                // hardest error to find); silence is honest, the pass only brings material in, and a second
                // pass (disarmed export) is the result. Realtime playback still monitors. `!offline` alone
                // is not enough: VEGAS Render As does not set `kOffline` (the whole render is
                // `setupProcessing mode=0`), so two positive pieces of host-behaviour evidence are added:
                // `pass_kind == Realtime` (not judged a render by speed / length) and `host_is_live` (the
                // host says it plays, or the start window is open). Both must hold to monitor;
                // `HFS_PASS_KIND=off` disables only the first.
                if live_monitor_allowed(
                    options.monitor,
                    offline,
                    self.processing_pass.pass_kind(),
                    evidence,
                ) {
                    // SAFETY: the same data as above; `pass_through` validates the shape itself.
                    let _ = unsafe { block.pass_through() };
                    self.note_emitted(evidence);
                } else {
                    // "Not monitoring" must clear explicitly: this branch writes no part of the block and the
                    // caller returns on `Handled`, so the output buffer keeps old content (on in-place hosts
                    // the input audio, so turning monitoring off would be audible; elsewhere undefined bytes).
                    // The rule is "clear only when this path really does not write the whole block"; this is that case.
                    block.clear_output();
                }
                self.apply_output_declick(stream, &mut block.output, frames);
                CaptureStage::Handled
            }
            // Passthrough outside the range: 10 s of recording must not silence the whole track; the
            // covered part is replaced with the result, the rest stays host audio (see `copy_block_layered`).
            CaptureOutput::Processed => {
                self.note_emitted(evidence);
                CaptureStage::Snapshot {
                    source: SnapshotSource::Processed,
                    layered: options.outside_passthrough,
                }
            }
            CaptureOutput::Raw => {
                self.note_emitted(evidence);
                CaptureStage::Snapshot {
                    source: SnapshotSource::Raw,
                    layered: options.outside_passthrough,
                }
            }
            // Same output as `PassThrough`: material exists but nothing playable yet, and silence would
            // mute the whole track. The difference is the readout: the UI can say "material ready, waiting
            // for synthesis", exposing "synthesis did not run". `capture_output` already set
            // `render_wanted` and the actor re-queues a render.
            CaptureOutput::PendingSynthesis | CaptureOutput::PassThrough => {
                // SAFETY: the same data as above; `pass_through` validates the shape itself.
                let _ = unsafe { block.pass_through() };
                self.note_emitted(evidence);
                self.apply_output_declick(stream, &mut block.output, frames);
                CaptureStage::Handled
            }
        }
    }
}
/// Whether this block passes through while recording (= the user hears what is being recorded).
/// A pure function: it is the sole criterion for "input audio mixed into the render product", whose
/// field readout (`output=recording`) is identical to correct behaviour, so the three shapes
/// (realtime monitoring / render / host-declared offline) can be asserted one by one. Monitoring
/// requires all of: `monitor` (user enabled), `!offline` (host does not say offline), `host_is_live`
/// (the host says it plays or the start window is open: the block will really be played), and
/// `pass_kind == Realtime` (not judged a render by speed / length).
pub(super) fn live_monitor_allowed(
    monitor: bool,
    offline: bool,
    pass_kind: CapturePassKind,
    evidence: Option<BlockEvidence>,
) -> bool {
    if !monitor || offline {
        return false;
    }
    let host_is_live = evidence.is_none_or(|evidence| evidence.playing || evidence.start_window);
    host_is_live && (pass_kind == CapturePassKind::Realtime || !pass_kind_enabled())
}

/// Clears the alignment candidates of a stream.
fn clear_alignment_tracker(geometry: &StreamGeometry) {
    geometry
        .alignment_candidate_count
        .store(0, Ordering::Release);
    geometry
        .alignment_candidate_overflow
        .store(false, Ordering::Release);
    geometry
        .alignment_candidate_revision
        .store(0, Ordering::Release);
    geometry
        .alignment_candidate_first_raw
        .store(NO_POSITION, Ordering::Release);
    for index in 0..hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES {
        geometry.alignment_candidate_zero[index].store(0, Ordering::Release);
        geometry.alignment_candidate_take[index].store(0, Ordering::Release);
        geometry.alignment_candidate_support_blocks[index].store(0, Ordering::Release);
        geometry.alignment_candidate_support_frames[index].store(0, Ordering::Release);
        geometry.alignment_candidate_first_before[index].store(0, Ordering::Release);
        geometry.alignment_candidate_last_end[index].store(0, Ordering::Release);
    }
}

/// Clears the alignment readings of a stream (at feed end and on reset).
fn clear_alignment_diagnostics(geometry: &StreamGeometry) {
    geometry
        .alignment_index_ready
        .store(false, Ordering::Release);
    geometry.alignment_lookup_blocks.store(0, Ordering::Release);
    geometry.alignment_window_hits.store(0, Ordering::Release);
    geometry
        .alignment_candidate_blocks
        .store(0, Ordering::Release);
    geometry
        .alignment_ambiguous_blocks
        .store(0, Ordering::Release);
    geometry
        .alignment_max_candidates
        .store(0, Ordering::Release);
    geometry
        .alignment_evidence_frames
        .store(0, Ordering::Release);
    geometry
        .alignment_locked_zero
        .store(NO_POSITION, Ordering::Release);
    geometry
        .alignment_lock_latency_frames
        .store(0, Ordering::Release);
    geometry
        .alignment_contradictions
        .store(0, Ordering::Release);
    geometry
        .anchor_position_suppressed
        .store(0, Ordering::Release);
}

/// A feed stream ended: anchor, candidates and readings are void.
fn clear_alignment_feed_state(geometry: &StreamGeometry) {
    geometry.anchor_source.store(0, Ordering::Release);
    geometry.anchor_feed_end.store(0, Ordering::Release);
    geometry.anchor_revision.store(0, Ordering::Release);
    geometry
        .anchor_first_raw
        .store(NO_POSITION, Ordering::Release);
    geometry.anchor_project_zero.store(0, Ordering::Release);
    geometry.anchor_take.store(0, Ordering::Release);
    clear_alignment_tracker(geometry);
    clear_alignment_diagnostics(geometry);
}

/// Reads the alignment tracker from the stream's atomics.
fn load_alignment_tracker(
    geometry: &StreamGeometry,
) -> hifishifter_capture::alignment_tracker::AlignmentTracker {
    use hifishifter_capture::alignment_tracker::{
        AlignmentCandidate, AlignmentTracker, MAX_ALIGNMENT_CANDIDATES,
    };
    let count = (geometry.alignment_candidate_count.load(Ordering::Acquire) as usize)
        .min(MAX_ALIGNMENT_CANDIDATES);
    let mut candidates = [AlignmentCandidate::default(); MAX_ALIGNMENT_CANDIDATES];
    for (index, candidate) in candidates.iter_mut().take(count).enumerate() {
        *candidate = AlignmentCandidate {
            zero: geometry.alignment_candidate_zero[index].load(Ordering::Acquire),
            take: geometry.alignment_candidate_take[index].load(Ordering::Acquire),
            support_blocks: geometry.alignment_candidate_support_blocks[index]
                .load(Ordering::Acquire),
            support_frames: geometry.alignment_candidate_support_frames[index]
                .load(Ordering::Acquire),
            first_before: geometry.alignment_candidate_first_before[index].load(Ordering::Acquire),
            last_end: geometry.alignment_candidate_last_end[index].load(Ordering::Acquire),
        };
    }
    AlignmentTracker::from_snapshot(
        &candidates[..count],
        geometry
            .alignment_candidate_overflow
            .load(Ordering::Acquire),
        geometry
            .alignment_candidate_revision
            .load(Ordering::Acquire),
        geometry
            .alignment_candidate_first_raw
            .load(Ordering::Acquire),
    )
}

/// Writes the alignment tracker back to the stream's atomics.
fn store_alignment_tracker(
    geometry: &StreamGeometry,
    tracker: &hifishifter_capture::alignment_tracker::AlignmentTracker,
) {
    let mut count = 0usize;
    for candidate in tracker.candidates().iter().flatten() {
        if count >= hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES {
            break;
        }
        geometry.alignment_candidate_zero[count].store(candidate.zero, Ordering::Release);
        geometry.alignment_candidate_take[count].store(candidate.take, Ordering::Release);
        geometry.alignment_candidate_support_blocks[count]
            .store(candidate.support_blocks, Ordering::Release);
        geometry.alignment_candidate_support_frames[count]
            .store(candidate.support_frames, Ordering::Release);
        geometry.alignment_candidate_first_before[count]
            .store(candidate.first_before, Ordering::Release);
        geometry.alignment_candidate_last_end[count].store(candidate.last_end, Ordering::Release);
        count += 1;
    }
    geometry
        .alignment_candidate_count
        .store(count as u8, Ordering::Release);
    geometry
        .alignment_candidate_overflow
        .store(tracker.overflowed(), Ordering::Release);
    geometry
        .alignment_candidate_revision
        .store(tracker.revision(), Ordering::Release);
    geometry
        .alignment_candidate_first_raw
        .store(tracker.first_raw(), Ordering::Release);
}

/// HostClock domain -> diagnostic time-base code.
fn timebase_of(domain: ClockDomain) -> TimebaseKind {
    match domain {
        ClockDomain::Unknown => TimebaseKind::Unknown,
        ClockDomain::Project => TimebaseKind::ProjectAbsolute,
        ClockDomain::PendingAbsolute => TimebaseKind::Unknown,
        ClockDomain::Event {
            raw_domain: super::host_clock::RawDomain::Absolute,
            ..
        } => TimebaseKind::EventAbsolute,
        ClockDomain::Event {
            raw_domain: super::host_clock::RawDomain::Relative,
            ..
        } => TimebaseKind::EventRelative,
    }
}

/// Takes the slice of the host buffer that belongs to a loop-split part.
pub(super) fn slice_plane<'a>(plane: Option<&'a [f32]>, part: &SubBlock) -> Option<&'a [f32]> {
    plane.and_then(|samples| {
        let end = part.input_offset.checked_add(part.frames)?;
        samples.get(part.input_offset..end)
    })
}

/// Merges the capture verdicts of the two loop-split parts: `Capturing` if either really wrote.
pub(super) fn combine_capture_outcomes(
    first: CaptureBlockOutcome,
    second: CaptureBlockOutcome,
) -> CaptureBlockOutcome {
    if first == CaptureBlockOutcome::Capturing || second == CaptureBlockOutcome::Capturing {
        return CaptureBlockOutcome::Capturing;
    }
    if first != CaptureBlockOutcome::Idle {
        first
    } else {
        second
    }
}
