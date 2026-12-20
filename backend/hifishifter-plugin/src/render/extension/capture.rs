//! Capture path: render input, preparation jobs, output arbitration and readings.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/capture.md
use super::*;
use hifishifter_plugin_core::sync;

/// Merge window of `[click]` readings that cannot be attributed (5 s; the strongest one is
/// kept, so the position is not lost).
const CLICK_READOUT_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

/// Merge window of attributable `[click]` evidence (1 s: shorter keeps more positions).
const CLICK_BLAME_WINDOW: std::time::Duration = std::time::Duration::from_secs(1);

/// A bucket is flushed after this much quiet (the last click of a render must not vanish
/// with the session before its window ends).
const CLICK_READOUT_QUIET: std::time::Duration = std::time::Duration::from_millis(300);

/// One bucket of pending `[click]` readings: same class, same attribution verdict.
#[derive(Default)]
struct ClickBucket {
    /// Time of the first entry (the window starts here).
    since: Option<std::time::Instant>,
    /// Time of the latest entry (quiet time is measured from it).
    touched: Option<std::time::Instant>,
    /// Entries in the bucket.
    count: u32,
    /// The strongest entry: severity and reading body.
    best: Option<(f32, String)>,
}

/// Accumulator merging `[click]` readings by (class x attribution). Non-realtime threads
/// only. Merging, not rate limiting, so the position of the strongest entry survives.
#[derive(Default)]
pub(super) struct ClickReadout {
    buckets: [ClickBucket; crate::render::click::ClickClass::COUNT * 2],
}

impl ClickReadout {
    /// Records one reading (non-realtime thread).
    pub(super) fn push(
        &mut self,
        report: crate::render::click::ClickReport,
        now: std::time::Instant,
    ) {
        let index = report.class.index() * 2 + usize::from(report.blamed);
        let Some(bucket) = self.buckets.get_mut(index) else {
            return;
        };
        bucket.count = bucket.count.saturating_add(1);
        if bucket.since.is_none() {
            bucket.since = Some(now);
        }
        bucket.touched = Some(now);
        // Keep the stronger one (larger severity, see `ClickReport`).
        if bucket
            .best
            .as_ref()
            .is_none_or(|(severity, _)| report.severity >= *severity)
        {
            bucket.best = Some((report.severity, report.body));
        }
    }

    /// Takes the due buckets, one line each: a single entry prints as before, several get
    /// `xN in T` and `worst:` before the body.
    pub(super) fn flush_due(&mut self, now: std::time::Instant) -> Vec<(log::Level, String)> {
        let mut out = Vec::new();
        for (index, bucket) in self.buckets.iter_mut().enumerate() {
            let (Some(since), Some(touched)) = (bucket.since, bucket.touched) else {
                continue;
            };
            let blamed = index % 2 == 1;
            let window = if blamed {
                CLICK_BLAME_WINDOW
            } else {
                CLICK_READOUT_WINDOW
            };
            let aged = now.duration_since(since) >= window;
            let quiet = now.duration_since(touched) >= CLICK_READOUT_QUIET;
            if !aged && !quiet {
                continue;
            }
            let Some((_, body)) = bucket.best.take() else {
                *bucket = ClickBucket::default();
                continue;
            };
            let class = crate::render::click::ClickClass::ALL
                .get(index / 2)
                .copied()
                .unwrap_or(crate::render::click::ClickClass::Envelope);
            let line = if bucket.count <= 1 {
                format!("[click] {} {body}", class.as_str())
            } else {
                format!(
                    "[click] {} x{} in {:.1}s worst: {body}",
                    class.as_str(),
                    bucket.count,
                    now.duration_since(since).as_secs_f32(),
                )
            };
            let level = if blamed {
                log::Level::Warn
            } else {
                log::Level::Debug
            };
            out.push((level, line));
            *bucket = ClickBucket::default();
        }
        out
    }
}

/// Interval at which `[capture] ctx` repeats when its shape is unchanged (its dedup key
/// excludes the position, which the user wants to see).
const CONTEXT_SUMMARY_MS: std::time::Duration = std::time::Duration::from_secs(10);

/// Version key of the Capture render input: `(material generation, edit generation, with curves)`;
/// shared by the version gate, the offline readiness reading and the idle pre-check.
fn capture_render_version(revision: u64, edit: u64, with_curves: bool) -> u64 {
    revision ^ (edit << 32) ^ if with_curves { 0 } else { 1 << 63 }
}

