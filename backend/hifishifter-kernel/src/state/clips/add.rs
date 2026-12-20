//! Clip creation: add, import audio item, replace sources, select.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

use crate::audio_utils::try_read_wav_info;
use crate::models::PitchRange;
use crate::state::model::*;
use crate::state::ClipPolicy;
use std::collections::HashSet;
use std::path::Path;

impl TimelineState {
    /// Adds a clip (blank / referencing existing media). Does **not** decide the import
    /// channel policy (it runs under the lock; smart mode decodes audio): callers compute it
    /// outside the lock with `crate::channel_policy::precompute_decision`, then call
    /// [`Self::apply_channel_decision_to_clip`] inside.
    pub fn add_clip(
        &mut self,
        track_id: Option<String>,
        name: Option<String>,
        start_sec: Option<f64>,
        length_sec: Option<f64>,
        source_path: Option<String>,
        policy: ClipPolicy,
    ) -> String {
        let track_id = track_id
            .or_else(|| self.selected_track_id.clone())
            .or_else(|| self.tracks.first().map(|t| t.id.clone()))
            .unwrap_or_else(|| self.add_track(Some("Main".to_string()), None, None));

        if !self.tracks.iter().any(|t| t.id == track_id) {
            // Create missing track.
            self.tracks.push(Track {
                id: track_id.clone(),
                name: "Track".to_string(),
                parent_id: None,
                order: self.next_track_order,
                muted: false,
                solo: false,
                volume: 1.0,

                compose_enabled: false,
                pitch_analysis_algo: PitchAnalysisAlgo::default(),
                color: track_palette_color(self.tracks.len()),
            });
            // Keep "Vec order == display order" (the new track goes last).
            self.normalize_track_vec();
        }

        // If this is a new clip referencing an existing audio source, inherit cached metadata
        // (duration + waveform preview) from any existing clip that already has it.
        let inherited = source_path.as_deref().and_then(|sp| {
            self.clips
                .iter()
                .find(|c| c.source_path.as_deref() == Some(sp) && c.waveform_preview.is_some())
                .map(|c| {
                    (
                        c.duration_sec,
                        c.duration_frames,
                        c.source_sample_rate,
                        c.waveform_preview.clone(),
                        c.pitch_range.clone(),
                        c.source_channels,
                    )
                })
        });

        let id = new_id("clip");
        let ss = start_sec.unwrap_or(self.playhead_sec).max(0.0);
        let ls = length_sec.unwrap_or(4.0).max(0.01);
        self.ensure_project_end_sec(ss + ls);

        // If no inherited metadata (duration / waveform) is available for this
        // source_path, try to read basic audio info and a preview from the file
        // so newly created clips (e.g. pasted ones) display waveforms.
        let mut computed_duration_sec = inherited.as_ref().and_then(|v| v.0);
        let mut computed_duration_frames = inherited.as_ref().and_then(|v| v.1);
        let mut computed_source_sr = inherited.as_ref().and_then(|v| v.2);
        let mut computed_waveform = inherited.as_ref().and_then(|v| v.3.clone());
        let mut computed_source_channels: Option<u16> = inherited.as_ref().and_then(|v| v.5);
        let mut computed_mtime: Option<u64> = None;
        let mut computed_size: Option<u64> = None;
        let mut computed_fp: Option<u64> = None;

        if computed_waveform.is_none() {
            if let Some(sp) = source_path.as_deref() {
                let p = std::path::Path::new(sp);
                if p.exists() {
                    // Record file metadata + content fingerprint to detect external edits.
                    if let Ok(meta) = std::fs::metadata(p) {
                        computed_size = Some(meta.len());
                        computed_mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs());
                    }
                    computed_fp = crate::audio_utils::compute_file_fingerprint(p);
                    // Video files get only an O(1) header probe (a full decode for the preview
                    // would block big imports and be overwritten later); the frontend requests
                    // waveform peaks on demand.
                    let info = if crate::media::is_video_extension(p) {
                        crate::audio_utils::try_read_audio_header_only(p)
                    } else {
                        crate::audio_utils::try_read_wav_info(p, 4096)
                    };
                    if let Some(info) = info {
                        computed_duration_sec = Some(info.duration_sec);
                        computed_duration_frames = Some(info.total_frames);
                        computed_source_sr = Some(info.sample_rate);
                        computed_waveform = Some(info.waveform_preview);
                        computed_source_channels = if info.channels > 0 {
                            Some(info.channels)
                        } else {
                            None
                        };
                    }
                }
            }
        }