impl ExtensionOwner {
    /// Capture render input shared by playback and export: `(material generation, edit generation,
    /// with curves, input)`; the session's timeline is preferred. `require_curves`: offline
    /// abandons while the session loads, realtime publishes (a later recompute is forced).
    pub(crate) fn capture_render_input(
        &self,
        require_curves: bool,
    ) -> Result<Option<(u64, u64, bool, super::input::RenderInput)>, String> {
        if !self.capture.has_material() {
            return Err("no Capture material".into());
        }
        let revision = self.capture.revision();
        if require_curves && self.capture_session_pending() {
            return Ok(None);
        }
        let session = self
            .capture_session
            .get()
            .and_then(|session| session.as_ref().ok())
            .filter(|session| session.is_loaded())
            .cloned();
        let (mut timeline, edit, with_curves) = match &session {
            // Use the publish generation, not the edit generation: some commands change curves
            // without marking dirty (`convert_mix_param`).
            Some(session) => (
                session.render_timeline()?,
                session.timeline_revision(),
                true,
            ),
            // Session not loaded yet: fall back to the capture store's geometry, and carry that
            // fact in the version (the `with_curves` bit).
            None => (self.capture.session_timeline().0, 0, false),
        };
        if require_curves && !with_curves {
            log::debug!(
                "[capture] offline render requested curves but no editor session is loaded; deferring"
            );
            return Ok(None);
        }
        // Content identity follows the PCM: the content hash goes into the clip fingerprint.
        let fingerprints = self.capture.content_fingerprints();
        for clip in &mut timeline.clips {
            if let Some(content_id) = clip.content_id().as_deref() {
                if let Some(stamp) = fingerprints.get(content_id) {
                    clip.set_source_file_fingerprint(Some(*stamp));
                }
            }
        }
        // Only negative project time (`start_sec < 0`, pre-roll) is trimmed; clips keep their own
        // start (do not clamp non-zero starts to 0).
        let trimmed = hifishifter_capture::timeline::clamp_timeline_to_project(&mut timeline);
        if trimmed > 0 {
            log::warn!(
                "[capture] trimmed {trimmed} clip(s) that started before project time 0; every remaining clip keeps its own start"
            );
        }
        let input = super::input::RenderInput {
            regions: crate::capture::ara_regions(self.capture.regions_for_timeline(&timeline)),
            sources: self.capture.material_sources(),
            timeline: Some(timeline),
            project_sample_rate: Some(self.setup_sample_rate()).filter(|rate| *rate > 0.0),
            // Empty: Capture's curves live in the timeline (the parameter authority), so
            // `mix_interleaved` takes the direct-timeline branch (see `render/input.rs`).
            clip_parameters: std::collections::BTreeMap::new(),
            window: None,
            gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
        };
        Ok(Some((revision, edit, with_curves, input)))
    }

    /// The session exists but is not loaded yet. Unlike "no session" (no curves to read), this
    /// round must be abandoned so a curve-less result is not baked into the product.
    pub(crate) fn capture_session_pending(&self) -> bool {
        match self.capture_session.get() {
            Some(Ok(session)) => !session.is_loaded(),
            // Session creation failed: terminal, not "still loading"; take the "no session" branch.
            Some(Err(_)) | None => false,
        }
    }

    pub fn capture_prepare_job(
        &self,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        let require_curves = self.capture_prepare_wants_curves();
        if require_curves {
            if let Some(session) = self.capture_session_if_initialized() {
                session.request_reload();
            }
        }
        self.capture_prepare_job_inner(cancel, require_curves)
    }

    /// Whether this realtime preparation must carry the user curves (also after offline blocks);
    /// shared with the idle pre-check (`capture_render_up_to_date`).
    pub(crate) fn capture_prepare_wants_curves(&self) -> bool {
        self.offline_pass_active()
            || self.processing_pass.is_preview()
            || self.setup_process_mode() == 2
    }

    /// Offline preparation: requires the result to carry the user curves (see
    /// `capture_render_input`).
    pub(crate) fn capture_prepare_job_offline(
        &self,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        self.capture_prepare_job_inner(cancel, true)
    }

    /// Whether offline rendering holds a complete snapshot for the current version.
    pub(crate) fn capture_offline_ready(&self) -> Result<bool, String> {
        if !self.capture.has_material() {
            return Ok(true);
        }
        let Some((revision, edit, with_curves, _)) = self.capture_render_input(true)? else {
            return Ok(false);
        };
        if !with_curves {
            return Ok(false);
        }
        Ok(self.capture_prepared.load(Ordering::Acquire)
            == capture_render_version(revision, edit, with_curves)
            && self.snapshots.iter().all(|snapshot| snapshot.is_ready()))
    }