        let clip = Clip {
            loop_period_sec: None,
            takes: vec![],
            active_take_id: None,
            id: id.clone(),
            group_id: None,
            track_id: track_id.clone(),
            name: name.unwrap_or_else(|| "Clip".to_string()),
            start_sec: ss,
            length_sec: ls,
            color: default_clip_color(),
            source_path,
            source_path_relative: None,
            duration_sec: computed_duration_sec,
            duration_frames: computed_duration_frames,
            source_sample_rate: computed_source_sr,
            source_file_mtime: computed_mtime,
            source_file_size: computed_size,
            source_file_fingerprint: computed_fp,
            content_id: None,
            content_identity: None,
            waveform_preview: computed_waveform,
            pitch_range: inherited
                .as_ref()
                .and_then(|v| v.4.clone())
                .or(Some(PitchRange {
                    min: -24.0,
                    max: 24.0,
                })),
            gain: 1.0,
            clip_gain: 1.0,
            muted: false,
            source_start_sec: 0.0,
            source_end_sec: computed_duration_sec.unwrap_or(ls),
            playback_rate: 1.0,
            clip_playback_rate: 1.0,
            reversed: false,
            channel_mode: 0,
            source_channels: computed_source_channels,
            // New clips follow the "loop new audio blocks" setting on every creation path.
            loop_enabled: policy.loop_new_clips,
            snap_offset_sec: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            fade_in_shape: 1.0,
            fade_out_shape: 1.0,
            fade_in_dir: 0.0,
            fade_out_dir: 0.0,
            fade_in_s: 0.0,
            fade_out_s: 0.0,
            fade_in_curve: String::new(),
            fade_out_curve: String::new(),
            auto_fade_in_sec: 0.0,
            auto_fade_out_sec: 0.0,
            extra_curves: None,
            extra_params: None,
            formant_morph: None,
            midi_note_data: None,
            midi_fill_gaps: false,
            midi_take: None,
        };
        self.clips.push(clip);
        // Always populate file metadata (also when the waveform was inherited without metadata).
        if let Some(last) = self.clips.last_mut() {
            last.sync_take_from_flat();
            Self::populate_clip_file_metadata(last);
        }
        self.selected_clip_id = Some(id.clone());
        self.playhead_sec = ss;
        id
    }

    pub fn select_clip(&mut self, clip_id: Option<String>) {
        match clip_id {
            None => self.selected_clip_id = None,
            Some(id) => {
                if let Some(track_id) = self
                    .clips
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.track_id.clone())
                {
                    self.selected_clip_id = Some(id);
                    self.selected_track_id = Some(track_id);
                }
            }
        }
    }

    /// Imports a media file as a new clip. `channel_decision` is precomputed by the caller
    /// **outside the lock** (see `crate::channel_policy::precompute_decision`); never decode
    /// audio here. `ChannelResolution::NOOP` writes nothing. `display_name` is the clip's
    /// **display name** (`None` falls back to the disk file name): drag-drop imports use
    /// `import_<uuid>.wav` on disk but users should see `01.wav`.
    pub fn import_audio_item(
        &mut self,
        audio_path: &str,
        track_id: Option<String>,
        start_sec: Option<f64>,
        channel_decision: crate::channel_policy::ChannelResolution,
        display_name: Option<&str>,
        policy: ClipPolicy,
    ) -> String {
        let name = display_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                Path::new(audio_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Audio")
                    .to_string()
            });

        let mut duration_sec: Option<f64> = None;
        let mut duration_frames: Option<u64> = None;
        let mut source_sample_rate: Option<u32> = None;
        let mut waveform_preview: Option<Vec<f32>> = None;

        // Video imports get an O(1) header probe only (no full decode on the import thread);
        // the frontend requests waveform peaks on demand.
        let is_video_source = crate::media::is_video_extension(Path::new(audio_path));
        let import_info = if is_video_source {
            crate::audio_utils::try_read_audio_header_only(Path::new(audio_path))
        } else {
            crate::audio_utils::try_read_wav_info(Path::new(audio_path), 4096)
        };

        match import_info {
            Some(info) => {
                if crate::log_policy::probes_enabled() {
                    let mut max_amp = 0.0f32;
                    for &v in info.waveform_preview.iter() {
                        if v.is_finite() {
                            max_amp = max_amp.max(v.abs());
                        }
                    }
                    let head: Vec<String> = info
                        .waveform_preview
                        .iter()
                        .take(8)
                        .map(|v| format!("{:.4}", v))
                        .collect();
                    log::warn!(
                        "import_audio_item: audio_info ok: total_frames={}, sample_rate={}, duration_sec={:.6}, preview_len={}, preview_max={:.4}, preview_head=[{}]",
                        info.total_frames,
                        info.sample_rate,
                        info.duration_sec,
                        info.waveform_preview.len(),
                        max_amp,
                        head.join(", ")
                    );
                }
                duration_sec = Some(info.duration_sec);
                duration_frames = Some(info.total_frames);
                source_sample_rate = Some(info.sample_rate);
                waveform_preview = Some(info.waveform_preview);
            }
            None => {
                if crate::log_policy::probes_enabled() {
                    let exists = Path::new(audio_path).exists();
                    log::error!(
                        "import_audio_item: audio_info FAILED: path_exists={} path={}",
                        exists,
                        audio_path
                    );
                }
            }
        }

        // Compute length_sec from exact frames (seconds directly, independent of BPM).
        let computed_length_sec =
            if let (Some(frames), Some(sr)) = (duration_frames, source_sample_rate) {
                frames as f64 / sr as f64
            } else {
                duration_sec.unwrap_or(4.0)
            };

        let clip_id = self.add_clip(
            track_id,
            Some(name),
            start_sec,
            Some(computed_length_sec),
            Some(audio_path.to_string()),
            policy,
        );

        // DEBUG: print key parameters of the imported clip.
        if crate::log_policy::probes_enabled() {
            log::warn!(
                "import_audio_item: clip created: clip_id={}, duration_frames={:?}, sample_rate={:?}, computed_length_sec={:.6}",
                &clip_id[..8.min(clip_id.len())],
                duration_frames,
                source_sample_rate,
                computed_length_sec
            );
        }

        if let Some(c) = self.clips.iter_mut().find(|c| c.id == clip_id) {
            c.duration_sec = duration_sec;
            c.duration_frames = duration_frames;
            c.source_sample_rate = source_sample_rate;
            c.waveform_preview = waveform_preview;
            // File metadata + fingerprint were filled by add_clip -> populate_clip_file_metadata;
            // only audio info like waveform_preview must be persisted here. Projection fields
            // are overwritten directly, so write them back to the take or its old metadata
            // flows back on the next normalize/sync (e.g. video header-only probe vs the full
            // decode inside add_clip).
            c.sync_take_from_flat();
            // Import channel policy (decided outside the lock): fold "fake stereo" to mono and
            // record the decision (unreadable ones are marked for retry by the background scan).
            // `apply_resolution` is free and never decodes under the lock.
            if let Some(take) = c.takes.first_mut() {
                if crate::channel_policy::apply_resolution(take, channel_decision).mode_changed {
                    let take = take.clone();
                    take.apply_to_clip(c);
                }
            }
        }
        clip_id
    }

    /// Replaces the target clip's source media with a new file. Only the **active take's**
    /// media is replaced (written on the projection, then synced back); inactive takes keep
    /// their old sources, matching the "compare different material across takes" use.
    /// Replacing all takes is destructive and would need its own command.
    pub fn replace_clip_sources(
        &mut self,
        clip_ids: &[String],
        new_source_path: &str,
        replace_same_source: bool,
    ) -> usize {
        if clip_ids.is_empty() || new_source_path.trim().is_empty() {
            return 0;
        }

        let target_id_set: HashSet<&str> = clip_ids.iter().map(|id| id.as_str()).collect();
        let mut old_source_set: HashSet<String> = HashSet::new();
        for clip in &self.clips {
            if target_id_set.contains(clip.id.as_str()) {
                if let Some(path) = clip.source_path.as_ref() {
                    old_source_set.insert(path.clone());
                }
            }
        }

        // Header info of the target file. WAV goes through hound (waveform preview too);
        // `try_read_wav_info` only knows WAV and returns all None otherwise (the clip would
        // lose its duration and render with a 4 s fallback), so add an O(1) container probe,
        // same as the import path.
        let wav_info = try_read_wav_info(Path::new(new_source_path), 4096);
        let container_header = if wav_info.is_some() {
            None
        } else {
            crate::audio_utils::try_read_audio_header_only(Path::new(new_source_path))
        };
        let duration_sec = wav_info
            .as_ref()
            .map(|v| v.duration_sec)
            .or_else(|| container_header.as_ref().map(|v| v.duration_sec));
        let duration_frames = wav_info
            .as_ref()
            .map(|v| v.total_frames)
            .or_else(|| container_header.as_ref().map(|v| v.total_frames));
        let source_sample_rate = wav_info
            .as_ref()
            .map(|v| v.sample_rate)
            .or_else(|| container_header.as_ref().map(|v| v.sample_rate));
        let new_channels = wav_info
            .as_ref()
            .map(|v| v.channels)
            .or_else(|| container_header.as_ref().map(|v| v.channels))
            .filter(|channels| *channels > 0);
        let waveform_preview = wav_info.map(|v| v.waveform_preview);

        let new_meta = std::fs::metadata(new_source_path).ok();
        let new_mtime = new_meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        let new_size = new_meta.as_ref().map(|m| m.len());
        let new_fp = crate::audio_utils::compute_file_fingerprint(Path::new(new_source_path));
        if new_fp.is_none() {
            log::warn!(
                "[replace_clip_sources] WARNING: compute_file_fingerprint failed for path={} (file may be locked), keeping old fingerprint",
                new_source_path
            );
        }

        let mut changed = 0usize;
        for clip in &mut self.clips {
            let direct_match = target_id_set.contains(clip.id.as_str());
            let same_source_match = replace_same_source
                && clip
                    .source_path
                    .as_ref()
                    .map(|p| old_source_set.contains(p))
                    .unwrap_or(false);

            if !direct_match && !same_source_match {
                continue;
            }

            clip.source_path = Some(new_source_path.to_string());
            clip.source_path_relative = None;
            clip.duration_sec = duration_sec;
            clip.duration_frames = duration_frames;
            clip.source_sample_rate = source_sample_rate;
            clip.source_file_mtime = new_mtime;
            clip.source_file_size = new_size;
            if let Some(fp) = new_fp {
                clip.source_file_fingerprint = Some(fp);
            }
            // The channel count must switch to the **new file's**: the old one would pollute
            // downstream `effective_channels` via the projection and get the fan-out wrong.
            clip.source_channels = new_channels;
            clip.waveform_preview = waveform_preview.clone();
            clip.sync_take_from_flat();
            // The decision record must be invalidated: it holds the **old file's** context
            // (fingerprint / ranges). Clearing lets the recoverable scan re-decide under the
            // current policy (relinking used to bypass channel decisions entirely).
            for take in clip.takes.iter_mut() {
                if take.source_path.as_deref() == Some(new_source_path) {
                    take.source_channels = new_channels;
                    take.channel_decision = None;
                }
            }
            changed += 1;
        }

        changed
    }
}