    /// Whether this round is doomed to idle (the published snapshot already matches the current
    /// version; see [`capture_render_version`]). Conservative: it may only miss, never misjudge.
    pub(crate) fn capture_render_up_to_date(&self, require_curves: bool) -> bool {
        if !self.capture.has_material() {
            return true;
        }
        if require_curves && self.capture_session_pending() {
            // Session still loading: this round must wait (offline has one chance); not idle.
            return false;
        }
        // Do not build the full input: the version key needs only three readings, and building
        // the whole `RenderInput` for it would be a wasted copy on every idle pre-check.
        let session = self
            .capture_session
            .get()
            .and_then(|session| session.as_ref().ok())
            .filter(|session| session.is_loaded());
        let (edit, with_curves) = match session {
            Some(session) => {
                // An empty timeline returns before the version gate and never advances
                // `capture_prepared`; count that branch or such a session is never "idle".
                if session
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline)
                    .clips
                    .is_empty()
                {
                    return true;
                }
                (session.timeline_revision(), true)
            }
            None => (0, false),
        };
        let revision = self.capture.revision();
        self.capture_prepared.load(Ordering::Acquire)
            == capture_render_version(revision, edit, with_curves)
            && self.snapshots.iter().all(|snapshot| snapshot.is_ready())
    }

    fn capture_prepare_job_inner(
        &self,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        require_curves: bool,
    ) -> Result<(), String> {
        if !self.capture.has_material() {
            return Ok(());
        }
        // Fallback (idempotent): sessions restored from component state do not go through
        // `request_capture_reload`.
        self.sync_raw_tape();
        let Some((revision, edit, with_curves, input)) =
            self.capture_render_input(require_curves)?
        else {
            // Session loading: do not publish this time (see `capture_session_pending`); return
            // Ok so the caller keeps waiting.
            log::debug!("[capture] the editor session is still loading; the snapshot is deferred");
            return Ok(());
        };
        // T-S1-6: before publishing, turn "how many holes in the material" into a readable number.
        self.note_tape_coverage(&input);
        // Version gate (UI timer and commands both drive this): includes the edit generation and
        // whether the timeline carries curves.
        let version = capture_render_version(revision, edit, with_curves);
        if self.capture_prepared.load(Ordering::Acquire) == version
            && self.snapshots.iter().all(|snapshot| snapshot.is_ready())
        {
            return Ok(());
        }
        if input
            .timeline
            .as_ref()
            .is_none_or(|timeline| timeline.clips.is_empty())
        {
            return Ok(());
        }
        for publisher in &self.snapshots {
            publisher.collect_retired();
        }
        // Log what this render was fed, once per version change (never on the audio thread).
        if let Some(timeline) = input.timeline.as_ref() {
            let clips = timeline
                .clips
                .iter()
                .take(8)
                .map(|clip| {
                    format!(
                        "{{start={:.3}, source_start={:.3}, length={:.3}}}",
                        clip.start_sec,
                        clip.source_start_sec(),
                        clip.length_sec
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            log::info!(
                "[capture] render input: clips=[{clips}], project_sec={:.3}, rate={}",
                timeline.project_sec,
                self.setup_sample_rate(),
            );
        }
        let render_started = std::time::Instant::now();
        // Nothing renderable (clips exist but none falls into the render window): publish
        // nothing (an empty snapshot would make the result vanish), leave the version, retry.
        let snapshots = match input.render(cancel)? {
            crate::render::input::RenderOutcome::Snapshots(snapshots) => snapshots,
            crate::render::input::RenderOutcome::Nothing => {
                log::debug!("[capture] this round has no renderable clip; nothing is published");
                return Ok(());
            }
            crate::render::input::RenderOutcome::Silence => {
                log::debug!("[capture] timeline has no audio content; silence is expected");
                return Ok(());
            }
        };
        let render_ms = render_started.elapsed().as_millis() as u64;
        if self.is_closed() {
            return Ok(());
        }
        if !self
            .snapshots
            .iter()
            .zip(&snapshots)
            .all(|(publisher, snapshot)| publisher.has_capacity(snapshot))
        {
            return Err("retired snapshot budget exhausted".into());
        }
        for (publisher, snapshot) in self.snapshots.iter().zip(snapshots) {
            publisher
                .publish_shared(snapshot)
                .map_err(|e| format!("snapshot publish failed: {e:?}"))?;
        }
        self.capture_prepared.store(version, Ordering::Release);
        // The audio thread chooses processed result or raw tape by this take (`processed_ready`).
        self.capture_ready_revision
            .store(revision, Ordering::Release);
        log::warn!("[capture] prepared material revision {revision} edit {edit} in {render_ms} ms");
        Ok(())
    }

    /// Records the frames this render input did not capture (diagnostics thread reads): hole
    /// count and total frames, not per-source details.
    pub(super) fn note_tape_coverage(&self, input: &super::input::RenderInput) {
        let mut holes = 0_u64;
        let mut hole_frames = 0_u64;
        let mut covered_sources = 0_u64;
        for pcm in input.sources.values() {
            if pcm.covered.is_empty() {
                continue;
            }
            covered_sources += 1;
            let total = pcm.planes.first().map_or(0, Vec::len) as i64;
            let covered: i64 = pcm
                .covered
                .iter()
                .map(|range| (range.end - range.start) as i64)
                .sum();
            let gap = total.saturating_sub(covered);
            if gap <= 0 {
                continue;
            }
            hole_frames = hole_frames.saturating_add(gap as u64);
            // Each gap between segments counts as a hole, plus a missing head and a missing tail.
            holes = holes.saturating_add((pcm.covered.len() as u64).saturating_sub(1));
            if pcm.covered.first().is_some_and(|range| range.start > 0) {
                holes = holes.saturating_add(1);
            }
            if pcm
                .covered
                .last()
                .is_some_and(|range| (range.end as i64) < total)
            {
                holes = holes.saturating_add(1);
            }
        }
        self.tape_holes.store(holes, Ordering::Relaxed);
        self.tape_hole_frames.store(hole_frames, Ordering::Relaxed);
        if covered_sources == 0 {
            return;
        }
        let line = format!(
            "[capture] tape coverage: sources={covered_sources} holes={holes} \
             hole_frames={hole_frames}"
        );
        let mut last = self.last_tape_diag.lock_or_recover();
        if last.as_deref() != Some(line.as_str()) {
            *last = Some(line.clone());
            log::info!("{line}");
        }
    }

    /// How this block outputs on the Capture path. Lock-free, no allocation (audio thread).
    pub(crate) fn capture_output(&self) -> CaptureOutput {
        self.capture_output_with(None)
    }

    /// Same as [`Self::capture_output`] with this block's evidence, judged by capture generation: a
    /// late block of an old generation must not decide for the current one.
    pub(crate) fn capture_output_with(&self, evidence: Option<BlockEvidence>) -> CaptureOutput {
        // ARA instances never take this path (their material is authorized per region); this
        // must precede arming.
        if self.is_bound() || self.bound_once.load(Ordering::Acquire) {
            return CaptureOutput::Untouched;
        }
        if !self.capture.is_armed() {
            // Unarmed: keep the existing "play the result when there is material" contract.
            if !self.capture.has_material() {
                return CaptureOutput::PassThrough;
            }
            return self.capture_candidate_output(evidence);
        }

        // The armed path has no "read an old take" branch: the authority is the transport
        // generation, and every block of this pass only listens to the input.
        let generation = self.transport_generation.load(Ordering::Acquire);
        let Some(evidence) = evidence else {
            // Legacy entry without block evidence (capture_output / diagnostics): listen to input.
            return CaptureOutput::Recording;
        };
        if evidence.transport_generation != generation {
            // Late block of an old generation: must not decide for this pass or read an old take.
            return if evidence.transport_active {
                CaptureOutput::Recording
            } else {
                CaptureOutput::PassThrough
            };
        }
        // A block of this pass: whatever kPlaying/phase/written state, the output is this pass's
        // input.
        CaptureOutput::Recording
    }

    /// The material rung currently playable (Processed / Raw / PendingSynthesis). Unarmed callers
    /// only: the armed path must listen to this pass's input.
    fn capture_candidate_output(&self, evidence: Option<BlockEvidence>) -> CaptureOutput {
        debug_assert!(
            !self.capture.is_armed(),
            "capture_candidate_output must not be used while armed"
        );
        let candidate = if self.processed_ready() {
            CaptureOutput::Processed
        } else if self.raw_tape_ready() {
            self.render_wanted.store(true, Ordering::Release);
            CaptureOutput::Raw
        } else {
            self.render_wanted.store(true, Ordering::Release);
            CaptureOutput::PendingSynthesis
        };
        self.latch_rung(candidate, evidence)
    }

    /// Drops the content source latched for this pass (after a take switch / clear): a latched
    /// rung would otherwise point at other material.
    pub(crate) fn clear_rung_latch(&self) {
        self.rung_locked.store(0, Ordering::Release);
        self.rung_pass.store(0, Ordering::Release);
        self.rung_capture_epoch.store(0, Ordering::Release);
        self.rung_take_epoch.store(0, Ordering::Release);
    }

    /// Latches the candidate rung to the pass (I-2: one content source per playback); `Untouched`
    /// and `Recording` are not latched.
    pub(super) fn latch_rung(
        &self,
        candidate: CaptureOutput,
        evidence: Option<BlockEvidence>,
    ) -> CaptureOutput {
        // No block evidence (offline / prefetch / legacy test entry): no latch.
        let Some(evidence) = evidence else {
            return candidate;
        };
        if evidence.stream != ProcessStream::Realtime {
            return candidate;
        }
        // Not latched while armed: every block is this pass's input.
        if self.capture.is_armed() {
            self.rung_locked.store(0, Ordering::Release);
            return candidate;
        }
        if candidate == CaptureOutput::Recording {
            self.rung_locked.store(0, Ordering::Release);
            return candidate;
        }
        let pass = self.streams[ProcessStream::Realtime.index()]
            .pass
            .load(Ordering::Acquire);
        let capture_epoch = self.capture.capture_epoch();
        let take_epoch = self.capture.current_material_epoch();
        let locked = self.rung_locked.load(Ordering::Acquire);
        if locked != 0
            && self.rung_pass.load(Ordering::Acquire) == pass
            && self.rung_capture_epoch.load(Ordering::Acquire) == capture_epoch
            && self.rung_take_epoch.load(Ordering::Acquire) == take_epoch
        {
            // Already chosen for this pass / capture generation: reuse.
            return CaptureOutput::from_code(locked).unwrap_or(candidate);
        }
        self.rung_locked.store(candidate.code(), Ordering::Release);
        self.rung_pass.store(pass, Ordering::Release);
        self.rung_capture_epoch
            .store(capture_epoch, Ordering::Release);
        self.rung_take_epoch.store(take_epoch, Ordering::Release);
        candidate
    }

    /// Output source token: kind + snapshot content. Any change means the user hears another
    /// source.
    pub(super) fn output_token_for(&self, output: CaptureOutput) -> u64 {
        let kind = u64::from(output.code());
        let revision = match output {
            // Both publishers are keyed (the one read depends on the rate), and `Untouched` too so
            // ARA seams get de-clicked. `content`, not `generation`: re-synthesis keeps the token.
            CaptureOutput::Processed | CaptureOutput::Untouched => {
                self.snapshots[0].content() ^ self.snapshots[1].content().rotate_left(32)
            }
            CaptureOutput::Raw => self.raw_tape.content(),
            _ => 0,
        };
        kind | (revision << 8)
    }

    /// B0: records this block's layered-copy coverage reading (audio thread).
    pub(crate) fn note_layered_probe(
        &self,
        stream: ProcessStream,
        probe: crate::render::snapshot::LayeredProbe,
    ) {
        let Some(cell) = self.layered_probe.get(stream.index()) else {
            return;
        };
        cell.uncovered
            .store(probe.uncovered as u32, Ordering::Relaxed);
        cell.input_peak.store(
            probe.input_peak.unwrap_or(f32::NAN).to_bits(),
            Ordering::Relaxed,
        );
        cell.edge.store(probe.edge, Ordering::Relaxed);
        cell.valid.store(true, Ordering::Release);
    }

    /// B0: takes this block's coverage reading (audio thread; taking invalidates it).
    pub(super) fn take_layered_probe(&self, stream: ProcessStream) -> Option<(u32, f32, bool)> {
        let cell = self.layered_probe.get(stream.index())?;
        if !cell.valid.swap(false, Ordering::AcqRel) {
            return None;
        }
        Some((
            cell.uncovered.load(Ordering::Relaxed),
            f32::from_bits(cell.input_peak.load(Ordering::Relaxed)),
            cell.edge.load(Ordering::Relaxed),
        ))
    }

    /// Warms the one-time switches the audio thread reads (VST3 at construction, CLAP in
    /// `create_plugin`) to avoid a first-block allocation.
    pub fn warm_audio_caches(&self) {
        let _ = Self::click_audit_enabled();
        // The buffer-audit switch is read once on the audio thread too.
        let _ = crate::audio_stats::buffer_audit_enabled();
        // Env-backed `OnceLock` switches the block path reads: the first read allocates (env
        // string), so it must happen here and never on the audio thread.
        let _ = hifishifter_capture::transport::capture_map_mode();
        let _ = hifishifter_capture::transport::capture_anchor_mode();
        let _ = hifishifter_capture::transport::pinned_feed_enabled();
        let _ = hifishifter_capture::anchor_probe::probe_enabled();
        let _ = hifishifter_capture::anchor_probe::probe_min_score();
        let _ = pass_kind_enabled();
        let _ = render_run_enabled();
    }

    /// Whether the per-block click ledger is on (the "high" tier, off by default).
    fn click_audit_enabled() -> bool {
        hifishifter_kernel::log_policy::probes_enabled()
    }

    /// B0: measures one output block and records it (audio thread: reads the buffer, writes
    /// atomics); `max_step` (adjacent-sample difference) is the reading that matches a click.
    pub(super) fn record_click_sample(
        &self,
        stream: ProcessStream,
        kind: u8,
        seam: crate::render::click::SeamCode,
        first_of_stream: bool,
        output: &crate::audio_block::OutputBus<'_>,
        frames: usize,
    ) {
        if !Self::click_audit_enabled() {
            return;
        }
        let channels = output.channels();
        let mut max_step = 0.0_f32;
        let mut peak = 0.0_f32;
        let mut first = 0.0_f32;
        let mut last = 0.0_f32;
        let mut energy = 0.0_f64;
        let mut energy_frames = 0_u32;
        for channel in 0..channels {
            let plane = output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            let mut previous = 0.0_f32;
            for index in 0..frames {
                // SAFETY: `index < frames`.
                let value = unsafe { *plane.add(index) };
                if !value.is_finite() {
                    continue;
                }
                peak = peak.max(value.abs());
                max_step = max_step.max((value - previous).abs());
                energy += f64::from(value) * f64::from(value);
                energy_frames += 1;
                if channel == 0 {
                    if index == 0 {
                        first = value;
                    }
                    last = value;
                }
                previous = value;
            }
        }
        let (uncovered, input_peak, edge) =
            self.take_layered_probe(stream)
                .unwrap_or((0, f32::NAN, false));
        // A coverage edge is a seam too: a flip between host dry sound and the processed result
        // within the block is an audible signal change.
        let seam = if seam == crate::render::click::SeamCode::None && edge {
            crate::render::click::SeamCode::CoverageEdge
        } else {
            seam
        };
        let rms = if energy_frames == 0 {
            0.0
        } else {
            (energy / f64::from(energy_frames)).sqrt() as f32
        };
        // The position this block read, recorded by the snapshot publisher (`copy_block_at`).
        let rate = self.setup_sample_rate();
        let publisher = &self.snapshots[self.snapshot_index_for_rate(rate)];
        let pos = publisher.last_sample_position();
        let pos_sec =
            if pos == crate::render::click::NO_POSITION || !rate.is_finite() || rate <= 0.0 {
                f32::NAN
            } else {
                (pos as f64 / rate) as f32
            };
        self.click.record(crate::render::click::BlockSample {
            stream: stream.index() as u8,
            pos,
            pos_sec,
            kind,
            seam,
            fade_len: self.declick[stream.index()]
                .fade_len
                .load(Ordering::Acquire),
            frames: frames as u32,
            first,
            last,
            max_step,
            peak,
            input_peak,
            uncovered,
            rms,
            edge,
            first_of_stream,
        });
    }

    /// B0: prints new readings as `[click]` lines (non-realtime): WARN with evidence (merged within
    /// 1 s), DEBUG for readings only (5 s); both keep the strongest entry.
    pub(crate) fn log_click_report(&self) {
        let now = std::time::Instant::now();
        let reports = self.click.drain_reports();
        let mut readout = self.click_readout.lock_or_recover();
        for report in reports {
            readout.push(report, now);
        }
        for (level, line) in readout.flush_due(now) {
            if level >= log::Level::Warn {
                // Evidence is rate limited too (a systematic coverage defect would flood the
                // log); the limiter line carries the suppression count.
                hifishifter_kernel::log_limiter::emit_limited_key(
                    level,
                    "capture.click.blame",
                    format_args!("{line}"),
                );
            } else {
                log::debug!("{line}");
            }
        }
    }

    /// Logs whether reading the snapshot found content (non-realtime; driven by `prepare()`): tells
    /// "the render has a hole" from "playback could not read content".
    pub(crate) fn log_snapshot_readout(&self) {
        let misses: u64 = self
            .snapshots
            .iter()
            .map(|publisher| publisher.misses.load(Ordering::Relaxed))
            .sum();
        let past_end: u64 = self
            .snapshots
            .iter()
            .map(|publisher| publisher.past_end.load(Ordering::Relaxed))
            .sum();
        let fallback = self.bound_snapshot_fallback.load(Ordering::Relaxed);
        // Also the gate count (blocks zeroed by `apply_gate_fade_out` never read the snapshot);
        // only the Rolling tier counts.
        let gate = self.gate_cleared_rolling.load(Ordering::Relaxed);
        // Past-end reads are a defect only while the position moves (a stopped/pinned cursor
        // reads past the end necessarily); same criterion as `gate_cleared_rolling`.
        let rolling = self.transport_is_rolling();
        let past_end_alarming = rolling && past_end > 0;
        if misses == 0 && fallback == 0 && gate == 0 && !past_end_alarming {
            return;
        }
        // Edge-trigger on the shape, not the counts (all four only grow): the key is four
        // booleans, the counts stay in the line.
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Warn,
            "ara.snapshot.readout",
            (misses > 0, past_end_alarming, fallback > 0, gate > 0),
            || {
                format!(
                    "[ara] snapshot readout: misses={misses} past_end={past_end} fallback_blocks={fallback} gate_rolling={gate} rolling={rolling} (misses>0 = 没有快照; past_end>0 且 rolling = 播放头越过了已发布快照的末尾; 这两种是逐样本的 0; gate_rolling>0 = 位置在走却把整块门成了零)"
                )
            },
        );
    }

    /// Whether the transport is rolling now (the last realtime block's `last_playing`; non-realtime
    /// callers).
    pub(super) fn transport_is_rolling(&self) -> bool {
        self.streams[ProcessStream::Realtime.index()]
            .last_playing
            .load(Ordering::Acquire)
    }

    /// Logs the latest block's host context as one line (non-realtime, session actor): what the
    /// host actually delivered. Reads the per-block ring.
    pub(crate) fn log_capture_context(&self) {
        let Some(ring) = self.block_trace.get() else {
            return;
        };
        let Some((line, key)) = ring.last_context() else {
            return;
        };
        // The dedup key excludes the position (see `BlockTraceRing::last_context`); the position
        // is covered by one summary line per `CONTEXT_SUMMARY_MS`.
        let now = std::time::Instant::now();
        let mut last = self.last_ctx_diag.lock_or_recover();
        let unchanged = last.as_ref().is_some_and(|(key_before, at)| {
            key_before == &key && now.duration_since(*at) < CONTEXT_SUMMARY_MS
        });
        if unchanged {
            return;
        }
        *last = Some((key, now));
        // Debug: it answers "what shape did the host give", not "what went wrong"
        // (log_policy: High = per-callback / per-block diagnostics).
        log::debug!("{line}");
    }

    /// Summarizes the audio thread's pass readings into one line every 30 s (non-realtime thread).
    pub(crate) fn report_capture_passes(&self) {
        const INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
        let total: u64 = self
            .streams
            .iter()
            .map(|geometry| geometry.pass.load(Ordering::Acquire))
            .sum();
        if total == 0 {
            return;
        }
        {
            let mut last = self.last_pass_report.lock_or_recover();
            if let Some((seen, at)) = *last {
                if seen == total || at.elapsed() < INTERVAL {
                    return;
                }
            }
            *last = Some((total, std::time::Instant::now()));
        }
        let streams = [
            ProcessStream::Realtime,
            ProcessStream::Prefetch,
            ProcessStream::Offline,
        ]
        .into_iter()
        .filter_map(|stream| {
            let geometry = &self.streams[stream.index()];
            let pass = geometry.pass.load(Ordering::Acquire);
            if pass == 0 {
                return None;
            }
            Some(format!(
                "{}:pass={pass},reason={},raw={},local={},frames={},kind={}",
                stream.as_str(),
                PassReason::from_code(geometry.pass_reason.load(Ordering::Acquire))
                    .map_or("none", |reason| reason.as_str()),
                geometry.pass_raw.load(Ordering::Acquire),
                geometry.pass_local.load(Ordering::Acquire),
                geometry.pass_frames.load(Ordering::Acquire),
                CapturePassKind::from_code(geometry.pass_kind.load(Ordering::Acquire)).as_str(),
            ))
        })
        .collect::<Vec<_>>()
        .join(" ");
        // `speed=` (render or live monitoring) and `fed=` (total fed frames) used to be on the
        // audio-thread line and must still be reported.
        log::debug!(
            "[capture] passes total={total} [{streams}] speed={} fed={}",
            self.processing_pass
                .feed_speed()
                .map(|speed| format!("{speed:.0}x"))
                .unwrap_or_else(|| "n/a".to_owned()),
            self.processing_pass.feed_total_frames(),
        );
    }
    /// B0: logs the I-2 / I-3 readings (non-realtime, UI timer): `[capture] pass` (source switches,
    /// ideally 0) and `[capture] clock` (position continuity); deduplicated by content.
    pub(crate) fn log_capture_report(&self) {
        if self.is_bound() || self.bound_once.load(Ordering::Acquire) {
            // ARA instances skip Capture arbitration: the numbers are meaningless zeros.
            return;
        }
        if !self.capture.has_material() && !self.processing_pass.is_preview() {
            return;
        }
        let switches = self.rung_switches.load(Ordering::Acquire);
        let from = self.rung_last_from.load(Ordering::Acquire);
        let to = self.rung_last_to.load(Ordering::Acquire);
        let pass_switches = self.pass_switches.load(Ordering::Acquire);
        let output = self.capture_output();
        let prepared = self.capture_prepared.load(Ordering::Acquire);
        let ready = self.capture_ready_revision.load(Ordering::Acquire);
        // Preview pass phase / origin / cursor: whether it confirmed, where it started and where
        // it is.
        let (preview_phase, preview_origin, preview_cursor) = self.processing_pass.preview_state();
        let line = format!(
            "[capture] pass: take={} prepared={prepared} ready_revision={ready} \
             output={} switches={switches} pass_switches={pass_switches} last={}->{} \
             preview_phase={preview_phase} preview_origin={preview_origin:?} \
             preview_cursor={preview_cursor}",
            self.capture.revision(),
            output.as_str(),
            CaptureOutput::from_code(from as u8).map_or("none", |value| value.as_str()),
            CaptureOutput::from_code(to as u8).map_or("none", |value| value.as_str()),
        );
        {
            let mut last = self.last_pass_diag.lock_or_recover();
            if last.as_deref() != Some(line.as_str()) {
                *last = Some(line.clone());
                // Debug: `switches` is not a fault counter (every pass's first block switches
                // source); real fault counts are in `[capture] clock` and `[click]`.
                log::debug!("{line}");
            }
        }
        // Iterate the process streams (0=realtime/1=prefetch/2=offline); a snapshot-publisher
        // index (0/1) is not a stream index.
        for stream in [
            ProcessStream::Realtime,
            ProcessStream::Prefetch,
            ProcessStream::Offline,
        ] {
            self.log_clock_line(stream);
        }
    }

    /// Position-continuity reading of one process stream (non-realtime thread).
    fn log_clock_line(&self, stream: ProcessStream) {
        let geometry = &self.streams[stream.index()];
        let blocks = geometry.blocks.load(Ordering::Acquire);
        if blocks == 0 {
            return;
        }
        // Steady state is `delta_min == delta_max == block length` and `rewinds == 0`; any other
        // shape means position accounting missed something (a click).
        let line = format!(
            "[capture] clock: stream={} blocks={blocks} pass={} pass_reason={} counted={} frames={} \
             jumps={} last_jump={} rewinds={} pass_rewinds={} delta_min={} delta_max={} \
             resyncs={} rising={} continuous={} music={} ui_offset={} lead={} window={} feed={}",
            stream.as_str(),
            geometry.pass.load(Ordering::Acquire),
            PassReason::from_code(geometry.pass_reason.load(Ordering::Acquire))
                .map_or("none", |reason| reason.as_str()),
            geometry.counted_blocks.load(Ordering::Acquire),
            geometry.counted_frames.load(Ordering::Acquire),
            geometry.jumps.load(Ordering::Acquire),
            geometry.last_jump.load(Ordering::Acquire),
            geometry.clock_rewinds.load(Ordering::Acquire),
            // Beside `rewinds`: that one skips pass boundaries, so re-anchoring every 1.024 s
            // was invisible.
            geometry.pass_rewinds.load(Ordering::Acquire),
            geometry.clock_delta_min.load(Ordering::Acquire),
            geometry.clock_delta_max.load(Ordering::Acquire),
            geometry.position_resyncs.load(Ordering::Acquire),
            geometry.rising_edges.load(Ordering::Acquire),
            geometry.continuous_used.load(Ordering::Acquire),
            geometry.music_used.load(Ordering::Acquire),
            geometry.playhead_offset.load(Ordering::Acquire),
            if geometry.render_lead_valid.load(Ordering::Acquire) {
                geometry.render_lead.load(Ordering::Acquire).to_string()
            } else {
                "none".to_string()
            },
            geometry.pre_roll_window.load(Ordering::Acquire),
            match geometry.feed.load(Ordering::Acquire) {
                1 => "pinned",
                _ => "transport",
            },
        );
        // Readings are debug; the real alarm is a position regression (`rewinds` growing), which
        // gets a separate WARN event.
        let rewinds = geometry.clock_rewinds.load(Ordering::Acquire)
            + geometry.pass_rewinds.load(Ordering::Acquire);
        let seen = self.clock_rewinds_seen[stream.index()].swap(rewinds, Ordering::AcqRel);
        if rewinds > seen {
            log::warn!(
                "[capture] clock regression: stream={} rewinds {}->{} (delta_min={} delta_max={} pass={} feed={}) — content was replayed backwards, a click is audible there",
                stream.as_str(),
                seen,
                rewinds,
                geometry.clock_delta_min.load(Ordering::Acquire),
                geometry.clock_delta_max.load(Ordering::Acquire),
                geometry.pass.load(Ordering::Acquire),
                match geometry.feed.load(Ordering::Acquire) {
                    1 => "pinned",
                    _ => "transport",
                },
            );
        }
        let mut last = self.last_clock_diag.lock_or_recover();
        if last.as_deref() != Some(line.as_str()) {
            *last = Some(line.clone());
            log::debug!("{line}");
        }
    }
}

#[cfg(test)]
mod tests;
